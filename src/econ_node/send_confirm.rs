//! PER-TRANSACTION CONFIRMATION -- the operator's own approval of one transfer.
//!
//! M-14's listener (`send_boundary`) establishes WHO connected, and
//! `send_attribution` decides WHETHER that principal is allowed to ask. Neither
//! answers the question this module exists for:
//!
//! > A process running as an allow-listed account asked this node to sign a
//! > transfer. Did a person intend that transfer?
//!
//! Without an answer, account separation buys less than it appears to. Any
//! process running as the allow-listed account -- a compromised script, a
//! dependency's build step, anything that inherits that account -- can have the
//! wallet key used, and wallet encryption is no help because the node has
//! already been unlocked. The boundary would then be a rule about *which
//! account*, enforced perfectly, protecting nothing against the account itself.
//!
//! WHAT THIS MODULE DOES. Before anything reaches the key, the node prints the
//! transfer -- network, destination, amount, fee, total, which account asked,
//! which process -- to ITS OWN CONTROLLING TERMINAL, together with a short
//! confirmation code, and signs only if that code is typed back. The requesting
//! process cannot supply the code: it is read from the node's terminal, which
//! the peer of a Unix socket has no access to. That is the whole security
//! argument, and it is deliberately small.
//!
//! THE CODE IS NOT A SECRET. It is derived, deterministically, from a random
//! per-confirmation nonce and from every field the operator was shown. Its job
//! is not to be unguessable by the requester -- the requester cannot type it
//! wherever it is displayed -- but to make a blind approval impossible:
//!
//! - It cannot be typed before the proposal is displayed, so "press y when it
//!   asks" is not a workable instruction to give an operator in advance.
//! - It changes if ANY displayed field changes, so a code the operator copied
//!   for one transfer approves no other transfer.
//! - A line typed too late for one prompt cannot match the next one's code,
//!   because the nonce is fresh. Stale input is therefore refused rather than
//!   silently applied to a transfer nobody looked at.
//!
//! WHAT IT IS NOT. It is not a hardware wallet: the display and the key live in
//! the same process on the same machine, so malware with this node's own memory
//! can still misuse the key directly without going near this module. It is not
//! a second factor, and it does not authenticate the operator -- anyone at the
//! terminal can approve. It closes exactly one gap: a request from an
//! allow-listed account that no person asked for.
//!
//! KNOWN BOUNDED COSTS, recorded rather than hidden:
//!
//! - **The node's loop waits.** A confirmation is synchronous with the caller,
//!   so an unanswered prompt stalls that caller for up to
//!   [`CONFIRM_DEADLINE`]. The deadline is what keeps the stall bounded, and
//!   no answer REFUSES. An allow-listed account can therefore cost this node
//!   one deadline per request it sends.
//! - **One at a time.** A second confirmation while one is pending is refused,
//!   not queued: two prompts on one terminal is how an operator approves the
//!   wrong one. The cost is that a flood of requests is refused rather than
//!   served, which is the right direction.
//! - **No terminal, no signature.** If the node has no controlling terminal --
//!   a service, a daemon, a CI job -- there is nobody to ask, and the answer is
//!   a refusal. Unattended signing is not something this module can make safe,
//!   and it does not pretend to.

use crate::econ_node::send_attribution::Principal;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How many hex characters of the digest the operator types.
///
/// Six is 24 bits. This is not a secret and does not resist search -- see the
/// module note -- so the length is chosen for a person to read off a screen and
/// retype without error, not for entropy.
pub(crate) const CHALLENGE_HEX_LEN: usize = 6;

/// How long the operator has. No answer REFUSES.
pub(crate) const CONFIRM_DEADLINE: Duration = Duration::from_secs(90);

/// Typing this refuses immediately instead of waiting out the deadline.
pub(crate) const DECLINE_WORD: &str = "no";

