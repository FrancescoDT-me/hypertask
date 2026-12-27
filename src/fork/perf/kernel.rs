//! "Kernel time": how much of the processors' time goes to Windows itself and its drivers, interrupts included, as an
//! area of its own under the CPU's line. A driver that holds a processor up shows here and in no program.

use std::cell::RefCell;
use std::sync::Arc;

use gpui_kit::component::h_flex;
use gpui_kit::*;
use windows::Win32::System::Performance::{
    PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
};
use windows::core::{HSTRING, PCWSTR};

use super::hover::ground;
use super::{PerSample, WIDE_POINTS, at, drawable, highlight};
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::format;
use crate::history::History;
use crate::look::Look;
use crate::perf::{PerfState, decimated};
use crate::snapshot::Snapshot;
use crate::text;
use crate::win::pdh;

/// Filled more than the load's own area, which fades to nothing.
pub const SHAPE: Shape = Shape { fill: 0.75, fade_in: None };

struct Query {
    query: PDH_HQUERY,
    time: PDH_HCOUNTER,
}

impl Query {
    fn open() -> Option<Query> {
        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut q = Query { query, time: Default::default() };
        let path = r"\Processor Information(*)\% Privileged Time";
        let status = unsafe { PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut q.time) };
        if status != 0 {
            log::info!("counter {path} is unavailable (0x{status:08x})");
            return None;
        }
        Some(q)
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

thread_local! {
    /// As `composition::QUERY`.
    static QUERY: RefCell<Option<Option<Query>>> = const { RefCell::new(None) };
}

/// Each processor's share, 0..=100, in the order of `DeviceLoad::cores`; on the collector's thread. Off, the query is
/// closed.
pub fn sample(on: bool) -> Option<Vec<f32>> {
    QUERY.with_borrow_mut(|slot| {
        if !on {
            *slot = None;
            return None;
        }
        let q = slot.get_or_insert_with(Query::open).as_ref()?;
        if unsafe { PdhCollectQueryData(q.query) } != 0 {
            return None;
        }
        let cores: Vec<f32> = pdh::cores(pdh::array(Some(q.time))).into_iter().map(|c| c.load).collect();
        (!cores.is_empty()).then_some(cores)
    })
}

#[derive(Clone, Default)]
pub struct Kernel {
    pub(super) total: History,
    pub(super) cores: Vec<History>,
    view: PerSample<(usize, Option<usize>), Option<Arc<Series>>>,
    cache: PathCache,
}

impl Kernel {
    /// Grows with the processors' own histories. Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            if !self.cores.is_empty() {
                *self = Self::default();
            }
            return;
        }
        let loads = &snap.devices.cores;
        let Some(shares) = snap.devices.fork.kernel.as_ref().filter(|k| k.len() == loads.len()) else {
            // a second that was missed is still a second
            if !self.cores.is_empty() {
                self.total.push(0.);
                self.cores.iter_mut().for_each(|h| h.push(0.));
            }
            return;
        };
        if self.cores.len() != shares.len() {
            *self = Self { cores: vec![History::default(); shares.len()], ..Self::default() };
        }
        // read a moment after the load, it can come out above it
        self.total.push((shares.iter().sum::<f32>() / shares.len() as f32).min(snap.cpu_total));
        for ((h, share), load) in self.cores.iter_mut().zip(shares).zip(loads) {
            h.push(share.min(load.load));
        }
    }

    pub fn core(&self, i: usize) -> Option<&History> {
        self.cores.get(i)
    }

    /// The share `back` seconds before the drawable, of one processor or of all.
    pub fn share(&self, core: Option<usize>, back: usize) -> Option<f32> {
        at(core.map_or(Some(&self.total), |i| self.cores.get(i))?, back).filter(|v| v.is_finite())
    }
}

/// Over the one chart of all processors: the area and its name.
pub fn over_chart(span: usize, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let data = &s.histories.fork;
    let view = data.kernel.view.get(data.shown, (span, data.anchor()), |_| {
        let seconds = drawable(&data.kernel.total, span, data.back());
        seconds.last()?;
        let (values, bucket) = decimated(&seconds, WIDE_POINTS);
        Some(Arc::new(Series { values, max: 100., span, bucket }))
    });
    let series = (*view).as_ref()?;
    let pal = &look.palette;
    let area = sparkline(series.clone(), highlight(look.metrics.cpu, pal), s.drawing.clone(), data.kernel.cache.clone(), SHAPE);
    let name = legend(s, look)?.absolute().top_1().right_1p5().px_1p5().rounded(px(3.)).bg(ground(pal));
    Some(div().absolute().inset_0().child(div().absolute().inset_0().child(area)).child(name).into_any_element())
}

/// The area's shade, its name and its figure at the chart's right edge.
pub fn legend(s: &PerfState, look: &Look) -> Option<Div> {
    let data = &s.histories.fork;
    let now = data.kernel.share(None, data.back())?;
    let pal = &look.palette;
    Some(
        h_flex()
            .gap_1p5()
            .items_center()
            .text_xs()
            .text_color(pal.text)
            .font_features(text::tabular_digits())
            .child(div().flex_none().size(px(8.)).rounded(px(2.)).bg(highlight(look.metrics.cpu, pal)))
            .child(text::fork_kernel())
            .child(format::percent(now)),
    )
}

#[cfg(test)]
mod tests {
    use super::sample;

    #[test]
    fn every_processor_has_a_share() {
        assert!(sample(false).is_none());
        sample(true);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let cores = sample(true).expect("the counter");
        let mut all = crate::win::pdh::Counters::open().expect("PDH");
        all.sample();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(cores.len(), all.sample().cores.len());
        assert!(cores.iter().all(|c| (0.0..=100.0).contains(c)));
        sample(false);
    }
}
