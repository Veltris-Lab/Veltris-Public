//! Where a wallet passphrase comes from (M-13, docs/wallet/Wallet-Encryption-Design.md §8).
//!
//! Exactly one source is used for one invocation, and ambiguity is a refusal:
//!
//! 1. `--passphrase-fd N`: an inherited descriptor (`0` = stdin), read to end
//!    of file.
//! 2. The systemd credential [`CREDENTIAL_NAME`] in `$CREDENTIALS_DIRECTORY`.
//!    With the variable set and the file missing, refuse: a service never falls
//!    through to a prompt. Both this and `--passphrase-fd` is refused.
//! 3. A no-echo prompt, only when stdin is a terminal.
//! 4. Otherwise, refuse.
//!
//! A passphrase is never taken from an argument, an environment variable,
//! `node.toml`, or the network. It is read once into wiping memory, bounded,
//! never truncated and never normalised, and handed on by value; nothing here
//! keeps, copies or prints it. A command whose wallet needs no passphrase reads
//! no source, and refuses one that is supplied.

use std::io::Read;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use super::wallet_policy::PassphrasePurpose;
use crate::econ_wallet_store::{
    PASSPHRASE_MAX_BYTES, PASSPHRASE_MIN_SET_BYTES, PASSPHRASE_MIN_UNLOCK_BYTES, Passphrase,
};

/// The systemd credential name (`ImportCredential=` / `LoadCredential=`).
pub const CREDENTIAL_NAME: &str = "veltris-wallet-passphrase";

/// The most bytes read from a descriptor or credential.
///
/// The longest accepted input is 1,024 passphrase bytes followed by `\r\n`:
/// 1,026 bytes. Reading stops at end of file or at this limit, whichever is
/// first, so one more byte is needed to tell that longest accepted input
/// (end of file after 1,026 bytes) from anything longer (a 1,027th byte
/// exists). Reaching the limit is therefore always overlength; anything shorter
/// was read whole, and the length rule judges what is left once the line
/// ending is removed.
const READ_LIMIT: usize = PASSPHRASE_MAX_BYTES + 2 + 1;

/// The sources one invocation could use, gathered before anything is read.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    /// `--passphrase-fd N`, if given.
    pub fd: Option<i32>,
    /// `$CREDENTIALS_DIRECTORY`, if set (a path, never a secret).
    pub credentials_directory: Option<PathBuf>,
    /// Whether stdin is a terminal.
    pub stdin_is_terminal: bool,
}

impl Sources {
    /// The sources of this process, with `fd` from the command line.
    pub fn from_process(fd: Option<i32>) -> Sources {
        Sources {
            fd,
            credentials_directory: std::env::var_os("CREDENTIALS_DIRECTORY")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            stdin_is_terminal: stdin_is_terminal(),
        }
    }

    /// The systemd credential file, if the variable is set.
    fn credential_file(&self) -> Option<PathBuf> {
        self.credentials_directory
            .as_ref()
            .map(|d| d.join(CREDENTIAL_NAME))
    }
}

/// The one source chosen for an invocation.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Source {
    /// `--passphrase-fd N`.
    Fd(i32),
    /// `$CREDENTIALS_DIRECTORY/veltris-wallet-passphrase`.
    CredentialFile(PathBuf),
    /// A no-echo prompt on the terminal.
    Terminal,
}

/// Why no passphrase was obtained. No variant carries passphrase bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CredentialError {
    /// The wallet is encrypted (or to be) and no source was available.
    Required,
    /// A source was supplied for a wallet that is not encrypted.
    NotNeeded {
        /// Which source.
        source: &'static str,
    },
    /// Both `--passphrase-fd` and the systemd credential.
    Conflict,
    /// `$CREDENTIALS_DIRECTORY` is set but holds no wallet passphrase.
    CredentialMissing {
        /// The file that was expected.
        path: String,
    },
    /// `--passphrase-fd` names a descriptor that cannot carry one.
    BadFd {
        /// The descriptor.
        fd: i32,
        /// Why.
        reason: &'static str,
    },
    /// The source could not be read.
    Read(String),
    /// Empty after the trailing newline was removed.
    Empty,
    /// Outside the accepted length, in bytes.
    Length {
        /// The shortest accepted.
        min: usize,
        /// The longest accepted.
        max: usize,
    },
    /// The two entries of a new passphrase differ.
    ConfirmationMismatch,
    /// The prompt was interrupted (Ctrl-C, or end of input).
    Aborted,
    /// This platform has no such source.
    Unsupported(&'static str),
}

