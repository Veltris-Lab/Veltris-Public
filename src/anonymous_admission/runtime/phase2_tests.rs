use super::*;
use std::io::{Read, Write};
fn contexts() -> [Arc<Hardening>; 2] {
    [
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
    ]
}
fn connect(
    runtime: &LocalRuntime,
    key: &connector::Identity,
    service: Service,
    circuit: u64,
) -> io::Result<TcpStream> {
    let addr = runtime.addrs()[if service == Service::Blocks { 0 } else { 1 }];
    let mut s = TcpStream::connect(addr)?;
    let end = Instant::now() + Duration::from_secs(3);
    connector::connect(&mut s, key, service, circuit, end)?;
    wire::client(&mut s, service, None, 0, 1, end)?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    Ok(s)
}
fn until(mut test: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !test() {
        assert!(Instant::now() < end, "bounded phase2 condition");
        thread::sleep(Duration::from_millis(5));
    }
}
fn tip() -> Vec<u8> {
    crate::frozen_p2p::encode_message(&crate::frozen_p2p::Message::Tip {
        height: 0,
        hash: [0; 32],
    })
}
#[test]
fn phase2_authenticated_runtime_rejects_forgery_without_collective_penalty() {
    let key = connector::Identity::generate().unwrap();
    let bad = connector::Identity::generate().unwrap();
    let h = contexts();
    let mut runtime = LocalRuntime::bind(
        ["127.0.0.1:0".parse().unwrap(); 2],
        h.clone(),
        key.public(),
        0,
        Arc::new(|_, _, f| Ok(f.to_vec())),
    )
    .unwrap();
    let mut s = TcpStream::connect(runtime.addrs()[0]).unwrap();
    assert!(
        connector::connect(
            &mut s,
            &bad,
            Service::Blocks,
            0,
            Instant::now() + Duration::from_secs(2)
        )
        .is_err()
    );
    drop(s);
    let mut good = connect(&runtime, &key, Service::Blocks, 999_999).unwrap();
    good.write_all(&tip()).unwrap();
    let mut reply = vec![0; tip().len()];
    good.read_exact(&mut reply).unwrap();
    assert_eq!(reply, tip());
    assert_eq!(
        h[0].peer_score(&"127.0.0.1".parse().unwrap(), h[0].now_ms()),
        0
    );
    drop(good);
    let report = runtime.shutdown();
    assert!(report.cleanup_pass, "{report:?}");
}
#[test]
fn phase2_pending_saturation_and_interrupted_auth_cleanup() {
    let key = connector::Identity::generate().unwrap();
    let mut runtime = LocalRuntime::bind(
        ["127.0.0.1:0".parse().unwrap(); 2],
        contexts(),
        key.public(),
        0,
        Arc::new(|_, _, f| Ok(f.to_vec())),
    )
    .unwrap();
    let mut clients = Vec::new();
    for _ in 0..PRE {
        let mut s = TcpStream::connect(runtime.addrs()[0]).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut header = [0; 96];
        s.read_exact(&mut header).unwrap();
        clients.push(s);
    }
    assert_eq!(runtime.snapshot().unwrap().pending, PRE);
    let mut extra = TcpStream::connect(runtime.addrs()[0]).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut byte = [0];
    match extra.read(&mut byte) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) => {}
        r => panic!("saturation must close {r:?}"),
    };
    let report = runtime.shutdown();
    assert!(report.cleanup_pass, "{report:?}");
    drop(clients);
    drop(extra);
}
#[test]
fn phase2_compute_capacity_queue_saturation_and_healthy_recovery() {
    let key = connector::Identity::generate().unwrap();
    let release = Arc::new(AtomicBool::new(false));
    let flag = release.clone();
    let mut runtime = LocalRuntime::bind(
        ["127.0.0.1:0".parse().unwrap(); 2],
        contexts(),
        key.public(),
        0,
        Arc::new(move |_, _, f| {
            let until = Instant::now() + Duration::from_secs(25);
            while !flag.load(Ordering::SeqCst) && Instant::now() < until {
                thread::sleep(Duration::from_millis(1));
            }
            Ok(f.to_vec())
        }),
    )
    .unwrap();
    // Occupy a bounded compute pool, rather than overloading the user's host CPU.
    let mut clients = Vec::new();
    for i in 0..(WORKERS + QUEUED) {
        if i > 0 {
            thread::sleep(Duration::from_millis(1050));
        }
        let mut s = connect(&runtime, &key, Service::Blocks, i as u64).unwrap();
        s.write_all(&tip()).unwrap();
        clients.push(s);
    }
    until(|| {
        runtime.snapshot().unwrap().workers == WORKERS
            && runtime.snapshot().unwrap().queued == QUEUED
    });
    let snap = runtime.snapshot().unwrap();
    assert!(snap.bytes <= BYTES);
    assert_eq!(snap.workers, 4);
    assert_eq!(snap.queued, 8);
    thread::sleep(Duration::from_millis(1050));
    let mut excess = connect(&runtime, &key, Service::Blocks, 999).unwrap();
    excess.write_all(&tip()).unwrap();
    let mut byte = [0];
    match excess.read(&mut byte) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) => {}
        r => panic!("queue overflow must close {r:?}"),
    };
    drop(excess);
    release.store(true, Ordering::SeqCst);
    for client in &mut clients {
        let mut response = vec![0; tip().len()];
        client.read_exact(&mut response).unwrap();
        assert_eq!(response, tip());
    }
    drop(clients);
    let report = runtime.shutdown();
    assert!(report.cleanup_pass, "{report:?}");
    eprintln!(
        "PHASE2 actual runtime capacity PASS: workers=4 queued=8 healthy_recovered=12 payload_reservations={} cleanup={report:?}",
        snap.bytes
    );
}
#[test]
fn phase2_malformed_client_and_circuit_rotation_remain_budgeted() {
    let key = connector::Identity::generate().unwrap();
    let h = contexts();
    let mut runtime = LocalRuntime::bind(
        ["127.0.0.1:0".parse().unwrap(); 2],
        h.clone(),
        key.public(),
        0,
        Arc::new(|_, _, f| Ok(f.to_vec())),
    )
    .unwrap();
    let mut bad = connect(&runtime, &key, Service::Blocks, 1).unwrap();
    bad.write_all(&[9; 9]).unwrap();
    let mut b = [0];
    let r = bad.read(&mut b);
    assert!(
        matches!(r, Ok(0))
            || matches!(r,Err(ref e)if e.kind()!=io::ErrorKind::TimedOut && e.kind()!=io::ErrorKind::WouldBlock)
    );
    drop(bad);
    let mut good = connect(&runtime, &key, Service::Blocks, u64::MAX).unwrap();
    good.write_all(&tip()).unwrap();
    let mut response = vec![0; tip().len()];
    good.read_exact(&mut response).unwrap();
    assert_eq!(response, tip());
    assert_eq!(
        h[0].peer_score(&"127.0.0.1".parse().unwrap(), h[0].now_ms()),
        0
    );
    drop(good);
    assert!(runtime.shutdown().cleanup_pass);
}
#[test]
fn phase2_slow_response_does_not_retain_compute_lease() {
    let gate = Gate::experimental(0).unwrap();
    let h = contexts();
    let p = gate.begin_for(Service::Blocks, &h[0]).unwrap();
    let (session, _) = p.finish(Proof::Work(0)).unwrap();
    let mut job = session.enqueue(1).unwrap();
    job.start().unwrap();
    job.reserve_response(FRAME).unwrap();
    job.finish_compute().unwrap();
    assert_eq!(gate.snapshot().unwrap().workers, 0);
    assert_eq!(gate.snapshot().unwrap().bytes, FRAME + 1);
    job.egress(1).unwrap();
    drop(job);
    drop(session);
    assert_eq!(gate.snapshot().unwrap().bytes, 0);
}
