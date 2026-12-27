//! The machine's power, drawn as the other devices are. In the Task Manager layout its page has their parts in their
//! places: the name and the figure, the chart, the figures as tiles, and the components as the list of programs is. In
//! the original's grid the card stays the original's, with what the options add lying over its charts.
//!
//! The chart's bands carry their names, at their drawable end: their colours alone would not tell them apart.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::hover::{self, ground};
use super::stage::Key;
use super::top::{self, Column, ROW, Sort};
use super::{Flag, Of, PerSample, Pick, WIDE_POINTS, active, drawable, facts, open_span};
use crate::app::{Device, device_label};
use crate::chart::sparkline::Series;
use crate::chart::stacked::{self, StackCache, Stacked};
use crate::empty;
use crate::format;
use crate::history::{POINTS, nice_ceiling};
use crate::look::Look;
use crate::motion::springs;
use crate::perf::PerfState;
use crate::power::log::{DC, Stats, WALL};
use crate::power::view::{chart, group_color};
use crate::power::{Breakdown, Group, Source};
use crate::procs::anim::REORDER;
use crate::text;

const POWER: Of = Of::Device(Device::Power);
/// The least the scale goes up to, watts, as in the original's card.
pub const FLOOR: f64 = 50.;
/// The minutes of the last day's chart.
pub const DAY: usize = 24 * 60;
const DAY_HEIGHT: f32 = 80.;
/// A band thinner than this has no room for its name, pixels.
const NAMED: f32 = 16.;

/// The figures as of the sample the page shows: the original's go on while the page is paused.
struct Reading {
    now: Option<Breakdown>,
    hour: Stats,
    day: Stats,
}

pub struct Drawn {
    stacked: Arc<Stacked>,
    seconds: Arc<Vec<f32>>,
    /// The bands' outline.
    pub total: Arc<Series>,
}

#[derive(Clone, Default)]
pub struct Power {
    reading: PerSample<(), Reading>,
    minute: PerSample<(), Option<Drawn>>,
    /// The chart over a longer time.
    window: PerSample<(usize, Option<usize>), Option<Drawn>>,
    /// Each minute's mean, not a number where nothing was recorded.
    day: PerSample<(), Option<Arc<Series>>>,
    cache: StackCache,
    sort: Rc<Cell<Sort>>,
}

fn reading(s: &PerfState) -> Rc<Reading> {
    let data = &s.histories.fork;
    let p = s.power;
    data.power.reading.get(data.shown, (), |_| Reading { now: p.now.clone(), hour: p.hour.clone(), day: p.day.clone() })
}

/// The last minute, for the list of devices, whatever stretch the page shows.
pub fn minute(s: &PerfState) -> Rc<Option<Drawn>> {
    let data = &s.histories.fork;
    data.power.minute.get(data.shown, (), |_| build(POINTS, data.behind(), s))
}

/// The chart over `span` seconds; `None` inside before the first figure.
fn drawn(span: usize, s: &PerfState) -> Rc<Option<Drawn>> {
    let data = &s.histories.fork;
    if span == POINTS && data.anchor().is_none() {
        return minute(s);
    }
    data.power.window.get(data.shown, (span, data.anchor()), |_| build(span, data.back(), s))
}

fn build(span: usize, back: usize, s: &PerfState) -> Option<Drawn> {
    let seconds = drawable(&s.power.totals, span, back);
    let peak = seconds.iter().copied().reduce(f32::max)?;
    let bands: Vec<Vec<f32>> = s.power.groups.iter().map(|h| drawable(h, span, back)).collect();
    let (bands, bucket) = stacked::decimated(&bands, WIDE_POINTS);
    let max = nice_ceiling(peak.into(), FLOOR) as f32;
    let stacked = Stacked { bands, max, span, bucket };
    // the sum of the bands is a number also where none of them is one
    let known = |i: usize| stacked.bands.iter().any(|b| b[i].is_finite());
    let values = stacked.totals().into_iter().enumerate().map(|(i, v)| if known(i) { v } else { f32::NAN }).collect();
    let total = Arc::new(Series { values, max, span, bucket });
    Some(Drawn { stacked: Arc::new(stacked), seconds: Arc::new(seconds), total })
}