impl core::fmt::Display for CredentialError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            // THE ADVICE IS PER-PLATFORM NOW (cycle 16). On Windows
            // `--passphrase-fd` is REFUSED by `read_fd`, which is
            // `cfg(not(unix))` and returns `Unsupported` -- so this message
            // named, as its first suggestion, the one route that cannot work,
            // and described the route that does work as a *systemd*
            // credential on a system that has no systemd. An operator reading
            // it on Windows was told the opposite of the truth in both
            // directions. The variable is read with `std::env::var_os` and is
            // portable; only the name is systemd's.
            #[cfg(windows)]
            CredentialError::Required => write!(
                f,
                "this wallet is encrypted (wallet encryption `passphrase`) and no \
                 passphrase was supplied: put it in a file named `{CREDENTIAL_NAME}` \
                 inside the directory named by the CREDENTIALS_DIRECTORY environment \
                 variable, or run the command at a terminal to be prompted. \
                 `--passphrase-fd` is not available on Windows. Nothing was created \
                 or opened, and no plaintext wallet was made in its place."
            ),
            #[cfg(not(windows))]
            CredentialError::Required => write!(
                f,
                "this wallet is encrypted (wallet encryption `passphrase`) and no \
                 passphrase was supplied: give one with `--passphrase-fd <N>`, as the \
                 systemd credential `{CREDENTIAL_NAME}`, or run the command at a \
                 terminal to be prompted. Nothing was created or opened, and no \
                 plaintext wallet was made in its place."
            ),
            CredentialError::NotNeeded { source } => write!(
                f,
                "a wallet passphrase was supplied ({source}), but this command does \
                 not open an encrypted wallet. It was not read; supply none."
            ),
            CredentialError::Conflict => write!(
                f,
                "a wallet passphrase was supplied both with --passphrase-fd and as the \
                 systemd credential `{CREDENTIAL_NAME}`. Exactly one source is used; \
                 remove one. Nothing was read."
            ),
            CredentialError::CredentialMissing { path } => write!(
                f,
                "CREDENTIALS_DIRECTORY is set but {path} does not exist: provide the \
                 systemd credential `{CREDENTIAL_NAME}`. A service is never prompted."
            ),
            CredentialError::BadFd { fd, reason } => {
                write!(f, "--passphrase-fd {fd}: {reason}")
            }
            CredentialError::Read(detail) => {
                write!(f, "the wallet passphrase could not be read: {detail}")
            }
            CredentialError::Empty => write!(f, "the wallet passphrase is empty"),
            CredentialError::Length { min, max } => write!(
                f,
                "the wallet passphrase must be {min} to {max} bytes; longer input is \
                 refused, never cut"
            ),
            CredentialError::ConfirmationMismatch => write!(
                f,
                "the two passphrases entered differ. Nothing was created."
            ),
            CredentialError::Aborted => {
                write!(
                    f,
                    "the passphrase prompt was interrupted. Nothing was changed."
                )
            }
            CredentialError::Unsupported(what) => write!(f, "{what}"),
        }
    }
}

impl std::error::Error for CredentialError {}

/// Choose the one source for `need`, reading nothing. With no need, any
/// supplied source is refused and no prompt is shown.
pub fn select(
    sources: &Sources,
    need: Option<PassphrasePurpose>,
) -> Result<Option<Source>, CredentialError> {
    let file = sources.credential_file();
    let file_present = file.as_ref().is_some_and(|f| f.exists());
    if need.is_none() {
        if sources.fd.is_some() {
            return Err(CredentialError::NotNeeded {
                source: "--passphrase-fd",
            });
        }
        if file_present {
            return Err(CredentialError::NotNeeded {
                source: "systemd credential",
            });
        }
        return Ok(None);
    }
    match (sources.fd, file) {
        (Some(_), Some(_)) if file_present => Err(CredentialError::Conflict),
        (Some(fd), _) => Ok(Some(Source::Fd(fd))),
        (None, Some(f)) if file_present => Ok(Some(Source::CredentialFile(f))),
        (None, Some(f)) => Err(CredentialError::CredentialMissing {
            path: f.display().to_string(),
        }),
        (None, None) if sources.stdin_is_terminal => Ok(Some(Source::Terminal)),
        (None, None) => Err(CredentialError::Required),
    }
}

/// The passphrase for `need`, from the one source [`select`] chooses: `None`
/// when the wallet needs none. Read exactly once.
pub fn obtain(
    sources: &Sources,
    need: Option<PassphrasePurpose>,
) -> Result<Option<Passphrase>, CredentialError> {
    let Some(purpose) = need else {
        select(sources, None)?;
        return Ok(None);
    };
    let bytes = match select(sources, need)? {
        None => return Err(CredentialError::Required),
        Some(Source::Fd(fd)) => read_fd(fd)?,
        Some(Source::CredentialFile(path)) => read_file(&path)?,
        Some(Source::Terminal) => prompt(purpose)?,
    };
    passphrase(bytes, purpose).map(Some)
}

/// Wrap `bytes` with the length rule for `purpose`.
fn passphrase(
    bytes: Zeroizing<Vec<u8>>,
    purpose: PassphrasePurpose,
) -> Result<Passphrase, CredentialError> {
    if bytes.is_empty() {
        return Err(CredentialError::Empty);
    }
    // `Passphrase` takes ownership of a plain Vec and wipes it from then on;
    // this moves the allocation, it does not copy it.
    let mut bytes = bytes;
    let owned = std::mem::take(&mut *bytes);
    let p = match purpose {
        PassphrasePurpose::Unlock => Passphrase::for_unlock(owned),
        PassphrasePurpose::Set => Passphrase::for_setting(owned),
    };
    p.map_err(|_| CredentialError::Length {
        min: match purpose {
            PassphrasePurpose::Unlock => PASSPHRASE_MIN_UNLOCK_BYTES,
            PassphrasePurpose::Set => PASSPHRASE_MIN_SET_BYTES,
        },
        max: PASSPHRASE_MAX_BYTES,
    })
}

