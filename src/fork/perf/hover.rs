//! "Details under the pointer": over any chart of the Performance page, a line at the second under the pointer, a dot
//! on the curve, and a card that says what happened then: the time, the value against the average and the peak of what
//! the chart shows, the device's own figures and the programs that used it the most.
//!
//! It is not a tooltip of the kit's. That one waits half a second, stays where it came up and keeps the words it came
//! up with, so on the processors' small charts, crossed in less than that, it showed once and then seldom. Here the
//! card is part of the page: it is there at once, follows the pointer, goes from one chart to the next, and changes
//! with the chart flowing under a pointer at rest.
//!
//! Nothing in it is told apart by colour alone: the average is a bar, the peak a ring, the processor pointed at framed.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::past::{self, Past};
use super::stage::Key;
use super::{Flag, Of, PerSample, active, at, gpu, newest, top};
use crate::app::Device;
use crate::chart::sparkline::Series;
use crate::format;
use crate::history::History;
use crate::look::Look;
use crate::look::palette::Palette;
use crate::motion::springs;
use crate::perf::PerfState;
use crate::power::Group;
use crate::text;

const WIDTH: f32 = 272.;
/// Between the pointer and the card.
const AWAY: f32 = 18.;
/// With more processors than this their numbers don't fit under the bars.
const NUMBERED: usize = 16;

/// A chart that can be pointed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chart {
    Of(Of),
    /// One processor's, of the grid of them.
    Core(usize),
    /// The two lines of a disk or of the network.
    Pair(Device),
    /// One kind of engine of a graphics card.
    Engine(Of, usize),
    /// The power's last day, a point a minute: not a number where nothing was recorded.
    Day,
}

impl Chart {
    fn of(self) -> Of {
        match self {
            Chart::Of(of) | Chart::Engine(of, _) => of,
            Chart::Pair(device) => Of::Device(device),
            Chart::Core(_) => Of::Device(Device::Cpu),
            Chart::Day => Of::Device(Device::Power),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Pointer {
    chart: Chart,
    at: Point<Pixels>,
    /// The chart's place and the window's size, as of the last frame.
    bounds: Bounds<Pixels>,
    window: Size<Pixels>,
}

/// The average and the peak of what a chart shows, and how many seconds back the peak was.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Summary {
    average: f32,
    peak: f32,
    peak_back: usize,
}

#[derive(Clone, Default)]
pub struct Hover {
    pointer: Rc<RefCell<Option<Pointer>>>,
    summary: PerSample<(Chart, usize, Option<usize>), Option<Summary>>,
}

/// What `over` lies on.
pub struct Subject<'a> {
    pub chart: Chart,
    pub title: String,
    /// The curve as it is drawn.
    pub series: &'a Arc<Series>,
    /// Every second of it, or under two lines (`pair`) of the device's own figure.
    pub history: Option<&'a History>,
    pub color: Hsla,
    pub pair: Option<Pair<'a>>,
}

/// A chart of two lines: `Subject::series` is the first.
pub struct Pair<'a> {
    pub second: &'a Arc<Series>,
    /// Every second of the first.
    pub seconds: &'a History,
    /// The scale of the device's own figure, which the card is headed with: the lines have another.
    pub scale: f32,
}

/// A point of the curve under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Found {
    /// Where it is drawn, in pixels from the chart's left edge.
    x: f32,
    value: f32,
    /// How many seconds back it was.
    back: usize,
}

/// The drawn point nearest to `x` on a chart `w` wide, whose line has still `shift` pixels to go to the left; `None`
/// where nothing was measured yet. A point that stands for several seconds is their peak (`perf::decimated`): the
/// second it came from is looked up in `second`.
fn find(x: f32, w: f32, shift: f32, series: &Series, second: impl Fn(usize) -> Option<f32>) -> Option<Found> {
    let n = series.values.len();
    let bucket = series.bucket.max(1);
    let step = w * bucket as f32 / (series.span.max(2) - 1) as f32;
    if n == 0 || step <= 0. {
        return None;
    }
    let place = |j: usize| w + shift - step * j as f32;
    let mut j = ((w + shift - x) / step).round().max(0.) as usize;
    // the newest point may still be on its way in, past the right edge
    while place(j) > w + 0.5 && j + 1 < n {
        j += 1;
    }
    if j >= n {
        // a little past the oldest point is still that point; farther out there is nothing
        if x < place(n - 1) - step.max(4.) {
            return None;
        }
        j = n - 1;
    }
    let from = j * bucket;
    let back = if j == 0 || bucket == 1 {
        from
    } else {
        let seconds = (from..from + bucket).filter_map(|b| Some((b, second(b)?)));
        seconds.max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map_or(from, |(b, _)| b)
    };
    Some(Found { x: place(j), value: series.values[n - 1 - j], back })
}

