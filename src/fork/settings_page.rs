//! The fork's Settings page, last in the rail: one scrolling page of cards in sections (General, Performance, Sensors,
//! Updates, About), in rustyfiles' Settings style (`super::ui`). Each switch is written to `fork.toml` (`super::config`) on a
//! thread of its own; the page never waits on the file.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::config::{self, Flag, ForkConfig, Limits};
use super::ui;
use super::compat::{self, Compat};
use super::install::{self, ForkRelease};
use super::promote::{self, Promote};
use super::update::{self, Status};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::{format, text};

/// The switches whose feature is built. The others are kept and marked "Not active yet" until their phase lands
/// (`03_docs/piano_modifiche.md` of the fork).
const BUILT: &[Flag] = &[
    Flag::KeepRecording,
    Flag::UpdateCheck,
    Flag::UpdatePrereleases,
    Flag::PerfAdvanced,
    // memory by program
    Flag::MemoryByProgram,
    // memory composition
    Flag::MemoryComposition,
    // separate graphics cards
    Flag::GpuSplit,
    // heaviest programs
    Flag::TopPrograms,
    // zoom and navigation
    Flag::Navigator,
    // keep the last hour
    Flag::KeepCharts,
    // separate reads and writes
    Flag::ReadWriteSplit,
    // kernel time
    Flag::KernelTime,
    // gpu engines
    Flag::GpuEngines,
    // thresholds
    Flag::Thresholds,
    // details under the pointer
    Flag::HoverCards,
    // task manager layout
    Flag::TaskManagerLayout,
    // sensors
    Flag::SensorsPawnio,
    Flag::SensorsNvapi,
];

/// How often the page looks whether a scheduled update check is due (`update::due`): cheap, and a day is long.
const TICK: std::time::Duration = std::time::Duration::from_secs(60);
/// How often GitHub is asked again while a compatibility test runs (a run takes minutes).
const FOLLOW: std::time::Duration = std::time::Duration::from_secs(20);
/// Right after "Compatibility test", how long an older run of the same tag may still be the newest GitHub lists.
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(120);
/// How many times in a row GitHub may fail to answer before a test or a release being followed is given up: with
/// `FOLLOW` between them, about five minutes without a network.
const UNANSWERED: u32 = 15;

/// Which of the page's two columns starts at Updates (`SettingsView::opened`).
const UPDATES: usize = 1;

pub struct SettingsView {
    config: ForkConfig,
    palette: Palette,
    /// Animations are on, as the window last said.
    pub motion: bool,
    /// The "Advanced performance" card is open, showing its children.
    perf_open: bool,
    /// The original's card is open, showing the start of its changelog.
    notes_open: bool,
    /// The same for the fork's card.
    fork_notes_open: bool,
    scroll: ScrollHandle,
    /// A write is on its way, and another change came while it was.
    saving: bool,
    dirty: bool,
    /// Where the fork's move to a tag of the original stands, and whether "Update the fork" waits for its yes.
    promote: (String, Promote),
    promote_asked: bool,
    /// The fork's own release to install, and how that goes.
    release: Option<ForkRelease>,
    looked: Looked,
    install: Install,
}

/// How the last look for a release of the fork went; one that was found is in `SettingsView::release`.
#[derive(PartialEq, Eq)]
enum Looked {
    Not,
    Now,
    Done,
    Failed(String),
}

#[derive(PartialEq, Eq)]
enum Install {
    Idle,
    Working,
    Failed(String),
}

