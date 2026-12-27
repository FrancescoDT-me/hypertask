//! "Memory composition": a bar under the memory chart (in the Task Manager layout, under the hour's) with what the machine's memory is doing: in use, modified,
//! standby, free, as Task Manager's. The page lists' sizes come from the Memory performance counters, which need no
//! administrator rights (`SystemMemoryListInformation` does).

use std::cell::RefCell;
use std::collections::VecDeque;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::{HSTRING, PCWSTR};

use super::past;
use super::stage::Key;
use crate::format;
use crate::look::Look;
use crate::look::palette::Palette;
use crate::motion::springs;
use crate::perf::PerfState;
use crate::snapshot::Snapshot;
use crate::text;

/// The page lists, bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lists {
    pub(super) modified: u64,
    pub(super) standby: u64,
    pub(super) free: u64,
}

const MODIFIED: &str = r"\Memory\Modified Page List Bytes";
const STANDBY: [&str; 3] = [
    r"\Memory\Standby Cache Core Bytes",
    r"\Memory\Standby Cache Normal Priority Bytes",
    r"\Memory\Standby Cache Reserve Bytes",
];
const FREE: &str = r"\Memory\Free & Zero Page List Bytes";

/// A query of its own: the original's `pdh::Counters` stays as it is.
struct Query {
    query: PDH_HQUERY,
    modified: PDH_HCOUNTER,
    standby: [PDH_HCOUNTER; 3],
    free: PDH_HCOUNTER,
}

impl Query {
    /// `None` when any of the counters is missing: part of a composition would be a wrong one.
    fn open() -> Option<Query> {
        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        // made first, so that a counter that is missing closes the query again
        let mut q = Query { query, modified: Default::default(), standby: Default::default(), free: Default::default() };
        let add = |path: &str| {
            let mut c = PDH_HCOUNTER::default();
            let status = unsafe { PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut c) };
            if status != 0 {
                log::info!("counter {path} is unavailable (0x{status:08x})");
            }
            (status == 0).then_some(c)
        };
        q.modified = add(MODIFIED)?;
        for (slot, path) in q.standby.iter_mut().zip(STANDBY) {
            *slot = add(path)?;
        }
        q.free = add(FREE)?;
        Some(q)
    }

    fn read(&self) -> Option<Lists> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let value = |c: PDH_HCOUNTER| {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            let status = unsafe { PdhGetFormattedCounterValue(c, PDH_FMT_LARGE, None, &mut v) };
            (status == 0 && v.CStatus == 0).then(|| unsafe { v.Anonymous.largeValue }.max(0) as u64)
        };
        let mut standby = 0;
        for c in self.standby {
            standby += value(c)?;
        }
        Some(Lists { modified: value(self.modified)?, standby, free: value(self.free)? })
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
    /// The collector's thread's query: not opened yet, or opened (`None` inside: the counters are not there, and
    /// asking again each second would not bring them).
    static QUERY: RefCell<Option<Option<Query>>> = const { RefCell::new(None) };
}

/// One reading, on the collector's thread. Off, the query is closed.
pub fn sample(on: bool) -> Option<Lists> {
    QUERY.with_borrow_mut(|slot| {
        if !on {
            *slot = None;
            return None;
        }
        slot.get_or_insert_with(Query::open).as_ref()?.read()
    })
}

/// The lists of each second of the hour, `None` where they were not read: the bar says what the memory was doing at the
/// chart's right edge, also when that is in the past.
#[derive(Clone, Default)]
pub struct Composition {
    pub(super) seconds: VecDeque<Option<Lists>>,
}

impl Composition {
    /// Grows with the memory's own history. Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            self.seconds = VecDeque::new();
        } else if snap.mem_total > 0 {
            past::keep(&mut self.seconds, snap.devices.fork.lists);
        }
    }

    fn at(&self, back: usize) -> Option<Lists> {
        *past::back(&self.seconds, back)?
    }
}

/// In use, modified, standby, free: bytes that add up to `total`. The lists and the total are read a moment apart, so
/// what is in use is the rest, and never less than nothing.
fn parts(total: u64, l: Lists) -> [u64; 4] {
    let free = l.free.min(total);
    let standby = l.standby.min(total - free);
    let modified = l.modified.min(total - free - standby);
    [total - free - standby - modified, modified, standby, free]
}

/// The original's grid: `chart` with the bar under it.
pub fn under(chart: AnyElement, wide: bool, s: &PerfState, look: &Look) -> AnyElement {
    match bar(wide, s, look) {
        Some(bar) => v_flex().gap_2().child(chart).child(bar).into_any_element(),
        None => chart,
    }
}

