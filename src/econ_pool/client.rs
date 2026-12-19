//! The miner side of the pool protocol (Phase 118).
//!
//! A deliberately small, blocking client: it exists so the transport can be
//! exercised end to end, and so a future miner binary has a supported entry point
//! instead of re-deriving the framing. It holds no key, and it computes its
//! candidate digests with the **frozen** proof-of-work primitives — exactly as an
//! independent miner would, which is what makes the round-trip tests meaningful.

use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::block_validation::header_pow_hash;
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::u256::U256;
use crate::veltrishash::VeltrisHashParams;

use super::errors::PoolError;
use super::protocol::{
    Credential, FrameReader, Message, ReadStep, decode, encode, target_from_bytes,
};

/// A blocking pool client.
pub struct PoolClient {
    stream: TcpStream,
    reader: FrameReader,
    /// How long [`PoolClient::recv`] waits for a frame.
    pub deadline: Duration,
}

impl PoolClient {
    /// Connect to a pool server.
    pub fn connect(addr: SocketAddr, deadline: Duration) -> Result<PoolClient, PoolError> {
        let stream =
            TcpStream::connect_timeout(&addr, deadline).map_err(|_| PoolError::Io("connect"))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .map_err(|_| PoolError::Io("set read timeout"))?;
        stream
            .set_write_timeout(Some(deadline))
            .map_err(|_| PoolError::Io("set write timeout"))?;
        let _ = stream.set_nodelay(true);
        Ok(PoolClient {
            stream,
            reader: FrameReader::new(),
            deadline,
        })
    }

    /// Send one message.
    pub fn send(&mut self, msg: &Message) -> Result<(), PoolError> {
        self.send_raw(&encode(msg))
    }

    /// Send raw bytes — used to exercise malformed and oversized frames.
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), PoolError> {
        self.stream
            .write_all(bytes)
            .map_err(|_| PoolError::Io("write"))?;
        self.stream.flush().map_err(|_| PoolError::Io("flush"))
    }

    /// Wait for one message, up to [`PoolClient::deadline`].
    pub fn recv(&mut self) -> Result<Message, PoolError> {
        let until = Instant::now() + self.deadline;
        loop {
            match self.reader.step(&mut self.stream)? {
                ReadStep::Frame(f) => return Ok(decode(&f)?),
                ReadStep::Eof => return Err(PoolError::Io("connection closed")),
                ReadStep::Idle => {
                    if Instant::now() >= until {
                        return Err(PoolError::Io("timed out waiting for a frame"));
                    }
                }
            }
        }
    }

    /// Wait for one message, returning `None` if the peer closed instead.
    pub fn recv_or_close(&mut self) -> Option<Message> {
        self.recv().ok()
    }

    /// Send a message and wait for the answer.
    pub fn request(&mut self, msg: &Message) -> Result<Message, PoolError> {
        self.send(msg)?;
        self.recv()
    }

    /// Perform the handshake.
    pub fn hello(&mut self, agent: &str) -> Result<Message, PoolError> {
        self.request(&Message::Hello {
            agent: agent.to_string(),
            capabilities: super::protocol::SERVER_CAPABILITIES,
        })
    }

    /// Authorize a worker; returns whether the server accepted it.
    pub fn authorize(&mut self, worker: &str, secret: &[u8]) -> Result<Message, PoolError> {
        let credential = Credential::new(secret)?;
        self.request(&Message::AuthorizeWorker {
            worker: worker.to_string(),
            credential,
        })
    }

    /// Subscribe, returning the subscription result and the first job.
    pub fn subscribe(&mut self) -> Result<(Message, Message), PoolError> {
        self.send(&Message::Subscribe)?;
        let first = self.recv()?;
        let second = self.recv()?;
        Ok((first, second))
    }

    /// Submit a nonce.
    pub fn submit(
        &mut self,
        job_id: u64,
        partition: u32,
        nonce: u64,
    ) -> Result<Message, PoolError> {
        self.request(&Message::SubmitShare {
            job_id,
            partition,
            nonce,
        })
    }

    /// Close the connection.
    pub fn close(self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

// ---------------------------------------------------------------------------
// The miner side of a job
// ---------------------------------------------------------------------------

/// What a miner needs about the network to hash a candidate header. A real miner
/// gets these from its own configuration, never from the pool.
#[derive(Clone, Copy, Debug)]
pub struct MinerContext {
    /// The network magic.
    pub network_magic: u32,
    /// The VeltrisHash parameters.
    pub pow_params: VeltrisHashParams,
}

/// A job as a miner sees it, extracted from [`Message::NewMiningJob`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct JobView {
    /// The job identity.
    pub job_id: u64,
    /// The candidate height.
    pub height: u64,
    /// The economic parent.
    pub prev_hash: [u8; 32],
    /// The body commitment.
    pub merkle_root: [u8; 32],
    /// The header timestamp.
    pub timestamp: u64,
    /// The compact target.
    pub nbits: u32,
    /// The network target.
    pub network_target: U256,
    /// The assigned share target.
    pub share_target: U256,
    /// The first nonce of the assigned partition.
    pub nonce_start: u64,
    /// The last nonce of the assigned partition.
    pub nonce_end: u64,
}

