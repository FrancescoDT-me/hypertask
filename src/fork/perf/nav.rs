//! "Zoom and navigation": in the Task Manager layout the chart can show any stretch of the last hour. Dragging over it
//! zooms into what was dragged over; under it a bar has the whole hour, with the stretch framed, to be moved or made
//! longer and shorter by its edges. Away from the present the chart stands still. A double click, or a button of the
//! layout, goes back.
//!
//! A moment is named by its sample's number, counted from the program's start: it stays the same one while new samples
//! come. The stretch is kept from one device to the next, so what the processor and the disk did then can be compared.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::hover::{Chart, Subject, ground};
use super::past::{self, clock};
use super::{Data, Flag, Of, PerSample, active, gpu, history, newest};
use crate::app::{Device, device_color};
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::history::{History, NET_FLOOR, RETAINED, nice_ceiling};
use crate::look::Look;
use crate::perf::{PerfState, decimated};
use crate::text;

/// The shortest stretch, in seconds.
const LEAST: usize = 10;
/// Low: it is there to steer by, the figures are read in the chart above.
const HEIGHT: f32 = 24.;
/// How many points the bar's curve has at most.
const POINTS: usize = 600;
/// How far from an edge of the frame it can still be taken, in pixels.
const NEAR: f32 = 8.;
/// A drag shorter than this is a click.
const CLICK: f32 = 5.;
/// Within this many pixels of the present the frame is let go into it.
const SNAP: f64 = 4.;

/// The stretch the chart shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// How many seconds.
    pub span: usize,
    /// The number of its newest sample; `None`: the present, whatever comes.
    pub end: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grab {
    Move,
    Left,
    Right,
}

/// The frame taken with the mouse, as it was then.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    grab: Grab,
    /// The sample under the pointer.
    from: f64,
    end: f64,
    span: f64,
}

/// A stretch being marked on a chart, in pixels from its left edge.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Selection {
    chart: Chart,
    from: f32,
    to: f32,
}

#[derive(Clone, Default)]
pub struct Nav {
    window: Rc<Cell<Option<Window>>>,
    drag: Rc<Cell<Option<Drag>>>,
    selection: Rc<Cell<Option<Selection>>>,
    /// The time of day of each second of the hour.
    pub(super) times: VecDeque<u32>,
    overview: PerSample<Of, Option<Arc<Series>>>,
    cache: PathCache,
}

/// Only the layout has the place for it, and in the grid a click on a chart opens its panel.
pub fn on() -> bool {
    active(Flag::Navigator) && active(Flag::TaskManagerLayout)
}

impl Nav {
    /// `keep`: the times are kept, with the option on or off. Off, no stretch is left to come back to.
    pub fn push(&mut self, keep: bool) {
        if !on() {
            self.window.set(None);
        }
        if keep {
            past::keep(&mut self.times, past::now());
        } else if !self.times.is_empty() {
            *self = Self::default();
        }
    }

    pub fn window(&self) -> Option<Window> {
        self.window.get().filter(|_| on())
    }

    /// Back to the present, over the span the layout's buttons say.
    pub fn leave(&self) {
        self.window.set(None);
    }

    pub fn selecting(&self) -> bool {
        self.selection.get().is_some()
    }
}

/// The bar's place in time.
#[derive(Clone, Copy)]
struct Scale {
    /// The number of the newest sample shown, how many there are, and the bar's width.
    now: f64,
    have: f64,
    w: f64,
}

impl Scale {
    const LAST: f64 = (RETAINED - 1) as f64;

    fn sample(&self, x: f32) -> f64 {
        self.now - (self.w - f64::from(x)) / self.w * Self::LAST
    }

    fn x(&self, sample: f64) -> f32 {
        (self.w - (self.now - sample) / Self::LAST * self.w) as f32
    }

    /// Both edges of a frame, never closer than can be seen.
    fn edges(&self, end: f64, span: f64) -> (f32, f32) {
        let right = self.x(end).clamp(0., self.w as f32);
        (self.x(end - span).min(right - 6.).max(0.), right)
    }

    /// Where the frame is after the pointer went from where it took it to the sample `at`.
    fn dragged(&self, d: &Drag, at: f64) -> Window {
        let (by, least) = (at - d.from, LEAST as f64);
        let start = d.end - d.span;
        let (end, span) = match d.grab {
            // not into the time before the first sample
            Grab::Move => ((d.end + by).max(self.now - self.have + d.span).min(self.now), d.span),
            Grab::Left => (d.end, d.end - (start + by).max(self.now - RETAINED as f64).min(d.end - least)),
            Grab::Right => {
                let end = (d.end + by).max(start + least).min(self.now);
                (end, end - start)
            }
        };
        let present = end >= self.now - SNAP * Self::LAST / self.w;
        Window {
            span: (span.round() as usize).clamp(LEAST, RETAINED),
            end: (!present).then_some(end.round().max(0.) as usize),
        }
    }
}

