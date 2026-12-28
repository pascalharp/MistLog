use std::fmt::{self, Write as _};

use mistlog_core::constants::ADDON_NAME;
use nexus::log::{LogLevel, log as nexus_log};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;

struct NexusFieldVisitor {
    message: String,
    fields: String,
}

impl NexusFieldVisitor {
    fn new() -> Self {
        Self {
            message: String::new(),
            fields: String::new(),
        }
    }

    fn push_field(&mut self, name: &str, value: &dyn fmt::Debug) {
        if !self.fields.is_empty() {
            self.fields.push(' ');
        }
        let _ = write!(self.fields, "{name}={value:?}");
    }

    fn into_sanitized_message(self, target: &str) -> String {
        let mut combined = String::new();
        if !target.is_empty() {
            let _ = write!(combined, "[{target}] ");
        }
        if !self.message.is_empty() {
            combined.push_str(&self.message);
        }
        if !self.fields.is_empty() {
            if !self.message.is_empty() {
                combined.push(' ');
            }
            combined.push_str(&self.fields);
        }
        if combined.contains('\0') {
            combined.replace('\0', " ")
        } else {
            combined
        }
    }
}

impl Visit for NexusFieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            self.push_field(field.name(), &value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            self.push_field(field.name(), value);
        }
    }
}

struct NexusLogLayer;

impl<S: Subscriber> Layer<S> for NexusLogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let level = match *metadata.level() {
            Level::ERROR => LogLevel::Critical,
            Level::WARN => LogLevel::Warning,
            Level::INFO => LogLevel::Info,
            Level::DEBUG => LogLevel::Debug,
            Level::TRACE => LogLevel::Trace,
        };

        let mut visitor = NexusFieldVisitor::new();
        event.record(&mut visitor);
        let msg = visitor.into_sanitized_message(metadata.target());
        nexus_log(level, ADDON_NAME, msg);
    }
}

/// Initializes a global `tracing` subscriber forwarding logs to Raidcore Nexus.
/// Safe to call across hot-reloads: subsequent calls are ignored without panicking.
pub fn init_nexus_tracing() {
    let filter = EnvFilter::try_new("mistlog_core=debug,mistlog_addon=debug,info")
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(NexusLogLayer)
        .try_init();
}
