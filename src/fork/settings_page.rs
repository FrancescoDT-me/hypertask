//! The fork's Settings page, last in the rail: one scrolling page of cards in sections (Updates, Performance, Sensors,
//! About), in rustyfiles' Settings style (`super::ui`). Each switch is written to `fork.toml` (`super::config`) on a
//! thread of its own; the page never waits on the file.

use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::config::{self, Flag, ForkConfig};
use super::ui;
use crate::look::Look;
use crate::look::palette::Palette;
use crate::text;

/// The switches whose feature is built. The others are kept and marked "Not active yet" until their phase lands
/// (`03_docs/piano_modifiche.md` of the fork).
const BUILT: &[Flag] = &[];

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
    pub fn new(_: &mut Context<Self>) -> Self {
        Self { config: config::current(), palette: Palette::dark(None), perf_open: false, saving: false, dirty: false }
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
        cx.notify();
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
