//! "Separate graphics cards": on a machine with more than one, a panel for each on the Performance page and a tile for
//! each in the Now strip, named by the driver and marked integrated or dedicated. With one card, or while the cards
//! are not known, the original's panel and tile stay.
//!
//! The load comes from the "GPU Engine" counter the original already reads, whose instances name the adapter by its
//! LUID; what the adapter is comes from DXCore.

use std::collections::HashMap;
use std::rc::Rc;
use std::cell::Cell;
use std::sync::{Arc, Mutex};

use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::DXCore::{
    DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS, DXCoreAdapterProperty, DedicatedAdapterMemory, DriverDescription,
    DriverVersion, IDXCoreAdapter, IDXCoreAdapterFactory, IDXCoreAdapterList, InstanceLuid, IsHardware, IsIntegrated,
    SharedSystemMemory,
};
use windows::core::Interface as _;

use super::hover::{Chart, Subject};
use super::{Extra, Of, PerSample, WIDE_POINTS, drawable, engines, list, luid_in, open_span, over, tooltip};
use crate::app::{Device, TaskManager, devices};
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::fork::config::{Flag, active};
use crate::format;
use crate::history::{Histories, History, POINTS};
use crate::look::Look;
use crate::perf::{PerfState, decimated, whole};
use crate::procs::strip::{Hot, StripState, Tile};
use crate::snapshot::Snapshot;
use crate::text;

/// An adapter's load now: its busiest engine, 0..=100.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    luid: u64,
    percent: f32,
}

/// Task Manager's figure for each adapter: the per-process shares of each engine added up, and the busiest engine. The
/// original takes the busiest of all adapters from the same instances.
pub fn loads(engines: &[(String, f64)]) -> Vec<Load> {
    let mut by_engine: HashMap<&str, f64> = HashMap::new();
    for (name, v) in engines {
        if let Some(at) = name.find("luid_") {
            *by_engine.entry(&name[at..]).or_default() += v;
        }
    }
    let mut busiest: HashMap<u64, f64> = HashMap::new();
    for (engine, v) in by_engine {
        if let Some(luid) = luid_in(engine) {
            let max = busiest.entry(luid).or_default();
            *max = max.max(v);
        }
    }
    let mut out: Vec<Load> =
        busiest.into_iter().map(|(luid, v)| Load { luid, percent: v.clamp(0.0, 100.0) as f32 }).collect();
    out.sort_by_key(|l| l.luid);
    out
}

/// A graphics card, as Windows describes it.
#[derive(Clone, Debug, PartialEq)]
struct Adapter {
    luid: u64,
    name: SharedString,
    integrated: bool,
    dedicated: u64,
    shared: u64,
    driver: String,
}

/// The machine's graphics cards, the integrated ones first as in Task Manager; empty where DXCore is missing (Windows
/// 10 before version 2004) or fails. Blocking: run on a thread of its own.
fn adapters() -> Vec<Adapter> {
    match unsafe { read_adapters() } {
        Ok(mut v) => {
            v.sort_by_key(|a| (!a.integrated, a.luid));
            log::debug!("graphics cards: {v:?}");
            v
        }
        Err(e) => {
            log::warn!("the graphics cards could not be listed: {e}");
            Vec::new()
        }
    }
}

windows::core::link!("kernel32.dll" "system" fn LoadLibraryExW(name: windows::core::PCWSTR, file: isize, flags: u32) -> isize);
windows::core::link!("kernel32.dll" "system" fn GetProcAddress(module: isize, name: windows::core::PCSTR) -> Option<unsafe extern "system" fn() -> isize>);