fn day(s: &PerfState) -> Option<Arc<Series>> {
    let data = &s.histories.fork;
    let series = data.power.day.get(data.shown, (), |_| {
        let minute = s.power.minute_now;
        let means = (minute > 0).then(|| s.power.log.per_minute(minute, DAY as u32, DC))?;
        let peak = means.iter().flatten().copied().reduce(f32::max)?;
        let values = means.into_iter().map(|v| v.unwrap_or(f32::NAN)).collect();
        Some(Arc::new(Series { values, max: nice_ceiling(peak.into(), FLOOR) as f32, span: DAY, bucket: 1 }))
    });
    (*series).clone()
}

/// The figure with the estimate's mark, as the original's card writes it.
fn approx(w: f32, estimated: bool) -> String {
    if estimated { format!("≈ {}", format::watts(w)) } else { format::watts(w) }
}

/// The machine's total now.
pub fn value(s: &PerfState) -> String {
    reading(s).now.as_ref().map_or_else(|| text::NO_VALUE.into(), |b| approx(b.dc, b.estimated > 0.0))
}

/// How much of it is measured and how much estimated.
pub fn subtitle(s: &PerfState) -> Option<SharedString> {
    let reading = reading(s);
    let b = reading.now.as_ref()?;
    Some(text::power_split(&format::watts(b.measured), &format::watts(b.estimated)).into())
}

/// What lies over the chart: the bands' names, and the line and the card under the pointer.
fn over(span: usize, height: f32, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let drawn = drawn(span, s);
    let d = (*drawn).as_ref()?;
    let on = hover::Subject {
        chart: hover::Chart::Of(POWER),
        title: device_label(Device::Power, s.snap),
        series: &d.total,
        history: Some(&s.power.totals),
        color: look.metrics.power,
        pair: None,
    };
    let pointed = super::over(on, s, look);
    Some(div().absolute().inset_0().children(names(&d.stacked, height, s, look)).children(pointed).into_any_element())
}

/// Each band's name in its middle, at the right edge, where the band is high enough for it.
fn names(stacked: &Stacked, height: f32, s: &PerfState, look: &Look) -> Vec<Div> {
    let pal = &look.palette;
    let last: Vec<f32> = stacked.bands.iter().filter_map(|b| b.last().copied()).collect();
    let places = places(&last, stacked.max, height);
    let shown = places.into_iter().zip(Group::ALL).enumerate().filter_map(|(i, (at, g))| Some((i, at?, g)));
    shown
        .map(|(i, at, g)| {
            let at = s.histories.fork.stage.go(Key::Band(i), at, at, springs::SMOOTH);
            div()
                .absolute()
                .right_1p5()
                .top(px(at - 7.))
                .px_1()
                .rounded(px(3.))
                .bg(ground(pal))
                .text_size(px(10.))
                .line_height(px(14.))
                .text_color(pal.text)
                .child(g.label())
        })
        .collect()
}

/// The middle of each band in pixels from the top of a chart `height` high; `None` for one too thin for a name.
fn places(bands: &[f32], max: f32, height: f32) -> Vec<Option<f32>> {
    let mut below = 0.;
    let y = |w: f32| 1. + (height - 2.) * (1. - (w / max.max(f32::MIN_POSITIVE)).clamp(0., 1.));
    bands
        .iter()
        .map(|w| {
            let (bottom, top) = (y(below), y(below + w.max(0.)));
            below += w.max(0.);
            (bottom - top >= NAMED).then_some((bottom + top) / 2.)
        })
        .collect()
}

/// The line and the card over the last day's chart.
fn over_day(series: &Arc<Series>, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let on = hover::Subject {
        chart: hover::Chart::Day,
        title: format!("{} \u{b7} {}", device_label(Device::Power, s.snap), text::power_last_day()),
        series,
        history: None,
        color: look.metrics.power,
        pair: None,
    };
    super::over(on, s, look)
}