/// The time of day at the start of the minute `n` before this one.
fn minutes_before(now: u32, n: usize) -> u32 {
    let minute = now / 60 + 24 * 60 - (n % (24 * 60)) as u32;
    minute % (24 * 60) * 60
}

/// `values`: oldest first; those that are not numbers were not measured.
fn summary(values: &[f32]) -> Option<Summary> {
    let known = || values.iter().copied().enumerate().filter(|(_, v)| v.is_finite());
    let (i, peak) = known().max_by(|a, b| a.1.total_cmp(&b.1))?;
    let average = (known().map(|(_, v)| f64::from(v)).sum::<f64>() / known().count() as f64) as f32;
    Some(Summary { average, peak, peak_back: values.len() - 1 - i })
}

/// What lies over a chart, in the same place and size as its curve; `None` with the option off.
pub fn over(on: Subject, s: &PerfState, look: &Look) -> Option<AnyElement> {
    if !active(Flag::HoverCards) {
        return None;
    }
    let data = &s.histories.fork;
    let pal = &look.palette;
    let layer = div().absolute().inset_0().child(track(on.chart, data.hover.pointer.clone()));
    let pointer = *data.hover.pointer.borrow();
    let Some(p) = pointer.filter(|p| match (p.chart, on.chart) {
        // the same second is marked on every chart of the device; the day's points are minutes
        (Chart::Day, b) | (b, Chart::Day) => b == Chart::Day && p.chart == on.chart,
        (a, b) => a.of() == b.of(),
    }) else {
        return Some(layer.into_any_element());
    };
    let here = p.chart == on.chart;
    let w = f32::from(p.bounds.size.width).max(1.);
    let x = f32::from(p.at.x - p.bounds.origin.x);
    let step = w / (on.series.span.max(2) - 1) as f32;
    // the day's columns stand still
    let mut shift = if on.chart == Chart::Day { 0. } else { s.drawing.slide.clamp(0., 1.) * step };
    if s.drawing.snap {
        shift = shift.round();
    }
    let behind = if on.chart == Chart::Day { data.behind() } else { data.back() };
    let power = on.chart.of() == Of::Device(Device::Power);
    // a thinned point of the power is the mean of its seconds, not one of them
    let drawn_from = on.pair.as_ref().map(|p| p.seconds).or(on.history);
    let second = |back: usize| drawn_from.filter(|_| !power).and_then(|h| at(h, back + behind)).filter(|v| v.is_finite());
    let found = find(x, w, shift, on.series, second).filter(|f| f.value.is_finite());

    let line = |x: f32| {
        let color = pal.text.opacity(if here { 0.55 } else { 0.3 });
        // by shares of the chart: a smaller one that marks the same second has another size than the one pointed at
        div().absolute().top_0().bottom_0().left(relative(x / w)).ml(px(-0.5)).w(px(1.)).bg(color)
    };
    let marks = match found {
        Some(f) => {
            let size = if here { 11. } else { 7. };
            let dot = |value: f32| {
                let share = if on.series.max > 0. { (value / on.series.max).clamp(0., 1.) } else { 0. };
                let dot = div().absolute().left(relative(f.x / w)).top(relative(1. - share)).size(px(size));
                // the curve keeps a pixel of room at the top and the bottom
                dot.ml(px(-size / 2.)).mt(px(2. * share - 1. - size / 2.)).rounded_full().border_2()
            };
            // clipped like the curve, but for the dot: half of it at the edge would look cut
            let mut marks = vec![line(f.x)];
            // the second line's is a ring
            let other = on.pair.as_ref().and_then(|p| find(x, w, shift, p.second, |_| None));
            marks.extend(other.map(|o| dot(o.value).bg(ground(pal)).border_color(on.color)));
            marks.push(dot(f.value).bg(on.color).border_color(ground(pal)));
            marks
        }
        None => vec![line(x)],
    };
    let layer = layer.children(marks);
    // nor a card over the stretch being marked
    if !here || data.nav.selecting() {
        return Some(layer.into_any_element());
    }

    let shown = data.stage.go(Key::Hover, 1., 0., springs::SNAPPY).clamp(0., 1.);
    let body = match found {
        Some(f) => {
            // the figure of the second named
            let exact = on.history.filter(|_| power || on.pair.is_some()).and_then(|h| at(h, f.back + behind)).filter(|v| v.is_finite());
            details(&on, Found { value: exact.unwrap_or(f.value), ..f }, s, look)
        }
        None => div().text_color(pal.text_secondary).child(text::fork_not_measured()).into_any_element(),
    };
    // at the pointer's right, or its left where the window ends; level with the chart, so that it only moves sideways
    let right = f32::from(p.at.x) + AWAY;
    let left = if right + WIDTH + 8. > f32::from(p.window.width) { f32::from(p.at.x) - AWAY - WIDTH } else { right };
    let card = div()
        .w(px(WIDTH))
        .p_3()
        .rounded_lg()
        .bg(ground(pal))
        .border_1()
        .border_color(pal.text.opacity(0.16))
        .shadow_lg()
        .opacity(shown)
        .text_xs()
        .text_color(pal.text)
        .font_features(text::tabular_digits())
        .child(body);
    let place = point(px(left), p.bounds.origin.y + px(8.));
    let card = deferred(anchored().position(place).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1);
    Some(layer.child(card).into_any_element())
}

