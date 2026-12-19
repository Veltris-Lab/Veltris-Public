//! Fixed preface over an ALREADY protected connector. No listeners/Tor are
//! created here. Raw public/loopback sockets are not authenticated by AP-1.
use super::*;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub struct DeadlineStream<'a> {
    stream: &'a mut TcpStream,
    end: Instant,
}
impl<'a> DeadlineStream<'a> {
    pub fn until(stream: &'a mut TcpStream, end: Instant) -> Self {
        Self { stream, end }
    }
    fn left(&self) -> io::Result<Duration> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::Error::new(io::ErrorKind::TimedOut, "AP1 deadline"))
        } else {
            Ok(left)
        }
    }
}
impl Read for DeadlineStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        self.stream.read(buf)
    }
}
impl Write for DeadlineStream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn ioerror(e: Error) -> io::Error {
    io::Error::other(format!("AP1 {e:?}"))
}
pub fn server(stream: &mut TcpStream, pending: Pending) -> io::Result<Session> {
    // Windows accepted sockets may inherit a nonblocking listener's mode.
    // Absolute read/write deadlines require blocking I/O with clipped timeouts.
    stream.set_nonblocking(false)?;
    // Deadline starts at gate acquisition, never after a slow dispatch queue.
    let deadline = {
        let s = pending.gate.lock().map_err(ioerror)?;
        let slot = s
            .slots
            .iter()
            .find(|x| x.id == pending.id)
            .ok_or_else(|| ioerror(Error::Expired))?;
        pending.gate.origin + Duration::from_millis(slot.started.saturating_add(PRE_MS))
    };
    let mut io = DeadlineStream::until(stream, deadline);
    io.write_all(pending.challenge.bytes())?;
    let mut proof = [0; 105];
    io.read_exact(&mut proof)?;
    let (session, ticket) = pending
        .finish(Proof::parse(proof).map_err(ioerror)?)
        .map_err(ioerror)?;
    // Only for an encrypted onion/protected local channel; not a public TCP API.
    io.write_all(&ticket.0.to_bytes())?;
    Ok(session)
}
/// Caller explicitly selects cost/latency bounds; no production default.
pub fn client(
    stream: &mut TcpStream,
    service: Service,
    ticket: Option<Ticket>,
    max_difficulty: u8,
    attempts: u64,
    deadline: Instant,
) -> io::Result<Ticket> {
    stream.set_nonblocking(false)?;
    let mut io = DeadlineStream::until(stream, deadline);
    let mut c = [0; 64];
    io.read_exact(&mut c)?;
    let challenge = Challenge::parse(c).map_err(ioerror)?;
    if c[8] != service as u8 || challenge.difficulty() > max_difficulty {
        return Err(ioerror(Error::Difficulty));
    }
    let proof = match ticket {
        Some(ticket) => ticket.resume(challenge),
        None => Proof::Work(
            solve(challenge, attempts, &|| Instant::now() >= deadline).map_err(ioerror)?,
        ),
    };
    io.write_all(&proof.encode())?;
    let mut secret = [0; 32];
    io.read_exact(&mut secret)?;
    let ticket = Ticket(SigningKey::from_bytes(&secret));
    secret.fill(0);
    Ok(ticket)
}
