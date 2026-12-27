//! "Memory by program": in the memory chart, the share of one program, the picked one or the heaviest. One colour and
//! one name at a time, written in the chart: nothing has to be told apart by its colour. A program is every process of
//! the same name.
//!
//! The programs lie on each other in the memory in use, the heaviest on top as in the list under the chart, so each has
//! a place of its own there and picking another one moves the share to that one's.
//!
//! The history is compact: for each second the heaviest programs as (number of the name, share), the names once.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::stage::Key;
use super::{OPEN_POINTS, PerSample, Pick, gaps, highlight, is_system, program_label};
use crate::chart::monotone::{Segment, monotone};
use crate::format;
use crate::history::{POINTS, RETAINED};
use crate::look::Look;
use crate::motion::{ease, springs};
use crate::perf::PerfState;
use crate::snapshot::{ProcInfo, Snapshot};
use crate::text;

/// How many programs can be picked under the chart when they are not listed in full.
const NAMED: usize = 6;
/// How many programs a second keeps: more than are offered, so that one that climbs has a past in the chart.
const KEPT: usize = 16;

/// One pass, in shares of the machine's memory, 0..=100.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Second {
    /// Not a number: not measured (`gaps`).
    pub(super) used: f32,
    /// What no program accounts for.
    pub(super) system: f32,
    pub(super) top: Box<[(u16, f32)]>,
}

impl Second {
    pub(super) fn hole() -> Self {
        Self { used: f32::NAN, system: 0.0, top: Box::default() }
    }
}

#[derive(Clone, Default)]
pub(super) struct History {
    pub(super) seconds: VecDeque<Second>,
    /// Each program's label, by its number.
    pub(super) labels: Vec<SharedString>,
    pub(super) numbers: HashMap<String, u16>,
    /// The machine's memory, bytes: what the shares are of.
    total: u64,
}

#[derive(Clone, Default)]
pub struct Programs {
    pub(super) history: History,
    /// The heaviest program shown while none is picked. It stays while it is among the heavy ones: two that are close
    /// don't take turns.
    heaviest: Rc<Cell<Option<u16>>>,
    /// From the top of the memory in use down: every program by its number, and the system (`None`).
    order: Rc<RefCell<Vec<Option<u16>>>>,
    turn: Rc<RefCell<Turn>>,
    view: PerSample<(usize, Option<usize>, Option<Pick>), View>,
}

/// The share's way from one place in the chart to another.
#[derive(Default)]
struct Turn {
    /// Counts the ways taken: each is a motion of its own.
    count: u64,
    /// Where it set out from, oldest first, and how far it has come.
    from: Rc<Vec<(f32, f32)>>,
    done: f32,
    /// What was drawn last.
    view: Option<Rc<View>>,
}

/// `to` on the way from `from`, both counted from the newest.
fn between(from: &[(f32, f32)], to: &[(f32, f32)], done: f32) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = to
        .iter()
        .rev()
        .enumerate()
        .map(|(i, t)| {
            let f = from.len().checked_sub(i + 1).map_or(*t, |i| from[i]);
            (ease::lerp(f.0, t.0, done), ease::lerp(f.1, t.1, done))
        })
        .collect();
    out.reverse();
    out
}

impl History {
    fn push(&mut self, snap: &Snapshot) {
        if snap.mem_total == 0 {
            return;
        }
        self.total = snap.mem_total;
        let mut programs: HashMap<String, (u64, &ProcInfo)> = HashMap::new();
        for p in snap.procs.iter().filter(|p| !is_system(p)) {
            programs.entry(p.name.to_lowercase()).or_insert((0, p)).0 += p.memory;
        }
        let of_all = |bytes: u64| (bytes as f64 / snap.mem_total as f64 * 100.0) as f32;
        let system = snap.mem_used.saturating_sub(programs.values().map(|(m, _)| m).sum());
        let mut programs: Vec<_> = programs.into_iter().collect();
        programs.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
        programs.truncate(KEPT);
        let top = programs.into_iter().map(|(name, (bytes, p))| (self.number(name, || program_label(p)), of_all(bytes))).collect();
        if self.seconds.len() == RETAINED {
            self.seconds.pop_front();
        }
        self.seconds.push_back(Second { used: of_all(snap.mem_used), system: of_all(system), top });
    }