/// Stardust as VLTR, with every one of the eight decimal places.
///
/// No thousands separators and no trailing-zero trimming: an operator
/// comparing two amounts should be comparing two strings of the same shape,
/// and `12.5` next to `12.50000000` is how a factor of ten gets past someone.
fn vltr(stardust: u64) -> String {
    let whole = stardust / crate::STARDUST_PER_VLTR;
    let frac = stardust % crate::STARDUST_PER_VLTR;
    format!("{whole}.{frac:08}")
}

/// One transfer, exactly as the operator will see it.
///
/// Every field in this struct is displayed and every field is covered by the
/// challenge. That is not a coincidence to be maintained by care: see
/// [`Proposal::canonical`], which is written so that adding a field without
/// covering it is visible at the point of the change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Proposal {
    /// The request id, so the operator can tie the prompt to a `send` they ran.
    pub(crate) id: String,
    /// The network named in the request.
    pub(crate) network: String,
    /// The destination address, in full. Never abbreviated: the middle of an
    /// address is exactly where a substitution hides.
    pub(crate) to: String,
    /// The amount, in Stardust.
    pub(crate) amount_stardust: u64,
    /// The fee, in Stardust. EXPLICIT, never an estimate -- a total the
    /// operator cannot see is a total they cannot approve, so a request that
    /// leaves the fee to policy is refused before it reaches this type.
    pub(crate) fee_stardust: u64,
    /// The account the kernel reported for the requesting process.
    pub(crate) principal: Principal,
    /// The process the kernel reported. Informational; see
    /// `send_attribution::Attribution::BoundaryVerified`.
    pub(crate) pid: i32,
    /// Fresh per confirmation. Private: a caller that could choose the nonce
    /// could choose the code, and a code chosen in advance is a code that can
    /// be given to an operator in advance.
    nonce: [u8; 16],
}

impl Proposal {
    /// A proposal with a fresh random nonce. The production constructor.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: String,
        network: String,
        to: String,
        amount_stardust: u64,
        fee_stardust: u64,
        principal: Principal,
        pid: i32,
    ) -> Self {
        use rand_core::{OsRng, RngCore};
        let mut nonce = [0u8; 16];
        OsRng.fill_bytes(&mut nonce);
        Self {
            id,
            network,
            to,
            amount_stardust,
            fee_stardust,
            principal,
            pid,
            nonce,
        }
    }

    /// The same proposal with a chosen nonce, so a control can assert on a
    /// known code. Not reachable outside this crate, and the production path
    /// never calls it.
    #[cfg(test)]
    pub(crate) fn with_nonce(
        id: String,
        network: String,
        to: String,
        amount_stardust: u64,
        fee_stardust: u64,
        principal: Principal,
        pid: i32,
        nonce: [u8; 16],
    ) -> Self {
        Self {
            id,
            network,
            to,
            amount_stardust,
            fee_stardust,
            principal,
            pid,
            nonce,
        }
    }

    /// Amount plus fee. Saturating, so a crafted pair cannot wrap the total
    /// the operator is shown into something small.
    pub(crate) fn total_stardust(&self) -> u64 {
        self.amount_stardust.saturating_add(self.fee_stardust)
    }

    /// The bytes the challenge is taken over.
    ///
    /// DESTRUCTURED, NOT FIELD-ACCESSED. Adding a field to `Proposal` without
    /// deciding whether it is covered here stops the build, which is the only
    /// reliable way to keep "everything displayed is signed over" true as the
    /// type changes.
    fn canonical(&self) -> String {
        let Proposal {
            id,
            network,
            to,
            amount_stardust,
            fee_stardust,
            principal,
            pid,
            nonce,
        } = self;
        // Tagged and newline separated so that moving a character between two
        // adjacent fields cannot produce the same bytes.
        format!(
            "veltris-send-confirm-v1\nnonce={}\nid={}\nnetwork={}\nto={}\namount={}\nfee={}\ntotal={}\nprincipal={}\npid={}\n",
            hex::encode(nonce),
            id,
            network,
            to,
            amount_stardust,
            fee_stardust,
            self.total_stardust(),
            principal,
            pid,
        )
    }

    /// The code the operator must type.
    pub(crate) fn challenge(&self) -> String {
        let digest = blake3::hash(self.canonical().as_bytes());
        digest.to_hex()[..CHALLENGE_HEX_LEN].to_string()
    }

    /// What goes to the terminal.
    pub(crate) fn display(&self) -> String {
        let bar = "=".repeat(70);
        format!(
            "{bar}\n\
             VELTRIS -- CONFIRM THIS TRANSFER\n\
             {bar}\n\
             \x20 request id     {id}\n\
             \x20 network        {network}\n\
             \x20 to             {to}\n\
             \x20 amount         {amount} VLTR\n\
             \x20 fee            {fee} VLTR\n\
             \x20 TOTAL          {total} VLTR\n\
             \x20 asked by       {principal} (pid {pid})\n\
             \n\
             \x20 This node will use its wallet key for this transfer, and for\n\
             \x20 nothing else, only if you type the code below. The process\n\
             \x20 that asked cannot type it for you.\n\
             \n\
             \x20 CONFIRMATION CODE:  {code}\n\
             \n\
             \x20 Type the code and press Enter to APPROVE.\n\
             \x20 Type \"{decline}\" to REFUSE. No answer within {secs}s REFUSES.\n\
             {bar}\n",
            bar = bar,
            id = self.id,
            network = self.network,
            to = self.to,
            amount = vltr(self.amount_stardust),
            fee = vltr(self.fee_stardust),
            total = vltr(self.total_stardust()),
            principal = self.principal,
            pid = self.pid,
            code = self.challenge(),
            decline = DECLINE_WORD,
            secs = CONFIRM_DEADLINE.as_secs(),
        )
    }
}

