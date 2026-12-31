//! Optional Nvidia Management Library. Keep the versioned C layouts paired
//! with their symbols. No link dependency and no driver subprocess.
use super::Gpu;
use libloading::Library;
use std::ffi::{CStr, c_char, c_void};

type Device = *mut c_void;
type Status = i32;
type Lifecycle = unsafe extern "C" fn() -> Status;
type Count = unsafe extern "C" fn(*mut u32) -> Status;
type Handle = unsafe extern "C" fn(u32, *mut Device) -> Status;
type Name = unsafe extern "C" fn(Device, *mut c_char, u32) -> Status;
type Processes = unsafe extern "C" fn(Device, *mut u32, *mut Process) -> Status;
type Samples = unsafe extern "C" fn(Device, *mut Sample, *mut u32, u64) -> Status;
type MemoryInfo = unsafe extern "C" fn(Device, *mut Memory) -> Status;
type Rates = unsafe extern "C" fn(Device, *mut Usage) -> Status;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Process {
    pid: u32,
    bytes: u64,
    gpu_instance: u32,
    compute_instance: u32,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Sample {
    pid: u32,
    time: u64,
    sm: u32,
    memory: u32,
    encoder: u32,
    decoder: u32,
}
#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}
#[repr(C)]
#[derive(Default)]
struct Usage {
    gpu: u32,
    memory: u32,
}

pub(super) struct Nvml {
    library: Library,
    shutdown: Lifecycle,
    device: Device,
    since: u64,
}
impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: balanced with one successful init, library still held.
        unsafe {
            (self.shutdown)();
        }
    }
}

// A process can use several cards. Only a unique match identifies a handle
// we can cache for the sampler lifetime. An unreadable candidate could match.
fn unique<T>(count: u32, mut candidate: impl FnMut(u32) -> Option<Option<T>>) -> Option<T> {
    let mut selected = None;
    for index in 0..count {
        if let Some(device) = candidate(index)? {
            if selected.is_some() {
                return None;
            }
            selected = Some(device);
        }
    }
    selected
}

// Keep the fixed polling budget. Missing symbols, driver errors (including
// insufficient space) and oversized replies all leave this metric unknown.
fn checked_rows<T>(buffer: &[T], count: u32, status: Option<Status>) -> Option<&[T]> {
    if status? != 0 {
        return None;
    }
    buffer.get(..count as usize)
}

