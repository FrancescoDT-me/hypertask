//! "Keep the last hour": what the charts show is written to disk, so a restart of HyperTask does not empty them. The
//! time in between, when nothing was measured, stays empty (`gaps.rs`).
//!
//! Little is written: once a minute the seconds of that minute are added to the end of a file, some 20 KB, and nothing
//! is ever written twice. After an hour the file becomes the one before it and a new one starts, so the two together
//! never hold more than about two hours. They are read once, at the start, on a thread of their own; what is read goes
//! into the histories there are, which are no larger for it.
//!
//! A minute is a block that stands alone, with its length and a checksum: a damaged or torn one costs only itself.
//! Every list in it ends at the same second. A graphics card is named by its driver's name, not by its LUID, which is
//! another one after each start of Windows.

use std::collections::{HashMap, VecDeque};
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::composition::Lists;
use super::past::{self, NAMED};
use super::{Flag, Of, active, luid_in};
use crate::app::Device;
use crate::history::{Histories, History, RETAINED};
use crate::power::view::PowerPanel;

const MAGIC: [u8; 4] = *b"HTC1";
/// Before the block's body: the magic, the body's length, its checksum, the time of its first second.
const HEAD: usize = 4 + 4 + 4 + 8;
const FILE: &str = "charts.bin";
const BEFORE: &str = "charts-before.bin";
const HOUR: u64 = RETAINED as u64;
/// How often is written, seconds.
const EVERY: u64 = 60;
/// Two samples farther apart than this, seconds, have a hole between them (a hidden window can measure every five).
const APART: u64 = 6;
/// How many samples what was read waits for the graphics cards' names and the machine's power, at most.
const PATIENCE: usize = 10;
/// A share of 100 in two bytes; the highest value is a hole.
const WHOLE: f32 = 65_534.;
const HOLE: u16 = u16::MAX;

/// The programs of a second, by their places in a list of names, with what each used.
type Uses = Vec<(u16, f32)>;

/// One second of the memory by program: in use, the system's, the programs'.
#[derive(Clone, Debug, PartialEq)]
struct Memory {
    used: f32,
    system: f32,
    top: Uses,
}

/// Some seconds of everything, oldest first, every list as long as `times`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Block {
    /// Seconds since 1970.
    times: Vec<u64>,
    series: Vec<(String, Vec<f32>)>,
    /// A program's key and its label.
    names: Vec<(String, String)>,
    memory: Vec<Option<Memory>>,
    tops: Vec<(String, Vec<Uses>)>,
}

type Slot = Arc<Mutex<Option<Block>>>;

#[derive(Clone, Default)]
enum Stage {
    #[default]
    Start,
    Reading(Slot),
    /// What was kept is in the histories: from now on is written.
    Live,
}

#[derive(Clone, Default)]
pub struct Store {
    stage: Stage,
    /// The times of the samples not written yet.
    times: Vec<u64>,
}

type Job = Box<dyn FnOnce() + Send>;

/// After every sample, once all the histories have it.
pub fn tick(h: &mut Histories, power: &mut PowerPanel, unix: u64) {
    if !active(Flag::KeepCharts) {
        // turned on later, it writes from there on
        h.fork.store = Store { stage: Stage::Live, times: Vec::new() };
        return;
    }
    h.fork.store.times.push(unix);
    match &h.fork.store.stage {
        Stage::Start => {
            let slot = Slot::default();
            h.fork.store.stage = Stage::Reading(slot.clone());
            drop(crate::blocking::run("hypertask-charts-load", move || {
                let old = crate::state::config_dir().map(|dir| join(&read(&dir), unix)).unwrap_or_default();
                log::debug!("charts: {} seconds read", old.times.len());
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(old);
                }
            }));
        }
        Stage::Reading(slot) => {
            let ready = (h.fork.gpu.known() && power.totals.last().is_some()) || h.fork.store.times.len() >= PATIENCE;
            if let Some(old) = ready.then(|| slot.lock().ok()?.take()).flatten() {
                restore(&old, h, power);
                h.fork.store.stage = Stage::Live;
            }
        }
        Stage::Live => {
            let times = &h.fork.store.times;
            if times.last().zip(times.first()).is_some_and(|(b, a)| b.saturating_sub(*a) >= EVERY)
                && let Some(job) = tail(h, power)
            {
                drop(crate::blocking::run("hypertask-charts-write", job));
            }
        }
    }
}