/// Read a descriptor or credential to end of file, bounded, and remove one
/// line ending: a single trailing `\n` or `\r\n`. Nothing else is trimmed —
/// not a second newline, not a lone `\r`. Too-long input is refused, never
/// cut.
pub fn read_bounded(mut r: impl Read) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    // Allocated once at its final size, so no growth leaves an unwiped copy.
    let mut buf = Zeroizing::new(vec![0u8; READ_LIMIT]);
    let mut n = 0;
    while n < READ_LIMIT {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CredentialError::Read(e.kind().to_string())),
        }
    }
    if n == READ_LIMIT {
        return Err(CredentialError::Length {
            min: PASSPHRASE_MIN_UNLOCK_BYTES,
            max: PASSPHRASE_MAX_BYTES,
        });
    }
    if n > 0 && buf[n - 1] == b'\n' {
        n -= 1;
        if n > 0 && buf[n - 1] == b'\r' {
            n -= 1;
        }
    }
    // Wipe the tail before shortening, so it is not left behind in capacity
    // that `truncate` would no longer cover.
    buf[n..].iter_mut().for_each(|b| *b = 0);
    buf.truncate(n);
    Ok(buf)
}

fn read_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    let f = std::fs::File::open(path)
        .map_err(|e| CredentialError::Read(format!("systemd credential: {}", e.kind())))?;
    read_bounded(f)
}

#[cfg(unix)]
fn stdin_is_terminal() -> bool {
    // SAFETY: isatty only inspects the descriptor.
    unsafe { libc::isatty(0) == 1 }
}

// OPEN-6: on Windows this must be a real test, not a constant. `select()`
// only reaches `Source::Terminal` when this is true, so a `false` here makes
// the prompt unreachable however well it is implemented.
#[cfg(windows)]
fn stdin_is_terminal() -> bool {
    terminal::is_console()
}

#[cfg(all(not(unix), not(windows)))]
fn stdin_is_terminal() -> bool {
    false
}

#[cfg(unix)]
fn read_fd(fd: i32) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    use std::os::fd::FromRawFd;
    if fd == 1 || fd == 2 {
        return Err(CredentialError::BadFd {
            fd,
            reason: "standard output and standard error cannot carry a passphrase",
        });
    }
    if fd < 0 {
        return Err(CredentialError::BadFd {
            fd,
            reason: "not a descriptor",
        });
    }
    // SAFETY: fcntl(F_GETFD) only queries whether the descriptor is open.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return Err(CredentialError::BadFd {
            fd,
            reason: "not an open descriptor",
        });
    }
    // SAFETY: isatty only inspects the descriptor.
    if unsafe { libc::isatty(fd) } == 1 {
        return Err(CredentialError::BadFd {
            fd,
            reason: "is a terminal, where input would be echoed; omit --passphrase-fd \
                     to be prompted without echo",
        });
    }
    // SAFETY: the descriptor is open (checked above) and was handed to this
    // process for the passphrase. It is read once, then closed — except stdin,
    // which is left open for the process.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    if fd == 0 {
        let file = std::mem::ManuallyDrop::new(file);
        read_bounded(&*file)
    } else {
        read_bounded(file)
    }
}

#[cfg(not(unix))]
fn read_fd(_fd: i32) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    Err(CredentialError::Unsupported(
        "--passphrase-fd is not available on this platform (OPEN-6)",
    ))
}

#[cfg(all(not(unix), not(windows)))]
fn prompt(_purpose: PassphrasePurpose) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    Err(CredentialError::Unsupported(
        "a passphrase prompt is not available on this platform (OPEN-6)",
    ))
}

/// Prompt on the console with echo off; for a passphrase being set, twice.
/// Mirrors the Unix arm exactly, including the confirmation rule.
#[cfg(windows)]
fn prompt(purpose: PassphrasePurpose) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    match purpose {
        PassphrasePurpose::Unlock => terminal::read_line("Wallet passphrase: "),
        PassphrasePurpose::Set => {
            let first = terminal::read_line("New wallet passphrase: ")?;
            let second = terminal::read_line("Repeat the new wallet passphrase: ")?;
            if *first != *second {
                return Err(CredentialError::ConfirmationMismatch);
            }
            Ok(first)
        }
    }
}

/// Prompt on the terminal with echo off; for a passphrase being set, twice.
#[cfg(unix)]
fn prompt(purpose: PassphrasePurpose) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    match purpose {
        PassphrasePurpose::Unlock => terminal::read_line("Wallet passphrase: "),
        PassphrasePurpose::Set => {
            let first = terminal::read_line("New wallet passphrase: ")?;
            let second = terminal::read_line("Repeat the new wallet passphrase: ")?;
            if *first != *second {
                return Err(CredentialError::ConfirmationMismatch);
            }
            Ok(first)
        }
    }
}

#[cfg(unix)]
mod terminal {
    use std::io::Write;

    use zeroize::Zeroizing;

    use super::CredentialError;
    use crate::econ_wallet_store::PASSPHRASE_MAX_BYTES;

