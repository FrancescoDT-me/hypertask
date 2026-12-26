//! "Heaviest programs": under an opened device's chart, the programs that use it, each with its figure and a bar. A
//! program is every process of the same name. A click on a heading sorts by name or by use, a second click turns the
//! order around; under the memory chart a click on a program picks it there.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::stage::Key;
use super::{Of, PerSample, Pick, can_pick, highlight, is_system, luid_in, program_label};
use crate::app::{Device, device_color};
use crate::fork::ui;
use crate::format;
use crate::look::Look;
use crate::look::palette::Palette;
use crate::motion::springs;
use crate::perf::PerfState;
use crate::procs::anim::REORDER;
use crate::snapshot::{ProcInfo, Snapshot};
use crate::text;

/// How many programs are listed before "Show all".
const LISTED: usize = 8;
/// A row's height.
pub const ROW: f32 = 26.;
/// How many rows a row slides at most.
const FAR: f32 = 3.;

/// How much of one graphics card a process uses: its busiest engine there, 0..=100.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuUse {
    pub luid: u64,
    pub pid: u32,
    pub percent: f32,
}

/// From the "GPU Engine" counter's instances: `pid_<pid>_luid_..`. The original's figure per process is the busiest
/// engine of all the cards.
pub fn gpu_uses(engines: &[(String, f64)]) -> Vec<GpuUse> {
    let mut busiest: HashMap<(u64, u32), f64> = HashMap::new();
    for (name, v) in engines {
        let pid = name.strip_prefix("pid_").and_then(|n| n.split('_').next()).and_then(|n| n.parse().ok());
        if let (Some(luid), Some(pid)) = (luid_in(name), pid) {
            let max = busiest.entry((luid, pid)).or_default();
            *max = max.max(*v);
        }
    }
    let mut out: Vec<GpuUse> = busiest
        .into_iter()
        .filter(|(_, v)| *v > 0.0)
        .map(|((luid, pid), v)| GpuUse { luid, pid, percent: v.clamp(0.0, 100.0) as f32 })
        .collect();
    out.sort_by_key(|u| (u.luid, u.pid));
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Use,
}

/// Names go from A, uses from the largest, unless `turned`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub by: Column,
    pub turned: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Sort { by: Column::Use, turned: false }
    }
}

impl Sort {
    fn clicked(self, by: Column) -> Sort {
        Sort { by, turned: self.by == by && !self.turned }
    }

    fn ascending(self) -> bool {
        (self.by == Column::Name) != self.turned
    }
}

#[derive(Clone, Default)]
pub struct Top {
    sort: Rc<Cell<Sort>>,
    /// Every program is listed, not only the heaviest.
    all: Rc<Cell<bool>>,
    view: PerSample<(Of, Sort, bool), View>,
}

struct Row {
    pick: Pick,
    name: SharedString,
    used: f64,
}

struct View {
    rows: Vec<Row>,
    /// How many programs use the device, listed or not.
    count: usize,
    max: f64,
    /// Windows does not say who uses it (the network, without administrator rights).
    unknown: bool,
}

/// What a process uses of the device, in the unit `figure` writes; `None` where Windows does not say.
pub fn used(p: &ProcInfo, of: Of) -> Option<f64> {
    match of {
        Of::Device(Device::Cpu) => Some(f64::from(p.cpu)),
        Of::Device(Device::Memory) => Some(p.memory as f64),
        // not per disk: Windows counts a process's reads and writes, not where they go
        Of::Device(Device::Disk(_)) => Some(p.io_bps as f64),
        Of::Device(Device::Network) => p.net_bps.map(|b| b as f64),
        Of::Device(Device::Gpu) => Some(f64::from(p.gpu)),
        // its panel lists the components, not the programs
        Of::Device(Device::Power) | Of::Card(_) => None,
    }
}

