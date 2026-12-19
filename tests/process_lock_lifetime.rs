//! Process-lock lifetime across real processes (Phase 127 M3R).
//!
//! The claims that matter for PE-5 cannot be tested in one process. Whether a
//! lock survives its owner's death, and whether a child inherits it, are
//! properties of the operating system, and the only way to observe them is to
//! start real processes and kill them.
//!
//! Every test here re-invokes **this test binary** as a helper, selected by the
//! `VELTRIS_LOCK_HELPER` environment variable. That keeps the helpers in the
//! same file as the assertions they serve and avoids a binary that exists only
//! for testing.
//!
//! # What each test proves
//!
//! | | claim |
//! |---|---|
//! | [`a_second_process_cannot_acquire_a_live_lock`] | the lock is exclusive across processes, not merely within one |
//! | [`a_forcibly_terminated_owner_leaves_no_permanent_blockage`] | **the defect.** `TerminateProcess` on Windows, `SIGKILL` on Unix — no destructor runs, and the next start still succeeds |
//! | [`a_child_does_not_inherit_its_parents_lock`] | the descriptor is not inherited across a spawn, so a surviving child cannot hold a lock nobody would think to look for |
//! | [`a_lock_file_left_by_a_killed_process_does_not_block_a_later_start`] | the file left behind by a killed owner is inert, which is what a pre-M3R release could not manage |
//!
//! The forced-termination test is the one to read: before M3R it would have
//! failed on Unix and passed on Windows, which is precisely the asymmetry the
//! milestone removes.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use veltris::proc_lock::{LockError, ProcessLock};

// ---------------------------------------------------------------------------
// Helper mode
// ---------------------------------------------------------------------------

/// Name of the variable that turns this test binary into a helper process.
const HELPER_VAR: &str = "VELTRIS_LOCK_HELPER";
/// The helper prints this once the lock is held, so the parent never races it.
const READY: &str = "LOCK-HELD";

/// Runs in the child. Not a test — the `#[test]` below dispatches into it.
///
/// `hold` takes the lock, announces it, and waits to be killed.
/// `spawn-and-exit` takes the lock, starts a grandchild that outlives it, and
/// returns — which is the shape that would expose an inherited descriptor.
fn helper_main(mode: &str, path: &Path) -> ! {
    match mode {
        "hold" => {
            let _lock = ProcessLock::acquire(path).expect("helper could not take the lock");
            println!("{READY}");
            std::io::stdout().flush().ok();
            // Wait to be killed. Bounded so a failing test cannot leave a
            // process behind for the rest of the session.
            std::thread::sleep(Duration::from_secs(120));
            std::process::exit(0);
        }
        "spawn-and-exit" => {
            let lock = ProcessLock::acquire(path).expect("helper could not take the lock");
            // A grandchild that outlives this process. If the lock descriptor
            // were inherited, it would keep the lock alive after we exit.
            let mut grandchild = Command::new(std::env::current_exe().unwrap())
                .env(HELPER_VAR, "sleep")
                .arg("--exact")
                .arg("helper_dispatch")
                .arg("--nocapture")
                .env("VELTRIS_LOCK_PATH", path)
                .stdout(Stdio::piped())
                .spawn()
                .expect("grandchild");
            // Announce only once the grandchild is up, so the parent's later
            // observation is not racing the spawn. The stream carries libtest's
            // own chatter first, so scan for the marker rather than assuming it
            // arrives on the first line.
            let out = grandchild.stdout.take().unwrap();
            assert!(
                wait_for_ready(out, Duration::from_secs(30)),
                "grandchild did not start"
            );
            println!("{READY}");
            std::io::stdout().flush().ok();
            // Explicit: the lock is dropped here, at this process's exit, and
            // the grandchild keeps running.
            drop(lock);
            std::process::exit(0);
        }
        "sleep" => {
            // Holds no lock. Exists only to outlive its parent.
            println!("{READY}");
            std::io::stdout().flush().ok();
            std::thread::sleep(Duration::from_secs(120));
            std::process::exit(0);
        }
        other => panic!("unknown helper mode {other}"),
    }
}

/// Scan a helper's stdout for [`READY`], ignoring whatever the test harness
/// prints around it, and give up after `within`.
fn wait_for_ready(stdout: impl std::io::Read, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    for line in BufReader::new(stdout).lines() {
        match line {
            Ok(l) if l.trim() == READY => return true,
            Ok(_) if Instant::now() < deadline => continue,
            _ => return false,
        }
    }
    false
}

