//! Count each DRM client once, even when the process duplicated the fd.
use super::Gpu;
use std::{collections::HashMap, fs, time::Instant};

#[derive(Default)]
pub(super) struct Clients {
    last: Option<Instant>,
    clients: HashMap<(String, u64), Client>,
}
#[derive(Default)]
struct Client {
    engines: HashMap<String, u64>,
    resident: Option<u64>,
}

/// Some drivers publish no usage for a descriptor, not even a client ID.
/// Such a descriptor says nothing about the ones that do.
fn publishes_usage(info: &str) -> bool {
    info.lines().any(|line| line.starts_with("drm-client-id:"))
}

fn parse(info: &str) -> Option<((String, u64), Client)> {
    let mut id = None;
    let mut device = None;
    let mut client = Client::default();
    for line in info.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "drm-client-id" => id = Some(value.parse::<u64>().ok()?),
            "drm-pdev" => device = Some(value),
            _ if key.starts_with("drm-engine-") => {
                if let Some(n) = value.strip_suffix(" ns").and_then(|v| v.parse().ok()) {
                    client.engines.insert(key.to_owned(), n);
                }
            }
            _ if key.starts_with("drm-resident-vram") || key.starts_with("drm-resident-local") => {
                let mut parts = value.split_ascii_whitespace();
                let n: u64 = parts.next()?.parse().ok()?;
                let scale = match parts.next() {
                    Some("KiB") => 1024,
                    Some("MiB") => 1048576,
                    None | Some("bytes") => 1,
                    _ => continue,
                };
                client.resident = Some(
                    client
                        .resident
                        .unwrap_or_default()
                        .checked_add(n.checked_mul(scale)?)?,
                );
            }
            _ => {}
        }
    }
    Some(((device.filter(|v| !v.is_empty())?.to_owned(), id?), client))
}

impl Clients {
    pub(super) fn sample(&mut self, now: Instant) -> Gpu {
        let clients = fs::read_dir("/proc/self/fdinfo").ok().and_then(|entries| {
            let mut clients = HashMap::new();
            for entry in entries {
                let entry = entry.ok()?;
                let path = std::path::Path::new("/proc/self/fd").join(entry.file_name());
                if fs::read_link(path).ok()?.starts_with("/dev/dri") {
                    let info = fs::read_to_string(entry.path()).ok()?;
                    if publishes_usage(&info) {
                        let (key, client) = parse(&info)?;
                        clients.insert(key, client);
                    }
                }
            }
            Some(clients)
        });
        self.update(clients, now)
    }

    // A failed scan says nothing about client lifetime. Keep both counters
    // and time until the next complete scan, just as when NVML skips a tick.
    // A successful empty or ambiguous scan still ends continuity.
    fn update(&mut self, clients: Option<HashMap<(String, u64), Client>>, now: Instant) -> Gpu {
        let Some(clients) = clients else {
            return Gpu::default();
        };
        let seconds = self
            .last
            .replace(now)
            .map_or(0., |t| now.duration_since(t).as_secs_f64());
        let mut devices = clients.keys().map(|(device, _)| device);
        if let Some(first) = devices.next()
            && devices.any(|device| device != first)
        {
            self.clients.clear();
            return Gpu::default();
        }
        let mut totals = HashMap::new();
        let mut bytes = None;
        for (key, client) in &clients {
            if let Some(n) = client.resident {
                bytes = Some(bytes.unwrap_or(0u64).saturating_add(n));
            }
            if let Some(old) = self.clients.get(key) {
                for (engine, ns) in &client.engines {
                    if let Some(delta) = old
                        .engines
                        .get(engine)
                        .and_then(|prev| ns.checked_sub(*prev))
                    {
                        *totals.entry(engine).or_insert(0.) += delta as f64;
                    }
                }
            }
        }
        // Concurrent engines overlap. Report the busiest engine class.
        let percent = totals
            .into_values()
            .reduce(f64::max)
            .filter(|_| seconds > 0.)
            .map(|ns| ns / 1e7 / seconds);
        self.clients = clients;
        Gpu {
            process_percent: percent,
            process_bytes: bytes,
            ..Gpu::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicated_fds_and_counter_reset() {
        let mut drm = Clients::default();
        let sample = |n| -> HashMap<_, _> {
            (0..2).filter_map(move |_|parse(&format!("drm-pdev: A\ndrm-client-id: 3\ndrm-resident-vram0: 12 KiB\ndrm-engine-render: {n} ns"))).collect()
        };
        let start = Instant::now();
        let first = drm.update(Some(sample(0)), start);
        assert_eq!(first.process_bytes, Some(12288));
        assert!(first.process_percent.is_none());
        let missing = drm.update(None, start + std::time::Duration::from_secs(1));
        assert!(missing.process_percent.is_none() && missing.process_bytes.is_none());
        let later = start + std::time::Duration::from_secs(2);
        assert_eq!(
            drm.update(Some(sample(500000000)), later).process_percent,
            Some(25.)
        );
        assert!(
            drm.update(Some(sample(1)), later + std::time::Duration::from_secs(1))
                .process_percent
                .is_none()
        );
        assert!(!publishes_usage("pos:\t0\nflags:\t02"));
        // A client without a device is ambiguous, so it is not skipped.
        let unplaced = "drm-driver: xe\ndrm-client-id: 3";
        assert!(publishes_usage(unplaced));
        assert!(parse(unplaced).is_none());
        let mut both = sample(1);
        both.insert(("B".to_owned(), 3), Client::default());
        assert!(drm.update(Some(both), later).process_bytes.is_none());
    }
}
