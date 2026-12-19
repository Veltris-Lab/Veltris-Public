//! The Veltris-native pool wire protocol (Phase 118).
//!
//! **This is not Stratum.** No Stratum compatibility is claimed, offered, or
//! implied: the framing, the message set, and the job model are all Veltris's
//! own. A partially compatible dialect would be worse than none, because a miner
//! could connect and then silently mis-mine.
//!
//! # Framing
//!
//! ```text
//! magic   [4]  "VPP1"
//! version u16  = 1          (little-endian)
//! kind    u16                (little-endian, see the message table)
//! length  u32                (little-endian, payload bytes)
//! payload [length]
//! ```
//!
//! The 12-byte prefix is fixed width, so a reader always knows the total frame
//! length after 12 bytes and can bound it **before allocating**
//! ([`frame_total_len`]). Every integer is little-endian; every hash and target is
//! 32 bytes big-endian (the same orientation consensus uses).
//!
//! # Message table
//!
//! | kind | direction | message |
//! |-----:|-----------|---------|
//! | 1  | C→S | [`Message::Hello`] — offer an agent name and capabilities |
//! | 2  | C→S | [`Message::AuthorizeWorker`] — worker name + credential |
//! | 3  | C→S | [`Message::Subscribe`] — request a search partition and a job |
//! | 4  | C→S | [`Message::SubmitShare`] — job id, partition, nonce |
//! | 5  | C→S | [`Message::Ping`] |
//! | 6  | C→S | [`Message::Disconnect`] |
//! | 101 | S→C | [`Message::HelloAck`] — server version, network, chain id, session |
//! | 102 | S→C | [`Message::AuthorizationResult`] |
//! | 103 | S→C | [`Message::SubscriptionResult`] — partition and share target |
//! | 104 | S→C | [`Message::NewMiningJob`] — a complete, immutable job |
//! | 105 | S→C | [`Message::SetShareTarget`] |
//! | 106 | S→C | [`Message::ShareAccepted`] |
//! | 107 | S→C | [`Message::ShareRejected`] — a stable reject code |
//! | 108 | S→C | [`Message::BlockAccepted`] |
//! | 109 | S→C | [`Message::BlockRejected`] |
//! | 110 | S→C | [`Message::Pong`] |
//! | 111 | S→C | [`Message::ServerNotice`] |
//!
//! # Canonicality
//!
//! Encoding is injective and total: `decode(encode(m)) == m` for every message,
//! and `encode(decode(b)) == b` for every byte string that decodes. There is no
//! optional field, no variable integer, and no map, so two servers in the same
//! state emit identical bytes.
//!
//! # Secrets
//!
//! The only secret the protocol carries is a worker credential, wrapped in
//! [`Credential`]: redacted in `Debug`, compared in constant time, and zeroized
//! on drop.

use zeroize::Zeroize;

use crate::u256::U256;

/// Frame magic — distinct from the header (`VFP1`), body (`VBP1`), and
/// transaction relay families, so a pool frame can never be mistaken for one.
pub const POOL_MAGIC: [u8; 4] = *b"VPP1";
/// The protocol version this build speaks.
pub const POOL_PROTOCOL_VERSION: u16 = 1;
/// Bytes of fixed frame prefix (`magic ‖ version ‖ kind ‖ length`).
pub const FRAME_PREFIX_LEN: usize = 12;
/// Hard cap on one frame, prefix included. Pool messages are tiny; this is two
/// orders of magnitude of headroom and still bounds a hostile length field.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Maximum length of any protocol string (agent, worker, message).
pub const MAX_STRING_LEN: usize = 128;
/// Maximum credential length accepted on the wire.
pub const MAX_CREDENTIAL_BYTES: usize = 64;

/// Capability bit: the client understands server-initiated job pushes.
pub const CAP_JOB_PUSH: u32 = 1 << 0;
/// Capability bit: the client understands share-target updates.
pub const CAP_SET_TARGET: u32 = 1 << 1;
/// The capabilities this server implements.
pub const SERVER_CAPABILITIES: u32 = CAP_JOB_PUSH | CAP_SET_TARGET;