/// Found at run time, not linked: an exe linked to a DLL that is not there does not start at all.
unsafe fn factory() -> windows::core::Result<IDXCoreAdapterFactory> {
    type Create = unsafe extern "system" fn(*const windows::core::GUID, *mut *mut core::ffi::c_void) -> windows::core::HRESULT;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
    unsafe {
        let module = LoadLibraryExW(windows::core::w!("dxcore.dll"), 0, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if module == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let create = GetProcAddress(module, windows::core::s!("DXCoreCreateAdapterFactory"))
            .ok_or_else(windows::core::Error::from_thread)?;
        let create: Create = std::mem::transmute(create);
        let mut out = std::ptr::null_mut();
        create(&IDXCoreAdapterFactory::IID, &mut out).ok()?;
        Ok(IDXCoreAdapterFactory::from_raw(out))
    }
}

/// A property of a fixed size. `T` must be what DXCore documents for it: the size is checked there.
unsafe fn property<T: Default>(a: &IDXCoreAdapter, which: DXCoreAdapterProperty) -> windows::core::Result<T> {
    let mut v = T::default();
    unsafe { a.GetProperty(which, size_of::<T>(), (&mut v as *mut T).cast())? };
    Ok(v)
}

unsafe fn read_adapters() -> windows::core::Result<Vec<Adapter>> {
    unsafe {
        let list: IDXCoreAdapterList = factory()?.CreateAdapterList(&[DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS])?;
        let mut out = Vec::new();
        for i in 0..list.GetAdapterCount() {
            let a: IDXCoreAdapter = list.GetAdapter(i)?;
            // a C++ bool, one byte; software renderers are not cards
            if property::<u8>(&a, IsHardware)? == 0 {
                continue;
            }
            let mut name = vec![0u8; a.GetPropertySize(DriverDescription)?];
            a.GetProperty(DriverDescription, name.len(), name.as_mut_ptr().cast())?;
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            let luid: LUID = property(&a, InstanceLuid)?;
            let v: u64 = property(&a, DriverVersion)?;
            out.push(Adapter {
                luid: u64::from(luid.HighPart as u32) << 32 | u64::from(luid.LowPart),
                name: String::from_utf8_lossy(&name[..end]).trim().to_string().into(),
                integrated: property::<u8>(&a, IsIntegrated)? != 0,
                dedicated: property(&a, DedicatedAdapterMemory)?,
                shared: property(&a, SharedSystemMemory)?,
                driver: format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xFFFF, (v >> 16) & 0xFFFF, v & 0xFFFF),
            });
        }
        Ok(out)
    }
}

#[derive(Clone, Default)]
pub(super) struct Card {
    pub(super) load: History,
    hot: Hot,
}

#[derive(Clone, Default)]
pub struct Gpus {
    pub(super) cards: HashMap<u64, Card>,
    /// What the cards are, once the thread that reads it is done.
    adapters: Arc<Mutex<Arc<Vec<Adapter>>>>,
    /// The LUIDs the counters listed when the cards were last read: a card added or taken out, or a driver started
    /// again (it gets a new LUID), has them read anew.
    asked: Vec<u64>,
    /// The card whose panel is open while the page's open panel is the graphics one.
    selected: Rc<Cell<Option<u64>>>,
    /// Built by whether a panel is open, which, and over how many seconds.
    view: PerSample<Option<Open>, Vec<View>>,
}

/// The card whose chart is large: which, over how many seconds, and up to which sample (`Data::anchor`).
type Open = (u64, usize, Option<usize>);

/// A card as it is drawn: its panel and its tile.
struct View {
    adapter: Adapter,
    load: Option<f32>,
    minute: Arc<Series>,
    /// The hour, or the span chosen, thinned to the chart's width, and every second of it: only the open panel's.
    hour: Option<(Arc<Series>, Arc<Vec<f32>>)>,
    hot: bool,
    panel_cache: PathCache,
    tile_cache: PathCache,
}

