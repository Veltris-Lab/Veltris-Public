//! Crash-safe reorg commit (security finding H-1).
//!
//! A reorg is computed off-line on a scratch economic state, so the live files keep
//! describing the original chain until one durable **transaction marker** says
//! otherwise. The protocol:
//!
//! 1. write the complete target header chain to `headers.vfcs.next` and the
//!    complete target economic state to `econ-state.dat.next`, each synced, then
//!    sync the directory;
//! 2. write the marker to a temp file, sync it, rename it to `econ-reorg.txn` and
//!    sync the directory — **the point of no return**;
//! 3. install: rename each staged file over its live file (directory synced after
//!    each), rewrite the meta, verify, remove the marker, sync the directory.
//!
//! Without a marker, staged files are uncommitted leftovers and are removed at
//! startup. With a marker, startup finishes step 3 from whichever copy of each
//! component (live or staged) matches the marker's digests; that is idempotent,
//! so a crash during recovery is recovered the same way. A marker that is corrupt,
//! or whose components match neither copy, fails closed and is kept for diagnosis.
//!
//! Directory syncs here are strict on Unix: an error is returned, never ignored.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use super::{ChainIntegrationError, ECON_FILE, HEADERS_FILE, HeaderId, META_FILE, Meta};

/// The transaction marker's file name.
pub(super) const MARKER_FILE: &str = "econ-reorg.txn";
const MARKER_MAGIC: [u8; 4] = *b"VRTX"; // Veltris Reorg Transaction
const MARKER_VERSION: u32 = 1;
const MARKER_TAG: &[u8] = b"Veltris/econ-reorg-txn/1";
const FILE_DIGEST_TAG: &[u8] = b"Veltris/econ-reorg-file/1";
const MARKER_LEN: usize = 4 + 4 + 8 + 32 + 8 + 32 + 32 + 8 + 32 + 32 + 32;

fn err(m: impl Into<String>) -> ChainIntegrationError {
    ChainIntegrationError::ReorgCommit(m.into())
}

fn io(step: &str, e: io::Error) -> ChainIntegrationError {
    err(format!("{step}: {e}"))
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// The live, staged and marker paths in one node directory.
pub(super) struct TxnPaths {
    dir: PathBuf,
    headers: PathBuf,
    headers_next: PathBuf,
    econ: PathBuf,
    econ_next: PathBuf,
    meta: PathBuf,
    marker: PathBuf,
    marker_tmp: PathBuf,
}

impl TxnPaths {
    pub(super) fn new(dir: &Path) -> TxnPaths {
        let next = |name: &str| dir.join(format!("{name}.next"));
        TxnPaths {
            dir: dir.to_path_buf(),
            headers: dir.join(HEADERS_FILE),
            headers_next: next(HEADERS_FILE),
            econ: dir.join(ECON_FILE),
            econ_next: next(ECON_FILE),
            meta: dir.join(META_FILE),
            marker: dir.join(MARKER_FILE),
            marker_tmp: dir.join(format!("{MARKER_FILE}.tmp")),
        }
    }
}

// ---------------------------------------------------------------------------
// Marker
// ---------------------------------------------------------------------------

/// The committed target of a reorg: the post-reorg tips, the economic state it
/// installs, and digests of the exact staged file bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Marker {
    pub(super) header_height: u64,
    pub(super) header_tip: HeaderId,
    pub(super) econ_height: u64,
    pub(super) econ_tip: HeaderId,
    /// The target economic snapshot's own `state_commitment`.
    pub(super) econ_commitment: [u8; 32],
    pub(super) cumulative_issuance: u64,
    pub(super) headers_digest: [u8; 32],
    pub(super) econ_digest: [u8; 32],
}

