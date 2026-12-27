//! The fork's own switches, kept in `fork.toml` beside HyperTask's own small files (`crate::state::config_dir`:
//! `%APPDATA%\hypertask`, or `$HYPERTASK_CONFIG_DIR` for a test copy). A separate file, so the original's files
//! (`state.json`, `rules.toml`) are never written by fork code.
//!
//! Every switch off means HyperTask as the original ships it. A missing or damaged file gives the defaults; a value of
//! the wrong type costs only that value. Read once at start, written on a thread of its own after each change.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

/// One switch of the fork's Settings page. The order is the page's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flag {
    // General
    KeepRecording,
    // Updates (phase 2)
    UpdateCheck,
    UpdatePrereleases,
    // Performance (phase 3): the parent switch and its children
    PerfAdvanced,
    GpuSplit,
    GpuEngines,
    CpuCores,
    KernelTime,
    MemoryByProgram,
    MemoryComposition,
    ReadWriteSplit,
    TimeWindow,
    Navigator,
    HoverCards,
    TopPrograms,
    Thresholds,
    TaskManagerLayout,
    // Sensors (phase 5)
    SensorsPawnio,
    SensorsNvapi,
}

impl Flag {
    pub const ALL: [Flag; 19] = [
        Flag::KeepRecording,
        Flag::UpdateCheck,
        Flag::UpdatePrereleases,
        Flag::PerfAdvanced,
        Flag::GpuSplit,
        Flag::GpuEngines,
        Flag::CpuCores,
        Flag::KernelTime,
        Flag::MemoryByProgram,
        Flag::MemoryComposition,
        Flag::ReadWriteSplit,
        Flag::TimeWindow,
        Flag::Navigator,
        Flag::HoverCards,
        Flag::TopPrograms,
        Flag::Thresholds,
        Flag::TaskManagerLayout,
        Flag::SensorsPawnio,
        Flag::SensorsNvapi,
    ];

    /// The children of "Advanced performance": they act only while it is on.
    pub const PERF_CHILDREN: [Flag; 13] = [
        Flag::GpuSplit,
        Flag::GpuEngines,
        Flag::CpuCores,
        Flag::KernelTime,
        Flag::MemoryByProgram,
        Flag::MemoryComposition,
        Flag::ReadWriteSplit,
        Flag::TimeWindow,
        Flag::Navigator,
        Flag::HoverCards,
        Flag::TopPrograms,
        Flag::Thresholds,
        Flag::TaskManagerLayout,
    ];

    /// The table of `fork.toml` it is written in.
    pub fn section(self) -> &'static str {
        match self {
            Flag::KeepRecording => "general",
            Flag::UpdateCheck | Flag::UpdatePrereleases => "updates",
            Flag::SensorsPawnio | Flag::SensorsNvapi => "sensors",
            _ => "performance",
        }
    }

    /// Its name in that table, which stays when the label is reworded.
    pub fn key(self) -> &'static str {
        match self {
            Flag::KeepRecording => "keep_recording",
            Flag::UpdateCheck => "daily_check",
            Flag::UpdatePrereleases => "prereleases",
            Flag::PerfAdvanced => "advanced",
            Flag::GpuSplit => "gpu_split",
            Flag::GpuEngines => "gpu_engines",
            Flag::CpuCores => "cpu_cores",
            Flag::KernelTime => "kernel_time",
            Flag::MemoryByProgram => "memory_by_program",
            Flag::MemoryComposition => "memory_composition",
            Flag::ReadWriteSplit => "read_write_split",
            Flag::TimeWindow => "time_window",
            Flag::Navigator => "navigator",
            Flag::HoverCards => "hover_cards",
            Flag::TopPrograms => "top_programs",
            Flag::Thresholds => "thresholds",
            Flag::TaskManagerLayout => "task_manager_layout",
            Flag::SensorsPawnio => "pawnio",
            Flag::SensorsNvapi => "nvapi",
        }
    }

    /// Off for every switch that changes what HyperTask does on its own: a fresh fork behaves as the original. The
    /// Performance children are on, so turning on their parent brings them; each can then be turned off. Not the
    /// kernel's share and the thresholds, which are for who looks for them.
    pub fn default_on(self) -> bool {
        Flag::PERF_CHILDREN.contains(&self) && !matches!(self, Flag::KernelTime | Flag::Thresholds)
    }

    fn index(self) -> usize {
        Flag::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }
}

/// What "Thresholds" watches: a level for each kind of device, percent (0: none), and how long one is above it before
/// Windows is asked to say so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// In the order of `Limits::KEYS`.
    pub levels: [u8; 4],
    pub seconds: u16,
}

impl Limits {
    pub const KEYS: [&str; 4] = ["cpu", "memory", "disk", "gpu"];
    pub const SECONDS: [u16; 7] = [5, 10, 20, 30, 60, 120, 300];
    const LOWEST: u8 = 50;
    const HIGHEST: u8 = 95;
    const STEP: u8 = 5;

