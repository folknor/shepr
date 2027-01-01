//! One window per process. Observe draws without scheduling animation frames.
use crate::{Desktop, terminal};
use gpui::{
    Context, Div, Window, div,
    journal::{
        ForegroundEvent, ForegroundJournalCollector,
        ForegroundJournalEntry::{Boundary, Event},
        IntervalBoundary,
    },
    prelude::*,
    px, rgb, rgba,
};
use shepr_platform::meters::{Gpu, Process, Sampler};
use std::{
    collections::VecDeque,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Meters {
    running: Option<Running>,
    sample: Option<String>,
}

struct Running {
    _stop: mpsc::Sender<()>,
    _updates: gpui::Task<()>,
}

#[derive(Default)]
struct Times {
    recent: VecDeque<(Instant, Duration)>,
}
impl Times {
    fn record(&mut self, now: Instant, duration: Duration) {
        self.recent.push_back((now, duration));
    }
    fn report(&mut self, now: Instant) -> String {
        while self
            .recent
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) >= crate::limits::METER_HISTORY)
        {
            self.recent.pop_front();
        }
        let Some((_, last)) = self.recent.back() else {
            return "unavailable".into();
        };
        let worst = self
            .recent
            .iter()
            .map(|(_, d)| *d)
            .max()
            .unwrap_or_default();
        format!(
            "{:.2} / {:.2} ms",
            last.as_secs_f64() * 1000.,
            worst.as_secs_f64() * 1000.
        )
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".into(), |n| format!("{n:.1}%"))
}
fn memory(value: Option<u64>) -> String {
    value.map_or_else(|| "n/a".into(), |n| format!("{} MiB", n >> 20))
}
fn process(p: &Process) -> String {
    format!("{}  RSS {}", percent(p.percent), memory(p.resident))
}
fn graphics(g: &Gpu) -> String {
    let usage = match (g.process_percent, g.card_percent) {
        (Some(n), _) => format!("window {n:.0}%"),
        (_, Some(n)) => format!("card {n}%"),
        _ => "unavailable".into(),
    };
    let bytes = match (g.process_bytes, g.card_bytes) {
        (Some(n), _) => format!("window {}", memory(Some(n))),
        (_, Some(n)) => format!("card {}", memory(Some(n))),
        _ => "n/a".into(),
    };
    let note = match (g.nvml_missing_symbol, g.nvml_too_many_rows) {
        (true, true) => "\nNVML missing symbol, too many rows",
        (true, false) => "\nNVML missing symbol",
        (false, true) => "\nNVML too many rows",
        (false, false) => "",
    };
    format!("GPU {usage}  VRAM {bytes}{note}")
}

fn observe(
    adapter: &str,
    stop: &mpsc::Receiver<()>,
    send: &tokio::sync::watch::Sender<String>,
    mut frames: ForegroundJournalCollector,
) {
    let paths = shepr_paths::AppPaths::resolve_for_client().ok().flatten();
    let socket = paths.as_ref().map(|p| p.server_address().socket());
    let mut sampler = Sampler::new(adapter);
    let mut draw = Times::default();
    let mut submit = Times::default();
    let mut last = Instant::now();
    sampler.sample(socket, Instant::now());
    while matches!(
        stop.recv_timeout(crate::limits::METER_INTERVAL),
        Err(mpsc::RecvTimeoutError::Timeout)
    ) {
        let (gui, server, gpu) = sampler.sample(socket, Instant::now());
        let now = Instant::now();
        let mut count = 0;
        let batch = frames.collect_unseen();
        for event in batch.entries {
            match event {
                Event(ForegroundEvent::Draw(t)) => {
                    draw.record(t.draw_end, t.draw_duration());
                    count += 1;
                }
                // Present events alone are replays. New submissions close
                // the journal interval with the associated draw.
                Boundary(IntervalBoundary::Presented(frame)) => {
                    let t = frame.presentation;
                    submit.record(t.present_end, t.present_duration());
                }
                _ => {}
            }
        }
        let fps = if batch.lost == 0 {
            format!(
                "{:.1}",
                f64::from(count) / now.duration_since(last).as_secs_f64()
            )
        } else {
            "n/a".into()
        };
        last = now;
        let report = format!(
            "{fps} FPS   last / worst 5s\nDraw    {}\nSubmit  {}\nWindow CPU {}\nServer CPU {}\n{}\n{adapter}",
            draw.report(now),
            submit.report(now),
            process(&gui),
            process(&server),
            graphics(&gpu)
        );
        if send.send(report).is_err() {
            break;
        }
    }
}