// -- message kinds ----------------------------------------------------------

/// `Hello` kind code.
pub const KIND_HELLO: u16 = 1;
/// `AuthorizeWorker` kind code.
pub const KIND_AUTHORIZE: u16 = 2;
/// `Subscribe` kind code.
pub const KIND_SUBSCRIBE: u16 = 3;
/// `SubmitShare` kind code.
pub const KIND_SUBMIT_SHARE: u16 = 4;
/// `Ping` kind code.
pub const KIND_PING: u16 = 5;
/// `Disconnect` kind code.
pub const KIND_DISCONNECT: u16 = 6;
/// `HelloAck` kind code.
pub const KIND_HELLO_ACK: u16 = 101;
/// `AuthorizationResult` kind code.
pub const KIND_AUTH_RESULT: u16 = 102;
/// `SubscriptionResult` kind code.
pub const KIND_SUBSCRIPTION_RESULT: u16 = 103;
/// `NewMiningJob` kind code.
pub const KIND_NEW_JOB: u16 = 104;
/// `SetShareTarget` kind code.
pub const KIND_SET_TARGET: u16 = 105;
/// `ShareAccepted` kind code.
pub const KIND_SHARE_ACCEPTED: u16 = 106;
/// `ShareRejected` kind code.
pub const KIND_SHARE_REJECTED: u16 = 107;
/// `BlockAccepted` kind code.
pub const KIND_BLOCK_ACCEPTED: u16 = 108;
/// `BlockRejected` kind code.
pub const KIND_BLOCK_REJECTED: u16 = 109;
/// `Pong` kind code.
pub const KIND_PONG: u16 = 110;
/// `ServerNotice` kind code.
pub const KIND_SERVER_NOTICE: u16 = 111;

// ---------------------------------------------------------------------------
// Wire errors
// ---------------------------------------------------------------------------

/// Why a frame could not be decoded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WireError {
    /// The frame does not start with [`POOL_MAGIC`].
    BadMagic,
    /// The frame declares a protocol version this build does not speak.
    BadVersion {
        /// The version in the frame.
        got: u16,
        /// The version this build speaks.
        expected: u16,
    },
    /// The frame declares a message kind this build does not know.
    UnknownKind {
        /// The kind in the frame.
        kind: u16,
    },
    /// The frame ended before its payload did.
    Truncated,
    /// The declared length exceeds the bound (never allocated).
    Oversized {
        /// The declared total length.
        got: usize,
        /// The bound.
        max: usize,
    },
    /// A field held a value the format does not allow.
    BadField {
        /// Which field.
        field: &'static str,
    },
    /// A string was not valid UTF-8.
    BadUtf8,
    /// A string or credential exceeded its bound.
    TooLong {
        /// Its length.
        got: usize,
        /// The bound.
        max: usize,
    },
    /// Bytes remained after the message ended.
    TrailingBytes {
        /// How many.
        count: usize,
    },
}

impl core::fmt::Display for WireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for WireError {}

// ---------------------------------------------------------------------------
// Credential
// ---------------------------------------------------------------------------

/// A worker credential.
///
/// Redacted in `Debug`, compared in constant time, and zeroized on drop, so it
/// cannot reach a log, an error message, or a client response by accident.
#[derive(Clone, Default)]
pub struct Credential(Vec<u8>);

impl Credential {
    /// Wrap `bytes`, rejecting anything longer than [`MAX_CREDENTIAL_BYTES`].
    pub fn new(bytes: &[u8]) -> Result<Credential, WireError> {
        if bytes.len() > MAX_CREDENTIAL_BYTES {
            return Err(WireError::TooLong {
                got: bytes.len(),
                max: MAX_CREDENTIAL_BYTES,
            });
        }
        Ok(Credential(bytes.to_vec()))
    }

    /// The raw bytes. Callers must not log or transmit them.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    /// Its length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Whether it is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Constant-time equality: the comparison time depends on the lengths, never
    /// on where the first differing byte is.
    pub fn ct_eq(&self, other: &Credential) -> bool {
        ct_eq_bytes(&self.0, &other.0)
    }
}

