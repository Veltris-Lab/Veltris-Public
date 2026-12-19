//! Faucet abuse controls and the durable ledger behind them (Phase 126 M3).
//!
//! Everything here is **pure decision logic over owned data**: no sockets, no
//! chain, no wallet. The rules that decide who gets coins are the part most
//! worth testing exhaustively, and they are testable without standing up a node.
//!
//! # Fail closed
//!
//! Every path that cannot prove a request is allowed refuses it. No branch
//! grants on error, on overflow, or on a missing record.
//!
//! # The request identifier is the primary key
//!
//! A payout is identified by a caller-supplied (or faucet-generated) request id,
//! not by its destination address. That is what makes a retry *deterministic*
//! rather than merely rate-limited: asking twice with the same id returns the
//! first answer — the same txid, no second payout — however many times a client
//! retries, and across a restart. Address and source cooldowns still apply, but
//! they are the second line, not the mechanism.
//!
//! # Duplicate payouts
//!
//! The ledger is written **before** a transaction is submitted, never after. A
//! crash in between leaves the request recorded as granted and the coins
//! unspent: one denied retry until reconciliation clears it, and nothing worse.
//! Submit-then-record turns the same crash into a second payout, and a retry
//! loop into a drain.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The configured bounds. Every one is an operator setting; none is compiled in.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// What one successful request pays out, in Stardust.
    pub payout_stardust: u64,
    /// The most any single request may pay. Separate from `payout_stardust` on
    /// purpose: it states the intended ceiling explicitly in the file.
    pub per_request_max_stardust: u64,
    /// How long one address must wait between payouts.
    pub per_address_cooldown_secs: u64,
    /// How long one source address must wait between payouts.
    pub per_ip_cooldown_secs: u64,
    /// The width of the rolling window.
    pub window_secs: u64,
    /// The most that may be paid out within any `window_secs`.
    pub window_max_stardust: u64,
    /// The most that may ever be paid out by this ledger. Zero means unbounded,
    /// which is a choice an operator has to type.
    pub lifetime_max_stardust: u64,
    /// How many audit records to retain. The ledger is append-only up to this
    /// bound, then the oldest are dropped — see [`Ledger::prune`].
    ///
    /// This is a **storage** bound, not a retention period: on a quiet faucet a
    /// count alone never expires anything. [`Limits::audit_max_age_secs`] is
    /// what bounds the time.
    pub audit_retention: usize,
    /// The oldest audit record kept, in seconds.
    ///
    /// A record identifies the address that asked and the address it came from,
    /// so how long the faucet keeps one is a privacy decision and not an
    /// implementation detail. Thirty days by default: long enough to
    /// investigate an incident weeks after it happened, short enough to be a
    /// real bound rather than a promise to tidy up later.
    ///
    /// Zero means no age bound, which leaves [`Limits::audit_retention`] as the
    /// only limit and is a choice an operator has to type.
    #[serde(default = "default_audit_max_age_secs")]
    pub audit_max_age_secs: u64,
}

/// Thirty days. Named rather than inline so the default appears once.
fn default_audit_max_age_secs() -> u64 {
    30 * 86_400
}

impl Default for Limits {
    fn default() -> Limits {
        // A day between payouts per address, an hour per source, and a lifetime
        // budget that is a fraction of the private testnet's 8,000 VLTR
        // allocation. Conservative on purpose: an operator loosening these has
        // thought about it; one who never read them is still safe.
        Limits {
            payout_stardust: 10 * crate::STARDUST_PER_VLTR,
            per_request_max_stardust: 10 * crate::STARDUST_PER_VLTR,
            per_address_cooldown_secs: 86_400,
            per_ip_cooldown_secs: 3_600,
            window_secs: 3_600,
            window_max_stardust: 200 * crate::STARDUST_PER_VLTR,
            lifetime_max_stardust: 2_000 * crate::STARDUST_PER_VLTR,
            audit_retention: 10_000,
            audit_max_age_secs: default_audit_max_age_secs(),
        }
    }
}

