//! The Performance page's options: the children of "Advanced performance", each in a file of its own. The original's
//! files call the functions here and nothing deeper, so one option can be taken out without touching them:
//! `sample` on the collector's thread, `Data` inside `Histories`, `body`, `replaces` and `cards` on the Performance
//! page, `page` in its place, `tiles` in the Now strip. With an option off its part of the page is the original's, untouched.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::v_flex;
use gpui_kit::*;

use crate::app::{Device, TaskManager, device_color, device_label};
use crate::chart::sparkline::Series;
use crate::fork::config::{Flag, active};
use crate::history::{Histories, History, NET_FLOOR, POINTS, RETAINED, nice_ceiling};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::perf::{ChartSize, PerfState, decimated, focused_span};
use crate::procs::strip::StripState;
use crate::snapshot::{ProcInfo, Snapshot};

// thresholds
pub use limits::watches;

// what moves, for all of them
mod stage;
// one chart per processor
mod cores;
// one chart per processor, details under the pointer
mod loads;
// memory by program
mod programs;
// memory composition
mod composition;
// separate graphics cards
mod gpu;
// heaviest programs
mod top;
// task manager layout
mod layout;
// task manager layout
mod facts;
// the machine's power, for all of them
mod power;
// separate reads and writes
mod pairs;
// kernel time
mod kernel;
// gpu engines
mod engines;
// thresholds
pub mod limits;
// zoom and navigation
mod nav;
// details under the pointer
mod hover;
// details under the pointer
mod past;

/// How many points an opened chart of ours draws at most: these charts are several to a panel, and all of them are
/// drawn again each frame.
const OPEN_POINTS: usize = 400;
/// The same for a chart alone in its panel, about as wide as the window gets.
const WIDE_POINTS: usize = 1400;

/// What the options read besides the original's counters, once per collector pass. Travels in `DeviceLoad`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    // memory composition
    lists: Option<composition::Lists>,
    // separate graphics cards
    gpus: Option<Vec<gpu::Load>>,
    // heaviest programs
    gpu_programs: Option<Vec<top::GpuUse>>,
    // gpu engines
    engines: Option<Vec<engines::Loads>>,
    // kernel time
    kernel: Option<Vec<f32>>,
}

/// Called by `pdh::Counters::sample` on the collector's thread. `engines` are the "GPU Engine" counter's instances.
#[allow(unused_variables)] // only some options read them: without those the rest still builds clean
pub fn sample(engines: Option<&[(String, f64)]>) -> Sample {
    Sample {
        // memory composition
        lists: composition::sample(active(Flag::MemoryComposition)),
        // separate graphics cards
        gpus: engines.filter(|_| active(Flag::GpuSplit)).map(gpu::loads),
        // heaviest programs
        gpu_programs: engines.filter(|_| active(Flag::TopPrograms) || active(Flag::HoverCards)).map(top::gpu_uses),
        // gpu engines
        engines: engines.filter(|_| active(Flag::GpuEngines)).map(engines::loads),
        // kernel time
        kernel: kernel::sample(active(Flag::KernelTime)),
    }
}

/// The options' own histories, kept beside the original's (`Histories::fork`).
#[derive(Clone, Default)]
pub struct Data {
    /// Counts the samples the pages took over: it stands still while they are paused, and so does what is drawn.
    shown: u64,
    /// Counts every sample, and how many there were when the pages last took one over.
    pushed: usize,
    pushed_shown: usize,
    stage: stage::Stage,
    /// How high the closed memory panel's body came out in the last frame, legends and all, 0 with none of them. The
    /// CPU panel beside it is made as high, so no hole is left under it.
    memory_height: Rc<Cell<f32>>,
    /// The program picked in the memory panel; `None`: the heaviest.
    pick: Rc<RefCell<Option<Pick>>>,
    /// The one the memory chart drew in this frame, picked or not: the list under it marks the same.
    drawn: Rc<RefCell<Option<Pick>>>,
    // one chart per processor
    cores: PerSample<(usize, Option<usize>), cores::View>,
    // one chart per processor, details under the pointer
    loads: loads::Loads,
    // memory by program
    programs: programs::Programs,
    // separate graphics cards
    gpu: gpu::Gpus,
    // heaviest programs
    top: top::Top,
    // task manager layout
    layout: layout::Layout,
    power: power::Power,
    /// The chosen device's chart over a longer time than the minute.
    window: PerSample<(Device, usize, Option<usize>), Option<Drawn>>,
    // separate reads and writes
    pairs: pairs::Pairs,
    // kernel time
    kernel: kernel::Kernel,
    // gpu engines
    engines: engines::Engines,
    // thresholds
    watch: limits::Watch,
    // zoom and navigation
    nav: nav::Nav,
    // details under the pointer
    hover: hover::Hover,
    past: past::Past,
}

