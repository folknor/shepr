//! Count each DRM client once, even when the process duplicated the fd.
use super::Gpu;
use std::{collections::HashMap, fs};

#[derive(Default)]
pub(super) struct Clients(HashMap<String, Client>);
#[derive(Default)]
struct Client {
    engines: HashMap<String, u64>,
    resident: Option<u64>,
}

fn parse(info: &str) -> Option<(String, Client)> {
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
            "drm-driver" if device.is_none() => device = Some(value),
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
    Some((format!("{}:{}", device?, id?), client))
}

impl Clients {
    pub(super) fn sample(&mut self, seconds: f64) -> Gpu {
        let clients = fs::read_dir("/proc/self/fdinfo")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = fs::read_link(std::path::Path::new("/proc/self/fd").join(e.file_name()))
                    .ok()?;
                path.starts_with("/dev/dri")
                    .then(|| parse(&fs::read_to_string(e.path()).ok()?))?
            })
            .collect();
        self.update(clients, seconds)
    }
    fn update(&mut self, clients: HashMap<String, Client>, seconds: f64) -> Gpu {
        let mut totals = HashMap::new();
        let mut bytes = None;
        for (key, client) in &clients {
            if let Some(n) = client.resident {
                bytes = Some(bytes.unwrap_or(0u64).saturating_add(n));
            }
            if let Some(old) = self.0.get(key) {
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
        self.0 = clients;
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
        let sample = |n| {
            (0..2).filter_map(move |_|parse(&format!("drm-driver: xe\ndrm-client-id: 3\ndrm-resident-vram0: 12 KiB\ndrm-engine-render: {n} ns"))).collect()
        };
        let first = drm.update(sample(0), 1.);
        assert_eq!(first.process_bytes, Some(12288));
        assert!(first.process_percent.is_none());
        assert_eq!(drm.update(sample(500000000), 2.).process_percent, Some(25.));
        assert!(drm.update(sample(1), 1.).process_percent.is_none());
        assert!(parse("pos: 0").is_none());
    }
}