impl Limits {
    /// Reject a configuration that cannot behave sensibly.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.payout_stardust == 0 {
            return Err("payout_stardust must be greater than zero");
        }
        if self.payout_stardust > self.per_request_max_stardust {
            return Err("payout_stardust exceeds per_request_max_stardust");
        }
        if self.window_secs == 0 {
            return Err("window_secs must be greater than zero");
        }
        if self.window_max_stardust < self.payout_stardust {
            return Err(
                "window_max_stardust is smaller than one payout, so nothing could ever be paid",
            );
        }
        if self.lifetime_max_stardust != 0 && self.lifetime_max_stardust < self.payout_stardust {
            return Err("lifetime_max_stardust is smaller than one payout");
        }
        if self.audit_retention == 0 {
            return Err("audit_retention must be greater than zero");
        }
        // The same reasoning that bounds `audit_retention` from below bounds the
        // age: a retry arriving late in a cooldown must still find its record,
        // or it is judged a new request and the cooldown it was refused by is
        // the cooldown it then evades.
        if self.audit_max_age_secs != 0 {
            let longest = self
                .per_address_cooldown_secs
                .max(self.per_ip_cooldown_secs)
                .max(self.window_secs);
            if self.audit_max_age_secs < longest {
                return Err(
                    "audit_max_age_secs is shorter than the longest cooldown or window, so a \
                     record could be forgotten while it is still being enforced",
                );
            }
        }
        Ok(())
    }
}

/// Why a request was refused. Every variant is a *refusal*, never a failure to
/// decide — there is no "unknown" a caller might read as permission.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// This address was paid too recently.
    AddressCooldown {
        /// Seconds until it may ask again.
        retry_after_secs: u64,
    },
    /// This source address was served too recently.
    IpCooldown {
        /// Seconds until it may ask again.
        retry_after_secs: u64,
    },
    /// The rolling window is spent.
    WindowExhausted {
        /// Seconds until the oldest grant leaves the window.
        retry_after_secs: u64,
    },
    /// The lifetime budget is spent. This one never retries.
    LifetimeExhausted,
    /// The amount asked for exceeds `per_request_max_stardust`.
    AmountTooLarge,
    /// An operator has switched payouts off. Never reached by
    /// [`Ledger::decide`] — the kill switch is decided before the budget is,
    /// and this variant exists so the refusal is *audited* like any other.
    Disabled,
}

impl Refusal {
    /// A short, stable label for counters and metrics.
    pub fn label(&self) -> &'static str {
        match self {
            Refusal::AddressCooldown { .. } => "address_cooldown",
            Refusal::IpCooldown { .. } => "ip_cooldown",
            Refusal::WindowExhausted { .. } => "window_exhausted",
            Refusal::LifetimeExhausted => "lifetime_exhausted",
            Refusal::AmountTooLarge => "amount_too_large",
            Refusal::Disabled => "disabled",
        }
    }

    /// How long a caller should wait, when waiting would help.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Refusal::AddressCooldown { retry_after_secs }
            | Refusal::IpCooldown { retry_after_secs }
            | Refusal::WindowExhausted { retry_after_secs } => Some(*retry_after_secs),
            // A kill switch has no schedule. Telling a caller to come back in
            // N seconds would be inventing one.
            Refusal::LifetimeExhausted | Refusal::AmountTooLarge | Refusal::Disabled => None,
        }
    }

    /// A sentence an operator or a user can act on.
    pub fn message(&self) -> String {
        match self {
            Refusal::AddressCooldown { retry_after_secs } => {
                format!("this address was funded recently; it may ask again in {retry_after_secs}s")
            }
            Refusal::IpCooldown { retry_after_secs } => {
                format!("this source was served recently; try again in {retry_after_secs}s")
            }
            Refusal::WindowExhausted { retry_after_secs } => {
                format!("the faucet's rolling budget is spent; it refills in {retry_after_secs}s")
            }
            Refusal::LifetimeExhausted => {
                "the faucet's lifetime budget is spent and will not refill".to_string()
            }
            Refusal::AmountTooLarge => {
                "the amount requested exceeds this faucet's per-request limit".to_string()
            }
            Refusal::Disabled => {
                "this faucet's payouts have been switched off by its operator".to_string()
            }
        }
    }
}

