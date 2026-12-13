use std::fmt;
use std::io::{self, Write};
use std::sync::Arc;

use tracing_subscriber::fmt::format::{FmtSpan, Writer};
use tracing_subscriber::fmt::{format, FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{reload, EnvFilter, Registry};

use crate::logging::capture::LogCapture;

// tracing-subscriber formats into a reusable thread-local String before
// MakeWriter sees the event. Bound both output layers at that earlier point.
struct EventFormat(usize);

struct EventWriter<'a> {
    output: Writer<'a>,
    remaining: usize,
    truncated: bool,
}

impl fmt::Write for EventWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.truncated {
            return Err(fmt::Error);
        }
        let mut end = self.remaining.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.remaining -= end;
        self.output.write_str(&text[..end])?;
        if end < text.len() {
            // Stop formatting the rest of a large message, including the
            // subscriber's per-character escaping pass.
            self.truncated = true;
            return Err(fmt::Error);
        }
        Ok(())
    }
}

impl<S, N> FormatEvent<S, N> for EventFormat
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> fmt::Result {
        if self.0 == usize::MAX {
            return format().format_event(ctx, writer, event);
        }
        const SUFFIX: &str = " ... [event truncated]\n";
        let formatter = format().with_ansi(writer.has_ansi_escapes());
        let mut bounded = EventWriter {
            output: writer,
            remaining: self.0 - SUFFIX.len(),
            truncated: false,
        };
        let result = formatter.format_event(ctx, Writer::new(&mut bounded), event);
        if bounded.truncated {
            bounded.output.write_str(SUFFIX)
        } else {
            result
        }
    }
}

struct CaptureWriter {
    capture: Arc<LogCapture>,
    buffer: Vec<u8>,
}

impl CaptureWriter {
    fn new(capture: Arc<LogCapture>) -> Self {
        Self {
            capture,
            buffer: Vec::new(),
        }
    }

    fn flush_line(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        self.capture
            .push_str(&String::from_utf8_lossy(&self.buffer));
        self.buffer.clear();
    }
}

impl Drop for CaptureWriter {
    fn drop(&mut self) {
        self.flush_line();
    }
}

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let limit = self.capture.line_limit();
        for chunk in buf.split_inclusive(|byte| *byte == b'\n') {
            let complete = chunk.strip_suffix(b"\n");
            let bytes = complete.unwrap_or(chunk);
            let len = bytes.len().min(limit - self.buffer.len());
            if complete.is_some() && self.buffer.is_empty() {
                self.capture
                    .push_str(&String::from_utf8_lossy(&bytes[..len]));
                continue;
            }
            self.buffer.extend_from_slice(&bytes[..len]);
            if complete.is_some() {
                self.flush_line();
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_line();
        Ok(())
    }
}

struct CaptureMakeWriter {
    capture: Arc<LogCapture>,
}

impl<'a> MakeWriter<'a> for CaptureMakeWriter {
    type Writer = CaptureWriter;

    fn make_writer(&'a self) -> Self::Writer {
        CaptureWriter::new(self.capture.clone())
    }
}

pub fn reload_log_level(level: &str) {
    if let Some(handle) = FILTER_HANDLE.get() {
        reload_filter(handle, level);
    }
}

static FILTER_HANDLE: std::sync::OnceLock<reload::Handle<EnvFilter, Registry>> =
    std::sync::OnceLock::new();

pub fn init_tracing(log_level: &str, capture: Arc<LogCapture>) {
    let filter = build_filter(log_level);
    let (filter_layer, filter_handle) = reload::Layer::new(filter);
    let _ = FILTER_HANDLE.set(filter_handle);

    Registry::default()
        .with(filter_layer)
        .with(
            tracing_subscriber::fmt::layer()
                .with_span_events(FmtSpan::NONE)
                .event_format(EventFormat(capture.line_limit())),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_span_events(FmtSpan::NONE)
                .event_format(EventFormat(capture.line_limit()))
                .with_writer(CaptureMakeWriter { capture }),
        )
        .init();
}

pub fn build_filter(log_level: &str) -> EnvFilter {
    if let Ok(directives) = std::env::var("RUST_LOG") {
        if let Ok(filter) = EnvFilter::try_new(with_dependency_noise_floor(&directives)) {
            return filter;
        }
    }
    EnvFilter::try_new(default_filter_directives(log_level))
        .unwrap_or_else(|_| EnvFilter::new(default_filter_directives("info")))
}