    /// The terminal's settings, put back when dropped — on success, on every
    /// error return, on unwind, and on Ctrl-C, which is read as a byte rather
    /// than delivered as a signal while the prompt is up.
    struct Restore {
        saved: libc::termios,
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: restores settings read from the same descriptor.
            unsafe {
                libc::tcsetattr(0, libc::TCSAFLUSH, &self.saved);
            }
        }
    }

    fn raw() -> Result<Restore, CredentialError> {
        // SAFETY: a zeroed termios is a valid out-parameter for tcgetattr.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: fd 0 is a terminal (checked by the caller); `t` is valid.
        if unsafe { libc::tcgetattr(0, &mut t) } != 0 {
            return Err(CredentialError::Read(
                "cannot read terminal settings".into(),
            ));
        }
        let restore = Restore { saved: t };
        // No echo, byte at a time, and Ctrl-C / Ctrl-\ / Ctrl-Z as bytes, so
        // the settings are always restored by this process.
        t.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG | libc::IEXTEN);
        t.c_cc[libc::VMIN] = 1;
        t.c_cc[libc::VTIME] = 0;
        // SAFETY: as above.
        if unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &t) } != 0 {
            return Err(CredentialError::Read(
                "cannot turn terminal echo off".into(),
            ));
        }
        Ok(restore)
    }

    fn read_byte() -> Result<Option<u8>, CredentialError> {
        let mut b = 0u8;
        loop {
            // SAFETY: reads one byte into a valid one-byte buffer.
            let n = unsafe { libc::read(0, (&mut b as *mut u8).cast(), 1) };
            match n {
                1 => return Ok(Some(b)),
                0 => return Ok(None),
                _ if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {
                    continue;
                }
                _ => {
                    return Err(CredentialError::Read(
                        std::io::Error::last_os_error().kind().to_string(),
                    ));
                }
            }
        }
    }

    /// One line, without echo, as raw bytes. Backspace removes the last
    /// character, Ctrl-U the whole line; Ctrl-C, Ctrl-\, Ctrl-Z, or Ctrl-D on
    /// an empty line abort. Over-long input is read to the end of the line and
    /// refused, never cut.
    pub(super) fn read_line(label: &str) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
        let mut err = std::io::stderr();
        let _ = write!(err, "{label}");
        let _ = err.flush();
        let restore = raw()?;
        let mut line = Zeroizing::new(Vec::with_capacity(PASSPHRASE_MAX_BYTES));
        let mut too_long = false;
        let outcome = loop {
            let Some(b) = read_byte()? else {
                break Err(CredentialError::Aborted);
            };
            match b {
                b'\r' | b'\n' => break Ok(()),
                0x03 | 0x1c | 0x1a => break Err(CredentialError::Aborted),
                0x04 if line.is_empty() => break Err(CredentialError::Aborted),
                0x04 => break Ok(()),
                0x7f | 0x08 => {
                    // Remove one whole UTF-8 character.
                    while line.last().is_some_and(|c| c & 0xc0 == 0x80) {
                        line.pop();
                    }
                    line.pop();
                }
                // The cleared bytes stay in the reserved capacity, which is
                // wiped when `line` is dropped.
                0x15 => line.clear(),
                _ if line.len() < PASSPHRASE_MAX_BYTES => line.push(b),
                _ => too_long = true,
            }
        };
        drop(restore);
        let _ = writeln!(err);
        outcome?;
        if too_long {
            return Err(CredentialError::Length {
                min: crate::econ_wallet_store::PASSPHRASE_MIN_UNLOCK_BYTES,
                max: PASSPHRASE_MAX_BYTES,
            });
        }
        Ok(line)
    }
}

/// The Windows arm of OPEN-6. Mirrors the Unix `terminal` module: same
/// function names, same control-byte rules, same RAII restore. The console is
/// read as UTF-16 and encoded to UTF-8, so a passphrase has the same bytes it
/// would have on Unix; `ReadFile` would deliver the console code page instead.
#[cfg(windows)]
mod terminal {
    use std::io::Write;

    use zeroize::{Zeroize, Zeroizing};

