//! Veltris (VLTR) - a proof-of-work cryptocurrency.
//!
//! Hard rules:
//! - Hard capped at exactly 40,000,000 VLTR.
//! - No premine.
//! - No inflation override.
//! - No governance minting.
//! - No added supply ever. All coins enter circulation through mining rewards.
//!
//! Consensus: Proof of Work.
//! Smallest unit: Stardust (1 VLTR = 100,000,000 Stardust).

pub mod activation;
/// Experimental admission primitives only; no production listener enables AP-1.
#[cfg(feature = "experimental-ap1")]
pub mod anonymous_admission;
pub mod asert;
pub mod authorization;
pub mod block_body;
pub mod block_template;
pub mod block_validation;
pub mod body_net;
pub mod body_p2p;
pub mod body_store;
pub mod bootstrap;
pub mod chain;
pub mod chain_work;
pub mod compact_target;
pub(crate) mod conn_trace;
pub mod econ_address;
pub mod econ_block;
pub mod econ_chain;
pub mod econ_explorer;
pub mod econ_faucet;
pub mod econ_mempool;
pub mod econ_node;
pub mod econ_ops;
pub mod econ_pool;
pub mod econ_rpc;
pub mod econ_store;
pub mod econ_wallet;
pub mod econ_wallet_store;
pub mod economic_gpu;
pub mod explorer;
pub mod frozen_chain;
pub mod frozen_net;
pub mod frozen_p2p;
pub mod frozen_runtime;
pub mod frozen_soak;
pub mod frozen_store;
pub(crate) mod fs_atomic;
pub mod fuzz;
pub mod genesis;
pub mod genesis_search;
pub mod header;
pub mod http_util;
pub mod logging;
pub mod mempool;
pub mod metrics;
pub mod miner;
pub mod net_hardening;
pub mod network;
pub mod p2p;
pub mod pow_compare;
pub mod proc_lock;
/// RELEASE SIGNATURE VERIFICATION — ported unchanged from the preserved
/// `d5095b6` restoration source on 2026-12-29, on branch
/// `restoration/release-verify-2026-12-29`.
///
/// Both files are byte-identical to that source (SHA-256 verified), so the diff
/// is reviewable against it rather than against a rewrite. The gap it fills is
/// open in this candidate: a search of `src/` for `minisign` or
/// `detached signature` returns nothing, so a downloader had to install
/// minisign to authenticate a release at all, and most will not.
///
/// **No trusted key is embedded by this port.** `verify_manifest` takes a
/// [`release_verify::TrustedKey`]; supplying a production one is owner-authorized
/// release signing and is a separate, later step. Nothing here signs, publishes,
/// or closes M-26 — a verifier nobody runs authenticates nothing.
///
/// The module's own words, quoted exactly rather than paraphrased — an earlier
/// version of this comment presented a paraphrase as a quotation, and a focused
/// job that grepped for it refused to run because no such sentence exists:
/// **"This code verifies; it cannot sign, and deliberately contains no signing
/// function at all. No release key exists yet … so nothing in the tree carries a
/// trusted key."**
pub mod release_verify;
/// The cross-check against REAL minisign output. The fifteen ported tests build
/// their own key and signature text, so they prove the verifier agrees with this
/// crate's idea of the format — not that the format is minisign's. These verify
/// fixtures produced by minisign 2.0.1 with two disposable keys, both destroyed
/// after signing.
#[cfg(test)]
#[path = "release_verify_minisign_tests.rs"]
mod release_verify_minisign_tests;
#[cfg(test)]
#[path = "release_verify_tests.rs"]
mod release_verify_tests;
pub mod reorg;
pub mod rpc;
pub mod storage_v2;
pub mod tx_net;
pub mod tx_p2p;
pub mod types;
pub mod u256;
pub mod utxo;
pub mod veltrishash;
pub mod wallet;
/// Windows file permissions for the wallet and everything written beside it.
/// On Unix that job is `0600` and lives in [`fs_atomic`]; on Windows there are
/// no mode bits and it takes a DACL, which this module writes and then reads
/// back to check it took.
#[cfg(windows)]
pub(crate) mod win_private;

/// Handle-relative file operations through the native API, so that a
/// destination is a directory handle plus a leaf name rather than a path.
///
/// Added in cycle 14 for the Codex cycle-13 HOLD on destination integrity: a
/// lease on the immediate parent does not stop an ancestor changing, and Win32
/// has no handle-relative open or rename. The module header says why ntdll and
/// why by `GetProcAddress`.
#[cfg(windows)]
pub(crate) mod win_nt;

/// Authenticated signing IPC between two separate non-privileged Windows
/// accounts, so that "the caller may spend" stops being true by construction.
///
/// **Isolated development, cycle 28. No shipped binary builds a server, and
/// participant signing stays disabled.** The module exists so the control that
/// would replace same-account signing trust is reviewable, tested code rather
/// than a design note. Its own header says what the tests here establish and
/// what still needs two real accounts.
#[cfg(windows)]
pub mod win_sign_ipc;

/// Coin name.
pub const COIN_NAME: &str = "Veltris";

/// Ticker symbol.
pub const TICKER: &str = "VLTR";

/// Number of Stardust in one VLTR.
pub const STARDUST_PER_VLTR: u64 = 100_000_000;

/// Maximum supply in VLTR.
pub const MAX_SUPPLY_VLTR: u64 = 40_000_000;

/// Maximum supply in Stardust (the unit all consensus code uses).
pub const MAX_SUPPLY_STARDUST: u64 = MAX_SUPPLY_VLTR * STARDUST_PER_VLTR;

/// The version of this build, from `Cargo.toml`.
///
/// # Why this exists as a constant (Phase 126, milestone 4)
///
/// Until this milestone the economic binaries could not say which build they
/// were. That is fine until the first upgrade, at which point "did the new
/// binary actually start?" and "did the rollback take?" both become questions
/// with no answer, and a fleet running two builds at once is invisible to
/// monitoring. Every deployment procedure written in this milestone ends with a
/// step that reads this value back, so it is exported once and used everywhere
/// rather than re-invoked from `env!` at each site.
pub const BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supply_constants_are_consistent() {
        assert_eq!(MAX_SUPPLY_STARDUST, 4_000_000_000_000_000);
        assert_eq!(MAX_SUPPLY_STARDUST / STARDUST_PER_VLTR, MAX_SUPPLY_VLTR);
    }
}
