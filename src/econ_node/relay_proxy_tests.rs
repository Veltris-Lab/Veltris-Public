#[cfg(feature = "experimental-ap1")]
#[path = "path_b_tests.rs"]
mod path_b_tests;
// Loopback-only reverse-proxy transport evidence, never bore.pub exposure.
#[cfg(feature = "experimental-ap1")]
#[path = "ap1_transport_tests.rs"]
mod ap1_transport_tests;
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

struct Proxy {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
    accepted: Arc<AtomicUsize>,
    worker: Option<JoinHandle<()>>,
}
impl Proxy {
    fn new(target: SocketAddr) -> Self {
        Self::at("127.0.0.1:0".parse().unwrap(), target)
    }
    fn at(addr: SocketAddr, target: SocketAddr) -> Self {
        assert!(addr.ip().is_loopback() && target.ip().is_loopback());
        let listener = TcpListener::bind(addr).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::new(AtomicUsize::new(0));
        let (st, ss, ac) = (stop.clone(), sockets.clone(), accepted.clone());
        let worker = thread::spawn(move || {
            let mut workers = Vec::new();
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((incoming, _)) => {
                        let Ok(outgoing) =
                            TcpStream::connect_timeout(&target, Duration::from_secs(1))
                        else {
                            continue;
                        };
                        ss.lock().unwrap().push(incoming.try_clone().unwrap());
                        ss.lock().unwrap().push(outgoing.try_clone().unwrap());
                        ac.fetch_add(1, Ordering::SeqCst);
                        let stop = st.clone();
                        workers.push(thread::spawn(move || {
                            let (a, b) =
                                (incoming.try_clone().unwrap(), outgoing.try_clone().unwrap());
                            let other = stop.clone();
                            let one = thread::spawn(move || pump(a, b, other));
                            pump(outgoing, incoming, stop);
                            one.join().unwrap();
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("loopback proxy accept: {e}"),
                }
            }
            for stream in ss.lock().unwrap().iter() {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            for worker in workers {
                worker.join().unwrap();
            }
        });
        Self {
            addr,
            stop,
            sockets,
            accepted,
            worker: Some(worker),
        }
    }
}
fn pump(mut src: TcpStream, mut dst: TcpStream, stop: Arc<AtomicBool>) {
    src.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    dst.set_write_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut buf = [0; 8192];
    while !stop.load(Ordering::SeqCst) {
        match src.read(&mut buf) {
            Ok(0) => {
                let _ = dst.shutdown(std::net::Shutdown::Write);
                break;
            }
            Ok(n) => {
                if dst.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for stream in self.sockets.lock().unwrap().iter() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        self.worker.take().unwrap().join().unwrap();
    }
}
fn default_node(tag: &str) -> (Node, PathBuf) {
    let dir = tmpdir(tag);
    let (mut cfg, _, _) = Node::init(&dir, Some(WalletEncryption::None)).unwrap();
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.hardening = HardeningSettings::default();
    let mut node = Node::open(cfg).unwrap();
    node.start().unwrap();
    (node, dir)
}
fn through(client: &mut Node, block: &Proxy, relay: &Proxy) {
    let c = client.config_mut();
    c.seeds = vec![block.addr.to_string()];
    c.peers.clear();
    c.relay_peers = vec![relay.addr.to_string()];
    assert_eq!(c.peers_for(Transport::Blocks), vec![block.addr.to_string()]);
    assert_eq!(c.peers_for(Transport::Relay), vec![relay.addr.to_string()]);
    assert!(c.unroutable_relay_peers().is_empty());
}
fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "bounded proxy condition");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn two_forwarded_transports_sync_relay_and_confirm_without_invalid_frames() {
    let (mut seed, _) = default_node("proxy_seed");
    let (mut client, _) = default_node("proxy_client");
    let blocks = Proxy::new(seed.p2p_addr().unwrap());
    let relay = Proxy::new(seed.relay_addr().unwrap());
    through(&mut client, &blocks, &relay);
    let cfg = client.config().clone(); // Persistence is tested through the normal TOML interface.
    let path = NodeConfig::path_in(&cfg.data_dir);
    cfg.save(&path).unwrap();
    let loaded = NodeConfig::load(&path).unwrap();
    assert_eq!(loaded.relay_peers, cfg.relay_peers);
    mine(&mut seed, 1);
    sync_to_height(&mut client, 1, 5);
    fund(&mut seed);
    let tx = build(&seed, client.payout_address(), 1);
    let id = tx.txid();
    submit(&mut seed, &tx);
    for _ in 0..5 {
        client.relay_once().unwrap();
        if holds(&client, &id) {
            break;
        }
    }
    assert!(
        holds(&client, &id),
        "transaction crossed separate relay forward"
    );
    mine(&mut seed, 1);
    sync_to_height(&mut client, 2, 5);
    assert_eq!(client.status().unwrap().tip, seed.status().unwrap().tip);
    assert!(client.explorer().unwrap().transaction(&id).is_ok());
    for h in seed.hardening() {
        assert_eq!(h.counters().snapshot().bans_issued, 0);
        assert_eq!(h.peer_score(&"127.0.0.1".parse().unwrap(), h.now_ms()), 0);
    }
    assert!(
        blocks.accepted.load(Ordering::SeqCst) > 0 && relay.accepted.load(Ordering::SeqCst) > 0
    );
    eprintln!(
        "PASS private-only block+relay forwards, persisted explicit endpoints, same-tip confirmation"
    );
    drop(blocks);
    drop(relay);
    client.shutdown().unwrap();
    seed.shutdown().unwrap();
}

#[test]
fn disconnect_same_endpoint_restart_and_changed_endpoint_require_correct_configuration() {
    let (mut seed, _) = default_node("proxy_restart_seed");
    let (mut client, _) = default_node("proxy_restart_client");
    let blocks = Proxy::new(seed.p2p_addr().unwrap());
    let relay = Proxy::new(seed.relay_addr().unwrap());
    through(&mut client, &blocks, &relay);
    mine(&mut seed, 1);
    sync_to_height(&mut client, 1, 5);
    let old = blocks.addr;
    drop(blocks);
    mine(&mut seed, 1);
    let _ = client.sync_once();
    assert_eq!(
        client.status().unwrap().height,
        1,
        "outage is not a fabricated sync"
    );
    let blocks = Proxy::at(old, seed.p2p_addr().unwrap());
    // Preserve the production 60-second retry cooldown; do not restart the client
    // or lower the schedule to manufacture automatic recovery.
    let resume_deadline = Instant::now() + Duration::from_secs(65);
    while client.status().unwrap().height < 2 {
        client.sync_once().unwrap();
        assert!(
            Instant::now() < resume_deadline,
            "same endpoint must recover after ordinary cooldown"
        );
        thread::sleep(Duration::from_millis(250));
    }
    sync_to_height(&mut client, 2, 5);
    let moved = Proxy::new(seed.p2p_addr().unwrap());
    let previous = blocks.addr;
    drop(blocks);
    mine(&mut seed, 1);
    let _ = client.sync_once();
    assert_eq!(client.status().unwrap().height, 2);
    assert_eq!(
        client.config().peers_for(Transport::Blocks),
        vec![previous.to_string()]
    );
    through(&mut client, &moved, &relay);
    sync_to_height(&mut client, 3, 5);
    eprintln!(
        "PASS outage preserves chain; same-address reconnect and new-address explicit config restore sync"
    );
    drop(moved);
    drop(relay);
    client.shutdown().unwrap();
    seed.shutdown().unwrap();
}

#[test]
fn source_collapse_shares_the_unchanged_default_connection_budget() {
    let (seed, _) = default_node("proxy_cap");
    let h = blocks_hardening(&seed);
    assert_eq!(h.limits().max_connections_per_ip, 8);
    let blocks = Proxy::new(seed.p2p_addr().unwrap());
    let held: Vec<_> = (0..8)
        .map(|_| TcpStream::connect(blocks.addr).unwrap())
        .collect();
    until(|| h.counters().snapshot().accepted_connections == 8);
    let ninth = TcpStream::connect(blocks.addr).unwrap();
    until(|| h.counters().snapshot().rejected_per_ip > 0);
    assert_eq!(h.counters().snapshot().accepted_connections, 8);
    eprintln!(
        "OBSERVED LIMITATION: 8 aggregate proxy connections accepted, ninth refused at default per-IP cap"
    );
    drop(ninth);
    drop(held);
    drop(blocks);
    seed.shutdown().unwrap();
}

#[test]
fn one_malformed_proxy_client_can_ban_the_shared_source_for_healthy_clients() {
    let (mut seed, _) = default_node("proxy_ban");
    let (mut client, _) = default_node("proxy_ban_client");
    let blocks = Proxy::new(seed.p2p_addr().unwrap());
    let relay = Proxy::new(seed.relay_addr().unwrap());
    through(&mut client, &blocks, &relay);
    mine(&mut seed, 1);
    sync_to_height(&mut client, 1, 5);
    let h = blocks_hardening(&seed);
    assert_eq!(h.limits().ban_threshold, 100);
    let ip = "127.0.0.1".parse().unwrap();
    for _ in 0..8 {
        let mut attacker = TcpStream::connect(blocks.addr).unwrap();
        let _ = attacker.write_all(&[0xff; 32]);
        let _ = attacker.shutdown(std::net::Shutdown::Write);
        thread::sleep(Duration::from_millis(50));
        if h.banned_for(&ip, h.now_ms()).is_some() {
            break;
        }
    }
    until(|| h.banned_for(&ip, h.now_ms()).is_some());
    mine(&mut seed, 1);
    let _ = client.sync_once();
    assert_eq!(
        client.status().unwrap().height,
        1,
        "healthy client shares the proxy ban"
    );
    assert_eq!(
        relay_hardening(&seed).counters().snapshot().bans_issued,
        0,
        "services remain separate"
    );
    eprintln!(
        "OBSERVED SECURITY FAIL: malformed sender triggers shared-source ban; healthy proxied sync fails; no control weakened"
    );
    drop(blocks);
    drop(relay);
    client.shutdown().unwrap();
    seed.shutdown().unwrap();
}

#[test]
fn local_proxy_preserves_half_close_before_the_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = Proxy::new(listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = Vec::new();
        stream.read_to_end(&mut request).unwrap();
        assert_eq!(request, b"fixture request");
        stream.write_all(b"fixture response").unwrap();
    });
    let mut client = TcpStream::connect(proxy.addr).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(b"fixture request").unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).unwrap();
    assert_eq!(response, b"fixture response");
    server.join().unwrap();
    drop(client);
    drop(proxy);
    eprintln!("PASS proxy fixture preserves response after request-side FIN");
}

#[test]
fn transaction_forward_recovers_after_default_cooldown_and_explicit_endpoint_update() {
    let (mut seed, _) = default_node("proxy_tx_restart_seed");
    let (mut client, _) = default_node("proxy_tx_restart_client");
    let blocks = Proxy::new(seed.p2p_addr().unwrap());
    let relay = Proxy::new(seed.relay_addr().unwrap());
    through(&mut client, &blocks, &relay);
    fund(&mut seed);
    let tx = build(&seed, client.payout_address(), 1);
    let id = tx.txid();
    submit(&mut seed, &tx);
    let old = relay.addr;
    drop(relay);
    let _ = client.relay_once();
    assert!(!holds(&client, &id));
    let relay = Proxy::at(old, seed.relay_addr().unwrap());
    let clock = Instant::now();
    let deadline = clock + Duration::from_secs(65);
    while !holds(&client, &id) {
        client.relay_once().unwrap();
        assert!(Instant::now() < deadline, "same-address relay recovery");
        thread::sleep(Duration::from_millis(250));
    }
    eprintln!(
        "PASS transaction same-endpoint automatic recovery after {:?}",
        clock.elapsed()
    );
    mine(&mut seed, 1);
    sync_to_height(&mut client, 1, 5);
    let tx = build(&seed, client.payout_address(), 1);
    let id = tx.txid();
    submit(&mut seed, &tx);
    let moved = Proxy::new(seed.relay_addr().unwrap());
    drop(relay);
    let _ = client.relay_once();
    assert!(!holds(&client, &id));
    through(&mut client, &blocks, &moved);
    for _ in 0..5 {
        client.relay_once().unwrap();
        if holds(&client, &id) {
            break;
        }
    }
    assert!(holds(&client, &id));
    mine(&mut seed, 1);
    sync_to_height(&mut client, 2, 5);
    assert!(client.explorer().unwrap().transaction(&id).is_ok());
    eprintln!("PASS moved relay requires explicit update, then transaction confirms");
    drop(blocks);
    drop(moved);
    client.shutdown().unwrap();
    seed.shutdown().unwrap();
}
