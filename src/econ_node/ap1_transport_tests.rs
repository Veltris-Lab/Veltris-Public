//! Disposable AP-1 fixture, not a deployable Tor connector. Ordinary listeners
//! and direct-P2P implementation are untouched. Native responders are read-only;
//! push-inbox/deferred-production integration remains deliberately disabled.
use super::*;
use crate::anonymous_admission::{self as ap1, Gate, Service, Session};
use crate::econ_node::SharedChain;
use crate::net_hardening::{Hardening, ServiceKind};
use std::io;

type Responder = Arc<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

#[test]
fn phase2_actual_nodes_authenticated_sync_relay_and_confirmation() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "ap1-integrated-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&root).unwrap();
    struct Owned(PathBuf);
    impl Drop for Owned {
        fn drop(&mut self) {
            if let Err(e) = std::fs::remove_dir_all(&self.0) {
                eprintln!("PHASE2 fixture cleanup FAIL {e}");
            }
        }
    }
    let _owned = Owned(root.clone());
    let node = |dir: PathBuf| {
        let (mut config, _, _) = Node::init(&dir, Some(WalletEncryption::None)).unwrap();
        config.services.p2p_port = 0;
        config.services.relay_port = 0;
        config.services.observe_enabled = false;
        let mut node = Node::open(config).unwrap();
        node.start().unwrap();
        node
    };
    let mut seed = node(root.join("seed"));
    let mut client = node(root.join("client"));
    let identity = Arc::new(ap1::connector::Identity::generate().unwrap());
    let addresses = seed
        .start_ap1_local_ingress(
            ["127.0.0.1:0".parse().unwrap(); 2],
            ["127.0.0.1:0".parse().unwrap(); 2],
            identity,
            8,
        )
        .unwrap();
    // Public-side adapters possess no founder connector credential. They solve
    // their own AP-1 proof, separated from the founder-side relay.
    let ba = adapter(addresses[0], Service::Blocks);
    let ta = adapter(addresses[1], Service::Transactions);
    let cfg = client.config_mut();
    cfg.peers.clear();
    cfg.seeds = vec![ba.addr.to_string()];
    cfg.relay_peers = vec![ta.addr.to_string()];
    mine(&mut seed, 1);
    sync_to_height(&mut client, 1, 5);
    fund(&mut seed);
    let transaction = build(&seed, client.payout_address(), 1);
    let id = transaction.txid();
    submit(&mut seed, &transaction);
    for _ in 0..3 {
        client.relay_once().unwrap();
        if holds(&client, &id) {
            break;
        }
    }
    assert!(holds(&client, &id));
    mine(&mut seed, 1);
    // THIS DEADLINE IS THE ASSERTION, which is why it is not widened here.
    //
    // 65 seconds is the product's 60-second retry schedule plus a 5-second
    // margin, and the test exists to hold the product to it. That makes it a
    // different case from the mining-slice loop in `econ_node::tests`, whose
    // deadline was incidental scaffolding for an assertion about slicing and
    // was corrected this cycle: raising THIS budget would change what is
    // claimed about the retry schedule, which is a review decision and not a
    // fix. It is recorded in evidence/42 as a measured 7.7% margin and the
    // most likely mechanism behind the follower-synchronisation failure Codex
    // named, for whoever owns that decision.
    //
    // What IS corrected is the diagnosis. The message said only that recovery
    // must happen; a failure could not be told from a recovery that landed
    // just outside the margin, which is the same ambiguity that hid the
    // mining-slice cause for twelve cycles.
    let started = Instant::now();
    let budget = Duration::from_secs(65);
    let end = started + budget;
    let mut syncs = 0u32;
    while client.status().unwrap().height < 2 {
        client.sync_once().unwrap();
        syncs += 1;
        assert!(
            Instant::now() < end,
            "AP1 did not reach height 2 within {budget:?} -- the 60s retry schedule plus a \
             5s margin. {syncs} sync attempts were made over {:?}. If this elapsed time is \
             just past the budget the retry schedule is being met and the MARGIN is too \
             thin for this host under load; if it is far past, recovery is not happening. \
             Those are different findings -- see evidence/42.",
            started.elapsed()
        );
        thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(client.status().unwrap().tip, seed.status().unwrap().tip);
    assert!(client.explorer().unwrap().transaction(&id).is_ok());
    drop(ba);
    drop(ta);
    let snapshot = seed.ap1_snapshot().unwrap().unwrap();
    assert!(snapshot.high_bytes <= ap1::BYTES);
    client.shutdown().unwrap();
    let (report, result) = seed.shutdown_reported();
    result.unwrap();
    assert!(report.chain_released);
    eprintln!(
        "PHASE2 real Node API PASS: authenticated dual-service block sync, same-tip=2, transaction relay+confirmation, bounded high_payload_bytes={}, node-owned runtime shutdown released chain",
        snapshot.high_bytes
    );
}
struct Endpoint {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
    thread: Option<JoinHandle<()>>,
}
impl Endpoint {
    fn start(handler: Arc<dyn Fn(TcpStream) + Send + Sync>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let sockets = Arc::new(Mutex::new(Vec::<TcpStream>::new()));
        let (st, ss) = (stop.clone(), sockets.clone());
        let thread = thread::spawn(move || {
            let mut workers = Vec::new();
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((s, peer)) => {
                        assert!(peer.ip().is_loopback());
                        // Fixture has a strict lifetime cap as well as gate caps.
                        if workers.len() >= 24 {
                            let _ = s.shutdown(std::net::Shutdown::Both);
                            continue;
                        }
                        ss.lock().unwrap().push(s.try_clone().unwrap());
                        let f = handler.clone();
                        workers.push(thread::spawn(move || f(s)));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("AP1 fixture accept {e}"),
                }
            }
            for s in ss.lock().unwrap().iter() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            for w in workers {
                w.join().unwrap();
            }
        });
        Self {
            addr,
            stop,
            sockets,
            thread: Some(thread),
        }
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for s in self.sockets.lock().unwrap().iter() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.thread.take().unwrap().join().unwrap();
    }
}
struct Close(TcpStream);
impl Drop for Close {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}
fn invalid(session: &Session) -> io::Error {
    let _ = session.note(crate::net_hardening::Offence::MalformedPacket);
    io::Error::other("malformed anonymous frame")
}
fn process(
    mut s: TcpStream,
    session: Session,
    service: Service,
    respond: Responder,
) -> io::Result<()> {
    let _close = Close(s.try_clone()?);
    let end = session
        .deadline()
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
    let first = (Instant::now() + Duration::from_secs(30)).min(end);
    for index in 0..64 {
        let mut io = ap1::wire::DeadlineStream::until(&mut s, if index == 0 { first } else { end });
        let mut prefix = [0; 9];
        io.read_exact(&mut prefix)?;
        let total = match (service, &prefix[..4]) {
            (Service::Blocks, b"VFP1") => {
                crate::frozen_p2p::frame_total_len(&prefix).map_err(|_| invalid(&session))?
            }
            (Service::Blocks, b"VBP1") => {
                crate::body_p2p::frame_total_len(&prefix).map_err(|_| invalid(&session))?
            }
            (Service::Transactions, b"VTP1") => {
                crate::tx_p2p::frame_total_len(&prefix).map_err(|_| invalid(&session))?
            }
            _ => return Err(invalid(&session)),
        };
        if total > ap1::FRAME {
            let _ = session.note(crate::net_hardening::Offence::OversizedPacket);
            return Err(io::Error::other("AP1 frame cap"));
        }
        let mut job = session
            .enqueue(total)
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        let mut frame = Vec::new();
        frame
            .try_reserve_exact(total)
            .map_err(|_| io::Error::other("allocation refused"))?;
        frame.resize(total, 0);
        frame[..9].copy_from_slice(&prefix);
        io.read_exact(&mut frame[9..])?;
        // Rate-limited jobs stay bounded and wait only within the same deadline.
        let wait = |f: &mut dyn FnMut() -> Result<(), ap1::Error>| -> io::Result<()> {
            loop {
                match f() {
                    Ok(()) => return Ok(()),
                    Err(ap1::Error::Saturated) if Instant::now() < end => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => return Err(io::Error::other(format!("AP1 {e:?}"))),
                }
            }
        };
        wait(&mut || job.start())?;
        for chunk in frame.chunks(ap1::CHUNK) {
            wait(&mut || job.input_chunk(chunk.len()))?;
        }
        let valid = match &prefix[..4] {
            b"VFP1" => crate::frozen_p2p::decode_message(&frame).is_ok(),
            b"VBP1" => crate::body_p2p::decode_message(&frame).is_ok(),
            b"VTP1" => crate::tx_p2p::decode_message(&frame).is_ok(),
            _ => false,
        };
        if !valid {
            return Err(invalid(&session));
        }
        job.reserve_response(ap1::FRAME)
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        let response = respond(&frame).ok_or_else(|| io::Error::other("unavailable responder"))?;
        if response.len() > ap1::FRAME {
            return Err(io::Error::other("native responder exceeded reservation"));
        }
        for chunk in response.chunks(ap1::CHUNK) {
            wait(&mut || job.egress(chunk.len()))?;
            io.write_all(chunk)?;
        }
    }
    Ok(())
}

