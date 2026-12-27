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
}

#[derive(Default)]
pub struct Process {
    pub percent: Option<f64>,
    pub resident: Option<u64>,
}

struct Stat {
    start: u64,
    ticks: u64,
    pages: u64,
}

fn stat(line: &str) -> Option<Stat> {
    // comm can contain spaces, parentheses and newlines. Fields start at 3.
    let mut fields = line.rsplit_once(')')?.1.split_ascii_whitespace();
    let user: u64 = fields.nth(11)?.parse().ok()?;
    let ticks = user.checked_add(fields.next()?.parse().ok()?)?;
    let start = fields.nth(6)?.parse().ok()?;
    let pages = fields.nth(1)?.parse().ok()?;
    Some(Stat {
        start,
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
        .filter(|p| p.start == now.start && hz > 0 && seconds > 0.)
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
    pid: i32,
    start: u64,
}
fn server_stat(server: &mut Option<Server>, path: &Path) -> Option<Stat> {
    let meta = fs::metadata(path).ok()?;
    let socket = (meta.dev(), meta.ino());
    if let Some(s) = server
        && socket == s.socket
        && let Some(now) = read(s.pid)
        && now.start == s.start
    {
        return Some(now);
    }
    let stream =
        crate::ipc::connect_trusted_local_stream_within(path, crate::limits::METER_CONNECT).ok()?;
    let pid = crate::ipc::peer_credentials(stream.as_raw_fd()).ok()?.pid;
    let now = read(pid)?;
    *server = Some(Server {
        socket,
        pid,
        start: now.start,
    });
    Some(now)
}
fn read(pid: i32) -> Option<Stat> {
    stat(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[derive(Default)]
pub struct Sampler {
    last: Option<Instant>,
    gui: Option<Stat>,
    server: Option<Server>,
    server_previous: Option<Stat>,
    drm: drm::Clients,
    nvidia: Option<nvml::Nvml>,
}

impl Sampler {
    pub fn new(adapter: &str) -> Self {
        Self {
            nvidia: adapter
                .to_ascii_lowercase()
                .contains("nvidia")
                .then(|| nvml::Nvml::open(adapter))
                .flatten(),
            ..Self::default()
        }
    }
    pub fn sample(&mut self, socket: Option<&Path>, now: Instant) -> (Process, Process, Gpu) {
        let seconds = self
            .last
            .replace(now)
            .map_or(0., |t| now.duration_since(t).as_secs_f64());
        let gui = process(
            &mut self.gui,
            fs::read_to_string("/proc/self/stat")
                .ok()
                .and_then(|s| stat(&s)),
            seconds,
        );
        let previous = self.server.as_ref().map(|s| s.pid);
        let local = socket.and_then(|path| server_stat(&mut self.server, path));
        if previous != self.server.as_ref().map(|s| s.pid) {
            self.server_previous = None;
        }
        let server = process(&mut self.server_previous, local, seconds);
        let mut gpu = self
            .nvidia
            .as_mut()
            .map_or_else(Gpu::default, nvml::Nvml::sample);
        if gpu.process_percent.is_none() || gpu.process_bytes.is_none() {
            let drm = self.drm.sample(seconds);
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
        let sample = || stat("32 (a ) b) S 1 2 3 4 5 6 7 8 9 10 12 8 0 0 0 0 0 0 44 0 512");
        let mut prev = None;
        assert!(process(&mut prev, sample(), 1.).percent.is_none());
        let p = prev.as_mut().expect("valid stat");
        assert_eq!((p.ticks, p.pages, p.start), (20, 512, 44));
        p.ticks = 0;
        assert!(
            process(&mut prev, sample(), 1.)
                .percent
                .is_some_and(|n| n > 0.)
        );
        prev.as_mut().expect("stat").start += 1;
        assert!(process(&mut prev, sample(), 1.).percent.is_none());
        assert!(stat("1 (x) S").is_none());
    }
}