    // keep the last hour
    pub(super) fn number_as(&mut self, name: &str, label: &str) -> u16 {
        self.number(name.to_string(), || label.to_string().into())
    }

    fn number(&mut self, name: String, label: impl FnOnce() -> SharedString) -> u16 {
        if let Some(&n) = self.numbers.get(&name) {
            return n;
        }
        // Only what was once among the heaviest is numbered, so this does not fill up in practice; if it ever does,
        // the last number is shared rather than the program stopped.
        let n = self.labels.len().min(usize::from(u16::MAX)) as u16;
        if usize::from(n) == self.labels.len() {
            self.labels.push(label());
        }
        self.numbers.insert(name, n);
        n
    }

    /// The program with the largest mean over the newest `n` seconds, or `before` while it is still a heavy one.
    fn heaviest(&self, n: usize, before: Option<u16>) -> Option<u16> {
        let last = self.seconds.back()?;
        if before.is_some_and(|p| last.top.iter().take(NAMED).any(|(q, _)| *q == p)) {
            return before;
        }
        let mut sums: HashMap<u16, f64> = HashMap::new();
        for &(p, v) in self.seconds.iter().rev().take(n).flat_map(|s| s.top.iter()) {
            *sums.entry(p).or_default() += f64::from(v);
        }
        sums.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map(|(p, _)| p)
    }