impl std::fmt::Debug for Data {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "fork::perf::Data({})", self.shown)
    }
}

impl Data {
    /// Every snapshot, also while the pages are paused: the histories have no hole.
    pub fn push(&mut self, snap: &Snapshot) {
        self.pushed += 1;
        // one chart per processor, details under the pointer
        self.loads.push(snap);
        // details under the pointer
        self.past.push(active(Flag::HoverCards), snap);
        // memory by program
        self.programs.push(active(Flag::MemoryByProgram), snap);
        // separate graphics cards
        self.gpu.push(active(Flag::GpuSplit), snap);
        // separate reads and writes
        self.pairs.push(active(Flag::ReadWriteSplit), snap);
        // kernel time
        self.kernel.push(active(Flag::KernelTime), snap);
        // gpu engines
        self.engines.push(active(Flag::GpuEngines), snap);
        // thresholds
        self.watch.push(watches(), snap);
        // zoom and navigation
        self.nav.push(nav::on());
    }

    /// The pages took over the newest snapshot: what they draw is built again.
    pub fn show(&mut self) {
        self.shown += 1;
        self.pushed_shown = self.pushed;
    }

    /// How many samples came since the one the page shows: none, but while it is paused.
    fn behind(&self) -> usize {
        self.pushed - self.pushed_shown
    }

    // zoom and navigation
    /// The number of the sample the large chart ends at, while that is not the newest. What is kept from one frame to
    /// the next for that chart is kept under it.
    fn anchor(&self) -> Option<usize> {
        self.nav.window()?.end
    }

    /// `behind`, for the large chart: how many samples came since the one at its right edge. What leaves the hour takes
    /// the stretch shown with it.
    fn back(&self) -> usize {
        match self.nav.window() {
            Some(nav::Window { span, end: Some(end) }) => {
                self.pushed.saturating_sub(end).min(RETAINED.saturating_sub(span)).max(self.behind())
            }
            _ => self.behind(),
        }
    }
}

/// Something drawn up to 60 times a second but built once per sample, on the first frame that needs it: a page that
/// is not open costs nothing. `K` is what else it depends on (is the panel open).
pub struct PerSample<K, V>(RefCell<Option<(u64, K, Rc<V>)>>);

impl<K, V> Default for PerSample<K, V> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<K: Clone, V> Clone for PerSample<K, V> {
    fn clone(&self) -> Self {
        Self(RefCell::new(self.0.borrow().clone()))
    }
}

impl<K: PartialEq, V> PerSample<K, V> {
    /// `build` gets what was there before, to keep what outlives a sample (path caches, each program's colour).
    fn get(&self, shown: u64, key: K, build: impl FnOnce(Option<&V>) -> V) -> Rc<V> {
        let mut slot = self.0.borrow_mut();
        if let Some((at, k, v)) = slot.as_ref()
            && *at == shown
            && *k == key
        {
            return v.clone();
        }
        let v = Rc::new(build(slot.as_ref().map(|(_, _, v)| &**v)));
        *slot = Some((shown, key, v.clone()));
        v
    }
}

/// A chart's curve, and every second behind it where the curve is thinned.
type Drawn = (Arc<Series>, Option<Arc<Vec<f32>>>);

/// The newest `n` points, oldest first, but for the `behind` that came while the page was paused.
fn newest(h: &History, n: usize, behind: usize) -> Vec<f32> {
    let mut points = h.last_n(n + behind);
    points.truncate(points.len().saturating_sub(behind));
    points
}

/// `newest`, for a line over `span` seconds: one more, which covers the left edge while the line moves its step, as in
/// the original's charts (`history::DRAWN`).
fn drawable(h: &History, span: usize, behind: usize) -> Vec<f32> {
    newest(h, span + 1, behind)
}

/// How many seconds an open panel of the original's grid spans: what there is of the hour, as its own chart
/// (`perf::focused_span`), and never the closed panel's minute.
fn open_span(device: Device, s: &PerfState) -> usize {
    let own = s.hour.filter(|h| h.device == device).and_then(|h| h.series.as_ref()).map(|c| c.span);
    let samples = match device {
        Device::Power => s.power.totals.iter().size_hint().0.saturating_sub(s.histories.fork.behind()),
        _ => s.histories.fork.pushed_shown,
    };
    own.unwrap_or_else(|| focused_span(samples)).max(POINTS + 1)
}

