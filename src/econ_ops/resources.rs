//! Process resource sampling (Phase 122).
//!
//! Memory and CPU for **this** process, with no new dependency and no external
//! command. Two platforms are implemented and one is not:
//!
//! | platform | memory | CPU |
//! |---|---|---|
//! | Windows | `K32GetProcessMemoryInfo` (kernel32, Win7+) | `GetProcessTimes` |
//! | Linux | `/proc/self/statm` | `/proc/self/stat` |
//! | anything else | unavailable | unavailable |
//!
//! Every reader returns [`Option`], and "unavailable" is a value the reports
//! print as `n/a` rather than a zero that looks like a measurement. That is the
//! whole point: a soak report must never claim it measured memory when it did
//! not.
//!
//! [`crate::metrics::process_rss_bytes`] is the legacy Prometheus path and is
//! left exactly as it was — it returns 0 on Windows and says so in its comment.
//! This module is new code for new tooling and does not touch it.

use std::time::Instant;

/// One sample of what the process is costing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ResourceSample {
    /// Seconds since the run started.
    pub at_secs: u64,
    /// Resident set / working set, in bytes. `None` when unmeasurable here.
    pub rss_bytes: Option<u64>,
    /// Total CPU time consumed by the process, in microseconds. `None` when
    /// unmeasurable here.
    pub cpu_micros: Option<u64>,
    /// CPU use since the previous sample, as a percentage of one core. `None`
    /// for the first sample, or when CPU time is unmeasurable.
    pub cpu_percent: Option<f64>,
}

impl ResourceSample {
    /// Megabytes, for printing.
    pub fn rss_mb(&self) -> Option<f64> {
        self.rss_bytes.map(|b| b as f64 / (1024.0 * 1024.0))
    }
}

/// Whether this build can measure memory and CPU at all.
pub fn sampling_supported() -> bool {
    cfg!(any(windows, target_os = "linux"))
}

/// A short, honest description of where the numbers come from.
pub fn sampling_source() -> &'static str {
    if cfg!(windows) {
        "windows: K32GetProcessMemoryInfo + GetProcessTimes"
    } else if cfg!(target_os = "linux") {
        "linux: /proc/self/statm + /proc/self/stat"
    } else {
        "unavailable on this platform"
    }
}

/// Takes samples and computes the CPU rate between them.
pub struct ResourceMeter {
    started: Instant,
    last_wall: Instant,
    last_cpu: Option<u64>,
}

impl Default for ResourceMeter {
    fn default() -> ResourceMeter {
        ResourceMeter::new()
    }
}

impl ResourceMeter {
    /// A meter whose clock starts now.
    pub fn new() -> ResourceMeter {
        let now = Instant::now();
        ResourceMeter {
            started: now,
            last_wall: now,
            last_cpu: process_cpu_micros(),
        }
    }

    /// Take a sample. The CPU percentage covers the interval since the previous
    /// call, so back-to-back sampling produces a meaningless rate — the soak
    /// runner spaces its calls.
    pub fn sample(&mut self) -> ResourceSample {
        let now = Instant::now();
        let cpu = process_cpu_micros();
        let wall_micros = now.duration_since(self.last_wall).as_micros() as u64;
        let percent = match (self.last_cpu, cpu) {
            (Some(before), Some(after)) if wall_micros > 0 => {
                Some(after.saturating_sub(before) as f64 * 100.0 / wall_micros as f64)
            }
            _ => None,
        };
        self.last_wall = now;
        self.last_cpu = cpu;
        ResourceSample {
            at_secs: now.duration_since(self.started).as_secs(),
            rss_bytes: process_rss_bytes(),
            cpu_micros: cpu,
            cpu_percent: percent,
        }
    }