/// Why no signature followed.
///
/// NO VARIANT CARRIES THE CODE. These reasons travel back to the requesting
/// process, which must not learn from a refusal what it would have had to type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfirmRefusal {
    /// There is nobody to ask: no controlling terminal, or it could not be
    /// written to.
    NoOperator(String),
    /// A code was typed and it was not this transfer's.
    Mismatch,
    /// The operator refused.
    Declined,
    /// The deadline passed with no answer.
    TimedOut,
    /// Another confirmation is already on the terminal.
    AlreadyPending,
    /// The request left its fee to policy, so there is no total to show.
    FeeNotStated,
}

impl fmt::Display for ConfirmRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfirmRefusal::NoOperator(why) => write!(
                f,
                "this node has no operator to confirm the transfer with: {why}. \
                 Participant signing requires a person at the node's own terminal \
                 to approve each transfer; a node with no controlling terminal \
                 signs nothing. THE WALLET WAS NOT USED."
            ),
            ConfirmRefusal::Mismatch => write!(
                f,
                "the confirmation code typed at this node's terminal does not \
                 match this transfer. Nothing was signed. If you were approving a \
                 different transfer, that one was not approved either: each code \
                 covers one transfer only."
            ),
            ConfirmRefusal::Declined => write!(
                f,
                "the transfer was refused at this node's terminal. Nothing was \
                 signed and nothing was spent."
            ),
            ConfirmRefusal::TimedOut => write!(
                f,
                "nobody confirmed the transfer at this node's terminal within \
                 {}s, so it was REFUSED. Nothing was signed.",
                CONFIRM_DEADLINE.as_secs()
            ),
            ConfirmRefusal::AlreadyPending => write!(
                f,
                "another transfer is already waiting for confirmation at this \
                 node's terminal. One at a time: two prompts on one terminal is \
                 how the wrong transfer gets approved. Nothing was signed."
            ),
            ConfirmRefusal::FeeNotStated => write!(
                f,
                "this request leaves the fee to policy, and a transfer whose total \
                 cannot be shown cannot be confirmed: an amount approved with the \
                 fee settled afterwards is a blank cheque with a confirmation \
                 prompt drawn on it. Send it again with an explicit fee. Nothing \
                 was queued and THE WALLET WAS NOT USED."
            ),
        }
    }
}

/// Proof that a person at this node's terminal approved one specific transfer.
///
/// Unforgeable by construction, in the same way as
/// `send_attribution::Authorized`: the only constructor is [`confirm`], and
/// `_sealed` has no public value another module could supply.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Confirmed {
    request_id: String,
    challenge: String,
    _sealed: (),
}