/// `wide`: the bar spans the page, and more of its parts have room for their names.
pub fn bar(wide: bool, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let data = &s.histories.fork;
    let lists = data.composition.at(data.back())?;
    let snap = s.snap.filter(|snap| snap.mem_total > 0)?;
    let pal = &look.palette;
    let color = look.metrics.memory;
    // one colour from full to faint: the parts are steps from "taken" to "to be had", not four things of their own
    let colors = [color, color.opacity(0.65), color.opacity(0.35), pal.text_tertiary.opacity(0.25)];
    let names = [text::mem_in_use(), text::fork_mem_modified(), text::fork_mem_standby(), text::fork_mem_free()];
    let bytes = parts(snap.mem_total, lists);
    let share = |i: usize| (bytes[i] as f64 / snap.mem_total as f64) as f32;
    // a part with the room says its name inside, so no colour has to be looked up; the others are named under the bar
    let named = |i: usize| share(i) >= if wide { 0.12 } else { 0.3 };
    let on_full: Hsla = if pal.dark { rgb(0x17102b) } else { rgb(0xffffff) }.into();
    let bar = h_flex().w_full().h(px(20.)).gap(px(2.)).children((0..4).map(|i| {
        let tip = text::detail(names[i], &format::bytes(bytes[i]));
        div()
            .id(("fork-memory-part", i))
            .h_full()
            // shares of what the gaps leave, not of the whole width: the bar never overflows
            .flex_basis(px(0.))
            .flex_grow(s.histories.fork.stage.go(Key::Part(i), share(i), share(i), springs::SMOOTH).max(0.0))
            .min_w_0()
            .overflow_hidden()
            .rounded(px(2.))
            .bg(colors[i])
            .when(named(i), |el| {
                el.flex()
                    .items_center()
                    .px_1p5()
                    .text_xs()
                    .whitespace_nowrap()
                    .text_color(if i == 0 { on_full } else { pal.text })
                    .child(if wide { names[i].to_string() } else { format!("{} {}", names[i], format::bytes(bytes[i])) })
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    }));
    if wide {
        // every part with its figure, in the bar's order, on the columns of the figures under it
        let parts = (0..4).map(|i| {
            v_flex()
                .min_w_0()
                .px_3()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().flex_none().size(px(8.)).rounded(px(2.)).bg(colors[i]))
                        .child(div().text_xs().text_color(pal.text_tertiary).truncate().child(names[i])),
                )
                .child(div().text_sm().text_color(pal.text_secondary).truncate().child(format::bytes(bytes[i])))
        });
        let parts = div().grid().grid_cols(4).gap_x_2().children(parts);
        return Some(v_flex().gap_2().child(bar).child(parts).into_any_element());
    }
    let entries = (0..4).filter(|i| !named(*i)).map(|i| Entry { color: colors[i], name: names[i].into(), value: format::bytes(bytes[i]) });
    Some(v_flex().gap_2().child(bar).child(legend(entries, pal)).into_any_element())
}

/// A legend's entry: its colour, its name, and its figure now.
struct Entry {
    color: Hsla,
    name: SharedString,
    value: String,
}

/// The colours of a chart named under it, each with its figure. The text is in the text colours: the square beside it
/// carries the identity.
fn legend(entries: impl IntoIterator<Item = Entry>, pal: &Palette) -> AnyElement {
    h_flex()
        .flex_wrap()
        .gap_x_3()
        .gap_y_0p5()
        .text_xs()
        .children(entries.into_iter().map(|e| {
            h_flex()
                .gap_1()
                .items_center()
                .child(div().flex_none().size(px(8.)).rounded(px(2.)).bg(e.color))
                .child(div().max_w(px(150.)).truncate().text_color(pal.text_secondary).child(e.name))
                .child(div().flex_none().text_color(pal.text).font_features(crate::text::tabular_digits()).child(e.value))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Lists, parts, sample};

    #[test]
    fn the_parts_add_up_to_the_total() {
        assert_eq!(parts(100, Lists { modified: 5, standby: 40, free: 15 }), [40, 5, 40, 15]);
        // read a moment apart, the lists can come out larger than the total
        for l in [Lists { modified: 50, standby: 60, free: 30 }, Lists { modified: 1, standby: 1, free: 500 }] {
            assert_eq!(parts(100, l).iter().sum::<u64>(), 100);
        }
        assert_eq!(parts(0, Lists { modified: 1, standby: 1, free: 1 }), [0; 4]);
    }

    #[test]
    fn the_lists_are_read_without_administrator_rights() {
        let Some(l) = sample(true) else {
            eprintln!("no memory list counters on this machine");
            return;
        };
        let (total, available) = crate::win::sysproc::memory().unwrap();
        assert!(l.standby + l.free <= total && l.standby > 0, "{l:?} of {total}");
        // Windows' "available" is the standby and free lists; the two are read a moment apart
        assert!((l.standby + l.free).abs_diff(available) < total / 10, "{l:?}, {available} available");
        assert_eq!(sample(false), None);
    }
}