    /// Puts `order` right: the larger mean over the newest minute on top. Two that are close keep their places, or the
    /// share would jump back and forth.
    fn settle(&self, order: &mut Vec<Option<u16>>) {
        if order.is_empty() {
            order.push(None);
        }
        order.extend((order.len() - 1..self.labels.len()).map(|n| Some(n as u16)));
        let mut means: HashMap<Option<u16>, f32> = HashMap::new();
        let n = self.seconds.len().clamp(1, POINTS) as f32;
        for s in self.seconds.iter().rev().take(POINTS) {
            *means.entry(None).or_default() += s.system / n;
            for &(p, v) in s.top.iter() {
                *means.entry(Some(p)).or_default() += v / n;
            }
        }
        let mean = |p: &Option<u16>| means.get(p).copied().unwrap_or(0.0);
        loop {
            let mut moved = false;
            for i in 1..order.len() {
                if mean(&order[i]) > mean(&order[i - 1]) * 1.1 + 0.1 {
                    order.swap(i - 1, i);
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
    }

    fn key(&self, number: u16) -> Option<String> {
        self.numbers.iter().find(|(_, n)| **n == number).map(|(name, _)| name.clone())
    }

    fn bytes(&self, share: f32) -> String {
        format::bytes((f64::from(share) / 100.0 * self.total as f64) as u64)
    }

    /// The names under the chart: the heaviest now, then the system.
    fn named(&self) -> Vec<Name> {
        let Some(last) = self.seconds.back() else { return Vec::new() };
        let program = |&(p, v): &(u16, f32)| {
            Some(Name { pick: Pick::Program(self.key(p)?), label: self.labels.get(usize::from(p))?.clone(), value: self.bytes(v) })
        };
        let system = Name { pick: Pick::System, label: text::fork_mem_system().into(), value: self.bytes(last.system) };
        last.top.iter().take(NAMED).filter_map(program).chain([system]).collect()
    }

    /// `which`: a program's number, or `None` for the system. `order`: what lies on what, from the top.
    /// `behind`: how many of the newest seconds the page does not show yet.
    fn view(&self, span: usize, behind: usize, which: Option<u16>, order: &[Option<u16>]) -> View {
        let mut above: Vec<Option<u16>> = order.iter().copied().take_while(|p| *p != which).collect();
        above.sort_unstable();
        let bucket = span.div_ceil(OPEN_POINTS);
        let end = self.seconds.len().saturating_sub(behind);
        let seconds: Vec<&Second> = self.seconds.range(end.saturating_sub(span + 1)..end).collect();
        // counted from the newest second, as the original thins its hour; the mean of both edges
        let mut edges: Vec<(f32, f32)> = seconds
            .rchunks(bucket)
            .map(|chunk| {
                let known = || chunk.iter().filter(|s| s.used.is_finite());
                let n = known().count() as f32;
                if n == 0.0 {
                    return (f32::NAN, f32::NAN);
                }
                known().map(|s| edges(s, which, &above)).fold((0.0, 0.0), |m, e| (m.0 + e.0 / n, m.1 + e.1 / n))
            })
            .collect();
        edges.reverse();
        let label = match which {
            Some(p) => self.labels.get(usize::from(p)).cloned().unwrap_or_default(),
            None => text::fork_mem_system().into(),
        };
        let pick = match which {
            Some(p) => self.key(p).map(Pick::Program),
            None => Some(Pick::System),
        };
        let now = seconds.last().map_or(0.0, |s| share(s, which));
        let (value, names) = (self.bytes(now), self.named());
        View { pick, label, value, names, which, above, edges, span, bucket, laid_out: RefCell::new(None) }
    }
}

fn share(s: &Second, which: Option<u16>) -> f32 {
    match which {
        Some(p) => s.top.iter().find(|(q, _)| *q == p).map_or(0.0, |(_, v)| *v),
        None => s.system,
    }
}

/// The share's lower and upper edge under what lies `above` it (sorted) in the memory in use.
fn edges(s: &Second, which: Option<u16>, above: &[Option<u16>]) -> (f32, f32) {
    let is_above = |p: Option<u16>| above.binary_search(&p).is_ok();
    let system = if is_above(None) { s.system } else { 0.0 };
    let programs: f32 = s.top.iter().filter(|(p, _)| is_above(Some(*p))).map(|(_, v)| v).sum();
    let upper = (s.used - system - programs).max(0.0);
    ((upper - share(s, which)).max(0.0), upper)
}

/// A name that can be picked under the chart.
struct Name {
    pick: Pick,
    label: SharedString,
    value: String,
}

struct View {
    pick: Option<Pick>,
    label: SharedString,
    value: String,
    names: Vec<Name>,
    which: Option<u16>,
    /// What lies above it, sorted.
    above: Vec<Option<u16>>,
    /// The lower and upper edge, oldest first.
    edges: Vec<(f32, f32)>,
    span: usize,
    bucket: usize,
    /// The edges for the chart's size, laid out on the first frame that draws them.
    laid_out: RefCell<Option<LaidOut>>,
}

struct LaidOut {
    size: (f32, f32),
    /// How far the chart moves left in one step, in pixels.
    step: f32,
    /// From left to right.
    lower: Vec<Segment>,
    /// From right to left: the area is walked around.
    upper: Vec<Segment>,
}

impl View {
    /// `edges`: its own, or those of a frame on the way there.
    fn lay_out(&self, edges: &[(f32, f32)], (w, h): (f32, f32)) -> LaidOut {
        let step = w / (self.span - 1) as f32;
        let n = edges.len();
        // the same pixel of room at the top and bottom as the original's line, so that the two agree
        let y = |share: f32| h - 1.0 - (h - 2.0) * (gaps::ground(share) / 100.0).clamp(0.0, 1.0);
        // a light program is still a line that can be seen
        let lower = |e: &(f32, f32)| if e.1 - e.0 > 0.01 { y(e.0).max(y(e.1) + 1.5) } else { y(e.0) };
        let curve = |of: &dyn Fn(&(f32, f32)) -> f32| {
            let points: Vec<(f32, f32)> = (0..n)
                .map(|i| (w - step * ((n - 1 - i) * self.bucket) as f32, of(&edges[i])))
                .collect();
            let mut segments = monotone(&points);
            gaps::mark(&mut segments, |i| edges[i].1.is_finite());
            segments
        };
        let upper = curve(&|e| y(e.1)).into_iter().rev().map(|s| if gaps::marked(&s) { gaps::reversed(&s) } else { [s[3], s[2], s[1], s[0]] }).collect();
        LaidOut { size: (w, h), step, lower: curve(&lower), upper }
    }
}

impl Programs {
    /// Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if on {
            self.history.push(snap);
        } else if !self.history.seconds.is_empty() {
            *self = Self::default();
        }
    }

    /// The program marked in the chart, and its memory `back` seconds before the newest, bytes.
    pub fn marked(&self, back: usize) -> Option<(SharedString, u64)> {
        let view = self.turn.borrow().view.clone()?;
        let second = self.history.seconds.get(self.history.seconds.len().checked_sub(back + 1)?)?;
        let bytes = f64::from(share(second, view.which)) / 100.0 * self.history.total as f64;
        Some((view.label.clone(), bytes as u64))
    }
}

/// `over` lies on the chart, above the share. `listed`: the programs are listed under the panel and picked there.
pub fn body(
    original: AnyElement,
    over: Option<AnyElement>,
    span: usize,
    listed: bool,
    s: &PerfState,
    look: &Look,
) -> AnyElement {
    let data = &s.histories.fork;
    let history = &data.programs.history;
    if history.seconds.len() < 2 {
        return super::under(original, over);
    }
    let pal = &look.palette;
    let picked = data.pick.borrow().clone();
    let view = data.programs.view.get(data.shown, (span, data.anchor(), picked.clone()), |_| {
        let number = |name: &String| history.numbers.get(name).copied();
        let which = match &picked {
            Some(Pick::System) => None,
            // one without a past here (too light to be kept) has nothing to show but its place in the list
            Some(Pick::Program(name)) if number(name).is_some() => number(name),
            _ => {
                let slot = &data.programs.heaviest;
                slot.set(history.heaviest(POINTS, slot.get()));
                slot.get()
            }
        };
        let mut order = data.programs.order.borrow_mut();
        history.settle(&mut order);
        history.view(span, data.back(), which, &order)
    });
    data.drawn.replace(view.pick.clone());
    let (from, done) = {
        let turn = &mut *data.programs.turn.borrow_mut();
        // from the minute to the hour there is no way: the whole chart is another one
        let start = match &turn.view {
            Some(before) if before.span == view.span => {
                let moved = before.which != view.which || before.above != view.above;
                moved.then(|| between(&turn.from, &before.edges, turn.done))
            }
            _ => None,
        };
        let sets_out = start.is_some();
        if let Some(start) = start {
            turn.count += 1;
            turn.from = Rc::new(start);
        }
        turn.done = data.stage.go(Key::Share(turn.count), 1.0, if sets_out { 0.0 } else { 1.0 }, springs::SMOOTH);
        turn.view = Some(view.clone());
        (turn.from.clone(), turn.done)
    };
    let color = highlight(look.metrics.memory, pal);
    // opaque: the window's own background can be see-through
    let ground: Hsla = if pal.dark { rgb(0x1c1c1c) } else { rgb(0xffffff) }.into();
    let caption = h_flex()
        .absolute()
        .top_1()
        .right_1p5()
        .px_1p5()
        .gap_1p5()
        .rounded(px(3.))
        .bg(ground)
        .text_xs()
        .text_color(pal.text)
        .child(div().max_w(px(180.)).truncate().child(view.label.clone()))
        .child(div().font_features(text::tabular_digits()).child(view.value.clone()));
    let names = (!listed).then(|| {
        h_flex().flex_wrap().gap_1().text_xs().children(view.names.iter().enumerate().map(|(i, n)| {
            let on = view.pick.as_ref() == Some(&n.pick);
            let (slot, pick) = (data.pick.clone(), n.pick.clone());
            h_flex()
                .id(("fork-memory-name", i))
                .gap_1()
                .px_1p5()
                .rounded(px(4.))
                .border_1()
                .border_color(if on { pal.selection_border } else { pal.divider })
                .when(on, |el| el.bg(pal.selection))
                .cursor_pointer()
                .hover(|el| el.bg(pal.hover))
                .child(div().max_w(px(150.)).truncate().text_color(pal.text_secondary).child(n.label.clone()))
                .child(div().flex_none().text_color(pal.text).font_features(text::tabular_digits()).child(n.value.clone()))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    *slot.borrow_mut() = Some(pick.clone());
                    window.refresh();
                })
        }))
    });
    let (slide, snap_px) = (s.drawing.slide.clamp(0.0, 1.0), s.drawing.snap);
    let band = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(&view, (&from, done), color, ground, slide, snap_px, bounds, window)
            })
        },
    )
    .size_full();
    // The share lies over the original chart, which keeps its size, its scale and its tooltip (drawn above both); it
    // takes no mouse events of its own.
    v_flex()
        .gap_2()
        .child(div().relative().child(original).child(div().absolute().inset_0().child(band)).child(caption).children(over))
        .children(names)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)] // a chart's whole state, as the original's `chart`
