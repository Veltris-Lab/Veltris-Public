//! Bounded log collection for a validation run (Phase 122).
//!
//! A soak that runs for hours must not accumulate an unbounded log in memory, so
//! this is a ring: it keeps the newest `capacity` lines and counts what it
//! dropped. A report that says "12 lines kept, 4 812 dropped" is honest; one
//! that silently forgets is not.
//!
//! # What may appear in a line
//!
//! Messages are written by this crate's tooling only, never by a peer, and every
//! one passes through [`crate::net_hardening::logging::sanitize`] — the same
//! function the hardened services use. It removes control characters and the
//! path separators, drive-letter colons, quotes, and `=`/`%` that a filesystem
//! path or a credential would need. Block identities and heights are public
//! chain data and stay readable.

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use crate::net_hardening::logging::sanitize;

/// How loud a line is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    /// Something failed.
    Error,
    /// Something looks wrong but the run continues.
    Warn,
    /// Ordinary progress.
    Info,
    /// Detail, kept only when asked for.
    Debug,
}

impl Level {
    /// The fixed-width tag used in rendered output.
    pub fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
        }
    }

    /// Parse a level name, defaulting to [`Level::Info`].
    pub fn parse(text: &str) -> Level {
        match text.to_ascii_lowercase().as_str() {
            "error" => Level::Error,
            "warn" | "warning" => Level::Warn,
            "debug" => Level::Debug,
            _ => Level::Info,
        }
    }
}

/// One collected line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LogLine {
    /// Seconds since collection started.
    pub at_secs: u64,
    /// How loud it is.
    pub level: Level,
    /// Which node it concerns, when it concerns one.
    pub node: Option<usize>,
    /// The sanitized message.
    pub message: String,
}

impl LogLine {
    /// Render as one text line.
    pub fn render(&self) -> String {
        match self.node {
            Some(n) => format!(
                "[{:>6}s] {} node{n} {}",
                self.at_secs,
                self.level.tag(),
                self.message
            ),
            None => format!(
                "[{:>6}s] {} {}",
                self.at_secs,
                self.level.tag(),
                self.message
            ),
        }
    }
}

/// A bounded collector, optionally mirroring to a file.
pub struct LogCollector {
    started: Instant,
    capacity: usize,
    min_level: Level,
    lines: VecDeque<LogLine>,
    dropped: u64,
    errors: u64,
    warnings: u64,
    sink: Option<std::fs::File>,
}

impl LogCollector {
    /// A collector keeping the newest `capacity` lines at [`Level::Info`] or
    /// louder. A capacity of zero is raised to one, so a collector always keeps
    /// the most recent line.
    pub fn new(capacity: usize) -> LogCollector {
        LogCollector {
            started: Instant::now(),
            capacity: capacity.max(1),
            min_level: Level::Info,
            lines: VecDeque::new(),
            dropped: 0,
            errors: 0,
            warnings: 0,
            sink: None,
        }
    }

    /// Keep lines this loud or louder.
    pub fn with_level(mut self, level: Level) -> LogCollector {
        self.min_level = level;
        self
    }

    /// Also append every kept line to `path`, creating or truncating it.
    ///
    /// The path is used, never logged: it does not enter a message, and the
    /// sanitizer would strip it if it tried.
    pub fn with_file(mut self, path: &Path) -> std::io::Result<LogCollector> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)?;
            }
        }
        self.sink = Some(std::fs::File::create(path)?);
        self.sink
            .as_mut()
            .map(|f| writeln!(f, "# veltris operational validation log"))
            .transpose()?;
        Ok(self)
    }

    /// Record a line. Returns what was stored, or `None` when the level filtered
    /// it out.
    pub fn log(
        &mut self,
        level: Level,
        node: Option<usize>,
        message: impl AsRef<str>,
    ) -> Option<&LogLine> {
        if level > self.min_level {
            return None;
        }
        match level {
            Level::Error => self.errors += 1,
            Level::Warn => self.warnings += 1,
            _ => {}
        }
        let line = LogLine {
            at_secs: self.started.elapsed().as_secs(),
            level,
            node,
            message: sanitize(message.as_ref()),
        };
        if let Some(f) = self.sink.as_mut() {
            let _ = writeln!(f, "{}", line.render());
        }
        while self.lines.len() >= self.capacity {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
        self.lines.back()
    }

    /// Record an error.
    pub fn error(&mut self, node: Option<usize>, message: impl AsRef<str>) {
        self.log(Level::Error, node, message);
    }
    /// Record a warning.
    pub fn warn(&mut self, node: Option<usize>, message: impl AsRef<str>) {
        self.log(Level::Warn, node, message);
    }
    /// Record progress.
    pub fn info(&mut self, node: Option<usize>, message: impl AsRef<str>) {
        self.log(Level::Info, node, message);
    }
    /// Record detail.
    pub fn debug(&mut self, node: Option<usize>, message: impl AsRef<str>) {
        self.log(Level::Debug, node, message);
    }

    /// The lines still held, oldest first.
    pub fn lines(&self) -> Vec<LogLine> {
        self.lines.iter().cloned().collect()
    }
    /// How many lines were pushed out by newer ones.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    /// How many errors were recorded, including dropped ones.
    pub fn errors(&self) -> u64 {
        self.errors
    }
    /// How many warnings were recorded, including dropped ones.
    pub fn warnings(&self) -> u64 {
        self.warnings
    }
    /// How many lines are held now.
    pub fn len(&self) -> usize {
        self.lines.len()
    }
    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Render the held lines, with a trailing note when any were dropped.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(&line.render());
            out.push('\n');
        }
        if self.dropped > 0 {
            out.push_str(&format!(
                "… {} earlier line(s) dropped by the {}-line bound\n",
                self.dropped, self.capacity
            ));
        }
        out
    }

    /// Flush the file mirror, if there is one.
    pub fn flush(&mut self) {
        if let Some(f) = self.sink.as_mut() {
            let _ = f.flush();
        }
    }
}