impl Gpus {
    /// Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            if !self.asked.is_empty() {
                *self = Self::default();
            }
            return;
        }
        // the memory counters list every adapter; the engines' only those some process uses
        let mut present: Vec<u64> = snap.devices.gpu_memory.iter().filter_map(|m| luid_in(&m.adapter)).collect();
        present.sort_unstable();
        present.dedup();
        if present.is_empty() {
            return;
        }
        if present != self.asked {
            self.asked = present.clone();
            let slot = self.adapters.clone();
            drop(crate::blocking::run("hypertask-fork-gpus", move || {
                let read = Arc::new(adapters());
                if let Ok(mut slot) = slot.lock() {
                    *slot = read;
                }
            }));
        }
        self.cards.retain(|luid, _| present.contains(luid));
        let Some(loads) = &snap.devices.fork.gpus else { return };
        for luid in present {
            let load = loads.iter().find(|l| l.luid == luid).map_or(0.0, |l| l.percent);
            let card = self.cards.entry(luid).or_default();
            card.load.push(load);
            card.hot.update(Some(load), snap.taken);
        }
    }

    // keep the last hour
    /// Whether the thread that reads what the cards are is done.
    pub fn known(&self) -> bool {
        !self.adapters().is_empty()
    }

    /// Each card's LUID and its driver's name for it.
    pub fn names(&self) -> Vec<(u64, String)> {
        self.adapters().iter().map(|a| (a.luid, a.name.to_string())).collect()
    }

    fn adapters(&self) -> Arc<Vec<Adapter>> {
        self.adapters.lock().map(|a| a.clone()).unwrap_or_default()
    }

    /// The card whose panel is open: the one clicked, or the first when the page was opened some other way.
    fn open(&self, adapters: &[Adapter], expanded: Option<Device>) -> Option<u64> {
        if expanded != Some(Device::Gpu) {
            return None;
        }
        self.selected.get().filter(|l| adapters.iter().any(|a| a.luid == *l)).or(adapters.first().map(|a| a.luid))
    }

    /// `behind` and `back`: `Data`'s.
    fn views(&self, shown: u64, open: Option<Open>, (behind, back): (usize, usize)) -> Rc<Vec<View>> {
        self.view.get(shown, open, |before| {
            let adapters = self.adapters();
            adapters.iter().map(|a| self.build(a, open.filter(|o| o.0 == a.luid).map(|o| o.1), (behind, back), before)).collect()
        })
    }

    fn build(&self, adapter: &Adapter, open: Option<usize>, (behind, back): (usize, usize), before: Option<&Vec<View>>) -> View {
        static NONE: std::sync::LazyLock<Card> = std::sync::LazyLock::new(Card::default);
        let card = self.cards.get(&adapter.luid).unwrap_or(&NONE);
        let before = before.and_then(|v| v.iter().find(|v| v.adapter.luid == adapter.luid));
        let series = |values, span, bucket| Arc::new(Series { values, max: 100.0, span, bucket });
        View {
            adapter: adapter.clone(),
            load: super::at(&card.load, behind),
            minute: series(drawable(&card.load, POINTS, behind), POINTS, 1),
            hour: open.map(|span| {
                let seconds = drawable(&card.load, span, back);
                let (drawn, bucket) = decimated(&seconds, WIDE_POINTS);
                (series(drawn, span, bucket), Arc::new(seconds))
            }),
            hot: card.hot.on(),
            panel_cache: before.map(|v| v.panel_cache.clone()).unwrap_or_default(),
            tile_cache: before.map(|v| v.tile_cache.clone()).unwrap_or_default(),
        }
    }
}

/// Whether the cards are shown one by one now.
pub fn split(histories: &Histories) -> bool {
    active(Flag::GpuSplit) && histories.fork.gpu.adapters().len() > 1
}

/// "GPU 0 · Integrated".
fn label(i: usize, a: &Adapter) -> String {
    let kind = if a.integrated { text::fork_gpu_integrated() } else { text::fork_gpu_dedicated() };
    format!("{} {i} \u{b7} {kind}", text::card_gpu())
}

/// The card's load, second by second.
pub fn load_of(luid: u64, histories: &Histories) -> Option<&History> {
    histories.fork.gpu.cards.get(&luid).map(|c| &c.load)
}

/// How much memory of its own the card has, and how much of the machine's it may use, bytes.
pub fn memory_of(luid: u64, histories: &Histories) -> Option<(u64, u64)> {
    let adapters = histories.fork.gpu.adapters();
    adapters.iter().find(|a| a.luid == luid).map(|a| (a.dedicated, a.shared))
}

/// The adapter's memory in use, bytes: its own, and what it uses of the machine's.
fn memory(luid: u64, snap: &Snapshot) -> (u64, u64) {
    let mine = snap.devices.gpu_memory.iter().filter(|m| luid_in(&m.adapter) == Some(luid));
    mine.fold((0, 0), |(d, s), m| (d + m.dedicated, s + m.shared))
}