    /// Seconds since the meter was created.
    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        /// 100-nanosecond ticks, as one number.
        fn ticks(self) -> u64 {
            ((self.high as u64) << 32) | self.low as u64
        }
    }

    // Both are exported by kernel32 (`K32GetProcessMemoryInfo` since Windows 7),
    // so no psapi link and no winapi dependency is needed.
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(
            process: isize,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
        fn GetProcessTimes(
            process: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn CloseHandle(handle: isize) -> i32;
    }

    /// `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ`.
    ///
    /// The *limited* query right is deliberate: it is the least this needs, and
    /// unlike `PROCESS_QUERY_INFORMATION` it is granted across integrity levels,
    /// so an unelevated harness can still measure a node it started.
    const ACCESS: u32 = 0x1000 | 0x0010;

    /// An owned process handle, closed when it goes out of scope. Leaking these
    /// in a loop that samples every few seconds is how a harness becomes the
    /// resource problem it was written to detect.
    struct Handle(isize);

    impl Handle {
        fn open(pid: u32) -> Option<Handle> {
            let h = unsafe { OpenProcess(ACCESS, 0, pid) };
            if h == 0 { None } else { Some(Handle(h)) }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn memory_of(process: isize) -> Option<u64> {
        let mut c = ProcessMemoryCounters {
            cb: core::mem::size_of::<ProcessMemoryCounters>() as u32,
            page_fault_count: 0,
            peak_working_set_size: 0,
            working_set_size: 0,
            quota_peak_paged_pool_usage: 0,
            quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0,
            quota_non_paged_pool_usage: 0,
            pagefile_usage: 0,
            peak_pagefile_usage: 0,
        };
        let ok = unsafe { K32GetProcessMemoryInfo(process, &mut c, c.cb) };
        if ok == 0 {
            return None;
        }
        Some(c.working_set_size as u64)
    }

    fn times_of(process: isize) -> Option<u64> {
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let ok =
            unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        // Kernel and user time are in 100-nanosecond ticks: ten to a microsecond.
        Some((kernel.ticks() + user.ticks()) / 10)
    }

    pub fn rss_bytes() -> Option<u64> {
        memory_of(unsafe { GetCurrentProcess() })
    }

    pub fn cpu_micros() -> Option<u64> {
        times_of(unsafe { GetCurrentProcess() })
    }

    pub fn rss_bytes_of(pid: u32) -> Option<u64> {
        memory_of(Handle::open(pid)?.0)
    }

    pub fn cpu_micros_of(pid: u32) -> Option<u64> {
        times_of(Handle::open(pid)?.0)
    }
}

// ---------------------------------------------------------------------------
// Linux
// ---------------------------------------------------------------------------

#[cfg(all(target_os = "linux", not(windows)))]
mod platform {
    fn statm(path: &str) -> Option<u64> {
        let text = std::fs::read_to_string(path).ok()?;
        // Fields are in pages; the second is the resident set size.
        let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
        Some(pages * 4096)
    }

    fn stat_cpu(path: &str) -> Option<u64> {
        let text = std::fs::read_to_string(path).ok()?;
        // The command name is parenthesized and may contain spaces, so split
        // after the closing parenthesis rather than counting from the start.
        let rest = text.rsplit_once(')')?.1;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // After the state field, utime and stime are the 12th and 13th.
        let utime: u64 = fields.get(11)?.parse().ok()?;
        let stime: u64 = fields.get(12)?.parse().ok()?;
        // Conventional clock tick: 100 per second.
        Some((utime + stime) * 10_000)
    }

    pub fn rss_bytes() -> Option<u64> {
        statm("/proc/self/statm")
    }

    pub fn cpu_micros() -> Option<u64> {
        stat_cpu("/proc/self/stat")
    }

    pub fn rss_bytes_of(pid: u32) -> Option<u64> {
        statm(&format!("/proc/{pid}/statm"))
    }

    pub fn cpu_micros_of(pid: u32) -> Option<u64> {
        stat_cpu(&format!("/proc/{pid}/stat"))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub fn rss_bytes() -> Option<u64> {
        None
    }
    pub fn cpu_micros() -> Option<u64> {
        None
    }
    pub fn rss_bytes_of(_pid: u32) -> Option<u64> {
        None
    }
    pub fn cpu_micros_of(_pid: u32) -> Option<u64> {
        None
    }
}

/// Working set / resident set of this process, in bytes.
pub fn process_rss_bytes() -> Option<u64> {
    platform::rss_bytes()
}

/// Total CPU time this process has consumed, in microseconds.
pub fn process_cpu_micros() -> Option<u64> {
    platform::cpu_micros()
}

/// Working set / resident set of **another** process, in bytes.
///
/// # Why this exists (Phase 126, milestone 5)
///
/// Everything above measures *this* process, which is enough for an in-process
/// cluster and useless for a fleet of separate nodes. The multi-host harness
/// needs the cost of each node it started, by pid.
///
/// It returns `None` for a process this harness cannot open — a node on another
/// host, a node started by somebody else, a pid that has exited — and that
/// `None` is reported as `n/a` rather than as a zero. A harness that printed 0 MB
/// for a node it could not see would be lying in the direction that flatters it.
pub fn rss_bytes_of(pid: u32) -> Option<u64> {
    platform::rss_bytes_of(pid)
}

/// Total CPU time another process has consumed, in microseconds. `None` when it
/// cannot be read — see [`rss_bytes_of`].
pub fn cpu_micros_of(pid: u32) -> Option<u64> {
    platform::cpu_micros_of(pid)
}
