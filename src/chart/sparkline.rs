//! A chart's line and fill: the last minute as a smooth line with a fill fading downward. No axes. It is the chart of
//! the sidebar cards and of the Performance panels, five or more always on screen, flowing at up to 60 frames a
//! second, so what costs time is done once per sample: the curve is turned into triangles when a sample comes (or
//! the chart is resized) and kept; a frame only moves the kept triangles sideways.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::*;

use super::flow::Drawing;
use super::monotone::monotone;

/// One chart's data: the values, oldest first, and the top of the scale (100 for percent).
#[derive(Debug, PartialEq)]
pub struct Series {
    pub values: Vec<f32>,
    pub max: f32,
    /// How many points the chart's width holds: a full chart has this many, and a shorter history grows in from the
    /// right. A minute for the big charts (`POINTS`), half of it for a table cell's.
    pub span: usize,
    /// The seconds each value stands for: 1, or more for an opened panel's hour thinned to the chart's width
    /// (`perf::decimated`), so the thinned line still spans the whole hour.
    pub bucket: usize,
}

/// How a chart is drawn, for the places it is used: the panels' plain line and fill, and the strip's tiles whose curve
/// fades in from the left so the text there stays readable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// The area under the line, as the alpha it starts with at the line (it fades to nothing at the bottom); 0 draws
    /// no area.
    pub fill: f32,
    /// The line is faded in from nothing at the first share of the width to full at the second.
    pub fade_in: Option<(f32, f32)>,
}

impl Shape {
    pub const PANEL: Shape = Shape { fill: 0.4, fade_in: None };
    pub const TILE: Shape = Shape { fill: 0.16, fade_in: Some((0.22, 0.66)) };
}

/// The laid out curve of one chart, kept between frames. One per chart on screen: the card of a device and its panel
/// are two charts, with sizes of their own.
#[derive(Clone, Default)]
pub struct PathCache(Rc<RefCell<Option<Built>>>);

struct Built {
    /// What the paths were built from: a new sample is a new `Arc`.
    series: Arc<Series>,
    size: (f32, f32),
    /// How far the line moves left in one step, in pixels.
    step: f32,
    /// The points and the curve through them, with their origin at the chart's top left corner, in the position where
    /// the newest point is at the right edge. rf-gpui's paths can't be moved once built, and its renderer draws curves
    /// without tessellating them, so the paths are built again each frame from these, at the frame's offset.
    points: Vec<(f32, f32)>,
    segments: Vec<super::monotone::Segment>,
    bottom: f32,
}

impl Built {
    /// The line, or the area under it, at `(dx, dy)`; `None` when the builder refused the curve: that part is then not
    /// drawn.
    fn path(&self, area: bool, dx: f32, dy: f32) -> Option<Path> {
        let pt = |(x, y): (f32, f32)| point(px(x + dx), px(y + dy));
        let first = *self.points.first()?;
        let last = *self.points.last()?;
        let mut b = if area { PathBuilder::fill() } else { PathBuilder::stroke(px(1.5)) };
        if area {
            b.move_to(pt((first.0, self.bottom)));
            b.line_to(pt(first));
        } else {
            b.move_to(pt(first));
        }
        for s in &self.segments {
            if crate::fork::perf::gaps::jump(&mut b, s, area.then_some(self.bottom), pt) { continue; } // fork: seconds not measured
            b.cubic_bezier_to(pt(s[3]), pt(s[1]), pt(s[2]));
        }
        if area {
            b.line_to(pt((last.0, self.bottom)));
            b.close();
        }
        b.build().ok()
    }
}

/// Fills its parent. The newest point sits at the right edge once settled, so a history shorter than a minute grows
/// in from the right. `drawing.slide` is the share of a step the line has still to move left: the line is drawn that
/// far to the right of its settled place, and what leaves the chart is clipped.
pub fn sparkline(series: Arc<Series>, color: Hsla, drawing: Drawing, cache: PathCache, shape: Shape) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(&series, color, &drawing, &cache, shape, bounds, window)
            })
        },
    )
    .size_full()
}

/// A table cell's chart: one thin column per sample, newest at the right, each as tall as its value. Columns are quads,
/// not a path: the renderer rasterises every path again each frame, and a table shows thirty or more of these charts.
pub fn columns(series: Arc<Series>, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            if w <= 0.0 || h <= 0.0 || series.max <= 0.0 || !series.max.is_finite() {
                return;
            }
            let step = w / series.span.max(1) as f32;
            for (j, v) in series.values.iter().rev().take(series.span).enumerate() {
                // An unavailable reading leaves a gap, distinct from a measured zero (66).
                if !v.is_finite() {
                    continue;
                }
                let share = (v / series.max).clamp(0.0, 1.0);
                // a value of nothing still leaves a hair of a column, so the chart reads as a line along the bottom
                let tall = (h * share).clamp(1.0, h);
                let origin = point(bounds.origin.x + px(w - step * (j as f32 + 1.0)), bounds.origin.y + px(h - tall));
                window.paint_quad(fill(Bounds { origin, size: size(px(step), px(tall)) }, color));
            }
        },
    )
    .size_full()
}