/// The point `back` before the newest.
fn at(h: &History, back: usize) -> Option<f32> {
    let points = h.iter();
    let n = points.size_hint().0;
    let mut points = points;
    points.nth(n.checked_sub(back + 1)?)
}

fn history(device: Device, h: &Histories) -> Option<&History> {
    match device {
        Device::Cpu => Some(&h.cpu),
        Device::Memory => Some(&h.mem),
        Device::Disk(n) => h.disks.get(&n),
        Device::Network => Some(&h.net),
        Device::Gpu => Some(&h.gpu),
        // the original's Power panel keeps its own: `power`
        Device::Power => None,
    }
}

/// The device's chart over the last `span` seconds; `None` while there is nothing to draw.
fn drawn(device: Device, span: usize, s: &PerfState) -> Option<Drawn> {
    let data = &s.histories.fork;
    if span == POINTS && data.anchor().is_none() {
        return Some((s.readings.get(&device)?.chart.clone()?, None));
    }
    // the original's grid has built its open panel's hour
    if !active(Flag::TaskManagerLayout) {
        return s.hour.filter(|h| h.device == device).and_then(|h| Some((h.series.clone()?, h.seconds.clone())));
    }
    let drawn = data.window.get(data.shown, (device, span, data.anchor()), |_| {
        let seconds = drawable(history(device, s.histories)?, span, data.back());
        // as `Histories::hour`: a rate's scale is that of the points shown
        let peak = seconds.iter().copied().reduce(f32::max)?;
        let max = if device == Device::Network { nice_ceiling(peak.into(), NET_FLOOR) as f32 } else { 100. };
        let (values, bucket) = decimated(&seconds, WIDE_POINTS);
        Some((Arc::new(Series { values, max, span, bucket }), Some(Arc::new(seconds))))
    });
    (*drawn).clone()
}

// details under the pointer
/// The original's tooltip of a chart, or nothing where the card takes its place.
pub fn tooltip(original: impl IntoElement) -> AnyElement {
    if active(Flag::HoverCards) { Empty.into_any_element() } else { original.into_any_element() }
}

/// What the options lay over a chart: the threshold's line, the stretch marked with the mouse, the details under the
/// pointer.
fn over(on: hover::Subject, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let all = [
        // thresholds
        limits::line(&on, look),
        // zoom and navigation
        nav::select(&on, s, look),
        // details under the pointer
        hover::over(on, s, look),
    ];
    let all: Vec<AnyElement> = all.into_iter().flatten().collect();
    (!all.is_empty()).then(|| div().absolute().inset_0().children(all).into_any_element())
}

/// `over` a device's own chart.
fn pointed(device: Device, span: usize, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let (series, _) = drawn(device, span, s)?;
    let on = hover::Subject {
        chart: hover::Chart::Of(Of::Device(device)),
        title: device_label(device, s.snap),
        series: &series,
        history: history(device, s.histories),
        color: device_color(device, &look.metrics),
        pair: None,
    };
    over(on, s, look)
}

/// A program of the machine: every process of the same name, in lower case.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Pick {
    /// The memory no program accounts for: the kernel, drivers, and pages several processes share.
    System,
    Program(String),
}

/// The processes Windows keeps memory of its own in: they belong to the system, not among the programs.
fn is_system(p: &ProcInfo) -> bool {
    p.pid <= 4 || matches!(p.name.as_str(), "Registry" | "MemCompression" | "Memory Compression" | "Secure System")
}

/// What is picked, beside `color`: the same hue, lighter on dark and darker on light, so that it stands out by its
/// brightness too.
#[allow(dead_code)] // as `can_pick`
fn highlight(color: Hsla, pal: &Palette) -> Hsla {
    Hsla { l: if pal.dark { color.l + (1.0 - color.l) * 0.4 } else { color.l * 0.68 }, ..color }
}

/// What a program is called: its own name for itself, or its file's.
fn program_label(p: &ProcInfo) -> SharedString {
    p.description.as_deref().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(&p.name).to_string().into()
}

/// The LUID in a graphics counter's instance name: `..luid_0x<high>_0x<low>_phys_..`.
fn luid_in(name: &str) -> Option<u64> {
    let mut parts = name[name.find("luid_")? + 5..].split('_');
    let mut hex = || u32::from_str_radix(parts.next()?.trim_start_matches("0x"), 16).ok();
    Some(u64::from(hex()?) << 32 | u64::from(hex()?))
}