/// The single entry point the helper processes run. Ordinary test runs skip it.
#[test]
fn helper_dispatch() {
    if let Ok(mode) = std::env::var(HELPER_VAR) {
        let path = PathBuf::from(std::env::var("VELTRIS_LOCK_PATH").expect("VELTRIS_LOCK_PATH"));
        helper_main(&mode, &path);
    }
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "veltris-m3r-{tag}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Start a helper and wait until it says it is ready.
fn start_helper(mode: &str, path: &Path) -> Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .env(HELPER_VAR, mode)
        .env("VELTRIS_LOCK_PATH", path)
        .arg("--exact")
        .arg("helper_dispatch")
        .arg("--nocapture")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn helper");

    let out = child.stdout.take().expect("helper stdout");
    if wait_for_ready(out, Duration::from_secs(30)) {
        return child;
    }
    // Reap before failing: a helper left unwaited becomes a zombie holding the
    // very lock the next test is about to assert on.
    let _ = child.kill();
    let _ = child.wait();
    panic!("helper `{mode}` never reported ready");
}

/// Poll until the lock can be taken, or give up. Returns whether it came free.
///
/// A short poll rather than a single attempt: the kernel releases the lock as
/// part of tearing the process down, and that is not instantaneous on either
/// platform. What is being tested is that it happens at all, not how fast.
fn becomes_acquirable(path: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        match ProcessLock::acquire(path) {
            Ok(lock) => {
                drop(lock);
                return true;
            }
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return false,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Exclusion is across processes, which is the only kind that matters for a
/// data directory: two nodes are two processes.
#[test]
fn a_second_process_cannot_acquire_a_live_lock() {
    let dir = scratch("live");
    let path = dir.join(".lock");

    let mut owner = start_helper("hold", &path);

    let attempt = ProcessLock::acquire(&path);
    assert!(
        matches!(attempt, Err(LockError::Contention { .. })),
        "a live owner in another process must exclude us, got {attempt:?}"
    );

    let _ = owner.kill();
    let _ = owner.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **PE-5 itself.** `Child::kill` is `TerminateProcess` on Windows and `SIGKILL`
/// on Unix: no unwinding, no `Drop`, no chance for the process to tidy up.
///
/// Before M3R this passed on Windows, where the OS released the handle, and
/// failed on Unix, where the sentinel file survived and refused every subsequent
/// start until a human deleted it. It must now pass on both.
#[test]
fn a_forcibly_terminated_owner_leaves_no_permanent_blockage() {
    let dir = scratch("kill");
    let path = dir.join(".lock");

    let mut owner = start_helper("hold", &path);
    // Held, so we are excluded right now.
    assert!(
        ProcessLock::acquire(&path).is_err(),
        "precondition: the helper should hold the lock"
    );

    owner.kill().expect("kill the owner");
    owner.wait().expect("reap the owner");

    assert!(
        becomes_acquirable(&path, Duration::from_secs(10)),
        "a killed owner must not block the next start — this is PE-5"
    );
    // And the file is still there, which is exactly why its existence must not
    // be what gates anything.
    assert!(path.exists(), "the lock file is expected to remain");

    let _ = std::fs::remove_dir_all(&dir);
}

/// G-6. A parent takes the lock, spawns a child that outlives it, and exits.
///
/// If the descriptor were inherited, the lock would still be held by a process
/// with no apparent connection to the directory — the kind of fault an operator
/// would have no way to diagnose.
#[test]
fn a_child_does_not_inherit_its_parents_lock() {
    let dir = scratch("inherit");
    let path = dir.join(".lock");

    let mut parent = start_helper("spawn-and-exit", &path);
    parent.wait().expect("the parent should exit on its own");

    assert!(
        becomes_acquirable(&path, Duration::from_secs(10)),
        "the grandchild must not be holding an inherited lock"
    );

    // The grandchild is still alive at this point and is cleaned up by its own
    // timeout; nothing here depends on reaping it.
    let _ = std::fs::remove_dir_all(&dir);
}

/// The file a killed owner leaves is exactly the file a pre-M3R release left.
/// Having produced one the hard way, prove a fresh process ignores it.
#[test]
fn a_lock_file_left_by_a_killed_process_does_not_block_a_later_start() {
    let dir = scratch("residue");
    let path = dir.join(".frozen-lock");

    let mut owner = start_helper("hold", &path);
    owner.kill().expect("kill");
    owner.wait().expect("reap");
    assert!(becomes_acquirable(&path, Duration::from_secs(10)));

    // The residue, still on disk, with a dead pid inside it.
    let contents = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        !contents.trim().is_empty(),
        "the killed owner should have left its pid behind: {contents:?}"
    );

    let lock = ProcessLock::acquire(&path);
    assert!(
        lock.is_ok(),
        "a dead owner's pid in the file must not gate anything: {lock:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
