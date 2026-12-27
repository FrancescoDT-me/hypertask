//! "Separate reads and writes": a disk's reads and writes, and what the network received and sent, as two lines. The
//! network's chart becomes the two; a disk's keeps its active time, as Task Manager's, and has them in a second chart.
//!
//! The first of the two is a whole line with its area, the second a dashed one without: the colour is not what tells
//! them apart. Both are named in the chart, with their figures.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::hover::{self, Chart, ground};
use super::{PerSample, WIDE_POINTS, drawable, drawn, gaps, highlight, history, over};
use crate::app::{Device, device_color, device_label};
use crate::chart::flow::Drawing;
use crate::chart::monotone::{Segment, monotone};
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::format;
use crate::history::{History, NET_FLOOR, nice_ceiling};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::perf::{PerfState, decimated, whole};
use crate::snapshot::Snapshot;
use crate::text;

const MB: f64 = 1024. * 1024.;
/// The second chart of a disk.
pub const UNDER: f32 = 100.;
/// About how long a dash and the gap after it are, pixels, and the dash's share of it.
const DASH: f32 = 9.;
const INK: f32 = 0.62;

#[derive(Clone, Default)]
pub(super) struct Both {
    pub(super) first: History,
    pub(super) second: History,
}

#[derive(Clone, Default)]
pub struct Pairs {
    /// Bytes per second of a disk, bits per second of the network, as each is written.
    pub(super) of: HashMap<Device, Both>,
    view: PerSample<(Device, usize, Option<usize>), Option<View>>,
    cache: PathCache,
    dashes: DashCache,
}

struct View {
    first: Arc<Series>,
    second: Arc<Series>,
    /// The drawable of what is shown.
    now: (f32, f32),
}

impl Pairs {
    /// Grows with the device's own history, second by second. Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            if !self.of.is_empty() {
                *self = Self::default();
            }
            return;
        }
        let d = &snap.devices;
        let mut keep = |device: Device, first: f32, second: f32| {
            let both = self.of.entry(device).or_default();
            both.first.push(first);
            both.second.push(second);
        };
        for disk in &d.disks {
            keep(Device::Disk(disk.number), disk.read_bps as f32, disk.write_bps as f32);
        }
        if let Some((rx, tx)) = d.net_rx_bps.zip(d.net_tx_bps) {
            keep(Device::Network, rx.saturating_mul(8) as f32, tx.saturating_mul(8) as f32);
        }
        self.of.retain(|device, _| match device {
            Device::Disk(n) => d.disks.iter().any(|disk| disk.number == *n),
            _ => true,
        });
    }
}

/// The scale's top: a round figure in the unit it is written in.
fn ceiling(device: Device, peak: f32) -> f32 {
    match device {
        Device::Network => nice_ceiling(peak.into(), NET_FLOOR) as f32,
        _ => (nice_ceiling(f64::from(peak) / MB, 1.) * MB) as f32,
    }
}

fn figure(device: Device, v: f32) -> String {
    if device == Device::Network { format::bits(v as u64) } else { format::rate(v as u64) }
}

