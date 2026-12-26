use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use camino::Utf8Path;
use lintpile_core::{Severity, TelemetryConfig};
use serde::{Deserialize, Serialize};
use tracing_chrome::{ChromeLayerBuilder, FlushGuard};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// Per-file timing entry surfaced in `--stats` and JSONL telemetry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileTiming {
    pub path: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Enforcement {
    #[default]
    Unevaluated,
    Pass,
    Block,
    Shadow,
}

/// Mutually exclusive reasons source files lacked usable text. Over-limit counts include graph companions.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SourceCoverage {
    pub over_limit: usize,
    #[serde(default)]
    pub binary: usize,
    #[serde(default)]
    pub invalid_utf8: usize,
    pub max_text_read_bytes: u64,
}

impl SourceCoverage {
    pub fn incomplete(self) -> bool {
        self.over_limit != 0 || self.binary != 0 || self.invalid_utf8 != 0
    }
}

/// Structured performance and findings metrics captured for each lintpile run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunMetrics {
    #[serde(default)]
    pub source_coverage: SourceCoverage,
    #[serde(default)]
    pub enforcement: Enforcement,
    pub timestamp_unix_secs: u64,
    pub files_scanned: usize,
    pub files_skipped_binary: usize,
    pub files_skipped_large: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub bytes_read: u64,
    pub diagnostics_total: usize,
    pub diagnostics_suppressed: usize,
    pub diagnostics_baselined: usize,
    pub diagnostics_by_severity: BTreeMap<String, usize>,
    pub diagnostics_by_rule: BTreeMap<String, usize>,
    pub fixes_applied: usize,
    pub fix_passes_total: usize,
    pub total_duration_ms: u64,
    pub linter_durations_ms: BTreeMap<String, u64>,
    pub slowest_files: Vec<FileTiming>,
}

impl RunMetrics {
    pub fn new_now() -> Self {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            timestamp_unix_secs: ts,
            ..Self::default()
        }
    }

    pub fn record_diagnostic(&mut self, rule_id: &str, severity: Severity) {
        *self
            .diagnostics_by_severity
            .entry(severity.as_str().to_string())
            .or_insert(0) += 1;
        *self
            .diagnostics_by_rule
            .entry(rule_id.to_string())
            .or_insert(0) += 1;
    }

    pub fn record_linter_duration(&mut self, linter: &str, duration: Duration) {
        let ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        *self
            .linter_durations_ms
            .entry(linter.to_string())
            .or_insert(0) += ms;
    }

    pub fn set_total_duration(&mut self, duration: Duration) {
        self.total_duration_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    }

    /// Appends this run's metrics as one JSON line to `path`.
    pub fn write_jsonl(&self, path: &Utf8Path) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("failed to open telemetry sink `{path}`"))?;
        let line = serde_json::to_string(self)?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    /// Persists metrics if telemetry is enabled and a sink path is configured.
    pub fn flush_if_enabled(&self, cfg: &TelemetryConfig) -> Result<()> {
        if !cfg.enabled {
            return Ok(());
        }
        if let Some(path) = &cfg.jsonl_path {
            self.write_jsonl(path)?;
        }
        Ok(())
    }
}

/// Guard that flushes any active Chrome/Perfetto performance trace on drop.
pub struct TelemetryGuard {
    _chrome_guard: Option<FlushGuard>,
}

/// Initializes structured tracing output and optional Chrome/Perfetto performance trace export.
///
/// When `trace_perf_path` is `Some`, a `tracing-chrome` JSON trace is written that can be opened
/// directly in `https://ui.perfetto.dev` or `chrome://tracing` to inspect multi-threaded spans.
pub fn init_tracing(verbose: bool, trace_perf_path: Option<&Utf8Path>) -> Result<TelemetryGuard> {
    let default_level = if trace_perf_path.is_some() {
        "info"
    } else if verbose {
        "debug"
    } else {
        "warn"
    };
    let filter = EnvFilter::try_from_env("LINTPILE_LOG")
        .or_else(|_| EnvFilter::try_from_env("RUST_LOG"))
        .unwrap_or_else(|_| EnvFilter::new(default_level));

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false);

    if let Some(path) = trace_perf_path {
        if let Some(parent) = path.parent() {
            if !parent.as_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let (chrome_layer, guard) = ChromeLayerBuilder::new()
            .file(path.as_std_path())
            .include_args(true)
            .build();
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(fmt_layer)
            .with(chrome_layer)
            .try_init();
        return Ok(TelemetryGuard {
            _chrome_guard: Some(guard),
        });
    }

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(fmt_layer)
        .try_init();
    Ok(TelemetryGuard {
        _chrome_guard: None,
    })
}