/// What became of a payout.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Disposition {
    /// Recorded and submitted; not yet known to be on the chain.
    Granted,
    /// Seen in a block. Terminal.
    Completed,
    /// Gone from mempool and chain and past its deadline; the coins were never
    /// delivered. Terminal, and the reason an operator may want to re-fund.
    Expired,
    /// Refused. Carries the reason.
    Denied,
}

impl Disposition {
    /// A stable label for metrics.
    pub fn label(&self) -> &'static str {
        match self {
            Disposition::Granted => "granted",
            Disposition::Completed => "completed",
            Disposition::Expired => "expired",
            Disposition::Denied => "denied",
        }
    }
}

/// One durable audit record. Enough to answer "who got what, when, and why" a
/// year later without any other source.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct AuditEntry {
    /// The request identifier — the primary key.
    pub request_id: String,
    /// Unix seconds when the decision was made.
    pub at: u64,
    /// Destination address.
    pub address: String,
    /// Source the request arrived from.
    pub source: String,
    /// Stardust paid, or would have been paid.
    pub amount: u64,
    /// Transaction identity, once there is one.
    pub txid: Option<String>,
    /// What became of it.
    pub disposition: Disposition,
    /// Why it was denied, when it was.
    pub reason: Option<String>,
}

/// A payout recorded but not yet known to have reached the chain.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Pending {
    /// The request that produced it.
    pub request_id: String,
    /// The transaction identity, hex.
    pub txid: String,
    /// The signed transaction, hex — enough to re-admit after a restart.
    pub raw: String,
    /// When it was recorded.
    pub at: u64,
    /// How many times it has been re-admitted since.
    pub readmits: u32,
}

/// Counters an operator watches. Monotonic within a process lifetime and
/// persisted, so restarts do not reset the picture.
#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Counters {
    /// Requests seen, including retries and refusals.
    pub requests: u64,
    /// Requests that produced a payout.
    pub approvals: u64,
    /// Refusals by [`Refusal::label`].
    pub denials: BTreeMap<String, u64>,
    /// Payouts observed on the chain.
    pub completed: u64,
    /// Payouts that never arrived and aged out.
    pub expired: u64,
    /// Re-admissions attempted, across all restarts.
    pub rebroadcasts: u64,
    /// Reconciliation actions taken at startup, by kind.
    pub recovery: BTreeMap<String, u64>,
    /// Retries answered from the ledger instead of paying again.
    pub idempotent_replays: u64,
}

/// The durable record of everything this faucet has paid, refused, and recovered.
#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ledger {
    /// Append-only audit records, oldest first, bounded by `audit_retention`.
    entries: VecDeque<AuditEntry>,
    /// Request id → the audit record for it, so a retry is answered rather than
    /// re-paid. Pruned with `entries`, so a retry older than retention falls
    /// back to the address cooldown — which is why retention must exceed it.
    by_request: BTreeMap<String, AuditEntry>,
    /// Address → unix seconds of its last grant.
    addresses: BTreeMap<String, u64>,
    /// Source → unix seconds of its last grant.
    sources: BTreeMap<String, u64>,
    /// Grants inside the rolling window: (unix seconds, amount).
    window: VecDeque<(u64, u64)>,
    /// Everything ever paid, in Stardust.
    lifetime_paid: u64,
    /// Payouts not yet known to have reached the chain.
    pending: Vec<Pending>,
    /// Operational counters.
    counters: Counters,
}

impl Ledger {
    /// What a previous run already decided about this request, if anything.
    ///
    /// A retry must be answered from here **before** any limit is consulted:
    /// re-running the rules would refuse the caller's own earlier success on
    /// cooldown, which is the wrong answer to "did my request go through?".
    pub fn replay(&self, request_id: &str) -> Option<&AuditEntry> {
        self.by_request.get(request_id)
    }