impl Confirmed {
    /// Which request was approved. The signing path checks this against the
    /// request it is about to sign, so an approval for one id cannot be carried
    /// to another.
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }
    /// The code that was accepted. For the audit record only.
    pub(crate) fn challenge(&self) -> &str {
        &self.challenge
    }
}

/// Where the proposal is shown and the answer is read.
///
/// A trait so the controls can drive every branch without a terminal, and so
/// the one production implementation is small enough to read. Note what it
/// cannot be: nothing in the boundary's request path implements it, so a
/// requester cannot be its own confirmer.
pub(crate) trait Operator {
    /// Put the proposal in front of the operator.
    fn show(&mut self, text: &str) -> std::io::Result<()>;
    /// Read one line, or refuse within `deadline`.
    fn prompt(&mut self, deadline: Duration) -> Result<String, ConfirmRefusal>;
}

/// ONE CONFIRMATION AT A TIME, PROCESS-WIDE.
///
/// Process-wide and not per node, because the terminal is per process. Two
/// nodes in one process share one operator and one screen.
static SURFACE_BUSY: AtomicBool = AtomicBool::new(false);

struct Busy;

impl Busy {
    fn take() -> Option<Busy> {
        if SURFACE_BUSY.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(Busy)
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        SURFACE_BUSY.store(false, Ordering::SeqCst);
    }
}

/// Ask the operator, and return proof only if they approved THIS transfer.
///
/// The order matters and is asserted by the controls: the proposal is shown
/// first, and only then is anything read. A display that fails refuses without
/// reading a line -- an operator who was shown nothing has approved nothing, and
/// reading a line from a terminal that never printed the prompt would accept
/// whatever happened to be typed there.
pub(crate) fn confirm(
    op: &mut dyn Operator,
    proposal: &Proposal,
) -> Result<Confirmed, ConfirmRefusal> {
    let _busy = match Busy::take() {
        Some(b) => b,
        None => return Err(ConfirmRefusal::AlreadyPending),
    };

    op.show(&proposal.display())
        .map_err(|e| ConfirmRefusal::NoOperator(format!("the prompt could not be shown: {e}")))?;

    let typed = op.prompt(CONFIRM_DEADLINE)?;
    // Trimmed and case-folded, and NOTHING ELSE. No stripping of interior
    // characters, no "did they mean" repair: a code that needs repairing is a
    // code the operator did not read off this prompt.
    let typed = typed.trim().to_ascii_lowercase();

    if typed == DECLINE_WORD {
        return Err(ConfirmRefusal::Declined);
    }

    let expected = proposal.challenge();
    if typed == expected {
        Ok(Confirmed {
            request_id: proposal.id.clone(),
            challenge: expected,
            _sealed: (),
        })
    } else {
        Err(ConfirmRefusal::Mismatch)
    }
}

/// DOES THIS APPROVAL COVER THIS REQUEST?
///
/// The whole of the signing path's confirmation gate, as one function, because
/// the gate's surroundings are not reachable in a shipping build and a decision
/// that cannot be executed cannot be tested. `signing_trust()` forces
/// `Disabled` while `PARTICIPANT_SIGNING_ACCEPTED` is false, so the branch in
/// `validate_and_sign` that calls this never runs in a build anyone can
/// download -- and that is the point of the constant. The two halves are
/// therefore verified separately and honestly: the configuration half by the
/// `ST` controls, this half by `cf012`, and their conjunction at the call site
/// by inspection and by the hosted negative control, which is the only place
/// the constant is ever other than `false`.
///
/// NO APPROVAL AT ALL IS NOT AN APPROVAL, and an approval for another transfer
/// is not this transfer's: both are `false` here, which is the fail-closed
/// direction in a function whose `true` reaches the key.
pub(crate) fn approval_covers(confirmation: Option<&Confirmed>, request_id: &str) -> bool {
    confirmation.is_some_and(|c| c.request_id() == request_id)
}