impl JobView {
    /// Extract a job from a [`Message::NewMiningJob`], or `None` for any other
    /// message.
    pub fn from_message(msg: &Message) -> Option<JobView> {
        match msg {
            Message::NewMiningJob {
                job_id,
                height,
                prev_hash,
                merkle_root,
                timestamp,
                nbits,
                network_target,
                share_target,
                nonce_start,
                nonce_end,
                ..
            } => Some(JobView {
                job_id: *job_id,
                height: *height,
                prev_hash: *prev_hash,
                merkle_root: *merkle_root,
                timestamp: *timestamp,
                nbits: *nbits,
                network_target: target_from_bytes(*network_target),
                share_target: target_from_bytes(*share_target),
                nonce_start: *nonce_start,
                nonce_end: *nonce_end,
            }),
            _ => None,
        }
    }

    /// The candidate header for `nonce`.
    pub fn header(&self, nonce: u64) -> CanonicalHeader {
        CanonicalHeader {
            height: self.height,
            prev_hash: self.prev_hash,
            merkle_root: self.merkle_root,
            timestamp: self.timestamp,
            nbits: self.nbits,
            nonce,
        }
    }

    /// The frozen proof-of-work digest for `nonce`.
    pub fn pow_hash(&self, ctx: &MinerContext, nonce: u64) -> [u8; 32] {
        header_pow_hash(
            ctx.network_magic,
            &self.header(nonce).serialize(),
            &ctx.pow_params,
        )
    }

    /// Search this job's own partition for a nonce meeting `target`.
    pub fn solve(&self, ctx: &MinerContext, target: U256, max_hashes: u64) -> Option<u64> {
        let mut nonce = self.nonce_start;
        for _ in 0..max_hashes {
            if hash_meets_target(&self.pow_hash(ctx, nonce), target) {
                return Some(nonce);
            }
            if nonce == self.nonce_end {
                break;
            }
            nonce += 1;
        }
        None
    }

    /// Search for a nonce meeting the share target but **not** the network
    /// target — a plain share.
    pub fn solve_share_only(&self, ctx: &MinerContext, max_hashes: u64) -> Option<u64> {
        let mut nonce = self.nonce_start;
        for _ in 0..max_hashes {
            let d = self.pow_hash(ctx, nonce);
            if hash_meets_target(&d, self.share_target)
                && !hash_meets_target(&d, self.network_target)
            {
                return Some(nonce);
            }
            if nonce == self.nonce_end {
                break;
            }
            nonce += 1;
        }
        None
    }
}