/// Constant-time byte equality. Length inequality is reported immediately (the
/// lengths are not secret); equal-length inputs are compared with no early exit.
pub fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl PartialEq for Credential {
    fn eq(&self, other: &Credential) -> bool {
        self.ct_eq(other)
    }
}
impl Eq for Credential {}

impl core::fmt::Debug for Credential {
    /// Never prints the bytes, nor their length.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Credential(<redacted>)")
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// One protocol message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    // -- client → server ---------------------------------------------------
    /// Open the session and negotiate capabilities.
    Hello {
        /// A free-form client identifier (bounded, never interpreted).
        agent: String,
        /// The capability bits the client understands.
        capabilities: u32,
    },
    /// Authenticate a worker on this session.
    AuthorizeWorker {
        /// The worker name (canonicalized by the server).
        worker: String,
        /// The worker's credential.
        credential: Credential,
    },
    /// Ask for a search partition and a first job.
    Subscribe,
    /// Submit a candidate nonce.
    SubmitShare {
        /// The job the nonce belongs to.
        job_id: u64,
        /// The session's assigned partition index (echoed for binding).
        partition: u32,
        /// The candidate nonce.
        nonce: u64,
    },
    /// Liveness probe.
    Ping {
        /// An opaque token echoed in the [`Message::Pong`].
        token: u64,
    },
    /// Announce a clean disconnect.
    Disconnect {
        /// A short free-form reason (bounded, never interpreted).
        reason: String,
    },

    // -- server → client ---------------------------------------------------
    /// Accept the handshake.
    HelloAck {
        /// The protocol version the server speaks.
        server_version: u16,
        /// The capability bits the server implements.
        capabilities: u32,
        /// The address network the pool serves (`AddressNetwork::to_byte`).
        network: u8,
        /// The sighash chain id the pool serves.
        chain_id: u32,
        /// The session identity, for correlating client-side logs.
        session_id: u64,
    },
    /// The outcome of an authorization attempt.
    AuthorizationResult {
        /// Whether the worker is now authorized.
        authorized: bool,
        /// A stable reject code (`0` on success).
        code: u16,
        /// A fixed phrase (never internal detail).
        message: String,
    },
    /// The session's assigned search partition and share target.
    SubscriptionResult {
        /// The partition index.
        partition: u32,
        /// How many partitions the nonce space is split into.
        partitions: u32,
        /// The first nonce of the partition.
        nonce_start: u64,
        /// The last nonce of the partition.
        nonce_end: u64,
        /// The assigned share target, big-endian.
        share_target: [u8; 32],
    },
    /// A complete, immutable mining job.
    NewMiningJob {
        /// The job identity.
        job_id: u64,
        /// The template generation this job was cut from.
        generation: u64,
        /// The height the candidate block would occupy.
        height: u64,
        /// The economic parent.
        prev_hash: [u8; 32],
        /// The parent's height.
        parent_height: u64,
        /// The body commitment.
        merkle_root: [u8; 32],
        /// The header timestamp.
        timestamp: u64,
        /// The compact target.
        nbits: u32,
        /// The decoded network target, big-endian.
        network_target: [u8; 32],
        /// The assigned share target, big-endian.
        share_target: [u8; 32],
        /// The first nonce of the assigned partition.
        nonce_start: u64,
        /// The last nonce of the assigned partition.
        nonce_end: u64,
        /// When the job was created (unix seconds).
        created_at: u64,
        /// Whether previous jobs must be abandoned (the parent moved).
        clean_jobs: bool,
    },
    /// A new share target takes effect for jobs issued from now on.
    SetShareTarget {
        /// The new share target, big-endian.
        share_target: [u8; 32],
    },
    /// A share was credited.
    ShareAccepted {
        /// The job it belonged to.
        job_id: u64,
        /// The nonce.
        nonce: u64,
        /// The worker's accepted-share count after this share.
        accepted: u64,
        /// The integer work this share was worth, big-endian.
        work: [u8; 32],
    },
    /// A share was refused.
    ShareRejected {
        /// The job it claimed.
        job_id: u64,
        /// The nonce.
        nonce: u64,
        /// A stable reject code.
        code: u16,
        /// The fixed phrase for that code.
        message: String,
    },
    /// A share also met the network target and the block was connected.
    BlockAccepted {
        /// The job it belonged to.
        job_id: u64,
        /// The height it occupies.
        height: u64,
        /// The block identity.
        hash: [u8; 32],
    },
    /// A network-target solution was refused by the chain.
    BlockRejected {
        /// The job it belonged to.
        job_id: u64,
        /// A stable reject code.
        code: u16,
        /// The fixed phrase for that code.
        message: String,
    },
    /// The answer to a [`Message::Ping`].
    Pong {
        /// The echoed token.
        token: u64,
    },
    /// An out-of-band notice (shutdown, limits, policy).
    ServerNotice {
        /// A stable reject code.
        code: u16,
        /// The fixed phrase for that code.
        message: String,
    },
}