fn default_filter_directives(log_level: &str) -> String {
    let level = log_level.trim().to_ascii_lowercase();
    with_dependency_noise_floor(&level)
}

fn with_dependency_noise_floor(directives: &str) -> String {
    let directives = directives.trim();
    if explicitly_configures_russh(directives) {
        return directives.to_string();
    }
    if directives.is_empty() {
        "russh::client=warn".to_string()
    } else {
        format!("{directives},russh::client=warn")
    }
}

fn explicitly_configures_russh(directives: &str) -> bool {
    directives.split(',').any(|directive| {
        let selector = directive
            .trim()
            .split(['[', '{', '='])
            .next()
            .unwrap_or_default()
            .trim();
        selector == "russh" || selector.starts_with("russh::")
    })
}

pub fn reload_filter(handle: &reload::Handle<EnvFilter, Registry>, level: &str) {
    let _ = handle.modify(|filter| {
        *filter = build_filter(level);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_writer_records_each_formatted_line() {
        let capture = Arc::new(LogCapture::new(2));
        let mut writer = CaptureWriter::new(capture.clone());
        writer.write_all(b"first line\nsecond line\n").unwrap();
        assert_eq!(capture.tail_lines(2), vec!["first line", "second line"]);
    }

    #[test]
    fn edge_writer_discards_excess_until_the_next_newline() {
        let capture = Arc::new(LogCapture::with_profile(2, true));
        let mut writer = CaptureWriter::new(capture.clone());
        for _ in 0..256 {
            writer.write_all("测试".repeat(100).as_bytes()).unwrap();
        }
        assert_eq!(writer.buffer.len(), capture.line_limit());
        writer.write_all(b"\nsecond line\n").unwrap();
        let lines = capture.tail_lines(2);
        assert!(lines[0].len() < capture.line_limit());
        assert!(!lines[0].contains('\u{fffd}'));
        assert!(lines[0].ends_with("[persistent log line truncated]"));
        assert_eq!(lines[1], "second line");
    }

    #[test]
    fn edge_formatter_bounds_the_event_before_the_capture_writer() {
        let capture = Arc::new(LogCapture::with_profile(2, true));
        let subscriber = Registry::default().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .event_format(EventFormat(capture.line_limit()))
                .with_writer(CaptureMakeWriter {
                    capture: capture.clone(),
                }),
        );
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("large event {}", "测".repeat(100_000));
            tracing::info!("next event");
        });
        let lines = capture.tail_lines(2);
        assert!(lines[0].contains("large event 测"));
        assert!(lines[0].ends_with("[event truncated]"));
        assert!(lines[0].len() < capture.line_limit());
        assert!(lines[1].ends_with("next event"));
    }

    #[test]
    fn capture_layer_preserves_the_process_log_format_without_ansi() {
        let capture = Arc::new(LogCapture::new(2));
        let subscriber = Registry::default().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_span_events(FmtSpan::NONE)
                .event_format(EventFormat(capture.line_limit()))
                .with_writer(CaptureMakeWriter {
                    capture: capture.clone(),
                }),
        );

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(answer = 42, "formatter output");
        });

        let raw_line = capture.tail_lines(1).pop().unwrap();
        assert!(raw_line.contains(" INFO "));
        assert!(raw_line.contains("formatter output"));
        assert!(raw_line.contains("answer=42"));
        assert!(raw_line.contains("tokenswitch_client::logging::init::tests"));
        assert!(!raw_line.contains('\u{1b}'));
    }

    #[test]
    fn info_defaults_suppress_periodic_russh_rekey_noise() {
        assert_eq!(default_filter_directives("info"), "info,russh::client=warn");
        assert_eq!(
            default_filter_directives("debug"),
            "debug,russh::client=warn"
        );
        assert_eq!(
            with_dependency_noise_floor("info,tokenswitch_client=debug"),
            "info,tokenswitch_client=debug,russh::client=warn"
        );
        assert_eq!(
            with_dependency_noise_floor("info,russh::client=trace"),
            "info,russh::client=trace"
        );
        assert_eq!(
            with_dependency_noise_floor("info,russh=debug"),
            "info,russh=debug"
        );
    }
}