pub fn figure(of: Of, v: f64) -> String {
    match of {
        Of::Device(Device::Memory) => format::bytes(v as u64),
        Of::Device(Device::Disk(_)) => format::rate(v as u64),
        Of::Device(Device::Network) => format::bits(v as u64),
        Of::Device(Device::Power) => format::watts(v as f32),
        Of::Device(Device::Cpu | Device::Gpu) | Of::Card(_) => format::percent(v as f32),
    }
}

fn build(of: Of, sort: Sort, all: bool, snap: &Snapshot) -> View {
    let memory = of == Of::Device(Device::Memory);
    let percent = matches!(of, Of::Device(Device::Cpu | Device::Gpu) | Of::Card(_));
    let on_card: HashMap<u32, f64> = match of {
        Of::Card(luid) => {
            let uses = snap.devices.fork.gpu_programs.iter().flatten();
            uses.filter(|u| u.luid == luid).map(|u| (u.pid, f64::from(u.percent))).collect()
        }
        Of::Device(_) => HashMap::new(),
    };
    let mut unknown = true;
    let mut programs: HashMap<String, Row> = HashMap::new();
    // the idle process uses nothing, and the system's memory is a row of its own
    for p in snap.procs.iter().filter(|p| p.pid != 0 && !(memory && is_system(p))) {
        let v = match of {
            Of::Card(_) => Some(on_card.get(&p.pid).copied().unwrap_or(0.0)),
            Of::Device(_) => used(p, of),
        };
        let Some(v) = v else { continue };
        unknown = false;
        let name = p.name.to_lowercase();
        let row = programs.entry(name.clone()).or_insert_with(|| Row {
            pick: Pick::Program(name),
            name: program_label(p),
            used: 0.0,
        });
        row.used += v;
    }
    let mut rows: Vec<Row> = programs.into_values().collect();
    if percent {
        rows.iter_mut().for_each(|r| r.used = r.used.min(100.0));
    }
    if memory {
        let programs: f64 = rows.iter().map(|r| r.used).sum();
        let used = (snap.mem_used as f64 - programs).max(0.0);
        rows.push(Row { pick: Pick::System, name: text::fork_mem_system().into(), used });
    }
    // what would read as nothing is not a use
    rows.retain(|r| r.used >= if percent { 0.05 } else { 1.0 });
    let count = rows.len();
    let by_name = |a: &Row, b: &Row| a.name.to_lowercase().cmp(&b.name.to_lowercase());
    // the heaviest are chosen first, then put in the order asked for: sorting by name reorders the same programs
    rows.sort_by(|a, b| b.used.total_cmp(&a.used).then_with(|| by_name(a, b)));
    let max = rows.first().map_or(0.0, |r| r.used);
    if !all {
        rows.truncate(LISTED);
    }
    if sort.by == Column::Name {
        rows.sort_by(by_name);
    }
    if sort.turned {
        rows.reverse();
    }
    View { rows, count, max, unknown }
}

/// Where a row `away` rows from its place is drawn, in rows from it, and how much of it shows. A row that trades places
/// with a neighbour slides there whole; one from the other end of a long list (another order was chosen) would leave the
/// list empty on its way, so it fades in over the last few rows instead.
pub fn slide(away: f32) -> (f32, f32) {
    (away.clamp(-FAR, FAR), 1.0 - ((away.abs() - FAR) / FAR).clamp(0.0, 1.0))
}

/// A column's heading: a click sorts by it, a second one turns the order around.
pub fn heading(state: &Rc<Cell<Sort>>, by: Column, label: &'static str, pal: &Palette) -> Stateful<Div> {
    let (state, sort) = (state.clone(), state.get());
    let on = sort.by == by;
    let arrow = if sort.ascending() { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" };
    h_flex()
        .id(("fork-top-heading", by as usize))
        .gap_1()
        .items_center()
        .px_1()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|el| el.bg(pal.hover))
        .text_color(if on { pal.text } else { pal.text_secondary })
        .child(label)
        // the place of the arrow is kept, so the headings don't move when the order changes
        .child(div().size(px(12.)).when(on, |el| el.child(ui::icon(arrow, 12., pal.text))))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            state.set(sort.clicked(by));
            window.refresh();
        })
}