impl Marker {
    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(MARKER_LEN);
        buf.extend_from_slice(&MARKER_MAGIC);
        buf.extend_from_slice(&MARKER_VERSION.to_le_bytes());
        buf.extend_from_slice(&self.header_height.to_le_bytes());
        buf.extend_from_slice(&self.header_tip);
        buf.extend_from_slice(&self.econ_height.to_le_bytes());
        buf.extend_from_slice(&self.econ_tip);
        buf.extend_from_slice(&self.econ_commitment);
        buf.extend_from_slice(&self.cumulative_issuance.to_le_bytes());
        buf.extend_from_slice(&self.headers_digest);
        buf.extend_from_slice(&self.econ_digest);
        let mut h = blake3::Hasher::new();
        h.update(MARKER_TAG);
        h.update(&buf);
        buf.extend_from_slice(h.finalize().as_bytes());
        buf
    }

    fn decode(bytes: &[u8]) -> Result<Marker, ChainIntegrationError> {
        if bytes.len() != MARKER_LEN {
            return Err(err("marker: bad length"));
        }
        if bytes[0..4] != MARKER_MAGIC {
            return Err(err("marker: bad magic"));
        }
        if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != MARKER_VERSION {
            return Err(err("marker: unsupported version"));
        }
        let (payload, stored) = bytes.split_at(MARKER_LEN - 32);
        let mut h = blake3::Hasher::new();
        h.update(MARKER_TAG);
        h.update(payload);
        if h.finalize().as_bytes() != stored {
            return Err(err("marker: integrity check failed"));
        }
        let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let h32 = |o: usize| -> [u8; 32] { bytes[o..o + 32].try_into().unwrap() };
        Ok(Marker {
            header_height: u64_at(8),
            header_tip: h32(16),
            econ_height: u64_at(48),
            econ_tip: h32(56),
            econ_commitment: h32(88),
            cumulative_issuance: u64_at(120),
            headers_digest: h32(128),
            econ_digest: h32(160),
        })
    }

    /// The meta that binds this target.
    pub(super) fn meta(&self) -> Meta {
        Meta {
            econ_height: self.econ_height,
            econ_tip: self.econ_tip,
            header_height: self.header_height,
            header_tip: self.header_tip,
            cumulative_issuance: self.cumulative_issuance,
        }
    }
}

/// The digest binding a staged file's exact bytes into the marker.
pub(super) fn file_digest(bytes: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(FILE_DIGEST_TAG);
    h.update(bytes);
    *h.finalize().as_bytes()
}

// ---------------------------------------------------------------------------
// Fault points (test-only injection)
// ---------------------------------------------------------------------------

/// Every durable step of the protocol, in order. Tests can fail any of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Point {
    StageHeadersWrite,
    StageHeadersSync,
    StageEconWrite,
    StageEconSync,
    StageDirSync,
    MarkerWrite,
    MarkerSync,
    MarkerRename,
    MarkerDirSync,
    InstallHeadersRename,
    InstallHeadersDirSync,
    InstallEconRename,
    InstallEconDirSync,
    MetaWrite,
    MetaSync,
    MetaRename,
    MetaDirSync,
    MarkerRemove,
    FinalDirSync,
    DiscardStaged,
}

impl Point {
    /// Whether the marker is durably in place once this step has been reached.
    /// Steps up to and including the marker rename are before the commit point.
    #[cfg(test)]
    pub(super) fn committed(self) -> bool {
        !matches!(
            self,
            Point::StageHeadersWrite
                | Point::StageHeadersSync
                | Point::StageEconWrite
                | Point::StageEconSync
                | Point::StageDirSync
                | Point::MarkerWrite
                | Point::MarkerSync
                | Point::MarkerRename
                | Point::DiscardStaged
        )
    }
}

#[cfg(test)]
pub(super) mod fault {
    use super::Point;
    use std::cell::RefCell;

    #[derive(Default)]
    struct State {
        count: u32,
        fail_at: Option<u32>,
        /// Once failed, every later step fails too: a crash, not a caught error.
        sticky: bool,
        failed: Option<Point>,
        log: Vec<Point>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
    }

