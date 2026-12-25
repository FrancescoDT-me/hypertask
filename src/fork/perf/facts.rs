//! What is said about a device between its chart and its programs, for the Task Manager layout: the live figures as
//! tiles, and what the device is as a quieter grid under them, on the same columns. The words are the original's
//! "label: value" lines, taken apart, so a line it adds shows up here too.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::palette::Palette;
use crate::text;

/// Four columns need this much room, in pixels; with less there are two.
const FOUR: f32 = 520.;
/// A value longer than this (an IPv6 address, an adapter's name) takes two columns.
const LONG: usize = 20;

/// A device's lines: those that change each second, and those that say what it is.
#[derive(Default)]
pub struct Facts {
    pub live: Vec<String>,
    pub fixed: Vec<String>,
}

/// "Speed: 2133 MT/s" as its label and its value.
fn split(line: &str) -> (&str, &str) {
    line.split_once(": ").unwrap_or(("", line))
}

/// How many columns the page has room for; `width` is 0 before the first frame. Three live figures get three.
fn columns(live: usize, width: f32) -> usize {
    match (width > 0. && width < FOUR, live) {
        (true, _) => 2,
        (false, 3) => 3,
        (false, _) => 4,
    }
}

/// How many of `cols` columns a live figure takes: two figures share the width of four.
fn live_span(live: usize, cols: usize) -> usize {
    cols.checked_div(live).unwrap_or(1).max(1)
}

/// `width` is the page's own, measured in every frame for the next one.
pub fn view(facts: &Facts, width: &Rc<Cell<f32>>, pal: &Palette) -> AnyElement {
    let cols = columns(facts.live.len(), width.get());
    let span = live_span(facts.live.len(), cols);
    let grid = || div().grid().grid_cols(cols as u16).gap_x_2();
    let live = (!facts.live.is_empty()).then(|| {
        grid().gap_y_2().children(facts.live.iter().map(|line| {
            let (label, value) = split(line);
            v_flex()
                .col_span(span as u16)
                .min_w_0()
                .px_3()
                .py_1p5()
                .rounded_lg()
                .bg(pal.tile_bg)
                .border_1()
                .border_color(pal.border)
                .child(div().text_xs().text_color(pal.text_secondary).truncate().child(label.to_string()))
                .child(
                    div()
                        .text_base()
                        .text_color(pal.text)
                        .font_features(text::tabular_digits())
                        .truncate()
                        .child(value.to_string()),
                )
        }))
    });
    let fixed = (!facts.fixed.is_empty()).then(|| {
        grid().gap_y_2().children(facts.fixed.iter().enumerate().map(|(i, line)| {
            let (label, value) = split(line);
            let tip = SharedString::from(line.clone());
            v_flex()
                .id(("fork-fact", i))
                .when(value.chars().count() > LONG, |el| el.col_span(2))
                .min_w_0()
                // under the tiles' words, not their edges
                .px_3()
                .child(div().text_xs().text_color(pal.text_tertiary).truncate().child(label.to_string()))
                .child(div().text_sm().text_color(pal.text_secondary).truncate().child(value.to_string()))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        }))
    });
    let slot = width.clone();
    let probe = canvas(move |bounds, _, _| slot.set(f32::from(bounds.size.width)), |_, _, _, _| {});
    div()
        .relative()
        .child(v_flex().gap_2().children(live).children(fixed))
        .child(div().absolute().inset_0().child(probe.size_full()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{columns, live_span, split};

    #[test]
    fn a_line_is_a_label_and_a_value() {
        assert_eq!(split("Speed: 2133 MT/s"), ("Speed", "2133 MT/s"));
        assert_eq!(split("IPv6 address: fe80::1"), ("IPv6 address", "fe80::1"));
        assert_eq!(split("nothing to split"), ("", "nothing to split"));
    }

    #[test]
    fn the_live_figures_fill_the_row() {
        assert_eq!((columns(4, 0.), live_span(4, 4)), (4, 1));
        assert_eq!((columns(3, 700.), live_span(3, 3)), (3, 1));
        assert_eq!((columns(2, 700.), live_span(2, 4)), (4, 2));
        assert_eq!((columns(4, 400.), live_span(4, 2)), (2, 1));
        assert_eq!(live_span(0, 4), 1);
    }
}
