//! What a hover card says beside the chart's own value (`hover.rs`): for each of the last hour's seconds the time of
//! day, the three programs that used each device the most, and the two figures a device's one line hides (a disk's
//! reads and writes, the network's received and sent, a graphics card's own and shared memory).
//!
//! Counted from the newest, a second here is the same one as in the original's histories: each list grows exactly when
//! the device's history does. Kept only while the option is on, and small: about 800 KB for an hour of seven devices.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui_kit::SharedString;
use windows::Win32::System::SystemInformation::GetLocalTime;

use super::{Of, is_system, luid_in, program_label, top};
use crate::app::Device;
use crate::history::RETAINED;
use crate::snapshot::{ProcInfo, Snapshot};
use crate::text;

/// How many programs a second keeps for each device.
pub const NAMED: usize = 3;
/// In place of a program's number: there was none.
const NOBODY: u16 = u16::MAX;
/// The system's memory among the programs' names; no file is called this.
const SYSTEM: &str = "\0system";

type Top = [(u16, f32); NAMED];
pub const NO_ONE: Top = [(NOBODY, 0.0); NAMED];

/// A program and what it used, in the device's unit (`top::figure`).
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub name: SharedString,
    pub used: f64,
}

#[derive(Clone, Default)]
pub struct Past {
    /// Seconds since midnight, local time.
    pub(super) times: VecDeque<u32>,
    pub(super) names: Vec<SharedString>,
    pub(super) numbers: HashMap<String, u16>,
    pub(super) tops: HashMap<Of, VecDeque<Top>>,
    pub(super) pairs: HashMap<Of, VecDeque<(f32, f32)>>,
}

/// Windows counts a process's reads and writes but not where they go: every disk has the same programs.
fn whose(of: Of) -> Of {
    match of {
        Of::Device(Device::Disk(_)) => Of::Device(Device::Disk(u32::MAX)),
        _ => of,
    }
}

pub fn keep<T>(list: &mut VecDeque<T>, v: T) {
    if list.len() == RETAINED {
        list.pop_front();
    }
    list.push_back(v);
}

pub fn back<T>(list: &VecDeque<T>, back: usize) -> Option<&T> {
    list.len().checked_sub(back + 1).and_then(|i| list.get(i))
}

pub fn now() -> u32 {
    let t = unsafe { GetLocalTime() };
    u32::from(t.wHour) * 3600 + u32::from(t.wMinute) * 60 + u32::from(t.wSecond)
}

/// "23:04:09".
pub fn clock(secs: u32) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