/// Writes what was not written yet; also the last word on the way out.
pub fn tail(h: &mut Histories, power: &mut PowerPanel) -> Option<Job> {
    if !matches!(h.fork.store.stage, Stage::Live) || h.fork.store.times.is_empty() {
        return None;
    }
    let times = std::mem::take(&mut h.fork.store.times);
    let block = collect(times, h, power);
    let dir = crate::state::config_dir()?;
    Some(Box::new(move || {
        if let Err(e) = append(&dir, &block) {
            log::warn!("saving the charts failed: {e}");
        }
    }))
}

// ------------------------------------------------------------------------------------------------ the histories

/// Each card's LUID and its name here: two of the same model are told apart by their order.
fn cards(h: &Histories) -> Vec<(u64, String)> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let name = |(luid, name): (u64, String)| {
        let n = seen.entry(name.clone()).or_default();
        *n += 1;
        (luid, format!("{name}#{n}"))
    };
    h.fork.gpu.names().into_iter().map(name).collect()
}

/// What a device is called in the file; `None`: a card whose name is not known.
fn called(of: Of, cards: &[(u64, String)]) -> Option<String> {
    match of {
        Of::Device(Device::Disk(n)) => Some(format!("disk {n}")),
        Of::Device(d) => Some(d.key()),
        Of::Card(luid) => cards.iter().find(|c| c.0 == luid).map(|c| format!("card {}", c.1)),
    }
}

/// Every history kept as a number a second, by its name in the file. The second: two devices share it (the original's
/// processors and the fork's own).
fn series<'a>(h: &'a mut Histories, power: &'a mut PowerPanel, cards: &[(u64, String)]) -> Vec<(String, &'a mut History)> {
    let mut all: Vec<(String, &mut History)> = Vec::new();
    all.extend(h.cores.iter_mut().map(|((group, i), c)| (format!("core {group}.{i}"), c)));
    all.push(("cpu".into(), &mut h.cpu));
    all.push(("memory".into(), &mut h.mem));
    all.push(("network".into(), &mut h.net));
    all.push(("gpu".into(), &mut h.gpu));
    all.extend(h.disks.iter_mut().map(|(n, d)| (format!("disk {n}"), d)));
    let data = &mut h.fork;
    all.extend(data.loads.each().map(|((group, i), c)| (format!("core {group}.{i}"), c)));
    all.push(("kernel".into(), &mut data.kernel.total));
    all.extend(data.kernel.cores.iter_mut().enumerate().map(|(i, c)| (format!("kernel {i}"), c)));
    for (device, both) in &mut data.pairs.of {
        let Some(name) = called(Of::Device(*device), cards) else { continue };
        all.push((format!("{name} first"), &mut both.first));
        all.push((format!("{name} second"), &mut both.second));
    }
    for (luid, card) in &mut data.gpu.cards {
        all.extend(called(Of::Card(*luid), cards).map(|name| (name, &mut card.load)));
    }
    for (of, kinds) in &mut data.engines.of {
        let Some(name) = called(*of, cards) else { continue };
        all.extend(kinds.iter_mut().enumerate().map(|(i, k)| (format!("{name} engine {i}"), k)));
    }
    all.extend(power.groups.iter_mut().enumerate().map(|(i, g)| (format!("watts {i}"), g)));
    all.push(("watts".into(), &mut power.totals));
    all
}

/// The newest `n` of a list, with `none` where it is shorter.
fn newest<T: Clone>(list: &VecDeque<T>, n: usize, none: T) -> Vec<T> {
    let short = n.saturating_sub(list.len());
    std::iter::repeat_n(none, short).chain(list.iter().skip(list.len().saturating_sub(n)).cloned()).collect()
}

