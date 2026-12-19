//! bootstrap: seed-connection helpers (Phase 59).
//!
//! Pure, testable helpers the node uses when contacting seed peers at startup:
//! exponential backoff with jitter, seed de-duplication against the persisted
//! peer list, and a diagnostics record (seeds attempted/reachable, peers
//! learned, last successful contact). Seed handling is best-effort — a seed
//! failure never blocks startup. No consensus, wallet, or protocol input.
//!
//! Addresses are `host:port` and may be IPv4 (`127.0.0.1:9000`) or bracketed
//! IPv6 (`[::1]:9000`); `TcpStream::connect` resolves both, and DNS seed names
//! (`seed.testnet.veltris.example:9000`) resolve to one or more A/AAAA records.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Exponential backoff for retry `attempt` (0-based): `base_ms * 2^attempt`,
/// capped at `cap_ms`. Saturating, so a large attempt count clamps to the cap.
pub fn backoff_delay_ms(attempt: u32, base_ms: u64, cap_ms: u64) -> u64 {
    let factor = 1u64.checked_shl(attempt.min(32)).unwrap_or(u64::MAX);
    base_ms.saturating_mul(factor).min(cap_ms)
}

/// Apply up to `+jitter_frac` of `delay_ms` of deterministic jitter keyed on
/// `salt`, spreading retries so seeds are not hammered in lockstep. `jitter_frac`
/// in [0.0, 1.0]. Deterministic for a given (delay, salt) so it is testable.
pub fn jittered_ms(delay_ms: u64, jitter_frac: f64, salt: u64) -> u64 {
    if delay_ms == 0 || jitter_frac <= 0.0 {
        return delay_ms;
    }
    let frac = jitter_frac.clamp(0.0, 1.0);
    // A cheap deterministic hash of the salt in [0,1).
    let mut z = salt.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    z ^= z >> 33;
    let unit = (z % 1_000_000) as f64 / 1_000_000.0;
    let extra = (delay_ms as f64 * frac * unit) as u64;
    delay_ms.saturating_add(extra)
}

/// Normalise + de-duplicate a seed list, dropping blanks, exact duplicates, and
/// any seed already present in `known_peers` (case-insensitive on host). Order is
/// preserved so the operator's preferred seeds are tried first.
pub fn dedup_seeds(seeds: &[String], known_peers: &[String]) -> Vec<String> {
    let known: std::collections::HashSet<String> = known_peers
        .iter()
        .map(|p| p.trim().to_lowercase())
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for s in seeds {
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        let key = t.to_lowercase();
        if known.contains(&key) || !seen.insert(key) {
            continue;
        }
        out.push(t.to_string());
    }
    out
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Diagnostics accumulated while contacting seeds. Exposed via `GET /bootstrap`.
#[derive(Default, Clone)]
pub struct BootstrapDiagnostics {
    pub seeds_configured: usize,
    pub seeds_attempted: usize,
    pub seeds_reachable: usize,
    pub peers_learned: usize,
    pub last_success_unix: Option<u64>,
    pub last_error: Option<String>,
}

impl BootstrapDiagnostics {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "seeds_configured": self.seeds_configured,
            "seeds_attempted": self.seeds_attempted,
            "seeds_reachable": self.seeds_reachable,
            "peers_learned": self.peers_learned,
            "last_successful_contact_unix": self.last_success_unix,
            "last_error": self.last_error,
        })
    }
}

static DIAGNOSTICS: Mutex<Option<BootstrapDiagnostics>> = Mutex::new(None);

/// Record the configured seed count before contact begins.
pub fn record_configured(n: usize) {
    let mut g = DIAGNOSTICS.lock().unwrap();
    let d = g.get_or_insert_with(BootstrapDiagnostics::default);
    d.seeds_configured = n;
}

/// Record one seed contact attempt and its outcome.
pub fn record_attempt(reachable: bool, peers_learned: usize, error: Option<String>) {
    let mut g = DIAGNOSTICS.lock().unwrap();
    let d = g.get_or_insert_with(BootstrapDiagnostics::default);
    d.seeds_attempted += 1;
    if reachable {
        d.seeds_reachable += 1;
        d.peers_learned += peers_learned;
        d.last_success_unix = Some(now_unix());
    } else if let Some(e) = error {
        d.last_error = Some(e);
    }
}

/// Snapshot the current diagnostics (for `GET /bootstrap`).
pub fn snapshot() -> BootstrapDiagnostics {
    DIAGNOSTICS.lock().unwrap().clone().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_exponential_and_capped() {
        assert_eq!(backoff_delay_ms(0, 500, 30_000), 500);
        assert_eq!(backoff_delay_ms(1, 500, 30_000), 1000);
        assert_eq!(backoff_delay_ms(2, 500, 30_000), 2000);
        assert_eq!(backoff_delay_ms(6, 500, 30_000), 30_000); // 500*64=32000 -> capped
        assert_eq!(backoff_delay_ms(99, 500, 30_000), 30_000); // no overflow
    }

    #[test]
    fn jitter_is_bounded_and_deterministic() {
        let base = 1000;
        let a = jittered_ms(base, 0.5, 7);
        let b = jittered_ms(base, 0.5, 7);
        assert_eq!(a, b, "same salt is deterministic");
        assert!(a >= base && a <= base + 500, "jitter within +50%: {a}");
        // Zero jitter is a no-op.
        assert_eq!(jittered_ms(base, 0.0, 7), base);
        // Different salts generally differ.
        assert_ne!(jittered_ms(base, 0.5, 1), jittered_ms(base, 0.5, 2));
    }

    #[test]
    fn dedup_drops_blanks_dupes_and_known() {
        let seeds = vec![
            "1.2.3.4:9000".into(),
            " 1.2.3.4:9000 ".into(),
            "".into(),
            "[::1]:9000".into(),
            "5.6.7.8:9000".into(),
            "5.6.7.8:9000".into(),
        ];
        let known = vec!["5.6.7.8:9000".into()];
        let out = dedup_seeds(&seeds, &known);
        assert_eq!(
            out,
            vec!["1.2.3.4:9000".to_string(), "[::1]:9000".to_string()]
        );
    }

    #[test]
    fn diagnostics_accumulate() {
        record_configured(3);
        record_attempt(true, 4, None);
        record_attempt(false, 0, Some("connection refused".into()));
        let d = snapshot();
        assert!(d.seeds_attempted >= 2);
        assert!(d.seeds_reachable >= 1);
        assert!(d.peers_learned >= 4);
        assert!(d.last_success_unix.is_some());
        let j = d.to_json();
        assert!(j["seeds_configured"].as_u64().unwrap() >= 3);
    }
}
