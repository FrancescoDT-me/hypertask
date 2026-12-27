//! Logical processors in the opened CPU card (66). The collector and the hardware list both use Windows' group
//! and index. A missing counter must not shift the class labels of all the processors after it.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::chart::sparkline::columns;
use crate::history::CoreChart;
use crate::look::Look;
use crate::win::hwinfo::{Core, CoreClass};
use crate::{format, text};

fn hybrid_classes(classes: &[Core]) -> &[Core] {
    if classes.windows(2).any(|pair| pair[0].class != pair[1].class) { classes } else { &[] }
}

fn label(group: u16, index: u16, grouped: bool, classes: &[Core]) -> String {
    let mut number = if grouped { format!("{group}:{index}") } else { index.to_string() };
    if let Ok(i) = classes.binary_search_by_key(&(group, index), |core| (core.group, core.index)) {
        number.push_str(match classes[i].class {
            CoreClass::Performance => " P",
            CoreClass::Efficiency => " E",
            CoreClass::LowPower => " LP-E",
        });
    }
    number
}

// Wrap at the card's actual width, including while the sidebar moves. On a many-core machine keep room for the
// numbers and scroll the extra rows rather than shrinking the plots to a few pixels.
fn tile_size(count: usize, height: f32) -> (f32, f32, f32) {
    let (width, rows) = match count {
        0..=8 => (190., 2.),
        9..=12 => (148., 3.),
        _ => (124., 4.),
    };
    let row = (height / rows).floor().clamp(56., 120.);
    (width, row, row * rows)
}

pub(super) fn grid(charts: &[CoreChart], classes: &[Core], height: f32, color: Hsla, look: &Look) -> AnyElement {
    let pal = &look.palette;
    if charts.is_empty() {
        return h_flex().h(px(height)).justify_center().text_color(pal.text_secondary).child(text::NO_VALUE).into_any_element();
    }
    let grouped = charts.iter().any(|c| c.group != 0);
    let classes = hybrid_classes(classes);
    let (width, row, limit) = tile_size(charts.len(), height);
    // Four across keeps a 16-thread CPU in four full rows. A narrower panel wraps at the minimum width.
    let columns_per_row = charts.len().div_ceil(4).max(4);
    let cpu = text::card_cpu();
    let tiles = charts.iter().map(|c| {
        let id = (usize::from(c.group) << 16) | usize::from(c.index);
        let name = label(c.group, c.index, grouped, classes);
        let load = c.series.values.last().copied().filter(|v| v.is_finite()).map(format::percent).unwrap_or_else(|| text::NO_VALUE.into());
        let tip = format!("{cpu} {name} · {load}");
        div()
            .flex_basis(relative(1. / columns_per_row as f32))
            .flex_grow(1.)
            .min_w(px(width))
            .h(px(row))
            .p(px(2.))
            .child(
                v_flex()
                    .id(("logical-processor", id))
                    .size_full()
                    .p_1()
                    .gap(px(2.))
                    .rounded_md()
                    .border_1()
                    .border_color(pal.divider)
                    .hover(|s| s.bg(pal.hover))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_color(pal.text_secondary).child(name))
                            .child(div().text_color(pal.text).child(load)),
                    )
                    // A minute of quads stepping with the samples, with no flow timer per processor.
                    .child(div().flex_1().min_h_0().bg(color.opacity(0.08)).child(columns(c.series.clone(), color))),
            )
    });
    v_flex()
        .w_full()
        .max_h(px(limit))
        .flex_none()
        .text_xs()
        .font_features(text::tabular_digits())
        .child(h_flex().w_full().flex_none().flex_wrap().children(tiles))
        .overflow_y_scrollbar()
        .id("logical-processors")
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Core, CoreClass, hybrid_classes, label, tile_size};

    #[test]
    fn repeated_indices_use_their_own_group_and_class() {
        let classes = [
            Core { group: 0, index: 0, class: CoreClass::Performance },
            Core { group: 1, index: 0, class: CoreClass::Efficiency },
            Core { group: 1, index: 3, class: CoreClass::LowPower },
        ];
        let hybrid = hybrid_classes(&classes);
        assert_eq!(label(0, 0, true, hybrid), "0:0 P");
        assert_eq!(label(1, 0, true, hybrid), "1:0 E");
        assert_eq!(label(1, 2, true, hybrid), "1:2");
        assert_eq!(label(1, 3, true, hybrid), "1:3 LP-E");
    }

    #[test]
    fn a_single_class_or_missing_hardware_needs_only_a_number() {
        let classes = [Core::default(), Core { index: 1, ..Core::default() }];
        assert_eq!(label(0, 1, false, hybrid_classes(&classes)), "1");
        assert_eq!(label(0, 2, false, hybrid_classes(&[])), "2");
    }

    #[test]
    fn many_processors_get_smaller_tiles_but_keep_a_readable_height() {
        let small = tile_size(4, 200.);
        let large = tile_size(64, 200.);
        assert!(large.0 < small.0 && large.1 < small.1);
        assert_eq!(tile_size(256, 200.), large);
        assert!(large.1 >= 56.);
        assert_eq!(large.2, large.1 * 4.);
        assert!(tile_size(64, 320.).1 > large.1);
    }
}