/// The stretch between two places of a chart `w` wide, whose right edge is the sample `edge` and which holds `span`
/// seconds. Always in the past: a stretch that was looked for should not flow away.
fn marked(a: f32, b: f32, w: f32, edge: usize, span: usize) -> Window {
    let back = |x: f32| f64::from(1. - (x / w).clamp(0., 1.)) * (span.max(2) - 1) as f64;
    let (old, new) = (back(a.min(b)), back(a.max(b)));
    let wide = (old - new).round() as usize + 1;
    let short = LEAST.saturating_sub(wide);
    // a stretch too short grows to both sides, but not past the chart's end
    let new = (new.round() as usize).saturating_sub(short / 2);
    Window { span: wide.max(LEAST), end: Some(edge.saturating_sub(new)) }
}

/// Every second of what a panel is about.
fn seconds<'a>(of: Of, s: &'a PerfState) -> Option<&'a History> {
    match of {
        Of::Card(luid) => gpu::load_of(luid, s.histories),
        Of::Device(Device::Power) => Some(&s.power.totals),
        Of::Device(d) => history(d, s.histories),
    }
}

fn overview(of: Of, s: &PerfState) -> Option<Arc<Series>> {
    let data = &s.histories.fork;
    let series = data.nav.overview.get(data.shown, of, |_| {
        let all = newest(seconds(of, s)?, RETAINED, data.behind());
        let peak = f64::from(all.iter().copied().reduce(f32::max)?);
        let max = match of {
            Of::Device(Device::Network) => nice_ceiling(peak, NET_FLOOR) as f32,
            Of::Device(Device::Power) => nice_ceiling(peak, super::power::FLOOR) as f32,
            _ => 100.,
        };
        let (values, bucket) = decimated(&all, POINTS);
        Some(Arc::new(Series { values, max, span: RETAINED, bucket }))
    });
    (*series).clone()
}

