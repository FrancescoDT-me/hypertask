//! The CPU chart of the Task Manager layout as a grid with one small chart per logical processor, as Task Manager's
//! "Logical processors" view. The original's page has its own grid.

use std::sync::Arc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::hover::{Chart, Subject};
use super::{Flag, OPEN_POINTS, active, drawable, highlight, kernel, limits, over};
use crate::app::Device;
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::format;
use crate::history::History;
use crate::look::Look;
use crate::perf::{PerfState, decimated};
use crate::text;

/// A row is at least this high, so a machine with many processors gets a taller panel, not unreadable charts.
const ROW: f32 = 36.;
/// With more columns than this a chart has no room for its figure; the tooltip has it.
const FIGURE_COLUMNS: usize = 6;
/// The line above the grid, with the gap under it.
const LEGEND: f32 = 20.;

pub struct View {
    cells: Vec<Cell>,
}

struct Cell {
    load: f32,
    series: Arc<Series>,
    cache: PathCache,
    // kernel time
    kernel: Option<(Arc<Series>, PathCache)>,
}

/// `back`: how many of the drawable seconds are not shown. `kernel`: a processor's share of kernel time.
fn build<'a>(
    cores: &[History],
    kernel: impl Fn(usize) -> Option<&'a History>,
    span: usize,
    back: usize,
    before: Option<&View>,
) -> View {
    let before = |i: usize| before.and_then(|v| v.cells.get(i));
    let cells = cores
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let seconds = drawable(h, span, back);
            let (values, bucket) = decimated(&seconds, OPEN_POINTS);
            let kernel = kernel(i).map(|h| {
                let (values, bucket) = decimated(&drawable(h, span, back), OPEN_POINTS);
                let cache = before(i).and_then(|c| c.kernel.as_ref()).map(|k| k.1.clone()).unwrap_or_default();
                (Arc::new(Series { values, max: 100.0, span, bucket }), cache)
            });
            Cell {
                load: seconds.last().copied().unwrap_or(0.0),
                series: Arc::new(Series { values, max: 100.0, span, bucket }),
                cache: before(i).map(|c| c.cache.clone()).unwrap_or_default(),
                kernel,
            }
        })
        .collect();
    View { cells }
}

/// How many columns the grid of `n` charts has: about twice as many as rows, as the panel is wide, with as few empty
/// places as can be. Eight processors make four by two.
fn columns(n: usize) -> usize {
    let score = |cols: usize| {
        let rows = n.div_ceil(cols);
        (cols as f32 / rows as f32 / 2.0).log2().abs() + (cols * rows - n) as f32 * 0.1
    };
    (1..=n.clamp(1, 32)).min_by(|a, b| score(*a).total_cmp(&score(*b))).unwrap_or(1)
}

pub fn body(original: AnyElement, span: usize, height: f32, s: &PerfState, look: &Look) -> AnyElement {
    let cores = s.histories.fork.loads.cores();
    // the first pass has no per-processor figures: the original says how the wait goes
    if cores.is_empty() {
        return original;
    }
    let data = &s.histories.fork;
    let kernel_on = active(Flag::KernelTime);
    let view = data.cores.get(data.shown, (span, data.anchor()), |before| {
        build(cores, |i| data.kernel.core(i).filter(|_| kernel_on), span, data.back(), before)
    });
    let (n, cols) = (view.cells.len(), columns(view.cells.len()));
    let rows = n.div_ceil(cols);
    let pal = &look.palette;
    let color = look.metrics.cpu;
    let cell = |i: usize| {
        let place = div().relative().flex_1().min_w_0().h_full();
        let Some(c) = view.cells.get(i) else { return place.into_any_element() };
        let load = format::percent(c.load);
        let tip = text::fork_core_load(i, &load);
        place
            .id(("fork-core", i))
            .border_1()
            .border_color(pal.divider)
            .child(div().absolute().inset_0().child(sparkline(
                c.series.clone(),
                color,
                s.drawing.clone(),
                c.cache.clone(),
                Shape::PANEL,
            )))
            // kernel time
            .children(c.kernel.as_ref().map(|(series, cache)| {
                let area = sparkline(series.clone(), highlight(color, pal), s.drawing.clone(), cache.clone(), kernel::SHAPE);
                div().absolute().inset_0().child(area)
            }))
            .child(
                h_flex()
                    .absolute()
                    .top_0()
                    .left_1()
                    .right_1()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(pal.text_tertiary)
                    .font_features(text::tabular_digits())
                    .child(i.to_string())
                    .when(cols <= FIGURE_COLUMNS, |el| el.child(div().text_color(pal.text_secondary).child(load))),
            )
            .map(|el| {
                let title = text::fork_processor(i);
                let on = Subject { chart: Chart::Core(i), title, series: &c.series, history: cores.get(i), color, pair: None };
                let el = el.children(over(on, s, look));
                // details under the pointer
                if active(Flag::HoverCards) {
                    return el;
                }
                el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .into_any_element()
    };
    // kernel time, thresholds: what the small charts have no room to say
    let named = [kernel_on.then(|| kernel::legend(s, look)).flatten().map(IntoElement::into_any_element), limits::legend(Device::Cpu).map(IntoElement::into_any_element)];
    let named: Vec<AnyElement> = named.into_iter().flatten().collect();
    let row = if named.is_empty() { 0. } else { LEGEND };
    v_flex()
        .h(px(height.max(rows as f32 * ROW + row)))
        .gap_1()
        .when(!named.is_empty(), |el| {
            let line = h_flex().flex_none().h(px(LEGEND - 4.)).justify_end().items_center().gap_4();
            el.child(line.text_xs().text_color(pal.text_secondary).children(named))
        })
        .children((0..rows).map(|r| h_flex().flex_1().min_h_0().gap_1().children((0..cols).map(|c| cell(r * cols + c)))))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{build, columns};
    use crate::history::{History, POINTS, RETAINED};

    #[test]
    fn the_grid_is_wide_and_has_few_holes() {
        assert_eq!(columns(8), 4);
        assert_eq!(columns(1), 1);
        assert_eq!(columns(2), 2);
        for n in 1..=256usize {
            let cols = columns(n);
            assert!(cols >= 1 && cols <= n, "{n}");
            assert!(cols * n.div_ceil(cols) - n < cols, "{n} in {cols} columns leaves an empty row");
        }
    }

    #[test]
    fn a_closed_panel_has_the_minute_and_an_open_one_the_hour() {
        let mut h = History::default();
        for i in 0..RETAINED {
            h.push((i % 100) as f32);
        }
        let cores = vec![h.clone(), h];
        let minute = build(&cores, |_| None, POINTS, 0, None);
        assert_eq!((minute.cells.len(), minute.cells[0].series.values.len()), (2, POINTS + 1));
        let hour = build(&cores, |i| cores.get(i), RETAINED, 0, Some(&minute));
        let s = &hour.cells[1].series;
        assert!(s.values.len() <= super::OPEN_POINTS && s.span == RETAINED);
        assert!(s.values.len() * s.bucket >= RETAINED);
        assert_eq!(hour.cells[1].load, 99.0);
        assert!(minute.cells[1].kernel.is_none() && hour.cells[1].kernel.is_some());
    }
}
