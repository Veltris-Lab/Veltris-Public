//! Strict onion v3 endpoints and bounded SOCKS5. No DNS or clearnet fallback.
use super::wire::DeadlineStream;
use sha3::{Digest, Sha3_256};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Instant;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Endpoint {
    Direct(SocketAddr),
    Onion { host: String, port: u16 },
}
impl Endpoint {
    pub fn parse(value: &str, default: u16) -> io::Result<Self> {
        let bad = || io::Error::other("invalid peer endpoint");
        if value.len() > 80 || value.trim() != value || default == 0 {
            return Err(bad());
        }
        if let Ok(addr) = value.parse::<SocketAddr>() {
            if addr.port() == 0 {
                return Err(bad());
            }
            return Ok(Self::Direct(addr));
        }
        if let Ok(ip) = value.parse::<std::net::IpAddr>() {
            return Ok(Self::Direct(SocketAddr::new(ip, default)));
        }
        let (host, port) = match value.split_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| bad())?),
            None => (value, default),
        };
        if port == 0 || !host.ends_with(".onion") || host.len() != 62 {
            return Err(bad());
        }
        let mut raw = [0; 35];
        let mut acc = 0u32;
        let mut bits = 0;
        let mut n = 0;
        for b in host[..56].bytes() {
            let v = match b {
                b'a'..=b'z' => b - b'a',
                b'2'..=b'7' => b - b'2' + 26,
                _ => return Err(bad()),
            };
            acc = (acc << 5) | v as u32;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                raw[n] = ((acc >> bits) & 255) as u8;
                n += 1;
                acc &= (1u32 << bits) - 1;
            }
        }
        if n != 35 || bits != 0 || raw[34] != 3 {
            return Err(bad());
        }
        let mut hash = Sha3_256::new();
        hash.update(b".onion checksum");
        hash.update(&raw[..32]);
        hash.update([3]);
        if hash.finalize()[..2] != raw[32..34] {
            return Err(bad());
        }
        Ok(Self::Onion {
            host: host.into(),
            port,
        })
    }
    pub fn connect(&self, socks: Option<SocketAddr>, deadline: Instant) -> io::Result<TcpStream> {
        let left = || {
            let d = deadline.saturating_duration_since(Instant::now());
            if d.is_zero() {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "transport deadline",
                ))
            } else {
                Ok(d)
            }
        };
        match self {
            Self::Direct(addr) => TcpStream::connect_timeout(addr, left()?),
            Self::Onion { host, port } => {
                if host.len() != 62 || Self::parse(host, *port)? != *self {
                    return Err(io::Error::other("invalid onion endpoint"));
                }
                let proxy = socks
                    .filter(|a| a.ip().is_loopback() && a.port() != 0)
                    .ok_or_else(|| io::Error::other("local SOCKS5 required"))?;
                let mut s = TcpStream::connect_timeout(&proxy, left()?)?;
                {
                    let mut io = DeadlineStream::until(&mut s, deadline);
                    io.write_all(&[5, 1, 0])?;
                    let mut method = [0; 2];
                    io.read_exact(&mut method)?;
                    if method != [5, 0] {
                        return Err(io::Error::other("SOCKS5 method refused"));
                    }
                    let mut req = [0; 69];
                    req[..5].copy_from_slice(&[5, 1, 0, 3, 62]);
                    req[5..67].copy_from_slice(host.as_bytes());
                    req[67..].copy_from_slice(&port.to_be_bytes());
                    io.write_all(&req)?;
                    let mut reply = [0; 4];
                    io.read_exact(&mut reply)?;
                    if reply[..3] != [5, 0, 0] {
                        return Err(io::Error::other("SOCKS5 connect refused"));
                    }
                    let mut buf = [0; 257];
                    let len = match reply[3] {
                        1 => 6,
                        4 => 18,
                        3 => {
                            let mut n = [0];
                            io.read_exact(&mut n)?;
                            if n[0] == 0 {
                                return Err(io::Error::other("empty SOCKS address"));
                            }
                            n[0] as usize + 2
                        }
                        _ => return Err(io::Error::other("SOCKS5 address type")),
                    };
                    io.read_exact(&mut buf[..len])?;
                }
                Ok(s)
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Duration;
    const HOST: &str = "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion";
    #[test]
    fn phase2_v3_checksum_version_ports_and_direct_preserved() {
        assert!(matches!(
            Endpoint::parse(HOST, 29444).unwrap(),
            Endpoint::Onion { port: 29444, .. }
        ));
        assert!(matches!(
            Endpoint::parse(&format!("{HOST}:29445"), 29444).unwrap(),
            Endpoint::Onion { port: 29445, .. }
        ));
        for bad in [
            // Flip the first base32 character to a different one, so the
            // public-key bytes change and the checksum stops matching. Done by
            // INDEX, not by naming a letter: naming one made this a silent
            // no-op the moment the fixture changed, and the "corrupted"
            // address parsed fine.
            {
                let mut bad = HOST.to_string();
                let other = if HOST.as_bytes()[0] == b'a' { "b" } else { "a" };
                bad.replace_range(0..1, other);
                assert_ne!(bad, HOST, "the corruption step did nothing");
                bad
            },
            format!("{HOST}:0"),
            format!("{HOST}/x"),
            format!("user@{HOST}"),
            HOST.to_uppercase(),
            "short.onion".into(),
        ] {
            assert!(Endpoint::parse(&bad, 29444).is_err());
        }
        assert!(matches!(
            Endpoint::parse("127.0.0.1", 29444).unwrap(),
            Endpoint::Direct(_)
        ));
        assert!(Endpoint::parse("[::1]:29445", 29444).is_ok());
    }
    #[test]
    fn phase2_socks_domain_only_refusal_partial_and_cleanup() {
        for mode in 0..4 {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let w = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut greeting = [0; 3];
                s.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting, [5, 1, 0]);
                if mode == 1 {
                    s.write_all(&[5, 255]).unwrap();
                    return;
                }
                if mode == 2 {
                    s.write_all(&[5]).unwrap();
                    return;
                }
                s.write_all(&[5, 0]).unwrap();
                let mut req = [0; 69];
                s.read_exact(&mut req).unwrap();
                assert_eq!(&req[5..67], HOST.as_bytes());
                assert_eq!(&req[67..], &29445u16.to_be_bytes());
                s.write_all(if mode == 3 {
                    &[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]
                } else {
                    &[5, 0, 0, 1, 127, 0, 0, 1, 0, 1]
                })
                .unwrap();
            });
            let result = Endpoint::parse(HOST, 29445)
                .unwrap()
                .connect(Some(addr), Instant::now() + Duration::from_secs(2));
            assert_eq!(result.is_ok(), mode == 0);
            drop(result);
            w.join().unwrap();
        }
    }
}