impl Meters {
    fn start(&mut self, window: &Window, cx: &Context<'_, Desktop>) {
        // GPUI exposes the renderer name, driver strings and software flag,
        // but no PCI address. Only GPUI can identify which identical card it
        // chose. An open DRM fd can also belong to a different device.
        let adapter = window
            .gpu_specs()
            .map_or_else(|| "Unknown adapter".into(), |g| g.device_name);
        let (stop, recv) = mpsc::channel();
        let (send, mut data) = tokio::sync::watch::channel(String::new());
        let frames = cx.foreground_journal().collector();
        if let Err(e) = std::thread::Builder::new()
            .name("meters".into())
            .spawn(move || observe(&adapter, &recv, &send, frames))
        {
            self.sample = Some(format!("Meters unavailable: {e}"));
        }
        let updates = cx.spawn(async move |this, cx| {
            while data.changed().await.is_ok() {
                let sample = data.borrow_and_update().clone();
                if this
                    .update(cx, |d, cx| {
                        if let Some(m) = &mut d.meters {
                            m.sample = Some(sample);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.running = Some(Running {
            _stop: stop,
            _updates: updates,
        });
    }
}

impl Desktop {
    pub(super) fn toggle_meters(&mut self, cx: &mut Context<'_, Self>) {
        self.meters = self.meters.is_none().then(Meters::default);
        self.settings.writer.save(
            crate::preferences::Key::Meters,
            self.meters.is_some().to_string(),
        );
        cx.notify();
    }
    pub(super) fn figures(&self) -> Option<String> {
        let report = self.meters.as_ref()?.sample.as_ref()?;
        Some(format!("{}   {report}", self.settings.mode()))
    }
    pub(super) fn with_meters(
        &mut self,
        root: Div,
        height: gpui::Pixels,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Div {
        let Some(m) = &mut self.meters else {
            return root;
        };
        if m.running.is_none() {
            m.start(window, cx);
        }
        // Settings cover the right side. Stay visible beside them, so that a
        // change there can be judged at once.
        let settings = self.settings.open;
        if !self.voice.idle()
            || (self.master.open && !settings && height < px(170.) + self.settings.ui(200.))
        {
            return root;
        }
        let text = self.figures().unwrap_or_else(|| "Sampling...".into());
        root.child(
            div()
                .absolute()
                .top(px(5.))
                .when(settings, |d| d.left(px(6.)))
                .when(!settings, |d| d.right(px(6.)))
                .rounded_md()
                .bg(rgba(0x0b1625ee))
                .font_family(terminal::FAMILY)
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(0xc7dae9))
                .px_2()
                .py_1()
                .max_w_full()
                .children(text.lines().enumerate().map(|(i, line)| {
                    div()
                        .truncate()
                        .when(i == 0, |d| d.text_color(rgb(0x85e2cb)))
                        .child(line.to_owned())
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn last_and_peak_expire() {
        let mut times = Times::default();
        let now = Instant::now();
        times.record(now, Duration::from_millis(8));
        times.record(now + Duration::from_secs(1), Duration::from_millis(3));
        assert_eq!(times.report(now + Duration::from_secs(2)), "3.00 / 8.00 ms");
        assert_eq!(times.report(now + Duration::from_secs(5)), "3.00 / 3.00 ms");
        assert_eq!(times.report(now + Duration::from_secs(6)), "unavailable");
    }
    #[test]
    fn gpu_scope_is_independent() {
        let mut g = Gpu::default();
        assert!(graphics(&g).contains("unavailable"));
        g.card_percent = Some(45);
        g.process_bytes = Some(9 << 20);
        assert_eq!(graphics(&g), "GPU card 45%  VRAM window 9 MiB");
        g.process_percent = Some(0.);
        assert_eq!(graphics(&g), "GPU window 0%  VRAM window 9 MiB");
        g.nvml_missing_symbol = true;
        assert!(graphics(&g).ends_with("NVML missing symbol"));
        g.nvml_too_many_rows = true;
        assert!(graphics(&g).ends_with("NVML missing symbol, too many rows"));
    }
}
