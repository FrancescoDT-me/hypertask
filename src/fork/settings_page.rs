//! The fork's Settings page, last in the rail: one scrolling page of cards in sections (Updates, Performance, Sensors,
//! About), in rustyfiles' Settings style (`super::ui`). Each switch is written to `fork.toml` (`super::config`) on a
//! thread of its own; the page never waits on the file.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::config::{self, Flag, ForkConfig};
use super::ui;
use super::compat::{self, Compat};
use super::update::{self, Status};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::text;

/// The switches whose feature is built. The others are kept and marked "Not active yet" until their phase lands
/// (`03_docs/piano_modifiche.md` of the fork).
const BUILT: &[Flag] = &[Flag::UpdateCheck, Flag::UpdatePrereleases];

/// How often the page looks whether a scheduled update check is due (`update::due`): cheap, and a day is long.
const TICK: std::time::Duration = std::time::Duration::from_secs(60);
/// How often GitHub is asked again while a compatibility test runs (a run takes minutes).
const FOLLOW: std::time::Duration = std::time::Duration::from_secs(20);
/// Right after "Compatibility test", how long an older run of the same tag may still be the newest GitHub lists.
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

pub struct SettingsView {
    config: ForkConfig,
    palette: Palette,
    /// The "Advanced performance" card is open, showing its children.
    perf_open: bool,
    /// A write is on its way, and another change came while it was.
    saving: bool,
    dirty: bool,
}