pub fn cards(s: &PerfState, look: &Look, cx: &mut Context<TaskManager>) -> Vec<AnyElement> {
    let data = &s.histories.fork;
    let open = data.gpu.open(&data.gpu.adapters(), s.expanded);
    let views = data.gpu.views(data.shown, open.map(|luid| (luid, open_span(Device::Gpu, s), None)), (data.behind(), data.back()));
    // two to a row after the other devices' panels, and the last one, alone in its row, takes the whole of it
    let before = devices(s.snap).iter().filter(|d| **d != Device::Gpu).count();
    let last_alone = (before + views.len()) % 2 == 1;
    views
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let is_open = open == Some(v.adapter.luid);
            let full = is_open || (last_alone && i + 1 == views.len());
            div()
                .p_1()
                .flex_basis(relative(if full { 1.0 } else { 0.5 }))
                .flex_grow(1.)
                .child(card(i, v, is_open, s, look, cx))
                .into_any_element()
        })
        .collect()
}

/// What the card is and holds, under its opened chart.
fn details(a: &Adapter, s: &PerfState) -> (Vec<String>, Vec<String>) {
    let (dedicated, shared) = s.snap.map(|snap| memory(a.luid, snap)).unwrap_or_default();
    let live = vec![
        text::detail(text::dedicated_gpu_memory(), &format::used_of_total(dedicated, a.dedicated)),
        text::detail(text::shared_gpu_memory(), &format::used_of_total(shared, a.shared)),
    ];
    (live, vec![text::detail(text::driver_version(), &a.driver)])
}

/// The cards for a page that is not the grid.
pub fn extras(s: &PerfState) -> Vec<Extra> {
    let data = &s.histories.fork;
    let open = data.gpu.open(&data.gpu.adapters(), s.expanded);
    // zoom and navigation: a stretch of its own is shown whether the page has the panel open or not
    let window = data.nav.window();
    let large = open.or_else(|| window.and_then(|_| data.layout.card()));
    let large = large.map(|luid| (luid, window.map_or(data.layout.long_span(), |w| w.span), data.anchor()));
    let views = data.gpu.views(data.shown, large, (data.behind(), data.back()));
    views
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let (adapter, all, selected, luid) =
                (v.adapter.clone(), views.clone(), data.gpu.selected.clone(), v.adapter.luid);
            Extra {
                luid,
                label: label(i, &v.adapter),
                name: v.adapter.name.clone(),
                value: v.load.map_or_else(|| text::NO_VALUE.into(), format::percent),
                minute: v.minute.clone(),
                open: open == Some(luid),
                details: Box::new(move |s| details(&adapter, s)),
                chart: Box::new(move |s, look| chart(i, &all[i], s, look)),
                select: Rc::new(move || selected.set(Some(luid))),
            }
        })
        .collect()
}

/// A panel as the original draws the other devices'.
fn card(i: usize, v: &View, open: bool, s: &PerfState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let pal = &look.palette;
    let color = look.metrics.gpu;
    let a = &v.adapter;
    let value = v.load.map_or_else(|| text::NO_VALUE.into(), format::percent);
    let details = open.then(|| details(a, s));
    let programs = open.then(|| list(Of::Card(a.luid), s, look)).flatten();
    let (selected, luid) = (s.histories.fork.gpu.selected.clone(), a.luid);
    let other_open = s.expanded == Some(Device::Gpu) && !open;
    v_flex()
        .id(("fork-gpu-panel", i))
        .gap_2()
        .p_3()
        .rounded_lg()
        .bg(pal.tile_bg)
        .border_1()
        .border_color(if open { pal.selection_border } else { pal.border })
        .cursor_pointer()
        .hover(|s| s.bg(pal.tile_hover))
        .child(
            h_flex()
                .justify_between()
                .items_end()
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().text_xs().text_color(pal.text_secondary).child(label(i, a).to_uppercase()))
                        .child(div().text_sm().text_color(pal.text).truncate().child(a.name.clone())),
                )
                .child(
                    div().text_2xl().text_color(if v.load.is_some() { color } else { pal.text_tertiary }).child(value),
                ),
        )
        .child(div().h(px(if open { 200. } else { 120. })).child(chart(i, v, s, look)))
        // gpu engines
        .children(open.then(|| engines::under(Of::Card(a.luid), &label(i, a), open_span(Device::Gpu, s), s, look)).flatten())
        .children(programs)
        .children(details.map(|(live, fixed)| {
            h_flex().flex_wrap().gap_x_6().gap_y_1().text_sm().text_color(pal.text_secondary).children(live.into_iter().chain(fixed))
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            selected.set(Some(luid));
            if other_open {
                // from one card's panel to the other's: the page's open panel stays the graphics one
                cx.notify();
            } else {
                this.toggle_panel(Device::Gpu, window, cx);
            }
        }))
        .into_any_element()
}