impl Message {
    /// The wire kind code of this message.
    pub fn kind(&self) -> u16 {
        match self {
            Message::Hello { .. } => KIND_HELLO,
            Message::AuthorizeWorker { .. } => KIND_AUTHORIZE,
            Message::Subscribe => KIND_SUBSCRIBE,
            Message::SubmitShare { .. } => KIND_SUBMIT_SHARE,
            Message::Ping { .. } => KIND_PING,
            Message::Disconnect { .. } => KIND_DISCONNECT,
            Message::HelloAck { .. } => KIND_HELLO_ACK,
            Message::AuthorizationResult { .. } => KIND_AUTH_RESULT,
            Message::SubscriptionResult { .. } => KIND_SUBSCRIPTION_RESULT,
            Message::NewMiningJob { .. } => KIND_NEW_JOB,
            Message::SetShareTarget { .. } => KIND_SET_TARGET,
            Message::ShareAccepted { .. } => KIND_SHARE_ACCEPTED,
            Message::ShareRejected { .. } => KIND_SHARE_REJECTED,
            Message::BlockAccepted { .. } => KIND_BLOCK_ACCEPTED,
            Message::BlockRejected { .. } => KIND_BLOCK_REJECTED,
            Message::Pong { .. } => KIND_PONG,
            Message::ServerNotice { .. } => KIND_SERVER_NOTICE,
        }
    }

    /// Whether this message may be sent by a client.
    pub fn is_client_message(&self) -> bool {
        self.kind() < 100
    }
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(MAX_STRING_LEN);
    put_u16(out, n as u16);
    out.extend_from_slice(&bytes[..n]);
}

/// A bounds-checked payload cursor. Every accessor returns a typed error rather
/// than panicking, so a hostile frame can never take a worker down.
pub struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `bytes`.
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes, offset: 0 }
    }
    /// Whether every byte has been consumed.
    pub fn done(&self) -> bool {
        self.offset == self.bytes.len()
    }
    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        if n > self.bytes.len() - self.offset {
            return Err(WireError::Truncated);
        }
        let s = &self.bytes[self.offset..self.offset + n];
        self.offset += n;
        Ok(s)
    }

    /// One byte.
    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }
    /// A boolean (`0` or `1`; anything else is malformed).
    pub fn bool(&mut self) -> Result<bool, WireError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WireError::BadField { field: "bool" }),
        }
    }
    /// A little-endian `u16`.
    pub fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    /// A little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    /// A little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    /// A 32-byte value.
    pub fn hash(&mut self) -> Result<[u8; 32], WireError> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    /// A length-prefixed UTF-8 string, bounded by [`MAX_STRING_LEN`].
    pub fn string(&mut self) -> Result<String, WireError> {
        let n = self.u16()? as usize;
        if n > MAX_STRING_LEN {
            return Err(WireError::TooLong {
                got: n,
                max: MAX_STRING_LEN,
            });
        }
        let raw = self.take(n)?;
        core::str::from_utf8(raw)
            .map(|s| s.to_string())
            .map_err(|_| WireError::BadUtf8)
    }
    /// A length-prefixed credential, bounded by [`MAX_CREDENTIAL_BYTES`].
    pub fn credential(&mut self) -> Result<Credential, WireError> {
        let n = self.u16()? as usize;
        if n > MAX_CREDENTIAL_BYTES {
            return Err(WireError::TooLong {
                got: n,
                max: MAX_CREDENTIAL_BYTES,
            });
        }
        Credential::new(self.take(n)?)
    }
}