fn paint(
    series: &Arc<Series>,
    color: Hsla,
    drawing: &Drawing,
    cache: &PathCache,
    shape: Shape,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut slot = cache.0.borrow_mut();
    let stale = !slot
        .as_ref()
        .is_some_and(|b| Arc::ptr_eq(&b.series, series) && b.size == size);
    if stale {
        *slot = build(series, size);
    }
    let Some(built) = slot.as_ref() else { return };
    drawing.widest_step.set(drawing.widest_step.get().max(built.step));

    let mut shift = drawing.slide.clamp(0.0, 1.0) * built.step;
    if drawing.snap {
        shift = shift.round();
    }
    let dx = f32::from(bounds.origin.x) + shift;
    let dy = f32::from(bounds.origin.y);
    if shape.fill > 0.0
        && let Some(area) = built.path(true, dx, dy)
    {
        let fade = linear_gradient(
            180.,
            linear_color_stop(Hsla { a: shape.fill, ..color }, 0.),
            linear_color_stop(Hsla { a: 0.0, ..color }, 1.),
        );
        window.paint_path(area, fade);
    }
    if let Some(line) = built.path(false, dx, dy) {
        // a line that fades in from the left is a horizontal gradient over the line's own bounds, which are the
        // chart's width once its history is a full one
        let paint: Background = match shape.fade_in {
            Some((from, to)) => linear_gradient(
                90.,
                linear_color_stop(Hsla { a: 0.0, ..color }, from),
                linear_color_stop(color, to),
            ),
            None => color.into(),
        };
        window.paint_path(line, paint);
    }
}

/// Where drawn point `i` of `n` sits on a chart `w` wide spanning `span` seconds, each point standing for
/// `bucket` seconds: the newest point sits a drawn step's `slide` share left of the right edge, so the line
/// glides a step as points arrive. One drawn step is `bucket` seconds wide (`w * bucket / (span - 1)`), so a
/// thinned drawing covers its span instead of only its newest third; the glide is `slide / bucket` of a
/// drawn step, one second of the span. Pure, so the layout can be tested without a window: a full hour
/// thinned must still land its first and last points on the chart's edges (within the sub-bucket rounding
/// the thinning itself rounds the covered span by).
fn point_x(i: usize, n: usize, w: f32, span: usize, bucket: usize, slide: f32) -> f32 {
    let step = w * bucket as f32 / (span.max(2) - 1) as f32;
    w - step * ((n - 1 - i) as f32 - slide / bucket as f32)
}

fn build(series: &Arc<Series>, (w, full_h): (f32, f32)) -> Option<Built> {
    let values = &series.values;
    let n = values.len();
    let max = series.max;
    if n < 2 || max <= 0.0 || !max.is_finite() || w <= 0.0 || full_h <= 2.0 {
        return None;
    }
    // half the line width of room at the top and bottom, so a line at 0 or 100 % isn't cut in half
    let inset = 1.0;
    let h = full_h - 2.0 * inset;
    let bottom = inset + h;
    // the line moves one second's width per sample, whatever each drawn point stands for
    let step = w / (series.span.max(2) - 1) as f32;
    let bucket = series.bucket.max(1);
    let points: Vec<(f32, f32)> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = point_x(i, n, w, series.span, bucket, 0.0);
            let share = if v.is_finite() { (v / max).clamp(0.0, 1.0) } else { 0.0 };
            (x, bottom - h * share)
        })
        .collect();
    let mut segments = monotone(&points);
    crate::fork::perf::gaps::mark(&mut segments, |i| values[i].is_finite()); // fork:
    Some(Built { series: series.clone(), size: (w, full_h), step, points, segments, bottom })
}

#[cfg(test)]
mod tests {
    use super::point_x;

    #[test]
    fn a_thinned_hour_lands_on_both_edges() {
        // 3,600 seconds thinned to about 1,200 drawn points: with the old one-second step the line
        // filled only the right third of the chart and stopped lining up under the tooltip. Each
        // drawn point stands for `bucket` seconds now, so the first point is at the left edge and the
        // last at the right one, settled (slide 0) and gliding alike. The count is the one the real
        // thinning makes: 3,600 points at bucket 3 give exactly 1,200, covering 3,597 of the 3,600
        // seconds, so the first point sits within a drawn step of the left edge.
        let (span, bucket) = (3_600usize, 3usize);
        let n = span.div_ceil(bucket);
        let w = 1_200.0f32;
        let step = w * bucket as f32 / (span - 1) as f32;
        assert!(
            point_x(0, n, w, span, bucket, 0.0).abs() <= step,
            "first point at {}, more than a step ({step}) from the left edge",
            point_x(0, n, w, span, bucket, 0.0)
        );
        assert!((point_x(n - 1, n, w, span, bucket, 0.0) - w).abs() < 0.5, "last point off the right edge");
        // one second of glide: slide shares a drawn step as slide / bucket, so just after a new point
        // the newest sits one second (step / bucket) past the right edge, clipped, and settles onto it
        assert!((point_x(n - 1, n, w, span, bucket, 1.0) - (w + step / bucket as f32)).abs() < 0.5);
    }

    #[test]
    fn a_minute_chart_is_unchanged() {
        // The sidebar's minute chart draws one point a second: first and last on the edges, as before.
        let (span, n) = (60usize, 60usize);
        let w = 176.0f32;
        assert!((point_x(0, n, w, span, 1, 0.0) - 0.0).abs() < 0.5);
        assert!((point_x(n - 1, n, w, span, 1, 0.0) - w).abs() < 0.5);
    }
}
