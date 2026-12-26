//! "Task Manager layout": the Performance page as a list of the devices, each with its last minute in a small chart,
//! and the chosen one large beside it. The charts, the figures and the other options' parts are the same as in the
//! original's grid.
//!
//! The page's "open panel" of the original means "longer than the minute" here: nothing open is the minute. How much
//! longer is the layout's own: the hour, or with "Time window" also 5 or 30 minutes, kept from one device to the next.
//! Opening a device from the Now strip chooses it.
//!
//! The machine's power is the last row. Its panel is the original's card, which draws the minute and the
//! hour by itself; for 5 and 30 minutes it is handed the chart.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::facts::{self, Facts};
use super::stage::Key;
use super::{Extra, Flag, Of, PerSample, WIDE_POINTS, active, chart_body, drawn, extras, has_list, list, newest};
use crate::app::{Device, TaskManager, device_color, device_label, devices};
use crate::chart::stacked::{self, Stacked};
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::empty;
use crate::format;
use crate::history::{POINTS, RETAINED, nice_ceiling};
use crate::look::Look;
use crate::motion::springs;
use crate::perf::{CONTEXT, Collapse, PerfState, chart, details, hardware_details, subtitle};
use crate::power::view::PowerChart;
use crate::text;

const LIST_WIDTH: f32 = 216.;
const CHART_HEIGHT: f32 = 240.;
/// The least the power's scale goes up to, watts, as in the original's card.
const POWER_FLOOR: f64 = 50.;

#[derive(Clone, Default)]
pub struct Layout {
    chosen: Rc<Cell<Option<Of>>>,
    /// How many seconds an open device shows; `None`: the hour.
    long: Rc<Cell<Option<usize>>>,
    /// The small charts' paths, kept between frames, by the row's id.
    caches: Rc<RefCell<HashMap<u64, PathCache>>>,
    /// The machine's watts in the last minute, for its row.
    power: PerSample<(), Option<Arc<Series>>>,
    /// The power's chart over the span chosen, where that is not the card's own hour.
    power_window: PerSample<usize, Option<PowerChart>>,
    /// How wide the chosen device's part is, as of the last frame.
    width: Rc<Cell<f32>>,
}

impl Layout {
    pub fn long_span(&self) -> usize {
        self.long.get().filter(|_| active(Flag::TimeWindow) && active(Flag::TaskManagerLayout)).unwrap_or(RETAINED)
    }
}

/// A device in the list.
struct Item {
    of: Of,
    label: String,
    value: String,
    minute: Option<Arc<Series>>,
    extra: Option<Extra>,
}

impl Item {
    fn device(&self) -> Device {
        match self.of {
            Of::Device(d) => d,
            Of::Card(_) => Device::Gpu,
        }
    }

    /// A number of its own among the rows: a card's LUID could be a device's number.
    fn id(&self) -> u64 {
        match self.of {
            Of::Device(d) => d.id() as u64,
            Of::Card(luid) => luid | 1 << 63,
        }
    }
}

fn items(s: &PerfState) -> Vec<Item> {
    let mut extras = extras(s);
    let mut out = Vec::new();
    for d in devices(s.snap) {
        // the cards one by one, where there are any to show so
        if d == Device::Gpu && !extras.is_empty() {
            out.extend(extras.drain(..).map(|e| Item {
                of: Of::Card(e.luid),
                label: e.label.clone(),
                value: e.value.clone(),
                minute: Some(e.minute.clone()),
                extra: Some(e),
            }));
            continue;
        }
        let r = s.readings.get(&d);
        out.push(Item {
            of: Of::Device(d),
            label: device_label(d, s.snap),
            value: match (d, s.snap) {
                (Device::Memory, Some(snap)) => format::used_of_total(snap.mem_used, snap.mem_total),
                _ => r.map_or_else(|| text::NO_VALUE.into(), |r| r.value.clone()),
            },
            minute: r.and_then(|r| r.chart.clone()),
            extra: None,
        });
    }
    let data = &s.histories.fork;
    out.push(Item {
        of: Of::Device(Device::Power),
        label: device_label(Device::Power, s.snap),
        // marked as the original's card marks an estimate
        value: s.power.now.as_ref().map_or_else(
            || text::NO_VALUE.into(),
            |b| format!("{}{}", if b.estimated > 0.0 { "≈ " } else { "" }, format::watts(b.dc)),
        ),
        minute: (*data.layout.power.get(data.shown, (), |_| {
            let stacked = s.power.minute.as_ref()?;
            let (max, span, bucket) = (stacked.max, stacked.span, stacked.bucket);
            Some(Arc::new(Series { values: stacked.totals(), max, span, bucket }))
        }))
        .clone(),
        extra: None,
    });
    out
}