    /// The next level up or down; under the lowest there is none.
    pub fn step(level: u8, up: bool) -> u8 {
        match (level, up) {
            (0, true) => Self::LOWEST,
            (0, false) => 0,
            (l, true) => (l + Self::STEP).min(Self::HIGHEST),
            (l, false) if l <= Self::LOWEST => 0,
            (l, false) => l - Self::STEP,
        }
    }

    pub fn step_seconds(now: u16, up: bool) -> u16 {
        let all = Self::SECONDS;
        let next = if up { all.iter().find(|s| **s > now) } else { all.iter().rev().find(|s| **s < now) };
        next.copied().unwrap_or(now)
    }

    /// A number that is missing, of another type or out of range gives the default for it alone.
    fn parse(table: Option<&toml::Table>) -> Limits {
        let mut limits = Limits::default();
        let number = |key: &str| table.and_then(|t| t.get(key)).and_then(toml::Value::as_integer);
        for (level, key) in limits.levels.iter_mut().zip(Self::KEYS) {
            if let Some(n) = number(key).and_then(|n| u8::try_from(n).ok()).filter(|n| *n <= 100) {
                *level = n;
            }
        }
        if let Some(n) = number("seconds").and_then(|n| u16::try_from(n).ok()).filter(|n| (1..=3600).contains(n)) {
            limits.seconds = n;
        }
        limits
    }
}

impl Default for Limits {
    /// A disk or a graphics card at its limit is at work, not in trouble: those two are off.
    fn default() -> Self {
        Self { levels: [90, 90, 0, 0], seconds: 30 }
    }
}

/// The value of every switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForkConfig {
    on: [bool; Flag::ALL.len()],
    pub limits: Limits,
}

impl Default for ForkConfig {
    fn default() -> Self {
        Self { on: Flag::ALL.map(Flag::default_on), limits: Limits::default() }
    }
}

impl ForkConfig {
    /// The switch as stored, whatever its parent says.
    pub fn get(&self, flag: Flag) -> bool {
        self.on[flag.index()]
    }

    pub fn set(&mut self, flag: Flag, on: bool) {
        self.on[flag.index()] = on;
    }

    /// Whether the feature acts: a Performance child only while "Advanced performance" is on.
    pub fn active(&self, flag: Flag) -> bool {
        self.get(flag) && (!Flag::PERF_CHILDREN.contains(&flag) || self.get(Flag::PerfAdvanced))
    }

    /// Text that is not TOML, or a table that is not one, gives the defaults; a missing value or one that is not
    /// `true`/`false` gives that switch's default and keeps the rest.
    pub fn parse(text: &str) -> ForkConfig {
        let mut config = ForkConfig::default();
        let Ok(table) = text.parse::<toml::Table>() else {
            return config;
        };
        for flag in Flag::ALL {
            let value = table
                .get(flag.section())
                .and_then(toml::Value::as_table)
                .and_then(|t| t.get(flag.key()))
                .and_then(toml::Value::as_bool);
            if let Some(on) = value {
                config.set(flag, on);
            }
        }
        config.limits = Limits::parse(table.get("thresholds").and_then(toml::Value::as_table));
        config
    }

    pub fn to_toml(self) -> String {
        let mut root = toml::Table::new();
        for flag in Flag::ALL {
            let section = root
                .entry(flag.section())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(t) = section {
                t.insert(flag.key().into(), toml::Value::Boolean(self.get(flag)));
            }
        }
        let mut limits = toml::Table::new();
        for (key, level) in Limits::KEYS.into_iter().zip(self.limits.levels) {
            limits.insert(key.into(), toml::Value::Integer(level.into()));
        }
        limits.insert("seconds".into(), toml::Value::Integer(self.limits.seconds.into()));
        root.insert("thresholds".into(), toml::Value::Table(limits));
        let mut text = String::from("# HyperTask fork: the switches of its Settings page. Off = HyperTask as the original.\n");
        text.push_str(&toml::to_string_pretty(&root).unwrap_or_default());
        text
    }
}

/// `fork.toml` in HyperTask's config folder; `None` keeps nothing.
pub fn path() -> Option<PathBuf> {
    crate::state::config_dir().map(|d| d.join("fork.toml"))
}

/// A small local file, read once on the way to the first frame, as `crate::state::load` reads `state.json`.
fn load() -> ForkConfig {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| ForkConfig::parse(&t)).unwrap_or_default()
}

/// Written whole to a temporary file and moved into place, so a crash half-way leaves the old file. Called on a
/// thread of its own, never the interface's.
pub fn save(config: &ForkConfig, path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, config.to_toml())?;
    std::fs::rename(&tmp, path)
}

static CURRENT: LazyLock<RwLock<ForkConfig>> = LazyLock::new(|| RwLock::new(load()));

