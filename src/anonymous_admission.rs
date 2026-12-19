//! EXPERIMENTAL AP-1. No Tor, listener, direct-IP policy, or consensus integration.
//! One shared gate must cover BOTH anonymous services. The owner of a listener
//! must additionally hold its existing global hardening lease. These primitives
//! alone are not a deployable anonymous ingress. No production puzzle default.
use crate::net_hardening::{
    AnonymousGlobalLease, Hardening, Offence, ServiceKind, buckets::TokenBucket,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

pub const PRE: usize = 8;
pub const ADMITTED: usize = 16;
pub const TICKETS: usize = 1024;
pub const WORKERS: usize = 4;
pub const QUEUED: usize = 8;
pub const BYTES: usize = 32 * 1024 * 1024;
pub const FRAME: usize = 4 * 1024 * 1024;
pub const CHUNK: usize = 64 * 1024;
const TTL: u64 = 600_000;
const PRE_MS: u64 = 30_000;
const SESSION_MS: u64 = 120_000;
const MAGIC: &[u8; 8] = b"VLTRAP01";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Service {
    Blocks = 1,
    Transactions = 2,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Saturated,
    Expired,
    Invalid,
    Replay,
    Banned,
    Entropy,
    Poisoned,
    Difficulty,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

/// Fixed 64-byte, canonical, connection-bound challenge. Secrets never Debug.
#[derive(Clone, Copy)]
pub struct Challenge([u8; 64]);
impl Challenge {
    pub fn bytes(&self) -> &[u8; 64] {
        &self.0
    }
    pub fn parse(bytes: [u8; 64]) -> Result<Self> {
        if &bytes[..8] != MAGIC
            || !matches!(bytes[8], 1 | 2)
            || bytes[9] > 24
            || bytes[58..].iter().any(|b| *b != 0)
        {
            return Err(Error::Invalid);
        }
        Ok(Self(bytes))
    }
    pub fn difficulty(&self) -> u8 {
        self.0[9]
    }
}
/// Client keeps this secret in memory, never logs/persists it. Consumed on use.
pub struct Ticket(SigningKey);
impl Ticket {
    pub fn resume(self, challenge: Challenge) -> Proof {
        Proof::Resume {
            key: self.0.verifying_key().to_bytes(),
            signature: self.0.sign(challenge.bytes()).to_bytes(),
        }
    }
}
pub enum Proof {
    Work(u64),
    Resume { key: [u8; 32], signature: [u8; 64] },
}
impl Proof {
    /// Exactly 105 bytes. Trailing/noncanonical bytes are rejected before work.
    pub fn encode(&self) -> [u8; 105] {
        let mut out = [0; 105];
        match self {
            Self::Work(n) => out[1..9].copy_from_slice(&n.to_le_bytes()),
            Self::Resume { key, signature } => {
                out[0] = 1;
                out[1..33].copy_from_slice(key);
                out[33..97].copy_from_slice(signature);
            }
        }
        out
    }
    pub fn parse(bytes: [u8; 105]) -> Result<Self> {
        match bytes[0] {
            0 if bytes[9..].iter().all(|b| *b == 0) => Ok(Self::Work(u64::from_le_bytes(
                bytes[1..9].try_into().unwrap(),
            ))),
            1 if bytes[97..].iter().all(|b| *b == 0) => Ok(Self::Resume {
                key: bytes[1..33].try_into().unwrap(),
                signature: bytes[33..97].try_into().unwrap(),
            }),
            _ => Err(Error::Invalid),
        }
    }
}
pub fn valid_work(challenge: Challenge, nonce: u64) -> bool {
    let mut hash = Sha256::new();
    hash.update(b"VLTR/AP1/work/v1\0");
    hash.update(challenge.bytes());
    hash.update(nonce.to_le_bytes());
    let digest = hash.finalize();
    let zero_bits = digest
        .iter()
        .map(|b| b.leading_zeros())
        .take_while(|n| *n == 8)
        .count()
        * 8;
    let bits = zero_bits
        + digest
            .get(zero_bits / 8)
            .map_or(0, |b| b.leading_zeros() as usize);
    bits >= challenge.difficulty() as usize
}
/// Bounded CPU-only search. Caller chooses budget; cancellation checked each hash.
pub fn solve(challenge: Challenge, attempts: u64, stop: &impl Fn() -> bool) -> Result<u64> {
    for n in 0..attempts {
        if stop() {
            return Err(Error::Expired);
        }
        if valid_work(challenge, n) {
            return Ok(n);
        }
    }
    Err(Error::Saturated)
}

struct Record {
    key: [u8; 32],
    lineage: u64,
    service: Service,
    expires: u64,
    banned_until: u64,
    score: u32,
    scored: u64,
    active: bool,
    refs: usize,
    deferred: usize,
}
struct Slot {
    id: u64,
    service: Service,
    started: u64,
    record: Option<usize>,
    requests: TokenBucket,
    busy: bool,
    closed: bool,
}
struct State {
    slots: Vec<Slot>,
    records: Vec<Option<Record>>,
    serial: u64,
    accepts: TokenBucket,
    verifies: TokenBucket,
    requests: TokenBucket,
    egress: TokenBucket,
    queued: usize,
    workers: usize,
    bytes: usize,
    high_bytes: usize,
    deferred: usize,
    last_ms: u64,
}
pub struct Gate {
    state: Mutex<State>,
    origin: Instant,
    difficulty: u8,
}
#[derive(Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub pending: usize,
    pub admitted: usize,
    pub records: usize,
    pub workers: usize,
    pub queued: usize,
    pub bytes: usize,
    pub high_bytes: usize,
    pub deferred: usize,
}
impl Gate {
    /// Explicit difficulty is required; 0 is reserved for deterministic fixtures.
    pub fn experimental(difficulty: u8) -> Result<Arc<Self>> {
        if difficulty > 24 {
            return Err(Error::Difficulty);
        }
        let mut records = Vec::new();
        records
            .try_reserve_exact(TICKETS)
            .map_err(|_| Error::Saturated)?;
        records.resize_with(TICKETS, || None);
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(PRE + ADMITTED)
            .map_err(|_| Error::Saturated)?;
        Ok(Arc::new(Self {
            difficulty,
            origin: Instant::now(),
            state: Mutex::new(State {
                slots,
                records,
                serial: 0,
                accepts: TokenBucket::new(8, 2, 0),
                verifies: TokenBucket::new(8, 2, 0),
                requests: TokenBucket::new(16, 4, 0),
                egress: TokenBucket::new(4 * 1024 * 1024, 1024 * 1024, 0),
                queued: 0,
                workers: 0,
                bytes: 0,
                high_bytes: 0,
                deferred: 0,
                last_ms: 0,
            }),
        }))
    }
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| Error::Poisoned)
    }
    pub fn now(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64
    }
    pub fn snapshot(&self) -> Result<Snapshot> {
        let s = self.lock()?;
        Ok(Snapshot {
            pending: s.slots.iter().filter(|x| x.record.is_none()).count(),
            admitted: s.slots.iter().filter(|x| x.record.is_some()).count(),
            records: s.records.iter().flatten().count(),
            workers: s.workers,
            queued: s.queued,
            bytes: s.bytes,
            high_bytes: s.high_bytes,
            deferred: s.deferred,
        })
    }
    #[cfg(test)]
    pub fn begin(self: &Arc<Self>, service: Service) -> Result<Pending> {
        self.begin_at(service, self.now())
    }
    pub fn begin_for(
        self: &Arc<Self>,
        service: Service,
        hardening: &Arc<Hardening>,
    ) -> Result<Pending> {
        let kind = match service {
            Service::Blocks => ServiceKind::BlockBodies,
            Service::Transactions => ServiceKind::TxRelay,
        };
        if hardening.service() != kind {
            return Err(Error::Invalid);
        }
        let global = hardening.anonymous_global().map_err(|_| Error::Saturated)?;
        let mut pending = self.begin_at(service, self.now())?;
        pending.global = Some(global);
        Ok(pending)
    }
    fn begin_at(self: &Arc<Self>, service: Service, now: u64) -> Result<Pending> {
        let mut s = self.lock()?;
        let now = tick(&mut s, now);
        if s.slots.len() >= PRE + ADMITTED
            || s.slots.iter().filter(|x| x.record.is_none()).count() >= PRE
        {
            return Err(Error::Saturated);
        }
        s.accepts.take(1, now).map_err(|_| Error::Saturated)?;
        let id = s.serial.checked_add(1).ok_or(Error::Saturated)?;
        s.serial = id;
        let mut bytes = [0; 64];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8] = service as u8;
        bytes[9] = self.difficulty;
        OsRng
            .try_fill_bytes(&mut bytes[10..42])
            .map_err(|_| Error::Entropy)?;
        bytes[42..50].copy_from_slice(&now.saturating_add(PRE_MS).to_le_bytes());
        bytes[50..58].copy_from_slice(&id.to_le_bytes());
        let challenge = Challenge(bytes);
        s.slots.push(Slot {
            id,
            service,
            started: now,
            record: None,
            requests: TokenBucket::new(4, 1, now),
            busy: false,
            closed: false,
        });
        Ok(Pending {
            gate: self.clone(),
            id,
            challenge,
            owned: true,
            global: None,
        })
    }
    fn remove(&self, id: u64) {
        if let Ok(mut s) = self.lock() {
            if let Some(i) = s.slots.iter().position(|x| x.id == id) {
                let slot = s.slots.swap_remove(i);
                if let Some(r) = slot.record {
                    if let Some(r) = s.records[r].as_mut() {
                        r.active = false;
                    }
                }
            }
        }
    }
    // Parser failures close one pending socket, never a shared reputation entry.
}
fn tick(s: &mut State, now: u64) -> u64 {
    s.last_ms = s.last_ms.max(now);
    s.last_ms
}
pub struct Pending {
    gate: Arc<Gate>,
    id: u64,
    challenge: Challenge,
    owned: bool,
    global: Option<AnonymousGlobalLease>,
}
impl Pending {
    pub fn deadline(&self) -> Result<Instant> {
        let s = self.gate.lock()?;
        let slot = s
            .slots
            .iter()
            .find(|x| x.id == self.id)
            .ok_or(Error::Expired)?;
        Ok(
            self.gate.origin
                + std::time::Duration::from_millis(slot.started.saturating_add(PRE_MS)),
        )
    }
    pub(crate) fn verification(&self) -> Result<()> {
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        s.verifies.take(1, now).map_err(|_| Error::Saturated)
    }
    pub fn challenge(&self) -> Challenge {
        self.challenge
    }
    pub fn finish(self, proof: Proof) -> Result<(Session, Ticket)> {
        let now = self.gate.now();
        self.finish_at(proof, now)
    }
    fn finish_at(mut self, proof: Proof, now: u64) -> Result<(Session, Ticket)> {
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, now);
        let pos = s
            .slots
            .iter()
            .position(|x| x.id == self.id)
            .ok_or(Error::Replay)?;
        if now.saturating_sub(s.slots[pos].started) >= PRE_MS {
            return Err(Error::Expired);
        }
        if s.slots.iter().filter(|x| x.record.is_some()).count() >= ADMITTED {
            return Err(Error::Saturated);
        }
        s.verifies.take(1, now).map_err(|_| Error::Saturated)?;
        let service = s.slots[pos].service;
        let old = match proof {
            Proof::Work(n) => {
                if !valid_work(self.challenge, n) {
                    return Err(Error::Invalid);
                }
                None
            }
            Proof::Resume { key, signature } => {
                let i = s
                    .records
                    .iter()
                    .position(|r| r.as_ref().is_some_and(|r| r.key == key))
                    .ok_or(Error::Invalid)?;
                let r = s.records[i].as_ref().unwrap();
                if r.service != service {
                    return Err(Error::Invalid);
                }
                if now >= r.expires {
                    return Err(Error::Expired);
                }
                if now < r.banned_until {
                    return Err(Error::Banned);
                }
                if r.active {
                    return Err(Error::Replay);
                }
                VerifyingKey::from_bytes(&key)
                    .map_err(|_| Error::Invalid)?
                    .verify_strict(self.challenge.bytes(), &Signature::from_bytes(&signature))
                    .map_err(|_| Error::Invalid)?;
                Some(i)
            }
        };
        let i = if let Some(i) = old {
            i
        } else {
            // Fixed bounded scan, never evict an active/referenced/penalized record.
            for r in &mut s.records {
                if r.as_ref().is_some_and(|r| {
                    !r.active && r.refs == 0 && now >= r.expires && now >= r.banned_until
                }) {
                    *r = None;
                }
            }
            s.records
                .iter()
                .position(Option::is_none)
                .ok_or(Error::Saturated)?
        };
        let mut secret = [0; 32];
        OsRng
            .try_fill_bytes(&mut secret)
            .map_err(|_| Error::Entropy)?;
        let ticket = Ticket(SigningKey::from_bytes(&secret));
        secret.fill(0);
        let key = ticket.0.verifying_key().to_bytes();
        if let Some(r) = s.records[i].as_mut() {
            r.key = key;
            r.active = true;
        } else {
            s.records[i] = Some(Record {
                key,
                lineage: self.id,
                service,
                expires: now.saturating_add(TTL),
                banned_until: 0,
                score: 0,
                scored: now,
                active: true,
                refs: 0,
                deferred: 0,
            });
        }
        s.slots[pos].record = Some(i);
        let lineage = s.records[i].as_ref().unwrap().lineage;
        self.owned = false;
        Ok((
            Session {
                gate: self.gate.clone(),
                id: self.id,
                record: i,
                lineage,
                _global: self.global.take(),
                announced: Mutex::new(None),
            },
            ticket,
        ))
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if self.owned {
            self.gate.remove(self.id)
        }
    }
}
pub struct Session {
    gate: Arc<Gate>,
    id: u64,
    record: usize,
    lineage: u64,
    _global: Option<AnonymousGlobalLease>,
    announced: Mutex<Option<[u8; 32]>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.gate.remove(self.id)
    }
}
impl Session {
    /// One outstanding announcement per admitted connection, never an identity.
    pub(crate) fn announce(&self, id: [u8; 32]) -> Result<()> {
        self.allowed()?;
        *self.announced.lock().map_err(|_| Error::Poisoned)? = Some(id);
        Ok(())
    }
    pub(crate) fn announced(&self) -> Result<[u8; 32]> {
        self.allowed()?;
        self.announced
            .lock()
            .map_err(|_| Error::Poisoned)?
            .take()
            .ok_or(Error::Invalid)
    }
    /// Separate, globally bounded deferred-validation lease. Reserve before
    /// copying wire bytes; charges retained encoded storage twice. Internal
    /// consensus/mempool allocations are outside this payload accounting.
    pub(crate) fn defer(&self, bytes: usize) -> Result<Deferred> {
        self.allowed()?;
        let bytes = bytes.checked_mul(2).ok_or(Error::Saturated)?;
        let mut s = self.gate.lock()?;
        if s.records[self.record]
            .as_ref()
            .ok_or(Error::Expired)?
            .deferred
            != 0
        {
            return Err(Error::Saturated);
        }
        if bytes > 2 * FRAME
            || s.queued.saturating_add(s.deferred) >= QUEUED
            || bytes > BYTES.saturating_sub(s.bytes)
        {
            return Err(Error::Saturated);
        }
        s.records[self.record]
            .as_mut()
            .ok_or(Error::Expired)?
            .deferred += 1;
        s.deferred += 1;
        s.bytes += bytes;
        s.high_bytes = s.high_bytes.max(s.bytes);
        Ok(Deferred {
            gate: self.gate.clone(),
            record: self.record,
            lineage: self.lineage,
            bytes,
            running: false,
            deadline: (Instant::now() + std::time::Duration::from_secs(30)).min(
                self.gate.origin
                    + std::time::Duration::from_millis(
                        s.slots
                            .iter()
                            .find(|x| x.id == self.id)
                            .ok_or(Error::Expired)?
                            .started
                            + SESSION_MS,
                    ),
            ),
        })
    }

