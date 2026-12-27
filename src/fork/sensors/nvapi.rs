//! NVIDIA's cards through NVAPI (`nvapi64.dll`, which their driver installs): temperature, clocks and fan. Not through
//! the management library the Power panel asks for watts (`nvml.dll`): on the reference PC (GeForce GTX 960M) that one
//! gives 0 °C where this one gives the card's temperature.
//!
//! The functions have no names in the library but numbers, which NVIDIA publishes with the interface's headers
//! (https://github.com/NVIDIA/nvapi, `nvapi_interface.h`).

use std::ffi::c_void;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{s, w};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub name: String,
    pub temp_c: Option<u32>,
    pub core_mhz: Option<u32>,
    pub memory_mhz: Option<u32>,
    pub fan_rpm: Option<u32>,
}

const INITIALIZE: u32 = 0x0150_E828;
const UNLOAD: u32 = 0xD22B_DD7E;
const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const GET_FULL_NAME: u32 = 0xCEEE_8E9F;
const GET_THERMAL_SETTINGS: u32 = 0xE364_0A56;
const GET_ALL_CLOCK_FREQUENCIES: u32 = 0xDCB6_16C3;
const GET_TACH_READING: u32 = 0x5F60_8315;
const MAX_GPUS: usize = 64;

type Query = unsafe extern "C" fn(u32) -> *const c_void;
type Plain = unsafe extern "C" fn() -> i32;
type Enumerate = unsafe extern "C" fn(*mut [*mut c_void; MAX_GPUS], *mut u32) -> i32;
type FullName = unsafe extern "C" fn(*mut c_void, *mut [u8; 64]) -> i32;
type Thermal = unsafe extern "C" fn(*mut c_void, u32, *mut ThermalSettings) -> i32;
type Clocks = unsafe extern "C" fn(*mut c_void, *mut ClockFrequencies) -> i32;
type Tach = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;

/// `NV_GPU_THERMAL_SETTINGS_V2`.
#[repr(C)]
#[derive(Default)]
struct ThermalSettings {
    version: u32,
    count: u32,
    sensors: [ThermalSensor; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ThermalSensor {
    controller: i32,
    lowest: i32,
    highest: i32,
    now: i32,
    /// What it measures; 1: the chip.
    target: i32,
}

/// `NV_GPU_CLOCK_FREQUENCIES_V2`; `kind` 0 asks for the clocks now.
#[repr(C)]
struct ClockFrequencies {
    version: u32,
    kind: u32,
    /// (bit 0: there is one, kHz) for each domain; 0: graphics, 4: memory.
    domains: [(u32, u32); 32],
}

/// A structure's size and version, as NVAPI wants them in its first field.
const fn version<T>(number: u32) -> u32 {
    size_of::<T>() as u32 | number << 16
}

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

/// Every card; none without an NVIDIA driver.
pub fn read() -> Vec<Card> {
    // System32 only, where the driver puts it: HyperTask may run as administrator
    let Ok(lib) = (unsafe { LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }).map(Library) else {
        return Vec::new();
    };
    unsafe { cards(&lib) }.unwrap_or_default()
}

unsafe fn cards(lib: &Library) -> Option<Vec<Card>> {
    // SAFETY: each function is cast to the signature nvapi.h declares for it; the option is null-checked by the cast.
    unsafe {
        let query: Query = std::mem::transmute(GetProcAddress(lib.0, s!("nvapi_QueryInterface"))?);
        let initialize: Plain = std::mem::transmute::<*const c_void, Option<Plain>>(query(INITIALIZE))?;
        let unload: Plain = std::mem::transmute::<*const c_void, Option<Plain>>(query(UNLOAD))?;
        let enumerate: Enumerate = std::mem::transmute::<*const c_void, Option<Enumerate>>(query(ENUM_PHYSICAL_GPUS))?;
        let full_name: FullName = std::mem::transmute::<*const c_void, Option<FullName>>(query(GET_FULL_NAME))?;
        let thermal: Option<Thermal> = std::mem::transmute(query(GET_THERMAL_SETTINGS));
        let clocks: Option<Clocks> = std::mem::transmute(query(GET_ALL_CLOCK_FREQUENCIES));
        let tach: Option<Tach> = std::mem::transmute(query(GET_TACH_READING));
        if initialize() != 0 {
            return None;
        }
        let (mut handles, mut n) = ([std::ptr::null_mut(); MAX_GPUS], 0u32);
        let mut out = Vec::new();
        if enumerate(&mut handles, &mut n) == 0 {
            for card in handles.into_iter().take(n as usize) {
                let mut label = [0u8; 64];
                if full_name(card, &mut label) != 0 {
                    continue;
                }
                let end = label.iter().position(|b| *b == 0).unwrap_or(label.len());
                let mut t = ThermalSettings { version: version::<ThermalSettings>(2), ..Default::default() };
                // 15: every sensor
                let warm = thermal.is_some_and(|f| f(card, 15, &mut t) == 0);
                let mut c = ClockFrequencies { version: version::<ClockFrequencies>(2), kind: 0, domains: [(0, 0); 32] };
                let clocked = clocks.is_some_and(|f| f(card, &mut c) == 0);
                let mut turns = 0u32;
                let turning = tach.is_some_and(|f| f(card, &mut turns) == 0);
                out.push(Card {
                    name: String::from_utf8_lossy(&label[..end]).trim().to_string(),
                    temp_c: warm.then(|| chip(&t)).flatten(),
                    core_mhz: clocked.then(|| mhz(c.domains[0])).flatten(),
                    memory_mhz: clocked.then(|| mhz(c.domains[4])).flatten(),
                    fan_rpm: turning.then_some(turns),
                });
            }
        }
        unload();
        Some(out)
    }
}

fn chip(t: &ThermalSettings) -> Option<u32> {
    let sensors = &t.sensors[..(t.count as usize).min(3)];
    // a sleeping card's zero is no reading
    sensors.iter().find(|s| s.target == 1).and_then(|s| u32::try_from(s.now).ok()).filter(|c| (1..150).contains(c))
}

fn mhz((there, khz): (u32, u32)) -> Option<u32> {
    (there & 1 != 0 && khz > 0).then_some(khz / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_structures_are_as_long_as_nvidias() {
        assert_eq!(version::<ThermalSettings>(2), 0x2_0044);
        assert_eq!(version::<ClockFrequencies>(2), 0x2_0108);
    }

    #[test]
    fn the_chips_sensor_is_the_one_shown() {
        let sensor = |target, now| ThermalSensor { target, now, ..Default::default() };
        let mut t = ThermalSettings { version: 0, count: 2, sensors: [sensor(2, 70), sensor(1, 45), sensor(1, 99)] };
        assert_eq!(chip(&t), Some(45));
        t.sensors[1].now = 0;
        assert_eq!(chip(&t), None);
        t.count = 1;
        assert_eq!(chip(&t), None);
        assert_eq!((mhz((1, 135_000)), mhz((0, 135_000)), mhz((1, 0))), (Some(135), None, None));
    }

    #[test]
    #[ignore = "diagnostic: this machine's NVIDIA cards"]
    fn print_live_cards() {
        for _ in 0..3 {
            let at = std::time::Instant::now();
            println!("{:?} in {:?}", read(), at.elapsed());
        }
    }
}