impl SettingsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // The daily check of the original's releases: at start, then every `update::EVERY`, only while its switch is on.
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
        Self { config: config::current(), palette: Palette::dark(None), perf_open: false, saving: false, dirty: false }
    }

    /// Looks for a new release of the original now, on a thread of its own; the page shows "Checking" meanwhile.
    fn check_updates(&mut self, cx: &mut Context<Self>) {
        if !update::begin() {
            return;
        }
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
                if compat::gh_ready() { compat::lookup(&t) } else { Compat::NoGh }
            })
            .await;
            let Some(found) = found else { return };
            compat::set(&tag, found.clone());
            let _ = this.update(cx, |v, cx| {
                if found.pending() {
                    v.follow_compat(tag, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Compatibility test": starts the fork's workflow through `gh`, or opens its Actions page without `gh`.
    fn run_compat(&mut self, tag: String, cx: &mut Context<Self>) {
        let now = compat::status(&tag);
        if now == Compat::NoGh {
            super::open_url_owned(compat::actions_url());
            return;
        }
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
                None => {}
            }
        })
        .detach();
    }

    /// While the test runs, GitHub is asked again every `FOLLOW` until the run ends. Right after a start GitHub may
    /// still list an older run of the same tag first: "Starting" stays until the new run shows as running.
    fn follow_compat(&mut self, tag: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let since = std::time::Instant::now();
            loop {
                cx.background_executor().timer(FOLLOW).await;
                let t = tag.clone();
                let Some(found) = crate::blocking::run("hypertask-fork-compat", move || compat::lookup(&t)).await else {
                    break;
                };
                let starting = compat::status(&tag) == Compat::Starting;
                let wait = starting && !matches!(found, Compat::Running { .. }) && since.elapsed() < START_WAIT;
                if !wait {
                    compat::set(&tag, found.clone());
                }
                if this.update(cx, |_, cx| cx.notify()).is_err() || (!wait && !found.pending()) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The compatibility test's line under a new release, with "Open on GitHub" when there is a run to see.
    fn compat_row(&self, tag: &str) -> Option<AnyElement> {
        let p = self.palette;
        let state = compat::status(tag);
        let (icon, line) = match &state {
            Compat::Unknown | Compat::NotRun => return None,
            Compat::NoGh => ("icons/badge-info.svg", text::fork_compat_no_gh().to_string()),
            Compat::Starting => ("icons/refresh-cw.svg", text::fork_compat_starting().to_string()),
            Compat::Running { .. } => ("icons/refresh-cw.svg", text::fork_compat_running().to_string()),
            Compat::Passed { .. } => ("icons/circle-check.svg", text::fork_compat_passed().to_string()),
            Compat::Conflict { files, .. } => ("icons/badge-alert.svg", text::fork_compat_conflict(tag, files)),
            Compat::Failed { step, line, .. } if line.is_empty() => ("icons/badge-alert.svg", text::fork_compat_failed_step(step)),
            Compat::Failed { step, line, .. } => ("icons/badge-alert.svg", text::fork_compat_failed(step, line)),
            Compat::Error(e) => ("icons/badge-alert.svg", text::fork_compat_error(e)),
        };
        let open = state.url().map(|url| {
            let url = url.to_string();
            ui::button("fork-compat-open", &p, text::fork_open_run(), false, true, move |_, _| super::open_url_owned(url.clone()))
        });
        Some(
            h_flex()
                .pl(px(22.))
                .pr_4()
                .py_2()
                .gap_4()
                .items_center()
                .child(ui::icon(icon, 16., p.text_secondary).flex_shrink_0())
                .child(div().flex_1().min_w_0().whitespace_normal().text_sm().child(line))
                .children(open)
                .into_any_element(),
        )
    }

    /// What the last check of the original's releases found, with "Check now" or the release's buttons, and the start
    /// of its changelog when there is one to offer.
    fn update_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let status = update::status();
        let checking = status == Status::Checking;
        let view = cx.entity().downgrade();
        let check = ui::button("fork-update-check-now", &p, text::fork_check_now(), false, !checking, move |_, cx| {
            let _ = view.update(cx, |v, cx| v.check_updates(cx));
        });
        let mut compat_row = None;
        let (icon, line, notes, controls): (&'static str, String, Option<String>, Vec<AnyElement>) = match &status {
            Status::NotChecked => ("icons/refresh-cw.svg", text::fork_update_not_checked().into(), None, vec![check]),
            Status::Checking => ("icons/refresh-cw.svg", text::fork_update_checking().into(), None, vec![check]),
            Status::UpToDate { newest } => ("icons/circle-check.svg", text::fork_update_up_to_date(newest), None, vec![check]),
            Status::Failed(error) => ("icons/badge-alert.svg", text::fork_update_failed(error), None, vec![check]),
            Status::Available(release) => {
                let line = if release.prerelease {
                    text::fork_update_available_pre(&release.tag)
                } else {
                    text::fork_update_available(&release.tag)
                };
                let url = release.url.clone();
                let notes_button = ui::button("fork-update-notes", &p, text::fork_release_notes(), false, true, move |_, _| {
                    super::open_url_owned(url.clone())
                });
                let tag = release.tag.clone();
                let view = cx.entity().downgrade();
                let test_button =
                    ui::button("fork-compat-test", &p, text::fork_compat_test(), true, !compat::status(&tag).pending(), move |_, cx| {
                        let tag = tag.clone();
                        let _ = view.update(cx, |v, cx| v.run_compat(tag, cx));
                    });
                compat_row = self.compat_row(&release.tag);
                let preview = update::notes_preview(&release.notes, 12);
                ("icons/circle-arrow-up.svg", line, (!preview.is_empty()).then_some(preview), vec![test_button, notes_button, check])
            }
        };
        let control = h_flex().gap_2().items_center().children(controls).into_any_element();
        ui::shell(&p)
            .child(ui::card_body(&p, icon, text::fork_original_title().into(), None, Some(line.into()), Some(control)))
            .when_some(compat_row, |c, row| c.child(div().h(px(1.)).bg(p.divider)).child(row))
            .when_some(notes, |c, notes| {
                c.child(div().h(px(1.)).bg(p.divider)).child(
                    div()
                        .pl(px(56.))
                        .pr_4()
                        .py_3()
                        .text_xs()
                        .text_color(p.text_secondary)
                        .whitespace_normal()
                        .children(notes.lines().map(|l| div().min_h(px(8.)).child(l.to_string())).collect::<Vec<_>>()),
                )
            })
            .into_any_element()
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

    fn card(&self, flag: Flag, cx: &mut Context<Self>) -> AnyElement {
        let (title, desc) = words(flag);
        ui::card(&self.palette, flag_icon(flag), title, marker(flag), Some(desc), self.switch(flag, cx))
    }
}

fn marker(flag: Flag) -> Option<&'static str> {
    (!BUILT.contains(&flag)).then(text::fork_not_active_yet)
}

fn flag_icon(flag: Flag) -> &'static str {
    match flag {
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
        Flag::UpdateCheck => (text::fork_update_check(), text::fork_update_check_desc()),
        Flag::UpdatePrereleases => (text::fork_prereleases(), text::fork_prereleases_desc()),
        Flag::PerfAdvanced => (text::fork_perf_advanced(), text::fork_perf_advanced_desc()),
        Flag::GpuSplit => (text::fork_gpu_split(), text::fork_gpu_split_desc()),
        Flag::GpuEngines => (text::fork_gpu_engines(), text::fork_gpu_engines_desc()),
        Flag::CpuCores => (text::fork_cpu_cores(), text::fork_cpu_cores_desc()),
        Flag::KernelTime => (text::fork_kernel_time(), text::fork_kernel_time_desc()),
        Flag::MemoryByProgram => (text::fork_memory_by_program(), text::fork_memory_by_program_desc()),
        Flag::MemoryComposition => (text::fork_memory_composition(), text::fork_memory_composition_desc()),
        Flag::ReadWriteSplit => (text::fork_read_write_split(), text::fork_read_write_split_desc()),
        Flag::TimeWindow => (text::fork_time_window(), text::fork_time_window_desc()),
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
            ui::section(&p, text::fork_updates()),
        ];
        rows.push(self.card(Flag::UpdateCheck, cx));
        rows.push(self.card(Flag::UpdatePrereleases, cx));
        rows.push(self.update_status(cx));

        rows.push(ui::section(&p, text::tab_performance()));
        let parent_on = self.config.get(Flag::PerfAdvanced);
        let children = Flag::PERF_CHILDREN
            .iter()
            .map(|&flag| {
                let (title, desc) = words(flag);
                ui::sub(&p, title, Some(desc), !parent_on, self.switch(flag, cx))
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
        ));

        rows.push(ui::section(&p, text::tab_sensors()));
        rows.push(self.card(Flag::SensorsPawnio, cx));
        rows.push(self.card(Flag::SensorsNvapi, cx));

        rows.push(ui::section(&p, text::fork_about()));
        rows.push(ui::info_row(
            &p,
            "icons/tag.svg",
            text::fork_version_title(),
            super::fork_version().into(),
            Some(text::fork_based_on(super::base_version()).into()),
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
        rows.push(
            div()
                .pt_2()
                .text_xs()
                .text_color(p.text_tertiary)
                .child(text::fork_saved_in(&config::path().map(|p| p.display().to_string()).unwrap_or_default()))
                .into_any_element(),
        );

        div()
            .id("fork-settings")
            .size_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(v_flex().w_full().max_w(px(860.)).gap_1().children(rows))
    }
}
