//! Blocking Linux samples. Keep one sampler per observation period.
mod drm;
mod nvml;

use std::{
    fs,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
    time::Instant,
};

#[derive(Default)]
pub struct Gpu {
    pub process_percent: Option<f64>,
    pub process_bytes: Option<u64>,
    pub card_percent: Option<u32>,
    pub card_bytes: Option<u64>,
    pub nvml_missing_symbol: bool,
    pub nvml_too_many_rows: bool,
}

#[derive(Default)]
pub struct Process {
    pub percent: Option<f64>,
    pub resident: Option<u64>,
}

use crate::process::StatRecord;
use crate::{Pid, ProcessInstance};

struct Stat {
    instance: ProcessInstance,
    ticks: u64,
    pages: u64,
}

fn stat(record: &StatRecord<'_>) -> Option<Stat> {
    let (ticks, pages) = record.cpu_and_pages()?;
    Some(Stat {
        instance: ProcessInstance {
            pid: record.pid,
            start_ticks: record.start_ticks()?,
        },
        ticks,
        pages,
    })
}

fn process(previous: &mut Option<Stat>, current: Option<Stat>, seconds: f64) -> Process {
    let old = std::mem::replace(previous, current);
    let Some(now) = previous else {
        return Process::default();
    };
    // SAFETY: both selectors are defined by Linux and take no pointer.
    let (hz, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let percent = old
        .filter(|p| p.instance == now.instance && hz > 0 && seconds > 0.)
        .and_then(|p| now.ticks.checked_sub(p.ticks))
        .map(|delta| 100. * delta as f64 / hz as f64 / seconds);
    Process {
        percent,
        resident: u64::try_from(page)
            .ok()
            .and_then(|n| now.pages.checked_mul(n)),
    }
}

struct Server {
    socket: (u64, u64),
    instance: ProcessInstance,
}
fn server_stat(server: &mut Option<Server>, path: &Path) -> Option<Stat> {
    let meta = fs::metadata(path).ok()?;
    let socket = (meta.dev(), meta.ino());
    if let Some(s) = server
        && socket == s.socket
        && let Some(now) = read(s.instance.pid)
        && now.instance == s.instance
    {
        return Some(now);
    }
    let stream =
        crate::ipc::connect_trusted_local_stream_within(path, crate::limits::METER_CONNECT).ok()?;
    let pid = crate::ipc::peer_credentials(stream.as_raw_fd()).ok()?.pid;
    let now = read(Pid::new(u32::try_from(pid).ok()?)?)?;
    *server = Some(Server {
        socket,
        instance: now.instance,
    });
    Some(now)
}
fn read(pid: Pid) -> Option<Stat> {
    StatRecord::read(pid, stat).ok()
}

#[derive(Default)]
pub struct Sampler {
    last: Option<Instant>,
    gui: Option<Stat>,
    server: Option<Server>,
    server_previous: Option<Stat>,
    drm: drm::Clients,
    nvidia: Option<nvml::Nvml>,
    missing_symbol: bool,
}

impl Sampler {
    // The renderer supplies a model name only. NVML can match a unique
    // model and DRM can count one device's clients, but neither can prove
    // the renderer's PCI address from the process's open descriptors.
    pub fn new(adapter: &str) -> Self {
        let mut sampler = Self::default();
        if adapter.to_ascii_lowercase().contains("nvidia") {
            sampler.nvidia = nvml::Nvml::open(adapter, &mut sampler.missing_symbol);
        }
        sampler
    }
    pub fn sample(&mut self, socket: Option<&Path>, now: Instant) -> (Process, Process, Gpu) {
        let seconds = self
            .last
            .replace(now)
            .map_or(0., |t| now.duration_since(t).as_secs_f64());
        let gui = process(
            &mut self.gui,
            Pid::new(std::process::id()).and_then(read),
            seconds,
        );
        let local = socket.and_then(|path| server_stat(&mut self.server, path));
        let server = process(&mut self.server_previous, local, seconds);
        let mut gpu = self
            .nvidia
            .as_mut()
            .map_or_else(Gpu::default, nvml::Nvml::sample);
        gpu.nvml_missing_symbol |= self.missing_symbol;
        if gpu.process_percent.is_none() || gpu.process_bytes.is_none() {
            let drm = self.drm.sample(now);
            gpu.process_percent = gpu.process_percent.or(drm.process_percent);
            gpu.process_bytes = gpu.process_bytes.or(drm.process_bytes);
        }
        (gui, server, gpu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_requires_continuity() {
        let pid = Pid::new(32).expect("pid");
        let raw = b"32 (a (x)\n\xff) S 1 2 3 4 5 6 7 8 9 10 12 8 0 0 0 0 0 0 44 0 512";
        let sample = || StatRecord::project(pid, raw, stat);
        let other = Pid::new(33).expect("other pid");
        assert!(StatRecord::project(other, raw, stat).is_none());
        let mut prev = None;
        assert!(process(&mut prev, sample(), 1.).percent.is_none());
        let p = prev.as_mut().expect("valid stat");
        assert_eq!((p.ticks, p.pages, p.instance.start_ticks), (20, 512, 44));
        p.ticks = 0;
        assert!(
            process(&mut prev, sample(), 1.)
                .percent
                .is_some_and(|n| n > 0.)
        );
        prev.as_mut().expect("stat").instance.pid = other;
        assert!(process(&mut prev, sample(), 1.).percent.is_none());
        prev.as_mut().expect("stat").instance.start_ticks += 1;
        assert!(process(&mut prev, sample(), 1.).percent.is_none());
        assert!(StatRecord::project(pid, b"32 (x) S", stat).is_none());
    }
}
