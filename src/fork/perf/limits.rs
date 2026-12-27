//! "Thresholds": a line across a device's chart at the level chosen in Settings, and a notification of Windows' when
//! the device stays above it for as long as chosen there. Said once: again only after it was back under the level for
//! as long.
//!
//! While a level is set the machine is measured with the window minimized too, every five seconds.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::*;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_TIP, NIIF_RESPECT_QUIET_TIME, NIIF_WARNING, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, IDI_WARNING, LoadIconW, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::w;

use super::hover::{Chart, Subject, ground};
use super::{Flag, Of, active};
use crate::app::{Device, device_label};
use crate::fork::config::{self, Limits};
use crate::format;
use crate::look::Look;
use crate::perf::whole;
use crate::snapshot::Snapshot;
use crate::text;

/// Without a sample for this long (the computer slept) nothing is known of the time between.
const GAP: Duration = Duration::from_secs(20);
/// The icon by the clock that carries the notification goes with it.
const SHOWN: Duration = Duration::from_secs(12);

fn level_in(limits: &Limits, device: Device) -> Option<f32> {
    let i = match device {
        Device::Cpu => 0,
        Device::Memory => 1,
        Device::Disk(_) => 2,
        Device::Gpu => 3,
        Device::Network | Device::Power => return None,
    };
    Some(limits.levels[i]).filter(|l| *l > 0).map(f32::from)
}

/// The device's level, percent, if it has one and the option is on.
pub fn level(device: Device) -> Option<f32> {
    active(Flag::Thresholds).then(|| level_in(&config::current().limits, device)).flatten()
}

/// Whether anything is watched.
pub fn watches() -> bool {
    active(Flag::Thresholds) && config::current().limits.levels.iter().any(|l| *l > 0)
}

#[derive(Clone, Copy, Debug)]
struct State {
    /// On which side of the level it is, and since when.
    above: bool,
    since: Instant,
    told: bool,
}

#[derive(Clone, Default)]
pub struct Watch {
    states: HashMap<Device, State>,
    last: Option<Instant>,
}

impl Watch {
    pub fn push(&mut self, on: bool, snap: &Snapshot) {
        if !on {
            self.states.clear();
            return;
        }
        let limits = config::current().limits;
        let d = &snap.devices;
        let mut loads = vec![(Device::Cpu, snap.cpu_total)];
        if snap.mem_total > 0 {
            loads.push((Device::Memory, (snap.mem_used as f64 / snap.mem_total as f64 * 100.) as f32));
        }
        loads.extend(d.disks.iter().map(|disk| (Device::Disk(disk.number), disk.active)));
        loads.extend(d.gpu.map(|v| (Device::Gpu, v)));
        for (device, load) in self.crossed(&limits, &loads, snap.taken) {
            let level = level_in(&limits, device).unwrap_or(0.);
            let time = text::fork_seconds(limits.seconds);
            notify(
                text::fork_threshold_crossed(&device_label(device, Some(snap)), &whole(&format::percent(level)), &time),
                text::fork_threshold_now(&format::percent(load)),
            );
        }
    }

    /// Which devices have now been above their level for the time chosen, and were not told of yet.
    fn crossed(&mut self, limits: &Limits, loads: &[(Device, f32)], now: Instant) -> Vec<(Device, f32)> {
        if self.last.replace(now).is_some_and(|last| now.saturating_duration_since(last) > GAP) {
            self.states.clear();
        }
        self.states.retain(|device, _| loads.iter().any(|(d, _)| d == device) && level_in(limits, *device).is_some());
        let long = Duration::from_secs(limits.seconds.into());
        let mut out = Vec::new();
        for &(device, load) in loads {
            let Some(level) = level_in(limits, device) else { continue };
            let above = load >= level;
            let state = self.states.entry(device).or_insert(State { above, since: now, told: false });
            if state.above != above {
                (state.above, state.since) = (above, now);
            }
            if now.saturating_duration_since(state.since) < long {
                continue;
            }
            if above && !state.told {
                out.push((device, load));
            }
            state.told = above;
        }
        out
    }
}

/// The line over a device's own chart, with its level written on it. Not on the small charts of the processors: the
/// level is that of all of them together.
pub fn line(on: &Subject, look: &Look) -> Option<AnyElement> {
    let Chart::Of(of) = on.chart else { return None };
    let device = match of {
        Of::Device(d) => d,
        Of::Card(_) => Device::Gpu,
    };
    let level = level(device)?;
    let pal = &look.palette;
    Some(
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(relative(1. - level / 100.))
            // painted dash by dash: a dashed border of an element without height is not drawn
            .child(dashes(pal.text.opacity(0.75)))
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    // beside the scale's top, which a high level comes close to
                    .left(px(48.))
                    .px_1()
                    .rounded(px(3.))
                    .bg(ground(pal))
                    .text_size(px(10.))
                    .line_height(px(13.))
                    .text_color(pal.text)
                    .child(whole(&format::percent(level))),
            )
            .into_any_element(),
    )
}

