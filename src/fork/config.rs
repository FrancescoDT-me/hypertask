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
    HoverCards,
    TopPrograms,
    Thresholds,
    TaskManagerLayout,
    // Sensors (phase 5)
    SensorsPawnio,
    SensorsNvapi,
}

impl Flag {
    pub const ALL: [Flag; 17] = [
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
        Flag::HoverCards,
        Flag::TopPrograms,
        Flag::Thresholds,
        Flag::TaskManagerLayout,
        Flag::SensorsPawnio,
        Flag::SensorsNvapi,
    ];

    /// The children of "Advanced performance": they act only while it is on.
    pub const PERF_CHILDREN: [Flag; 12] = [
        Flag::GpuSplit,
        Flag::GpuEngines,
        Flag::CpuCores,
        Flag::KernelTime,
        Flag::MemoryByProgram,
        Flag::MemoryComposition,
        Flag::ReadWriteSplit,
        Flag::TimeWindow,
        Flag::HoverCards,
        Flag::TopPrograms,
        Flag::Thresholds,
        Flag::TaskManagerLayout,
    ];

    /// The table of `fork.toml` it is written in.
    pub fn section(self) -> &'static str {
        match self {
            Flag::UpdateCheck | Flag::UpdatePrereleases => "updates",
            Flag::SensorsPawnio | Flag::SensorsNvapi => "sensors",
            _ => "performance",
        }
    }

    /// Its name in that table, which stays when the label is reworded.
    pub fn key(self) -> &'static str {
        match self {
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
            Flag::HoverCards => "hover_cards",
            Flag::TopPrograms => "top_programs",
            Flag::Thresholds => "thresholds",
            Flag::TaskManagerLayout => "task_manager_layout",
            Flag::SensorsPawnio => "pawnio",
            Flag::SensorsNvapi => "nvapi",
        }
    }

    /// Off for every switch that changes what HyperTask does on its own: a fresh fork behaves as the original. The
    /// Performance children are on, so turning on their parent brings them all; each can then be turned off.
    pub fn default_on(self) -> bool {
        Flag::PERF_CHILDREN.contains(&self)
    }

    fn index(self) -> usize {
        Flag::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }
}

/// The value of every switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForkConfig {
    on: [bool; Flag::ALL.len()],
}

impl Default for ForkConfig {
    fn default() -> Self {
        Self { on: Flag::ALL.map(Flag::default_on) }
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

#[cfg(test)]
mod tests {
    use super::*;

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
        c.set(Flag::KernelTime, false);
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