impl Past {
    /// Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            if !self.times.is_empty() {
                *self = Self::default();
            }
            return;
        }
        self.push_at(now(), snap);
    }

    fn push_at(&mut self, time: u32, snap: &Snapshot) {
        keep(&mut self.times, time);
        let d = &snap.devices;
        let network = d.net_rx_bps.zip(d.net_tx_bps);
        // the devices whose histories grow with this snapshot
        let mut of: Vec<Of> = vec![Of::Device(Device::Cpu), whose(Of::Device(Device::Disk(0)))];
        of.extend((snap.mem_total > 0).then_some(Of::Device(Device::Memory)));
        of.extend(network.map(|_| Of::Device(Device::Network)));
        of.extend(d.gpu.map(|_| Of::Device(Device::Gpu)));

        let mut programs: HashMap<String, (&ProcInfo, Vec<f64>)> = HashMap::new();
        let mut in_programs = 0;
        for p in snap.procs.iter().filter(|p| p.pid != 0) {
            let uses = &mut programs.entry(p.name.to_lowercase()).or_insert_with(|| (p, vec![0.0; of.len()])).1;
            for (sum, of) in uses.iter_mut().zip(&of) {
                if *of == Of::Device(Device::Memory) {
                    if is_system(p) {
                        continue;
                    }
                    in_programs += p.memory;
                }
                *sum += top::used(p, *of).unwrap_or(0.0);
            }
        }
        for (i, of) in of.iter().enumerate() {
            let mut heaviest: Vec<(&str, Option<&ProcInfo>, f64)> =
                programs.iter().map(|(name, (p, uses))| (name.as_str(), Some(*p), uses[i])).collect();
            if *of == Of::Device(Device::Memory) {
                heaviest.push((SYSTEM, None, snap.mem_used.saturating_sub(in_programs) as f64));
            }
            self.keep_top(*of, heaviest);
        }

        // the graphics cards one by one, as `gpu::Gpus::push` keeps their loads
        let mut present = HashSet::new();
        if d.fork.gpus.is_some() {
            let by_pid: HashMap<u32, &ProcInfo> = snap.procs.iter().map(|p| (p.pid, p)).collect();
            for m in &d.gpu_memory {
                let Some(luid) = luid_in(&m.adapter) else { continue };
                if !present.insert(luid) {
                    continue;
                }
                let mut uses: HashMap<String, (&ProcInfo, f64)> = HashMap::new();
                for u in d.fork.gpu_programs.iter().flatten().filter(|u| u.luid == luid) {
                    if let Some(p) = by_pid.get(&u.pid) {
                        uses.entry(p.name.to_lowercase()).or_insert((p, 0.0)).1 += f64::from(u.percent);
                    }
                }
                self.keep_top(Of::Card(luid), uses.iter().map(|(name, (p, v))| (name.as_str(), Some(*p), *v)).collect());
                let mine = d.gpu_memory.iter().filter(|m| luid_in(&m.adapter) == Some(luid));
                let (own, shared) = mine.fold((0, 0), |(o, s), m| (o + m.dedicated, s + m.shared));
                keep(self.pairs.entry(Of::Card(luid)).or_default(), (own as f32, shared as f32));
            }
        }
        for disk in &d.disks {
            let pair = (disk.read_bps as f32, disk.write_bps as f32);
            keep(self.pairs.entry(Of::Device(Device::Disk(disk.number))).or_default(), pair);
        }
        if let Some((rx, tx)) = network {
            let pair = (rx.saturating_mul(8) as f32, tx.saturating_mul(8) as f32);
            keep(self.pairs.entry(Of::Device(Device::Network)).or_default(), pair);
        }
        // a disk or a card taken out leaves the lists, as it leaves the histories
        let is_there = |of: &Of| match of {
            Of::Card(luid) => d.fork.gpus.is_none() || present.contains(luid),
            Of::Device(Device::Disk(n)) => *n == u32::MAX || d.disks.iter().any(|disk| disk.number == *n),
            Of::Device(_) => true,
        };
        self.tops.retain(|of, _| is_there(of));
        self.pairs.retain(|of, _| is_there(of));
    }

    fn keep_top(&mut self, of: Of, mut uses: Vec<(&str, Option<&ProcInfo>, f64)>) {
        // what would read as nothing is not a use
        let percent = matches!(of, Of::Device(Device::Cpu | Device::Gpu) | Of::Card(_));
        uses.retain(|u| u.2 >= if percent { 0.05 } else { 1.0 });
        uses.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0)));
        let mut top = NO_ONE;
        for (slot, (name, p, used)) in top.iter_mut().zip(uses) {
            *slot = (self.number(name, p), if percent { used.min(100.0) } else { used } as f32);
        }
        keep(self.tops.entry(of).or_default(), top);
    }

    fn number(&mut self, name: &str, p: Option<&ProcInfo>) -> u16 {
        self.number_as(name, || p.map_or_else(|| text::fork_mem_system().into(), program_label))
    }

    pub(super) fn number_as(&mut self, name: &str, label: impl FnOnce() -> SharedString) -> u16 {
        if let Some(&n) = self.numbers.get(name) {
            return n;
        }
        // full after 65,535 different programs: a new one is then left out rather than given another's name
        let n = u16::try_from(self.names.len()).unwrap_or(NOBODY);
        if n != NOBODY {
            self.names.push(label());
            self.numbers.insert(name.to_string(), n);
        }
        n
    }

    /// The time of day `n` seconds back.
    pub fn time(&self, n: usize) -> Option<u32> {
        back(&self.times, n).copied()
    }

    /// The programs that used the device the most then, the heaviest first.
    pub fn top(&self, of: Of, n: usize) -> Vec<Use> {
        let top = self.tops.get(&whose(of)).and_then(|list| back(list, n));
        top.into_iter()
            .flatten()
            .filter_map(|&(number, used)| Some(Use { name: self.names.get(usize::from(number))?.clone(), used: used.into() }))
            .collect()
    }

    /// A disk's reads and writes (bytes per second), the network's received and sent (bits per second), a graphics
    /// card's own and shared memory in use (bytes).
    pub fn pair(&self, of: Of, n: usize) -> Option<(f32, f32)> {
        self.pairs.get(&of).and_then(|list| back(list, n)).copied().filter(|p| p.0.is_finite() && p.1.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::{NAMED, Past, Top, clock, keep};
    use crate::app::Device;
    use crate::fork::perf::Of;
    use crate::history::RETAINED;
    use std::collections::VecDeque;

    const CPU: Of = Of::Device(Device::Cpu);

    #[test]
    fn the_time_of_day_is_written_whole() {
        assert_eq!(clock(0), "00:00:00");
        assert_eq!(clock(23 * 3600 + 4 * 60 + 9), "23:04:09");
    }

    #[test]
    fn a_second_keeps_its_heaviest_programs_in_order() {
        let mut p = Past::default();
        p.keep_top(CPU, vec![("a", None, 1.0), ("b", None, 40.0), ("c", None, 0.01), ("d", None, 7.0), ("e", None, 3.0)]);
        p.keep_top(CPU, vec![("c", None, 0.01)]);
        assert!(p.top(CPU, 0).is_empty(), "next to nothing is not a use");
        let used: Vec<f64> = p.top(CPU, 1).iter().map(|u| u.used).collect();
        assert_eq!(used, [40.0, 7.0, 3.0]);
        assert!(p.top(CPU, 2).is_empty(), "before the first second");
        assert!(p.top(Of::Card(1), 0).is_empty());
    }

    #[test]
    fn every_disk_has_the_same_programs() {
        let mut p = Past::default();
        p.keep_top(super::whose(Of::Device(Device::Disk(0))), vec![("a", None, 500.0)]);
        assert_eq!(p.top(Of::Device(Device::Disk(0)), 0), p.top(Of::Device(Device::Disk(3)), 0));
        assert_eq!(p.top(Of::Device(Device::Disk(3)), 0).len(), 1);
    }

    #[test]
    fn an_hour_is_kept_and_stays_small() {
        let mut list = VecDeque::new();
        for i in 0..RETAINED + 5 {
            keep(&mut list, i);
        }
        assert_eq!((list.len(), super::back(&list, 0), super::back(&list, RETAINED)), (RETAINED, Some(&(RETAINED + 4)), None));
        assert_eq!(NAMED, 3);
        assert!(RETAINED * size_of::<Top>() * 7 < 1024 * 1024);
    }
}