    /// Fail the `n`th step from now (1-based). `sticky` makes every later step fail.
    pub(in crate::econ_chain) fn arm(n: u32, sticky: bool) {
        STATE.with(|s| {
            *s.borrow_mut() = State {
                fail_at: Some(n),
                sticky,
                ..State::default()
            }
        });
    }

    /// Only record steps.
    pub(in crate::econ_chain) fn record() {
        STATE.with(|s| *s.borrow_mut() = State::default());
    }

    /// Stop injecting; return the step that failed first and every step reached.
    pub(in crate::econ_chain) fn disarm() -> (Option<Point>, Vec<Point>) {
        STATE.with(|s| {
            let st = std::mem::take(&mut *s.borrow_mut());
            (st.failed, st.log)
        })
    }

    pub(super) fn hit(p: Point) -> bool {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.log.push(p);
            if s.failed.is_some() {
                return s.sticky;
            }
            s.count += 1;
            if s.fail_at == Some(s.count) {
                s.failed = Some(p);
                return true;
            }
            false
        })
    }
}

/// Reach a durable step: in tests this is where a failure can be injected.
fn step(p: Point) -> io::Result<()> {
    #[cfg(test)]
    if fault::hit(p) {
        return Err(io::Error::other(format!("injected fault at {p:?}")));
    }
    let _ = p;
    Ok(())
}

// ---------------------------------------------------------------------------
// Strict file primitives
// ---------------------------------------------------------------------------

/// Sync a directory so renames and removals in it are durable. Strict on Unix.
fn sync_dir(dir: &Path, p: Point) -> io::Result<()> {
    step(p)?;
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = File::open(dir).and_then(|f| f.sync_all());
        Ok(())
    }
}

fn write_synced(path: &Path, bytes: &[u8], write: Point, sync: Point) -> io::Result<()> {
    step(write)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    f.write_all(bytes)?;
    step(sync)?;
    f.sync_all()
}

fn rename(from: &Path, to: &Path, p: Point) -> io::Result<()> {
    step(p)?;
    std::fs::rename(from, to)
}

/// A file's digest, or `None` if it does not exist.
fn digest_of(path: &Path) -> Result<Option<[u8; 32]>, ChainIntegrationError> {
    let mut buf = Vec::new();
    match File::open(path) {
        Ok(mut f) => {
            f.read_to_end(&mut buf)
                .map_err(|e| io("read component", e))?;
            Ok(Some(file_digest(&buf)))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io("open component", e)),
    }
}

// ---------------------------------------------------------------------------
// Commit
// ---------------------------------------------------------------------------

/// How a commit attempt failed.
pub(super) enum CommitFailure {
    /// Before the point of no return: the live files still hold the original
    /// chain, and the staged files are uncommitted.
    Uncommitted(ChainIntegrationError),
    /// The marker may be durable: the target is (or may be) committed, and only a
    /// restart can settle it. Nothing may write until then.
    Pending(ChainIntegrationError),
}

/// Stage both components and make the marker durable.
pub(super) fn stage_and_commit(
    paths: &TxnPaths,
    headers: &[u8],
    econ: &[u8],
    marker: &Marker,
) -> Result<(), CommitFailure> {
    let pre = |s: &str, e: io::Error| CommitFailure::Uncommitted(io(s, e));
    write_synced(
        &paths.headers_next,
        headers,
        Point::StageHeadersWrite,
        Point::StageHeadersSync,
    )
    .map_err(|e| pre("stage headers", e))?;
    write_synced(
        &paths.econ_next,
        econ,
        Point::StageEconWrite,
        Point::StageEconSync,
    )
    .map_err(|e| pre("stage economic state", e))?;
    sync_dir(&paths.dir, Point::StageDirSync).map_err(|e| pre("sync staged", e))?;
    write_synced(
        &paths.marker_tmp,
        &marker.encode(),
        Point::MarkerWrite,
        Point::MarkerSync,
    )
    .map_err(|e| pre("write marker", e))?;
    // A failed rename leaves the marker absent: still uncommitted.
    rename(&paths.marker_tmp, &paths.marker, Point::MarkerRename)
        .map_err(|e| pre("install marker", e))?;
    // The marker is now visible; until its directory entry is durable nobody can
    // say whether it survives a power loss, so a failure here is not a rollback.
    sync_dir(&paths.dir, Point::MarkerDirSync)
        .map_err(|e| CommitFailure::Pending(io("sync marker", e)))?;
    Ok(())
}

