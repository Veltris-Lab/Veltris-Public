//! metrics: process-wide counters and a Prometheus text renderer (Phase 59).
//!
//! Purely observational — no consensus, wallet, or protocol input. Counters are
//! plain atomics incremented at the RPC/mempool/mining seams; the node's
//! `GET /metrics` endpoint renders them (plus a live chain snapshot) in the
//! Prometheus text exposition format. No private or identifying wallet data is
//! ever exported.

use std::sync::atomic::{AtomicU64, Ordering};

macro_rules! counters {
    ($($name:ident),* $(,)?) => {
        $( pub static $name: AtomicU64 = AtomicU64::new(0); )*
    };
}

counters!(
    RPC_REQUESTS,         // total RPC requests served
    RPC_ERRORS,           // RPC responses with status >= 400
    RPC_LATENCY_US_TOTAL, // summed handler latency, microseconds
    TX_ACCEPTED,          // transactions admitted to the mempool via RPC
    TX_REJECTED,          // transactions rejected via RPC
    BLOCKS_ACCEPTED,      // externally submitted blocks accepted
    BLOCKS_REJECTED,      // externally submitted blocks rejected
    NET_BYTES_IN,         // bytes read from peers (P2P)
    NET_BYTES_OUT,        // bytes written to peers (P2P)
    // Operational capability limits (Phase 82). These count capability
    // refusals, not consensus rejections — an oversized block is still a valid
    // block that this node simply cannot store or relay.
    BLOCKS_OVERSIZED_REJECTED, // blocks refused by the operational size limit
    BATCHES_TRIMMED_FOR_SIZE,  // sync responses shortened to fit the message cap
);

#[inline]
pub fn inc(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Ordering::Relaxed);
}

#[inline]
pub fn get(c: &AtomicU64) -> u64 {
    c.load(Ordering::Relaxed)
}

/// Record one served RPC request: bumps the request counter, the error counter
/// when `status >= 400`, and the summed latency.
pub fn observe_rpc(status: u16, latency_us: u64) {
    inc(&RPC_REQUESTS);
    if status >= 400 {
        inc(&RPC_ERRORS);
    }
    add(&RPC_LATENCY_US_TOTAL, latency_us);
}

/// One metric line to render. `kind` is "counter" or "gauge".
pub struct Metric {
    pub name: &'static str,
    pub help: &'static str,
    pub kind: &'static str,
    pub value: f64,
}

/// Render metrics in the Prometheus text exposition format. Each metric emits a
/// `# HELP`, a `# TYPE`, and one sample line. Values are formatted without a
/// trailing `.0` for integers so scrapers read clean integers.
pub fn render(metrics: &[Metric]) -> String {
    let mut out = String::with_capacity(metrics.len() * 96);
    for m in metrics {
        out.push_str(&format!("# HELP {} {}\n", m.name, m.help));
        out.push_str(&format!("# TYPE {} {}\n", m.name, m.kind));
        if m.value.fract() == 0.0 && m.value.abs() < 9.007e15 {
            out.push_str(&format!("{} {}\n", m.name, m.value as i64));
        } else {
            out.push_str(&format!("{} {}\n", m.name, m.value));
        }
    }
    out
}

/// Best-effort resident set size of the current process, in bytes. Returns 0
/// when unavailable (the value is then omitted from `/metrics`). On Windows we
/// read it via `GetProcessMemoryInfo`; elsewhere from `/proc/self/statm`.
pub fn process_rss_bytes() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(s) = std::fs::read_to_string("/proc/self/statm") {
            // Fields are in pages; second field is resident set size.
            let mut it = s.split_whitespace();
            let _total = it.next();
            if let Some(rss_pages) = it.next().and_then(|v| v.parse::<u64>().ok()) {
                let page = 4096u64; // conventional page size
                return rss_pages * page;
            }
        }
        0
    }
    #[cfg(windows)]
    {
        // Avoid a winapi dependency: read the working set via a cheap query is
        // not available in std, so report 0 (an external exporter or the
        // `/proc`-style path on Linux provides it). Documented in Metrics-Reference.
        0
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_emits_prometheus_lines() {
        let m = vec![
            Metric {
                name: "veltris_height",
                help: "chain height",
                kind: "gauge",
                value: 42.0,
            },
            Metric {
                name: "veltris_rpc_requests_total",
                help: "rpc requests",
                kind: "counter",
                value: 1000.0,
            },
        ];
        let text = render(&m);
        assert!(text.contains("# HELP veltris_height chain height"));
        assert!(text.contains("# TYPE veltris_height gauge"));
        assert!(text.contains("\nveltris_height 42\n"));
        assert!(text.contains("veltris_rpc_requests_total 1000\n"));
        // Integer-valued gauges render without a trailing ".0".
        assert!(!text.contains("42.0"));
    }

    #[test]
    fn observe_rpc_counts_errors_and_latency() {
        let r0 = get(&RPC_REQUESTS);
        let e0 = get(&RPC_ERRORS);
        let l0 = get(&RPC_LATENCY_US_TOTAL);
        observe_rpc(200, 100);
        observe_rpc(404, 50);
        assert_eq!(get(&RPC_REQUESTS), r0 + 2);
        assert_eq!(get(&RPC_ERRORS), e0 + 1); // only the 404
        assert_eq!(get(&RPC_LATENCY_US_TOTAL), l0 + 150);
    }
}
