//! The two buttons of a question: before a program is ended, before Task Manager is replaced or put back. The kit puts the focus on the first one, Cancel, while
//! Enter always answers with the other: the lit button was not the one Enter pressed. Here the answer has the focus
//! from the start, and Enter presses whichever button has it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Cancel, Confirm, DialogFooter};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// `ok` is the answer's focus, to be taken as soon as the dialog is open.
pub fn footer(ok: &FocusHandle, cancel_text: &'static str, ok_text: &'static str, danger: bool) -> impl IntoElement + use<> {
    let focus = ok.clone();
    DialogFooter::new()
        .child(
            div()
                // Enter is the dialog's own "yes" wherever the focus is; on this button it is a "no"
                .on_action(|_: &Confirm, window, cx| window.dispatch_action(Box::new(Cancel), cx))
                .child(
                    Button::new("cancel")
                        .label(cancel_text)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(Cancel), cx)),
                ),
        )
        .child(Button::new("ok").label(ok_text).map(|b| if danger { b.danger() } else { b.primary() }).track_focus(ok).on_click(move |_, window, cx| {
            // a click with the focus on Cancel is still a "yes"
            focus.focus(window, cx);
            window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
        }))
}