/// The fee the operator will be shown, or a refusal.
///
/// Separated for the same reason as [`approval_covers`]: `accept_authorized_send`
/// is Unix-only, needs a bound socket and a whole node, and this rule is a
/// property of the request rather than of any of that.
pub(crate) fn fee_for_confirmation(fee_stardust: Option<u64>) -> Result<u64, ConfirmRefusal> {
    fee_stardust.ok_or(ConfirmRefusal::FeeNotStated)
}

/// The node's own controlling terminal.
///
/// `/dev/tty` and not stdin: stdin is whatever the parent handed this process,
/// and a process that launches the node can hand it a pipe it controls. The
/// controlling terminal is the one thing a socket peer cannot reach. A node
/// with no controlling terminal gets an error opening it, which is the
/// fail-closed answer rather than a fallback to stdin.
#[cfg(unix)]
pub(crate) struct TerminalOperator {
    tty: std::fs::File,
    /// A reader thread that was started for an earlier prompt and had not
    /// answered when that prompt's deadline passed. Kept rather than
    /// abandoned: a line typed late arrives here, and because the next
    /// proposal's nonce is fresh it cannot match that proposal's code, so the
    /// late line is REFUSED instead of being applied to a transfer the
    /// operator never saw.
    pending: Option<std::sync::mpsc::Receiver<std::io::Result<String>>>,
}

#[cfg(unix)]
impl TerminalOperator {
    /// Open the controlling terminal, or refuse.
    pub(crate) fn open() -> Result<Self, ConfirmRefusal> {
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|e| {
                ConfirmRefusal::NoOperator(format!(
                    "/dev/tty could not be opened ({e}), so this process has no \
                     controlling terminal"
                ))
            })?;
        Ok(Self { tty, pending: None })
    }

    fn spawn_reader(
        &self,
    ) -> Result<std::sync::mpsc::Receiver<std::io::Result<String>>, ConfirmRefusal> {
        let reader = self.tty.try_clone().map_err(|e| {
            ConfirmRefusal::NoOperator(format!("the terminal could not be read ({e})"))
        })?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut line = String::new();
            let result = std::io::BufReader::new(reader)
                .read_line(&mut line)
                .map(|_| line);
            // The receiver is gone if the prompt already gave up; that is the
            // ordinary timeout path and not an error.
            let _ = tx.send(result);
        });
        Ok(rx)
    }
}

#[cfg(unix)]
impl Operator for TerminalOperator {
    fn show(&mut self, text: &str) -> std::io::Result<()> {
        use std::io::Write;
        self.tty.write_all(text.as_bytes())?;
        self.tty.write_all(b"> ")?;
        self.tty.flush()
    }

