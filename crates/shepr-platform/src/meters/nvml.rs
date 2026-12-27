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
            for i in 0..n {
                let mut device = std::ptr::null_mut();
                // limits-exempt: NVML_DEVICE_NAME_V2_BUFFER_SIZE in nvml.h.
                let mut buf = [0u8; 128];
                if handle(i, &mut device) != 0 {
                    continue;
                }
                if n > 1
                    && (name(device, buf.as_mut_ptr().cast(), 128) != 0
                        || CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()? != adapter)
                {
                    continue;
                }
                if api.process_memory(device).is_some() {
                    api.device = device;
                    return Some(api);
                }
                // Never silently pick index zero among identical adapters.
                if !api.device.is_null() {
                    return None;
                }
                api.device = device;
            }
            (!api.device.is_null()).then_some(api)
        }
    }
    fn process_memory(&self, device: Device) -> Option<u64> {
        let mut rows = [Process::default(); crate::limits::NVML_PROCESSES];
        let mut count = u32::try_from(rows.len()).ok()?;
        // SAFETY: v3 writes nvmlProcessInfo_t, at most count entries.
        unsafe {
            let read = self
                .library
                .get::<Processes>(b"nvmlDeviceGetGraphicsRunningProcesses_v3")
                .ok()?;
            if read(device, &mut count, rows.as_mut_ptr()) != 0 {
                return None;
            }
        }
        rows.get(..count as usize)?
            .iter()
            .find(|p| p.pid == std::process::id() && p.bytes != u64::MAX)
            .map(|p| p.bytes)
    }
    fn utilization(&mut self) -> Option<f64> {
        let mut rows = [Sample::default(); crate::limits::NVML_SAMPLES];
        let mut count = u32::try_from(rows.len()).ok()?;
        // SAFETY: the sample buffer has count entries, device lives until shutdown.
        unsafe {
            let read = self
                .library
                .get::<Samples>(b"nvmlDeviceGetProcessUtilization")
                .ok()?;
            if read(self.device, rows.as_mut_ptr(), &mut count, self.since) != 0 {
                return None;
            }
        }
        latest(
            rows.get(..count as usize)?,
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
