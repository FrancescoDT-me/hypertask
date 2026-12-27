//! The processor's temperatures and voltage, and the laptop's fan, through PawnIO (https://pawnio.eu): a signed driver
//! that runs small signed modules, each of which allows only the few registers it is for. Two of them travel in the
//! exe (`NOTICE.md`): `IntelMSR` for Intel processors, `LpcACPIEC` for the laptop's embedded controller. Only
//! administrators may open the driver.
//!
//! Nothing is ever set: the only writes are the controller's "read" command and the number of the register to read.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, HANDLE, WAIT_ABANDONED,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::SystemInformation::{
    GROUP_AFFINITY, GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentThread, ReleaseMutex, SetThreadGroupAffinity, WaitForSingleObject,
};
use windows::core::{Error, HRESULT, w};

use crate::text;

const INTEL_MSR: &[u8] = include_bytes!("IntelMSR.bin");
const ACPI_EC: &[u8] = include_bytes!("LpcACPIEC.bin");

/// `CTL_CODE(41394, 0x821 / 0x841, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
const LOAD: u32 = 41394 << 16 | 0x821 << 2;
const EXECUTE: u32 = 41394 << 16 | 0x841 << 2;
/// A function's name at the head of a call.
const NAME: usize = 32;

/// Intel's manual, volume 4.
const PERF_STATUS: u64 = 0x198;
const THERM_STATUS: u64 = 0x19c;
const TEMPERATURE_TARGET: u64 = 0x1a2;
const PACKAGE_THERM_STATUS: u64 = 0x1b1;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    pub package_c: Option<u32>,
    /// One per physical core.
    pub cores_c: Vec<Option<u32>>,
    pub volts: Option<f32>,
    /// Turns a minute; empty where this PC's controller is not known.
    pub fans: Vec<u32>,
}

/// Why nothing was read.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    Missing,
    NotAdministrator,
    /// The module is for Intel processors.
    Processor,
    Other(String),
}

impl Trouble {
    pub fn words(&self) -> String {
        match self {
            Trouble::Missing => text::fork_pawnio_missing().into(),
            Trouble::NotAdministrator => text::fork_pawnio_admin().into(),
            Trouble::Processor => text::fork_pawnio_processor().into(),
            Trouble::Other(e) => e.clone(),
        }
    }
}