#[test]
fn ap1_wallet_free_native_header_sync_block_delivery_and_transaction_relay() {
    use crate::body_p2p::BodyProvider;
    use crate::frozen_chain::FrozenChain;
    struct Provider {
        header: crate::header::CanonicalHeader,
        body: crate::block_body::BlockBody,
        hash: [u8; 32],
    }
    impl BodyProvider for Provider {
        fn provider_body_inventory(&self) -> Vec<[u8; 32]> {
            vec![self.hash]
        }
        fn provider_get_block(
            &self,
            hash: &[u8; 32],
        ) -> Option<(crate::header::CanonicalHeader, crate::block_body::BlockBody)> {
            if hash == &self.hash {
                Some((self.header, self.body.clone()))
            } else {
                None
            }
        }
    }
    let (spec, header, body, hash) = crate::body_net::tests::ap1_block_fixture();
    let mut chain = FrozenChain::new(spec.clone()).unwrap();
    chain.append(&header.serialize()).unwrap();
    let identity = crate::frozen_p2p::FrozenIdentity::for_chain(&chain);
    let expected_body = body.serialize();
    let provider = Provider { header, body, hash };
    let gate = Gate::experimental(8).unwrap();
    let bh = Hardening::shared(
        ServiceKind::BlockBodies,
        crate::net_hardening::HardeningLimits::default(),
    )
    .unwrap();
    let th = Hardening::shared(
        ServiceKind::TxRelay,
        crate::net_hardening::HardeningLimits::default(),
    )
    .unwrap();
    let block = backend(
        gate.clone(),
        Service::Blocks,
        bh.clone(),
        Arc::new(move |f| {
            Some(if &f[..4] == b"VFP1" {
                crate::frozen_p2p::respond_bytes(&chain, &identity, f)
            } else {
                crate::body_p2p::respond_bytes(&provider, f)
            })
        }),
    );
    let (pool, id, mut mempool) = crate::tx_net::tests::ap1_mempools();
    let tx = backend(
        gate.clone(),
        Service::Transactions,
        th.clone(),
        Arc::new(move |f| Some(crate::tx_p2p::respond_bytes(&*pool.lock().ok()?, f))),
    );
    let ba = adapter(block.addr, Service::Blocks);
    let ta = adapter(tx.addr, Service::Transactions);
    let mut client = FrozenChain::new(spec).unwrap();
    let outcome = crate::frozen_net::connect_and_sync(
        ba.addr,
        &mut client,
        &crate::frozen_p2p::Limits::default(),
        &crate::frozen_net::NetLimits::default(),
    )
    .unwrap();
    assert_eq!(client.height(), 1);
    assert_eq!(client.tip().hash, hash);
    // A separately admitted body connection proves native canonical payload delivery.
    let mut stream = TcpStream::connect(block.addr).unwrap();
    let _ticket = ap1::wire::client(
        &mut stream,
        Service::Blocks,
        None,
        8,
        100_000,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(&crate::body_p2p::encode_message(
            &crate::body_p2p::Message::RequestBodies(vec![hash]),
        ))
        .unwrap();
    let mut prefix = [0; 9];
    stream.read_exact(&mut prefix).unwrap();
    let len = crate::body_p2p::frame_total_len(&prefix).unwrap();
    assert!(len <= ap1::FRAME);
    let mut frame = vec![0; len];
    frame[..9].copy_from_slice(&prefix);
    stream.read_exact(&mut frame[9..]).unwrap();
    match crate::body_p2p::decode_message(&frame).unwrap() {
        crate::body_p2p::Message::BlockBody {
            header: got,
            body: got_body,
        } => {
            assert_eq!(got, header.serialize());
            assert_eq!(got_body, expected_body);
            let parsed = crate::block_body::BlockBody::deserialize(&got_body).unwrap();
            assert_eq!(parsed.merkle_root(), header.merkle_root);
        }
        _ => panic!("native block payload missing"),
    }
    drop(stream);
    // Malformed client is dropped without touching the shared loopback IP score.
    let mut evil = TcpStream::connect(block.addr).unwrap();
    let _t = ap1::wire::client(
        &mut evil,
        Service::Blocks,
        None,
        8,
        100_000,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap();
    evil.write_all(&[9; 9]).unwrap();
    evil.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut b = [0];
    match evil.read(&mut b) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("malformed stream not closed {other:?}"),
    };
    drop(evil);
    let mut state = crate::tx_p2p::TxRelayState::new(crate::tx_p2p::TxRelayOpts::default());
    let count = crate::tx_net::relay_from_peers(
        &mut mempool,
        &mut state,
        &[(1, ta.addr)],
        &crate::tx_net::TxRelayConfig::default(),
        None,
    );
    assert_eq!(count, 1);
    assert!(mempool.contains(&id));
    assert_eq!(bh.peer_score(&"127.0.0.1".parse().unwrap(), bh.now_ms()), 0);
    drop(ba);
    drop(ta);
    drop(block);
    drop(tx);
    let snap = gate.snapshot().unwrap();
    assert_eq!(
        (
            snap.pending,
            snap.admitted,
            snap.workers,
            snap.queued,
            snap.bytes
        ),
        (0, 0, 0, 0, 0)
    );
    assert_eq!(bh.counters().active_connections(), 0);
    assert_eq!(th.counters().active_connections(), 0);
    eprintln!(
        "AP1 wallet-free PASS: native_header_sync={outcome:?}, same_tip_height=1, canonical_block_merkle=true, accepted_native_transaction=true, malformed_source_isolated=true, high_payload_bytes={}, cleanup_zero=true. Full economic-node persistence/confirmation remains BLOCKED, not replaced by this test.",
        snap.high_bytes
    );
}
fn backend(gate: Arc<Gate>, service: Service, h: Arc<Hardening>, respond: Responder) -> Endpoint {
    Endpoint::start(Arc::new(move |mut stream| {
        let close = Close(stream.try_clone().unwrap());
        let result = (|| {
            let p = gate
                .begin_for(service, &h)
                .map_err(|e| io::Error::other(format!("{e:?}")))?;
            let session = ap1::wire::server(&mut stream, p)?;
            process(stream, session, service, respond.clone())
        })();
        if let Err(e) = result {
            if !matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
            ) {
                eprintln!("AP1 fixture session ended: {e}");
            }
        }
        drop(close);
    }))
}
fn adapter(target: SocketAddr, service: Service) -> Endpoint {
    Endpoint::start(Arc::new(move |incoming| {
        let _close = Close(incoming.try_clone().unwrap());
        let Ok(mut outgoing) = TcpStream::connect_timeout(&target, Duration::from_secs(2)) else {
            return;
        };
        let _close_out = Close(outgoing.try_clone().unwrap());
        if ap1::wire::client(
            &mut outgoing,
            service,
            None,
            8,
            100_000,
            Instant::now() + Duration::from_secs(5),
        )
        .is_err()
        {
            return;
        }
        // Two bounded pumps, fixed 8KiB buffers, no public listeners.
        let a = incoming.try_clone().unwrap();
        let b = outgoing.try_clone().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let other = flag.clone();
        let one = flag.clone();
        let two = flag.clone();
        thread::scope(|scope| {
            scope.spawn(move || {
                pump(a, b, other);
                one.store(true, Ordering::SeqCst);
            });
            pump(outgoing, incoming, two);
            flag.store(true, Ordering::SeqCst);
        });
    }))
}
#[test]
fn ap1_admitted_native_block_sync_transaction_relay_and_malformed_isolation() {
    let (mut seed, seed_dir) = default_node("ap1_seed");
    let (mut client, client_dir) = default_node("ap1_client");
    let gate = Gate::experimental(8).unwrap();
    let identity = {
        let c = seed.chain.lock().unwrap();
        crate::frozen_p2p::FrozenIdentity::for_chain(c.frozen_chain())
    };
    let source = Arc::new(SharedChain(seed.chain.clone()));
    let pool = seed.mempool.clone();
    let bh = seed
        .hardening()
        .iter()
        .find(|h| h.service() == ServiceKind::BlockBodies)
        .unwrap()
        .clone();
    let th = seed
        .hardening()
        .iter()
        .find(|h| h.service() == ServiceKind::TxRelay)
        .unwrap()
        .clone();
    let block = backend(
        gate.clone(),
        Service::Blocks,
        bh.clone(),
        Arc::new(move |f| {
            crate::body_net::serve_frame(source.as_ref(), &identity, &f[..4] == b"VFP1", f, 1024)
        }),
    );
    let tx = backend(
        gate.clone(),
        Service::Transactions,
        th.clone(),
        Arc::new(move |f| {
            let p = pool.lock().ok()?;
            Some(crate::tx_p2p::respond_bytes(&*p, f))
        }),
    );
    let ba = adapter(block.addr, Service::Blocks);
    let ta = adapter(tx.addr, Service::Transactions);
    let cfg = client.config_mut();
    cfg.seeds = vec![ba.addr.to_string()];
    cfg.peers.clear();
    cfg.relay_peers = vec![ta.addr.to_string()];
    // Authenticated attacker shares the exact same physical loopback address.
    let mut evil = TcpStream::connect(block.addr).unwrap();
    let ticket = ap1::wire::client(
        &mut evil,
        Service::Blocks,
        None,
        8,
        100_000,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap();
    evil.write_all(&[9; 9]).unwrap();
    evil.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut byte = [0];
    match evil.read(&mut byte) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("malformed client was not closed: {other:?}"),
    }
    drop(evil);
    drop(ticket);
    mine(&mut seed, 1);
    sync_to_height(&mut client, 1, 8);
    fund(&mut seed);
    let transaction = build(&seed, client.payout_address(), 1);
    let id = transaction.txid();
    submit(&mut seed, &transaction);
    for _ in 0..3 {
        client.relay_once().unwrap();
        if holds(&client, &id) {
            break;
        }
    }
    assert!(
        holds(&client, &id),
        "native transaction relayed after AP1 admission"
    );
    mine(&mut seed, 1);
    let height = seed.status().unwrap().height;
    sync_to_height(&mut client, height, 10);
    assert_eq!(client.status().unwrap().tip, seed.status().unwrap().tip);
    assert!(client.explorer().unwrap().transaction(&id).is_ok());
    assert_eq!(bh.peer_score(&"127.0.0.1".parse().unwrap(), bh.now_ms()), 0);
    drop(ba);
    drop(ta);
    drop(block);
    drop(tx);
    let snap = gate.snapshot().unwrap();
    assert_eq!(
        (
            snap.admitted,
            snap.pending,
            snap.workers,
            snap.queued,
            snap.bytes
        ),
        (0, 0, 0, 0, 0)
    );
    assert_eq!(bh.counters().active_connections(), 0);
    assert_eq!(th.counters().active_connections(), 0);
    eprintln!(
        "AP1 native fixture PASS: tip_height={height}, confirmed_tx=true, bad_loopback_isolated=true, high_payload_bytes={}, owned sockets/workers/permits cleaned",
        snap.high_bytes
    );
    client.shutdown().unwrap();
    seed.shutdown().unwrap();
    std::fs::remove_dir_all(client_dir).unwrap();
    std::fs::remove_dir_all(seed_dir).unwrap();
}