pub fn list(of: Of, s: &PerfState, look: &Look) -> Option<AnyElement> {
    let snap = s.snap?;
    let data = &s.histories.fork;
    let stage = &data.stage;
    let (sort, all) = (data.top.sort.get(), data.top.all.get());
    // While the list folds up its lower rows are still there to be covered. Only in this order are the heaviest the
    // upper rows; in another one it folds at once.
    let folding = !all && sort == Sort::default() && stage.at(&Key::Rows(of)).is_some_and(|rows| rows > LISTED as f32 + 0.05);
    let every = all || folding;
    let view = data.top.view.get(data.shown, (of, sort, every), |_| build(of, sort, every, snap));
    let pal = &look.palette;
    let device = match of {
        Of::Device(d) => d,
        Of::Card(_) => Device::Gpu,
    };
    let title = div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(pal.text).child(text::fork_top_programs());
    if view.unknown {
        let why = if device == Device::Network { text::col_network_tooltip() } else { text::no_data() };
        let why = div().text_sm().text_color(pal.text_tertiary).whitespace_normal().child(why);
        return Some(v_flex().gap_1().child(title).child(why).into_any_element());
    }

    let heading = |by: Column, label: &'static str| heading(&data.top.sort, by, label, pal);
    let use_label = match device {
        Device::Cpu => text::col_cpu(),
        Device::Memory => text::col_memory(),
        Device::Disk(_) => text::col_io(),
        Device::Network => text::col_network(),
        Device::Gpu => text::col_gpu(),
        Device::Power => text::card_power(),
    };
    let use_heading = heading(Column::Use, use_label).when(matches!(device, Device::Disk(_)), |el| {
        el.tooltip(|window, cx| Tooltip::new(text::col_io_tooltip()).build(window, cx))
    });
    let headings = h_flex()
        .justify_between()
        .text_xs()
        .pb_1()
        .border_b_1()
        .border_color(pal.divider)
        .child(heading(Column::Name, text::col_name()))
        .child(use_heading);

    let color = device_color(device, &look.metrics);
    let pickable = device == Device::Memory && can_pick();
    let picked = data.pick.borrow().clone().or_else(|| data.drawn.borrow().clone());
    // a list that was here in the last frame: what is new in it fades in; a list just opened comes in as a whole
    let known = stage.knows(&Key::Rows(of));
    let count = if all { view.rows.len() } else { view.rows.len().min(LISTED) } as f32;
    let height = stage.go(Key::Rows(of), count, count, springs::SMOOTH).max(0.0);
    let marked = view.rows.iter().position(|r| pickable && picked.as_ref() == Some(&r.pick)).map(|i| i as f32);
    // the mark goes from one program to the other, as the rail's from page to page
    let mark = marked.map(|i| {
        let at = stage.go(Key::Mark(of), i, i, springs::SNAPPY);
        div().absolute().left_0().right_0().top(px(at * ROW)).h(px(ROW)).rounded(px(4.)).bg(pal.selection)
    });
    let strong = highlight(color, pal);
    // the rows the list is high enough for, and the one coming into view
    let rows = view.rows.iter().enumerate().take(height.ceil() as usize).map(|(i, r)| {
        let on = pickable && picked.as_ref() == Some(&r.pick);
        let share = if view.max > 0.0 { (r.used / view.max) as f32 } else { 0.0 };
        let share = stage.go(Key::Bar(of, r.pick.clone()), share, share, springs::SMOOTH).clamp(0.0, 1.0);
        let place = stage.go(Key::Place(of, r.pick.clone()), i as f32, i as f32, REORDER);
        let fade = stage.go(Key::Fade(of, r.pick.clone()), 1.0, if known { 0.0 } else { 1.0 }, springs::SMOOTH);
        let (offset, near) = slide(place - i as f32);
        h_flex()
            .id(("fork-top-row", i))
            .gap_3()
            .px_1()
            .relative()
            .top(px(offset * ROW))
            .opacity(fade.clamp(0.0, 1.0) * near)
            .flex_none()
            .h(px(ROW))
            .items_center()
            .text_sm()
            .rounded(px(4.))
            .child(div().w(relative(0.36)).flex_none().truncate().text_color(pal.text).child(r.name.clone()))
            .child(
                div().flex_1().min_w_0().h(px(6.)).rounded(px(2.)).bg(pal.divider).child(
                    div().h_full().w(relative(share)).rounded(px(2.)).bg(if on { strong } else if pickable { color.opacity(0.6) } else { color }),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(84.))
                    .text_right()
                    .text_color(pal.text)
                    .font_features(text::tabular_digits())
                    .child(figure(of, r.used)),
            )
            .when(on, |el| el.font_weight(FontWeight::SEMIBOLD))
            .when(pickable, |el| {
                let (slot, pick) = (data.pick.clone(), r.pick.clone());
                el.cursor_pointer().when(!on, |el| el.hover(|el| el.bg(pal.hover))).on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    *slot.borrow_mut() = Some(pick.clone());
                    window.refresh();
                })
            })
    });
    let more = (view.count > LISTED).then(|| {
        let state = data.top.all.clone();
        let label = if all { text::fork_show_fewer().to_string() } else { text::fork_show_all(view.count) };
        h_flex()
            .id("fork-top-all")
            .flex_none()
            .gap_1()
            .items_center()
            .px_2()
            .py_0p5()
            .rounded(px(4.))
            .border_1()
            .border_color(pal.border)
            .text_xs()
            .text_color(pal.text)
            .cursor_pointer()
            .hover(|el| el.bg(pal.hover))
            .child(label)
            .child(ui::icon(if all { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" }, 12., pal.text_secondary))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                state.set(!all);
                window.refresh();
            })
    });
    let empty = view.rows.is_empty().then(|| div().px_1().text_sm().text_color(pal.text_tertiary).child(text::NO_VALUE));
    Some(
        v_flex()
            .gap_1()
            // in the title's line the button is in sight whatever the window's height
            .child(h_flex().h(px(24.)).justify_between().items_center().child(title).children(more))
            .child(headings)
            .children(empty)
            .child(v_flex().relative().overflow_hidden().h(px(height * ROW)).children(mark).children(rows))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Column, GpuUse, Sort, gpu_uses, slide};

    #[test]
    fn a_heading_sorts_by_its_column_and_then_turns_the_order() {
        let first = Sort::default();
        assert!(first.by == Column::Use && !first.ascending(), "the heaviest on top");
        let name = first.clicked(Column::Name);
        assert!(name.by == Column::Name && name.ascending(), "from A");
        assert!(!name.clicked(Column::Name).ascending());
        assert_eq!(name.clicked(Column::Name).clicked(Column::Name), name);
        assert_eq!(name.clicked(Column::Use), first);
        assert!(first.clicked(Column::Use).ascending());
    }

    #[test]
    fn a_row_slides_from_near_and_fades_in_from_far() {
        assert_eq!(slide(0.0), (0.0, 1.0));
        assert_eq!(slide(-1.5), (-1.5, 1.0));
        assert_eq!(slide(4.5), (3.0, 0.5));
        assert_eq!(slide(-60.0), (-3.0, 0.0));
    }

    #[test]
    fn a_process_has_a_use_on_each_card() {
        let engine = |pid: u32, card: u32, n: u32, v: f64| {
            (format!("pid_{pid}_luid_0x00000000_0x0000{card:04X}_phys_0_eng_{n}_engtype_3D"), v)
        };
        let uses = gpu_uses(&[engine(7, 1, 0, 10.0), engine(7, 1, 1, 30.0), engine(7, 2, 0, 5.0), engine(9, 1, 0, 0.0)]);
        assert_eq!(uses, [GpuUse { luid: 1, pid: 7, percent: 30.0 }, GpuUse { luid: 2, pid: 7, percent: 5.0 }]);
    }
}
