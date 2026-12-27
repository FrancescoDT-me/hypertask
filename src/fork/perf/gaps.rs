//! Seconds nobody measured, as those between two runs of HyperTask (`store.rs`): in the histories they are not numbers,
//! and the charts stay empty there. Drawn as nothing used, they would tell something that is not known.
//!
//! The charts lay a hole's points on the bottom. Here the pieces of the curve that touch one are marked, by control
//! points that are not numbers, and a path jumps over them.

use gpui_kit::{PathBuilder, Pixels, Point};

use crate::chart::monotone::Segment;

/// Where a hole's point lies: on the bottom.
pub fn ground(v: f32) -> f32 {
    if v.is_finite() { v } else { 0. }
}

/// Marks the pieces between two points of which one is a hole. `known`: whether the point was measured.
pub fn mark(segments: &mut [Segment], known: impl Fn(usize) -> bool) {
    for (i, s) in segments.iter_mut().enumerate() {
        if !known(i) || !known(i + 1) {
            s[1].0 = f32::NAN;
        }
    }
}

pub fn marked(s: &Segment) -> bool {
    s[1].0.is_nan()
}

/// Takes `path` over a marked piece and says so. An area goes along the `bottom`, where it has no height; a line
/// (`None`) is taken up again behind it.
pub fn jump(path: &mut PathBuilder, s: &Segment, bottom: Option<f32>, at: impl Fn((f32, f32)) -> Point<Pixels>) -> bool {
    if !marked(s) {
        return false;
    }
    match bottom {
        Some(bottom) => {
            path.line_to(at((s[0].0, bottom)));
            path.line_to(at((s[3].0, bottom)));
            path.line_to(at(s[3]));
        }
        None => path.move_to(at(s[3])),
    }
    true
}

/// The same piece from its end to its start.
pub fn reversed(s: &Segment) -> Segment {
    [s[3], s[1], s[2], s[0]]
}

/// After thinning: a point that stands only for holes is one. `thinned` has the newest first, as `rchunks` gives them.
pub fn keep(seconds: &[f32], bucket: usize, thinned: &mut [f32]) {
    for (v, chunk) in thinned.iter_mut().zip(seconds.rchunks(bucket)) {
        if chunk.iter().all(|v| v.is_nan()) {
            *v = f32::NAN;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{keep, mark, marked};
    use crate::chart::monotone::monotone;

    #[test]
    fn only_the_pieces_at_a_hole_are_left_out() {
        let values = [1., 2., f32::NAN, 3., 4., 5.];
        let points: Vec<(f32, f32)> = values.iter().enumerate().map(|(i, v)| (i as f32, if v.is_nan() { 0. } else { *v })).collect();
        let mut segments = monotone(&points);
        mark(&mut segments, |i| values[i].is_finite());
        assert_eq!(segments.iter().map(marked).collect::<Vec<_>>(), [false, true, true, false, false]);
    }

    #[test]
    fn a_thinned_point_is_a_hole_only_when_all_its_seconds_are() {
        let n = f32::NAN;
        let mut thinned = [9., 9., 9.];
        keep(&[1., n, n, n, 5.], 2, &mut thinned);
        assert!(thinned[0] == 9. && thinned[1].is_nan() && thinned[2] == 9.);
    }
}