/// ATTRIBUTION FOR THE PATH B INTERMITTENT (cycle 17, Priority 5: "obtain
/// attributable evidence on the failing path before closing it").
///
/// This exchange has failed intermittently at the prefix read with
/// `UnexpectedEof` -- the server closed before sending nine bytes -- and every
/// report of it has been that one word, from a bare `unwrap`, with no
/// indication of how long the exchange had taken, how much of the request had
/// gone out, or how many prefix bytes had arrived. Those are exactly the facts
/// that would separate a server-side deadline from a reset, a refused
/// admission, or a worker that never started.
///
/// NOTHING ABOUT THE EXCHANGE IS CHANGED. The same write, the same reads, the
/// same frame. Only the panic now carries what it saw. NO HYPOTHESIS IS
/// RECORDED HERE: this project has five retracted diagnoses on file, and the
/// discipline that follows from them is to make the next occurrence speak
/// rather than to guess what it will say.
fn phase3_exchange(stream: &mut TcpStream, request: Vec<u8>) -> Vec<u8> {
    let began = std::time::Instant::now();
    let sent = request.len();
    stream
        .write_all(&request)
        .unwrap_or_else(|e| panic!("phase3 request of {sent} bytes could not be sent: {e}"));
    let wrote_at = began.elapsed();
    let mut prefix = [0; 9];
    // READ BYTE BY BYTE SO A SHORT READ SAYS HOW SHORT. `read_exact` reports
    // `UnexpectedEof` without saying whether nothing arrived or eight of nine
    // bytes did, and those are different failures.
    let mut got = 0usize;
    while got < 9 {
        match stream.read(&mut prefix[got..]) {
            Ok(0) => panic!(
                "phase3: the peer closed after {got} of 9 prefix bytes; the {sent}-byte \
                 request went out in {wrote_at:?} and the close came {:?} after the \
                 exchange began. Zero bytes means it never answered; a partial prefix \
                 means it answered and stopped",
                began.elapsed()
            ),
            Ok(n) => got += n,
            Err(e) => panic!(
                "phase3: reading the prefix failed after {got} of 9 bytes, {:?} into the \
                 exchange (request sent in {wrote_at:?}): {e} ({:?})",
                began.elapsed(),
                e.kind()
            ),
        }
    }
    let n = match &prefix[..4] {
        b"VBP1" => crate::body_p2p::frame_total_len(&prefix).unwrap(),
        b"VTP1" => crate::tx_p2p::frame_total_len(&prefix).unwrap(),
        b"VAP1" => ap1::paging::frame_len(&prefix).unwrap(),
        _ => panic!("unexpected phase3 family"),
    };
    assert!(n <= ap1::FRAME);
    let mut frame = vec![0; n];
    frame[..9].copy_from_slice(&prefix);
    stream.read_exact(&mut frame[9..]).unwrap();
    frame
}
#[test]
fn phase3_actual_nodes_anonymous_push_mining_confirmation_and_bad_user_continuity() {
    // CYCLE 24, PRIORITY 6. This test failed in ALL THREE of Cycle 23's
    // sampled runs, INCLUDING the before-run, and its cause is recorded in
    // that handoff as "reproduced 4x, constrained to 6 invariants, cause not
    // established and not guessed". Nothing here establishes it either. What
    // the witness adds is that the next occurrence names the phase it reached
    // and can be set beside the other two cluster members from the same run.
    let witness =
        super::super::cluster_witness::Witness::enter("phase3_actual_nodes_anonymous_push");
    use crate::{body_p2p as b, tx_p2p as t};
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "ap1-phase3-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&root).unwrap();
    struct Owned(PathBuf);
    impl Drop for Owned {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).expect("owned phase3 cleanup");
        }
    }
    let _owned = Owned(root.clone());
    let node = |dir: PathBuf| {
        let (mut c, _, _) = Node::init(&dir, Some(WalletEncryption::None)).unwrap();
        c.services.p2p_port = 0;
        c.services.relay_port = 0;
        c.services.observe_enabled = false;
        let mut n = Node::open(c).unwrap();
        n.start().unwrap();
        n
    };
    witness.phase("nodes-started");
    let mut founder = node(root.join("founder"));
    let mut public = node(root.join("public"));
    let fronts = founder
        .start_ap1_local_ingress(
            ["127.0.0.1:0".parse().unwrap(); 2],
            ["127.0.0.1:0".parse().unwrap(); 2],
            Arc::new(ap1::connector::Identity::generate().unwrap()),
            8,
        )
        .unwrap();
    let connect = |service| {
        let mut s =
            TcpStream::connect(fronts[if service == Service::Blocks { 0 } else { 1 }]).unwrap();
        ap1::wire::client(
            &mut s,
            service,
            None,
            8,
            100000,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    };
    witness.phase("service-connections");
    let mut blocks = connect(Service::Blocks);
    let mut txs = connect(Service::Transactions);
    // Miner is the public disposable client, not the founder bootstrap.
    mine(&mut public, 1);
    let (header, body, hash) = {
        let c = public.chain.lock().unwrap();
        let hash = c.header_tip().hash;
        let (h, b) = crate::body_p2p::BodyProvider::provider_get_block(&*c, &hash).unwrap();
        (h.serialize(), b.serialize(), hash)
    };
    assert!(matches!(
        b::decode_message(&phase3_exchange(
            &mut blocks,
            b::encode_message(&b::Message::BodyAnnouncement(hash))
        ))
        .unwrap(),
        b::Message::RequestBodies(_)
    ));
    phase3_exchange(
        &mut blocks,
        b::encode_message(&b::Message::BlockBody { header, body }),
    );
    let until = Instant::now() + Duration::from_secs(5);
    while founder.status().unwrap().height < 1 {
        founder.sync_once().unwrap();
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(100));
    }
    founder.refresh_after_chain_change().unwrap();
    assert_eq!(founder.status().unwrap().tip, public.status().unwrap().tip);
    fund(&mut public);
    witness.phase("payment-built");
    let payment = build(&public, founder.payout_address(), 1);
    let id = payment.txid();
    phase3_exchange(&mut txs, t::encode_message(&t::Message::Announcement(id)));
    phase3_exchange(
        &mut txs,
        t::encode_message(&t::Message::Transaction(payment.serialize())),
    );
    assert!(!holds(&founder, &id), "receipt must not imply admission");
    let until = Instant::now() + Duration::from_secs(5);
    while !holds(&founder, &id) {
        founder.relay_once().unwrap();
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(100));
    }
    // A different shared-source client sends an unsolicited transaction.
    witness.phase("unauthorized-push-refused");
    let mut evil = connect(Service::Transactions);
    evil.write_all(&t::encode_message(&t::Message::Transaction(
        payment.serialize(),
    )))
    .unwrap();
    let mut byte = [0];
    assert!(matches!(evil.read(&mut byte), Ok(0) | Err(_)));
    drop(evil);
    thread::sleep(Duration::from_secs(1));
    witness.phase("inventory-exchange");
    let inv = phase3_exchange(
        &mut txs,
        t::encode_message(&t::Message::InventoryTx(Vec::new())),
    );
    assert!(
        matches!(t::decode_message(&inv).unwrap(),t::Message::InventoryTx(ids) if ids.contains(&id))
    );
    submit(&mut public, &payment);
    mine(&mut public, 1);
    let (header, body, hash) = {
        let c = public.chain.lock().unwrap();
        let hash = c.header_tip().hash;
        let (h, b) = crate::body_p2p::BodyProvider::provider_get_block(&*c, &hash).unwrap();
        (h.serialize(), b.serialize(), hash)
    };
    thread::sleep(Duration::from_secs(1));
    phase3_exchange(
        &mut blocks,
        b::encode_message(&b::Message::BodyAnnouncement(hash)),
    );
    phase3_exchange(
        &mut blocks,
        b::encode_message(&b::Message::BlockBody { header, body }),
    );
    // BOUNDED BY ATTEMPTS, NOT BY THE WALL CLOCK.
    //
    // This was `let until = Instant::now() + Duration::from_secs(5)` with
    // `assert!(Instant::now() < until)` inside the loop, and it FAILED TWICE
    // IN A ROW on 2026-12-02 with "assertion failed: Instant::now() < until"
    // when six new tests were added elsewhere in this suite. Those tests start
    // nodes and mine; cargo runs the suite in parallel; this loop was passing
    // on a timing margin that the extra load consumed.
    //
    // A five-second wall clock is the wrong instrument for the question. What
    // the test wants to know is whether SYNC MAKES PROGRESS, and that is
    // measured in attempts: the bound below fails only if 200 `sync_once`
    // calls have not advanced the founder to height 2, which is a statement
    // about the protocol and not about how busy the machine is. It is the same
    // lesson as a fixed sleep not being a readiness check.
    witness.phase("mining-confirmation");
    let mut attempts = 0u32;
    while founder.status().unwrap().height < 2 {
        founder.sync_once().unwrap();
        attempts += 1;
        assert!(
            attempts <= 200,
            "the founder did not reach height 2 after {attempts} sync attempts \
             (height {})",
            founder.status().unwrap().height
        );
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(founder.status().unwrap().tip, public.status().unwrap().tip);
    assert!(founder.explorer().unwrap().transaction(&id).is_ok());
    thread::sleep(Duration::from_secs(1));
    let page = phase3_exchange(
        &mut blocks,
        ap1::paging::encode(&ap1::paging::Message::Request {
            service: Service::Blocks,
            cursor: None,
        })
        .unwrap(),
    );
    assert!(
        matches!(ap1::paging::decode(&page).unwrap(),ap1::paging::Message::Response{done:true,ids,..} if ids.contains(&hash))
    );
    // An ordinary numeric-peer Node uses the packaged client adapter, fake
    // local SOCKS domain forwarding, authenticated founder ingress and AP1.
    witness.phase("onion-endpoint");
    let socks = Endpoint::start(Arc::new(move |mut socket| {
        socket.set_nonblocking(false).unwrap();
        let _close = Close(socket.try_clone().unwrap());
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut greeting = [0; 3];
        if socket.read_exact(&mut greeting).is_err() {
            return;
        }
        assert_eq!(greeting, [5, 1, 0]);
        socket.write_all(&[5, 0]).unwrap();
        let mut req = [0; 69];
        socket.read_exact(&mut req).unwrap();
        let port = u16::from_be_bytes(req[67..].try_into().unwrap());
        assert!(port == 29444 || port == 29445);
        let mut upstream = TcpStream::connect(fronts[(port - 29444) as usize]).unwrap();
        upstream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _up_close = Close(upstream.try_clone().unwrap());
        socket.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1]).unwrap();
        let mut a = socket.try_clone().unwrap();
        let mut b = upstream.try_clone().unwrap();
        thread::scope(|scope| {
            scope.spawn(move || {
                let _ = io::copy(&mut a, &mut b);
                let _ = b.shutdown(std::net::Shutdown::Write);
            });
            let _ = io::copy(&mut upstream, &mut socket);
            let _ = socket.shutdown(std::net::Shutdown::Both);
        });
    }));
    let host = "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion";
    let config = ap1::client::ClientConfig {
        block_peer: format!("{host}:29444"),
        transaction_peer: format!("{host}:29445"),
        socks5: socks.addr,
        max_difficulty: 8,
        max_attempts: 100000,
        timeout_seconds: 5,
    };
    let mut adapter =
        ap1::client::local::LocalClient::bind(["127.0.0.1:0".parse().unwrap(); 2], config).unwrap();
    let mut follower = node(root.join("follower"));
    follower.config_mut().peers.clear();
    follower.config_mut().seeds = vec![adapter.addrs()[0].to_string()];
    follower.config_mut().relay_peers = vec![adapter.addrs()[1].to_string()];
    let end = Instant::now() + Duration::from_secs(65);
    while follower.status().unwrap().height < 2 {
        follower.sync_once().unwrap();
        assert!(
            Instant::now() < end,
            "bounded native client synchronization"
        );
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        follower.status().unwrap().tip,
        founder.status().unwrap().tip
    );
    assert!(follower.explorer().unwrap().transaction(&id).is_ok());
    follower.shutdown().unwrap();
    assert!(adapter.shutdown());
    drop(socks);
    drop(blocks);
    drop(txs);
    public.shutdown().unwrap();
    let snap = founder.ap1_snapshot().unwrap().unwrap();
    assert!(snap.high_bytes <= ap1::BYTES);
    assert_eq!(snap.deferred, 0);
    let (report, result) = founder.shutdown_reported();
    result.unwrap();
    assert!(report.chain_released);
    eprintln!(
        "PHASE3 actual nodes PASS public mined 2 blocks; anonymous push+deferred tx admission+confirmation; same tip height2; numeric-client SOCKS+AP1 paged block download+confirmation; malicious shared-source continuity; high_bytes={}",
        snap.high_bytes
    );
}

