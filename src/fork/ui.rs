//! The Settings page's building blocks, after rustyfiles' Settings (`crates/rf-app/src/settings_view.rs`: `switch`,
//! `card_body`, `shell`, `expander`, `sub`, `section`, `link_row`; MIT, (c) Özer Güzel). Rewritten for HyperTask's
//! `Palette`, without rustyfiles' search marks, liquid glass and long-description folding, so a setting looks the same
//! in both programs.

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::palette::Palette;
use crate::text;

/// rustyfiles' `theme::RADIUS` and `RADIUS_SM`.
pub const RADIUS: f32 = 8.;
pub const RADIUS_SM: f32 = 6.;
/// The narrowest the words of a row get before its control wraps under them (rustyfiles' `WORDS_MIN`).
const WORDS_MIN: f32 = 120.;

/// One of gpui-kit's embedded icons by its file, as the rail draws them (`icons/<name>.svg`).
pub fn icon(path: &'static str, size: f32, color: Hsla) -> Icon {
    Icon::new(IconName::Info).path(path).size(px(size)).text_color(color)
}

/// The icon of something that is still going on: a ring that turns, for as long as it is drawn.
pub const WAITING: &str = "icons/loader-circle.svg";

/// The icon of something that failed: a cross on a full red disc, told from the others by its shape too.
pub const FAILED: &str = "icons/circle-x.svg";

/// The icon of a state: `WAITING` turns, but with animations off; every other stands still.
pub fn state_icon(path: &'static str, size: f32, color: Hsla, motion: bool) -> AnyElement {
    let icon = icon(path, size, color);
    if path == WAITING && motion {
        let turning = Spinner::new().icon(icon).with_size(px(size)).color(color).ease(|t| t);
        return div().flex_shrink_0().child(turning).into_any_element();
    }
    icon.flex_shrink_0().into_any_element()
}

/// `FAILED` as it is drawn: the disc full, the cross in the colour of words on it.
fn failed_icon(p: &Palette, size: f32) -> AnyElement {
    h_flex()
        .size(px(size))
        .flex_shrink_0()
        .justify_center()
        .rounded_full()
        .bg(p.danger)
        .child(icon("icons/x.svg", size * 0.7, p.accent_text))
        .into_any_element()
}

/// A Windows 11 switch with its state word ("On"/"Off") on the left. Tab reaches it, a click flips it.
pub fn switch(id: impl Into<ElementId>, p: &Palette, on: bool, toggle: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let knob = if on { p.accent_text } else { p.text_secondary };
    let track = h_flex()
        .id(id.into())
        .w(px(40.))
        .h(px(20.))
        .px(px(3.))
        .items_center()
        .rounded_full()
        .border_1()
        .cursor_pointer()
        .tab_index(0)
        .when(on, |d| d.bg(p.accent).border_color(p.accent).justify_end())
        .when(!on, |d| d.border_color(p.text_secondary).hover(|s| s.bg(p.hover)))
        .child(div().size(px(12.)).rounded_full().bg(knob))
        .on_click(move |_, window, cx| toggle(window, cx));
    h_flex()
        .gap_3()
        .items_center()
        .child(div().text_sm().text_color(p.text_secondary).child(if on { text::fork_on() } else { text::fork_off() }))
        .child(track)
        .into_any_element()
}

/// A small outlined word after a title, as rustyfiles' "Experimental" pill: here, a switch whose feature is not built
/// yet (it is kept, and acts once its phase lands).
pub fn pill(p: &Palette, word: &'static str) -> Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .px(px(6.))
        .py(px(1.))
        .rounded_full()
        .border_1()
        .border_color(p.border)
        .text_size(px(10.))
        .text_color(p.text_secondary)
        .child(word)
}

/// A control after the words: it keeps its width, stays at the right end, and wraps to a line of its own in a narrow row.
fn beside(control: AnyElement) -> Div {
    h_flex().flex_shrink_0().max_w_full().ml_auto().child(control)
}