/// Under the chart: when the stretch shown was, the way back to the present, and the hour. `span`: the seconds shown.
pub fn bar(of: Of, span: usize, s: &PerfState, look: &Look) -> Option<AnyElement> {
    if !on() {
        return None;
    }
    let data = &s.histories.fork;
    let series = overview(of, s)?;
    let pal = &look.palette;
    let device = match of {
        Of::Device(d) => d,
        Of::Card(_) => Device::Gpu,
    };
    let (behind, back) = (data.behind(), data.back());
    let time = |n: usize| past::back(&data.nav.times, n.min(data.nav.times.len().saturating_sub(1))).copied().map(clock);
    let range = time(back + span - 1).zip(time(back)).map(|(a, b)| format!("{a} \u{2013} {b}"));
    let away = data.anchor().is_some();
    let slot = data.nav.window.clone();
    let button = away.then(|| {
        // quiet: a way back, not something to be done
        div()
            .id("fork-nav-now")
            .px_1p5()
            .rounded(px(3.))
            .text_xs()
            .text_color(pal.text_secondary)
            .cursor_pointer()
            .hover(|el| el.bg(pal.pressed).text_color(pal.text))
            .on_click(move |_, window, _| {
                slot.set(None);
                window.refresh();
            })
            .child(text::fork_back_to_now())
    });
    // as high with the button as without it, so the page does not move under the pointer
    let head = h_flex()
        .h(px(20.))
        .justify_between()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_features(text::tabular_digits())
                .text_color(if away { pal.text } else { pal.text_secondary })
                .children(range),
        )
        .children(button);

    let have = seconds(of, s).map_or(0, |h| h.iter().size_hint().0).saturating_sub(behind);
    let now = (data.pushed - behind) as f64;
    let (end, long) = ((data.pushed - back) as f64, span as f64);
    let (ink, veil) = (pal.text, ground(pal).opacity(0.62));
    let (window_slot, drag_slot) = (data.nav.window.clone(), data.nav.drag.clone());
    let frame = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            if w <= 0. {
                return;
            }
            let scale = Scale { now, have: have as f64, w: w.into() };
            let (left, right) = scale.edges(end, long);
            let mut quad = |x: f32, y: f32, wide: f32, high: f32, color: Hsla| {
                let origin = point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                window.paint_quad(fill(Bounds { origin, size: size(px(wide), px(high)) }, color));
            };
            // what is not shown is veiled, what is shown is framed, and its edges have handles: no colour says it alone
            quad(0., 0., left, h, veil);
            quad(right, 0., w - right, h, veil);
            quad(left, 0., right - left, 1.5, ink);
            quad(left, h - 1.5, right - left, 1.5, ink);
            for x in [left, right - 1.5] {
                quad(x, 0., 1.5, h, ink);
                quad((x - 1.25).clamp(0., w - 4.), h / 2. - 5., 4., 10., ink);
            }
            let grab_at = move |x: f32| {
                if (left - NEAR..=left + 2.).contains(&x) {
                    Some(Grab::Left)
                } else if (right - 2.0..=right + NEAR).contains(&x) {
                    Some(Grab::Right)
                } else {
                    (left..=right).contains(&x).then_some(Grab::Move)
                }
            };
            let x_of = move |at: Point<Pixels>| f32::from(at.x - bounds.origin.x);
            let grab = drag_slot.get().map(|d| d.grab).or_else(|| grab_at(x_of(window.mouse_position())));
            let cursor = match grab {
                Some(Grab::Left | Grab::Right) => CursorStyle::ResizeLeftRight,
                Some(Grab::Move) if drag_slot.get().is_some() => CursorStyle::ClosedHand,
                Some(Grab::Move) => CursorStyle::OpenHand,
                None => CursorStyle::PointingHand,
            };
            window.set_cursor_style(cursor, &hitbox);
            window.on_mouse_event({
                let (slot, drag) = (window_slot.clone(), drag_slot.clone());
                move |e: &MouseDownEvent, phase, window, _| {
                    if !phase.bubble() || e.button != MouseButton::Left || !hitbox.is_hovered(window) {
                        return;
                    }
                    if e.click_count >= 2 {
                        drag.set(None);
                        slot.set(None);
                        return window.refresh();
                    }
                    let from = scale.sample(x_of(e.position));
                    let mut taken = Drag { grab: Grab::Move, from, end, span: long };
                    match grab_at(x_of(e.position)) {
                        Some(grab) => taken.grab = grab,
                        // beside the frame: it comes there, its middle under the pointer
                        None => {
                            let to = scale.dragged(&Drag { from: end - long / 2., ..taken }, from);
                            slot.set(Some(to));
                            taken.end = to.end.map_or(now, |e| e as f64);
                        }
                    }
                    drag.set(Some(taken));
                    window.refresh();
                }
            });
            window.on_mouse_event({
                let drag = drag_slot.clone();
                move |e: &MouseMoveEvent, phase, window, _| {
                    let Some(taken) = drag.get().filter(|_| phase.bubble()) else { return };
                    // let go where the window did not hear of it
                    if e.pressed_button != Some(MouseButton::Left) {
                        return drag.set(None);
                    }
                    let to = scale.dragged(&taken, scale.sample(x_of(e.position)));
                    if window_slot.get() != Some(to) {
                        window_slot.set(Some(to));
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, window, _| {
                if drag_slot.take().is_some() {
                    window.refresh();
                }
            });
        },
    );
    let curve = sparkline(series, device_color(device, &look.metrics), s.drawing.clone(), data.nav.cache.clone(), Shape::PANEL);
    let hour = div()
        .relative()
        .h(px(HEIGHT))
        .child(div().absolute().inset_0().border_1().border_color(pal.divider))
        .child(div().absolute().inset_0().child(curve))
        .child(div().absolute().inset_0().child(frame.size_full()));
    Some(v_flex().gap_1().child(head).child(hour).into_any_element())
}

