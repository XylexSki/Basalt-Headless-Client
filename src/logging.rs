//! Log capture: everything logged with `tracing` is kept in memory for the
//! Logs page, and optionally also printed to stderr.

use std::{
    collections::VecDeque,
    fmt::Write as _,
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

use parking_lot::Mutex;
use tracing::{Level, field::Field};
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};

const MAX_LINES: usize = 3000;

#[derive(Clone, Debug)]
pub struct LogLine {
    pub time: String,
    pub level: Level,
    pub target: String,
    pub message: String,
}

#[derive(Default)]
pub struct LogBuffer {
    lines: Mutex<VecDeque<LogLine>>,
    rev: AtomicU64,
}

impl LogBuffer {
    pub fn push(&self, line: LogLine) {
        let mut lines = self.lines.lock();
        lines.push_back(line);
        while lines.len() > MAX_LINES {
            lines.pop_front();
        }
        self.rev.fetch_add(1, Ordering::Release);
    }

    pub fn with_lines<R>(&self, f: impl FnOnce(&VecDeque<LogLine>) -> R) -> R {
        f(&self.lines.lock())
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
    }

    pub fn clear(&self) {
        self.lines.lock().clear();
        self.rev.fetch_add(1, Ordering::Release);
    }
}

pub static LOGS: LazyLock<LogBuffer> = LazyLock::new(LogBuffer::default);

struct BufferLayer;

#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: String,
}

impl tracing::field::Visit for MessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for BufferLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let meta = event.metadata();
        LOGS.push(LogLine {
            time: crate::util::clock_now(),
            level: *meta.level(),
            target: meta.target().to_owned(),
            message: format!("{}{}", visitor.message, visitor.fields),
        });
    }
}

const DEFAULT_FILTER: &str = "info,azalea=warn,azalea::pathfinder=error,azalea_client=warn,azalea_protocol=warn,\
    azalea_world=warn,azalea_physics=warn,azalea_entity=warn,azalea_core::registry_holder=off,bevy_ecs=error,\
    bevy_app=warn,hickory_proto=warn,hickory_resolver=warn,rustls=warn,eframe=warn,egui_glow=warn,winit=warn,\
    reqwest=warn,hyper_util=warn";

/// Install the global logger. Safe to call once.
pub fn init(to_stderr: bool, verbose: bool) {
    init_inner(to_stderr, verbose, false);
}

/// Like [`init`], but only warnings and errors go to stderr (used by the CLI
/// for one-shot commands so their output stays clean).
pub fn init_quiet(verbose: bool) {
    init_inner(true, verbose, true);
}

fn init_inner(to_stderr: bool, verbose: bool, quiet: bool) {
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|f| EnvFilter::try_new(f).ok())
        .unwrap_or_else(|| {
            if verbose {
                EnvFilter::new(
                    "debug,bevy_ecs=warn,naga=warn,wgpu=warn,winit=warn,egui_glow=warn,eframe=info",
                )
            } else if quiet {
                EnvFilter::new(
                    "warn,bevy_ecs=error,azalea::pathfinder=error,azalea_core::registry_holder=off",
                )
            } else {
                EnvFilter::new(DEFAULT_FILTER)
            }
        });
    let stderr_layer = to_stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .with_target(false)
            .compact()
    });
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(BufferLayer)
        .with(stderr_layer)
        .try_init();

    // Panics in background tasks would otherwise be invisible in the GUI.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        tracing::error!("internal error (panic){location}: {payload}");
        if to_stderr {
            default_hook(info);
        }
    }));
}