/// Opaque: the theme's surfaces let the window's own background through.
pub fn ground(pal: &Palette) -> Hsla {
    Hsla { a: 1., ..pal.card_bg }
}

/// Tells where the pointer is while it is over the chart. It takes nothing from what lies under it: a click still opens
/// the panel, the wheel still scrolls.
fn track(chart: Chart, slot: Rc<RefCell<Option<Pointer>>>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let known = slot.borrow().filter(|p| p.chart == chart);
            if let Some(p) = known {
                // the page may have moved under a pointer at rest: scrolled, or another panel opened
                let now = hitbox.is_hovered(window).then(|| Pointer { bounds, window: window.viewport_size(), ..p });
                if now != known {
                    slot.replace(now);
                    window.request_animation_frame();
                }
            }
            window.on_mouse_event({
                let slot = slot.clone();
                move |e: &MouseMoveEvent, phase, window, _| {
                    if !phase.bubble() {
                        return;
                    }
                    let known = *slot.borrow();
                    let now = if hitbox.is_hovered(window) {
                        Some(Pointer { chart, at: e.position, bounds, window: window.viewport_size() })
                    } else {
                        // another chart may have taken it already
                        known.filter(|p| p.chart != chart)
                    };
                    if now != known {
                        slot.replace(now);
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseExitEvent, _, window, _| {
                if slot.take().is_some() {
                    window.refresh();
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// The card's words for a second of the chart.
fn details(on: &Subject, f: Found, s: &PerfState, look: &Look) -> AnyElement {
    let data = &s.histories.fork;
    let pal = &look.palette;
    let day = on.chart == Chart::Day;
    let (of, behind) = (on.chart.of(), if day { data.behind() } else { data.back() });
    let max = on.pair.as_ref().map_or(on.series.max, |p| p.scale);
    let past: &Past = &data.past;
    let back = f.back + behind;
    let total = s.snap.map_or(0, |snap| snap.mem_total);
    let value = |v: f32| match of {
        Of::Device(Device::Network) => format::bits(v as u64),
        Of::Device(Device::Power) => format::watts(v),
        _ => format::percent(v),
    };
    // the time of day of a point of the chart, `n` before the newest
    let when = |n: usize| if day { past.time(behind).map(|now| minutes_before(now, n)) } else { past.time(n + behind) };
    let clock = |t: u32| if day { past::clock(t)[..5].to_string() } else { past::clock(t) };

    let (time, now) = (when(f.back), past.time(data.behind()));
    // by the clock, not by the count: the computer may have slept in between
    let ago = match time.zip(now) {
        Some((t, now)) if !day => ((now + 86_400 - t) % 86_400) as usize,
        _ => f.back,
    };
    let ago = if day { format!("−{}", format::span(ago as f32 * 60.)) } else { text::seconds_ago(ago) };
    let head = h_flex()
        .justify_between()
        .items_start()
        .gap_3()
        .child(
            v_flex()
                .min_w_0()
                .child(div().truncate().text_color(pal.text_secondary).child(on.title.clone()))
                .child(div().text_2xl().line_height(px(30.)).font_weight(FontWeight::SEMIBOLD).child(value(f.value))),
        )
        .child(
            v_flex()
                .flex_none()
                .items_end()
                .child(div().text_color(pal.text_secondary).child(ago))
                .children(time.map(|t| div().text_sm().line_height(px(30.)).child(clock(t)))),
        );

    let summary = data.hover.summary.get(data.shown, (on.chart, on.series.span, data.anchor()), |_| {
        match on.history {
            Some(h) => summary(&newest(h, on.series.span, behind)),
            None => summary(&on.series.values),
        }
    });
    let scale = summary.map(|sum| {
        let share = |v: f32| relative(if max > 0. { (v / max).clamp(0., 1.) } else { 0. });
        let average = || div().w(px(2.)).h(px(12.)).rounded(px(1.)).bg(pal.text);
        let peak = || div().size(px(8.)).rounded_full().border_2().border_color(pal.text).bg(ground(pal));
        let key = |mark: Div, label: &'static str, figure: String| {
            h_flex()
                .gap_1p5()
                .items_center()
                .child(mark.flex_none())
                .child(div().text_color(pal.text_secondary).child(label))
                .child(figure)
        };
        let peak_time = when(sum.peak_back).map(clock);
        v_flex()
            .gap_1p5()
            .child(
                // room for half a mark at both ends
                div().relative().h(px(12.)).mx(px(4.)).children([
                    div().absolute().left_0().right_0().top(px(3.)).h(px(6.)).rounded(px(3.)).bg(pal.text.opacity(0.12)),
                    div().absolute().left_0().top(px(3.)).h(px(6.)).rounded(px(3.)).bg(on.color).w(share(f.value)),
                    div().absolute().left(share(sum.average)).top_0().child(average().ml(px(-1.))),
                    div().absolute().left(share(sum.peak)).top(px(2.)).child(peak().ml(px(-4.))),
                ]),
            )
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(key(average(), text::fork_average(), value(sum.average)))
                    .child(key(peak(), text::fork_peak(), value(sum.peak))),
            )
            .children(peak_time.map(|t| div().text_right().text_color(pal.text_tertiary).child(t)))
    });

    // the names of a card's two memories are longer than any program's needs to be
    let label_width = if let Of::Card(_) = of { 130. } else { 104. };
    // a figure with its bar, or without one where there is no whole to compare it with
    let row = |label: SharedString, share: Option<f64>, figure: String| {
        h_flex()
            .h(px(20.))
            .gap_2()
            .items_center()
            .child(div().w(px(label_width)).flex_none().truncate().text_color(pal.text_secondary).child(label))
            .child(div().flex_1().min_w_0().h(px(5.)).rounded(px(2.)).when_some(share, |el, share| {
                let share = relative(share.clamp(0., 1.) as f32);
                el.bg(pal.text.opacity(0.1)).child(div().h_full().w(share).rounded(px(2.)).bg(on.color))
            }))
            .child(div().flex_none().child(figure))
    };
    let mut rows = Vec::new();
    let mut processors = None;
    match of {
        Of::Device(Device::Cpu) => {
            if let Chart::Core(_) = on.chart
                && let Some(all) = at(&s.histories.cpu, back)
            {
                rows.push(row(text::fork_all_processors().into(), Some(f64::from(all) / 100.), format::percent(all)));
            }
            // kernel time
            let core = if let Chart::Core(i) = on.chart { Some(i) } else { None };
            if let Some(kernel) = data.kernel.share(core, back).filter(|_| active(Flag::KernelTime)) {
                rows.push(row(text::fork_kernel().into(), Some(f64::from(kernel) / 100.), format::percent(kernel)));
            }
            processors = bars(on, back, s, pal);
        }
        Of::Device(Device::Memory) if total > 0 => {
            let used = (f64::from(f.value) / 100. * total as f64) as u64;
            rows.push(row(text::mem_in_use().into(), None, format::used_of_total(used, total)));
            rows.push(row(text::mem_available().into(), None, format::bytes(total.saturating_sub(used))));
        }
        Of::Device(Device::Disk(_)) | Of::Device(Device::Network) => {
            if let Some((a, b)) = past.pair(of, back) {
                let most = f64::from(a.max(b)).max(1.);
                let network = of == Of::Device(Device::Network);
                let figure = |v: f32| if network { format::bits(v as u64) } else { format::rate(v as u64) };
                let (la, lb) =
                    if network { (text::net_received(), text::net_sent()) } else { (text::read_speed(), text::write_speed()) };
                rows.push(row(la.into(), Some(f64::from(a) / most), figure(a)));
                rows.push(row(lb.into(), Some(f64::from(b) / most), figure(b)));
            }
        }
        // of the day only the total is kept by the minute
        Of::Device(Device::Power) if !day => {
            let parts = Group::ALL.iter().filter_map(|g| Some((g.label(), at(&s.power.groups[g.index()], back)?)));
            let most = f64::from(f.value).max(0.001);
            rows.extend(parts.map(|(name, w)| row(name.into(), Some(f64::from(w) / most), format::watts(w))));
        }
        Of::Card(luid) => {
            if let Some((own, shared)) = past.pair(of, back) {
                let room = gpu::memory_of(luid, s.histories);
                let share = |v: f32, room: u64| (room > 0).then(|| f64::from(v) / room as f64);
                for (label, v, room) in [
                    (text::dedicated_gpu_memory(), own, room.map_or(0, |r| r.0)),
                    (text::shared_gpu_memory(), shared, room.map_or(0, |r| r.1)),
                ] {
                    rows.push(row(label.into(), share(v, room), format::bytes(v as u64)));
                }
            }
        }
        _ => {}
    }
    // the program marked in the memory chart, where it is not among the heaviest of that second
    let heaviest = past.top(of, back);
    if of == Of::Device(Device::Memory)
        && active(Flag::MemoryByProgram)
        && let Some((label, bytes)) = data.programs.marked(back)
        && heaviest.iter().all(|u| u.name != label)
    {
        rows.push(row(label, (total > 0).then_some(bytes as f64 / total as f64), format::bytes(bytes)));
    }
    let most = heaviest.first().map_or(1., |u| u.used).max(f64::MIN_POSITIVE);
    let programs = (!heaviest.is_empty()).then(|| {
        let whose = match of {
            // Windows does not say which disk a program reads
            Of::Device(Device::Disk(_)) => format!("{} \u{b7} {}", text::fork_top_programs(), text::col_io()),
            _ => text::fork_top_programs().to_string(),
        };
        v_flex()
            .child(div().pb_0p5().font_weight(FontWeight::SEMIBOLD).child(whose))
            .children(heaviest.iter().map(|u| row(u.name.clone(), Some(u.used / most), top::figure(of, u.used))))
    });
    let rule = || div().h(px(1.)).bg(pal.divider);
    v_flex()
        .gap_2()
        .child(head)
        .children(scale)
        .children(processors.map(|bars| v_flex().gap_2().child(rule()).child(bars)))
        .when(!rows.is_empty(), |el| el.child(rule()).child(v_flex().children(rows)))
        .children(programs.map(|list| v_flex().gap_2().child(rule()).child(list)))
        .into_any_element()
}

/// Every processor's load in that second, side by side; the one pointed at is framed and its number stands out.
fn bars(on: &Subject, back: usize, s: &PerfState, pal: &Palette) -> Option<AnyElement> {
    let cores = s.histories.fork.loads.cores();
    if cores.len() < 2 {
        return None;
    }
    let bars = cores.iter().enumerate().map(|(i, h)| {
        let load = at(h, back).unwrap_or(0.);
        let mine = on.chart == Chart::Core(i);
        let dim = matches!(on.chart, Chart::Core(_)) && !mine;
        v_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_0p5()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(34.))
                    .rounded(px(2.))
                    .overflow_hidden()
                    .bg(pal.text.opacity(0.08))
                    .border_1()
                    .border_color(if mine { pal.text } else { transparent_black() })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(relative((load / 100.).clamp(0.02, 1.)))
                            .bg(if dim { on.color.opacity(0.55) } else { on.color }),
                    ),
            )
            .when(cores.len() <= NUMBERED, |el| {
                el.child(
                    div()
                        .text_size(px(10.))
                        .text_color(if mine { pal.text } else { pal.text_tertiary })
                        .when(mine, |el| el.font_weight(FontWeight::BOLD))
                        .child(i.to_string()),
                )
            })
    });
    Some(h_flex().gap(px(if cores.len() <= NUMBERED { 3. } else { 1. })).children(bars).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::{Found, Summary, find, minutes_before, summary};
    use crate::chart::sparkline::Series;
    use crate::history::{POINTS, RETAINED};
    use crate::perf::decimated;

    fn series(values: Vec<f32>, span: usize, bucket: usize) -> Series {
        Series { values, max: 100., span, bucket }
    }

    #[test]
    fn a_minute_has_a_second_under_every_point() {
        let values: Vec<f32> = (0..POINTS).map(|i| i as f32).collect();
        // ten pixels a second
        let (w, s) = (590., series(values, POINTS, 1));
        let none = |_| None;
        assert_eq!(find(590., w, 0., &s, none), Some(Found { x: 590., value: 59., back: 0 }));
        assert_eq!(find(0., w, 0., &s, none), Some(Found { x: 0., value: 0., back: 59 }));
        assert_eq!(find(304., w, 0., &s, none), Some(Found { x: 300., value: 30., back: 29 }));
        // the chart flows: the same place is another moment of the same curve
        assert_eq!(find(304., w, 5., &s, none), Some(Found { x: 305., value: 30., back: 29 }));
        // the newest point is still coming in, past the edge
        assert_eq!(find(590., w, 8., &s, none), Some(Found { x: 588., value: 58., back: 1 }));
    }

    #[test]
    fn before_the_first_second_there_is_nothing() {
        let s = series(vec![5., 6.], POINTS, 1);
        assert_eq!(find(100., 590., 0., &s, |_| None), None);
        assert_eq!(find(575., 590., 0., &s, |_| None).map(|f| f.value), Some(5.));
        assert_eq!(find(100., 590., 0., &series(Vec::new(), POINTS, 1), |_| None), None);
    }

    #[test]
    fn a_thinned_point_names_the_second_of_its_peak() {
        let mut hour = vec![1.; RETAINED];
        hour[RETAINED - 1 - 1804] = 90.;
        let (values, bucket) = decimated(&hour, 400);
        assert!(bucket > 1);
        let s = series(values, RETAINED, bucket);
        let w = 800.;
        let x = w - w * 1804. / (RETAINED - 1) as f32;
        let f = find(x, w, 0., &s, |back| hour.len().checked_sub(back + 1).map(|i| hour[i])).unwrap();
        assert_eq!((f.value, f.back), (90., 1804));
        assert!((f.x - x).abs() < 4.);
    }

    #[test]
    fn the_average_and_the_newest_peak() {
        assert_eq!(summary(&[10., 40., 40., 30.]), Some(Summary { average: 30., peak: 40., peak_back: 1 }));
        assert_eq!(summary(&[]), None);
        assert_eq!(summary(&[f32::NAN, 10., f32::NAN]), Some(Summary { average: 10., peak: 10., peak_back: 1 }));
        assert_eq!(summary(&[f32::NAN]), None);
    }

    #[test]
    fn a_minute_of_yesterday_has_its_time() {
        assert_eq!(minutes_before(10 * 60 + 30, 0), 10 * 60);
        assert_eq!(minutes_before(10 * 60 + 30, 11), 86_400 - 60);
        assert_eq!(minutes_before(43_200, 1439), 43_260);
    }
}
