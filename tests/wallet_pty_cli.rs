//! `veltris-node init --wallet-encryption passphrase` at a real pseudo-terminal
//! (M-13 §19, "interactive confirmation mismatch refused"): the new passphrase
//! is asked twice without echo; a mismatch creates nothing — no encrypted
//! wallet and no plaintext one — and the terminal's echo is restored either
//! way. Synthetic passphrases only; `libc` (already a Unix dependency) for the
//! pseudo-terminal.
#![cfg(unix)]

use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const FIRST: &[u8] = b"synthetic-pty-passphrase";
const SECOND: &[u8] = b"a-different-pty-passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("vltr_wpty_{tag}_{}_{nanos}", std::process::id()))
}

struct Pty {
    master: RawFd,
    slave: RawFd,
}

impl Drop for Pty {
    fn drop(&mut self) {
        // SAFETY: descriptors this test opened.
        unsafe {
            libc::close(self.master);
            libc::close(self.slave);
        }
    }
}

fn open_pty() -> Pty {
    let (mut master, mut slave) = (0, 0);
    // SAFETY: valid out-pointers; no name, termios or window size requested.
    let r = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    assert_eq!(r, 0, "openpty");
    Pty { master, slave }
}

fn slave_stdio(p: &Pty) -> Stdio {
    // SAFETY: dup of an open descriptor; the new one is owned by the Stdio.
    Stdio::from(unsafe { OwnedFd::from_raw_fd(libc::dup(p.slave)) })
}

fn echo_on(p: &Pty) -> bool {
    // SAFETY: a zeroed termios is a valid out-parameter.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: an open terminal descriptor.
    assert_eq!(unsafe { libc::tcgetattr(p.slave, &mut t) }, 0);
    t.c_lflag & libc::ECHO != 0
}

/// Read whatever the child has written, without blocking for long.
fn drain(p: &Pty, out: &mut Vec<u8>) {
    let mut buf = [0u8; 4096];
    loop {
        let mut pfd = libc::pollfd {
            fd: p.master,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(&mut pfd, 1, 50) } <= 0 {
            return;
        }
        // SAFETY: a valid buffer.
        let n = unsafe { libc::read(p.master, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

/// Run `veltris-node init --wallet-encryption passphrase` on a fresh
/// directory at the terminal, typing `first` at the first prompt and `second`
/// at the confirmation — each only once the prompt is shown **and** echo is
/// off (the switch to no-echo flushes earlier input). Returns the output, the
/// exit success, whether echo was on afterwards, and the directory.
fn create_at_terminal(tag: &str, first: &[u8], second: &[u8]) -> (Vec<u8>, bool, bool, PathBuf) {
    let dir = scratch(tag).join("node");
    let p = open_pty();
    let mut child = Command::new(NODE)
        .args([
            "init",
            "--dir",
            dir.to_str().unwrap(),
            "--wallet-encryption",
            "passphrase",
        ])
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdin(slave_stdio(&p))
        .stdout(slave_stdio(&p))
        .stderr(slave_stdio(&p))
        .spawn()
        .expect("spawn veltris-node");
    let mut out = Vec::new();
    for (n, answer) in [(1usize, first), (2, second)] {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            drain(&p, &mut out);
            if count(&out, b"passphrase: ") >= n && !echo_on(&p) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "prompt {n} never came: {}",
                String::from_utf8_lossy(&out)
            );
        }
        let mut line = answer.to_vec();
        line.push(b'\r');
        // SAFETY: a valid buffer, written to the master side.
        let w = unsafe { libc::write(p.master, line.as_ptr().cast(), line.len()) };
        assert_eq!(w as usize, line.len());
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        drain(&p, &mut out);
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < deadline, "the command never finished");
        std::thread::sleep(Duration::from_millis(20));
    };
    drain(&p, &mut out);
    let echo = echo_on(&p);
    (out, status.success(), echo, dir)
}

#[test]
fn a_confirmation_mismatch_at_the_terminal_creates_nothing_and_restores_echo() {
    let (out, ok, echo, dir) = create_at_terminal("mismatch", FIRST, SECOND);
    let shown = String::from_utf8_lossy(&out);
    assert!(!ok, "a mismatch must be refused: {shown}");
    assert!(shown.contains("New wallet passphrase: "), "{shown}");
    assert!(
        shown.contains("Repeat the new wallet passphrase: "),
        "{shown}"
    );
    assert!(shown.contains("differ"), "{shown}");
    assert_eq!(count(&out, FIRST), 0, "not echoed: {shown}");
    assert_eq!(count(&out, SECOND), 0, "not echoed: {shown}");
    assert!(echo, "echo restored");
    assert!(
        !dir.exists(),
        "no directory, node.toml or wallet — encrypted or plaintext"
    );
}

#[test]
fn matching_entries_at_the_terminal_create_an_encrypted_wallet_and_restore_echo() {
    let (out, ok, echo, dir) = create_at_terminal("match", FIRST, FIRST);
    let shown = String::from_utf8_lossy(&out);
    assert!(ok, "{shown}");
    assert_eq!(count(&out, FIRST), 0, "not echoed: {shown}");
    assert!(echo, "echo restored");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    assert_eq!(wallet[9] & 1, 1, "the encrypted flag");
    assert_eq!(count(&wallet, FIRST), 0);
    let toml = std::fs::read_to_string(dir.join("node.toml")).unwrap();
    assert!(toml.contains("encryption = \"passphrase\""));
}