fn words(p: &Palette, title: impl IntoElement, marker: Option<&'static str>, desc: Option<SharedString>) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().min_w_0().whitespace_normal().text_sm().child(title))
                .when_some(marker, |r, m| r.child(pill(p, m))),
        )
        .when_some(desc, |c, d| c.child(div().text_xs().text_color(p.text_secondary).child(d)))
}

/// A card's row: icon, title (with an optional marker), description, and the control at the right.
pub fn card_body(
    p: &Palette,
    icon_path: &'static str,
    title: SharedString,
    marker: Option<&'static str>,
    desc: Option<SharedString>,
    control: Option<AnyElement>,
) -> Div {
    row(p, state_icon(icon_path, 18., p.text, false), title, marker, desc, control)
}

/// A card's row for something that may be going on (`state_icon`), or that went wrong (`FAILED`: its title is red too).
pub fn state_body(
    p: &Palette,
    icon_path: &'static str,
    motion: bool,
    title: SharedString,
    desc: SharedString,
    control: AnyElement,
) -> Div {
    if icon_path == FAILED {
        let title = div().text_color(p.danger).font_weight(FontWeight::SEMIBOLD).child(title);
        return row(p, failed_icon(p, 18.), title, None, Some(desc), Some(control));
    }
    row(p, state_icon(icon_path, 18., p.text, motion), title, None, Some(desc), Some(control))
}

fn row(
    p: &Palette,
    icon: AnyElement,
    title: impl IntoElement,
    marker: Option<&'static str>,
    desc: Option<SharedString>,
    control: Option<AnyElement>,
) -> Div {
    h_flex()
        .min_h(px(64.))
        .px_4()
        .py_3()
        .gap_x_4()
        .gap_y_2()
        .items_center()
        .flex_wrap()
        .child(
            h_flex()
                .flex_1()
                .min_w(px(WORDS_MIN + 34.))
                .gap_4()
                .items_center()
                .child(icon)
                .child(words(p, title, marker, desc)),
        )
        .children(control.map(beside))
}

/// The card around one setting, or around an expander and its children.
pub fn shell(p: &Palette) -> Div {
    v_flex().w_full().rounded(px(RADIUS)).bg(p.hover).border_1().border_color(p.border)
}

/// One setting with its control.
pub fn card(
    p: &Palette,
    icon_path: &'static str,
    title: &'static str,
    marker: Option<&'static str>,
    desc: Option<&'static str>,
    control: AnyElement,
) -> AnyElement {
    shell(p)
        .child(card_body(p, icon_path, title.into(), marker, desc.map(Into::into), Some(control)))
        .into_any_element()
}

/// A card that opens to show its children: the whole header opens and closes it, as Windows 11's own Settings do; the
/// control in the header keeps its press to itself. What the caller adds after it is seen open or closed.
#[allow(clippy::too_many_arguments)]
pub fn expander(
    id: &'static str,
    p: &Palette,
    icon_path: &'static str,
    title: &'static str,
    marker: Option<&'static str>,
    desc: Option<impl Into<SharedString>>,
    control: AnyElement,
    open: bool,
    toggle_open: impl Fn(&mut Window, &mut App) + 'static,
    children: Vec<AnyElement>,
) -> Div {
    let chevron = div()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .child(icon(if open { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" }, 14., p.text));
    let control = div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(control);
    let header_control = h_flex().gap_2().items_center().child(control).child(chevron).into_any_element();
    let head = div()
        .id(id)
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(|s| s.bg(p.pressed))
        .on_click(move |_, window, cx| toggle_open(window, cx))
        .child(card_body(p, icon_path, title.into(), marker, desc.map(Into::into), Some(header_control)));
    shell(p)
        .child(head)
        .when(open, |d| d.child(div().h(px(1.)).bg(p.divider)).child(v_flex().py_1().children(children)))
}

/// A child row inside an expander: no icon, indented under the parent's words. `dimmed` while the parent is off.
pub fn sub(
    p: &Palette,
    title: impl Into<SharedString>,
    marker: Option<&'static str>,
    desc: Option<&'static str>,
    dimmed: bool,
    control: AnyElement,
) -> AnyElement {
    h_flex()
        .min_h(px(48.))
        .pl(px(56.))
        .pr_4()
        .py_2()
        .gap_x_4()
        .gap_y_2()
        .items_center()
        .flex_wrap()
        .when(dimmed, |d| d.opacity(0.55))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(WORDS_MIN))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().min_w_0().whitespace_normal().text_sm().child(title.into()))
                        .when_some(marker, |r, m| r.child(pill(p, m))),
                )
                .when_some(desc, |c, d| c.child(div().text_xs().text_color(p.text_secondary).child(d))),
        )
        .child(beside(control))
        .into_any_element()
}