    /// Decide whether a *new* request may be granted, changing nothing.
    pub fn decide(
        &self,
        now: u64,
        address: &str,
        source: &str,
        amount: u64,
        limits: &Limits,
    ) -> Result<(), Refusal> {
        if amount > limits.per_request_max_stardust {
            return Err(Refusal::AmountTooLarge);
        }
        if let Some(retry) = cooldown_remaining(
            self.addresses.get(address),
            now,
            limits.per_address_cooldown_secs,
        ) {
            return Err(Refusal::AddressCooldown {
                retry_after_secs: retry,
            });
        }
        if let Some(retry) =
            cooldown_remaining(self.sources.get(source), now, limits.per_ip_cooldown_secs)
        {
            return Err(Refusal::IpCooldown {
                retry_after_secs: retry,
            });
        }
        // Lifetime before window: it is the bound that never refills, so
        // reporting it first tells a caller the truth instead of a time to come
        // back that would not help.
        if limits.lifetime_max_stardust != 0
            && self.lifetime_paid.saturating_add(amount) > limits.lifetime_max_stardust
        {
            return Err(Refusal::LifetimeExhausted);
        }
        let spent = self.window_spent(now, limits.window_secs);
        if spent.saturating_add(amount) > limits.window_max_stardust {
            let soonest = self
                .window
                .iter()
                .find(|(at, _)| now.saturating_sub(*at) < limits.window_secs)
                .map(|(at, _)| limits.window_secs.saturating_sub(now.saturating_sub(*at)))
                .unwrap_or(limits.window_secs);
            return Err(Refusal::WindowExhausted {
                retry_after_secs: soonest.max(1),
            });
        }
        Ok(())
    }