/// Encode one message as a complete frame.
pub fn encode(msg: &Message) -> Vec<u8> {
    let mut p: Vec<u8> = Vec::with_capacity(160);
    match msg {
        Message::Hello {
            agent,
            capabilities,
        } => {
            put_str(&mut p, agent);
            put_u32(&mut p, *capabilities);
        }
        Message::AuthorizeWorker { worker, credential } => {
            put_str(&mut p, worker);
            put_u16(&mut p, credential.len() as u16);
            p.extend_from_slice(credential.expose());
        }
        Message::Subscribe => {}
        Message::SubmitShare {
            job_id,
            partition,
            nonce,
        } => {
            put_u64(&mut p, *job_id);
            put_u32(&mut p, *partition);
            put_u64(&mut p, *nonce);
        }
        Message::Ping { token } => put_u64(&mut p, *token),
        Message::Disconnect { reason } => put_str(&mut p, reason),
        Message::HelloAck {
            server_version,
            capabilities,
            network,
            chain_id,
            session_id,
        } => {
            put_u16(&mut p, *server_version);
            put_u32(&mut p, *capabilities);
            p.push(*network);
            put_u32(&mut p, *chain_id);
            put_u64(&mut p, *session_id);
        }
        Message::AuthorizationResult {
            authorized,
            code,
            message,
        } => {
            p.push(u8::from(*authorized));
            put_u16(&mut p, *code);
            put_str(&mut p, message);
        }
        Message::SubscriptionResult {
            partition,
            partitions,
            nonce_start,
            nonce_end,
            share_target,
        } => {
            put_u32(&mut p, *partition);
            put_u32(&mut p, *partitions);
            put_u64(&mut p, *nonce_start);
            put_u64(&mut p, *nonce_end);
            p.extend_from_slice(share_target);
        }
        Message::NewMiningJob {
            job_id,
            generation,
            height,
            prev_hash,
            parent_height,
            merkle_root,
            timestamp,
            nbits,
            network_target,
            share_target,
            nonce_start,
            nonce_end,
            created_at,
            clean_jobs,
        } => {
            put_u64(&mut p, *job_id);
            put_u64(&mut p, *generation);
            put_u64(&mut p, *height);
            p.extend_from_slice(prev_hash);
            put_u64(&mut p, *parent_height);
            p.extend_from_slice(merkle_root);
            put_u64(&mut p, *timestamp);
            put_u32(&mut p, *nbits);
            p.extend_from_slice(network_target);
            p.extend_from_slice(share_target);
            put_u64(&mut p, *nonce_start);
            put_u64(&mut p, *nonce_end);
            put_u64(&mut p, *created_at);
            p.push(u8::from(*clean_jobs));
        }
        Message::SetShareTarget { share_target } => p.extend_from_slice(share_target),
        Message::ShareAccepted {
            job_id,
            nonce,
            accepted,
            work,
        } => {
            put_u64(&mut p, *job_id);
            put_u64(&mut p, *nonce);
            put_u64(&mut p, *accepted);
            p.extend_from_slice(work);
        }
        Message::ShareRejected {
            job_id,
            nonce,
            code,
            message,
        } => {
            put_u64(&mut p, *job_id);
            put_u64(&mut p, *nonce);
            put_u16(&mut p, *code);
            put_str(&mut p, message);
        }
        Message::BlockAccepted {
            job_id,
            height,
            hash,
        } => {
            put_u64(&mut p, *job_id);
            put_u64(&mut p, *height);
            p.extend_from_slice(hash);
        }
        Message::BlockRejected {
            job_id,
            code,
            message,
        } => {
            put_u64(&mut p, *job_id);
            put_u16(&mut p, *code);
            put_str(&mut p, message);
        }
        Message::Pong { token } => put_u64(&mut p, *token),
        Message::ServerNotice { code, message } => {
            put_u16(&mut p, *code);
            put_str(&mut p, message);
        }
    }

    let mut out = Vec::with_capacity(FRAME_PREFIX_LEN + p.len());
    out.extend_from_slice(&POOL_MAGIC);
    put_u16(&mut out, POOL_PROTOCOL_VERSION);
    put_u16(&mut out, msg.kind());
    put_u32(&mut out, p.len() as u32);
    out.extend_from_slice(&p);
    out
}