impl From<Error> for Trouble {
    fn from(e: Error) -> Self {
        let is = |codes: &[HRESULT]| codes.contains(&e.code());
        if is(&[ERROR_FILE_NOT_FOUND.to_hresult(), ERROR_PATH_NOT_FOUND.to_hresult()]) {
            Trouble::Missing
        } else if is(&[ERROR_ACCESS_DENIED.to_hresult()]) {
            Trouble::NotAdministrator
        } else if is(&[ERROR_NOT_SUPPORTED.to_hresult()]) {
            Trouble::Processor
        } else {
            Trouble::Other(e.message())
        }
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The driver with one module in it, for as long as this is kept.
struct Module(Handle);

impl Module {
    fn load(module: &[u8]) -> windows::core::Result<Module> {
        let device = unsafe {
            CreateFileW(
                w!(r"\\?\GLOBALROOT\Device\PawnIO"),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }?;
        let this = Module(Handle(device));
        this.ioctl(LOAD, module, &mut [])?;
        Ok(this)
    }

    fn ioctl(&self, code: u32, input: &[u8], output: &mut [u64]) -> windows::core::Result<()> {
        let mut got = 0u32;
        let out = (!output.is_empty()).then_some(output.as_mut_ptr().cast());
        // SAFETY: both buffers outlive the call, which waits (the device is opened without FILE_FLAG_OVERLAPPED).
        unsafe {
            DeviceIoControl(self.0.0, code, Some(input.as_ptr().cast()), input.len() as u32, out, size_of_val(output) as u32, Some(&mut got), None)
        }
    }

    fn call(&self, function: &str, input: &[u64], output: &mut [u64]) -> windows::core::Result<()> {
        self.ioctl(EXECUTE, &request(function, input), output)
    }

    fn msr(&self, register: u64) -> Option<u64> {
        let mut out = [0u64];
        self.call("ioctl_read_msr", &[register], &mut out).ok()?;
        Some(out[0])
    }
}

fn request(function: &str, input: &[u64]) -> Vec<u8> {
    let mut bytes = function.as_bytes().to_vec();
    bytes.resize(NAME, 0);
    bytes.extend(input.iter().flat_map(|v| v.to_le_bytes()));
    bytes
}

/// Everything PawnIO gives here. Moves the calling thread from core to core: for a thread that ends after it.
pub fn read() -> Result<Machine, Trouble> {
    let msr = Module::load(INTEL_MSR)?;
    let mut machine = Machine::default();
    for core in cores() {
        // a core's registers are read by the core itself
        if !unsafe { SetThreadGroupAffinity(GetCurrentThread(), &core, None) }.as_bool() {
            machine.cores_c.push(None);
            continue;
        }
        let limit = msr.msr(TEMPERATURE_TARGET).and_then(limit);
        machine.cores_c.push(limit.zip(msr.msr(THERM_STATUS)).and_then(|(l, s)| core_temperature(l, s)));
        if machine.package_c.is_none() && has_package_sensor() {
            machine.package_c = limit.zip(msr.msr(PACKAGE_THERM_STATUS)).map(|(l, s)| below(l, s));
        }
        // the highest of the cores: each asks for its own
        let volts = msr.msr(PERF_STATUS).and_then(volts);
        machine.volts = machine.volts.into_iter().chain(volts).reduce(f32::max);
    }
    // a processor without the package's sensor: the hottest core stands for it
    machine.package_c = machine.package_c.or_else(|| machine.cores_c.iter().flatten().max().copied());
    machine.fans = fans();
    Ok(machine)
}

/// The temperature the processor holds itself under, which the sensors count down from.
fn limit(target: u64) -> Option<u32> {
    Some((target >> 16 & 0xff) as u32).filter(|c| (50..=125).contains(c))
}

fn below(limit: u32, status: u64) -> u32 {
    limit.saturating_sub((status >> 16 & 0x7f) as u32)
}

/// Bit 31: the reading is valid.
fn core_temperature(limit: u32, status: u64) -> Option<u32> {
    (status & 1 << 31 != 0).then(|| below(limit, status))
}

/// Bits 32 to 47, in steps of 1/8192 V; zero where the processor does not say.
fn volts(status: u64) -> Option<f32> {
    let v = (status >> 32 & 0xffff) as f32 / 8192.;
    (0.2..2.5).contains(&v).then_some(v)
}

#[cfg(target_arch = "x86_64")]
fn has_package_sensor() -> bool {
    use std::arch::x86_64::__cpuid;
    // leaf 6, EAX bit 6
    __cpuid(0).eax >= 6 && __cpuid(6).eax & 1 << 6 != 0
}

#[cfg(not(target_arch = "x86_64"))]
fn has_package_sensor() -> bool {
    false
}

/// One logical processor of each physical core.
fn cores() -> Vec<GROUP_AFFINITY> {
    let mut len = 0u32;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let first = buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    if len == 0 || unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(first), &mut len) }.is_err() {
        return Vec::new();
    }
    let (mut out, mut at) = (Vec::new(), 0usize);
    while at < len as usize {
        // SAFETY: Windows filled `len` bytes with records, each as long as it says, on 8-byte boundaries.
        let record = unsafe { &*first.byte_add(at) };
        let mut affinity = unsafe { record.Anonymous.Processor.GroupMask[0] };
        affinity.Mask &= affinity.Mask.wrapping_neg();
        out.push(affinity);
        if record.Size == 0 {
            break;
        }
        at += record.Size as usize;
    }
    out
}

// ----------------------------------------------------------------------------------------------------------- the fan

/// Where a laptop's controller keeps the time between two pulses of each fan (low byte first), and what the PC's own
/// ACPI table divides by it. Every model has its own place, so only models looked at are here.
struct Tachometer {
    model: &'static str,
    registers: &'static [u8],
    turns: u32,
}

/// ASUS N552VW: `TAH0` and `TAH1` of the table's `ECOR` region, and its method `TACH`: 0x41CDB4 / (2 * period).
const TACHOMETERS: &[Tachometer] = &[Tachometer { model: "N552VW", registers: &[0x93, 0x95], turns: 0x0041_cdb4 / 2 }];

fn fans() -> Vec<u32> {
    let model = crate::win::registry::hklm_string(r"HARDWARE\DESCRIPTION\System\BIOS", "SystemProductName");
    let Some(t) = model.and_then(|m| TACHOMETERS.iter().find(|t| t.model.eq_ignore_ascii_case(m.trim()))) else {
        return Vec::new();
    };
    let Ok(module) = Module::load(ACPI_EC) else { return Vec::new() };
    // the name every program that reads the controller takes turns by
    let Ok(turn) = (unsafe { CreateMutexW(None, false, w!(r"Global\Access_EC")) }).map(Handle) else { return Vec::new() };
    let got = unsafe { WaitForSingleObject(turn.0, 500) };
    if got != WAIT_OBJECT_0 && got != WAIT_ABANDONED {
        return Vec::new();
    }
    let out = t.registers.iter().filter_map(|r| period(&module, *r)).filter_map(|p| rpm(t.turns, p)).collect();
    let _ = unsafe { ReleaseMutex(turn.0) };
    out
}

/// A period of zero or all ones: no such fan. One that stands still has no pulses either.
fn rpm(turns: u32, period: u16) -> Option<u32> {
    (period != 0 && period != u16::MAX).then(|| turns / u32::from(period)).filter(|r| *r < 20_000)
}

/// Both bytes, read again when the high one changed meanwhile or Windows used the controller at the same moment.
fn period(ec: &Module, register: u8) -> Option<u16> {
    (0..4).find_map(|_| {
        let high = ec_byte(ec, register + 1)?;
        let low = ec_byte(ec, register)?;
        (ec_byte(ec, register + 1)? == high).then(|| u16::from_le_bytes([low, high]))
    })
}

/// The ACPI specification's "read" of an embedded controller: command 0x80, the register, the answer.
fn ec_byte(ec: &Module, register: u8) -> Option<u8> {
    const COMMAND: u64 = 0x66;
    const DATA: u64 = 0x62;
    const FULL: u64 = 1;
    const BUSY: u64 = 2;
    let input = |port: u64| {
        let mut out = [0u64];
        ec.call("ioctl_pio_read", &[port], &mut out).ok().map(|()| out[0])
    };
    let wait = |bit: u64, set: bool| (0..1000).find_map(|_| input(COMMAND).filter(|s| (s & bit != 0) == set));
    wait(BUSY, false)?;
    ec.call("ioctl_pio_write", &[COMMAND, 0x80], &mut []).ok()?;
    wait(BUSY, false)?;
    ec.call("ioctl_pio_write", &[DATA, register.into()], &mut []).ok()?;
    wait(FULL, true)?;
    input(DATA).map(|v| v as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    // as read on the reference PC (Core i7-6700HQ, ASUS N552VW), 2026-12-27
    #[test]
    fn a_core_counts_down_from_its_limit() {
        let limit = limit(0x564_0000).unwrap();
        assert_eq!(limit, 100);
        assert_eq!(core_temperature(limit, 0x8827_2800), Some(61));
        assert_eq!(below(limit, 0x8822_0800), 66);
        assert_eq!(core_temperature(limit, 0x0827_2800), None, "not valid");
        assert_eq!(super::limit(0), None);
    }

    #[test]
    fn the_voltage_is_in_8192ths() {
        assert!((volts(0x24C1_0000_1F00).unwrap() - 1.148).abs() < 0.001);
        assert_eq!(volts(0x1F00), None);
    }

    #[test]
    fn a_shorter_period_is_a_faster_fan() {
        let turns = TACHOMETERS[0].turns;
        assert_eq!(rpm(turns, 0x0398), Some(2343));
        assert_eq!(rpm(turns, 0x02d6), Some(2970));
        assert_eq!(rpm(turns, 0), None);
        assert_eq!(rpm(turns, u16::MAX), None);
    }

    #[test]
    fn a_call_starts_with_its_name_in_32_bytes() {
        let r = request("ioctl_read_msr", &[0x19c]);
        assert_eq!(r.len(), 40);
        assert_eq!((&r[..15], &r[32..]), (&b"ioctl_read_msr\0"[..], &0x19cu64.to_le_bytes()[..]));
    }

    #[test]
    fn every_core_is_visited_once() {
        let cores = cores();
        assert!(!cores.is_empty() && cores.iter().all(|c| c.Mask.is_power_of_two()));
    }

    #[test]
    #[ignore = "diagnostic: this machine's readings; needs PawnIO and an administrator"]
    fn print_live_readings() {
        for _ in 0..5 {
            let at = std::time::Instant::now();
            let got = std::thread::spawn(read).join().unwrap();
            println!("{got:?} in {:?}", at.elapsed());
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}