/// Hands the original's card, in its grid, what lies over its charts in this frame.
pub fn over_card(s: &PerfState, look: &Look) {
    if !active(Flag::PerfAdvanced) {
        return;
    }
    let open = s.expanded == Some(Device::Power);
    let (span, height) = if open { (open_span(Device::Power, s), 200.) } else { (POINTS, 120.) };
    let day = if open { day(s) } else { None };
    s.power.fork.replace([over(span, height, s, look), day.and_then(|d| over_day(&d, s, look))]);
}

/// The chart, `height` high, in the Task Manager layout.
pub fn body(span: usize, height: f32, s: &PerfState, look: &Look) -> AnyElement {
    let place = div().relative().h(px(height));
    let drawn = drawn(span, s);
    let Some(d) = drawn.as_ref() else {
        let nothing = empty::empty_state(&look.palette, "icons/chart-line.svg", text::not_answered_yet().into(), None);
        return place.child(nothing).into_any_element();
    };
    let cache = s.histories.fork.power.cache.clone();
    place
        .child(chart(d.stacked.clone(), Some(d.seconds.clone()), s.drawing.clone(), cache, look))
        .children(over(span, height, s, look))
        .into_any_element()
}

/// Under the chart: the parts, the figures, the last day and the components.
pub fn under(s: &PerfState, look: &Look) -> Option<AnyElement> {
    let reading = reading(s);
    let b = reading.now.as_ref()?;
    let pal = &look.palette;
    // in the bands' order from the bottom, as the memory's parts stand under its bar
    let parts = Group::ALL.map(|g| {
        let estimated = b.parts.iter().any(|p| p.group == g && p.source == Source::Estimated);
        v_flex()
            .min_w_0()
            .px_3()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().flex_none().size(px(8.)).rounded(px(2.)).bg(group_color(g, look)))
                    .child(div().text_xs().text_color(pal.text_tertiary).truncate().child(g.label())),
            )
            .child(div().text_sm().text_color(pal.text_secondary).truncate().child(approx(b.groups[g.index()], estimated)))
    });
    let efficiency = format!("{:.0} %", b.efficiency * 100.0);
    let now = [
        (capital(text::power_measured()), format::watts(b.measured), text::how_total().to_string()),
        (capital(text::power_estimated()), approx(b.estimated, b.estimated > 0.0), text::how_total().to_string()),
        (text::power_wall().to_string(), approx(b.wall, true), text::how_wall(&efficiency)),
    ];
    let now = now.into_iter().enumerate().map(|(i, (label, value, how))| {
        facts::tile(&label, &value, pal)
            .id(("fork-power-now", i))
            .tooltip(move |window, cx| Tooltip::new(how.clone()).build(window, cx))
    });
    let spans = [(text::power_last_hour(), &reading.hour), (text::power_last_day(), &reading.day)];
    let spans = spans.into_iter().enumerate().map(|(i, (label, stats))| span_tile(i, label, stats, look));
    Some(
        v_flex()
            .gap_3()
            .child(div().grid().grid_cols(5).gap_x_2().children(parts))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().grid().grid_cols(3).gap_x_2().children(now))
                    .child(div().grid().grid_cols(2).gap_x_2().children(spans)),
            )
            .children(day(s).map(|d| day_chart(d, s, look)))
            .child(components(b, s, look))
            .into_any_element(),
    )
}