/// What a panel is about: one of the original's devices, or one graphics card by its LUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Of {
    Device(Device),
    Card(u64),
}

/// A device of an option's own, for a page that is not the original's grid.
#[allow(dead_code, clippy::type_complexity)] // the Task Manager layout reads it
struct Extra {
    luid: u64,
    label: String,
    name: SharedString,
    value: String,
    minute: Arc<Series>,
    /// Its panel is the one opened, as far as its option knows.
    open: bool,
    /// Its live figures, then what it is.
    details: Box<dyn Fn(&PerfState) -> (Vec<String>, Vec<String>)>,
    chart: Box<dyn Fn(&PerfState, &Look) -> AnyElement>,
    select: Rc<dyn Fn()>,
}

/// The devices that stand in for those `replaces` took out.
#[allow(dead_code, unused_variables)] // as above
fn extras(s: &PerfState) -> Vec<Extra> {
    let all: Vec<Vec<Extra>> = vec![
        // separate graphics cards
        if gpu::split(s.histories) { gpu::extras(s) } else { Vec::new() },
    ];
    all.into_iter().flatten().collect()
}

/// The list of programs under an opened device, if an option has one.
#[allow(unused_variables)]
fn list(of: Of, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let all: Vec<Option<AnyElement>> = vec![
        // heaviest programs
        active(Flag::TopPrograms).then(|| top::list(of, s, look)).flatten(),
    ];
    all.into_iter().flatten().next()
}

/// Whether `list` has something to say under the memory chart.
fn has_list() -> bool {
    [
        false,
        // heaviest programs
        active(Flag::TopPrograms),
    ]
    .contains(&true)
}

/// Whether picking a program does something in the memory chart.
#[allow(dead_code)] // the list of programs asks
fn can_pick() -> bool {
    [
        false,
        // memory by program
        active(Flag::MemoryByProgram),
    ]
    .contains(&true)
}

/// The panels that stand in for the original's that an option took out, after the others. The page's first call of a
/// frame, so the motions' clock moves on here.
#[allow(unused_variables)]
pub fn cards(s: &PerfState, look: &Look, cx: &mut Context<TaskManager>) -> Vec<AnyElement> {
    // the skeleton's sheen is there exactly when animations are on
    s.histories.fork.stage.begin(s.sheen.is_some(), std::time::Instant::now());
    // the machine's power: its card is the original's in the grid
    if !active(Flag::TaskManagerLayout) {
        power::over_card(s, look);
    }
    let all: Vec<Vec<AnyElement>> = vec![
        // separate graphics cards
        if gpu::split(s.histories) && !active(Flag::TaskManagerLayout) { gpu::cards(s, look, cx) } else { Vec::new() },
    ];
    all.into_iter().flatten().collect()
}

/// The body of a device's panel in the original's grid: `original` as it came, or what the options make of it.
pub fn body(original: AnyElement, device: Device, open: bool, s: &PerfState, look: &Look) -> AnyElement {
    let span = if open { open_span(device, s) } else { POINTS };
    let chart = chart_body(original, device, span, None, open && has_list(), s, look);
    // gpu engines
    let engines = (open && device == Device::Gpu).then(|| engines::under(Of::Device(device), &device_label(device, s.snap), span, s, look));
    let chart = match engines.flatten() {
        Some(engines) => v_flex().gap_2().child(chart).child(engines).into_any_element(),
        None => chart,
    };
    let body = match open.then(|| list(Of::Device(device), s, look)).flatten() {
        Some(list) => v_flex().gap_3().child(chart).child(list).into_any_element(),
        None => chart,
    };
    let stage = &s.histories.fork.stage;
    if stage.is_empty() {
        return body;
    }
    div().relative().child(body).child(stage.driver()).into_any_element()
}