    fn prompt(&mut self, deadline: Duration) -> Result<String, ConfirmRefusal> {
        use std::sync::mpsc::RecvTimeoutError;
        let rx = match self.pending.take() {
            Some(rx) => rx,
            None => self.spawn_reader()?,
        };
        match rx.recv_timeout(deadline) {
            Ok(Ok(line)) => Ok(line),
            Ok(Err(e)) => Err(ConfirmRefusal::NoOperator(format!(
                "the terminal could not be read ({e})"
            ))),
            Err(RecvTimeoutError::Timeout) => {
                self.pending = Some(rx);
                Err(ConfirmRefusal::TimedOut)
            }
            Err(RecvTimeoutError::Disconnected) => Err(ConfirmRefusal::NoOperator(
                "the terminal closed while waiting for an answer".to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// `SURFACE_BUSY` is process-wide and so is the test binary. Controls that
    /// call `confirm` take this first, or they refuse each other.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn nonce(byte: u8) -> [u8; 16] {
        [byte; 16]
    }

    fn proposal(amount: u64, fee: u64, n: u8) -> Proposal {
        Proposal::with_nonce(
            "9f2c4a81b6d03e57".to_string(),
            "veltris-public-testnet-1".to_string(),
            "pvltr1qq5gzsts3ts2pcuvh70erq3kt36czpuk803nc7ej7gsvwj2h96xqpvd3qtsq".to_string(),
            amount,
            fee,
            Principal::Uid(1001),
            4242,
            nonce(n),
        )
    }

    /// What the operator was shown, and what they typed back.
    struct Recorder {
        shown: Vec<String>,
        answer: Result<String, ConfirmRefusal>,
        show_fails: bool,
        prompted: usize,
    }

    impl Recorder {
        fn typing(answer: &str) -> Self {
            Self {
                shown: Vec::new(),
                answer: Ok(answer.to_string()),
                show_fails: false,
                prompted: 0,
            }
        }
        fn refusing(r: ConfirmRefusal) -> Self {
            Self {
                shown: Vec::new(),
                answer: Err(r),
                show_fails: false,
                prompted: 0,
            }
        }
        fn blind() -> Self {
            Self {
                shown: Vec::new(),
                answer: Ok("whatever was already typed".to_string()),
                show_fails: true,
                prompted: 0,
            }
        }
    }

    impl Operator for Recorder {
        fn show(&mut self, text: &str) -> std::io::Result<()> {
            if self.show_fails {
                return Err(std::io::Error::other("the terminal went away"));
            }
            self.shown.push(text.to_string());
            Ok(())
        }
        fn prompt(&mut self, _deadline: Duration) -> Result<String, ConfirmRefusal> {
            self.prompted += 1;
            self.answer.clone()
        }
    }

    // ===== CF001 =====
    /// Every field the operator is shown changes the code. A code copied from
    /// one prompt approves no other transfer.
    #[test]
    fn cf001_the_code_binds_to_every_field_shown() {
        let base = proposal(1_250_000_000, 10_000, 7);
        let code = base.challenge();

        let mut amount = base.clone();
        amount.amount_stardust += 1;
        assert_ne!(code, amount.challenge(), "the amount must change the code");

        let mut fee = base.clone();
        fee.fee_stardust += 1;
        assert_ne!(code, fee.challenge(), "the fee must change the code");

        let mut to = base.clone();
        to.to.push('q');
        assert_ne!(code, to.challenge(), "the destination must change the code");

        let mut network = base.clone();
        network.network = "veltris-private-testnet-1".to_string();
        assert_ne!(
            code,
            network.challenge(),
            "the network must change the code"
        );

        let mut id = base.clone();
        id.id = "0000000000000000".to_string();
        assert_ne!(code, id.challenge(), "the request id must change the code");

        let mut who = base.clone();
        who.principal = Principal::Uid(1002);
        assert_ne!(
            code,
            who.challenge(),
            "the asking account must change the code"
        );

        let mut pid = base.clone();
        pid.pid = 4243;
        assert_ne!(
            code,
            pid.challenge(),
            "the asking process must change the code"
        );

        assert_eq!(
            code.len(),
            CHALLENGE_HEX_LEN,
            "and the code stays short enough to retype"
        );
        assert!(
            code.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "and is lowercase hex, which is what the prompt tells the operator to type. Got {code}"
        );
    }

    // ===== CF002 =====
    /// The nonce is fresh per confirmation, so the same transfer proposed twice
    /// has two different codes. This is what makes a line typed too late for one
    /// prompt useless at the next one.
    #[test]
    fn cf002_the_same_transfer_gets_a_different_code_each_time() {
        let a = proposal(1_250_000_000, 10_000, 1);
        let b = proposal(1_250_000_000, 10_000, 2);
        assert_ne!(a.challenge(), b.challenge());

        // And the production constructor does not reuse one.
        let p1 = Proposal::new(
            "id".into(),
            "net".into(),
            "to".into(),
            1,
            1,
            Principal::Uid(1),
            1,
        );
        let p2 = Proposal::new(
            "id".into(),
            "net".into(),
            "to".into(),
            1,
            1,
            Principal::Uid(1),
            1,
        );
        assert_ne!(
            p1.challenge(),
            p2.challenge(),
            "two fresh proposals for the same transfer must not share a code"
        );
    }

    // ===== CF003 =====
    /// The code, typed back, approves -- and the approval names the one request
    /// it approved.
    #[test]
    fn cf003_the_typed_code_approves_one_request() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 3);
        let mut op = Recorder::typing(&p.challenge());
        let confirmed = confirm(&mut op, &p).expect("the operator approved");
        assert_eq!(confirmed.request_id(), p.id);
        assert_eq!(confirmed.challenge(), p.challenge());
        assert_eq!(op.shown.len(), 1, "the proposal was shown exactly once");
        assert_eq!(op.prompted, 1, "and read exactly once");
    }

    // ===== CF004 =====
    /// Anything else refuses. Including the code of a different transfer.
    #[test]
    fn cf004_a_wrong_code_refuses() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 4);
        let other = proposal(9_900_000_000, 10_000, 4);