    pub fn deadline(&self) -> Result<Instant> {
        let s = self.gate.lock()?;
        let slot = s
            .slots
            .iter()
            .find(|x| x.id == self.id)
            .ok_or(Error::Expired)?;
        Ok(self.gate.origin
            + std::time::Duration::from_millis(slot.started.saturating_add(SESSION_MS)))
    }
    pub fn attribution(&self) -> Result<Attribution> {
        let mut s = self.gate.lock()?;
        let r = s.records[self.record].as_mut().ok_or(Error::Expired)?;
        r.refs = r.refs.checked_add(1).ok_or(Error::Saturated)?;
        Ok(Attribution {
            gate: self.gate.clone(),
            record: self.record,
            lineage: self.lineage,
        })
    }
    pub fn note(&self, offence: Offence) -> Result<bool> {
        let banned = self.attribution()?.note(offence)?;
        if matches!(
            offence,
            Offence::MalformedPacket
                | Offence::OversizedPacket
                | Offence::ProtocolMismatch
                | Offence::InvalidOrdering
                | Offence::DuplicateHandshake
        ) {
            let mut s = self.gate.lock()?;
            if let Some(slot) = s.slots.iter_mut().find(|x| x.id == self.id) {
                slot.closed = true;
            }
        }
        Ok(banned)
    }
    /// Reserve retained frame memory BEFORE allocating it, plus one queue slot.
    pub fn enqueue(&self, bytes: usize) -> Result<Job> {
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        check_session(&s, self.id, now)?;
        let p = s
            .slots
            .iter()
            .position(|x| x.id == self.id)
            .ok_or(Error::Expired)?;
        if bytes > FRAME
            || s.queued.saturating_add(s.deferred) >= QUEUED
            || bytes > BYTES.saturating_sub(s.bytes)
            || s.slots[p].busy
        {
            return Err(Error::Saturated);
        }
        s.slots[p].busy = true;
        s.queued += 1;
        s.bytes += bytes;
        s.high_bytes = s.high_bytes.max(s.bytes);
        Ok(Job {
            gate: self.gate.clone(),
            id: self.id,
            bytes,
            running: false,
            response_reserved: false,
            retained: false,
        })
    }
    pub fn allowed(&self) -> Result<()> {
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        check_session(&s, self.id, now)
    }
}
fn check_session(s: &State, id: u64, now: u64) -> Result<()> {
    let slot = s.slots.iter().find(|x| x.id == id).ok_or(Error::Expired)?;
    if now.saturating_sub(slot.started) >= SESSION_MS {
        return Err(Error::Expired);
    }
    let r = s.records[slot.record.ok_or(Error::Invalid)?]
        .as_ref()
        .ok_or(Error::Expired)?;
    if now >= r.expires {
        return Err(Error::Expired);
    }
    if now < r.banned_until {
        return Err(Error::Banned);
    }
    if slot.closed {
        return Err(Error::Invalid);
    }
    Ok(())
}
pub struct Attribution {
    gate: Arc<Gate>,
    record: usize,
    lineage: u64,
}
impl Attribution {
    pub fn note(&self, offence: Offence) -> Result<bool> {
        self.note_at(offence, self.gate.now())
    }
    fn note_at(&self, offence: Offence, now: u64) -> Result<bool> {
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, now);
        let r = s.records[self.record]
            .as_mut()
            .filter(|r| r.lineage == self.lineage)
            .ok_or(Error::Expired)?;
        let seconds = now.saturating_sub(r.scored) / 1000;
        r.score = r.score.saturating_sub(seconds.min(u32::MAX as u64) as u32);
        r.scored = r.scored.saturating_add(seconds * 1000);
        if now < r.banned_until {
            return Ok(false);
        }
        r.score = r.score.saturating_add(offence.penalty());
        if r.score >= 100 {
            r.banned_until = now.saturating_add(TTL);
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
impl Drop for Attribution {
    fn drop(&mut self) {
        if let Ok(mut s) = self.gate.lock() {
            if let Some(r) = s.records[self.record]
                .as_mut()
                .filter(|r| r.lineage == self.lineage)
            {
                r.refs = r.refs.saturating_sub(1);
            }
        }
    }
}
pub struct Job {
    gate: Arc<Gate>,
    id: u64,
    bytes: usize,
    running: bool,
    response_reserved: bool,
    retained: bool,
}
impl Job {
    /// Release CPU capacity when computation ends, retaining payload accounting
    /// until the I/O thread has written/dropped the response.
    pub fn finish_compute(&mut self) -> Result<()> {
        if !self.running || self.retained {
            return Err(Error::Invalid);
        }
        let mut s = self.gate.lock()?;
        s.workers = s.workers.checked_sub(1).ok_or(Error::Invalid)?;
        self.running = false;
        self.retained = true;
        Ok(())
    }
    /// Reserve the maximum encoded response before invoking a responder.
    /// Does not cover allocations internal to consensus/mempool responders.
    pub fn reserve_response(&mut self, bytes: usize) -> Result<()> {
        if bytes > FRAME || self.response_reserved {
            return Err(Error::Invalid);
        }
        let mut s = self.gate.lock()?;
        if bytes > BYTES.saturating_sub(s.bytes) {
            return Err(Error::Saturated);
        }
        s.bytes += bytes;
        self.bytes += bytes;
        self.response_reserved = true;
        s.high_bytes = s.high_bytes.max(s.bytes);
        Ok(())
    }
    pub fn start(&mut self) -> Result<()> {
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        check_session(&s, self.id, now)?;
        if self.running || self.retained {
            return Err(Error::Replay);
        }
        if s.workers >= WORKERS {
            return Err(Error::Saturated);
        }
        let p = s
            .slots
            .iter()
            .position(|x| x.id == self.id)
            .ok_or(Error::Expired)?;
        let mut per = s.slots[p].requests;
        per.take(1, now).map_err(|_| Error::Saturated)?;
        s.requests.take(1, now).map_err(|_| Error::Saturated)?;
        s.slots[p].requests = per;
        s.queued -= 1;
        s.workers += 1;
        self.running = true;
        Ok(())
    }
    /// Charge one bounded egress chunk before writing; no payload allocation.
    pub fn egress(&self, bytes: usize) -> Result<()> {
        if !(self.running || self.retained) || bytes == 0 || bytes > CHUNK {
            return Err(Error::Invalid);
        }
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        check_session(&s, self.id, now)?;
        s.egress
            .take(bytes as u64, now)
            .map_err(|_| Error::Saturated)
    }
    /// An additional request unit per 64KiB payload chunk, before processing.
    pub fn input_chunk(&self, bytes: usize) -> Result<()> {
        // Input is charged while queued, before it may occupy a CPU worker.
        if self.retained || bytes == 0 || bytes > CHUNK {
            return Err(Error::Invalid);
        }
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        check_session(&s, self.id, now)?;
        let p = s
            .slots
            .iter()
            .position(|x| x.id == self.id)
            .ok_or(Error::Expired)?;
        let mut per = s.slots[p].requests;
        per.take(1, now).map_err(|_| Error::Saturated)?;
        s.requests.take(1, now).map_err(|_| Error::Saturated)?;
        s.slots[p].requests = per;
        Ok(())
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut s) = self.gate.lock() {
            if self.running {
                s.workers = s.workers.saturating_sub(1)
            } else if !self.retained {
                s.queued = s.queued.saturating_sub(1)
            }
            s.bytes = s.bytes.saturating_sub(self.bytes);
            if let Some(slot) = s.slots.iter_mut().find(|x| x.id == self.id) {
                slot.busy = false;
            }
        }
    }
}

pub mod connector;
pub mod ingress;
pub mod runtime;
#[cfg(test)]
mod tests;
pub mod transport;
pub mod wire;

/// Retained wire/decode storage and compute budget for deferred admission.
pub(crate) struct Deferred {
    gate: Arc<Gate>,
    record: usize,
    lineage: u64,
    bytes: usize,
    running: bool,
    deadline: Instant,
}
impl Deferred {
    pub(crate) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
    pub(crate) fn start(&mut self) -> Result<()> {
        if self.expired() {
            return Err(Error::Expired);
        }
        if self.running {
            return Err(Error::Invalid);
        }
        let mut s = self.gate.lock()?;
        let now = tick(&mut s, self.gate.now());
        if s.workers >= WORKERS {
            return Err(Error::Saturated);
        }
        let record = s.records[self.record]
            .as_ref()
            .filter(|r| r.lineage == self.lineage)
            .ok_or(Error::Expired)?;
        if now >= record.expires {
            return Err(Error::Expired);
        }
        if now < record.banned_until {
            return Err(Error::Banned);
        }
        s.requests.take(1, now).map_err(|_| Error::Saturated)?;
        s.workers += 1;
        self.running = true;
        Ok(())
    }
}
impl Drop for Deferred {
    fn drop(&mut self) {
        if let Ok(mut s) = self.gate.lock() {
            s.bytes = s.bytes.saturating_sub(self.bytes);
            s.deferred = s.deferred.saturating_sub(1);
            if let Some(r) = s.records[self.record]
                .as_mut()
                .filter(|r| r.lineage == self.lineage)
            {
                r.deferred = r.deferred.saturating_sub(1);
            }
            if self.running {
                s.workers = s.workers.saturating_sub(1);
            }
        }
    }
}
pub mod client;

pub mod paging;