// ===========================================================================
// CYCLE 13 — a node.toml key does not turn on an unreviewed network surface
// ===========================================================================

/// AX601: a configuration that asks for the experimental anonymous ingress is
/// REFUSED, and no listener is bound for it.
///
/// WHAT THIS IS ABOUT. Codex's Cycle 12 review recorded the admission layer as
/// NOT VERIFIED: "I found no economic-node CLI wiring for a production
/// economic RPC listener in the paths reviewed. Keep that surface disabled for
/// participant packages and verify it against the final executable and
/// configuration before distribution."
///
/// Verifying it against the configuration is what found this. `Node::start`
/// read `config.tor.ingress` and, when it was present, generated a connector
/// credential and bound the admission ingress's TCP listeners. Two defences
/// were assumed and neither held:
///
///   * the cargo feature -- but the SHIPPED CLIENT IS BUILT WITH IT. The build
///     workflow declares EXPECTED_FEATURES: "experimental-ap1", and FM503 and
///     FM506 measure the difference in the executable itself: no admission
///     code in a default build, admission code in the release one.
///   * the configuration key -- which is the opposite of a defence. A key a
///     participant can type is not a deliberate enablement.
///
/// So the surface was reachable in the shipped binary through a node.toml
/// edit. It is now refused, and the refusal says nothing is wrong.
#[test]
fn ax601_a_configured_experimental_ingress_is_refused_not_bound() {
    use crate::econ_node::peer_transport::{TorDial, TorIngress, TorSettings};

    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "ap1-refuse-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&dir).unwrap();

    let (mut config, _, _) = Node::init(&dir, Some(WalletEncryption::None)).unwrap();
    config.services.p2p_port = 0;
    config.services.relay_port = 0;
    config.services.observe_enabled = false;
    config.tor = Some(TorSettings {
        dial: TorDial {
            socks5: "127.0.0.1:9250".parse().unwrap(),
            max_difficulty: 8,
            max_attempts: 1,
            timeout_seconds: 1,
        },
        ingress: Some(TorIngress {
            front: ["127.0.0.1:0".parse().unwrap(); 2],
            backend: ["127.0.0.1:0".parse().unwrap(); 2],
            difficulty: 8,
        }),
        only: false,
    });

    // THE PORT IS OCCUPIED ON PURPOSE, AND THAT IS THE ORDERING PROOF.
    //
    // Cycle 14 moved this refusal into configuration validation, ahead of
    // every store, lock and listener. A test that only checks "an error comes
    // back" cannot tell that from cycle 13, where the refusal came AFTER the
    // P2P and relay binds. So the P2P port is one this test is already
    // listening on: if the bind still ran first it would fail, and the error
    // would be `NodeError::Listener`, not `ExperimentalRefused`. The variant
    // that arrives names which code ran first.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    config.services.p2p_port = occupied.local_addr().unwrap().port();

    // What is in the data directory BEFORE the refusal, so "creates no
    // blockchain state" can be an assertion rather than a hope.
    let inventory = |root: &std::path::Path| -> Vec<String> {
        fn walk(at: &std::path::Path, base: &std::path::Path, out: &mut Vec<String>) {
            if let Ok(rd) = std::fs::read_dir(at) {
                for e in rd.flatten() {
                    let p = e.path();
                    out.push(p.strip_prefix(base).unwrap_or(&p).display().to_string());
                    if p.is_dir() {
                        walk(&p, base, out);
                    }
                }
            }
        }
        let mut v = Vec::new();
        walk(root, root, &mut v);
        v.sort();
        v
    };
    let before = inventory(&dir);

    let err = Node::open(config)
        .err()
        .expect("a configured experimental ingress must be refused by Node::open itself");

    // NOTHING WAS CREATED. A refusal that first opens a chain store and takes
    // a lock is not a fail-closed refusal.
    assert_eq!(
        inventory(&dir),
        before,
        "the refusal must leave the data directory exactly as it was"
    );
    // AND NOTHING WAS BOUND -- which the ERROR VARIANT establishes, not an
    // extra probe. The node was told to bind a port this test is holding. Had
    // the P2P bind run at all it would have failed and this would be
    // `NodeError::Listener`; the match below is therefore the assertion that
    // the refusal came first.
    drop(occupied);

    match err {
        NodeError::Config(ref inner)
            if matches!(
                inner,
                crate::econ_node::config::ConfigError::ExperimentalRefused(_)
            ) =>
        {
            let what = match inner {
                crate::econ_node::config::ConfigError::ExperimentalRefused(w) => *w,
                _ => unreachable!(),
            };
            assert!(
                what.contains("ingress"),
                "the refusal must name what was asked for: {what}"
            );
            // AND IT MUST NOT READ AS A BIND FAILURE. `NodeError::Listener`
            // renders as "the port is most likely already in use", which would
            // send the operator to change a port over a surface that is simply
            // not available. That is why this is a variant of its own.
            let text = format!("{err}");
            assert!(
                text.contains("EXPERIMENTAL") && text.contains("not been reviewed"),
                "the message must say what it is: {text}"
            );
            assert!(
                text.contains("nothing is wrong") || text.contains("Nothing is wrong"),
                "and that nothing is wrong with the directory or the wallet: {text}"
            );
            assert!(
                !text.contains("already in use"),
                "and it must NOT read as a port conflict: {text}"
            );
        }
        NodeError::Listener(what) => panic!(
            "the P2P listener was bound BEFORE the refusal -- it failed on the port this \
             test is holding ({what}). That is the cycle-13 ordering Codex held: the \
             refusal must come before anything is opened or bound."
        ),
        other => panic!("expected ExperimentalRefused, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// AX602: THE CONTROL. The same node, with no ingress configured, starts.
///
/// Without this, AX601 could be passing because nothing starts at all.
#[test]
fn ax602_the_control_a_node_with_no_ingress_configured_still_starts() {
    use crate::econ_node::peer_transport::{TorDial, TorSettings};

    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "ap1-control-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&dir).unwrap();

    let (mut config, _, _) = Node::init(&dir, Some(WalletEncryption::None)).unwrap();
    config.services.p2p_port = 0;
    config.services.relay_port = 0;
    config.services.observe_enabled = false;
    // Tor settings PRESENT, ingress ABSENT: so what AX601 refuses is the
    // ingress and not the presence of a [tor] section.
    config.tor = Some(TorSettings {
        dial: TorDial {
            socks5: "127.0.0.1:9250".parse().unwrap(),
            max_difficulty: 8,
            max_attempts: 1,
            timeout_seconds: 1,
        },
        ingress: None,
        only: false,
    });

    let mut node = Node::open(config).unwrap();
    node.start()
        .expect("a node with no experimental ingress configured must start");
    drop(node);
    let _ = std::fs::remove_dir_all(&dir);
}
