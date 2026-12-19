//! Optional public-side loopback adapter for existing numeric-peer clients.
//! At most four connector workers across both services, fixed 16KiB per tunnel,
//! 120s lifetime, accept token budget; never holds founder connector credentials.
use super::*;
use crate::net_hardening::buckets::TokenBucket;
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
pub struct LocalClient {
    addrs: [SocketAddr; 2],
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    faults: Arc<AtomicBool>,
}
impl LocalClient {
    pub fn bind(addrs: [SocketAddr; 2], config: ClientConfig) -> io::Result<Self> {
        config.validate()?;
        if addrs.iter().any(|a| !a.ip().is_loopback()) {
            return Err(io::Error::other("client adapter must bind loopback"));
        }
        let listeners = [TcpListener::bind(addrs[0])?, TcpListener::bind(addrs[1])?];
        let addrs = [listeners[0].local_addr()?, listeners[1].local_addr()?];
        for l in &listeners {
            l.set_nonblocking(true)?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let config = Arc::new(config);
        let faults = Arc::new(AtomicBool::new(false));
        let failed = faults.clone();
        let cursors = Arc::new(std::sync::Mutex::new([None; 2]));
        let worker = thread::Builder::new()
            .name("ap1-client-io".into())
            .spawn(move || {
                let mut workers: Vec<JoinHandle<()>> = Vec::new();
                let start = Instant::now();
                let mut accepts = TokenBucket::new(8, 2, 0);
                while !stopped.load(Ordering::SeqCst) {
                    let mut i = 0;
                    while i < workers.len() {
                        if workers[i].is_finished() {
                            if workers.swap_remove(i).join().is_err() {
                                failed.store(true, Ordering::SeqCst);
                            }
                        } else {
                            i += 1
                        }
                    }
                    for (i, l) in listeners.iter().enumerate() {
                        if let Ok((mut front, _)) = l.accept() {
                            if workers.len() >= 4
                                || accepts.take(1, start.elapsed().as_millis() as u64).is_err()
                            {
                                let _ = front.shutdown(Shutdown::Both);
                                continue;
                            }
                            let c = config.clone();
                            let stop = stopped.clone();
                            let cursors = cursors.clone();
                            match thread::Builder::new()
                                .name("ap1-client-tunnel".into())
                                .spawn(move || {
                                    if front.set_nonblocking(false).is_err() {
                                        return;
                                    }
                                    let accepted = Instant::now();
                                    let deadline =
                                        accepted + Duration::from_secs(c.timeout_seconds);
                                    let result = c.connect(
                                        if i == 0 {
                                            Service::Blocks
                                        } else {
                                            Service::Transactions
                                        },
                                        None,
                                    );
                                    if let Ok((mut back, _ticket)) = result {
                                        if stop.load(Ordering::SeqCst) {
                                            let _ = front.shutdown(Shutdown::Both);
                                            let _ = back.shutdown(Shutdown::Both);
                                            return;
                                        }
                                        let first = first_frame(
                                            &mut front, &mut back, i, &cursors, deadline,
                                        );
                                        if first.is_err() {
                                            let _ = front.shutdown(Shutdown::Both);
                                            let _ = back.shutdown(Shutdown::Both);
                                            return;
                                        }
                                        if front.set_nonblocking(true).is_err()
                                            || back.set_nonblocking(true).is_err()
                                        {
                                            return;
                                        }
                                        let end = accepted + Duration::from_secs(120);
                                        let _ = pump(&mut front, &mut back, &stop, end);
                                        let _ = back.shutdown(Shutdown::Both);
                                    }
                                    let _ = front.shutdown(Shutdown::Both);
                                }) {
                                Ok(w) => workers.push(w),
                                Err(_) => {
                                    failed.store(true, Ordering::SeqCst);
                                    stopped.store(true, Ordering::SeqCst);
                                    break;
                                }
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                for w in workers {
                    if w.join().is_err() {
                        failed.store(true, Ordering::SeqCst);
                    }
                }
            })?;
        Ok(Self {
            addrs,
            stop,
            worker: Some(worker),
            faults,
        })
    }
    pub fn addrs(&self) -> [SocketAddr; 2] {
        self.addrs
    }
    /// Blocking connect/handshake is independently capped at config <=30s.
    pub fn shutdown(&mut self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            if w.join().is_err() {
                self.faults.store(true, Ordering::SeqCst);
            }
        }
        !self.faults.load(Ordering::SeqCst)
    }
}
impl Drop for LocalClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn pump(a: &mut TcpStream, b: &mut TcpStream, stop: &AtomicBool, end: Instant) -> io::Result<()> {
    let mut data = [[0u8; 8192]; 2];
    let mut len = [0; 2];
    let mut offset = [0; 2];
    let mut eof = [false; 2];
    while !stop.load(Ordering::SeqCst) && Instant::now() < end {
        for d in 0..2 {
            let (src, dst) = if d == 0 {
                (&mut *a, &mut *b)
            } else {
                (&mut *b, &mut *a)
            };
            if len[d] == 0 && !eof[d] {
                match src.read(&mut data[d]) {
                    Ok(0) => {
                        eof[d] = true;
                        let _ = dst.shutdown(Shutdown::Write);
                    }
                    Ok(n) => {
                        len[d] = n;
                        offset[d] = 0
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            if len[d] > 0 {
                match dst.write(&data[d][offset[d]..len[d]]) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => {
                        offset[d] += n;
                        if offset[d] == len[d] {
                            len[d] = 0
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if eof == [true, true] && len == [0, 0] {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    data.fill([0; 8192]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anonymous_admission::{connector, ingress::LocalIngress, runtime::LocalRuntime};
    use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};
    #[test]
    fn phase3_public_client_adapter_both_services_socks_ap1_reconnect_and_cleanup() {
        let h = [
            Hardening::shared(ServiceKind::BlockBodies, HardeningLimits::default()).unwrap(),
            Hardening::shared(ServiceKind::TxRelay, HardeningLimits::default()).unwrap(),
        ];
        let key = Arc::new(connector::Identity::generate().unwrap());
        let mut runtime = LocalRuntime::bind(
            ["127.0.0.1:0".parse().unwrap(); 2],
            h,
            key.public(),
            0,
            Arc::new(|service, _, f| {
                if &f[..4] == b"VAP1" {
                    use crate::anonymous_admission::paging::{self, Message};
                    let Message::Request { cursor, .. } = paging::decode(f)? else {
                        panic!("request")
                    };
                    let (ids, next, done) = if cursor.is_none() {
                        ((0..128).map(|n| [n; 32]).collect(), Some([127; 32]), false)
                    } else {
                        assert_eq!(cursor, Some([127; 32]));
                        (vec![[128; 32], [129; 32]], None, true)
                    };
                    return paging::encode(&Message::Response {
                        service,
                        next,
                        done,
                        ids,
                    });
                }
                Ok(f.to_vec())
            }),
        )
        .unwrap();
        let mut ingress =
            LocalIngress::bind(["127.0.0.1:0".parse().unwrap(); 2], runtime.addrs(), key).unwrap();
        let socks = TcpListener::bind("127.0.0.1:0").unwrap();
        let socks_addr = socks.local_addr().unwrap();
        let targets = ingress.addrs();
        let proxy = thread::spawn(move || {
            // Exactly four connections: reconnect on each service. Distinct
            // domain CONNECTs model circuits, never unique human identities.
            let mut workers = Vec::new();
            for _ in 0..4 {
                let (mut a, _) = socks.accept().unwrap();
                workers.push(thread::spawn(move || {
                    a.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    a.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut greet = [0; 3];
                    a.read_exact(&mut greet).unwrap();
                    assert_eq!(greet, [5, 1, 0]);
                    a.write_all(&[5, 0]).unwrap();
                    let mut req = [0; 69];
                    a.read_exact(&mut req).unwrap();
                    assert_eq!(&req[..5], &[5, 1, 0, 3, 62]);
                    let port = u16::from_be_bytes(req[67..].try_into().unwrap());
                    assert!(port == 29444 || port == 29445);
                    let mut b = TcpStream::connect(targets[(port - 29444) as usize]).unwrap();
                    a.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1]).unwrap();
                    a.set_nonblocking(true).unwrap();
                    b.set_nonblocking(true).unwrap();
                    pump(
                        &mut a,
                        &mut b,
                        &AtomicBool::new(false),
                        Instant::now() + Duration::from_secs(5),
                    )
                    .unwrap();
                }));
            }
            for w in workers {
                w.join().unwrap()
            }
        });
        let host = "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion";
        let config = ClientConfig {
            block_peer: format!("{host}:29444"),
            transaction_peer: format!("{host}:29445"),
            socks5: socks_addr,
            max_difficulty: 0,
            max_attempts: 1,
            timeout_seconds: 5,
        };
        let mut client = LocalClient::bind(["127.0.0.1:0".parse().unwrap(); 2], config).unwrap();
        for round in 0..2 {
            for (i, addr) in client.addrs().into_iter().enumerate() {
                let mut s = TcpStream::connect(addr).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let frame = if i == 0 {
                    crate::body_p2p::encode_message(&crate::body_p2p::Message::InventoryBodies(
                        vec![],
                    ))
                } else {
                    crate::tx_p2p::encode_message(&crate::tx_p2p::Message::InventoryTx(vec![]))
                };
                s.write_all(&frame).unwrap();
                let ids: Vec<[u8; 32]> = if round == 0 {
                    (0..128).map(|n| [n; 32]).collect()
                } else {
                    vec![[128; 32], [129; 32]]
                };
                let expected = if i == 0 {
                    crate::body_p2p::encode_message(&crate::body_p2p::Message::InventoryBodies(ids))
                } else {
                    crate::tx_p2p::encode_message(&crate::tx_p2p::Message::InventoryTx(ids))
                };
                let mut got = vec![0; expected.len()];
                s.read_exact(&mut got).unwrap();
                assert_eq!(got, expected);
                let _ = s.shutdown(Shutdown::Both);
                thread::sleep(Duration::from_millis(30));
            }
        }
        assert!(client.shutdown());
        proxy.join().unwrap();
        assert!(ingress.shutdown());
        assert!(runtime.shutdown().cleanup_pass);
        assert_eq!(runtime.snapshot().unwrap().bytes, 0);
    }
}

/// Translate only the initial native inventory query into a bounded AP1 page.
/// Existing numeric-peer clients make progress across connections; cursors are
/// local client state, never identity or a bypass of admission/request budgets.
fn first_frame(
    front: &mut TcpStream,
    back: &mut TcpStream,
    index: usize,
    cursors: &std::sync::Mutex<[Option<[u8; 32]>; 2]>,
    end: Instant,
) -> io::Result<()> {
    let result = first_frame_once(front, back, index, cursors, end);
    if result.is_err() {
        // Stale/reorganized cursors or interrupted replies must not pin the
        // client to a permanently failing page across all future reconnects.
        if let Ok(mut stored) = cursors.lock() {
            stored[index] = None;
        }
    }
    result
}
fn first_frame_once(
    front: &mut TcpStream,
    back: &mut TcpStream,
    index: usize,
    cursors: &std::sync::Mutex<[Option<[u8; 32]>; 2]>,
    end: Instant,
) -> io::Result<()> {
    use crate::anonymous_admission::{paging, wire::DeadlineStream};
    let mut prefix = [0; 9];
    DeadlineStream::until(front, end).read_exact(&mut prefix)?;
    let family = if index == 0 { b"VBP1" } else { b"VTP1" };
    if &prefix[..4] != family
        || prefix[4] != 1
        || u32::from_le_bytes(prefix[5..].try_into().unwrap()) != 4
    {
        DeadlineStream::until(back, end).write_all(&prefix)?;
        return Ok(());
    }
    let mut query = prefix.to_vec();
    query.resize(17, 0);
    DeadlineStream::until(front, end).read_exact(&mut query[9..])?;
    let valid = if index == 0 {
        matches!(crate::body_p2p::decode_message(&query),Ok(crate::body_p2p::Message::InventoryBodies(ids)) if ids.is_empty())
    } else {
        matches!(crate::tx_p2p::decode_message(&query),Ok(crate::tx_p2p::Message::InventoryTx(ids)) if ids.is_empty())
    };
    if !valid {
        return Err(io::Error::other("local client malformed inventory"));
    }
    let cursor = cursors
        .lock()
        .map_err(|_| io::Error::other("client cursor poisoned"))?[index];
    let service = if index == 0 {
        Service::Blocks
    } else {
        Service::Transactions
    };
    let request = paging::encode(&paging::Message::Request { service, cursor })?;
    DeadlineStream::until(back, end).write_all(&request)?;
    let mut header = [0; 9];
    DeadlineStream::until(back, end).read_exact(&mut header)?;
    let n = paging::frame_len(&header)?;
    let mut frame = vec![0; n];
    frame[..9].copy_from_slice(&header);
    DeadlineStream::until(back, end).read_exact(&mut frame[9..])?;
    let paging::Message::Response {
        service: got,
        next,
        done,
        ids,
    } = paging::decode(&frame)?
    else {
        return Err(io::Error::other("AP1 page response expected"));
    };
    if got != service || (!done && next == cursor) {
        return Err(io::Error::other("AP1 page progress/service"));
    }
    let response = if index == 0 {
        crate::body_p2p::encode_message(&crate::body_p2p::Message::InventoryBodies(ids))
    } else {
        crate::tx_p2p::encode_message(&crate::tx_p2p::Message::InventoryTx(ids))
    };
    DeadlineStream::until(front, end).write_all(&response)?;
    let mut stored = cursors
        .lock()
        .map_err(|_| io::Error::other("client cursor poisoned"))?;
    if stored[index] == cursor {
        stored[index] = if done { None } else { next }
    }
    Ok(())
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;
    #[test]
    fn phase3_failed_page_clears_stale_cursor_for_next_reconnect() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut local = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (mut front, _) = l.accept().unwrap();
        local
            .write_all(&crate::body_p2p::encode_message(
                &crate::body_p2p::Message::InventoryBodies(vec![]),
            ))
            .unwrap();
        let p = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut back = TcpStream::connect(p.local_addr().unwrap()).unwrap();
        let (mut remote, _) = p.accept().unwrap();
        let thread = thread::spawn(move || {
            remote
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut request = [0; 50];
            remote.read_exact(&mut request).unwrap();
            remote.write_all(&[0; 9]).unwrap();
        });
        let cursors = std::sync::Mutex::new([Some([99; 32]), None]);
        assert!(
            first_frame(
                &mut front,
                &mut back,
                0,
                &cursors,
                Instant::now() + Duration::from_secs(1)
            )
            .is_err()
        );
        assert_eq!(cursors.lock().unwrap()[0], None);
        thread.join().unwrap();
    }
}