/// Which row is chosen: the device the page has open, then the one clicked last, then the first. `rows` are each
/// row's device and whether its option has it open.
fn chosen(rows: &[(Of, bool)], expanded: Option<Device>, last: Option<Of>) -> usize {
    let at = |of: Of| rows.iter().position(|(o, _)| *o == of);
    expanded
        .and_then(|d| at(Of::Device(d)).or_else(|| rows.iter().position(|(_, open)| *open)))
        .or_else(|| last.and_then(at))
        .unwrap_or(0)
}

pub fn page(s: &PerfState, look: &Look, focus: &FocusHandle, cx: &mut Context<TaskManager>) -> AnyElement {
    let pal = &look.palette;
    let state = &s.histories.fork.layout;
    let items = items(s);
    let rows: Vec<(Of, bool)> = items.iter().map(|i| (i.of, i.extra.as_ref().is_some_and(|e| e.open))).collect();
    let at = chosen(&rows, s.expanded, state.chosen.get());
    // kept for when the hour is closed again
    state.chosen.set(rows.get(at).map(|r| r.0));
    state.caches.borrow_mut().retain(|id, _| items.iter().any(|i| i.id() == *id));

    let stage = &s.histories.fork.stage;
    // Every row is as high as the others, whatever the text size: the mark is placed in shares of the list.
    let share = 1. / items.len().max(1) as f32;
    let mark = stage.go(Key::Device, at as f32, at as f32, springs::SNAPPY);
    let mark = div().absolute().left_0().right_0().top(relative(mark * share)).h(relative(share)).py(px(2.)).child(
        div().relative().size_full().rounded(px(6.)).bg(pal.selection).child(
            // as the rail marks its page: by more than a shade
            div().absolute().left_0().top(px(14.)).bottom(px(14.)).w(px(3.)).rounded(px(2.)).bg(pal.accent),
        ),
    );
    let list = items.iter().enumerate().map(|(i, item)| row(item, i == at, s, look, cx)).collect::<Vec<_>>();
    let shown = items.get(at).map(|item| detail(item, s, look, cx));
    h_flex()
        .id("performance")
        .key_context(CONTEXT)
        .track_focus(focus)
        .on_action(cx.listener(|this, _: &Collapse, _, cx| this.collapse_panel(cx)))
        .relative()
        .size_full()
        .items_start()
        .child(
            v_flex()
                .id("fork-perf-list")
                .flex_none()
                .w(px(LIST_WIDTH))
                .h_full()
                .overflow_y_scroll()
                .p_2()
                .border_r_1()
                .border_color(pal.divider)
                .child(v_flex().relative().flex_none().child(mark).children(list)),
        )
        .child(
            v_flex().id("fork-perf-detail").flex_1().min_w_0().h_full().overflow_y_scroll().p_4().gap_3().children(shown),
        )
        .child(stage.driver())
        .into_any_element()
}