/// The faint grid, the curve, the scale's top and the tooltip, as in the original's panels.
fn chart(i: usize, v: &View, s: &PerfState, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let (series, seconds) = match &v.hour {
        Some((series, seconds)) => (series.clone(), &seconds[..]),
        None => (v.minute.clone(), &v.minute.values[..]),
    };
    let (span, top) = (series.span, series.max);
    let hover = AreaChart::new(crate::perf::padded(seconds, span))
        .id(("fork-gpu-chart", i))
        .x(move |d: &(usize, Option<f32>)| SharedString::from(text::seconds_ago(span - 1 - d.0)))
        .y(|d: &(usize, Option<f32>)| d.1.unwrap_or(0.0))
        .linear()
        .stroke(gpui_kit::transparent_black())
        .fill(gpui_kit::transparent_black())
        .y_domain(0.0, top)
        .x_axis(false)
        .grid(false)
        .appear(false)
        .tooltip_value(|d: &(usize, Option<f32>), _, _| {
            d.1.map_or_else(|| text::NO_VALUE.to_string(), format::percent).into()
        });
    let grid = v_flex().absolute().inset_0().border_1().border_color(pal.divider).children(
        (0..4).map(|i| div().flex_1().when(i > 0, |el| el.border_t_1().border_color(pal.divider.opacity(0.5)))),
    );
    let hover = tooltip(hover);
    // details under the pointer
    let luid = v.adapter.luid;
    let on = Subject {
        chart: Chart::Of(Of::Card(luid)),
        title: label(i, &v.adapter),
        series: &series,
        history: load_of(luid, s.histories),
        color: look.metrics.gpu,
        pair: None,
    };
    let over = over(on, s, look);
    let line = sparkline(series, look.metrics.gpu, s.drawing.clone(), v.panel_cache.clone(), Shape::PANEL);
    div()
        .relative()
        .size_full()
        .child(grid)
        .child(div().absolute().inset_0().child(line))
        .child(
            div().absolute().top_1().left_1p5().text_xs().text_color(pal.text_tertiary).child(whole(&format::percent(top))),
        )
        .child(div().absolute().inset_0().child(hover))
        .children(over)
        .into_any_element()
}

/// The strip's tiles with one per card in place of the graphics one, which is the last.
pub fn tiles(mut tiles: Vec<AnyElement>, s: &StripState, look: &Look, cx: &mut Context<TaskManager>) -> Vec<AnyElement> {
    let data = &s.histories.fork;
    tiles.pop();
    for (i, v) in data.gpu.views(data.shown, None, (data.behind(), data.behind())).iter().enumerate() {
        tiles.push(tile(i, v, s, look, cx));
    }
    tiles
}