/// The two lines over `span` seconds, `height` high; `None` while there is nothing to draw.
pub fn chart(device: Device, span: usize, height: f32, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let data = &s.histories.fork;
    let both = data.pairs.of.get(&device)?;
    let view = data.pairs.view.get(data.shown, (device, span, data.anchor()), |_| {
        let [first, second] = [&both.first, &both.second].map(|h| drawable(h, span, data.back()));
        let now = first.last().copied().zip(second.last().copied())?;
        let max = ceiling(device, first.iter().chain(&second).copied().fold(0., f32::max));
        let series = |seconds: Vec<f32>| {
            let (values, bucket) = decimated(&seconds, WIDE_POINTS);
            Arc::new(Series { values, max, span, bucket })
        };
        Some(View { first: series(first), second: series(second), now })
    });
    let v = (*view).as_ref()?;
    let pal = &look.palette;
    let color = device_color(device, &look.metrics);
    let strong = highlight(color, pal);
    let names = if device == Device::Network { [text::net_received(), text::net_sent()] } else { [text::read_speed(), text::write_speed()] };
    let on = hover::Subject {
        chart: Chart::Pair(device),
        title: device_label(device, s.snap),
        series: &v.first,
        history: history(device, s.histories),
        color,
        pair: Some(hover::Pair {
            second: &v.second,
            seconds: &both.first,
            // the scale of the device's own figure, which heads the card
            scale: if device == Device::Network { drawn(device, span, s).map_or(1., |(total, _)| total.max) } else { 100. },
        }),
    };
    let over = over(on, s, look);
    // how many samples there were at the chart's right edge: the dashes stay on their seconds as it flows
    let edge = data.pushed - data.back();
    let legend = h_flex()
        .absolute()
        .top_1()
        .right_1p5()
        .px_1p5()
        .gap_3()
        .rounded(px(3.))
        .bg(ground(pal))
        .text_xs()
        .text_color(pal.text)
        .font_features(text::tabular_digits())
        .child(key(names[0], figure(device, v.now.0), color, false))
        .child(key(names[1], figure(device, v.now.1), strong, true));
    Some(
        div()
            .relative()
            .h(px(height))
            .children(frame(pal, whole(&figure(device, v.first.max))))
            .child(div().absolute().inset_0().child(sparkline(
                v.first.clone(),
                color,
                s.drawing.clone(),
                data.pairs.cache.clone(),
                Shape::PANEL,
            )))
            .child(div().absolute().inset_0().child(dashed(
                v.second.clone(),
                strong,
                s.drawing.clone(),
                data.pairs.dashes.clone(),
                edge,
            )))
            .child(legend)
            .children(over)
            .into_any_element(),
    )
}

/// A line's name and figure behind a piece of the line itself.
fn key(name: &'static str, figure: String, color: Hsla, dashed: bool) -> Div {
    let piece = |w: f32| div().w(px(w)).h(px(2.)).bg(color);
    h_flex()
        .gap_1p5()
        .items_center()
        .child(h_flex().flex_none().gap(px(2.)).when(dashed, |el| el.children((0..3).map(|_| piece(4.)))).when(!dashed, |el| el.child(piece(16.))))
        .child(name)
        .child(figure)
}

/// The faint grid and the scale's top, as the original's charts have them.
pub fn frame(pal: &Palette, top: String) -> [Div; 2] {
    [
        v_flex().absolute().inset_0().border_1().border_color(pal.divider).children(
            (0..4).map(|i| div().flex_1().when(i > 0, |el| el.border_t_1().border_color(pal.divider.opacity(0.5)))),
        ),
        div().absolute().top_1().left_1p5().text_xs().text_color(pal.text_tertiary).child(top),
    ]
}

#[derive(Clone, Default)]
struct DashCache(Rc<RefCell<Option<Laid>>>);

struct Laid {
    series: Arc<Series>,
    size: (f32, f32),
    dashes: Vec<Segment>,
}

/// The first `t` of a curve's segment.
fn cut([a, b, c, d]: Segment, t: f32) -> Segment {
    let mid = |p: (f32, f32), q: (f32, f32)| (p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t);
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    [a, ab, abc, mid(abc, bcd)]
}

/// The dashes of a curve through points `step` pixels apart, the last of them the point number `edge`. A dash belongs
/// to its points: measured along the line they would crawl as it flows.
fn dashes(segments: &[Segment], step: f32, edge: usize) -> Vec<Segment> {
    let period = (DASH / step.max(0.01)).ceil().max(1.) as usize;
    let ink = INK * period as f32;
    let n = segments.len();
    let part = |(i, s): (usize, &Segment)| {
        if gaps::marked(s) {
            return None;
        }
        let phase = (edge + period * n - (n - i)) % period;
        let part = (ink - phase as f32).min(1.);
        (part > 0.).then(|| if part < 1. { cut(*s, part) } else { *s })
    };
    segments.iter().enumerate().filter_map(part).collect()
}