/// The switches as they are now, for any part of the program. The first call reads the file.
pub fn current() -> ForkConfig {
    CURRENT.read().map(|c| *c).unwrap_or_default()
}

/// Whether a fork feature acts now (see `ForkConfig::active`).
pub fn active(flag: Flag) -> bool {
    current().active(flag)
}

/// Changes a switch for the running program; the caller writes the file.
pub fn set(flag: Flag, on: bool) -> ForkConfig {
    let mut guard = match CURRENT.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.set(flag, on);
    *guard
}

/// Changes the thresholds for the running program; the caller writes the file.
pub fn set_limits(limits: Limits) -> ForkConfig {
    let mut guard = match CURRENT.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.limits = limits;
    *guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thresholds_read_back_and_a_wrong_number_costs_only_itself() {
        let c = ForkConfig { limits: Limits { levels: [0, 85, 95, 50], seconds: 120 }, ..Default::default() };
        assert_eq!(ForkConfig::parse(&c.to_toml()), c);
        let l = ForkConfig::parse("[thresholds]\ncpu = 300\nmemory = \"x\"\ndisk = 70\nseconds = 0\n").limits;
        assert_eq!(l, Limits { levels: [90, 90, 70, 0], seconds: 30 });
    }

    #[test]
    fn a_level_steps_from_none_to_the_highest_and_back() {
        let up: Vec<u8> = std::iter::successors(Some(0), |l| Some(Limits::step(*l, true))).take(12).collect();
        assert_eq!((up[1], up[2], up[10], up[11]), (50, 55, 95, 95));
        assert_eq!((Limits::step(50, false), Limits::step(0, false), Limits::step(90, false)), (0, 0, 85));
        assert_eq!((Limits::step_seconds(30, true), Limits::step_seconds(5, false), Limits::step_seconds(45, false)), (60, 5, 30));
    }

    #[test]
    fn a_missing_or_damaged_file_gives_the_defaults() {
        assert_eq!(ForkConfig::parse(""), ForkConfig::default());
        assert_eq!(ForkConfig::parse("not = [toml"), ForkConfig::default());
        assert_eq!(ForkConfig::parse("\u{0}\u{1}garbage"), ForkConfig::default());
        // a section that is not a table
        assert_eq!(ForkConfig::parse("performance = 3"), ForkConfig::default());
    }

    #[test]
    fn the_defaults_behave_as_the_original() {
        let c = ForkConfig::default();
        for flag in Flag::ALL {
            assert!(!c.active(flag), "{flag:?} acts by default");
        }
        let mut c = c;
        c.set(Flag::PerfAdvanced, true);
        let off: Vec<Flag> = Flag::PERF_CHILDREN.into_iter().filter(|f| !c.active(*f)).collect();
        assert_eq!(off, [Flag::KernelTime, Flag::Thresholds]);
    }

    #[test]
    fn a_wrong_value_costs_only_that_switch() {
        let c = ForkConfig::parse("[performance]\nadvanced = true\ngpu_split = \"yes\"\ncpu_cores = false\n");
        assert!(c.get(Flag::PerfAdvanced));
        assert_eq!(c.get(Flag::GpuSplit), Flag::GpuSplit.default_on());
        assert!(!c.get(Flag::CpuCores));
        assert!(!c.get(Flag::UpdateCheck));
    }

    #[test]
    fn what_is_written_reads_back() {
        let mut c = ForkConfig::default();
        c.set(Flag::UpdateCheck, true);
        c.set(Flag::PerfAdvanced, true);
        c.set(Flag::KernelTime, true);
        c.set(Flag::SensorsNvapi, true);
        assert_eq!(ForkConfig::parse(&c.to_toml()), c);
    }

    #[test]
    fn performance_children_act_only_under_their_parent() {
        let mut c = ForkConfig::default();
        assert!(c.get(Flag::GpuSplit) && !c.active(Flag::GpuSplit));
        c.set(Flag::PerfAdvanced, true);
        assert!(c.active(Flag::GpuSplit));
        c.set(Flag::GpuSplit, false);
        assert!(!c.active(Flag::GpuSplit));
    }

    #[test]
    fn every_switch_has_its_own_place_in_the_file() {
        for (i, a) in Flag::ALL.iter().enumerate() {
            for b in &Flag::ALL[i + 1..] {
                assert!(a.section() != b.section() || a.key() != b.key(), "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn the_file_is_saved_and_read_back() {
        let dir = std::env::temp_dir().join(format!("hypertask-fork-test-{}", std::process::id()));
        let path = dir.join("sub").join("fork.toml");
        let mut c = ForkConfig::default();
        c.set(Flag::UpdatePrereleases, true);
        save(&c, &path).unwrap();
        let back = ForkConfig::parse(&std::fs::read_to_string(&path).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(back, c);
    }
}