fn paint(
    view: &View,
    (from, done): (&[(f32, f32)], f32),
    color: Hsla,
    ground: Hsla,
    slide: f32,
    snap: bool,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if size.0 <= 0.0 || size.1 <= 2.0 {
        return;
    }
    let mut slot = view.laid_out.borrow_mut();
    let on_the_way = (done < 1.0).then(|| view.lay_out(&between(from, &view.edges, done), size));
    if on_the_way.is_none() && slot.as_ref().is_none_or(|l| l.size != size) {
        *slot = Some(view.lay_out(&view.edges, size));
    }
    let Some(laid_out) = on_the_way.as_ref().or(slot.as_ref()) else { return };
    let mut shift = slide * laid_out.step;
    if snap {
        shift = shift.round();
    }
    let (dx, dy) = (f32::from(bounds.origin.x) + shift, f32::from(bounds.origin.y));
    let at = |(x, y): (f32, f32)| point(px(x + dx), px(y + dy));
    let (Some(first), Some(back)) = (laid_out.lower.first(), laid_out.upper.first()) else { return };
    let mut area = PathBuilder::fill();
    // the page's colour between the share and what lies under and above it; half of each line is under the share
    let mut line = PathBuilder::stroke(px(3.));
    area.move_to(at(first[0]));
    line.move_to(at(first[0]));
    let bottom = Some(size.1 - 1.0);
    for s in &laid_out.lower {
        if gaps::jump(&mut area, s, bottom, at) {
            gaps::jump(&mut line, s, None, at);
            continue;
        }
        area.cubic_bezier_to(at(s[3]), at(s[1]), at(s[2]));
        line.cubic_bezier_to(at(s[3]), at(s[1]), at(s[2]));
    }
    area.line_to(at(back[0]));
    // the uppermost share ends at the chart's own line, which stays whole
    let covered = !view.above.is_empty();
    if covered {
        line.move_to(at(back[0]));
    }
    for s in &laid_out.upper {
        if gaps::jump(&mut area, s, bottom, at) {
            if covered {
                gaps::jump(&mut line, s, None, at);
            }
            continue;
        }
        area.cubic_bezier_to(at(s[3]), at(s[1]), at(s[2]));
        if covered {
            line.cubic_bezier_to(at(s[3]), at(s[1]), at(s[2]));
        }
    }
    area.close();
    if let Ok(path) = line.build() {
        window.paint_path(path, ground);
    }
    if let Ok(path) = area.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{History, KEPT, Second, between, edges};
    use crate::history::RETAINED;

    fn second(top: &[(u16, f32)]) -> Second {
        let programs: f32 = top.iter().map(|(_, v)| v).sum();
        Second { used: programs + 15.0, system: 10.0, top: top.into() }
    }

    fn history(seconds: Vec<Second>) -> History {
        History { seconds: seconds.into(), ..Default::default() }
    }

    #[test]
    fn each_share_has_its_own_place_under_the_heavier_ones() {
        let s = second(&[(7, 20.0), (3, 10.0)]);
        assert_eq!(edges(&s, Some(7), &[]), (25.0, 45.0));
        assert_eq!(edges(&s, None, &[Some(7)]), (15.0, 25.0), "the system");
        assert_eq!(edges(&s, Some(3), &[None, Some(7)]), (5.0, 15.0));
        assert_eq!(edges(&s, Some(9), &[None, Some(3), Some(7)]), (5.0, 5.0), "a program that was not there yet");
        // a share read a moment later can be more than the whole
        assert_eq!(edges(&Second { used: 5.0, system: 9.0, top: [].into() }, None, &[]), (0.0, 5.0));
    }

    #[test]
    fn the_heaviest_lies_on_top_and_close_ones_keep_their_places() {
        let mut h = history(vec![second(&[(1, 30.0), (0, 20.0)])]);
        h.labels = vec!["a".into(), "b".into()];
        let mut order = Vec::new();
        h.settle(&mut order);
        assert_eq!(order, [Some(1), Some(0), None]);
        h.seconds = vec![second(&[(0, 31.0), (1, 30.0)])].into();
        h.settle(&mut order);
        assert_eq!(order, [Some(1), Some(0), None], "close");
        h.seconds = vec![second(&[(2, 60.0), (0, 40.0), (1, 5.0)])].into();
        h.labels.push("c".into());
        h.settle(&mut order);
        assert_eq!(order, [Some(2), Some(0), None, Some(1)]);
    }

    #[test]
    fn on_the_way_the_newest_seconds_belong_together() {
        let to = [(0.0, 10.0), (2.0, 12.0), (4.0, 14.0)];
        assert_eq!(between(&[(10.0, 20.0), (12.0, 22.0)], &to, 0.5), [(0.0, 10.0), (6.0, 16.0), (8.0, 18.0)]);
        assert_eq!(between(&[], &to, 0.3), to);
    }

    #[test]
    fn the_heaviest_stays_while_it_is_a_heavy_one() {
        let h = history(vec![second(&[(2, 20.0), (1, 19.0)])]);
        assert_eq!(h.heaviest(60, None), Some(2));
        assert_eq!(h.heaviest(60, Some(1)), Some(1), "close ones don't take turns");
        assert_eq!(h.heaviest(60, Some(5)), Some(2), "one that is gone");
        assert_eq!(history(Vec::new()).heaviest(60, None), None);
    }

    #[test]
    fn an_hour_is_thinned_and_stays_small() {
        let top: Vec<(u16, f32)> = (0..KEPT as u16).map(|i| (i, 1.0)).collect();
        let h = history(vec![second(&top); RETAINED]);
        let v = h.view(RETAINED, 0, Some(0), &[Some(0)]);
        assert!(v.edges.len() <= super::OPEN_POINTS);
        assert!(v.edges.len() * v.bucket >= RETAINED);
        assert!((v.edges[0].1 - v.edges[0].0 - 1.0).abs() < 0.01);
        assert_eq!(h.view(60, 0, Some(0), &[Some(0)]).edges.len(), 61, "one more for the left edge");
        let bytes = RETAINED * (size_of::<Second>() + KEPT * size_of::<(u16, f32)>());
        assert!(bytes < 1024 * 1024, "{bytes} bytes for an hour");
    }
}