fn dashed(series: Arc<Series>, color: Hsla, drawing: Drawing, cache: DashCache, edge: usize) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let n = series.values.len();
            if size.0 <= 0. || size.1 <= 2. || n < 2 || series.max <= 0. {
                return;
            }
            let second = size.0 / (series.span.max(2) - 1) as f32;
            let mut slot = cache.0.borrow_mut();
            if !slot.as_ref().is_some_and(|l| Arc::ptr_eq(&l.series, &series) && l.size == size) {
                let step = second * series.bucket as f32;
                let y = |v: f32| size.1 - 1. - (size.1 - 2.) * (gaps::ground(v) / series.max).clamp(0., 1.);
                let points: Vec<(f32, f32)> =
                    series.values.iter().enumerate().map(|(i, v)| (size.0 - step * (n - 1 - i) as f32, y(*v))).collect();
                let mut segments = monotone(&points);
                gaps::mark(&mut segments, |i| series.values[i].is_finite());
                let dashes = dashes(&segments, step, edge / series.bucket.max(1));
                *slot = Some(Laid { series: series.clone(), size, dashes });
            }
            let Some(laid) = slot.as_ref() else { return };
            let mut shift = drawing.slide.clamp(0., 1.) * second;
            if drawing.snap {
                shift = shift.round();
            }
            let at = |(x, y): (f32, f32)| point(bounds.origin.x + px(x + shift), bounds.origin.y + px(y));
            let mut line = PathBuilder::stroke(px(2.));
            let mut last = None;
            for s in &laid.dashes {
                if last != Some(s[0]) {
                    line.move_to(at(s[0]));
                }
                line.cubic_bezier_to(at(s[3]), at(s[1]), at(s[2]));
                last = Some(s[3]);
            }
            if let Ok(path) = line.build() {
                window.with_content_mask(Some(ContentMask { bounds }), |window| window.paint_path(path, color));
            }
        },
    )
    .size_full()
}

/// What a panel's body is with the option on: `original`, its second chart under it or its place taken.
pub fn body(original: AnyElement, device: Device, span: usize, height: Option<f32>, closed: f32, s: &PerfState, look: &Look) -> AnyElement {
    let roomy = height.is_some() || span != crate::history::POINTS;
    let own = |original| super::under(original, super::pointed(device, span, s, look));
    match device {
        Device::Network => match chart(device, span, height.unwrap_or(closed), s, look) {
            Some(chart) => chart,
            None => own(original),
        },
        _ if roomy => v_flex().gap_2().child(own(original)).children(chart(device, span, UNDER, s, look)).into_any_element(),
        _ => own(original),
    }
}

#[cfg(test)]
mod tests {
    use super::{INK, MB, ceiling, cut, dashes};
    use crate::app::Device;
    use crate::chart::monotone::monotone;

    #[test]
    fn the_scale_is_round_in_the_unit_it_is_written_in() {
        assert_eq!(ceiling(Device::Disk(0), 0.), MB as f32);
        assert_eq!(ceiling(Device::Disk(0), 3.2 * MB as f32), 5. * MB as f32);
        assert_eq!(ceiling(Device::Network, 3.2e6), 5e6);
    }

    #[test]
    fn a_dash_stays_on_its_second_as_the_chart_flows() {
        let line = |from: usize| monotone(&(0..30).map(|i| (i as f32 * 4., ((i + from) % 7) as f32)).collect::<Vec<_>>());
        // three points to a dash and its gap
        let (now, next) = (dashes(&line(0), 4., 29), dashes(&line(1), 4., 30));
        let starts = |all: &[super::Segment], moved: f32| all.iter().map(|s| (s[0].0 + moved) as i32).collect::<Vec<_>>();
        let (a, b) = (starts(&now, 0.), starts(&next, 4.));
        let common: Vec<_> = a.iter().filter(|x| **x >= 4 && **x < 116).collect();
        assert!(common.len() > 10 && common.iter().all(|x| b.contains(x)), "{a:?} {b:?}");
        assert!(now.len() < 29, "there are gaps");
    }

    #[test]
    fn far_apart_points_have_a_dash_each() {
        let all = dashes(&monotone(&[(0., 0.), (100., 10.), (200., 20.)]), 100., 2);
        assert_eq!(all.len(), 2);
        assert!((all[0][3].0 - 100. * INK).abs() < 1.);
        assert_eq!(cut([(0., 0.), (1., 1.), (2., 2.), (3., 3.)], 1.)[3], (3., 3.));
    }
}
