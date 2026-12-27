//! What the Sensors page shows beyond the original's: the processor's temperatures and voltage and the fan through the
//! PawnIO driver (`pawnio`), and NVIDIA's own figures for its cards (`nvapi`), each behind its switch. HyperTask
//! installs no driver: without PawnIO the page says what is missing.
//!
//! Read on the Sensors page's own thread, every three seconds and only while the window is on screen.

mod nvapi;
mod pawnio;

use gpui_kit::Div;

use super::config::{self, Flag};
use crate::look::palette::Palette;
use crate::sensors::{celsius, line, section};
use crate::text;
use crate::win::sensors::Sensors;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readings {
    /// `None` while the switch is off.
    pawnio: Option<Result<pawnio::Machine, pawnio::Trouble>>,
    nvapi: Vec<nvapi::Card>,
}

/// The original's readings with the fork's. May block; off the window's thread.
pub fn read() -> Sensors {
    let mut sensors = crate::win::sensors::read();
    add(&mut sensors);
    sensors
}

fn add(sensors: &mut Sensors) {
    if !crate::win::appinfo::own_window_shown() {
        return;
    }
    if config::active(Flag::SensorsNvapi) {
        let cards = nvapi::read();
        for gpu in &mut sensors.gpus {
            if let Some(card) = cards.iter().find(|c| same_card(&c.name, &gpu.name)) {
                gpu.temp_c = gpu.temp_c.or(card.temp_c.map(|t| t as f32));
                gpu.fan_rpm = gpu.fan_rpm.or(card.fan_rpm);
            }
        }
        sensors.fork.nvapi = cards;
    }
    if config::active(Flag::SensorsPawnio) {
        sensors.fork.pawnio = Some(pawnio::read());
    }
}

/// NVIDIA's library and Windows name a card alike, but older drivers leave the maker out.
fn same_card(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.trim().trim_start_matches("NVIDIA ").to_ascii_lowercase();
    bare(a) == bare(b)
}

impl Readings {
    fn machine(&self) -> Option<&pawnio::Machine> {
        self.pawnio.as_ref()?.as_ref().ok()
    }

    /// Under a graphics card's temperature and fan.
    pub fn card(&self, p: &Palette, name: &str) -> Vec<Div> {
        let Some(card) = self.nvapi.iter().find(|c| same_card(&c.name, name)) else { return Vec::new() };
        let clock = |mhz: Option<u32>| mhz.map(|m| format!("{m} MHz"));
        vec![
            line(p, text::sensor_clock(), clock(card.core_mhz)),
            line(p, text::fork_sensor_memory_clock(), clock(card.memory_mhz)),
        ]
    }

    /// Under the processor's clock.
    pub fn processor(&self, p: &Palette) -> Vec<Div> {
        let machine = match &self.pawnio {
            None => return Vec::new(),
            Some(Err(trouble)) => return vec![line(p, text::sensor_cpu_temp(), Some(trouble.words()))],
            Some(Ok(machine)) => machine,
        };
        let degrees = |t: Option<u32>| t.map(|t| celsius(t as f32));
        let mut rows = vec![line(p, text::sensor_cpu_temp(), degrees(machine.package_c))];
        rows.extend(machine.cores_c.iter().enumerate().map(|(i, t)| line(p, text::fork_sensor_core(i + 1), degrees(*t))));
        rows.push(line(p, text::sensor_voltage(), machine.volts.map(|v| crate::format::decimal(format!("{v:.2} V")))));
        rows
    }

    /// The section of the fans, where they can be read.
    pub fn fans(&self, p: &Palette) -> Option<Div> {
        let fans = &self.machine()?.fans;
        let rows = fans.iter().enumerate().map(|(i, rpm)| line(p, text::fork_sensor_fan(i + 1), Some(format!("{rpm} RPM"))));
        (!fans.is_empty()).then(|| section(p, text::sensor_fans(), rows.collect()))
    }

    /// Whether nothing is left for that list.
    pub fn all_read(&self) -> bool {
        ![text::sensor_cpu_temp(), text::sensor_fans(), text::sensor_voltages()].iter().any(|w| self.unread(w))
    }

    /// Whether the page's "Not read" list still has to name `what`.
    pub fn unread(&self, what: &str) -> bool {
        let Some(m) = self.machine() else {
            // the processor's section already says why its temperature is not there
            return self.pawnio.is_none() || what != text::sensor_cpu_temp();
        };
        !(what == text::sensor_cpu_temp() || what == text::sensor_voltages() && m.volts.is_some() || what == text::sensor_fans() && !m.fans.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_the_same_with_and_without_its_maker() {
        assert!(same_card("GeForce RTX 4070", "NVIDIA GeForce RTX 4070"));
        assert!(!same_card("GeForce RTX 4070", "Intel(R) UHD Graphics 770"));
    }

    #[test]
    fn what_is_read_leaves_the_list_of_what_is_not() {
        let list = [text::sensor_cpu_temp(), text::sensor_fans(), text::sensor_voltages()];
        let left = |r: &Readings| list.into_iter().filter(|w| r.unread(w)).collect::<Vec<_>>();
        assert_eq!(left(&Readings::default()), list);
        let failed = Readings { pawnio: Some(Err(pawnio::Trouble::Missing)), ..Default::default() };
        assert_eq!(left(&failed), [text::sensor_fans(), text::sensor_voltages()]);
        let machine = pawnio::Machine { package_c: Some(60), volts: Some(1.1), ..Default::default() };
        assert_eq!(left(&Readings { pawnio: Some(Ok(machine)), ..Default::default() }), [text::sensor_fans()]);
    }
}