    use super::CredentialError;
    use crate::econ_wallet_store::PASSPHRASE_MAX_BYTES;

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode,
        GetStdHandle, ReadConsoleW, STD_INPUT_HANDLE, SetConsoleMode,
    };

    /// Standard input, the same stream the Unix arm reads as descriptor 0.
    /// `CONIN$` is deliberately not used: when stdin is redirected this must
    /// report "not a console" so `select()` refuses rather than prompting.
    fn stdin_handle() -> HANDLE {
        // SAFETY: returns a handle or INVALID_HANDLE_VALUE; both are checked.
        unsafe { GetStdHandle(STD_INPUT_HANDLE) }
    }

    /// True only for an interactive console. `GetConsoleMode` fails for a
    /// pipe, a file or a closed handle, which is exactly the test wanted.
    pub(super) fn is_console() -> bool {
        let h = stdin_handle();
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut mode: CONSOLE_MODE = 0;
        // SAFETY: `h` is a checked handle; `mode` is a valid out-parameter.
        unsafe { GetConsoleMode(h, &mut mode) != 0 }
    }

    /// The console's input mode, put back when dropped — on every error
    /// return, on unwind, and on Ctrl-C, which is read as a character rather
    /// than delivered as an event while the prompt is up.
    ///
    /// `Drop` is the fallback, not the contract. The success path calls
    /// [`Restore::restore_checked`] so a failed restore is reported instead of
    /// being discarded, which is what `Drop` is forced to do: it cannot return
    /// a result and must not panic.
    ///
    /// Neither path can help if the process is killed outright — `TerminateProcess`,
    /// a power loss, or a host that stops scheduling us. **Console-mode
    /// restoration is not guaranteed after abrupt termination**, and nothing
    /// here should be read as claiming otherwise. A console left with echo off
    /// is recovered by closing it or by `reset`-equivalent host behaviour.
    struct Restore {
        h: HANDLE,
        saved: CONSOLE_MODE,
        done: bool,
    }

    impl Restore {
        /// Put the mode back and say whether it worked. Idempotent: once this
        /// has run, `Drop` does nothing.
        fn restore_checked(&mut self) -> Result<(), CredentialError> {
            if self.done {
                return Ok(());
            }
            self.done = true;
            // SAFETY: restores a mode read from the same handle.
            if unsafe { SetConsoleMode(self.h, self.saved) } == 0 {
                return Err(CredentialError::Read(
                    "cannot restore console settings".into(),
                ));
            }
            Ok(())
        }
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            if self.done {
                return;
            }
            // Best effort only: a failure here cannot be reported, so the
            // success path never relies on it.
            // SAFETY: restores a mode read from the same handle.
            unsafe {
                SetConsoleMode(self.h, self.saved);
            }
        }
    }

    fn raw() -> Result<Restore, CredentialError> {
        let h = stdin_handle();
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return Err(CredentialError::Read("cannot open the console".into()));
        }
        let mut saved: CONSOLE_MODE = 0;
        // SAFETY: `h` is a checked handle; `saved` is a valid out-parameter.
        if unsafe { GetConsoleMode(h, &mut saved) } == 0 {
            return Err(CredentialError::Read("cannot read console settings".into()));
        }
        let restore = Restore {
            h,
            saved,
            done: false,
        };
        // No echo, character at a time, and Ctrl-C as input rather than an
        // event, so the mode is always restored by this process.
        let mode = saved & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT);
        // SAFETY: as above.
        if unsafe { SetConsoleMode(h, mode) } == 0 {
            return Err(CredentialError::Read("cannot turn console echo off".into()));
        }
        Ok(restore)
    }

    /// One UTF-16 code unit, or `None` at end of input.
    ///
    /// The unit is held in a single stack variable that is wiped with a
    /// volatile write on **every** path — success, end of input and error —
    /// before returning, so no copy of a typed character is left in this
    /// frame. The returned value moves into the caller's zeroizing buffer.
    fn read_unit(h: HANDLE) -> Result<Option<u16>, CredentialError> {
        let mut unit: u16 = 0;
        let mut read: u32 = 0;
        // SAFETY: a one-unit buffer, a matching count, and a null input
        // control record, which `ReadConsoleW` accepts.
        let ok = unsafe {
            ReadConsoleW(
                h,
                (&mut unit as *mut u16).cast(),
                1,
                &mut read,
                core::ptr::null(),
            )
        };
        if ok == 0 {
            unit.zeroize();
            return Err(CredentialError::Read(
                std::io::Error::last_os_error().kind().to_string(),
            ));
        }
        if read == 0 {
            unit.zeroize();
            return Ok(None);
        }
        let out = unit;
        unit.zeroize();
        Ok(Some(out))
    }

    /// One line, without echo, as UTF-8 bytes. Backspace removes the last
    /// character, Ctrl-U the whole line; Ctrl-C, Ctrl-Z, or Ctrl-D on an empty
    /// line abort. Over-long input is read to the end of the line and refused,
    /// never cut.
    pub(super) fn read_line(label: &str) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
        let mut err = std::io::stderr();
        let _ = write!(err, "{label}");
        let _ = err.flush();
        let mut restore = raw()?;
        let h = restore.h;
        // Allocated once at its final size, so no growth leaves an unwiped
        // copy. One unit yields at least one UTF-8 byte, so this bound also
        // bounds the encoded length.
        let mut units: Zeroizing<Vec<u16>> =
            Zeroizing::new(Vec::with_capacity(PASSPHRASE_MAX_BYTES));
        let mut too_long = false;
        let outcome = loop {
            let unit = match read_unit(h) {
                Ok(Some(u)) => u,
                Ok(None) => break Err(CredentialError::Aborted),
                Err(e) => break Err(e),
            };
            match unit {
                0x0d | 0x0a => break Ok(()),
                0x03 | 0x1c | 0x1a => break Err(CredentialError::Aborted),
                0x04 if units.is_empty() => break Err(CredentialError::Aborted),
                0x04 => break Ok(()),
                0x08 | 0x7f => {
                    // Remove one whole character: a trailing low surrogate
                    // takes its high surrogate with it.
                    if units.last().is_some_and(|u| (0xdc00..0xe000).contains(u)) {
                        units.pop();
                    }
                    units.pop();
                }
                // The cleared units stay in the reserved capacity, which is
                // wiped when `units` is dropped.
                0x15 => units.clear(),
                _ if units.len() < PASSPHRASE_MAX_BYTES => units.push(unit),
                _ => too_long = true,
            }
        };
        // Put the console back and *check* it, rather than leaving it to
        // `Drop`, which cannot report a failure. The input outcome is reported
        // first because it is the cause; a restore failure is reported after,
        // because it still means no passphrase is returned.
        let restored = restore.restore_checked();
        let _ = writeln!(err);
        outcome?;
        restored?;

        // Encode to UTF-8. Capacity covers the worst case (three bytes per
        // unit) so the push below never reallocates and leaves no copy behind.
        //
        // `scratch` is a zeroizing holder, not a bare array: the `?` on
        // malformed UTF-16 below returns early, and `Drop` must still wipe the
        // partial character. `units` and `line` are likewise wiped on every
        // path, including unwind.
        let mut line: Zeroizing<Vec<u8>> =
            Zeroizing::new(Vec::with_capacity(PASSPHRASE_MAX_BYTES * 3 + 4));
        let mut scratch: Zeroizing<[u8; 4]> = Zeroizing::new([0u8; 4]);
        for decoded in char::decode_utf16(units.iter().copied()) {
            // An unpaired surrogate cannot be encoded. The error names no
            // input and carries no bytes.
            let c = decoded.map_err(|_| CredentialError::Read("invalid console input".into()))?;
            line.extend_from_slice(c.encode_utf8(&mut scratch[..]).as_bytes());
        }

        if too_long || line.len() > PASSPHRASE_MAX_BYTES {
            return Err(CredentialError::Length {
                min: crate::econ_wallet_store::PASSPHRASE_MIN_UNLOCK_BYTES,
                max: PASSPHRASE_MAX_BYTES,
            });
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let d =
            std::env::temp_dir().join(format!("vltr_cred_{tag}_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn read(b: &[u8]) -> Result<Vec<u8>, CredentialError> {
        read_bounded(b).map(|z| z.to_vec())
    }

    const UNLOCK: Option<PassphrasePurpose> = Some(PassphrasePurpose::Unlock);
    const SET: Option<PassphrasePurpose> = Some(PassphrasePurpose::Set);

    #[test]
    fn exactly_one_lf_or_crlf_is_removed() {
        assert_eq!(read(b"abc\n").unwrap(), b"abc");
        assert_eq!(read(b"abc\r\n").unwrap(), b"abc");
        assert_eq!(
            read(b"abc\r").unwrap(),
            b"abc\r",
            "a lone CR is not a line ending"
        );
        assert_eq!(read(b"abc\n\n").unwrap(), b"abc\n", "only one newline");
        assert_eq!(read(b"abc\r\n\r\n").unwrap(), b"abc\r\n", "only one CRLF");
        assert_eq!(read(b"abc\n\r").unwrap(), b"abc\n\r");
        assert_eq!(read(b"\r\n").unwrap(), b"");
        assert_eq!(
            read(b" abc \t").unwrap(),
            b" abc \t",
            "nothing else trimmed"
        );
        assert_eq!(read(b"").unwrap(), b"");
        assert_eq!(read(b"\n").unwrap(), b"");
    }

    #[test]
    fn bytes_are_kept_exactly_without_normalisation() {
        // "é" precomposed and decomposed stay different byte strings.
        assert_eq!(read("\u{e9}".as_bytes()).unwrap(), "\u{e9}".as_bytes());
        assert_eq!(read("e\u{301}".as_bytes()).unwrap(), "e\u{301}".as_bytes());
        assert_eq!(read(&[0xff, 0x00, 0x80]).unwrap(), vec![0xff, 0x00, 0x80]);
    }

    /// The 1,024-byte boundary with every accepted line ending, through the
    /// whole path (read, line ending, length rule) for both purposes.
    #[test]
    fn the_1024_byte_boundary_with_each_line_ending() {
        let judge = |input: &[u8], purpose| {
            read_bounded(input).and_then(|b| passphrase(b, purpose).map(|_| ()))
        };
        for purpose in [PassphrasePurpose::Unlock, PassphrasePurpose::Set] {
            for (payload, ok) in [
                (PASSPHRASE_MAX_BYTES, true),
                (PASSPHRASE_MAX_BYTES + 1, false),
            ] {
                for ending in [&b""[..], b"\n", b"\r\n"] {
                    let mut input = vec![b'p'; payload];
                    input.extend_from_slice(ending);
                    let r = judge(&input, purpose);
                    assert_eq!(r.is_ok(), ok, "{payload} + {ending:?} ({purpose:?}): {r:?}");
                    if !ok {
                        assert!(matches!(r, Err(CredentialError::Length { .. })), "{r:?}");
                    }
                }
            }
        }
        // The accepted 1,024 bytes come back whole, not cut.
        let mut input = vec![b'p'; PASSPHRASE_MAX_BYTES];
        input.extend_from_slice(b"\r\n");
        assert_eq!(read(&input).unwrap(), vec![b'p'; PASSPHRASE_MAX_BYTES]);
        // 1,025 + CRLF is exactly the read limit: refused while reading.
        assert_eq!(PASSPHRASE_MAX_BYTES + 1 + 2, READ_LIMIT);
        let mut input = vec![b'p'; PASSPHRASE_MAX_BYTES + 1];
        input.extend_from_slice(b"\r\n");
        assert!(matches!(read(&input), Err(CredentialError::Length { .. })));
        // 1,024 + LF + LF: one newline removed, 1,025 left, refused.
        let mut input = vec![b'p'; PASSPHRASE_MAX_BYTES];
        input.extend_from_slice(b"\n\n");
        assert_eq!(read(&input).unwrap().len(), PASSPHRASE_MAX_BYTES + 1);
        assert!(judge(&input, PassphrasePurpose::Unlock).is_err());
    }

    #[test]
    fn overlength_is_refused_never_cut() {
        let max = vec![b'a'; PASSPHRASE_MAX_BYTES];
        assert_eq!(read(&max).unwrap().len(), PASSPHRASE_MAX_BYTES);
        let mut crlf = max.clone();
        crlf.extend_from_slice(b"\r\n");
        assert_eq!(read(&crlf).unwrap().len(), PASSPHRASE_MAX_BYTES);
        // Read to the bound, then refused by the length rule.
        for n in [PASSPHRASE_MAX_BYTES + 1, PASSPHRASE_MAX_BYTES + 2] {
            let b = read(&vec![b'a'; n]).unwrap();
            assert!(matches!(
                passphrase(Zeroizing::new(b), PassphrasePurpose::Unlock),
                Err(CredentialError::Length { .. })
            ));
        }
        // Past the read bound: refused while reading.
        for n in [READ_LIMIT, READ_LIMIT + 1, 1 << 20] {
            assert!(matches!(
                read(&vec![b'a'; n]),
                Err(CredentialError::Length { .. })
            ));
        }
    }

    #[test]
    fn the_length_rule_follows_the_purpose() {
        let p = |b: &[u8], purpose| passphrase(Zeroizing::new(b.to_vec()), purpose);
        assert_eq!(
            p(b"", PassphrasePurpose::Unlock).unwrap_err(),
            CredentialError::Empty
        );
        assert_eq!(
            p(b"", PassphrasePurpose::Set).unwrap_err(),
            CredentialError::Empty
        );
        assert!(p(b"x", PassphrasePurpose::Unlock).is_ok());
        assert_eq!(
            p(b"eleven byte", PassphrasePurpose::Set).unwrap_err(),
            CredentialError::Length { min: 12, max: 1024 }
        );
        assert!(p(b"twelve bytes", PassphrasePurpose::Set).is_ok());
    }

    #[test]
    fn precedence_and_conflicts_are_deterministic() {
        let dir = scratch("select");
        let empty = scratch("select_empty");
        std::fs::write(dir.join(CREDENTIAL_NAME), b"x").unwrap();
        let src = |fd, cd: Option<&PathBuf>, tty| Sources {
            fd,
            credentials_directory: cd.cloned(),
            stdin_is_terminal: tty,
        };
        for tty in [false, true] {
            // Descriptor alone.
            assert_eq!(
                select(&src(Some(3), None, tty), UNLOCK),
                Ok(Some(Source::Fd(3)))
            );
            // Credential alone.
            assert_eq!(
                select(&src(None, Some(&dir), tty), UNLOCK),
                Ok(Some(Source::CredentialFile(dir.join(CREDENTIAL_NAME))))
            );
            // Both: refused.
            assert_eq!(
                select(&src(Some(0), Some(&dir), tty), SET),
                Err(CredentialError::Conflict)
            );
            // The variable without the file: refused, never a prompt.
            assert!(matches!(
                select(&src(None, Some(&empty), tty), UNLOCK),
                Err(CredentialError::CredentialMissing { .. })
            ));
            // ...unless a descriptor was given, which is then the only source.
            assert_eq!(
                select(&src(Some(4), Some(&empty), tty), UNLOCK),
                Ok(Some(Source::Fd(4)))
            );
        }
        // The prompt only at a terminal; otherwise refused at once.
        assert_eq!(
            select(&src(None, None, true), UNLOCK),
            Ok(Some(Source::Terminal))
        );
        assert_eq!(
            select(&src(None, None, false), UNLOCK),
            Err(CredentialError::Required)
        );
        assert_eq!(
            obtain(&src(None, None, false), SET).err(),
            Some(CredentialError::Required)
        );
    }

    #[test]
    fn a_wallet_without_a_passphrase_reads_no_source_and_refuses_a_supplied_one() {
        let dir = scratch("notneeded");
        let empty = scratch("notneeded_empty");
        std::fs::write(dir.join(CREDENTIAL_NAME), b"x").unwrap();
        let s = |fd, cd: Option<&PathBuf>| Sources {
            fd,
            credentials_directory: cd.cloned(),
            stdin_is_terminal: true,
        };
        assert!(matches!(
            obtain(&s(Some(0), None), None),
            Err(CredentialError::NotNeeded { .. })
        ));
        assert!(matches!(
            obtain(&s(None, Some(&dir)), None),
            Err(CredentialError::NotNeeded { .. })
        ));
        // A terminal, or an empty credentials directory, is not a supplied
        // passphrase: nothing is prompted and nothing refused.
        assert!(obtain(&s(None, None), None).unwrap().is_none());
        assert!(obtain(&s(None, Some(&empty)), None).unwrap().is_none());
    }

    #[test]
    fn a_credential_file_is_read_bounded() {
        let dir = scratch("credfile");
        std::fs::write(dir.join(CREDENTIAL_NAME), b"synthetic credential\n").unwrap();
        let s = Sources {
            fd: None,
            credentials_directory: Some(dir.clone()),
            stdin_is_terminal: false,
        };
        assert!(obtain(&s, UNLOCK).unwrap().is_some());
        assert!(obtain(&s, SET).unwrap().is_some());
        std::fs::write(dir.join(CREDENTIAL_NAME), b"\n").unwrap();
        assert_eq!(obtain(&s, UNLOCK).err(), Some(CredentialError::Empty));
        std::fs::write(dir.join(CREDENTIAL_NAME), vec![b'a'; 4096]).unwrap();
        assert!(matches!(
            obtain(&s, UNLOCK),
            Err(CredentialError::Length { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_is_read_to_end_of_file_and_bad_ones_are_refused() {
        let mut fds = [0i32; 2];
        // SAFETY: a valid two-element array for pipe(2).
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (r, w) = (fds[0], fds[1]);
        let msg = b"synthetic fd passphrase\r\n";
        // SAFETY: writes from a valid buffer to the pipe's write end.
        assert_eq!(
            unsafe { libc::write(w, msg.as_ptr().cast(), msg.len()) },
            msg.len() as isize
        );
        // SAFETY: closes the write end this test owns.
        unsafe { libc::close(w) };
        assert_eq!(&read_fd(r).unwrap()[..], b"synthetic fd passphrase");
        // (Whether `r` is closed is not checked here: in a parallel test run
        // another thread may already have reused the number.)
        for fd in [1, 2, -1] {
            assert!(matches!(read_fd(fd), Err(CredentialError::BadFd { .. })));
        }
    }

    #[test]
    fn messages_name_the_sources_and_no_secret() {
        for e in [
            CredentialError::Required,
            CredentialError::Conflict,
            CredentialError::NotNeeded {
                source: "--passphrase-fd",
            },
            CredentialError::CredentialMissing {
                path: "/run/c/x".into(),
            },
            CredentialError::ConfirmationMismatch,
        ] {
            let t = e.to_string();
            assert!(t.len() > 30, "{t}");
        }
        assert!(
            CredentialError::Required
                .to_string()
                .contains("--passphrase-fd")
        );
        assert!(
            CredentialError::Required
                .to_string()
                .contains(CREDENTIAL_NAME)
        );
    }

    // ---- OPEN-6: Windows console credential input -------------------------
    //
    // These run unattended. They cannot prove that echo is off on a real
    // console, that the mode is restored after a real Ctrl-C, or that a
    // non-ASCII passphrase typed at a real keyboard round-trips — those need
    // a human at a console and are listed separately in the package as
    // requiring observed validation. What they do prove is that the OPEN-6
    // stubs are gone, that detection is wired to the OS rather than a
    // constant, and that no path falls back to a plaintext wallet.

    /// Console detection must be a real test, not the old `false`. Compared
    /// against a direct probe so the assertion holds whether or not the test
    /// runner happens to have a console.
    #[cfg(windows)]
    #[test]
    fn windows_console_detection_is_wired_not_constant() {
        use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Console::{
            CONSOLE_MODE, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
        };
        // SAFETY: the handle is checked before use.
        let h: HANDLE = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let expected = if h.is_null() || h == INVALID_HANDLE_VALUE {
            false
        } else {
            let mut mode: CONSOLE_MODE = 0;
            // SAFETY: valid handle and out-parameter.
            unsafe { GetConsoleMode(h, &mut mode) != 0 }
        };
        assert_eq!(
            stdin_is_terminal(),
            expected,
            "stdin_is_terminal() must follow the OS, not a constant"
        );
    }

    /// Negative control for OPEN-6. The removed stub returned
    /// `Unsupported(... OPEN-6)` unconditionally; the implementation must
    /// not. Only meaningful without a console, because with one the prompt
    /// would block waiting for a human.
    #[cfg(windows)]
    #[test]
    fn windows_prompt_is_no_longer_the_open6_stub() {
        if stdin_is_terminal() {
            eprintln!("skipped: a console is attached; see the observed-validation list");
            return;
        }
        match prompt(PassphrasePurpose::Unlock) {
            Err(CredentialError::Unsupported(m)) => {
                panic!("OPEN-6 stub still present: {m}")
            }
            Err(_) => {}
            Ok(_) => panic!("a passphrase was returned with no console attached"),
        }
    }

    /// With no console and no other source, the answer is `Required` — never
    /// an unencrypted wallet, and never a silently empty passphrase.
    #[cfg(windows)]
    #[test]
    fn windows_without_a_console_never_falls_back() {
        let s = Sources {
            fd: None,
            credentials_directory: None,
            stdin_is_terminal: false,
        };
        assert!(matches!(
            select(&s, Some(PassphrasePurpose::Set)),
            Err(CredentialError::Required)
        ));
    }

    /// The prompt is reachable once a console is reported, which the old
    /// hard-coded `false` made impossible however the prompt was written.
    #[cfg(windows)]
    #[test]
    fn windows_terminal_source_is_selectable() {
        let s = Sources {
            fd: None,
            credentials_directory: None,
            stdin_is_terminal: true,
        };
        assert!(matches!(
            select(&s, Some(PassphrasePurpose::Unlock)),
            Ok(Some(Source::Terminal))
        ));
    }
}
