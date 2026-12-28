use std::fmt::{self, Write as _};

use tracing::field::{Field, Visit};

#[cfg(windows)]
use mistlog_core::constants::ADDON_NAME;
#[cfg(windows)]
use nexus::log::{LogLevel, log as nexus_log};
#[cfg(windows)]
use tracing::{Event, Level, Subscriber};
#[cfg(windows)]
use tracing_subscriber::EnvFilter;
#[cfg(windows)]
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
#[cfg(windows)]
use tracing_subscriber::util::SubscriberInitExt;

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
struct NexusFieldVisitor {
    message: String,
    fields: String,
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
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

#[cfg(windows)]
struct NexusLogLayer;

#[cfg(windows)]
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
#[cfg(windows)]
pub fn init_nexus_tracing() {
    let default_directive = if cfg!(debug_assertions) {
        "mistlog_core=debug,mistlog=debug,info"
    } else {
        "mistlog_core=info,mistlog=info,warn"
    };
    let filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(default_directive))
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(NexusLogLayer)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::NexusFieldVisitor;

    #[test]
    fn sanitizes_nul_bytes_across_target_message_and_fields() {
        let mut visitor = NexusFieldVisitor::new();
        visitor.message.push_str("hello\0world");
        visitor.push_field("path", &"a\0b");
        visitor.fields.push_str(" raw\0nul");

        let rendered = visitor.into_sanitized_message("mistlog\0core");
        assert!(!rendered.contains('\0'));
        assert_eq!(
            rendered,
            "[mistlog core] hello world path=\"a\\0b\" raw nul"
        );
    }

    #[test]
    fn formats_message_with_and_without_fields_or_target() {
        let mut visitor = NexusFieldVisitor::new();
        visitor.message.push_str("loaded");
        assert_eq!(
            visitor.into_sanitized_message("mistlog"),
            "[mistlog] loaded"
        );

        let mut fields_only = NexusFieldVisitor::new();
        fields_only.push_field("count", &42);
        assert_eq!(fields_only.into_sanitized_message(""), "count=42");
    }
}