/// "measured" as a tile's heading.
fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The energy over a span, and how the power was spread over it.
fn span_tile(i: usize, label: &'static str, stats: &Stats, look: &Look) -> impl IntoElement {
    let pal = &look.palette;
    let (dc, wall) = (&stats.series[DC], &stats.series[WALL]);
    let recorded = stats.recorded_secs > 0.0;
    let value = if recorded { format::energy(dc.energy_wh) } else { text::NO_VALUE.into() };
    let lines = if recorded {
        vec![
            format!("{} {} ± {}", text::power_mean_sigma(), format::watts(dc.mean), format::watts(dc.sigma)),
            text::power_min_max(&format::watts(dc.min), &format::watts(dc.max)),
            format!("{}: ≈ {}", text::power_wall(), format::energy(wall.energy_wh)),
            text::power_recorded(&format::span(stats.recorded_secs), &format::span(stats.span_secs)),
        ]
    } else {
        vec![text::power_nothing_recorded().to_string()]
    };
    facts::tile(label, &value, pal)
        .children(lines.into_iter().map(|line| {
            div().text_xs().text_color(pal.text_secondary).font_features(text::tabular_digits()).truncate().child(line)
        }))
        .id(("fork-power-span", i))
        .tooltip(|window, cx| Tooltip::new(text::how_sigma()).build(window, cx))
}

fn title(label: &'static str, look: &Look) -> Div {
    div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(look.palette.text).child(label)
}

/// The last day in the frame of the other charts, a column per pixel; where nothing was recorded there is none.
fn day_chart(series: Arc<Series>, s: &PerfState, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let (color, top) = (look.metrics.power, series.max);
    let data = series.clone();
    let columns = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            if w <= 0. || h <= 0. {
                return;
            }
            let n = data.values.len();
            let count = (w.floor() as usize).clamp(1, n.max(1));
            let width = w / count as f32;
            for c in 0..count {
                let Some(mean) = mean(&data.values[c * n / count..(c + 1) * n / count]) else { continue };
                let tall = (h * mean / data.max).clamp(1., h);
                let origin = point(bounds.origin.x + px(c as f32 * width), bounds.origin.y + px(h - tall));
                window.paint_quad(fill(Bounds { origin, size: size(px(width.max(1.)), px(tall)) }, color.opacity(0.8)));
            }
        },
    );
    let grid = v_flex()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(pal.divider)
        .children((0..4).map(|i| div().flex_1().when(i > 0, |el| el.border_t_1().border_color(pal.divider.opacity(0.5)))));
    let ends = h_flex()
        .justify_between()
        .text_xs()
        .text_color(pal.text_tertiary)
        .child(format!("−{}", text::hours_only(24)))
        .child(text::power_now());
    v_flex()
        .gap_1()
        .child(title(text::power_last_day(), look))
        .child(
            div()
                .relative()
                .h(px(DAY_HEIGHT))
                .child(grid)
                .child(div().absolute().inset_0().child(columns.size_full()))
                .child(div().absolute().top_1().left_1p5().text_xs().text_color(pal.text_tertiary).child(format::watts(top)))
                .children(over_day(&series, s, look)),
        )
        .child(ends)
        .into_any_element()
}

/// The mean of the minutes that were recorded.
fn mean(minutes: &[f32]) -> Option<f32> {
    let (sum, n) = minutes.iter().filter(|v| v.is_finite()).fold((0., 0), |(sum, n), v| (sum + v, n + 1));
    (n > 0).then(|| sum / n as f32)
}