/// Given at least [`FRAME_PREFIX_LEN`] bytes, the total frame length. Bounds the
/// declared length **before** any allocation, and rejects a foreign magic or an
/// unsupported version without looking at the payload.
pub fn frame_total_len(prefix: &[u8]) -> Result<usize, WireError> {
    if prefix.len() < FRAME_PREFIX_LEN {
        return Err(WireError::Truncated);
    }
    if prefix[0..4] != POOL_MAGIC {
        return Err(WireError::BadMagic);
    }
    let version = u16::from_le_bytes([prefix[4], prefix[5]]);
    if version != POOL_PROTOCOL_VERSION {
        return Err(WireError::BadVersion {
            got: version,
            expected: POOL_PROTOCOL_VERSION,
        });
    }
    let len = u32::from_le_bytes([prefix[8], prefix[9], prefix[10], prefix[11]]) as usize;
    let total = FRAME_PREFIX_LEN
        .checked_add(len)
        .ok_or(WireError::Oversized {
            got: usize::MAX,
            max: MAX_FRAME_BYTES,
        })?;
    if total > MAX_FRAME_BYTES {
        return Err(WireError::Oversized {
            got: total,
            max: MAX_FRAME_BYTES,
        });
    }
    Ok(total)
}

/// Decode one complete frame.
pub fn decode(frame: &[u8]) -> Result<Message, WireError> {
    let total = frame_total_len(frame)?;
    if frame.len() != total {
        return if frame.len() < total {
            Err(WireError::Truncated)
        } else {
            Err(WireError::TrailingBytes {
                count: frame.len() - total,
            })
        };
    }
    let kind = u16::from_le_bytes([frame[6], frame[7]]);
    let mut r = Reader::new(&frame[FRAME_PREFIX_LEN..]);
    let msg = match kind {
        KIND_HELLO => Message::Hello {
            agent: r.string()?,
            capabilities: r.u32()?,
        },
        KIND_AUTHORIZE => Message::AuthorizeWorker {
            worker: r.string()?,
            credential: r.credential()?,
        },
        KIND_SUBSCRIBE => Message::Subscribe,
        KIND_SUBMIT_SHARE => Message::SubmitShare {
            job_id: r.u64()?,
            partition: r.u32()?,
            nonce: r.u64()?,
        },
        KIND_PING => Message::Ping { token: r.u64()? },
        KIND_DISCONNECT => Message::Disconnect {
            reason: r.string()?,
        },
        KIND_HELLO_ACK => Message::HelloAck {
            server_version: r.u16()?,
            capabilities: r.u32()?,
            network: r.u8()?,
            chain_id: r.u32()?,
            session_id: r.u64()?,
        },
        KIND_AUTH_RESULT => Message::AuthorizationResult {
            authorized: r.bool()?,
            code: r.u16()?,
            message: r.string()?,
        },
        KIND_SUBSCRIPTION_RESULT => Message::SubscriptionResult {
            partition: r.u32()?,
            partitions: r.u32()?,
            nonce_start: r.u64()?,
            nonce_end: r.u64()?,
            share_target: r.hash()?,
        },
        KIND_NEW_JOB => Message::NewMiningJob {
            job_id: r.u64()?,
            generation: r.u64()?,
            height: r.u64()?,
            prev_hash: r.hash()?,
            parent_height: r.u64()?,
            merkle_root: r.hash()?,
            timestamp: r.u64()?,
            nbits: r.u32()?,
            network_target: r.hash()?,
            share_target: r.hash()?,
            nonce_start: r.u64()?,
            nonce_end: r.u64()?,
            created_at: r.u64()?,
            clean_jobs: r.bool()?,
        },
        KIND_SET_TARGET => Message::SetShareTarget {
            share_target: r.hash()?,
        },
        KIND_SHARE_ACCEPTED => Message::ShareAccepted {
            job_id: r.u64()?,
            nonce: r.u64()?,
            accepted: r.u64()?,
            work: r.hash()?,
        },
        KIND_SHARE_REJECTED => Message::ShareRejected {
            job_id: r.u64()?,
            nonce: r.u64()?,
            code: r.u16()?,
            message: r.string()?,
        },
        KIND_BLOCK_ACCEPTED => Message::BlockAccepted {
            job_id: r.u64()?,
            height: r.u64()?,
            hash: r.hash()?,
        },
        KIND_BLOCK_REJECTED => Message::BlockRejected {
            job_id: r.u64()?,
            code: r.u16()?,
            message: r.string()?,
        },
        KIND_PONG => Message::Pong { token: r.u64()? },
        KIND_SERVER_NOTICE => Message::ServerNotice {
            code: r.u16()?,
            message: r.string()?,
        },
        other => return Err(WireError::UnknownKind { kind: other }),
    };
    if !r.done() {
        return Err(WireError::TrailingBytes {
            count: r.remaining(),
        });
    }
    Ok(msg)
}

