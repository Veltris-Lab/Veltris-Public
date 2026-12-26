//! Structured, level-based logging for the Veltris binaries.
//!
//! A tiny dependency-free logger: four levels (error/warn/info/debug), a console
//! sink that honors the configured level, an optional size-capped log file, and
//! **secret redaction** so a private key can never end up in a log line. It is a
//! process-global singleton configured once at startup via [`init`].
//!
//! This is operational tooling only — it does not touch consensus, hashing,
//! validation, or the wire protocol.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Log verbosity. `Error` is the least verbose; `Debug` the most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl LogLevel {
    /// Parse a level name (case-insensitive).
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "error" => Ok(LogLevel::Error),
            "warn" | "warning" => Ok(LogLevel::Warn),
            "info" => Ok(LogLevel::Info),
            "debug" => Ok(LogLevel::Debug),
            other => Err(format!(
                "unknown log level '{other}' (error|warn|info|debug)"
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
            LogLevel::Debug => "DEBUG",
        }
    }
}

struct LoggerState {
    level: LogLevel,
    file_path: Option<PathBuf>,
    /// Bytes written to the current log file (for the size cap).
    written: u64,
    /// Cap in bytes; when exceeded the file is rotated to `<file>.1`.
    max_bytes: u64,
}

fn logger() -> &'static Mutex<LoggerState> {
    static LOGGER: OnceLock<Mutex<LoggerState>> = OnceLock::new();
    LOGGER.get_or_init(|| {
        Mutex::new(LoggerState {
            level: LogLevel::Info,
            file_path: None,
            written: 0,
            max_bytes: DEFAULT_MAX_LOG_BYTES,
        })
    })
}

/// Default log-file cap: 10 MiB before rotation.
pub const DEFAULT_MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

/// Configure the global logger. Safe to call once at startup; later calls just
/// update the settings. If `file` is given it is created/truncated fresh.
pub fn init(level: LogLevel, file: Option<PathBuf>, max_bytes: u64) -> Result<(), String> {
    let mut st = logger().lock().unwrap();
    st.level = level;
    st.max_bytes = max_bytes.max(1024);
    st.written = 0;
    st.file_path = None;
    if let Some(path) = file {
        // Start a fresh file so a restart does not grow it unbounded.
        std::fs::write(&path, b"")
            .map_err(|e| format!("cannot open log file {}: {e}", path.display()))?;
        st.file_path = Some(path);
    }
    Ok(())
}

/// The configured level (defaults to `Info` before [`init`]).
pub fn level() -> LogLevel {
    logger().lock().unwrap().level
}

/// Redact anything that looks like a private key or secret so it never reaches a
/// log sink. Masks the value of `private_key`, `pk_b64`, `secret`, and
/// `private key` fields (JSON or `key=value` form). Public data (addresses,
/// public keys) is left intact.
pub fn redact(msg: &str) -> String {
    let mut out = msg.to_string();
    for marker in ["private_key", "pk_b64", "private key", "secret"] {
        out = redact_after(&out, marker);
    }
    out
}