    /// Record a grant. Call this **before** submitting the transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn record_grant(
        &mut self,
        now: u64,
        request_id: &str,
        address: &str,
        source: &str,
        amount: u64,
        pending: Pending,
        limits: &Limits,
    ) {
        self.addresses.insert(address.to_string(), now);
        self.sources.insert(source.to_string(), now);
        self.window.push_back((now, amount));
        self.lifetime_paid = self.lifetime_paid.saturating_add(amount);
        self.counters.approvals += 1;
        let entry = AuditEntry {
            request_id: request_id.to_string(),
            at: now,
            address: address.to_string(),
            source: source.to_string(),
            amount,
            txid: Some(pending.txid.clone()),
            disposition: Disposition::Granted,
            reason: None,
        };
        self.push_entry(entry, limits);
        self.pending.push(pending);
    }

    /// Record a refusal, for the audit trail and the counters.
    pub fn record_denial(
        &mut self,
        now: u64,
        request_id: &str,
        address: &str,
        source: &str,
        amount: u64,
        refusal: &Refusal,
        limits: &Limits,
    ) {
        *self
            .counters
            .denials
            .entry(refusal.label().to_string())
            .or_insert(0) += 1;
        self.push_entry(
            AuditEntry {
                request_id: request_id.to_string(),
                at: now,
                address: address.to_string(),
                source: source.to_string(),
                amount,
                txid: None,
                disposition: Disposition::Denied,
                reason: Some(refusal.label().to_string()),
            },
            limits,
        );
    }

    /// Move a pending payout to a terminal disposition.
    pub fn settle(&mut self, request_id: &str, disposition: Disposition) {
        self.pending.retain(|p| p.request_id != request_id);
        if let Some(entry) = self.by_request.get_mut(request_id) {
            entry.disposition = disposition;
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.request_id == request_id)
        {
            entry.disposition = disposition;
        }
        match disposition {
            Disposition::Completed => self.counters.completed += 1,
            Disposition::Expired => self.counters.expired += 1,
            _ => {}
        }
    }

    /// Count one request seen.
    pub fn note_request(&mut self) {
        self.counters.requests += 1;
    }
    /// Count one retry answered from the ledger.
    pub fn note_replay(&mut self) {
        self.counters.idempotent_replays += 1;
    }
    /// Count one re-admission attempt.
    pub fn note_rebroadcast(&mut self) {
        self.counters.rebroadcasts += 1;
    }
    /// Count one startup reconciliation action.
    pub fn note_recovery(&mut self, kind: &str) {
        *self.counters.recovery.entry(kind.to_string()).or_insert(0) += 1;
    }
    /// Increment a pending entry's re-admission count.
    pub fn note_readmit(&mut self, request_id: &str) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.request_id == request_id) {
            p.readmits = p.readmits.saturating_add(1);
        }
    }

    fn push_entry(&mut self, entry: AuditEntry, limits: &Limits) {
        self.by_request
            .insert(entry.request_id.clone(), entry.clone());
        self.entries.push_back(entry);
        while self.entries.len() > limits.audit_retention {
            if let Some(dropped) = self.entries.pop_front() {
                // Only forget the index when no newer record shares the id.
                if self
                    .by_request
                    .get(&dropped.request_id)
                    .is_some_and(|e| e.at == dropped.at)
                {
                    self.by_request.remove(&dropped.request_id);
                }
            }
        }
    }

    /// Drop window entries that have aged out. The ledger is correct without
    /// this; it only stops the window growing.
    pub fn prune(&mut self, now: u64, window_secs: u64) {
        while let Some((at, _)) = self.window.front() {
            if now.saturating_sub(*at) >= window_secs {
                self.window.pop_front();
            } else {
                break;
            }
        }
    }

    /// Drop audit records older than `limits.audit_max_age_secs`, and the
    /// cooldown timestamps that have expired with them.
    ///
    /// Unlike [`Ledger::prune`], the ledger is **not** correct without this: an
    /// audit record names the address that asked and the address it came from,
    /// and a retention policy that is never enforced is not a retention policy.
    /// Returns how many records were dropped, so an operator can be told.
    ///
    /// Deterministic by construction: a record is dropped exactly when
    /// `now - at >= audit_max_age_secs`. Records are appended in time order, so
    /// this walks the front and stops; a record with a timestamp ahead of `now`
    /// saturates to zero elapsed and is kept, which is the same fail-closed
    /// treatment [`Ledger::decide`] gives a clock that moves backwards.
    pub fn prune_audit(&mut self, now: u64, limits: &Limits) -> usize {
        let max_age = limits.audit_max_age_secs;
        if max_age == 0 {
            return 0;
        }
        let mut dropped = 0usize;
        while let Some(front) = self.entries.front() {
            if now.saturating_sub(front.at) < max_age {
                break;
            }
            if let Some(gone) = self.entries.pop_front() {
                if self
                    .by_request
                    .get(&gone.request_id)
                    .is_some_and(|e| e.at == gone.at)
                {
                    self.by_request.remove(&gone.request_id);
                }
                dropped += 1;
            }
        }
        // The cooldown maps are the other place a participant's address is
        // held. They are keyed by address rather than time, so they are swept
        // rather than walked: a cooldown that expired longer ago than the
        // retention period is data with no purpose left.
        self.addresses
            .retain(|_, at| now.saturating_sub(*at) < max_age);
        self.sources
            .retain(|_, at| now.saturating_sub(*at) < max_age);
        dropped
    }

    /// Summarise the audit trail over the last `window_secs`, busiest first.
    ///
    /// Read-only, and derived entirely from records the faucet already keeps —
    /// it adds no new storage and no new field. What it adds is the ability to
    /// *see* the trail, which until now existed only as a file.
    pub fn abuse_report(&self, now: u64, window_secs: u64) -> AbuseReport {
        let mut by_source: BTreeMap<String, Activity> = BTreeMap::new();
        let mut by_address: BTreeMap<String, Activity> = BTreeMap::new();
        let mut reasons: BTreeMap<String, u64> = BTreeMap::new();
        let mut considered = 0u64;
        let mut oldest: Option<u64> = None;

        for e in self.entries.iter() {
            if window_secs != 0 && now.saturating_sub(e.at) >= window_secs {
                continue;
            }
            considered += 1;
            oldest = Some(oldest.map_or(e.at, |o: u64| o.min(e.at)));
            let granted = e.disposition != Disposition::Denied;
            by_source.entry(e.source.clone()).or_default().add(granted);
            by_address
                .entry(e.address.clone())
                .or_default()
                .add(granted);
            if let Some(r) = &e.reason {
                *reasons.entry(r.clone()).or_insert(0) += 1;
            }
        }

        AbuseReport {
            window_secs,
            considered,
            oldest,
            sources: rank(by_source),
            addresses: rank(by_address),
            denials_by_reason: reasons,
        }
    }

    /// Stardust paid within the last `window_secs`.
    pub fn window_spent(&self, now: u64, window_secs: u64) -> u64 {
        self.window
            .iter()
            .filter(|(at, _)| now.saturating_sub(*at) < window_secs)
            .map(|(_, amount)| *amount)
            .fold(0u64, |a, b| a.saturating_add(b))
    }

    /// Everything ever paid.
    pub fn lifetime_paid(&self) -> u64 {
        self.lifetime_paid
    }
    /// The counters.
    pub fn counters(&self) -> &Counters {
        &self.counters
    }
    /// Payouts not yet known to have reached the chain.
    pub fn pending(&self) -> &[Pending] {
        &self.pending
    }
    /// Audit records, oldest first.
    pub fn entries(&self) -> &VecDeque<AuditEntry> {
        &self.entries
    }

    /// Read a ledger, or start an empty one.
    ///
    /// A missing file is a first run. A **corrupt** file is not: starting empty
    /// would reset every budget, which is exactly what someone able to corrupt
    /// it would want.
    pub fn load(path: &Path) -> Result<Ledger, String> {
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Ledger::default()),
            Err(e) => Err(format!("could not read the faucet ledger: {e}")),
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                format!(
                    "the faucet ledger at {} is not readable ({e}). Refusing to \
                     start with an empty one, because that would reset every \
                     budget. Move it aside deliberately if that is what you want.",
                    path.display()
                )
            }),
        }
    }

    /// Write the ledger durably: temp file, flush, rename.
    ///
    /// The `sync_all` is the ordering guarantee this whole design rests on — the
    /// record reaches disk before the transaction is submitted.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text =
            serde_json::to_string_pretty(self).map_err(|e| format!("ledger not encodable: {e}"))?;
        let tmp: PathBuf = path.with_extension("tmp");
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)
                .map_err(|e| format!("could not create {}: {e}", tmp.display()))?;
            f.write_all(text.as_bytes())
                .map_err(|e| format!("could not write the ledger: {e}"))?;
            f.sync_all()
                .map_err(|e| format!("could not flush the ledger: {e}"))?;
        }
        std::fs::rename(&tmp, path).map_err(|e| format!("could not replace the ledger: {e}"))
    }
}