fn collect(times: Vec<u64>, h: &mut Histories, power: &mut PowerPanel) -> Block {
    let n = times.len().min(RETAINED);
    let times = times[times.len() - n..].to_vec();
    let cards = cards(h);
    let mut block = Block { times, ..Block::default() };
    for (name, history) in series(h, power, &cards) {
        // the two lists of the processors are the same
        if history.last().is_none() || block.series.iter().any(|(there, _)| *there == name) {
            continue;
        }
        let mut values = history.last_n(n);
        values.splice(0..0, std::iter::repeat_n(f32::NAN, n - values.len()));
        block.series.push((name, values));
    }
    let data = &h.fork;
    let lists = newest(&data.composition.seconds, n, None);
    let mut list = |name: &str, of: fn(&Lists) -> u64| {
        let values = lists.iter().map(|l| l.as_ref().map_or(f32::NAN, |l| of(l) as f32)).collect();
        block.series.push((name.into(), values));
    };
    list("modified", |l| l.modified);
    list("standby", |l| l.standby);
    list("free", |l| l.free);
    for (of, pairs) in &data.past.pairs {
        // the others are in `pairs.rs`' histories
        let Some(name) = called(*of, &cards).filter(|_| matches!(of, Of::Card(_))) else { continue };
        let (own, shared) = newest(pairs, n, (f32::NAN, f32::NAN)).into_iter().unzip();
        block.series.push((format!("{name} own"), own));
        block.series.push((format!("{name} shared"), shared));
    }

    let mut names = Names::default();
    let programs = &data.programs.history;
    let keys: HashMap<u16, &String> = programs.numbers.iter().map(|(key, n)| (*n, key)).collect();
    let mut place = |p: u16| Some(names.place(keys.get(&p)?, programs.labels.get(usize::from(p))?));
    let seconds = programs.seconds.iter().skip(programs.seconds.len().saturating_sub(n));
    let memory = seconds.map(|s| {
        let top = s.top.iter().filter_map(|(p, v)| Some((place(*p)?, *v))).collect();
        s.used.is_finite().then_some(Memory { used: s.used, system: s.system, top })
    });
    block.memory = memory.collect();
    block.memory.splice(0..0, std::iter::repeat_n(None, n - block.memory.len()));

    let past = &data.past;
    let keys: HashMap<u16, &String> = past.numbers.iter().map(|(key, n)| (*n, key)).collect();
    for (of, tops) in &past.tops {
        let Some(name) = called(*of, &cards) else { continue };
        let mut place = |p: u16| Some(names.place(keys.get(&p)?, past.names.get(usize::from(p))?));
        let seconds = newest(tops, n, past::NO_ONE);
        let uses = seconds.iter().map(|top| top.iter().filter_map(|(p, v)| Some((place(*p)?, *v))).collect());
        block.tops.push((name, uses.collect()));
    }
    block.names = names.list;
    block
}

#[derive(Default)]
struct Names {
    list: Vec<(String, String)>,
    places: HashMap<String, u16>,
}

impl Names {
    fn place(&mut self, key: &str, label: &str) -> u16 {
        if let Some(&n) = self.places.get(key) {
            return n;
        }
        // no more than are numbered in the histories: 65,535
        let n = self.list.len().min(usize::from(u16::MAX)) as u16;
        self.list.push((key.into(), label.into()));
        self.places.insert(key.into(), n);
        n
    }
}

/// `old` before what `list` has of the `fresh` samples since the start. A list that has nothing yet stays so: what is
/// not there now has no figure to show.
fn front<T: Clone>(list: &mut VecDeque<T>, old: impl IntoIterator<Item = T>, fresh: usize, none: T) {
    if list.is_empty() {
        return;
    }
    let mut all: VecDeque<T> = old.into_iter().collect();
    all.extend(std::iter::repeat_n(none, fresh.saturating_sub(list.len())));
    all.extend(list.drain(..));
    all.drain(..all.len().saturating_sub(RETAINED));
    *list = all;
}