fn row(item: &Item, on: bool, s: &PerfState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let pal = &look.palette;
    let color = device_color(item.device(), &look.metrics);
    let state = &s.histories.fork.layout;
    let cache = state.caches.borrow_mut().entry(item.id()).or_default().clone();
    let small = item.minute.clone().map(|series| sparkline(series, color, s.drawing.clone(), cache, Shape::PANEL));
    let (slot, of, device) = (state.chosen.clone(), item.of, item.device());
    let select = item.extra.as_ref().map(|e| e.select.clone());
    // the span stays the same from one device to the next
    let other_hour = s.expanded.is_some_and(|d| d != device);
    let row = h_flex()
        .id(("fork-perf-row", item.id()))
        .gap_2p5()
        .items_center()
        .p_2()
        .rounded(px(6.))
        .cursor_pointer()
        .when(!on, |el| el.hover(|el| el.bg(pal.hover)))
        .child(div().flex_none().w(px(60.)).h(px(38.)).border_1().border_color(pal.border).children(small))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().text_color(pal.text).truncate().child(item.label.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .font_features(text::tabular_digits())
                        .truncate()
                        .child(item.value.clone()),
                ),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            slot.set(Some(of));
            if let Some(select) = &select {
                select();
            }
            if other_hour {
                this.toggle_panel(device, window, cx);
            } else {
                cx.notify();
            }
        }));
    div().flex_none().py(px(2.)).child(row).into_any_element()
}

/// The chosen device: its name and figure, its chart, what it is, and the programs that use it.
fn detail(item: &Item, s: &PerfState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let pal = &look.palette;
    let device = item.device();
    let open = s.expanded == Some(device);
    let layout = &s.histories.fork.layout;
    let span = if open { layout.long_span() } else { POINTS };
    let color = device_color(device, &look.metrics);
    let power = device == Device::Power;
    if power && open && span != RETAINED {
        s.power.fork.replace(power_chart(span, s));
    }
    let (name, facts, body) = match &item.extra {
        // the original's own card: its name, its figures and its components are in it
        None if power => {
            let card = crate::power::view::card(s.power, open, s.drawing.clone(), &s.first_data, s.sheen, look, cx);
            (None, Facts { live: Vec::new(), fixed: Vec::new() }, card)
        }
        Some(e) => {
            let chart = div().h(px(CHART_HEIGHT)).child((e.chart)(s, look)).into_any_element();
            let (live, fixed) = (e.details)(s);
            (Some(e.name.clone()), Facts { live, fixed }, chart)
        }
        None => {
            let mut live = s.snap.map(|snap| details(device, snap)).unwrap_or_default();
            if device == Device::Memory && active(Flag::MemoryComposition) {
                // it heads the page, and the bar has it to the page list
                live.retain(|line| !line.starts_with(text::mem_in_use()));
            }
            let facts = Facts { live, fixed: s.hardware.map(|hw| hardware_details(device, hw)).unwrap_or_default() };
            let name = s.hardware.and_then(|hw| subtitle(device, hw)).map(SharedString::from);
            (name, facts, chart_body(plain(device, span, s, look), device, span, Some(CHART_HEIGHT), has_list(), s, look))
        }
    };
    let button = |label: &'static str, on: bool| {
        div()
            .id(label)
            .px_2()
            .py_0p5()
            .rounded(px(4.))
            .border_1()
            .border_color(if on { pal.selection_border } else { pal.border })
            .text_xs()
            .text_color(if on { pal.text } else { pal.text_secondary })
            .when(on, |el| el.bg(pal.selection))
            .when(!on, |el| el.cursor_pointer().hover(|el| el.bg(pal.hover)))
            .child(label)
    };
    let mut spans = vec![(text::fork_one_minute(), POINTS)];
    // time window
    if active(Flag::TimeWindow) {
        spans.extend([(text::fork_five_minutes(), 5 * 60), (text::fork_thirty_minutes(), 30 * 60)]);
    }
    spans.push((text::fork_one_hour(), RETAINED));
    let buttons = spans.into_iter().map(|(label, seconds)| {
        let long = layout.long.clone();
        let on = seconds == span;
        button(label, on).when(!on, |el| {
            el.on_click(cx.listener(move |this, _, window, cx| {
                if seconds == POINTS {
                    return this.collapse_panel(cx);
                }
                long.set(Some(seconds));
                if open {
                    cx.notify();
                } else {
                    this.toggle_panel(device, window, cx);
                }
            }))
        })
    });
    let buttons = h_flex().gap_1().children(buttons.collect::<Vec<_>>());
    // Another device comes in as another page does, from a little below; another span takes the last one's place in a fade.
    // The first one drawn comes in with the page.
    let stage = &s.histories.fork.stage;
    let start = if stage.is_first() { 1. } else { 0. };
    let coming = stage.go(Key::Panel(item.of), 1., start, springs::LIVELY);
    let turned = stage.go(Key::Chart(item.of, span), 1., if coming < 1. { 1. } else { start }, springs::SMOOTH);
    v_flex()
        .relative()
        .top(px((1. - coming) * 10.))
        .opacity(coming.clamp(0., 1.))
        .gap_3()
        .child(
            h_flex()
                .justify_between()
                .items_end()
                .gap_4()
                .child(
                    v_flex()
                        .min_w_0()
                        .when(!power, |el| el.child(div().text_xl().text_color(pal.text).truncate().child(item.label.clone())))
                        .children(name.map(|n| div().text_sm().text_color(pal.text_secondary).truncate().child(n))),
                )
                .child(
                    v_flex()
                        .flex_none()
                        .items_end()
                        .gap_1()
                        .when(!power, |el| {
                            el.child(
                                div()
                                    .text_2xl()
                                    .text_color(if item.minute.is_some() { color } else { pal.text_tertiary })
                                    .child(item.value.clone()),
                            )
                        })
                        .child(buttons),
                ),
        )
        .child(div().opacity(turned.clamp(0., 1.)).child(body))
        .when(!power, |el| {
            el.child(facts::view(&facts, &s.histories.fork.layout.width, pal)).children(list(item.of, s, look))
        })
        .into_any_element()
}

