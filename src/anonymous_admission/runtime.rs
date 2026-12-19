//! Local-only experimental executor. One nonblocking I/O thread, four compute
//! workers, one shared AP-1 gate; no per-connection threads or public bind.
use super::*;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{self, SyncSender, TryRecvError},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub type Responder = Arc<dyn Fn(Service, &Session, &[u8]) -> io::Result<Vec<u8>> + Send + Sync>;
struct Task {
    id: u64,
    service: Service,
    session: Arc<Session>,
    frame: Vec<u8>,
    job: Job,
}
struct Answer {
    id: u64,
    session: Arc<Session>,
    bytes: io::Result<Vec<u8>>,
    job: Job,
}
enum Phase {
    Auth,
    Proof,
    Prefix,
    Body,
    Ready,
    Running,
    Response,
}
struct Connection {
    id: u64,
    socket: TcpStream,
    service: Service,
    phase: Phase,
    pending: Option<Pending>,
    session: Option<Arc<Session>>,
    auth: [u8; 96],
    small: [u8; 105],
    read: usize,
    input: Vec<u8>,
    target: usize,
    job: Option<Job>,
    output: Vec<u8>,
    written: usize,
    charged_until: usize,
    deadline: Instant,
    frames: usize,
    charged_input: usize,
}
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        self.output.fill(0);
    }
}
impl Connection {
    fn step(&mut self, pin: [u8; 32], tasks: &SyncSender<Task>) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "AP1 absolute deadline",
            ));
        }
        if !self.output.is_empty() {
            let cap = if matches!(self.phase, Phase::Response) {
                self.charged_until
            } else {
                usize::MAX
            };
            match self.socket.write(
                &self.output[self.written..self.output.len().min(self.written + CHUNK).min(cap)],
            ) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => self.written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
            if self.written < self.output.len() {
                return Ok(());
            }
            self.output.fill(0);
            self.output = Vec::new();
            self.written = 0;
            if matches!(self.phase, Phase::Response) {
                self.job.take();
                self.phase = Phase::Prefix;
                self.read = 0;
            }
        }
        if matches!(self.phase, Phase::Ready) {
            let job = self.job.as_mut().unwrap();
            if self.charged_input < self.input.len() {
                let n = (self.input.len() - self.charged_input).min(CHUNK);
                match job.input_chunk(n) {
                    Ok(()) => self.charged_input += n,
                    Err(Error::Saturated) => return Ok(()),
                    Err(e) => return Err(err(e)),
                }
                if self.charged_input < self.input.len() {
                    return Ok(());
                }
            }
            if !job.response_reserved {
                match job.reserve_response(FRAME) {
                    Ok(()) => {}
                    Err(Error::Saturated) => return Ok(()),
                    Err(e) => return Err(err(e)),
                }
            }
            match job.start() {
                Ok(()) => {}
                Err(Error::Saturated) => return Ok(()),
                Err(e) => return Err(err(e)),
            }
            let task = Task {
                id: self.id,
                service: self.service,
                session: self.session.as_ref().unwrap().clone(),
                frame: std::mem::take(&mut self.input),
                job: self.job.take().unwrap(),
            };
            tasks
                .try_send(task)
                .map_err(|_| io::Error::other("bounded task queue rejected"))?;
            self.phase = Phase::Running;
            return Ok(());
        }
        if matches!(self.phase, Phase::Running | Phase::Response) {
            return Ok(());
        }
        let need = match self.phase {
            Phase::Auth => 88,
            Phase::Proof => 105,
            Phase::Prefix => 9,
            Phase::Body => self.target,
            _ => unreachable!(),
        };
        let read = if matches!(self.phase, Phase::Body) {
            self.socket
                .read(&mut self.input[self.read..need.min(self.read + CHUNK)])
        } else {
            self.socket.read(&mut self.small[self.read..need])
        };
        match read {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => self.read += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) => return Err(e),
        }
        if self.read < need {
            return Ok(());
        }
        self.read = 0;
        match self.phase {
            Phase::Auth => {
                let p = self.pending.as_ref().unwrap();
                p.verification().map_err(err)?;
                connector::verify(
                    self.auth,
                    self.small[..88].try_into().unwrap(),
                    pin,
                    self.service,
                )
                .map_err(err)?;
                self.output.push(1);
                self.output.extend_from_slice(p.challenge().bytes());
                self.phase = Phase::Proof;
            }
            Phase::Proof => {
                let p = self.pending.take().unwrap();
                let (session, ticket) = p
                    .finish(Proof::parse(self.small).map_err(err)?)
                    .map_err(err)?;
                let session = Arc::new(session);
                self.deadline = session
                    .deadline()
                    .map_err(err)?
                    .min(Instant::now() + Duration::from_secs(30));
                self.output.extend_from_slice(&ticket.0.to_bytes());
                self.session = Some(session);
                self.phase = Phase::Prefix;
            }
            Phase::Prefix => {
                let session = self.session.as_ref().unwrap();
                self.frames += 1;
                if self.frames > 64 {
                    return Err(io::Error::other("anonymous frame count"));
                }
                let prefix = &self.small[..9];
                let total = frame_len(self.service, prefix).map_err(|e| {
                    let _ = session.note(Offence::MalformedPacket);
                    e
                })?;
                if total > FRAME {
                    let _ = session.note(Offence::OversizedPacket);
                    return Err(io::Error::other("frame limit"));
                }
                self.job = Some(session.enqueue(total).map_err(err)?);
                self.charged_input = 0;
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(total)
                    .map_err(|_| io::Error::other("payload allocation"))?;
                bytes.resize(total, 0);
                bytes[..9].copy_from_slice(prefix);
                self.input = bytes;
                self.target = total;
                self.read = 9;
                self.phase = if total == 9 {
                    Phase::Ready
                } else {
                    Phase::Body
                };
            }
            Phase::Body => {
                self.phase = Phase::Ready;
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}
fn err(e: Error) -> io::Error {
    io::Error::other(format!("AP1 {e:?}"))
}
fn frame_len(service: Service, p: &[u8]) -> io::Result<usize> {
    if p.get(..4) == Some(b"VAP1") {
        return paging::frame_len(p);
    }
    match (service, &p[..4]) {
        (Service::Blocks, b"VFP1") => {
            crate::frozen_p2p::frame_total_len(p).map_err(|_| io::Error::other("header frame"))
        }
        (Service::Blocks, b"VBP1") => {
            crate::body_p2p::frame_total_len(p).map_err(|_| io::Error::other("body frame"))
        }
        (Service::Transactions, b"VTP1") => {
            crate::tx_p2p::frame_total_len(p).map_err(|_| io::Error::other("transaction frame"))
        }
        _ => Err(io::Error::other("frame family")),
    }
}
fn valid(service: Service, p: &[u8]) -> bool {
    if p.get(..4) == Some(b"VAP1") {
        return matches!(paging::decode(p), Ok(paging::Message::Request { service: s, .. }) if s == service);
    }
    match (service, &p[..4]) {
        (Service::Blocks, b"VFP1") => crate::frozen_p2p::decode_message(p).is_ok(),
        (Service::Blocks, b"VBP1") => crate::body_p2p::decode_message(p).is_ok(),
        (Service::Transactions, b"VTP1") => crate::tx_p2p::decode_message(p).is_ok(),
        _ => false,
    }
}
#[derive(Debug)]
pub struct Report {
    pub io_joined: bool,
    pub workers_joined: usize,
    pub active: usize,
    pub queue_failures: usize,
    pub cleanup_pass: bool,
}
pub struct LocalRuntime {
    addrs: [SocketAddr; 2],
    gate: Arc<Gate>,
    stop: Arc<AtomicBool>,
    io: Option<JoinHandle<()>>,
    workers: Vec<JoinHandle<()>>,
    failures: Arc<AtomicUsize>,
}
impl LocalRuntime {
    pub fn bind(
        addrs: [SocketAddr; 2],
        hardening: [Arc<Hardening>; 2],
        pin: [u8; 32],
        difficulty: u8,
        respond: Responder,
    ) -> io::Result<Self> {
        if addrs.iter().any(|a| !a.ip().is_loopback()) {
            return Err(io::Error::other("AP1 local bind only"));
        }
        let listeners = [TcpListener::bind(addrs[0])?, TcpListener::bind(addrs[1])?];
        let addrs = [listeners[0].local_addr()?, listeners[1].local_addr()?];
        for l in &listeners {
            l.set_nonblocking(true)?;
        }
        let gate = Gate::experimental(difficulty).map_err(err)?;
        let stop = Arc::new(AtomicBool::new(false));
        let failures = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::sync_channel::<Task>(QUEUED);
        let rx = Arc::new(Mutex::new(rx));
        let (results, answers) = mpsc::sync_channel::<Answer>(WORKERS);
        let mut workers = Vec::new();
        for _ in 0..WORKERS {
            let (rx, out, stop, respond, failures) = (
                rx.clone(),
                results.clone(),
                stop.clone(),
                respond.clone(),
                failures.clone(),
            );
            workers.push(thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let task = {
                        let Ok(rx) = rx.lock() else {
                            failures.fetch_add(1, Ordering::SeqCst);
                            return;
                        };
                        rx.recv_timeout(Duration::from_millis(20))
                    };
                    let Ok(task) = task else {
                        continue;
                    };
                    let result = (|| {
                        task.session.allowed().map_err(err)?;
                        if !valid(task.service, &task.frame) {
                            let _ = task.session.note(Offence::MalformedPacket);
                            return Err(io::Error::other("malformed native request"));
                        }
                        // Charge chunks without sleeping on a worker. A rate-limited
                        // request is closed, never allowed to park all compute slots.
                        let response =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                respond(task.service, &task.session, &task.frame)
                            }))
                            .map_err(|_| {
                                failures.fetch_add(1, Ordering::SeqCst);
                                io::Error::other("responder panic")
                            })??;
                        task.session.allowed().map_err(err)?;
                        if response.len() > FRAME {
                            return Err(io::Error::other("responder bound"));
                        }
                        Ok(response)
                    })();
                    if out
                        .try_send(Answer {
                            id: task.id,
                            session: task.session,
                            bytes: result,
                            job: task.job,
                        })
                        .is_err()
                        && !stop.load(Ordering::SeqCst)
                    {
                        failures.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }));
        }
        drop(results);
        let (io_gate, io_stop) = (gate.clone(), stop.clone());
        let io = thread::spawn(move || {
            let mut connections = Vec::<Connection>::with_capacity(PRE + ADMITTED);
            let mut serial = 0u64;
            let mut round = 0usize;
            while !io_stop.load(Ordering::SeqCst) {
                for i in 0..2 {
                    for _ in 0..4 {
                        let (s, _) = match listeners[i].accept() {
                            Ok(s) => s,
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                            Err(_) => break,
                        };
                        if connections.len() >= PRE + ADMITTED {
                            let _ = s.shutdown(Shutdown::Both);
                            continue;
                        }
                        let service = if i == 0 {
                            Service::Blocks
                        } else {
                            Service::Transactions
                        };
                        let Ok(pending) = io_gate.begin_for(service, &hardening[i]) else {
                            let _ = s.shutdown(Shutdown::Both);
                            continue;
                        };
                        let Ok(auth) = connector::challenge(&s, service) else {
                            continue;
                        };
                        if s.set_nonblocking(true).is_err() {
                            continue;
                        }
                        let Ok(deadline) = pending.deadline() else {
                            continue;
                        };
                        serial = match serial.checked_add(1) {
                            Some(id) => id,
                            None => return,
                        };
                        connections.push(Connection {
                            id: serial,
                            socket: s,
                            service,
                            phase: Phase::Auth,
                            pending: Some(pending),
                            session: None,
                            auth,
                            small: [0; 105],
                            read: 0,
                            input: Vec::new(),
                            target: 0,
                            job: None,
                            output: auth.to_vec(),
                            written: 0,
                            charged_until: 0,
                            deadline,
                            frames: 0,
                            charged_input: 0,
                        });
                    }
                }
                loop {
                    match answers.try_recv() {
                        Ok(mut answer) => {
                            if let Err(e) = answer.job.finish_compute() {
                                answer.bytes = Err(err(e));
                            }
                            if let Some(c) = connections.iter_mut().find(|c| c.id == answer.id) {
                                match answer.bytes {
                                    Ok(bytes) => {
                                        c.output = bytes;
                                        c.written = 0;
                                        c.charged_until = 0;
                                        c.job = Some(answer.job);
                                        c.phase = Phase::Response;
                                        c.deadline = answer
                                            .session
                                            .deadline()
                                            .unwrap_or_else(|_| Instant::now());
                                    }
                                    Err(_) => {
                                        c.deadline = Instant::now();
                                    }
                                }
                            }
                        }
                        Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                    }
                }
                // Rotating starting index gives each eligible connection an I/O
                // and dispatch opportunity; no circuit or ticket priority.
                if !connections.is_empty() {
                    round %= connections.len();
                    connections.rotate_left(round);
                    round = 1;
                }
                let mut i = 0;
                while i < connections.len() {
                    // Response byte tokens apply before each bounded write.
                    let charge = if matches!(connections[i].phase, Phase::Response)
                        && !connections[i].output.is_empty()
                        && connections[i].written >= connections[i].charged_until
                    {
                        let c = &mut connections[i];
                        let n = (c.output.len() - c.written).min(CHUNK);
                        let r = c.job.as_ref().unwrap().egress(n);
                        if r.is_ok() {
                            c.charged_until = c.written + n;
                        }
                        r
                    } else {
                        Ok(())
                    };
                    if matches!(charge, Err(Error::Saturated)) {
                        i += 1;
                        continue;
                    }
                    if charge.is_err() || connections[i].step(pin, &tx).is_err() {
                        connections.swap_remove(i);
                    } else {
                        i += 1;
                    }
                }
                thread::sleep(Duration::from_millis(2));
            }
            connections.clear();
            drop(tx);
        });
        Ok(Self {
            addrs,
            gate,
            stop,
            io: Some(io),
            workers,
            failures,
        })
    }
    pub fn addrs(&self) -> [SocketAddr; 2] {
        self.addrs
    }
    pub fn snapshot(&self) -> Result<Snapshot> {
        self.gate.snapshot()
    }
    pub fn shutdown(&mut self) -> Report {
        self.shutdown_until(Instant::now() + Duration::from_secs(10))
    }
    pub fn shutdown_until(&mut self, deadline: Instant) -> Report {
        self.stop.store(true, Ordering::SeqCst);
        while Instant::now() < deadline
            && (self.io.as_ref().is_some_and(|h| !h.is_finished())
                || self.workers.iter().any(|h| !h.is_finished()))
        {
            thread::sleep(Duration::from_millis(2));
        }
        let io_joined = match self.io.take() {
            Some(h) if h.is_finished() => h.join().is_ok(),
            Some(_) => false,
            None => true,
        };
        let mut joined = 0;
        for h in self.workers.drain(..) {
            if h.is_finished() && h.join().is_ok() {
                joined += 1;
            }
        }
        let snapshot = self.gate.snapshot();
        let active = snapshot.as_ref().map_or(usize::MAX, |s| {
            s.pending + s.admitted + s.workers + s.queued + s.bytes
        });
        let failures = self.failures.load(Ordering::SeqCst);
        Report {
            io_joined,
            workers_joined: joined,
            active,
            queue_failures: failures,
            cleanup_pass: io_joined && joined == WORKERS && active == 0 && failures == 0,
        }
    }
}
impl Drop for LocalRuntime {
    fn drop(&mut self) {
        if self.io.is_some() {
            let r = self.shutdown();
            if !r.cleanup_pass {
                eprintln!("AP1 cleanup FAIL {r:?}");
            }
        }
    }
}

#[cfg(test)]
mod phase2_tests;