impl Nvml {
    pub(super) fn open(adapter: &str) -> Option<Self> {
        // SAFETY: NVML's Linux ABI. Only call successfully resolved symbols,
        // with writable output buffers of the advertised size.
        unsafe {
            let library = Library::new("libnvidia-ml.so.1").ok()?;
            let shutdown = *library.get::<Lifecycle>(b"nvmlShutdown").ok()?;
            let count = *library.get::<Count>(b"nvmlDeviceGetCount_v2").ok()?;
            let handle = *library
                .get::<Handle>(b"nvmlDeviceGetHandleByIndex_v2")
                .ok()?;
            let name = *library.get::<Name>(b"nvmlDeviceGetName").ok()?;
            if library.get::<Lifecycle>(b"nvmlInit_v2").ok()?() != 0 {
                return None;
            }
            let mut api = Self {
                library,
                shutdown,
                device: std::ptr::null_mut(),
                since: 0,
            };
            let mut n = 0;
            if count(&mut n) != 0 {
                return None;
            }
            api.device = unique(n, |i| {
                let mut device = std::ptr::null_mut();
                if handle(i, &mut device) != 0 || device.is_null() {
                    return None;
                }
                // limits-exempt: NVML_DEVICE_NAME_V2_BUFFER_SIZE in nvml.h.
                let mut buf = [0u8; 128];
                if name(device, buf.as_mut_ptr().cast(), 128) != 0 {
                    return None;
                }
                let model = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
                Some((model == adapter).then_some(device))
            })?;
            Some(api)
        }
    }
    fn process_memory(&self, device: Device) -> Option<u64> {
        let mut rows = [Process::default(); crate::limits::NVML_PROCESSES];
        let mut count = u32::try_from(rows.len()).ok()?;
        // SAFETY: v3 writes nvmlProcessInfo_t, at most count entries.
        let status = unsafe {
            self.library
                .get::<Processes>(b"nvmlDeviceGetGraphicsRunningProcesses_v3")
                .ok()
                .map(|read| read(device, &mut count, rows.as_mut_ptr()))
        };
        checked_rows(&rows, count, status)?
            .iter()
            .find(|p| p.pid == std::process::id() && p.bytes != u64::MAX)
            .map(|p| p.bytes)
    }
    fn utilization(&mut self) -> Option<f64> {
        let mut rows = [Sample::default(); crate::limits::NVML_SAMPLES];
        let mut count = u32::try_from(rows.len()).ok()?;
        // SAFETY: the sample buffer has count entries, device lives until shutdown.
        let status = unsafe {
            self.library
                .get::<Samples>(b"nvmlDeviceGetProcessUtilization")
                .ok()
                .map(|read| read(self.device, rows.as_mut_ptr(), &mut count, self.since))
        };
        latest(
            checked_rows(&rows, count, status)?,
            std::process::id(),
            &mut self.since,
        )
    }
    pub(super) fn sample(&mut self) -> Gpu {
        let mut gpu = Gpu {
            process_bytes: self.process_memory(self.device),
            process_percent: self.utilization(),
            ..Gpu::default()
        };
        let mut usage = Usage::default();
        let mut memory = Memory::default();
        // SAFETY: unversioned utilization and v1 memory structures above.
        unsafe {
            if gpu.process_percent.is_none()
                && let Ok(read) = self.library.get::<Rates>(b"nvmlDeviceGetUtilizationRates")
                && read(self.device, &mut usage) == 0
                && usage.gpu <= 100
            {
                gpu.card_percent = Some(usage.gpu);
            }
            if gpu.process_bytes.is_none()
                && let Ok(read) = self.library.get::<MemoryInfo>(b"nvmlDeviceGetMemoryInfo")
                && read(self.device, &mut memory) == 0
            {
                gpu.card_bytes = Some(memory.used);
            }
        }
        gpu
    }
}

fn latest(rows: &[Sample], pid: u32, since: &mut u64) -> Option<f64> {
    let found = rows
        .iter()
        .filter(|s| s.pid == pid && s.time > *since && s.sm <= 100)
        .max_by_key(|s| s.time);
    if let Some(t) = rows.iter().map(|s| s.time).max() {
        *since = (*since).max(t);
    }
    found.map(|s| f64::from(s.sm))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_requires_one_proven_match() {
        assert_eq!(unique(3, |i| Some((i == 2).then_some(i))), Some(2));
        assert_eq!(unique(2, |i| Some(Some(i))), None);
        assert_eq!(unique(2, |i| (i == 0).then_some(Some(i))), None);
    }

    #[test]
    fn unsupported_and_overflow_are_unknown() {
        assert_eq!(checked_rows(&[1], 1, None), None);
        assert_eq!(checked_rows(&[1], 2, Some(0)), None);
        assert_eq!(checked_rows(&[1], 2, Some(7)), None);
        assert_eq!(checked_rows(&[1], 1, Some(0)), Some(&[1][..]));
    }

    #[test]
    fn only_fresh_samples_from_this_process() {
        let mut since = 0;
        let rows = [
            Sample {
                pid: 1,
                time: 8,
                sm: 27,
                ..Sample::default()
            },
            Sample {
                pid: 2,
                time: 9,
                sm: 82,
                ..Sample::default()
            },
        ];
        assert_eq!(latest(&rows, 1, &mut since), Some(27.));
        assert_eq!(since, 9);
        assert_eq!(latest(&rows, 1, &mut since), None);
    }
}
