//! The pages supply the search terms. The default browser opens a complete address, so the choice of
//! search engine has to be made here, before handing it to Windows (69).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::app::TaskManager;
use crate::text;
use crate::win::shell;

pub struct Requested(pub String);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Engine {
    #[default]
    Bing,
    Google,
    DuckDuckGo,
    Custom,
}

impl Engine {
    const ALL: [Self; 4] = [Self::Bing, Self::Google, Self::DuckDuckGo, Self::Custom];

    fn label(self) -> &'static str {
        match self {
            Self::Bing => text::bing(),
            Self::Google => text::google(),
            Self::DuckDuckGo => text::duckduckgo(),
            Self::Custom => text::custom_url(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    engine: Engine,
    #[serde(deserialize_with = "read_custom_url")]
    custom_url: String,
}

// A damaged address must not discard the engine choice and send a custom search to Bing (69).
fn read_custom_url<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(value.as_str().unwrap_or_default().to_string())
}

impl Settings {
    pub fn label(&self) -> &'static str {
        self.engine.label()
    }

    fn url(&self, query: &str) -> Option<gpui_kit::http_client::Url> {
        let template = match self.engine {
            Engine::Bing => "https://www.bing.com/search?q={query}",
            Engine::Google => "https://www.google.com/search?q={query}",
            Engine::DuckDuckGo => "https://duckduckgo.com/?q={query}",
            Engine::Custom => self.custom_url.trim(),
        };
        shell::search_url(template, query)
    }

    pub fn open(&self, query: &str) {
        // A hand-edited address may be invalid. Never send the terms to another site in its place.
        let Some(url) = self.url(query) else { return };
        drop(crate::blocking::run("hypertask-search", move || shell::search_online(&url)));
    }

    // Switching to a preset keeps the last saved address, even if the edit in the hidden field is unfinished.
    fn selection(&self, input: &str) -> Option<Self> {
        let mut selection = self.clone();
        if self.engine == Engine::Custom {
            selection.custom_url = input.trim().to_string();
            selection.url("test")?;
        }
        Some(selection)
    }
}

pub struct SearchDialog {
    draft: Settings,
    input: Entity<InputState>,
    owner: WeakEntity<TaskManager>,
    pub save_button: FocusHandle, // fork: has the focus from the start
    _sub: Subscription,
}

impl SearchDialog {
    pub fn new(draft: Settings, owner: WeakEntity<TaskManager>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("https://example.com/search?q={query}"));
        input.update(cx, |s, cx| s.set_value(draft.custom_url.clone(), window, cx));
        let sub = cx.subscribe(&input, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let save_button = cx.focus_handle(); // fork: as above
        Self { draft, input, owner, save_button, _sub: sub }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.draft.selection(&self.input.read(cx).value()) else { return };
        let _ = self.owner.update(cx, |tm, cx| tm.set_search(search, cx));
        window.close_dialog(cx);
    }
}

impl Render for SearchDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let input = self.input.read(cx).value();
        let valid = self.draft.selection(&input).is_some();
        let custom = self.draft.engine == Engine::Custom;
        v_flex()
            .on_action(cx.listener(|this, _: &gpui_kit::component::dialog::Confirm, window, cx| this.save(window, cx))) // fork: Enter saves, as the lit button
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(text::search_engine_explained()))
            .child(
                RadioGroup::vertical("search-engines")
                    .flex_none()
                    .children(Engine::ALL.map(Engine::label))
                    .selected_index(Engine::ALL.iter().position(|e| *e == self.draft.engine))
                    .on_change(cx.listener(|this, index: &usize, window, cx| {
                        this.draft.engine = Engine::ALL[*index];
                        if this.draft.engine == Engine::Custom {
                            this.input.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    })),
            )
            .when(custom, |el| {
                let color = if valid || input.is_empty() { theme.muted_foreground } else { theme.warning };
                el.child(Input::new(&self.input))
                    .child(div().text_xs().text_color(color).child(text::search_url_hint()))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        crate::fork::dialog::enter( // fork: Enter presses it
                        Button::new("search-cancel")
                            .label(text::cancel())
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                        |window, cx| window.close_dialog(cx)) // fork: as above
                    )
                    .child(
                        Button::new("search-save")
                            .label(text::save())
                            .primary()
                            .track_focus(&self.save_button) // fork: as above
                            .disabled(!valid)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Engine, Settings};
    use crate::state::State;

    #[test]
    fn an_older_state_keeps_bing_and_each_engine_gets_the_same_terms() {
        assert_eq!(State::parse("{}").search.engine, Engine::Bing);
        let state = State::parse(r#"{"page":"services","search":{"engine":"unknown"}}"#);
        assert_eq!(state.page.as_deref(), Some("services"));
        assert_eq!(state.search.engine, Engine::Bing);
        for (engine, expected) in [
            (Engine::Bing, "https://www.bing.com/search?q=ab.exe+C%2B%2B"),
            (Engine::Google, "https://www.google.com/search?q=ab.exe+C%2B%2B"),
            (Engine::DuckDuckGo, "https://duckduckgo.com/?q=ab.exe+C%2B%2B"),
            (Engine::Custom, "https://example.com/search?q=ab.exe+C%2B%2B"),
        ] {
            let search = Settings { engine, custom_url: "https://example.com/search?q={query}".into() };
            let state = State { search, ..State::default() };
            let restored = State::parse(&state.to_json());
            assert_eq!(restored.search, state.search);
            assert_eq!(restored.search.url("ab.exe C++").unwrap().as_str(), expected);
        }
    }

    #[test]
    fn a_bad_custom_address_in_the_file_opens_nothing() {
        for file in [
            r#"{"search":{"engine":"custom","custom_url":"file:///tmp/{query}"}}"#,
            r#"{"search":{"engine":"custom","custom_url":null}}"#,
            r#"{"search":{"engine":"custom"}}"#,
        ] {
            assert!(State::parse(file).search.url("service").is_none());
        }
    }

    #[test]
    fn only_a_valid_custom_selection_replaces_the_saved_address() {
        let mut draft = Settings { engine: Engine::Custom, custom_url: "https://example.org/?q={query}".into() };
        assert!(draft.selection("https://example.com").is_none());
        let changed = draft.selection("  https://example.com/{query}  ").unwrap();
        assert_eq!(changed.custom_url, "https://example.com/{query}");
        draft.engine = Engine::Google;
        assert_eq!(draft.selection("unfinished").unwrap(), draft);
    }
}