/// Remove uncommitted staged files (best effort after a failed attempt; strict at
/// startup, where a failure is returned).
pub(super) fn discard_staged(paths: &TxnPaths) -> Result<(), ChainIntegrationError> {
    for p in [&paths.headers_next, &paths.econ_next, &paths.marker_tmp] {
        step(Point::DiscardStaged).map_err(|e| io("discard staged", e))?;
        match std::fs::remove_file(p) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io("discard staged", e)),
        }
    }
    Ok(())
}

/// Install one committed component: if the live file already matches the marker
/// it is done; otherwise the staged copy must match and is renamed over it.
fn install_component(
    live: &Path,
    staged: &Path,
    digest: [u8; 32],
    rename_point: Point,
    sync_point: Point,
    what: &str,
    dir: &Path,
) -> Result<(), ChainIntegrationError> {
    if digest_of(live)? == Some(digest) {
        return Ok(());
    }
    if digest_of(staged)? != Some(digest) {
        return Err(err(format!(
            "{what}: neither the live nor the staged copy matches the marker"
        )));
    }
    rename(staged, live, rename_point).map_err(|e| io(what, e))?;
    sync_dir(dir, sync_point).map_err(|e| io(what, e))
}

/// Install the committed target: both components, then the meta. Idempotent.
/// The marker is kept; [`remove_marker`] retires it once the caller has verified
/// the installed state.
pub(super) fn install(paths: &TxnPaths, marker: &Marker) -> Result<(), ChainIntegrationError> {
    install_component(
        &paths.headers,
        &paths.headers_next,
        marker.headers_digest,
        Point::InstallHeadersRename,
        Point::InstallHeadersDirSync,
        "install headers",
        &paths.dir,
    )?;
    install_component(
        &paths.econ,
        &paths.econ_next,
        marker.econ_digest,
        Point::InstallEconRename,
        Point::InstallEconDirSync,
        "install economic state",
        &paths.dir,
    )?;
    let meta_tmp = paths.dir.join(format!("{META_FILE}.tmp"));
    write_synced(
        &meta_tmp,
        &marker.meta().encode(),
        Point::MetaWrite,
        Point::MetaSync,
    )
    .map_err(|e| io("write meta", e))?;
    rename(&meta_tmp, &paths.meta, Point::MetaRename).map_err(|e| io("install meta", e))?;
    sync_dir(&paths.dir, Point::MetaDirSync).map_err(|e| io("sync meta", e))
}

/// Retire the marker after the installed state has been verified.
pub(super) fn remove_marker(paths: &TxnPaths) -> Result<(), ChainIntegrationError> {
    step(Point::MarkerRemove).map_err(|e| io("remove marker", e))?;
    std::fs::remove_file(&paths.marker).map_err(|e| io("remove marker", e))?;
    sync_dir(&paths.dir, Point::FinalDirSync).map_err(|e| io("sync marker removal", e))
}

/// Startup: read the marker if one exists (a corrupt one fails closed).
pub(super) fn read_marker(paths: &TxnPaths) -> Result<Option<Marker>, ChainIntegrationError> {
    match std::fs::read(&paths.marker) {
        Ok(bytes) => Marker::decode(&bytes).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io("read marker", e)),
    }
}