/// A tile as the original draws the other devices'. Both cards sort the table by the one graphics column.
fn tile(i: usize, v: &View, s: &StripState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let p = &look.palette;
    let a = &v.adapter;
    let sorted = s.sort.key == Tile::Gpu.sort_key();
    let name = format!("{} {i}", text::card_gpu());
    let value = v.load.map_or_else(|| text::NO_VALUE.into(), format::percent);
    let figure_color = if v.hot { look.metrics.warm } else if v.load.is_some() { p.text } else { p.text_tertiary };
    // an integrated card has next to no memory of its own: what it takes of the machine's is the figure that says something
    let caption = s.snap.map(|snap| memory(a.luid, snap)).map(|(dedicated, shared)| {
        // short: with six tiles or more the original's "… graphics memory" does not fit
        text::detail(text::card_memory(), &format::bytes(if a.integrated { shared } else { dedicated }))
    });
    let tip = if sorted { text::tile_open_tip(&name) } else { text::tile_sort_tip(text::card_gpu()) };
    let tip = format!("{}\n{tip}", a.name);
    let open_tip = text::tile_open_tip(&name);
    let (selected, luid) = (s.histories.fork.gpu.selected.clone(), a.luid);
    let select = selected.clone();

    div()
        .id(("fork-gpu-tile", i))
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded_lg()
        .overflow_hidden()
        .bg(p.tile_bg)
        .border_1()
        .border_color(if sorted { p.selection_border } else { p.border })
        .cursor_pointer()
        .hover(|st| st.bg(p.tile_hover))
        .child(div().absolute().top(px(1.)).left_0().right_0().bottom_0().child(sparkline(
            v.minute.clone(),
            look.metrics.gpu,
            s.drawing.clone(),
            v.tile_cache.clone(),
            Shape::TILE,
        )))
        .child(div().absolute().top_0().left(px(8.)).right(px(8.)).h(px(1.)).bg(p.divider))
        .child(
            v_flex()
                .absolute()
                .inset_0()
                .px(px(10.))
                .py(px(5.))
                .child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(if sorted { p.accent } else { p.text_secondary })
                        .child(label(i, a)),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .when(v.hot, |el| el.child(div().size(px(7.)).rounded_full().bg(look.metrics.warm)))
                        .child(
                            div()
                                .text_size(px(20.))
                                .line_height(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(figure_color)
                                .font_features(text::tabular_digits())
                                .child(value),
                        ),
                )
                .children(caption.map(|c| {
                    div().text_size(px(11.)).text_color(p.text_secondary).truncate().pr(px(18.)).child(c)
                })),
        )
        .child(
            div()
                .id(("fork-gpu-tile-open", i))
                .absolute()
                .bottom(px(5.))
                .right(px(5.))
                .size(px(18.))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.text_tertiary)
                .hover(|st| st.bg(p.hover).text_color(p.text))
                .tooltip(move |window, cx| Tooltip::new(open_tip.clone()).build(window, cx))
                .child(Icon::new(IconName::Info).path("icons/arrow-up-right.svg").small())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    select.set(Some(luid));
                    this.open_device(Device::Gpu, window, cx);
                })),
        )
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            selected.set(Some(luid));
            this.tile_clicked(Tile::Gpu, window, cx)
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Load, adapters, loads, luid_in};

    #[test]
    fn the_luid_is_read_from_both_counters_names() {
        assert_eq!(luid_in("luid_0x00000000_0x0000d5f1_phys_0"), Some(0xd5f1));
        assert_eq!(luid_in("pid_12_luid_0x00000001_0x0000D5F1_phys_0_eng_3_engtype_3D"), Some(0x1_0000_d5f1));
        assert_eq!(luid_in("pid_12_eng_3"), None);
        assert_eq!(luid_in("luid_0x00000000"), None);
        assert_eq!(luid_in("luid_x_y"), None);
    }

    #[test]
    fn each_adapter_has_its_own_busiest_engine() {
        let e = |pid: u32, luid: &str, eng: u32, v: f64| {
            (format!("pid_{pid}_luid_0x00000000_0x{luid}_phys_0_eng_{eng}_engtype_3D"), v)
        };
        let l = loads(&[
            // two processes on one engine add up
            e(1, "0000000a", 0, 30.0),
            e(2, "0000000a", 0, 25.0),
            e(1, "0000000a", 1, 40.0),
            e(3, "0000000b", 0, 5.0),
            ("odd".into(), 99.0),
        ]);
        assert_eq!(l, [Load { luid: 0xa, percent: 55.0 }, Load { luid: 0xb, percent: 5.0 }]);
        assert!(loads(&[]).is_empty());
    }

    #[test]
    fn the_graphics_cards_are_listed() {
        // whatever this machine has (none on a build server): the calls return, and a card has a name
        let cards = adapters();
        eprintln!("{cards:#?}");
        assert!(cards.iter().all(|a| !a.name.is_empty() && a.luid != 0));
    }
}