/// A device's chart over `span` seconds with what the options add to it: `height` high where the page sets it, and
/// `listed` when the programs are listed under it.
#[allow(unused_variables)]
fn chart_body(
    original: AnyElement,
    device: Device,
    span: usize,
    height: Option<f32>,
    listed: bool,
    s: &PerfState,
    look: &Look,
) -> AnyElement {
    let memory_height = &s.histories.fork.memory_height;
    let hour = span != POINTS;
    match device {
        // One chart per processor, when the page's buttons ask for them. The layout is ours, and so is its grid.
        Device::Cpu if s.logical_processors && (active(Flag::CpuCores) || height.is_some()) => {
            // as high as the size chosen for the card; at the usual one also as the memory's panel beside it
            let size = s.sizes.get(&device.key()).copied().unwrap_or_default();
            let beside = if hour || size != ChartSize::Medium { 0. } else { memory_height.get() };
            cores::body(original, span, height.unwrap_or(size.chart_height(hour).max(beside)), s, look)
        }
        // the original's own grid: nothing of ours fits over it
        Device::Cpu if s.logical_processors && hour => original,
        // kernel time
        Device::Cpu if active(Flag::KernelTime) => {
            let chart = div().relative().child(original).children(kernel::over_chart(span, s, look)).into_any_element();
            under(chart, pointed(device, span, s, look))
        }
        // separate reads and writes
        Device::Disk(_) | Device::Network if active(Flag::ReadWriteSplit) => {
            let size = s.sizes.get(&device.key()).copied().unwrap_or_default();
            pairs::body(original, device, span, height, size.chart_height(hour), s, look)
        }
        Device::Memory => {
            // details under the pointer: over the program's share too
            let over = pointed(device, span, s, look);
            let mut chart = original;
            let mut taller = false;
            // memory by program
            if active(Flag::MemoryByProgram) {
                chart = programs::body(chart, over, span, listed, s, look);
                taller = true;
            } else {
                chart = under(chart, over);
            }
            // memory composition
            if active(Flag::MemoryComposition) {
                chart = composition::under(chart, hour || height.is_some(), s, look);
                taller = true;
            }
            if height.is_some() {
                return chart;
            }
            if hour || !taller {
                memory_height.set(0.0);
                return chart;
            }
            measured(chart, memory_height.clone())
        }
        _ => under(original, pointed(device, span, s, look)),
    }
}

// details under the pointer
/// `chart` with what lies `over` it.
fn under(chart: AnyElement, over: Option<AnyElement>) -> AnyElement {
    match over {
        Some(over) => div().relative().child(chart).child(over).into_any_element(),
        None => chart,
    }
}

// task manager layout
/// Whether the page is ours: the original's choice of the CPU's graph then opens no panel (`TaskManager::set_cpu_graph`).
pub fn laid_out() -> bool {
    active(Flag::TaskManagerLayout)
}

/// The whole page, when an option draws it its own way.
pub fn page(s: &PerfState, look: &Look, focus: &FocusHandle, cx: &mut Context<crate::app::TaskManager>) -> Option<AnyElement> {
    (active(Flag::TaskManagerLayout) && s.snap.is_some()).then(|| layout::page(s, look, focus, cx))
}

// separate graphics cards
/// Whether `cards` stands in for the device's own panel.
pub fn replaces(device: Device, histories: &Histories) -> bool {
    device == Device::Gpu && gpu::split(histories)
}

/// The Now strip's tiles: `original` as they came, or with an option's own in place of some.
pub fn tiles(original: Vec<AnyElement>, s: &StripState, look: &Look, cx: &mut Context<TaskManager>) -> Vec<AnyElement> {
    if gpu::split(s.histories) { gpu::tiles(original, s, look, cx) } else { original }
}

/// `body` as it is, its height told to `height` in every frame.
fn measured(body: AnyElement, height: Rc<Cell<f32>>) -> AnyElement {
    let probe = canvas(move |bounds, _, _| height.set(f32::from(bounds.size.height)), |_, _, _, _| {});
    div().relative().child(body).child(div().absolute().inset_0().child(probe.size_full())).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{PerSample, at, newest};
    use crate::history::History;

    #[test]
    fn a_paused_page_reads_the_past_it_shows() {
        let mut h = History::default();
        (0..5).for_each(|i| h.push(i as f32));
        assert_eq!(newest(&h, 2, 0), [3.0, 4.0]);
        assert_eq!(newest(&h, 2, 1), [2.0, 3.0]);
        assert_eq!(newest(&h, 9, 2), [0.0, 1.0, 2.0]);
        assert!(newest(&h, 2, 9).is_empty());
        assert_eq!((at(&h, 0), at(&h, 4), at(&h, 5)), (Some(4.0), Some(0.0), None));
    }

    #[test]
    fn a_view_is_built_once_per_sample_and_again_for_another_key() {
        let view = PerSample::<bool, u32>::default();
        assert_eq!(*view.get(1, false, |_| 10), 10);
        assert_eq!(*view.get(1, false, |_| unreachable!("the same sample is drawn from what is kept")), 10);
        assert_eq!(*view.get(1, true, |before| before.unwrap() + 1), 11);
        assert_eq!(*view.get(2, true, |before| before.unwrap() + 1), 12);
    }
}