/// A section's title above its cards.
pub fn section(p: &Palette, title: &'static str) -> AnyElement {
    div()
        .pt_5()
        .pb_1()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text)
        .child(title)
        .into_any_element()
}

/// A quiet line under the cards that says where something is kept, and opens that folder: the same arrow as `link_row`.
pub fn path_line(p: &Palette, id: &'static str, line: String, run: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let hover = p.text_secondary;
    h_flex()
        .child(
            h_flex()
                .id(id)
                .min_w_0()
                .gap_2()
                .py_1()
                .items_center()
                .cursor_pointer()
                .text_xs()
                .text_color(p.text_tertiary)
                .hover(move |s| s.text_color(hover))
                .on_click(move |_, window, cx| run(window, cx))
                .child(div().min_w_0().whitespace_normal().child(line))
                .child(icon("icons/square-arrow-out-up-right.svg", 12., p.text_tertiary).flex_shrink_0()),
        )
        .into_any_element()
}

/// A card that opens something (a web page): the arrow at the right says it leaves HyperTask.
pub fn link_row(
    p: &Palette,
    id: &'static str,
    icon_path: &'static str,
    title: SharedString,
    desc: Option<SharedString>,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    shell(p)
        .id(id)
        .cursor_pointer()
        .hover(|s| s.bg(p.pressed))
        .on_click(move |_, window, cx| run(window, cx))
        .child(card_body(
            p,
            icon_path,
            title,
            None,
            desc,
            Some(icon("icons/square-arrow-out-up-right.svg", 14., p.text_secondary).into_any_element()),
        ))
        .into_any_element()
}

/// A card that only shows something: a title and its value at the right.
pub fn info_row(p: &Palette, icon_path: &'static str, title: &'static str, value: SharedString, desc: Option<SharedString>) -> AnyElement {
    shell(p)
        .child(card_body(
            p,
            icon_path,
            title.into(),
            None,
            desc,
            Some(div().text_sm().text_color(p.text_secondary).child(value).into_any_element()),
        ))
        .into_any_element()
}

/// A value between a minus and a plus.
pub fn stepper(
    id: &'static str,
    p: &Palette,
    value: String,
    (less, more): (bool, bool),
    step: impl Fn(bool, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let (down, up) = (step.clone(), step);
    h_flex()
        .gap_1()
        .items_center()
        .child(button((id, 0usize), p, "\u{2212}", false, less, move |window, cx| down(false, window, cx)))
        .child(div().w(px(64.)).text_center().text_sm().font_features(text::tabular_digits()).child(value))
        .child(button((id, 1usize), p, "+", false, more, move |window, cx| up(true, window, cx)))
        .into_any_element()
}

/// A small push button, as rustyfiles' Settings draw theirs; `accent` for the one the card asks for. Greyed and
/// deaf while `enabled` is false.
pub fn button(
    id: impl Into<ElementId>,
    p: &Palette,
    label: &'static str,
    accent: bool,
    enabled: bool,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg) = if accent { (p.accent, p.accent_text) } else { (p.tile_bg, p.text) };
    let hover = if accent { p.accent.opacity(0.85) } else { p.pressed };
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded(px(RADIUS_SM))
        .border_1()
        .border_color(p.border)
        .bg(bg)
        .text_color(fg)
        .text_sm()
        .whitespace_nowrap()
        .when(enabled, move |d| d.cursor_pointer().hover(move |s| s.bg(hover)).on_click(move |_, window, cx| run(window, cx)))
        .when(!enabled, |d| d.opacity(0.5))
        .child(label)
        .into_any_element()
}
