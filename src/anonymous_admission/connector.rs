//! Authenticated connector metadata; never a claim of original IP/personhood.
//! The pinned connector credential must be delivered privately in memory. This
//! does NOT isolate credentials from an OS administrator or same-user debugger.
use super::*;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};

pub struct Identity(SigningKey);
impl Identity {
    pub(crate) fn answer(
        &self,
        c: [u8; 96],
        service: Service,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> io::Result<[u8; 88]> {
        if !local.ip().is_loopback()
            || !remote.ip().is_loopback()
            || &c[..8] != b"AP1LINK2"
            || c[8] != service as u8
            || c[9..16].iter().any(|b| *b != 0)
            || c[84..].iter().any(|b| *b != 0)
            || c[48..66] != addr(remote)
            || c[66..84] != addr(local)
        {
            return Err(io::Error::other("connector channel binding"));
        }
        let mut m = [0; 24];
        m[..8].copy_from_slice(b"ANONMETA");
        m[8] = service as u8;
        let mut proof = [0; 88];
        proof[..24].copy_from_slice(&m);
        proof[24..].copy_from_slice(&self.0.sign(&message(&c, &m)).to_bytes());
        Ok(proof)
    }
    pub fn generate() -> Result<Self> {
        let mut seed = [0; 32];
        OsRng
            .try_fill_bytes(&mut seed)
            .map_err(|_| Error::Entropy)?;
        let key = Self(SigningKey::from_bytes(&seed));
        seed.fill(0);
        Ok(key)
    }
    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }
}
fn addr(a: SocketAddr) -> [u8; 18] {
    let mut b = [0; 18];
    let ip = match a.ip() {
        std::net::IpAddr::V4(a) => a.to_ipv6_mapped(),
        std::net::IpAddr::V6(a) => a,
    };
    b[..16].copy_from_slice(&ip.octets());
    b[16..].copy_from_slice(&a.port().to_be_bytes());
    b
}
pub(crate) fn challenge(s: &TcpStream, service: Service) -> io::Result<[u8; 96]> {
    if !s.local_addr()?.ip().is_loopback() || !s.peer_addr()?.ip().is_loopback() {
        return Err(io::Error::other("connector must be local"));
    }
    let mut b = [0; 96];
    b[..8].copy_from_slice(b"AP1LINK2");
    b[8] = service as u8;
    OsRng
        .try_fill_bytes(&mut b[16..48])
        .map_err(|_| io::Error::other("connector entropy"))?;
    b[48..66].copy_from_slice(&addr(s.local_addr()?));
    b[66..84].copy_from_slice(&addr(s.peer_addr()?));
    Ok(b)
}
fn message(c: &[u8; 96], m: &[u8; 24]) -> [u8; 120] {
    let mut out = [0; 120];
    out[..96].copy_from_slice(c);
    out[96..].copy_from_slice(m);
    out
}
pub fn accept(
    s: &mut TcpStream,
    p: &Pending,
    pinned: [u8; 32],
    service: Service,
) -> io::Result<()> {
    s.set_nonblocking(false)?;
    let challenge = challenge(s, service)?;
    let deadline = p.deadline().map_err(io::Error::other)?;
    let mut io = wire::DeadlineStream::until(s, deadline);
    io.write_all(&challenge)?;
    let mut proof = [0; 88];
    io.read_exact(&mut proof)?;
    p.verification().map_err(io::Error::other)?;
    verify(challenge, proof, pinned, service).map_err(io::Error::other)?;
    io.write_all(&[1])
}
pub fn connect(
    s: &mut TcpStream,
    key: &Identity,
    service: Service,
    circuit: u64,
    deadline: Instant,
) -> io::Result<()> {
    s.set_nonblocking(false)?;
    let local = addr(s.local_addr()?);
    let remote = addr(s.peer_addr()?);
    let mut io = wire::DeadlineStream::until(s, deadline);
    let mut c = [0; 96];
    io.read_exact(&mut c)?;
    // Bind both real socket endpoints: a local proxy cannot forward another
    // socket's challenge to this signer and transfer authenticated admission.
    if &c[..8] != b"AP1LINK2"
        || c[8] != service as u8
        || c[9..16].iter().any(|b| *b != 0)
        || c[84..].iter().any(|b| *b != 0)
        || c[48..66] != remote
        || c[66..84] != local
    {
        return Err(io::Error::other("connector channel binding"));
    }
    let mut m = [0; 24];
    m[..8].copy_from_slice(b"ANONMETA");
    m[8] = service as u8;
    m[16..].copy_from_slice(&circuit.to_le_bytes());
    let mut proof = [0; 88];
    proof[..24].copy_from_slice(&m);
    proof[24..].copy_from_slice(&key.0.sign(&message(&c, &m)).to_bytes());
    io.write_all(&proof)?;
    let mut ack = [0];
    io.read_exact(&mut ack)?;
    if ack != [1] {
        return Err(io::Error::other("connector rejected"));
    }
    Ok(())
}
pub(crate) fn verify(
    c: [u8; 96],
    proof: [u8; 88],
    pinned: [u8; 32],
    service: Service,
) -> Result<()> {
    if &c[..8] != b"AP1LINK2"
        || c[8] != service as u8
        || c[9..16].iter().any(|b| *b != 0)
        || c[84..].iter().any(|b| *b != 0)
    {
        return Err(Error::Invalid);
    }
    let m: [u8; 24] = proof[..24].try_into().unwrap();
    if &m[..8] != b"ANONMETA" || m[8] != service as u8 || m[9..16].iter().any(|b| *b != 0) {
        return Err(Error::Invalid);
    }
    VerifyingKey::from_bytes(&pinned)
        .map_err(|_| Error::Invalid)?
        .verify_strict(
            &message(&c, &m),
            &Signature::from_bytes(&proof[24..].try_into().unwrap()),
        )
        .map_err(|_| Error::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phase2_connector_forgery_replay_service_and_tuple_binding() {
        let key = Identity::generate().unwrap();
        let mut c = [0; 96];
        c[..8].copy_from_slice(b"AP1LINK2");
        c[8] = 1;
        c[16] = 3;
        let mut m = [0; 24];
        m[..8].copy_from_slice(b"ANONMETA");
        m[8] = 1;
        let mut proof = [0; 88];
        proof[..24].copy_from_slice(&m);
        proof[24..].copy_from_slice(&key.0.sign(&message(&c, &m)).to_bytes());
        assert!(verify(c, proof, key.public(), Service::Blocks).is_ok());
        let bad = Identity::generate().unwrap();
        assert!(verify(c, proof, bad.public(), Service::Blocks).is_err());
        for index in [16, 48, 66] {
            let mut altered = c;
            altered[index] ^= 1;
            assert!(verify(altered, proof, key.public(), Service::Blocks).is_err());
        }
        assert!(verify(c, proof, key.public(), Service::Transactions).is_err());
        proof[16] ^= 1;
        assert!(verify(c, proof, key.public(), Service::Blocks).is_err());
    }
}