/// What an earlier run kept goes before what this one has.
fn restore(old: &Block, h: &mut Histories, power: &mut PowerPanel) {
    let (n, fresh) = (old.times.len(), h.fork.store.times.len());
    if n == 0 {
        return;
    }
    let cards = cards(h);
    let kept: HashMap<&str, &Vec<f32>> = old.series.iter().map(|(name, v)| (name.as_str(), v)).collect();
    let hole = vec![f32::NAN; n];
    let of = |name: &str| kept.get(name).copied().unwrap_or(&hole);
    for (name, history) in series(h, power, &cards) {
        if history.last().is_none() {
            continue;
        }
        let mut list: VecDeque<f32> = history.iter().collect();
        front(&mut list, of(&name).iter().copied(), fresh, f32::NAN);
        *history = History::default();
        list.into_iter().for_each(|v| history.push(v));
    }
    // the original's two charts of a card's memory, where one name stands for the card
    for (adapter, memory) in &mut h.gpu_memory {
        let Some(name) = luid_in(adapter).and_then(|luid| called(Of::Card(luid), &cards)) else { continue };
        for (kind, history) in [("own", &mut memory.dedicated), ("shared", &mut memory.shared)] {
            let mut list: VecDeque<f32> = history.iter().collect();
            front(&mut list, of(&format!("{name} {kind}")).iter().copied(), fresh, f32::NAN);
            *history = History::default();
            list.into_iter().for_each(|v| history.push(v));
        }
    }

    let data = &mut h.fork;
    let figure = |v: f32| v.is_finite().then_some(v as u64);
    let lists = of("modified").iter().zip(of("standby")).zip(of("free")).map(|((m, s), f)| {
        Some(Lists { modified: figure(*m)?, standby: figure(*s)?, free: figure(*f)? })
    });
    front(&mut data.composition.seconds, lists, fresh, None);
    for (device, pairs) in &mut data.past.pairs {
        let Some(name) = called(*device, &cards) else { continue };
        let kinds = if let Of::Card(_) = device { ["own", "shared"] } else { ["first", "second"] };
        let [a, b] = kinds.map(|kind| of(&format!("{name} {kind}")));
        front(pairs, a.iter().copied().zip(b.iter().copied()), fresh, (f32::NAN, f32::NAN));
    }

    // the clock's own time of each second
    let (now, unix) = (past::now(), data.store.times.last().copied().unwrap_or_default());
    let clock = |t: u64| (i64::from(now) - unix.saturating_sub(t) as i64).rem_euclid(86_400) as u32;
    let times: Vec<u32> = old.times.iter().map(|t| clock(*t)).collect();
    front(&mut data.past.times, times.iter().copied(), fresh, now);
    front(&mut data.nav.times, times, fresh, now);

    let numbers: Vec<u16> = old.names.iter().map(|(key, label)| data.programs.history.number_as(key, label)).collect();
    let number = |p: u16| numbers.get(usize::from(p)).copied();
    let seconds = old.memory.iter().map(|m| match m {
        Some(m) => super::programs::Second {
            used: m.used,
            system: m.system,
            top: m.top.iter().filter_map(|(p, v)| Some((number(*p)?, *v))).collect(),
        },
        None => super::programs::Second::hole(),
    });
    front(&mut data.programs.history.seconds, seconds, fresh, super::programs::Second::hole());

    let numbers: Vec<u16> = old.names.iter().map(|(key, label)| data.past.number_as(key, || label.clone().into())).collect();
    for (of, tops) in &mut data.past.tops {
        let name = called(*of, &cards);
        let kept = old.tops.iter().find(|(there, _)| Some(there) == name.as_ref()).map(|(_, uses)| uses);
        let seconds = (0..n).map(|i| {
            let mut top = past::NO_ONE;
            for (slot, (p, v)) in top.iter_mut().zip(kept.and_then(|uses| uses.get(i)).into_iter().flatten()) {
                if let Some(p) = numbers.get(usize::from(*p)) {
                    *slot = (*p, *v);
                }
            }
            top
        });
        front(tops, seconds, fresh, past::NO_ONE);
    }
    data.earlier(n);
}

// ------------------------------------------------------------------------------------------------------ the blocks