fn dashes(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mut x = bounds.left();
            while x < bounds.right() {
                let long = px(6.).min(bounds.right() - x);
                window.paint_quad(fill(Bounds { origin: point(x, bounds.top()), size: size(long, px(1.)) }, color));
                x += px(10.);
            }
        },
    )
    .w_full()
    .h(px(1.))
}

/// "Threshold: 90%", for where the line can't be.
pub fn legend(device: Device) -> Option<String> {
    level(device).map(|l| text::fork_threshold(&whole(&format::percent(l))))
}

/// `text` as a fixed field of the shell's, cut where it is too long.
pub fn field<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0u16; N];
    let mut n = 0;
    for c in text.chars() {
        let mut two = [0u16; 2];
        let units = c.encode_utf16(&mut two);
        if n + units.len() >= N {
            break;
        }
        out[n..n + units.len()].copy_from_slice(units);
        n += units.len();
    }
    out
}

/// Through an icon by the clock, there only as long as the notification: HyperTask has none of its own, and a "toast"
/// of the newer kind needs the program registered with Windows. On a thread of its own, as it waits.
fn notify(title: String, line: String) {
    log::info!("threshold: {title}");
    drop(crate::blocking::run("hypertask-fork-notify", move || {
        if let Err(e) = unsafe { show(&title, &line) } {
            log::warn!("notification: {e}");
        }
    }));
}

unsafe fn show(title: &str, line: &str) -> windows::core::Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        // never shown: the icon has to belong to a window of this thread
        let owner: HWND = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("HyperTask"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: owner,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
            hIcon: LoadIconW(None, IDI_WARNING).unwrap_or_default(),
            szTip: field("HyperTask"),
            szInfo: field(line),
            szInfoTitle: field(title),
            dwInfoFlags: NIIF_WARNING | NIIF_RESPECT_QUIET_TIME,
            ..Default::default()
        };
        let shown = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
        if shown {
            std::thread::sleep(SHOWN);
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
        DestroyWindow(owner)?;
        if shown { Ok(()) } else { Err(windows::core::Error::from_thread()) }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Watch, field};
    use crate::app::Device;
    use crate::fork::config::Limits;

    const LIMITS: Limits = Limits { levels: [90, 0, 0, 0], seconds: 10 };

    /// Which seconds say something, for a load by the second.
    fn told(loads: impl IntoIterator<Item = f32>) -> Vec<usize> {
        let (mut w, t0) = (Watch::default(), Instant::now());
        let says = |(i, v): (usize, f32)| {
            let loads = [(Device::Cpu, v), (Device::Memory, 99.)];
            let out = w.crossed(&LIMITS, &loads, t0 + Duration::from_secs(i as u64));
            assert!(out.iter().all(|(d, _)| *d == Device::Cpu), "the memory has no level");
            (!out.is_empty()).then_some(i)
        };
        loads.into_iter().enumerate().filter_map(says).collect()
    }

    #[test]
    fn a_device_above_its_level_long_enough_is_told_of_once() {
        assert_eq!(told([95.; 60]), [10]);
        assert_eq!(told((0..60).map(|i| if i % 9 == 0 { 10. } else { 95. })), Vec::<usize>::new(), "never long enough");
        // a short dip does not make it news; a long one does
        assert_eq!(told((0..60).map(|i| if (20..23).contains(&i) { 10. } else { 95. })), [10]);
        assert_eq!(told((0..60).map(|i| if (20..35).contains(&i) { 10. } else { 95. })), [10, 45]);
    }

    #[test]
    fn after_a_sleep_the_time_starts_again() {
        let (mut w, t0) = (Watch::default(), Instant::now());
        let mut at = |s| !w.crossed(&LIMITS, &[(Device::Cpu, 95.)], t0 + Duration::from_secs(s)).is_empty();
        assert!(!at(0) && !at(5) && !at(3600) && !at(3605));
        assert!(at(3610));
    }

    #[test]
    fn a_long_text_is_cut_between_letters() {
        assert_eq!(field::<4>("ab"), [97, 98, 0, 0]);
        assert_eq!(field::<4>("abcdef"), [97, 98, 99, 0]);
        // two units that belong together
        assert_eq!(field::<4>("ab\u{1F600}"), [97, 98, 0, 0]);
    }
}