/// Over a chart: takes the drag that marks a stretch, and shows it while it is being marked.
pub fn select(on_chart: &Subject, s: &PerfState, look: &Look) -> Option<AnyElement> {
    if !on() || on_chart.chart == Chart::Day {
        return None;
    }
    let data: &Data = &s.histories.fork;
    let (chart, span) = (on_chart.chart, on_chart.series.span);
    let edge = data.pushed - data.back();
    let (slot, window_slot) = (data.nav.selection.clone(), data.nav.window.clone());
    let pal = &look.palette;
    let area = slot.get().filter(|m| m.chart == chart && (m.to - m.from).abs() >= CLICK).map(|m| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(m.from.min(m.to)))
            .w(px((m.to - m.from).abs()))
            .bg(pal.text.opacity(0.14))
            .border_l_2()
            .border_r_2()
            .border_color(pal.text.opacity(0.7))
    });
    let track = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let w = f32::from(bounds.size.width);
            let x_of = move |at: Point<Pixels>| f32::from(at.x - bounds.origin.x).clamp(0., w);
            window.on_mouse_event({
                let (slot, stretch) = (slot.clone(), window_slot.clone());
                move |e: &MouseDownEvent, phase, window, _| {
                    if !phase.bubble() || e.button != MouseButton::Left || !hitbox.is_hovered(window) {
                        return;
                    }
                    if e.click_count >= 2 {
                        slot.set(None);
                        stretch.set(None);
                    } else {
                        let x = x_of(e.position);
                        slot.set(Some(Selection { chart, from: x, to: x }));
                    }
                    window.refresh();
                }
            });
            window.on_mouse_event({
                let slot = slot.clone();
                move |e: &MouseMoveEvent, phase, window, _| {
                    let Some(m) = slot.get().filter(|m| phase.bubble() && m.chart == chart) else { return };
                    let pressed = e.pressed_button == Some(MouseButton::Left);
                    slot.set(pressed.then(|| Selection { to: x_of(e.position), ..m }));
                    window.refresh();
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
                let Some(m) = slot.get().filter(|m| phase.bubble() && m.chart == chart) else { return };
                slot.set(None);
                let to = x_of(e.position);
                if w > 0. && (to - m.from).abs() >= CLICK {
                    window_slot.set(Some(marked(m.from, to, w, edge, span)));
                }
                window.refresh();
            });
        },
    );
    Some(
        div()
            .absolute()
            .inset_0()
            .children(area)
            .child(track.absolute().size_full())
            .when(data.nav.selecting(), |el| el.cursor(CursorStyle::ResizeLeftRight))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Drag, Grab, LEAST, Scale, Window, marked};
    use crate::history::RETAINED;

    /// A pixel a second, the newest sample the 10,000th.
    const HOUR: Scale = Scale { now: 10_000., have: RETAINED as f64, w: (RETAINED - 1) as f64 };

    fn taken(grab: Grab) -> Drag {
        Drag { grab, from: 9_000., end: 9_030., span: 60. }
    }

    #[test]
    fn the_frame_moves_whole_and_stays_in_the_hour() {
        let to = |at| HOUR.dragged(&taken(Grab::Move), at);
        assert_eq!(to(8_900.), Window { span: 60, end: Some(8_930) });
        assert_eq!(to(0.), Window { span: 60, end: Some(10_000 - RETAINED + 60) });
        assert_eq!(to(20_000.), Window { span: 60, end: None }, "the present flows on");
        assert_eq!(to(9_967.), Window { span: 60, end: None }, "near the present is the present");
        // ten minutes after the start there is no more to see than ten minutes
        let young = Scale { have: 600., ..HOUR };
        assert_eq!(young.dragged(&taken(Grab::Move), 0.), Window { span: 60, end: Some(9_460) });
        let newborn = Scale { have: 5., ..HOUR };
        assert_eq!(newborn.dragged(&taken(Grab::Move), 0.), Window { span: 60, end: None });
    }

    #[test]
    fn an_edge_moves_alone() {
        assert_eq!(HOUR.dragged(&taken(Grab::Left), 8_900.), Window { span: 160, end: Some(9_030) });
        assert_eq!(HOUR.dragged(&taken(Grab::Left), 9_999.), Window { span: LEAST, end: Some(9_030) });
        assert_eq!(HOUR.dragged(&taken(Grab::Right), 9_100.), Window { span: 160, end: Some(9_130) });
        assert_eq!(HOUR.dragged(&taken(Grab::Right), 0.), Window { span: LEAST, end: Some(8_970 + LEAST) });
        let present = Drag { grab: Grab::Left, from: 9_940., end: 10_000., span: 60. };
        assert_eq!(HOUR.dragged(&present, 9_700.), Window { span: 300, end: None }, "longer, and still the present");
    }

    #[test]
    fn a_place_in_the_bar_is_a_sample_and_back() {
        let s = Scale { w: 700., ..HOUR };
        assert!((s.x(s.sample(123.)) - 123.).abs() < 0.01);
        assert_eq!(s.x(10_000.), 700.);
        let (left, right) = s.edges(10_000., 10.);
        assert_eq!((left, right), (694., 700.), "a short stretch is still seen");
    }

    #[test]
    fn what_was_dragged_over_is_shown() {
        // a minute, ten pixels a second
        assert_eq!(marked(100., 300., 590., 5_000, 60), Window { span: 21, end: Some(4_971) });
        assert_eq!(marked(300., 100., 590., 5_000, 60), marked(100., 300., 590., 5_000, 60));
        // to the edge: it stays where it was, and does not flow
        assert_eq!(marked(390., 700., 590., 5_000, 60), Window { span: 21, end: Some(5_000) });
        assert_eq!(marked(300., 320., 590., 5_000, 60), Window { span: LEAST, end: Some(4_976) });
        assert_eq!(marked(585., 590., 590., 5_000, 60).end, Some(5_000));
    }
}