/// The last hour before `now` out of `blocks`, second by second, holes included.
fn join(blocks: &[Block], now: u64) -> Block {
    // where each second comes from
    let mut slots: Vec<(u64, Option<(usize, usize)>)> = Vec::new();
    let mut until = |t: u64, from: Option<(usize, usize)>| {
        let last = slots.last().map(|s| s.0);
        if last.is_some_and(|last| t <= last) {
            return;
        }
        if let Some(last) = last.filter(|last| t - last > APART) {
            slots.extend((last + 1..t).map(|t| (t, None)));
        }
        slots.extend(from.map(|from| (t, Some(from))));
    };
    for (b, block) in blocks.iter().enumerate() {
        for (i, t) in block.times.iter().enumerate().filter(|(_, t)| **t + HOUR > now && **t < now) {
            until(*t, Some((b, i)));
        }
    }
    until(now, None);
    let slots = &slots[slots.len().saturating_sub(RETAINED)..];

    let mut out = Block { times: slots.iter().map(|s| s.0).collect(), ..Block::default() };
    let mut names: Vec<&String> = blocks.iter().flat_map(|b| b.series.iter().map(|s| &s.0)).collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let of: Vec<Option<&Vec<f32>>> = blocks.iter().map(|b| b.series.iter().find(|s| s.0 == *name).map(|s| &s.1)).collect();
        let value = |from: &Option<(usize, usize)>| from.and_then(|(b, i)| of[b]?.get(i).copied()).unwrap_or(f32::NAN);
        out.series.push((name.clone(), slots.iter().map(|s| value(&s.1)).collect()));
    }
    let mut programs = Names::default();
    let places: Vec<Vec<u16>> =
        blocks.iter().map(|b| b.names.iter().map(|(key, label)| programs.place(key, label)).collect()).collect();
    let uses = |b: usize, uses: &Uses| -> Uses {
        uses.iter().filter_map(|(p, v)| Some((*places[b].get(usize::from(*p))?, *v))).collect()
    };
    let memory = |from: &Option<(usize, usize)>| {
        let (b, i) = (*from)?;
        let m = blocks[b].memory.get(i)?.as_ref()?;
        Some(Memory { top: uses(b, &m.top), ..*m })
    };
    out.memory = slots.iter().map(|s| memory(&s.1)).collect();
    let mut names: Vec<&String> = blocks.iter().flat_map(|b| b.tops.iter().map(|s| &s.0)).collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let of: Vec<Option<&Vec<Uses>>> = blocks.iter().map(|b| b.tops.iter().find(|s| s.0 == *name).map(|s| &s.1)).collect();
        let top = |from: &Option<(usize, usize)>| from.and_then(|(b, i)| Some(uses(b, of[b]?.get(i)?))).unwrap_or_default();
        out.tops.push((name.clone(), slots.iter().map(|s| top(&s.1)).collect()));
    }
    out.names = programs.list;
    out
}

// --------------------------------------------------------------------------------------------------------- the file

fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193))
}

fn share(v: f32) -> u16 {
    if v.is_finite() { (v / 100. * WHOLE).round().clamp(0., WHOLE) as u16 } else { HOLE }
}

#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn count(&mut self, n: usize) {
        self.0.extend_from_slice(&(n as u32).to_le_bytes());
    }

    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn text(&mut self, s: &str) {
        self.count(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }

    /// One figure when all are the same; two bytes each for shares of 100, four for the others.
    fn values(&mut self, values: &[f32], shares: bool) {
        let same = |v: &f32| Some(v.to_bits()) == values.first().map(|v| v.to_bits());
        if values.iter().all(same) {
            self.0.push(0);
            self.f32(values.first().copied().unwrap_or(f32::NAN));
        } else if shares {
            self.0.push(1);
            values.iter().for_each(|v| self.u16(share(*v)));
        } else {
            self.0.push(2);
            values.iter().for_each(|v| self.f32(*v));
        }
    }
}

/// Shares of 100, by their names; what is counted in bytes, bits or watts is not.
fn is_share(name: &str) -> bool {
    let counted = [" first", " second", " own", " shared"].iter().any(|end| name.ends_with(end));
    !counted && !name.starts_with("watts") && !matches!(name, "network" | "modified" | "standby" | "free")
}