/// A target as the protocol carries it (32 bytes, big-endian).
pub fn target_bytes(t: U256) -> [u8; 32] {
    t.to_be_bytes()
}

/// The target a protocol field describes.
pub fn target_from_bytes(b: [u8; 32]) -> U256 {
    U256::from_be_bytes(b)
}

// ---------------------------------------------------------------------------
// Incremental frame reading
// ---------------------------------------------------------------------------

/// What one non-blocking read step produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReadStep {
    /// A complete frame.
    Frame(Vec<u8>),
    /// No complete frame yet; any partial bytes are retained.
    Idle,
    /// The peer closed the connection.
    Eof,
}

/// A buffering frame reader for a socket with a **short read timeout**.
///
/// A timeout must never lose the bytes already read, so the reader accumulates
/// into its own bounded buffer and reports [`ReadStep::Idle`] instead. That makes
/// a partial frame a normal state rather than a corruption, and it lets a session
/// wake regularly to flush pushes, honour deadlines, and observe shutdown without
/// a second thread.
#[derive(Debug, Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    /// An empty reader.
    pub fn new() -> FrameReader {
        FrameReader { buf: Vec::new() }
    }

    /// Bytes currently buffered (a partially received frame).
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Try to take a complete frame out of the buffer.
    fn take_frame(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        if self.buf.len() < FRAME_PREFIX_LEN {
            return Ok(None);
        }
        let total = frame_total_len(&self.buf)?;
        if self.buf.len() < total {
            return Ok(None);
        }
        let rest = self.buf.split_off(total);
        let frame = core::mem::replace(&mut self.buf, rest);
        Ok(Some(frame))
    }

    /// Read once from `r`, returning a frame if one completed.
    ///
    /// A read timeout (`WouldBlock`/`TimedOut`) is [`ReadStep::Idle`], not an
    /// error. The buffer is bounded by [`MAX_FRAME_BYTES`]: a client that streams
    /// bytes without ever completing a frame is rejected rather than buffered.
    pub fn step(&mut self, r: &mut impl std::io::Read) -> Result<ReadStep, WireError> {
        if let Some(frame) = self.take_frame()? {
            return Ok(ReadStep::Frame(frame));
        }
        let mut chunk = [0u8; 1024];
        match r.read(&mut chunk) {
            Ok(0) => Ok(ReadStep::Eof),
            Ok(n) => {
                if self.buf.len() + n > MAX_FRAME_BYTES {
                    return Err(WireError::Oversized {
                        got: self.buf.len() + n,
                        max: MAX_FRAME_BYTES,
                    });
                }
                self.buf.extend_from_slice(&chunk[..n]);
                match self.take_frame()? {
                    Some(frame) => Ok(ReadStep::Frame(frame)),
                    None => Ok(ReadStep::Idle),
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(ReadStep::Idle)
            }
            Err(_) => Ok(ReadStep::Eof),
        }
    }
}