/// Grants and denials attributed to one address or one source.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Activity {
    /// Requests that produced a payout.
    pub granted: u64,
    /// Requests refused, for any reason.
    pub denied: u64,
}

impl Activity {
    fn add(&mut self, granted: bool) {
        if granted {
            self.granted += 1;
        } else {
            self.denied += 1;
        }
    }
    /// Everything attributed, granted or not.
    pub fn total(&self) -> u64 {
        self.granted.saturating_add(self.denied)
    }
}

/// One reading of the audit trail, for an operator rather than a machine.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AbuseReport {
    /// The window this covers, in seconds. Zero means everything retained.
    pub window_secs: u64,
    /// Audit records inside the window.
    pub considered: u64,
    /// The oldest record inside the window, if there is one.
    pub oldest: Option<u64>,
    /// Sources, busiest first.
    pub sources: Vec<(String, Activity)>,
    /// Addresses, busiest first.
    pub addresses: Vec<(String, Activity)>,
    /// Refusals by reason.
    pub denials_by_reason: BTreeMap<String, u64>,
}

/// Busiest first, ties broken by key so the output is stable between runs.
fn rank(map: BTreeMap<String, Activity>) -> Vec<(String, Activity)> {
    let mut rows: Vec<(String, Activity)> = map.into_iter().collect();
    rows.sort_by(|a, b| b.1.total().cmp(&a.1.total()).then_with(|| a.0.cmp(&b.0)));
    rows
}

/// Seconds remaining on a cooldown, or `None` when it has expired.
fn cooldown_remaining(last: Option<&u64>, now: u64, cooldown: u64) -> Option<u64> {
    if cooldown == 0 {
        return None;
    }
    let last = *last?;
    // A clock that moved backwards must not grant. Treat "in the future" as a
    // full cooldown rather than an expired one.
    if now < last {
        return Some(cooldown);
    }
    let elapsed = now - last;
    if elapsed >= cooldown {
        None
    } else {
        Some(cooldown - elapsed)
    }
}
