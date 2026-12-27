//! The dialog that sets the shortcut key (issue 1): it records the keys pressed, says when Windows can't use them or
//! another program holds them, and saves them in HyperTask's Start menu shortcut (`win::shortcut`), off the UI thread.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::TaskManager;
use crate::text;
use crate::win::shortcut::{self, Hotkey, State};

pub struct ShortcutDialog {
    focus: FocusHandle,
    /// The key the Start menu shortcut has now.
    saved: Option<Hotkey>,
    /// The key just pressed, not saved yet.
    picked: Option<Hotkey>,
    /// A line under the keys: why they can't be used, or that another program has them.
    note: Option<SharedString>,
    /// A save or a removal is running.
    busy: bool,
    owner: WeakEntity<TaskManager>,
}

impl ShortcutDialog {
    pub fn new(saved: Option<Hotkey>, owner: WeakEntity<TaskManager>, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), saved, picked: None, note: None, busy: false, owner }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    fn key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        // a modifier pressed alone is the start of a combination; Esc, Tab and Enter keep their usual meaning
        if matches!(k.key.as_str(), "control" | "alt" | "shift" | "platform" | "escape" | "tab" | "enter") {
            return;
        }
        cx.stop_propagation();
        let m = &k.modifiers;
        match Hotkey::from_keys(m.control, m.alt, m.shift, m.platform, &k.key) {
            Some(key) => {
                self.picked = Some(key);
                self.note = None;
                // whether another program has the key: a quick system call, still not on the UI thread
                let job = crate::blocking::run("hypertask-hotkey-probe", move || shortcut::taken_elsewhere(key));
                cx.spawn(async move |this, cx| {
                    if job.await == Some(true) {
                        let _ = this.update(cx, |this, cx| {
                            if this.picked == Some(key) {
                                this.note = Some(text::shortcut_taken(&key.label()).into());
                                cx.notify();
                            }
                        });
                    }
                })
                .detach();
            }
            None => self.note = Some(text::shortcut_needs_ctrl_alt().into()),
        }
        cx.notify();
    }

    /// Runs a change of the Start menu shortcut, then tells the main window and closes the dialog; a failure stays in
    /// the dialog.
    fn change(
        &mut self,
        work: impl FnOnce() -> anyhow::Result<State> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        cx.notify();
        let job = crate::blocking::run("hypertask-shortcut", work);
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await.unwrap_or_else(|| Err(anyhow::anyhow!("the thread did not start")));
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(state) => {
                        let _ = this.owner.update(cx, |tm, cx| tm.set_shortcut(state, cx));
                        window.close_dialog(cx);
                    }
                    Err(e) => {
                        log::warn!("shortcut key: {e:#}");
                        this.note = Some(text::shortcut_failed(&format!("{e:#}")).into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.picked else { return };
        self.change(move || shortcut::set(key).map(|()| State::Ours(Some(key))), window, cx);
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change(|| shortcut::remove().map(|()| State::None), window, cx);
    }
}

impl Render for ShortcutDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let shown = self.picked.or(self.saved);
        let focused = self.focus.is_focused(window);
        let can_save = !self.busy && self.picked.is_some_and(|k| Some(k) != self.saved);
        let owner = cx.entity().downgrade(); // fork: for Enter on Remove
        v_flex()
            .when(can_save, |el| el.on_action(cx.listener(|this, _: &gpui_kit::component::dialog::Confirm, window, cx| this.save(window, cx)))) // fork: Enter saves, as the lit button
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(text::shortcut_explained()))
            .child(
                div()
                    .id("shortcut-keys")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key_down))
                    .on_click(cx.listener(|this, _, window, cx| this.focus(window, cx)))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if focused { theme.ring } else { theme.border })
                    .text_center()
                    .when_some(shown, |el, k| el.child(k.label()))
                    .when(shown.is_none(), |el| {
                        el.text_color(theme.muted_foreground).child(text::shortcut_press())
                    }),
            )
            .when_some(self.note.clone(), |el, note| {
                el.child(div().text_xs().text_color(theme.warning).child(note))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when(self.saved.is_some(), |el| {
                        el.child(
                            crate::fork::dialog::enter( // fork: Enter presses it
                            Button::new("shortcut-remove")
                                .label(text::remove())
                                .ghost()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                            move |window, cx| drop(owner.update(cx, |this, cx| if !this.busy { this.remove(window, cx) }))) // fork: as above
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        crate::fork::dialog::enter( // fork: Enter presses it
                        Button::new("shortcut-cancel")
                            .label(text::cancel())
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                        |window, cx| window.close_dialog(cx)) // fork: as above
                    )
                    .child(
                        Button::new("shortcut-save")
                            .label(text::save())
                            .primary()
                            .disabled(!can_save)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}
