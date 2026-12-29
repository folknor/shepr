pub(crate) mod client_commands;
pub(crate) mod client_transport;
pub(crate) mod clients;
pub(crate) mod committed_baseline;
pub(crate) mod outbox;
pub(crate) use clients::ClientId;
pub(crate) mod headless;
pub(crate) mod pane_input;
mod pane_surface;
pub(crate) mod render_stream;

#[cfg(test)]
mod netside_tests;

#[cfg(test)]
pub(crate) mod log_capture {
    use std::sync::{Arc, Mutex};
    use tracing::span::{Attributes, Id, Record};

    #[derive(Default)]
    struct Fields(String);

    impl tracing::field::Visit for Fields {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }

    pub(crate) struct Capture(pub(crate) Arc<Mutex<Vec<String>>>);

    impl tracing::Subscriber for Capture {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0.lock().expect("capture").push(fields.0);
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }
}