/// The power over the last `span` seconds, as the original's card draws its hour; `None` before the first figure.
fn power_chart(span: usize, s: &PerfState) -> Option<PowerChart> {
    let data = &s.histories.fork;
    let chart = data.layout.power_window.get(data.shown, span, |_| {
        let totals = newest(&s.power.totals, span, data.behind());
        let peak = totals.iter().copied().reduce(f32::max)?;
        let bands: Vec<Vec<f32>> = s.power.groups.iter().map(|h| newest(h, span, data.behind())).collect();
        let (bands, bucket) = stacked::decimated(&bands, WIDE_POINTS);
        let max = nice_ceiling(peak.into(), POWER_FLOOR) as f32;
        Some((Arc::new(Stacked { bands, max, span, bucket }), Arc::new(totals)))
    });
    (*chart).clone()
}

/// The device's chart as the original draws it, or its word that there is nothing to draw.
fn plain(device: Device, span: usize, s: &PerfState, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let place = div().h(px(CHART_HEIGHT));
    let (Some((series, seconds)), Some(reading)) = (drawn(device, span, s), s.readings.get(&device)) else {
        return place
            .child(empty::empty_state(pal, "icons/chart-line.svg", text::no_data().into(), None))
            .into_any_element();
    };
    place
        .child(chart(
            s.drawing.clone(),
            ("perf-chart", device.id()),
            series,
            seconds,
            s.caches.get(&device).cloned().unwrap_or_default(),
            reading.fmt,
            device_color(device, &look.metrics),
            pal,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Of, chosen};
    use crate::app::Device;

    #[test]
    fn the_opened_device_is_chosen_then_the_last_one_clicked_then_the_first() {
        let cpu = Of::Device(Device::Cpu);
        let rows = |open: Option<u64>| {
            [cpu, Of::Device(Device::Memory), Of::Card(5), Of::Card(6)]
                .map(|of| (of, matches!((of, open), (Of::Card(l), Some(o)) if l == o)))
        };
        assert_eq!(chosen(&rows(None), None, None), 0);
        assert_eq!(chosen(&rows(None), None, Some(Of::Card(6))), 3);
        assert_eq!(chosen(&rows(None), Some(Device::Memory), Some(Of::Card(6))), 1);
        assert_eq!(chosen(&rows(Some(6)), Some(Device::Gpu), Some(cpu)), 3, "the card its option has open");
        // a disk that was taken out
        assert_eq!(chosen(&rows(None), None, Some(Of::Device(Device::Disk(3)))), 0);
    }
}
