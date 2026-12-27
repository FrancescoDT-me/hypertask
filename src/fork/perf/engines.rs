//! "GPU engines": under an opened graphics chart, a small one for each kind of engine Task Manager shows first: 3D,
//! copying, video decoding and encoding. The load of the card is that of its busiest engine; these say which it is.
//!
//! From the "GPU Engine" counter the original already reads.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::hover::{self, Chart};
use super::pairs::frame;
use super::{Flag, OPEN_POINTS, Of, PerSample, active, drawable, luid_in, over};
use crate::app::Device;
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::format;
use crate::history::History;
use crate::look::Look;
use crate::perf::{PerfState, decimated};
use crate::snapshot::Snapshot;
use crate::text;

const KINDS: usize = 4;
/// Windows' and Task Manager's own names, the same in every language.
const NAMES: [&str; KINDS] = ["3D", "Copy", "Video Decode", "Video Encode"];
const HEIGHT: f32 = 64.;

/// A card's load by kind of engine, 0..=100.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loads {
    luid: u64,
    kinds: [f32; KINDS],
}

fn kind(name: &str) -> Option<usize> {
    let kind = name[name.find("engtype_")? + 8..].replace(' ', "").to_lowercase();
    ["3d", "copy", "videodecode", "videoencode"].iter().position(|k| kind == *k)
}

/// The processes' shares of each engine added up, and the busiest engine of each kind.
pub fn loads(instances: &[(String, f64)]) -> Vec<Loads> {
    let mut engines: HashMap<&str, f64> = HashMap::new();
    for (name, v) in instances {
        if let Some(i) = name.find("luid_") {
            *engines.entry(&name[i..]).or_default() += v;
        }
    }
    let mut cards: HashMap<u64, [f32; KINDS]> = HashMap::new();
    for (engine, v) in engines {
        if let Some((luid, kind)) = luid_in(engine).zip(kind(engine)) {
            let max = &mut cards.entry(luid).or_default()[kind];
            *max = max.max(v.clamp(0., 100.) as f32);
        }
    }
    cards.into_iter().map(|(luid, kinds)| Loads { luid, kinds }).collect()
}

/// A chart for each kind; `None` before the first figure.
type View = Option<Vec<Arc<Series>>>;

#[derive(Clone, Default)]
pub struct Engines {
    pub(super) of: HashMap<Of, [History; KINDS]>,
    view: PerSample<(Of, usize, Option<usize>), View>,
    caches: [PathCache; KINDS],
}

impl Engines {
    /// Grows with the cards' own histories. Off, nothing is kept.
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            if !self.of.is_empty() {
                *self = Self::default();
            }
            return;
        }
        let Some(loads) = &snap.devices.fork.engines else { return };
        let mut keep = |of: Of, kinds: [f32; KINDS]| {
            for (h, v) in self.of.entry(of).or_default().iter_mut().zip(kinds) {
                h.push(v);
            }
        };
        let mut present: Vec<u64> = snap.devices.gpu_memory.iter().filter_map(|m| luid_in(&m.adapter)).collect();
        present.sort_unstable();
        present.dedup();
        for luid in &present {
            keep(Of::Card(*luid), loads.iter().find(|l| l.luid == *luid).map_or([0.; KINDS], |l| l.kinds));
        }
        // the original's one panel for all the cards: the busiest of them, as its own figure
        let all = std::array::from_fn(|k| loads.iter().map(|l| l.kinds[k]).fold(0., f32::max));
        keep(Of::Device(Device::Gpu), all);
        if !present.is_empty() {
            self.of.retain(|of, _| !matches!(of, Of::Card(l) if !present.contains(l)));
        }
    }
}

pub fn under(of: Of, title: &str, span: usize, s: &PerfState, look: &Look) -> Option<AnyElement> {
    if !active(Flag::GpuEngines) {
        return None;
    }
    let data = &s.histories.fork;
    let histories = data.engines.of.get(&of)?;
    let view = data.engines.view.get(data.shown, (of, span, data.anchor()), |_| {
        histories
            .iter()
            .map(|h| {
                let seconds = drawable(h, span, data.back());
                let (values, bucket) = decimated(&seconds, OPEN_POINTS);
                (!values.is_empty()).then(|| Arc::new(Series { values, max: 100., span, bucket }))
            })
            .collect()
    });
    let pal = &look.palette;
    let color = look.metrics.gpu;
    let charts = (*view).as_ref()?.iter().enumerate().map(|(i, series)| {
        let now = series.values.last().copied().unwrap_or(0.);
        let on = hover::Subject {
            chart: Chart::Engine(of, i),
            title: format!("{title} \u{b7} {}", NAMES[i]),
            series,
            history: Some(&histories[i]),
            color,
            pair: None,
        };
        let over = over(on, s, look);
        let line = sparkline(series.clone(), color, s.drawing.clone(), data.engines.caches[i].clone(), Shape::PANEL);
        let [grid, _] = frame(pal, String::new());
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .gap_1()
                    .text_xs()
                    .child(div().min_w_0().truncate().text_color(pal.text_secondary).child(NAMES[i]))
                    .child(
                        div()
                            .flex_none()
                            .text_color(pal.text)
                            .font_features(text::tabular_digits())
                            .child(format::percent(now)),
                    ),
            )
            .child(
                div().relative().h(px(HEIGHT)).child(grid).child(div().absolute().inset_0().child(line)).children(over),
            )
    });
    Some(h_flex().gap_2().children(charts.collect::<Vec<_>>()).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::{Loads, loads};

    #[test]
    fn each_kind_has_its_busiest_engine() {
        let e = |pid: u32, eng: u32, kind: &str, v: f64| (format!("pid_{pid}_luid_0x0_0xa_phys_0_eng_{eng}_engtype_{kind}"), v);
        let l = loads(&[
            // two programs on one engine add up; two engines of a kind don't
            e(1, 0, "3D", 20.),
            e(2, 0, "3D", 25.),
            e(1, 1, "Copy", 5.),
            e(1, 2, "Copy", 9.),
            e(1, 3, "VideoDecode", 70.),
            e(1, 4, "Security", 99.),
            ("odd".into(), 1.),
        ]);
        assert_eq!(l, [Loads { luid: 0xa, kinds: [45., 9., 70., 0.] }]);
        assert!(loads(&[]).is_empty());
    }
}