        for typed in ["", "y", "yes", "ok", "123456", &other.challenge()] {
            let mut op = Recorder::typing(typed);
            assert_eq!(
                confirm(&mut op, &p),
                Err(ConfirmRefusal::Mismatch),
                "typing {typed:?} must not approve"
            );
        }
    }

    // ===== CF005 =====
    /// The decline word refuses without waiting out the deadline, and is
    /// reported as a refusal by the operator rather than as a wrong code --
    /// those are different events and an operator reading a log needs to tell
    /// them apart.
    #[test]
    fn cf005_the_decline_word_refuses_as_a_refusal() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 5);
        let mut op = Recorder::typing("  NO  ");
        assert_eq!(confirm(&mut op, &p), Err(ConfirmRefusal::Declined));
    }

    // ===== CF006 =====
    /// No answer REFUSES. The deadline is not advisory.
    #[test]
    fn cf006_silence_refuses() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 6);
        let mut op = Recorder::refusing(ConfirmRefusal::TimedOut);
        assert_eq!(confirm(&mut op, &p), Err(ConfirmRefusal::TimedOut));
    }

    // ===== CF007 =====
    /// A second confirmation while one is pending is REFUSED, not queued.
    #[test]
    fn cf007_a_second_confirmation_is_refused_while_one_is_pending() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 8);

        // An operator that tries to start a second confirmation from inside the
        // first one -- which is what a second request arriving mid-prompt does.
        struct Reentrant {
            inner: Proposal,
            nested: Option<ConfirmRefusal>,
        }
        impl Operator for Reentrant {
            fn show(&mut self, _text: &str) -> std::io::Result<()> {
                Ok(())
            }
            fn prompt(&mut self, _deadline: Duration) -> Result<String, ConfirmRefusal> {
                let mut second = Recorder::typing(&self.inner.challenge());
                self.nested = confirm(&mut second, &self.inner).err();
                Ok(self.inner.challenge())
            }
        }

        let mut op = Reentrant {
            inner: p.clone(),
            nested: None,
        };
        let outcome = confirm(&mut op, &p);
        assert_eq!(
            op.nested,
            Some(ConfirmRefusal::AlreadyPending),
            "the second confirmation must be refused while the first holds the terminal"
        );
        assert!(
            outcome.is_ok(),
            "and the first one still completes on its own answer"
        );

        // And the surface is free again afterwards.
        let fresh = proposal(1, 1, 9);
        let mut after = Recorder::typing(&fresh.challenge());
        assert!(
            confirm(&mut after, &fresh).is_ok(),
            "the terminal must be released when a confirmation ends"
        );
    }

    // ===== CF008 =====
    /// The prompt shows the total, not just the amount, and shows all eight
    /// decimal places of each figure.
    #[test]
    fn cf008_the_prompt_shows_amount_fee_and_total() {
        let p = proposal(1_250_000_000, 10_000, 10);
        let text = p.display();
        assert!(
            text.contains("12.50000000 VLTR"),
            "the amount. Got:\n{text}"
        );
        assert!(text.contains("0.00010000 VLTR"), "the fee. Got:\n{text}");
        assert!(text.contains("12.50010000 VLTR"), "the total. Got:\n{text}");
        assert!(text.contains(&p.to), "and the destination in full");
        assert!(text.contains(&p.challenge()), "and the code to type");
        assert!(
            text.contains("uid 1001") && text.contains("pid 4242"),
            "and who asked. Got:\n{text}"
        );
    }

    // ===== CF009 =====
    /// A total cannot be wrapped into something small by a crafted amount and
    /// fee. The operator sees a saturated total rather than a flattering one.
    #[test]
    fn cf009_the_total_cannot_wrap() {
        let p = proposal(u64::MAX, 10_000, 11);
        assert_eq!(p.total_stardust(), u64::MAX);
        assert!(
            p.display().contains(&vltr(u64::MAX)),
            "the shown total must be the saturated one"
        );
    }

    // ===== CF010 =====
    /// NO REFUSAL CARRIES THE CODE. These reasons go back to the requesting
    /// process, which must not learn from one what it would have had to type.
    #[test]
    fn cf010_no_refusal_reveals_the_code() {
        let p = proposal(1_250_000_000, 10_000, 12);
        let code = p.challenge();
        for r in [
            ConfirmRefusal::NoOperator("no tty".into()),
            ConfirmRefusal::Mismatch,
            ConfirmRefusal::Declined,
            ConfirmRefusal::TimedOut,
            ConfirmRefusal::AlreadyPending,
        ] {
            let text = format!("{r}");
            assert!(
                !text.contains(&code),
                "{r:?} must not echo the confirmation code. Got: {text}"
            );
        }
    }

    // ===== CF012 =====
    /// THE SIGNING PATH'S GATE, AS A DECISION. No approval refuses; an approval
    /// for a different request refuses; only this request's approves.
    ///
    /// This is the gate `validate_and_sign` applies under
    /// `signing = "authenticated-boundary"`. That branch is unreachable while
    /// `PARTICIPANT_SIGNING_ACCEPTED` is false, which is every shipping build, so
    /// this control reaches the decision directly rather than claiming a
    /// coverage it cannot have.
    #[test]
    fn cf012_an_approval_covers_one_request_and_no_other() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 20);
        let mut op = Recorder::typing(&p.challenge());
        let confirmed = confirm(&mut op, &p).expect("the operator approved");

        assert!(
            approval_covers(Some(&confirmed), &p.id),
            "the request that was approved must pass"
        );
        assert!(
            !approval_covers(Some(&confirmed), "0000000000000000"),
            "an approval must not carry to another request"
        );
        assert!(
            !approval_covers(None, &p.id),
            "NO APPROVAL IS NOT AN APPROVAL"
        );
    }

    // ===== CF013 =====
    /// A request that leaves the fee to policy is refused before anything is
    /// queued, because the total it would be approved on does not exist yet.
    #[test]
    fn cf013_a_fee_left_to_policy_is_refused() {
        assert_eq!(fee_for_confirmation(Some(10_000)), Ok(10_000));
        assert_eq!(
            fee_for_confirmation(None),
            Err(ConfirmRefusal::FeeNotStated),
            "an unstated fee must refuse rather than be filled in by this node"
        );
        let text = format!("{}", ConfirmRefusal::FeeNotStated);
        assert!(
            text.contains("explicit fee") && text.contains("THE WALLET WAS NOT USED"),
            "and the refusal must say what to do and what was not touched. Got: {text}"
        );
    }

    // ===== CF011 =====
    /// A prompt that could not be displayed APPROVES NOTHING, and is not
    /// followed by a read. An operator who was shown nothing has approved
    /// nothing, and a line read from a terminal that never printed the prompt is
    /// whatever happened to be sitting there.
    #[test]
    fn cf011_a_prompt_that_cannot_be_shown_reads_nothing() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let p = proposal(1_250_000_000, 10_000, 13);
        let mut op = Recorder::blind();
        match confirm(&mut op, &p) {
            Err(ConfirmRefusal::NoOperator(_)) => {}
            other => panic!("expected a refusal with no operator, got {other:?}"),
        }
        assert_eq!(
            op.prompted, 0,
            "nothing may be read when the prompt was never shown"
        );
    }
}