fn encode(b: &Block) -> Vec<u8> {
    let first = b.times.first().copied().unwrap_or_default();
    let mut out = Out::default();
    out.count(b.times.len());
    b.times.iter().for_each(|t| out.count(t.saturating_sub(first) as usize));
    out.count(b.series.len());
    for (name, values) in &b.series {
        out.text(name);
        out.values(values, is_share(name));
    }
    out.count(b.names.len());
    for (key, label) in &b.names {
        out.text(key);
        out.text(label);
    }
    for m in &b.memory {
        out.u16(m.as_ref().map_or(HOLE, |m| share(m.used)));
        if let Some(m) = m {
            out.u16(share(m.system));
            out.0.push(m.top.len().min(255) as u8);
            m.top.iter().take(255).for_each(|(p, v)| {
                out.u16(*p);
                out.u16(share(*v));
            });
        }
    }
    out.count(b.tops.len());
    for (name, seconds) in &b.tops {
        out.text(name);
        for uses in seconds {
            out.0.push(uses.len().min(NAMED) as u8);
            uses.iter().take(NAMED).for_each(|(p, v)| {
                out.u16(*p);
                out.f32(*v);
            });
        }
    }
    let body = out.0;
    let mut all = Vec::with_capacity(HEAD + body.len());
    all.extend_from_slice(&MAGIC);
    all.extend_from_slice(&(body.len() as u32).to_le_bytes());
    all.extend_from_slice(&checksum(&body).to_le_bytes());
    all.extend_from_slice(&first.to_le_bytes());
    all.extend_from_slice(&body);
    all
}

struct In<'a>(&'a [u8]);

impl In<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes::<1>().map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.bytes().map(u16::from_le_bytes)
    }

    fn count(&mut self) -> Option<usize> {
        self.bytes().map(|b| u32::from_le_bytes(b) as usize)
    }

    fn f32(&mut self) -> Option<f32> {
        self.bytes().map(f32::from_le_bytes)
    }

    fn share(&mut self) -> Option<f32> {
        self.u16().map(|v| if v == HOLE { f32::NAN } else { f32::from(v) / WHOLE * 100. })
    }

    fn text(&mut self) -> Option<String> {
        let n = self.count()?;
        let (text, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        String::from_utf8(text.to_vec()).ok()
    }

    fn values(&mut self, n: usize) -> Option<Vec<f32>> {
        match self.u8()? {
            0 => self.f32().map(|v| vec![v; n]),
            1 => (0..n).map(|_| self.share()).collect(),
            2 => (0..n).map(|_| self.f32()).collect(),
            _ => None,
        }
    }
}

fn decode(first: u64, body: &[u8]) -> Option<Block> {
    let mut b = In(body);
    let n = b.count().filter(|n| *n <= RETAINED)?;
    let mut out = Block { times: (0..n).map(|_| Some(first + b.count()? as u64)).collect::<Option<_>>()?, ..Block::default() };
    for _ in 0..b.count()? {
        let name = b.text()?;
        out.series.push((name, b.values(n)?));
    }
    for _ in 0..b.count()? {
        out.names.push((b.text()?, b.text()?));
    }
    for _ in 0..n {
        let used = b.share()?;
        if used.is_nan() {
            out.memory.push(None);
            continue;
        }
        let system = b.share()?;
        let top = (0..b.u8()?).map(|_| Some((b.u16()?, b.share()?))).collect::<Option<_>>()?;
        out.memory.push(Some(Memory { used, system, top }));
    }
    for _ in 0..b.count()? {
        let name = b.text()?;
        let mut second = || (0..b.u8()?).map(|_| Some((b.u16()?, b.f32()?))).collect::<Option<Uses>>();
        out.tops.push((name, (0..n).map(|_| second()).collect::<Option<_>>()?));
    }
    Some(out)
}

/// The blocks of a file; after a damaged one it goes on where the next begins.
fn blocks(mut bytes: &[u8]) -> Vec<Block> {
    let whole = |bytes: &[u8]| {
        let mut head = In(bytes);
        let (magic, len, sum) = (head.bytes::<4>()?, head.count()?, head.count()?);
        let first = u64::from_le_bytes(head.bytes()?);
        let body = head.0.get(..len).filter(|body| magic == MAGIC && checksum(body) as usize == sum)?;
        Some((decode(first, body)?, HEAD + len))
    };
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let next = match whole(bytes) {
            Some((block, len)) => {
                out.push(block);
                len
            }
            None => bytes[1..].windows(4).position(|w| w == MAGIC).map_or(bytes.len(), |i| i + 1),
        };
        bytes = &bytes[next..];
    }
    out
}

/// One writer or reader at a time: a minute and the last word on the way out can meet.
static FILES: Mutex<()> = Mutex::new(());

fn read(dir: &Path) -> Vec<Block> {
    let _one = FILES.lock();
    [BEFORE, FILE].iter().filter_map(|name| std::fs::read(dir.join(name)).ok()).flat_map(|bytes| blocks(&bytes)).collect()
}