/// The components as the other devices' programs are listed: sorted by a click on a heading, each with its bar. Whether
/// a figure is measured is written beside the name; where it comes from is the row's tooltip.
fn components(b: &Breakdown, s: &PerfState, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let data = &s.histories.fork;
    let (stage, state) = (&data.stage, &data.power.sort);
    let sort = state.get();
    // one that is part of another's figure is not added to the total, and has no share of it
    let own = |i: usize| if b.parts[i].source == Source::Included { 0. } else { b.parts[i].watts };
    let mut order: Vec<usize> = (0..b.parts.len()).collect();
    match sort.by {
        Column::Use => order.sort_by(|&i, &j| own(j).total_cmp(&own(i))),
        Column::Name => order.sort_by_key(|&i| b.parts[i].name.to_lowercase()),
    }
    if sort.turned {
        order.reverse();
    }
    let most = (0..b.parts.len()).map(own).fold(f32::MIN_POSITIVE, f32::max);
    let headings = h_flex()
        .gap_3()
        .text_xs()
        .pb_1()
        .border_b_1()
        .border_color(pal.divider)
        .child(top::heading(state, Column::Name, text::col_name(), pal))
        .child(div().flex_1())
        .child(top::heading(state, Column::Use, text::card_power(), pal))
        .child(div().flex_none().w(px(56.)).pr_1().text_right().text_color(pal.text_secondary).child(text::power_share()));
    let rows = order.into_iter().enumerate().map(|(place, i)| {
        let p = &b.parts[i];
        // two drives may have the same name
        let key = Pick::Program(format!("{i} {}", p.name));
        let share = stage.go(Key::Bar(POWER, key.clone()), own(i) / most, own(i) / most, springs::SMOOTH).clamp(0., 1.);
        let at = stage.go(Key::Place(POWER, key), place as f32, place as f32, REORDER);
        let (offset, near) = top::slide(at - place as f32);
        let mark = match p.source {
            Source::Measured => text::power_measured(),
            Source::Estimated => text::power_estimated(),
            Source::Included => text::power_included(),
        };
        let percent = match p.source {
            Source::Included => text::NO_VALUE.to_string(),
            _ => format::percent(p.watts / b.dc.max(0.001) * 100.0),
        };
        // the name may be cut short in its column
        let how = text::detail(&p.name, &p.how);
        h_flex()
            .id(("fork-power-part", i))
            .gap_3()
            .px_1()
            .relative()
            .top(px(offset * ROW))
            .opacity(near)
            .flex_none()
            .h(px(ROW))
            .items_center()
            .text_sm()
            .rounded(px(4.))
            .child(div().w(relative(0.36)).flex_none().truncate().text_color(pal.text).child(p.name.clone()))
            .child(div().w(px(60.)).flex_none().truncate().text_xs().text_color(pal.text_secondary).child(mark))
            .child(
                div().flex_1().min_w_0().h(px(6.)).rounded(px(2.)).bg(pal.divider).child(
                    div().h_full().w(relative(share)).rounded(px(2.)).bg(look.metrics.power),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(84.))
                    .text_right()
                    .text_color(pal.text)
                    .font_features(text::tabular_digits())
                    .child(approx(p.watts, p.source == Source::Estimated)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(56.))
                    .text_right()
                    .text_color(pal.text_secondary)
                    .font_features(text::tabular_digits())
                    .child(percent),
            )
            .tooltip(move |window, cx| Tooltip::new(how.clone()).build(window, cx))
    });
    let usb = b.usb_declared.filter(|w| *w > 0.0).map(|w| text::power_usb_upto(&format::watts(w)));
    v_flex()
        .gap_1()
        .child(h_flex().h(px(24.)).items_center().child(title(text::power_components(), look)))
        .child(headings)
        .child(v_flex().relative().overflow_hidden().children(rows))
        .children(usb.map(|line| div().px_1().text_xs().text_color(pal.text_tertiary).child(line)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{capital, mean, places};

    #[test]
    fn a_band_is_named_in_its_middle_when_it_has_the_room() {
        // a hundred pixels for a hundred watts
        assert_eq!(places(&[40., 5., 20.], 100., 102.), [Some(81.), None, Some(46.)]);
        assert!(places(&[0., 0.], 0., 102.).iter().all(Option::is_none));
        // above the scale's top there is no room
        assert_eq!(places(&[200., 50.], 100., 102.), [Some(51.), None]);
    }

    #[test]
    fn a_gap_is_not_a_machine_that_took_nothing() {
        assert_eq!(mean(&[f32::NAN, f32::NAN]), None);
        assert_eq!(mean(&[f32::NAN, 10., 20.]), Some(15.));
        assert_eq!(mean(&[]), None);
    }

    #[test]
    fn a_heading_starts_with_a_capital() {
        assert_eq!((capital("measured").as_str(), capital("").as_str()), ("Measured", ""));
    }
}