impl SettingsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // The daily check of the original's and the fork's releases: at start, then every `update::EVERY`, only while its switch is on.
        cx.spawn(async move |this, cx| {
            loop {
                if config::active(Flag::UpdateCheck) && update::due() && this.update(cx, |v, cx| v.check_updates(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(TICK).await;
                if this.upgrade().is_none() {
                    break;
                }
            }
        })
        .detach();
        Self { config: config::current(), palette: Palette::dark(None), motion: false, perf_open: false, notes_open: false, fork_notes_open: false, scroll: ScrollHandle::new(), saving: false, dirty: false,
            promote: (String::new(), Promote::Unknown), promote_asked: false, release: None, looked: Looked::Not, install: Install::Idle }
    }

    /// The page was just chosen: it opens at Updates while a new release waits, as the rail's arrow says; else at the top.
    pub fn opened(&mut self) {
        if update::waits() {
            self.scroll.scroll_to_top_of_item(UPDATES);
        } else {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
    }

    /// Looks for a new release of the original and of the fork now, on a thread of its own; the page shows "Checking" meanwhile.
    fn check_updates(&mut self, cx: &mut Context<Self>) {
        if !update::begin() {
            return;
        }
        self.check_release(cx);
        cx.notify();
        let prereleases = self.config.get(Flag::UpdatePrereleases);
        cx.spawn(async move |this, cx| {
            let found = crate::blocking::run("hypertask-fork-update", move || update::check(prereleases)).await;
            let _ = this.update(cx, |v, cx| {
                // a new release: where does its compatibility test stand (run before, or running)?
                if let Some(Status::Available(release)) = found {
                    v.lookup_compat(release.tag, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Looks for a release of the fork itself to install.
    fn check_release(&mut self, cx: &mut Context<Self>) {
        self.looked = Looked::Now;
        cx.spawn(async move |this, cx| {
            let found = crate::blocking::run("hypertask-fork-release", install::check).await;
            let _ = this.update(cx, |v, cx| {
                v.looked = Looked::Done;
                match found.unwrap_or_else(|| Err("the check stopped".into())) {
                    // not while one is being installed: the card names it
                    Ok(release) if v.install != Install::Working => {
                        update::set_fork_waits(release.is_some());
                        v.release = release;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        log::warn!("fork release check: {e}");
                        v.looked = Looked::Failed(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Install and restart": download, check, one UAC prompt; then the installed copy starts and this one quits.
    fn run_install(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.release.clone() else { return };
        if self.install == Install::Working {
            return;
        }
        self.install = Install::Working;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = crate::blocking::run("hypertask-fork-install", move || {
                install::install(&release)?;
                install::start_installed()
            })
            .await
            .unwrap_or_else(|| Err("the installer stopped".into()));
            let _ = this.update(cx, |v, cx| match done {
                Ok(()) => {
                    // as when the window closes: a trace session outlives its process unless it is stopped
                    crate::win::netetw::stop();
                    cx.quit();
                }
                Err(e) => {
                    v.install = Install::Failed(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn promote_state(&self, tag: &str) -> Promote {
        if self.promote.0 == tag { self.promote.1.clone() } else { Promote::Unknown }
    }

    /// Asks GitHub where the fork's move to `tag` stands, again every `FOLLOW` while its release is being built.
    fn follow_promote(&mut self, tag: String, cx: &mut Context<Self>) {
        if matches!(self.promote_state(&tag), Promote::Working | Promote::Building { .. }) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let (mut followed, mut unanswered) = (false, 0);
            loop {
                let t = tag.clone();
                let Some(found) = crate::blocking::run("hypertask-fork-promote", move || promote::lookup(&t)).await else {
                    break;
                };
                unanswered = if matches!(found, Promote::Error(_)) { unanswered + 1 } else { 0 };
                if followed && (1..UNANSWERED).contains(&unanswered) {
                    cx.background_executor().timer(FOLLOW).await;
                    continue;
                }
                let building = matches!(found, Promote::Building { .. });
                followed = building;
                let shown = this.update(cx, |v, cx| {
                    // the release appeared while the page watched: offer it
                    if found == Promote::Released && matches!(v.promote_state(&tag), Promote::Building { .. }) {
                        v.check_release(cx);
                    }
                    v.promote = (tag.clone(), found);
                    cx.notify();
                });
                if shown.is_err() || !building {
                    break;
                }
                cx.background_executor().timer(FOLLOW).await;
            }
        })
        .detach();
    }

    /// "Move the fork", after "Update the fork": the push to GitHub, then the release's build is followed.
    fn run_promote(&mut self, tag: String, cx: &mut Context<Self>) {
        self.promote_asked = false;
        if self.promote_state(&tag) == Promote::Working {
            return;
        }
        self.promote = (tag.clone(), Promote::Working);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let t = tag.clone();
            let done = crate::blocking::run("hypertask-fork-promote", move || promote::promote(&t))
                .await
                .unwrap_or_else(|| Err("the update stopped".into()));
            let _ = this.update(cx, |v, cx| {
                match done {
                    Ok(()) => {
                        v.promote.1 = Promote::Unknown;
                        v.follow_promote(tag, cx);
                    }
                    Err(e) => v.promote.1 = Promote::Error(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Under a release whose compatibility test passed: the fork's move to it, asked twice since it rewrites GitHub.
    fn promote_row(&self, tag: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(compat::status(tag), Compat::Passed { .. }) {
            return None;
        }
        let p = self.palette;
        let state = self.promote_state(tag);
        let asked = self.promote_asked;
        let (icon, line) = match &state {
            Promote::Unknown => return None,
            Promote::NotDone | Promote::Error(_) if asked => ("icons/badge-info.svg", text::fork_promote_confirm(tag)),
            Promote::NotDone => ("icons/git-fork.svg", text::fork_promote_offer(tag)),
            Promote::Working => (ui::WAITING, text::fork_promote_working(tag)),
            Promote::Building { .. } => (ui::WAITING, text::fork_promote_building().to_string()),
            Promote::BuildFailed { .. } => (ui::FAILED, text::fork_promote_build_failed().to_string()),
            Promote::Released => ("icons/circle-check.svg", text::fork_promote_released(tag)),
            Promote::Error(e) => (ui::FAILED, text::fork_promote_failed(e)),
        };
        let mut buttons = Vec::new();
        if matches!(state, Promote::NotDone | Promote::Error(_)) {
            let ask = |asked: bool| {
                let view = cx.entity().downgrade();
                move |_: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |v, cx| {
                        v.promote_asked = asked;
                        cx.notify();
                    });
                }
            };
            if asked {
                let (view, tag) = (cx.entity().downgrade(), tag.to_string());
                buttons.push(ui::button("fork-promote-yes", &p, text::fork_promote_yes(), true, true, move |_, cx| {
                    let tag = tag.clone();
                    let _ = view.update(cx, |v, cx| v.run_promote(tag, cx));
                }));
                buttons.push(ui::button("fork-promote-no", &p, text::cancel(), false, true, ask(false)));
            } else {
                buttons.push(ui::button("fork-promote", &p, text::fork_promote(), true, true, ask(true)));
            }
        }
        if let Some(url) = state.url().map(str::to_string) {
            buttons.push(ui::button("fork-promote-open", &p, text::fork_open_run(), false, true, move |_, _| {
                super::open_url_owned(url.clone())
            }));
        }
        let title = if icon == ui::FAILED { text::fork_promote_failed_title() } else { text::fork_promote_title() };
        Some(state_row(&p, icon, self.motion, title, line, buttons))
    }

    /// The fork's own release: the one to install, its header opening to what is new since this build, or how the last
    /// look for one went.
    fn release_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let Some(release) = &self.release else {
            let (icon, line) = match &self.looked {
                Looked::Not => ("icons/git-fork.svg", text::fork_update_not_checked().to_string()),
                Looked::Now => (ui::WAITING, text::fork_update_checking().to_string()),
                Looked::Done => ("icons/circle-check.svg", text::fork_release_up_to_date().to_string()),
                Looked::Failed(e) => ("icons/badge-alert.svg", text::fork_update_failed(e)),
            };
            let body = ui::state_body(&p, icon, self.motion, text::fork_this_title().into(), line.into(), div().into_any_element());
            return ui::shell(&p).child(body).into_any_element();
        };
        let version = release.tag.shown();
        let (icon, line) = match &self.install {
            Install::Idle => ("icons/circle-arrow-up.svg", text::fork_install_offer(&version)),
            Install::Working => (ui::WAITING, text::fork_installing(&version)),
            Install::Failed(e) => (ui::FAILED, text::fork_install_failed(&version, e)),
        };
        let view = cx.entity().downgrade();
        let button = ui::button("fork-install", &p, text::fork_install(), true, self.install != Install::Working, move |_, cx| {
            let _ = view.update(cx, |v, cx| v.run_install(cx));
        });
        let url = release.tag.url();
        let page = ui::button("fork-install-notes", &p, text::fork_release_notes(), false, true, move |_, _| super::open_url_owned(url.clone()));
        let control = h_flex().gap_2().items_center().child(page).child(button).into_any_element();
        let title = text::fork_this_title();
        let notes = update::notes_preview(&release.notes, 40);
        // while it is installed, or once that failed, the header says that with its ring or cross
        if notes.is_empty() || self.install != Install::Idle {
            return ui::shell(&p).child(ui::state_body(&p, icon, self.motion, title.into(), line.into(), control)).into_any_element();
        }
        let view = cx.entity().downgrade();
        let turn = move |_: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |v, cx| {
                v.fork_notes_open = !v.fork_notes_open;
                cx.notify();
            });
        };
        ui::expander("fork-this", &p, icon, title, None, Some(line), control, self.fork_notes_open, turn, vec![notes_text(&p, &notes)])
            .into_any_element()
    }

    pub fn set_look(&mut self, look: &Look, cx: &mut Context<Self>) {
        self.palette = look.palette;
        cx.notify();
    }

    fn toggle(&mut self, flag: Flag, cx: &mut Context<Self>) {
        self.config = config::set(flag, !self.config.get(flag));
        // turning the parent on opens it, so its children are seen
        if flag == Flag::PerfAdvanced && self.config.get(flag) {
            self.perf_open = true;
        }
        self.save(cx);
        // the check turned on, or pre-releases asked for or not: look again now
        if matches!(flag, Flag::UpdateCheck | Flag::UpdatePrereleases) && self.config.get(Flag::UpdateCheck) {
            self.check_updates(cx);
        }
        cx.notify();
    }

    /// Asks GitHub where the compatibility test for `tag` stands, once per check; follows it if it runs.
    fn lookup_compat(&mut self, tag: String, cx: &mut Context<Self>) {
        if compat::status(&tag).pending() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let t = tag.clone();
            let found = crate::blocking::run("hypertask-fork-compat", move || {
                compat::lookup_ours(&t)
            })
            .await;
            let Some(found) = found else { return };
            compat::set(&tag, found.clone());
            let _ = this.update(cx, |v, cx| {
                if found.pending() {
                    v.follow_compat(tag, cx);
                } else if matches!(found, Compat::Passed { .. }) {
                    v.follow_promote(tag, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Compatibility test": starts the fork's workflow through `gh`, or opens its Actions page without `gh`.
    fn run_compat(&mut self, tag: String, cx: &mut Context<Self>) {
        let now = compat::status(&tag);
        if now.pending() {
            return;
        }
        compat::set(&tag, Compat::Starting);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let t = tag.clone();
            match crate::blocking::run("hypertask-fork-compat", move || compat::start(&t)).await {
                Some(Ok(())) => {
                    let _ = this.update(cx, |v, cx| v.follow_compat(tag, cx));
                }
                Some(Err(e)) => {
                    compat::set(&tag, Compat::Error(e));
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
                None => {
                    // else it would say "Starting" for good, and could not be asked for again
                    compat::set(&tag, Compat::Error("gh stopped".into()));
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            }
        })
        .detach();
    }

    /// While the test runs, GitHub is asked again every `FOLLOW` until the run ends. Right after a start GitHub may
    /// still list an older run of the same tag first: "Starting" stays until the new run shows as running.
    fn follow_compat(&mut self, tag: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let since = std::time::Instant::now();
            let mut unanswered = 0;
            loop {
                cx.background_executor().timer(FOLLOW).await;
                let t = tag.clone();
                let found = crate::blocking::run("hypertask-fork-compat", move || compat::lookup(&t)).await;
                let found = found.unwrap_or_else(|| Compat::Error("gh stopped".into()));
                unanswered = if matches!(found, Compat::Error(_)) { unanswered + 1 } else { 0 };
                if (1..UNANSWERED).contains(&unanswered) {
                    continue;
                }
                let starting = compat::status(&tag) == Compat::Starting;
                let wait = starting && !matches!(found, Compat::Running { .. }) && since.elapsed() < START_WAIT;
                if !wait {
                    compat::set(&tag, found.clone());
                }
                let passed = !wait && matches!(found, Compat::Passed { .. });
                let shown = this.update(cx, |v, cx| {
                    if passed {
                        v.follow_promote(tag.clone(), cx);
                    }
                    cx.notify();
                });
                if shown.is_err() || (!wait && !found.pending()) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The compatibility test's row under a new release: its button, and "Open on GitHub" when there is a run to see.
    /// None until it is known that this PC may start it.
    fn compat_row(&self, tag: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        let state = compat::status(tag);
        let (icon, line) = match &state {
            Compat::Unknown | Compat::NotOurs => return None,
            Compat::NotRun => ("icons/list-checks.svg", text::fork_compat_offer(tag)),
            Compat::Starting => (ui::WAITING, text::fork_compat_starting().to_string()),
            Compat::Running { .. } => (ui::WAITING, text::fork_compat_running().to_string()),
            Compat::Passed { .. } => ("icons/circle-check.svg", text::fork_compat_passed().to_string()),
            Compat::Conflict { files, .. } => (ui::FAILED, text::fork_compat_conflict(tag, files)),
            Compat::Failed { step, line, .. } if line.is_empty() => (ui::FAILED, text::fork_compat_failed_step(step)),
            Compat::Failed { step, line, .. } => (ui::FAILED, text::fork_compat_failed(step, line)),
            // not an answer about compatibility: no red
            Compat::Error(e) => ("icons/badge-alert.svg", text::fork_compat_error(e)),
        };
        let mut buttons = Vec::new();
        if let Some(url) = state.url().map(str::to_string) {
            buttons.push(ui::button("fork-compat-open", &p, text::fork_open_run(), false, true, move |_, _| {
                super::open_url_owned(url.clone())
            }));
        }
        // once it passed, the next step is the fork's move: its button is the lit one
        let done = matches!(state, Compat::Passed { .. } | Compat::Conflict { .. } | Compat::Failed { .. });
        let label = if done { text::fork_compat_again() } else { text::fork_compat_start() };
        let (view, tested) = (cx.entity().downgrade(), tag.to_string());
        buttons.push(ui::button("fork-compat-test", &p, label, !done, !state.pending(), move |_, cx| {
            let tag = tested.clone();
            let _ = view.update(cx, |v, cx| v.run_compat(tag, cx));
        }));
        let title = if icon == ui::FAILED { text::fork_not_compatible() } else { text::fork_compat_test() };
        Some(state_row(&p, icon, self.motion, title, line, buttons))
    }

    /// The daily check's switch, with "Check now" beside it: one look for both the fork's and the original's releases.
    fn check_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let checking = update::status() == Status::Checking || self.looked == Looked::Now;
        let view = cx.entity().downgrade();
        let check = ui::button("fork-update-check-now", &p, text::fork_check_now(), false, !checking, move |_, cx| {
            let _ = view.update(cx, |v, cx| v.check_updates(cx));
        });
        let control = h_flex().gap_4().items_center().child(check).child(self.switch(Flag::UpdateCheck, cx)).into_any_element();
        let (title, desc) = words(Flag::UpdateCheck);
        ui::card(&p, flag_icon(Flag::UpdateCheck), title, marker(Flag::UpdateCheck), Some(desc), control)
    }

    /// What the last check of the original's releases found, with the release's button when there is one; the header
    /// opens to the start of the changelog. The compatibility test and the fork's move are the card's last rows, there
    /// with the changelog closed too: a failure is never folded away.
    fn update_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let status = update::status();
        let mut compat_row = None;
        let mut promote_row = None;
        let (icon, line, notes, controls): (&'static str, String, Option<String>, Vec<AnyElement>) = match &status {
            Status::NotChecked => ("icons/github.svg", text::fork_update_not_checked().into(), None, vec![]),
            Status::Checking => (ui::WAITING, text::fork_update_checking().into(), None, vec![]),
            Status::UpToDate { newest } => ("icons/circle-check.svg", text::fork_update_up_to_date(newest), None, vec![]),
            Status::Failed(error) => ("icons/badge-alert.svg", text::fork_update_failed(error), None, vec![]),
            Status::Available(release) => {
                let ours = compat::status(&release.tag) != Compat::NotOurs;
                let included = self.release.as_ref().is_some_and(|fork| fork.tag.version >= release.version);
                let line = if !ours && included {
                    text::fork_update_included(&release.tag)
                } else if !ours {
                    text::fork_update_later(&release.tag)
                } else if release.prerelease {
                    text::fork_update_available_pre(&release.tag)
                } else {
                    text::fork_update_available(&release.tag)
                };
                let url = release.url.clone();
                let notes_button = ui::button("fork-update-notes", &p, text::fork_release_notes(), false, true, move |_, _| {
                    super::open_url_owned(url.clone())
                });
                compat_row = self.compat_row(&release.tag, cx);
                promote_row = self.promote_row(&release.tag, cx);
                let preview = update::notes_preview(&release.notes, 12);
                ("icons/circle-arrow-up.svg", line, (!preview.is_empty()).then_some(preview), vec![notes_button])
            }
        };
        let control = h_flex().gap_2().items_center().children(controls).into_any_element();
        let card = match notes {
            Some(notes) => {
                let view = cx.entity().downgrade();
                let turn = move |_: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |v, cx| {
                        v.notes_open = !v.notes_open;
                        cx.notify();
                    });
                };
                let title = text::fork_original_title();
                ui::expander("fork-original", &p, icon, title, None, Some(line), control, self.notes_open, turn, vec![notes_text(&p, &notes)])
            }
            None => ui::shell(&p)
                .child(ui::state_body(&p, icon, self.motion, text::fork_original_title().into(), line.into(), control)),
        };
        card.children(compat_row).children(promote_row).into_any_element()
    }

    /// One writer at a time, writing the newest switches: quick clicks end with the file as the page shows it.
    fn save(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        if self.saving {
            return;
        }
        let Some(path) = config::path() else {
            return;
        };
        self.saving = true;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    if this.dirty {
                        this.dirty = false;
                        Some(this.config)
                    } else {
                        this.saving = false;
                        None
                    }
                });
                let Ok(Some(config)) = next else {
                    break;
                };
                let path = path.clone();
                let written = crate::blocking::run("hypertask-fork-save", move || config::save(&config, &path)).await;
                if let Some(Err(e)) = written {
                    log::warn!("could not write fork.toml: {e}");
                }
            }
        })
        .detach();
    }

    fn switch(&self, flag: Flag, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        ui::switch(SharedString::from(format!("fork-switch-{}-{}", flag.section(), flag.key())), &self.palette, self.config.get(flag), move |_, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(flag, cx));
        })
    }

    // thresholds
    /// Under its switch: each kind of device's level, and how long before the notification.
    fn limits(&self, dimmed: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (p, limits) = (self.palette, self.config.limits);
        let row = |id: &'static str, title: SharedString, value: String, ends: (bool, bool), next: fn(&mut Limits, usize, bool), i: usize| {
            let view = cx.entity().downgrade();
            let control = ui::stepper(id, &p, value, ends, move |up, _, cx| {
                let _ = view.update(cx, |v, cx| {
                    let mut limits = v.config.limits;
                    next(&mut limits, i, up);
                    v.config = config::set_limits(limits);
                    v.save(cx);
                    cx.notify();
                });
            });
            ui::sub(&p, title, None, None, dimmed, control)
        };
        let devices = [text::card_cpu(), text::card_memory(), text::tile_disk(), text::card_gpu()];
        let ids = ["fork-limit-cpu", "fork-limit-memory", "fork-limit-disk", "fork-limit-gpu"];
        let mut rows: Vec<AnyElement> = limits
            .levels
            .into_iter()
            .enumerate()
            .map(|(i, level)| {
                let value = if level == 0 { text::fork_off().to_string() } else { crate::perf::whole(&format::percent(level.into())) };
                let ends = (Limits::step(level, false) != level, Limits::step(level, true) != level);
                let title = text::fork_threshold(devices[i]).into();
                row(ids[i], title, value, ends, |l, i, up| l.levels[i] = Limits::step(l.levels[i], up), i)
            })
            .collect();
        let s = limits.seconds;
        let ends = (Limits::step_seconds(s, false) != s, Limits::step_seconds(s, true) != s);
        let next = |l: &mut Limits, _: usize, up: bool| l.seconds = Limits::step_seconds(l.seconds, up);
        rows.push(row("fork-limit-time", text::fork_notify_after().into(), text::fork_seconds(s), ends, next, 0));
        rows
    }

    fn card(&self, flag: Flag, cx: &mut Context<Self>) -> AnyElement {
        let (title, desc) = words(flag);
        ui::card(&self.palette, flag_icon(flag), title, marker(flag), Some(desc), self.switch(flag, cx))
    }
}

/// A card's further row for where something stands: its icon, title and line, and its buttons at the right.
fn state_row(p: &Palette, icon: &'static str, motion: bool, title: &'static str, line: String, buttons: Vec<AnyElement>) -> AnyElement {
    let control = h_flex().gap_2().flex_shrink_0().children(buttons).into_any_element();
    v_flex()
        .child(div().h(px(1.)).bg(p.divider))
        .child(ui::state_body(p, icon, motion, title.into(), line.into(), control))
        .into_any_element()
}

/// The start of a changelog, under the header of the card it belongs to.
fn notes_text(p: &Palette, notes: &str) -> AnyElement {
    div()
        .pl(px(56.))
        .pr_4()
        .py_2()
        .text_xs()
        .text_color(p.text_secondary)
        .whitespace_normal()
        .children(notes.lines().map(|l| div().min_h(px(8.)).child(l.to_string())).collect::<Vec<_>>())
        .into_any_element()
}

fn marker(flag: Flag) -> Option<&'static str> {
    (!BUILT.contains(&flag)).then(text::fork_not_active_yet)
}

fn flag_icon(flag: Flag) -> &'static str {
    match flag {
        Flag::KeepRecording => "icons/clock.svg",
        Flag::UpdateCheck => "icons/refresh-cw.svg",
        Flag::UpdatePrereleases => "icons/flask-conical.svg",
        Flag::PerfAdvanced => "icons/gauge.svg",
        Flag::SensorsPawnio => "icons/cpu.svg",
        Flag::SensorsNvapi => "icons/monitor.svg",
        _ => "icons/gauge.svg",
    }
}

/// A switch's title and description.
fn words(flag: Flag) -> (&'static str, &'static str) {
    match flag {
        Flag::KeepRecording => (text::fork_keep_recording(), text::fork_keep_recording_desc()),
        Flag::UpdateCheck => (text::fork_update_check(), text::fork_update_check_desc()),
        Flag::UpdatePrereleases => (text::fork_prereleases(), text::fork_prereleases_desc()),
        Flag::PerfAdvanced => (text::fork_perf_advanced(), text::fork_perf_advanced_desc()),
        Flag::GpuSplit => (text::fork_gpu_split(), text::fork_gpu_split_desc()),
        Flag::GpuEngines => (text::fork_gpu_engines(), text::fork_gpu_engines_desc()),
        Flag::KernelTime => (text::fork_kernel_time(), text::fork_kernel_time_desc()),
        Flag::MemoryByProgram => (text::fork_memory_by_program(), text::fork_memory_by_program_desc()),
        Flag::MemoryComposition => (text::fork_memory_composition(), text::fork_memory_composition_desc()),
        Flag::ReadWriteSplit => (text::fork_read_write_split(), text::fork_read_write_split_desc()),
        Flag::Navigator => (text::fork_navigator(), text::fork_navigator_desc()),
        Flag::KeepCharts => (text::fork_keep_charts(), text::fork_keep_charts_desc()),
        Flag::HoverCards => (text::fork_hover_cards(), text::fork_hover_cards_desc()),
        Flag::TopPrograms => (text::fork_top_programs(), text::fork_top_programs_desc()),
        Flag::Thresholds => (text::fork_thresholds(), text::fork_thresholds_desc()),
        Flag::TaskManagerLayout => (text::fork_task_manager_layout(), text::fork_task_manager_layout_desc()),
        Flag::SensorsPawnio => (text::fork_sensors_pawnio(), text::fork_sensors_pawnio_desc()),
        Flag::SensorsNvapi => (text::fork_sensors_nvapi(), text::fork_sensors_nvapi_desc()),
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut rows: Vec<AnyElement> = vec![
            div().text_xl().font_weight(FontWeight::SEMIBOLD).child(text::fork_settings()).into_any_element(),
            ui::section(&p, text::fork_general()),
            self.card(Flag::KeepRecording, cx),
        ];

        rows.push(ui::section(&p, text::tab_performance()));
        let parent_on = self.config.get(Flag::PerfAdvanced);
        let children = Flag::PERF_CHILDREN
            .iter()
            .flat_map(|&flag| {
                let (title, desc) = words(flag);
                let mut rows = vec![ui::sub(&p, title, marker(flag), Some(desc), !parent_on, self.switch(flag, cx))];
                // thresholds
                if flag == Flag::Thresholds && self.config.get(flag) {
                    rows.extend(self.limits(!parent_on, cx));
                }
                rows
            })
            .collect();
        let view = cx.entity().downgrade();
        let (title, desc) = words(Flag::PerfAdvanced);
        rows.push(ui::expander(
            "fork-perf-advanced",
            &p,
            flag_icon(Flag::PerfAdvanced),
            title,
            marker(Flag::PerfAdvanced),
            Some(desc),
            self.switch(Flag::PerfAdvanced, cx),
            self.perf_open,
            move |_, cx| {
                let _ = view.update(cx, |v, cx| {
                    v.perf_open = !v.perf_open;
                    cx.notify();
                });
            },
            children,
        ).into_any_element());

        rows.push(ui::section(&p, text::tab_sensors()));
        rows.push(self.card(Flag::SensorsPawnio, cx));
        rows.push(ui::link_row(&p, "fork-link-pawnio", "icons/download.svg", text::fork_pawnio_link().into(), Some(super::PAWNIO.into()), |_, _| {
            super::open_url(super::PAWNIO)
        }));
        rows.push(self.card(Flag::SensorsNvapi, cx));

        // from here on the second column (`UPDATES`)
        let above = std::mem::replace(&mut rows, vec![ui::section(&p, text::fork_updates())]);
        rows.push(self.check_card(cx));
        rows.push(self.card(Flag::UpdatePrereleases, cx));
        rows.push(self.release_card(cx));
        rows.push(self.update_status(cx));

        rows.push(ui::section(&p, text::fork_about()));
        let base = super::base_version();
        let based_on = if super::released() { text::fork_based_on(base) } else { text::fork_built_here(base) };
        rows.push(ui::info_row(
            &p,
            "icons/tag.svg",
            text::fork_version_title(),
            super::fork_version().into(),
            Some(based_on.into()),
        ));
        rows.push(ui::link_row(
            &p,
            "fork-link-fork",
            "icons/git-fork.svg",
            text::fork_repo_link().into(),
            Some(super::FORK_REPO.into()),
            |_, _| super::open_url(super::FORK_REPO),
        ));
        rows.push(ui::link_row(
            &p,
            "fork-link-upstream",
            "icons/github.svg",
            text::fork_upstream_link().into(),
            Some(super::UPSTREAM_REPO.into()),
            |_, _| super::open_url(super::UPSTREAM_REPO),
        ));
        rows.push(div().pt_1().into_any_element());
        if let Some((folder, installed)) = install::folders() {
            let folder = folder.display().to_string();
            let line = match installed {
                Some(dir) => text::fork_folder_test_copy(&folder, &dir.display().to_string()),
                None => text::fork_folder(&folder),
            };
            rows.push(ui::path_line(&p, "fork-folder", line, move |_, _| super::open_url_owned(folder.clone())));
        }
        if let Some(path) = config::path() {
            let folder = path.parent().unwrap_or(&path).display().to_string();
            let line = text::fork_saved_in(&path.display().to_string());
            rows.push(ui::path_line(&p, "fork-saved-in", line, move |_, _| super::open_url_owned(folder.clone())));
        }

        div()
            .id("fork-settings")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px_6()
            .py_5()
            // in the middle of a wide window: wider still, a switch is too far from its words
            .children([above, rows].map(|rows| v_flex().w_full().max_w(px(1100.)).mx_auto().gap_1().children(rows)))
    }
}