/// The time a file's first block begins at.
fn begins(path: &Path) -> Option<u64> {
    let mut head = [0; HEAD];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    Some(u64::from_le_bytes(*head.last_chunk()?))
}

fn append(dir: &Path, block: &Block) -> std::io::Result<()> {
    let _one = FILES.lock();
    std::fs::create_dir_all(dir)?;
    let path = dir.join(FILE);
    let now = block.times.first().copied().unwrap_or_default();
    // full after an hour; one that begins later than now is from before the clock was put back
    if path.exists() && begins(&path).is_none_or(|t| t + HOUR <= now || t > now) {
        std::fs::rename(&path, dir.join(BEFORE))?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(&encode(block))
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: f32 = f32::NAN;

    fn block(from: u64, cpu: &[f32]) -> Block {
        let n = cpu.len();
        Block {
            times: (from..from + n as u64).collect(),
            series: vec![("cpu".into(), cpu.to_vec()), ("network".into(), cpu.iter().map(|v| v * 1e6).collect())],
            names: vec![(format!("p{from}"), "Program".into()), ("shared".into(), "Shared".into())],
            memory: (0..n).map(|i| (i > 0).then(|| Memory { used: 50., system: 25., top: vec![(0, 12.5), (1, 6.25)] })).collect(),
            tops: vec![("cpu".into(), vec![vec![(1, 3.)]; n])],
        }
    }

    fn of<'a>(b: &'a Block, name: &str) -> &'a [f32] {
        &b.series.iter().find(|s| s.0 == name).unwrap().1
    }

    fn dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("hypertask-charts-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_block_reads_back() {
        let b = block(1_800_000_000, &[0., 12.5, N, 100.]);
        let bytes = encode(&b);
        let back = &blocks(&bytes)[0];
        assert_eq!((&back.times, &back.names, &back.tops), (&b.times, &b.names, &b.tops));
        let near = |a: f32, b: f32| (a - b).abs() < 0.002 || (a.is_nan() && b.is_nan());
        assert!(of(back, "cpu").iter().zip(of(&b, "cpu")).all(|(a, b)| near(*a, *b)));
        assert_eq!(of(back, "network")[1], 12.5e6);
        assert!(back.memory[0].is_none() && near(back.memory[1].as_ref().unwrap().top[1].1, 6.25));
    }

    #[test]
    fn a_damaged_or_torn_block_costs_only_itself() {
        let [mut a, b, c] = [100, 200, 300].map(|t| encode(&block(t, &[1., 2., 3.])));
        a[HEAD + 5] ^= 0xff;
        let torn = &c[..c.len() / 2];
        let starts = |bytes: &[u8]| blocks(bytes).iter().map(|b| b.times[0]).collect::<Vec<_>>();
        assert_eq!(starts(&[&a[..], &b, torn].concat()), [200]);
        assert_eq!(starts(&[torn, &b].concat()), [200]);
        assert!(blocks(b"something else").is_empty() && blocks(&[]).is_empty());
    }

    #[test]
    fn the_time_between_two_runs_is_a_hole() {
        let j = join(&[block(1000, &[1., 2.]), block(1010, &[3., 4.])], 1020);
        assert_eq!((j.times[0], *j.times.last().unwrap(), j.times.len()), (1000, 1019, 20));
        let cpu = of(&j, "cpu");
        assert_eq!((cpu[0], cpu[1], cpu[10], cpu[11]), (1., 2., 3., 4.));
        assert!(cpu[2..10].iter().chain(&cpu[12..]).all(|v| v.is_nan()));
        // each run's own numbers of the programs become one list
        assert_eq!(j.names.len(), 3);
        assert_eq!(j.memory[11].as_ref().unwrap().top, [(2, 12.5), (1, 6.25)]);
        assert!(j.memory[5].is_none() && j.tops[0].1[5].is_empty() && j.tops[0].1[11] == [(1, 3.)]);
    }

    #[test]
    fn only_the_last_hour_comes_back_and_no_second_twice() {
        assert!(join(&[block(1000, &[1., 2.])], 1002 + HOUR).times.is_empty());
        let j = join(&[block(1000, &[1.; 60]), block(1030, &[2.; 60])], 1090);
        assert_eq!(j.times, (1000..1090).collect::<Vec<_>>());
        assert_eq!((of(&j, "cpu")[59], of(&j, "cpu")[60]), (1., 2.));
        let long = join(&[block(1000, &[1.; 10])], 1000 + HOUR);
        assert!(long.times.len() <= RETAINED && of(&long, "cpu").len() == long.times.len());
        assert!(join(&[], 5000).times.is_empty());
    }

    #[test]
    fn a_history_gets_its_past_and_keeps_its_place() {
        let mut list = VecDeque::from([7., 8.]);
        front(&mut list, [1., 2.], 3, -1.);
        assert_eq!(list, [1., 2., -1., 7., 8.]);
        let mut none: VecDeque<f32> = VecDeque::new();
        front(&mut none, [1.], 3, -1.);
        assert!(none.is_empty(), "what is not there now stays so");
        let mut full = VecDeque::from([1.]);
        front(&mut full, vec![0.; RETAINED], 1, -1.);
        assert_eq!((full.len(), full.back()), (RETAINED, Some(&1.)));
    }

    #[test]
    fn the_files_turn_over_after_an_hour() {
        let dir = dir("turn");
        let at = |t: u64| append(&dir, &block(t, &[1., 2.])).unwrap();
        at(10_000);
        at(10_060);
        assert_eq!((read(&dir).len(), dir.join(BEFORE).exists()), (2, false));
        at(10_000 + HOUR);
        at(10_060 + HOUR);
        assert_eq!((read(&dir).len(), begins(&dir.join(FILE))), (4, Some(10_000 + HOUR)));
        at(10_000 + 2 * HOUR);
        assert_eq!(read(&dir).iter().map(|b| b.times[0]).collect::<Vec<_>>(), [10_000 + HOUR, 10_060 + HOUR, 10_000 + 2 * HOUR]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_histories_survive_a_restart() {
        let unix = 1_800_000_000;
        let (mut h, mut power) = (Histories::default(), PowerPanel::default());
        for i in 0..5 {
            h.cpu.push(i as f32 * 10.);
            power.totals.push(100. + i as f32);
            past::keep(&mut h.fork.nav.times, 0);
        }
        let b = collect((unix..unix + 5).collect(), &mut h, &mut power);
        let old = join(&blocks(&encode(&b)), unix + 20);
        let (mut h, mut power) = (Histories::default(), PowerPanel::default());
        h.cpu.push(77.);
        h.cpu.push(78.);
        power.totals.push(200.);
        past::keep(&mut h.fork.nav.times, 0);
        past::keep(&mut h.fork.nav.times, 1);
        h.fork.store.times = vec![unix + 20, unix + 21];
        restore(&old, &mut h, &mut power);
        let cpu: Vec<f32> = h.cpu.iter().collect();
        assert_eq!((cpu.len(), h.fork.nav.times.len(), power.totals.iter().count()), (22, 22, 22));
        assert!((cpu[4] - 40.).abs() < 0.01 && cpu[5..20].iter().all(|v| v.is_nan()) && cpu[20..] == [77., 78.]);
        assert_eq!((power.totals.iter().nth(4), power.totals.last()), (Some(104.), Some(200.)));
        assert!(h.gpu.last().is_none(), "no figure is made up for what does not measure now");
    }

    /// What a minute of a machine like this one weighs, and what the last hour costs to read.
    #[test]
    fn a_minute_is_small() {
        let wobble = |k: usize| (0..60).map(|i| ((i * 7 + k * 13) % 97) as f32).collect::<Vec<_>>();
        let shares = (0..38).map(|k| (format!("core 0.{k}"), wobble(k)));
        let b = Block {
            times: (0..60).collect(),
            series: shares.chain((0..17).map(|k| (format!("watts {k}"), wobble(k)))).collect(),
            names: (0..30).map(|i| (format!("a-program-{i}.exe"), format!("A program {i}"))).collect(),
            memory: vec![Some(Memory { used: 50., system: 20., top: (0..16).map(|i| (i, 1.)).collect() }); 60],
            tops: (0..7).map(|i| (format!("device {i}"), vec![vec![(1, 2.), (2, 1.), (3, 0.5)]; 60])).collect(),
        };
        let size = encode(&b).len();
        assert!(size < 25_000, "{size}");
    }
}