/// Replace the token/quoted-value that follows `marker` with `[REDACTED]`.
fn redact_after(s: &str, marker: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut result = String::with_capacity(s.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(marker) {
        let start = cursor + rel;
        // Copy up to and including the marker.
        result.push_str(&s[cursor..start + marker.len()]);
        let rest = &s[start + marker.len()..];
        // Skip separators: quotes, colon, equals, spaces.
        let mut i = 0;
        let bytes = rest.as_bytes();
        while i < bytes.len() && matches!(bytes[i], b'"' | b':' | b'=' | b' ' | b'\'') {
            result.push(bytes[i] as char);
            i += 1;
        }
        // Consume the value token (until a quote, comma, brace, or whitespace).
        let mut j = i;
        while j < bytes.len() && !matches!(bytes[j], b'"' | b',' | b'}' | b' ' | b'\n' | b'\'') {
            j += 1;
        }
        if j > i {
            result.push_str("[REDACTED]");
        }
        result.push_str(&rest[j..].chars().next().map(|_| "").unwrap_or(""));
        cursor = start + marker.len() + j;
        // Guard against non-advancing loops.
        if cursor <= start {
            break;
        }
    }
    result.push_str(&s[cursor.min(s.len())..]);
    result
}

/// Emit a message at `lvl` if the configured level permits it. Console output is
/// concise (`LEVEL  message`); the optional file gets a timestamped line.
pub fn log(lvl: LogLevel, msg: &str) {
    let safe = redact(msg);
    let mut st = logger().lock().unwrap();
    if lvl > st.level {
        return;
    }
    // Console: errors/warnings to stderr, the rest to stdout.
    let line = format!("{:<5} {}", lvl.label(), safe);
    if lvl <= LogLevel::Warn {
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
    // File sink with a size cap + single rotation.
    if let Some(path) = st.file_path.clone() {
        let entry = format!("{} {:<5} {}\n", now_stamp(), lvl.label(), safe);
        let bytes = entry.len() as u64;
        if st.written + bytes > st.max_bytes {
            let rotated = path.with_extension("1");
            let _ = std::fs::rename(&path, &rotated);
            let _ = std::fs::write(&path, b"");
            st.written = 0;
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            if f.write_all(entry.as_bytes()).is_ok() {
                st.written += bytes;
            }
        }
    }
}

pub fn error(msg: &str) {
    log(LogLevel::Error, msg);
}
pub fn warn(msg: &str) {
    log(LogLevel::Warn, msg);
}
pub fn info(msg: &str) {
    log(LogLevel::Info, msg);
}
pub fn debug(msg: &str) {
    log(LogLevel::Debug, msg);
}

/// A human-readable UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) for log-file lines.
/// Computed from Unix seconds with no external date crate, so a reader can tell
/// when a line was written without decoding an epoch.
fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

/// Format Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (UTC). Pure, so it is unit
/// testable and shared by every log-file line.
///
/// Public so the binaries can use it instead of writing the calendar
/// arithmetic again. `explorer.rs` already contains a second copy of the same
/// Hinnant algorithm with a different output format; a third would have been
/// the one that disagreed. The tests below cover the epoch, a known date, a
/// time of day and a leap day.
pub fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Howard Hinnant's days-from-civil inverse (public-domain algorithm): days
/// since the Unix epoch -> (year, month, day) in the proleptic Gregorian
/// calendar. Dependency-free.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_parsing_and_ordering() {
        assert_eq!(LogLevel::parse("ERROR").unwrap(), LogLevel::Error);
        assert_eq!(LogLevel::parse("Warn").unwrap(), LogLevel::Warn);
        assert_eq!(LogLevel::parse("info").unwrap(), LogLevel::Info);
        assert_eq!(LogLevel::parse("debug").unwrap(), LogLevel::Debug);
        assert!(LogLevel::parse("bogus").is_err());
        // Debug is the most verbose (highest), Error the least.
        assert!(LogLevel::Debug > LogLevel::Info);
        assert!(LogLevel::Error < LogLevel::Warn);
    }

    #[test]
    fn redaction_masks_private_key_but_keeps_address() {
        let wallet_json = r#"{"private_key":"aabbccddeeff00112233445566778899","address":"deadbeefcafe","pk_b64":"QUJDREVGRw=="}"#;
        let red = redact(wallet_json);
        assert!(
            !red.contains("aabbccddeeff00112233445566778899"),
            "private key must be gone: {red}"
        );
        assert!(!red.contains("QUJDREVGRw=="), "pk_b64 must be gone: {red}");
        assert!(
            red.contains("deadbeefcafe"),
            "address must be preserved: {red}"
        );
        assert!(red.contains("[REDACTED]"));
    }

    #[test]
    fn redaction_handles_key_value_and_spaced_forms() {
        assert!(!redact("private key = 0123456789abcdef").contains("0123456789abcdef"));
        assert!(redact("secret: hunter2 rest").contains("[REDACTED]"));
        // A message with no secrets is unchanged.
        assert_eq!(redact("height 42 tip abc123"), "height 42 tip abc123");
    }

    #[test]
    fn utc_timestamp_is_readable_and_correct() {
        // Epoch itself.
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        // A known instant: 2026-07-17T00:00:00Z = 20_651 days since the epoch.
        assert_eq!(format_utc(20_651 * 86_400), "2026-07-17T00:00:00Z");
        // Time-of-day components.
        assert_eq!(
            format_utc(20_651 * 86_400 + 13 * 3600 + 5 * 60 + 9),
            "2026-07-17T13:05:09Z"
        );
        // A leap day is handled by the civil-calendar math.
        assert_eq!(format_utc(1_582_934_400), "2020-02-29T00:00:00Z");
    }

    #[test]
    fn log_file_is_written_and_capped() {
        let dir = std::env::temp_dir().join(format!("vltr_log_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("node.log");
        init(LogLevel::Info, Some(path.clone()), 2048).unwrap();
        for i in 0..500 {
            info(&format!(
                "line {i} some padding text to grow the file quickly"
            ));
        }
        // The active file stays under the cap (older content rotated to .1).
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        assert!(size <= 2048, "active log file respects the cap, was {size}");
        assert!(path.with_extension("1").exists(), "rotation created node.1");
        // Reset to console-only so other tests are unaffected.
        init(LogLevel::Info, None, DEFAULT_MAX_LOG_BYTES).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
