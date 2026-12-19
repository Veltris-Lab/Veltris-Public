//! Founder-side LOCAL connector. No Tor startup, source-IP claims or admission
//! puzzle solving. The public client must complete AP-1 through the byte tunnel.
use super::*;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
const BUFFER: usize = 8192;
struct Tunnel {
    front: TcpStream,
    node: TcpStream,
    service: Service,
    stage: u8,
    control: [u8; 96],
    n: usize,
    data: [[u8; BUFFER]; 2],
    length: [usize; 2],
    offset: [usize; 2],
    eof: [bool; 2],
    accepted: Instant,
}
impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.front.shutdown(Shutdown::Both);
        let _ = self.node.shutdown(Shutdown::Both);
        self.control.fill(0);
        for data in &mut self.data {
            data.fill(0);
        }
    }
}
impl Tunnel {
    fn step(&mut self, key: &connector::Identity) -> io::Result<bool> {
        let limit = if self.stage < 3 { 30 } else { 120 };
        if self.accepted.elapsed() >= Duration::from_secs(limit) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "ingress deadline"));
        }
        if self.stage < 3 {
            let result = match self.stage {
                0 => self.node.read(&mut self.control[self.n..96]),
                1 => self.node.write(&self.control[self.n..88]),
                2 => self.node.read(&mut self.control[..1]),
                _ => unreachable!(),
            };
            match result {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.n += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                Err(e) => return Err(e),
            }
            if self.stage == 0 && self.n == 96 {
                let proof = key.answer(
                    self.control,
                    self.service,
                    self.node.local_addr()?,
                    self.node.peer_addr()?,
                )?;
                self.control[..88].copy_from_slice(&proof);
                self.n = 0;
                self.stage = 1;
            } else if self.stage == 1 && self.n == 88 {
                self.n = 0;
                self.stage = 2;
            } else if self.stage == 2 && self.n == 1 {
                if self.control[0] != 1 {
                    return Err(io::Error::other("connector refused"));
                }
                self.stage = 3;
                self.control.fill(0);
            }
            return Ok(true);
        }
        for direction in 0..2 {
            let (src, dst) = if direction == 0 {
                (&mut self.front, &mut self.node)
            } else {
                (&mut self.node, &mut self.front)
            };
            if self.length[direction] == 0 && !self.eof[direction] {
                match src.read(&mut self.data[direction]) {
                    Ok(0) => {
                        self.eof[direction] = true;
                        let _ = dst.shutdown(Shutdown::Write);
                    }
                    Ok(n) => {
                        self.length[direction] = n;
                        self.offset[direction] = 0;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            if self.length[direction] > 0 {
                match dst
                    .write(&self.data[direction][self.offset[direction]..self.length[direction]])
                {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => {
                        self.offset[direction] += n;
                        if self.offset[direction] == self.length[direction] {
                            self.length[direction] = 0;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(!(self.eof[0] && self.eof[1] && self.length == [0, 0]))
    }
}
pub struct LocalIngress {
    addrs: [SocketAddr; 2],
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl LocalIngress {
    pub fn bind(
        front: [SocketAddr; 2],
        backend: [SocketAddr; 2],
        key: Arc<connector::Identity>,
    ) -> io::Result<Self> {
        if front.iter().chain(&backend).any(|a| !a.ip().is_loopback()) {
            return Err(io::Error::other("ingress loopback only"));
        }
        let listeners = [TcpListener::bind(front[0])?, TcpListener::bind(front[1])?];
        let addrs = [listeners[0].local_addr()?, listeners[1].local_addr()?];
        for l in &listeners {
            l.set_nonblocking(true)?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let worker = thread::spawn(move || {
            let start = Instant::now();
            let mut accepts = TokenBucket::new(8, 2, 0);
            let mut tunnels = Vec::<Tunnel>::with_capacity(PRE + ADMITTED);
            while !signal.load(Ordering::SeqCst) {
                for i in 0..2 {
                    for _ in 0..4 {
                        let (front, _) = match listeners[i].accept() {
                            Ok(p) => p,
                            Err(_) => break,
                        };
                        if tunnels.len() >= PRE + ADMITTED
                            || accepts
                                .take(1, start.elapsed().as_millis().min(u64::MAX as u128) as u64)
                                .is_err()
                        {
                            let _ = front.shutdown(Shutdown::Both);
                            continue;
                        }
                        // Only a known local backend: bounded to one second. This
                        // timeout cannot become a public dial/SSRF capability.
                        let Ok(node) =
                            TcpStream::connect_timeout(&backend[i], Duration::from_secs(1))
                        else {
                            continue;
                        };
                        if front.set_nonblocking(true).is_err()
                            || node.set_nonblocking(true).is_err()
                        {
                            continue;
                        }
                        tunnels.push(Tunnel {
                            front,
                            node,
                            service: if i == 0 {
                                Service::Blocks
                            } else {
                                Service::Transactions
                            },
                            stage: 0,
                            control: [0; 96],
                            n: 0,
                            data: [[0; BUFFER]; 2],
                            length: [0, 0],
                            offset: [0, 0],
                            eof: [false, false],
                            accepted: Instant::now(),
                        });
                    }
                }
                let mut i = 0;
                while i < tunnels.len() {
                    match tunnels[i].step(&key) {
                        Ok(true) => i += 1,
                        _ => {
                            tunnels.swap_remove(i);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(2));
            }
            tunnels.clear();
        });
        Ok(Self {
            addrs,
            stop,
            worker: Some(worker),
        })
    }
    pub fn addrs(&self) -> [SocketAddr; 2] {
        self.addrs
    }
    pub fn shutdown(&mut self) -> bool {
        self.shutdown_until(Instant::now() + Duration::from_secs(10))
    }
    pub fn shutdown_until(&mut self, deadline: Instant) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        while self.worker.as_ref().is_some_and(|h| !h.is_finished()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        match self.worker.take() {
            Some(h) if h.is_finished() => h.join().is_ok(),
            Some(_) => false,
            None => true,
        }
    }
}
impl Drop for LocalIngress {
    fn drop(&mut self) {
        if self.worker.is_some() && !self.shutdown() {
            eprintln!("AP1 local ingress cleanup FAIL");
        }
    }
}

#[cfg(test)]
mod phase2_tests {
    use super::*;
    use crate::anonymous_admission::runtime::LocalRuntime;
    #[test]
    fn phase2_founder_connector_does_not_solve_public_proof() {
        let key = Arc::new(connector::Identity::generate().unwrap());
        let h = [
            Hardening::shared(
                ServiceKind::BlockBodies,
                crate::net_hardening::HardeningLimits::default(),
            )
            .unwrap(),
            Hardening::shared(
                ServiceKind::TxRelay,
                crate::net_hardening::HardeningLimits::default(),
            )
            .unwrap(),
        ];
        let mut node = LocalRuntime::bind(
            ["127.0.0.1:0".parse().unwrap(); 2],
            h,
            key.public(),
            8,
            Arc::new(|_, _, f| Ok(f.to_vec())),
        )
        .unwrap();
        let mut ingress =
            LocalIngress::bind(["127.0.0.1:0".parse().unwrap(); 2], node.addrs(), key).unwrap();
        let mut public = TcpStream::connect(ingress.addrs()[0]).unwrap();
        public
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut challenge = [0; 64];
        public.read_exact(&mut challenge).unwrap();
        let challenge = Challenge::parse(challenge).unwrap();
        assert_eq!(node.snapshot().unwrap().pending, 1);
        assert_eq!(
            node.snapshot().unwrap().admitted,
            0,
            "founder must not prepay proof"
        );
        let proof = solve(challenge, 100_000, &|| false).unwrap();
        public.write_all(&Proof::Work(proof).encode()).unwrap();
        let mut ticket = [0; 32];
        public.read_exact(&mut ticket).unwrap();
        ticket.fill(0);
        let frame = crate::frozen_p2p::encode_message(&crate::frozen_p2p::Message::Tip {
            height: 0,
            hash: [0; 32],
        });
        public.write_all(&frame).unwrap();
        let mut reply = vec![0; frame.len()];
        public.read_exact(&mut reply).unwrap();
        assert_eq!(reply, frame);
        drop(public);
        assert!(ingress.shutdown());
        assert!(node.shutdown().cleanup_pass);
    }

    #[test]
    fn phase2_socks_to_ingress_authenticated_dual_channel_payloads() {
        use crate::anonymous_admission::transport::Endpoint;
        let key = Arc::new(connector::Identity::generate().unwrap());
        let h = [
            Hardening::shared(
                ServiceKind::BlockBodies,
                crate::net_hardening::HardeningLimits::default(),
            )
            .unwrap(),
            Hardening::shared(
                ServiceKind::TxRelay,
                crate::net_hardening::HardeningLimits::default(),
            )
            .unwrap(),
        ];
        let mut node = LocalRuntime::bind(
            ["127.0.0.1:0".parse().unwrap(); 2],
            h,
            key.public(),
            8,
            Arc::new(|_, _, f| Ok(f.to_vec())),
        )
        .unwrap();
        let mut ingress =
            LocalIngress::bind(["127.0.0.1:0".parse().unwrap(); 2], node.addrs(), key).unwrap();
        for (i, service) in [Service::Blocks, Service::Transactions]
            .into_iter()
            .enumerate()
        {
            let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy_addr = proxy.local_addr().unwrap();
            let target = ingress.addrs()[i];
            let port = 29444 + i as u16;
            let worker = thread::spawn(move || {
                let (mut public, _) = proxy.accept().unwrap();
                public
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                public
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut greeting = [0; 3];
                public.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting, [5, 1, 0]);
                public.write_all(&[5, 0]).unwrap();
                let mut request = [0; 69];
                public.read_exact(&mut request).unwrap();
                assert_eq!(&request[..5], &[5, 1, 0, 3, 62]);
                assert_eq!(&request[67..], &port.to_be_bytes());
                let mut backend = TcpStream::connect(target).unwrap();
                backend
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                backend
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                public.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1]).unwrap();
                let mut a = public.try_clone().unwrap();
                let mut b = backend.try_clone().unwrap();
                let close_a = public.try_clone().unwrap();
                let close_b = backend.try_clone().unwrap();
                thread::scope(|scope| {
                    scope.spawn(move || {
                        let _ = io::copy(&mut a, &mut b);
                        let _ = b.shutdown(Shutdown::Write);
                    });
                    let _ = io::copy(&mut backend, &mut public);
                    let _ = close_a.shutdown(Shutdown::Both);
                    let _ = close_b.shutdown(Shutdown::Both);
                });
            });
            let endpoint = Endpoint::parse(
                "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion",
                port,
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut public = endpoint.connect(Some(proxy_addr), deadline).unwrap();
            wire::client(&mut public, service, None, 8, 100_000, deadline).unwrap();
            let request = if i == 0 {
                crate::frozen_p2p::encode_message(&crate::frozen_p2p::Message::Tip {
                    height: 0,
                    hash: [0; 32],
                })
            } else {
                crate::tx_p2p::encode_message(&crate::tx_p2p::Message::InventoryTx(vec![]))
            };
            public
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            public.write_all(&request).unwrap();
            let mut reply = vec![0; request.len()];
            public.read_exact(&mut reply).unwrap();
            assert_eq!(reply, request);
            drop(public);
            worker.join().unwrap();
        }
        assert!(ingress.shutdown());
        assert!(node.shutdown().cleanup_pass);
        eprintln!(
            "PHASE2 combined local SOCKS5 + connector authentication + remote-paid AP1 + native frames PASS on both service ports; no Tor process/DNS/provider used"
        );
    }
}
