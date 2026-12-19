use super::*;
use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};

fn fresh(g: &Arc<Gate>, service: Service, now: u64) -> (Session, Ticket) {
    g.begin_at(service, now)
        .unwrap()
        .finish_at(Proof::Work(0), now)
        .unwrap()
}
#[test]
fn valid_admission_single_use_rotation_and_absolute_expiry() {
    let g = Gate::experimental(0).unwrap();
    let (session, ticket) = fresh(&g, Service::Blocks, 0);
    let key = ticket.0.clone();
    drop(session);
    let p = g.begin_at(Service::Blocks, 1).unwrap();
    let c = p.challenge;
    let (session, rotated) = p.finish_at(ticket.resume(c), 1).unwrap();
    drop(session);
    let p = g.begin_at(Service::Blocks, 2).unwrap();
    let c = p.challenge;
    assert!(matches!(
        p.finish_at(Ticket(key).resume(c), 2),
        Err(Error::Invalid)
    ));
    let p = g.begin_at(Service::Blocks, TTL).unwrap();
    let c = p.challenge;
    assert!(matches!(
        p.finish_at(rotated.resume(c), TTL),
        Err(Error::Expired)
    ));
    assert_eq!(g.snapshot().unwrap().admitted, 0);
}
#[test]
fn wrong_service_wrong_connection_and_live_ticket_rejected() {
    let g = Gate::experimental(0).unwrap();
    let (session, ticket) = fresh(&g, Service::Blocks, 0);
    let key = ticket.0.clone();
    let p = g.begin_at(Service::Blocks, 1).unwrap();
    let c = p.challenge;
    assert!(matches!(
        p.finish_at(Ticket(key.clone()).resume(c), 1),
        Err(Error::Replay)
    ));
    drop(session);
    let p = g.begin_at(Service::Transactions, 2).unwrap();
    let c = p.challenge;
    assert!(matches!(
        p.finish_at(Ticket(key.clone()).resume(c), 2),
        Err(Error::Invalid)
    ));
    let p = g.begin_at(Service::Blocks, 3).unwrap();
    let q = g.begin_at(Service::Blocks, 3).unwrap();
    let proof = Ticket(key).resume(p.challenge);
    drop(p);
    assert!(matches!(q.finish_at(proof, 3), Err(Error::Invalid)));
    let p = g.begin_at(Service::Blocks, 4).unwrap();
    let c = p.challenge;
    assert!(p.finish_at(ticket.resume(c), 4).is_ok());
}
#[test]
fn malformed_fixed_prefaces_and_invalid_proofs_fail_closed() {
    assert!(Proof::parse([9; 105]).is_err());
    assert!(Challenge::parse([0; 64]).is_err());
    let g = Gate::experimental(24).unwrap();
    let p = g.begin_at(Service::Blocks, 0).unwrap();
    let mut n = 0;
    while valid_work(p.challenge, n) {
        n += 1;
    }
    assert!(matches!(
        p.finish_at(Proof::Work(n), 0),
        Err(Error::Invalid)
    ));
    assert_eq!(g.snapshot().unwrap().pending, 0);
    let g = Gate::experimental(0).unwrap();
    let p = g.begin_at(Service::Blocks, 0).unwrap();
    assert!(matches!(
        p.finish_at(
            Proof::Resume {
                key: [0; 32],
                signature: [0; 64]
            },
            0
        ),
        Err(Error::Invalid)
    ));
    assert_eq!(g.snapshot().unwrap().records, 0);
}
#[test]
fn pending_deadline_is_absolute_and_cleanup_is_raii() {
    let g = Gate::experimental(0).unwrap();
    let p = g.begin_at(Service::Blocks, 0).unwrap();
    assert!(matches!(
        p.finish_at(Proof::Work(0), PRE_MS),
        Err(Error::Expired)
    ));
    let p = g.begin_at(Service::Transactions, PRE_MS).unwrap();
    drop(p);
    assert_eq!(g.snapshot().unwrap().pending, 0);
    let (s, _) = fresh(&g, Service::Blocks, PRE_MS);
    assert_eq!(
        s.deadline().unwrap(),
        g.origin + std::time::Duration::from_millis(PRE_MS + SESSION_MS)
    );
    let _ = g.begin_at(Service::Transactions, PRE_MS + SESSION_MS);
    assert_eq!(s.allowed(), Err(Error::Expired));
    drop(s);
    assert_eq!(g.snapshot().unwrap().admitted, 0);
}
#[test]
fn aggregate_pre_admission_and_connection_caps_cover_both_services() {
    let g = Gate::experimental(0).unwrap();
    let held: Vec<_> = (0..PRE)
        .map(|i| {
            g.begin_at(
                if i % 2 == 0 {
                    Service::Blocks
                } else {
                    Service::Transactions
                },
                0,
            )
            .unwrap()
        })
        .collect();
    assert!(matches!(
        g.begin_at(Service::Blocks, 0),
        Err(Error::Saturated)
    ));
    assert_eq!(g.snapshot().unwrap().pending, 8);
    drop(held);
    let mut sessions = Vec::new();
    for i in 0..ADMITTED {
        sessions.push(
            fresh(
                &g,
                if i % 2 == 0 {
                    Service::Blocks
                } else {
                    Service::Transactions
                },
                (i as u64 + 1) * 500,
            )
            .0,
        );
    }
    let p = g.begin_at(Service::Blocks, 9000).unwrap();
    assert!(matches!(
        p.finish_at(Proof::Work(0), 9000),
        Err(Error::Saturated)
    ));
    assert_eq!(g.snapshot().unwrap().admitted, 16);
    drop(sessions);
    assert_eq!(g.snapshot().unwrap().admitted, 0);
}
#[test]
fn malicious_ticket_does_not_collectively_ban_healthy_shared_source_users() {
    let g = Gate::experimental(0).unwrap();
    let (bad, ticket) = fresh(&g, Service::Blocks, 0);
    let (h1, _) = fresh(&g, Service::Blocks, 0);
    let (h2, _) = fresh(&g, Service::Transactions, 0);
    let delayed = bad.attribution().unwrap();
    for _ in 0..5 {
        delayed.note_at(Offence::MalformedPacket, 0).unwrap();
    }
    assert_eq!(bad.allowed(), Err(Error::Banned));
    assert!(h1.allowed().is_ok() && h2.allowed().is_ok());
    let mut j = h2.enqueue(1024).unwrap();
    j.start().unwrap();
    assert!(j.egress(1024).is_ok());
    drop(j);
    drop(bad);
    let p = g.begin_at(Service::Blocks, 0).unwrap();
    let c = p.challenge;
    assert!(matches!(
        p.finish_at(ticket.resume(c), 0),
        Err(Error::Banned)
    ));
    drop(delayed);
    drop(h1);
    drop(h2);
    assert_eq!(g.snapshot().unwrap().bytes, 0);
}
#[test]
fn retained_attribution_survives_rotation_without_penalizing_another_lineage() {
    let g = Gate::experimental(0).unwrap();
    let (s, ticket) = fresh(&g, Service::Blocks, 0);
    let delayed = s.attribution().unwrap();
    drop(s);
    let p = g.begin_at(Service::Blocks, 1).unwrap();
    let c = p.challenge;
    let (s, _) = p.finish_at(ticket.resume(c), 1).unwrap();
    for _ in 0..5 {
        delayed.note_at(Offence::MalformedPacket, 1).unwrap();
    }
    assert_eq!(s.allowed(), Err(Error::Banned));
    let (h, _) = fresh(&g, Service::Blocks, 2);
    assert!(h.allowed().is_ok());
}
#[test]
fn churn_cannot_mint_accept_tokens_but_paid_identity_reset_is_explicit() {
    let g = Gate::experimental(0).unwrap();
    for _ in 0..8 {
        drop(g.begin_at(Service::Blocks, 0).unwrap());
    }
    assert!(matches!(
        g.begin_at(Service::Transactions, 0),
        Err(Error::Saturated)
    ));
    // Fixed-clock rewind cannot refill the aggregate gate.
    assert!(matches!(
        g.begin_at(Service::Blocks, 0),
        Err(Error::Saturated)
    ));
    let (bad, _) = fresh(&g, Service::Blocks, 500);
    for _ in 0..5 {
        bad.note(Offence::MalformedPacket).unwrap();
    }
    drop(bad);
    let (new, _) = fresh(&g, Service::Blocks, 1000);
    assert!(
        new.allowed().is_ok(),
        "LIMITATION: a new valid puzzle can reset identity"
    );
}
#[test]
fn queues_workers_and_payload_pool_are_bounded_and_cleanup_on_failure() {
    let g = Gate::experimental(0).unwrap();
    let mut sessions = Vec::new();
    for i in 0..9 {
        sessions.push(fresh(&g, Service::Blocks, i * 500).0);
    }
    let mut jobs = Vec::new();
    for s in sessions.iter().take(8) {
        jobs.push(s.enqueue(FRAME).unwrap());
    }
    assert_eq!(g.snapshot().unwrap().bytes, BYTES);
    assert!(matches!(sessions[8].enqueue(1), Err(Error::Saturated)));
    assert!(matches!(sessions[0].enqueue(1), Err(Error::Saturated)));
    assert!(matches!(
        sessions[8].enqueue(FRAME + 1),
        Err(Error::Saturated)
    ));
    for j in jobs.iter_mut().take(4) {
        j.start().unwrap();
    }
    assert_eq!(g.snapshot().unwrap().workers, 4);
    assert_eq!(jobs[4].start(), Err(Error::Saturated));
    drop(jobs.remove(0));
    jobs[3].start().unwrap();
    drop(jobs);
    drop(sessions);
    let snap = g.snapshot().unwrap();
    assert_eq!(
        (snap.workers, snap.queued, snap.bytes, snap.admitted),
        (0, 0, 0, 0)
    );
    assert_eq!(snap.high_bytes, BYTES);
}
#[test]
fn request_and_egress_saturation_do_not_issue_shared_bans() {
    let g = Gate::experimental(0).unwrap();
    let (s, _) = fresh(&g, Service::Blocks, 0);
    let (h, _) = fresh(&g, Service::Transactions, 0);
    for _ in 0..4 {
        let mut j = s.enqueue(1).unwrap();
        j.start().unwrap();
    }
    let mut j = s.enqueue(1).unwrap();
    assert_eq!(j.start(), Err(Error::Saturated));
    drop(j);
    let mut j = h.enqueue(1).unwrap();
    j.start().unwrap();
    for _ in 0..64 {
        j.egress(CHUNK).unwrap();
    }
    assert_eq!(j.egress(1), Err(Error::Saturated));
    assert!(h.allowed().is_ok() && s.allowed().is_ok());
}
#[test]
fn ticket_table_is_bounded_without_evicting_unexpired_penalties() {
    let g = Gate::experimental(0).unwrap();
    for i in 0..TICKETS {
        let (s, _) = fresh(&g, Service::Blocks, i as u64 * 500);
        drop(s);
    }
    assert_eq!(g.snapshot().unwrap().records, 1024);
    let p = g.begin_at(Service::Blocks, 512_000).unwrap();
    assert!(matches!(
        p.finish_at(Proof::Work(0), 512_000),
        Err(Error::Saturated)
    ));
    let (s, _) = fresh(&g, Service::Blocks, TTL);
    drop(s);
    assert_eq!(g.snapshot().unwrap().records, 1024);
}
#[test]
fn direct_ip_rules_remain_unchanged_and_ipv6_group_budget_remains_real() {
    let h = Hardening::shared(ServiceKind::BlockBodies, HardeningLimits::default()).unwrap();
    let ip = "192.0.2.1".parse().unwrap();
    let mut slots = Vec::new();
    for _ in 0..8 {
        slots.push(h.admit(ip, 0).unwrap());
    }
    assert!(h.admit(ip, 0).is_err());
    let other = h.admit("192.0.2.2".parse().unwrap(), 0).unwrap();
    for _ in 0..5 {
        h.note_offence(ip, Offence::MalformedPacket);
    }
    assert!(h.allow_request(ip, 0, 1).is_err());
    assert!(h.allow_request(other.ip(), 0, 1).is_ok());
    drop(other);
    drop(slots);
    let h = Hardening::shared(ServiceKind::TxRelay, HardeningLimits::default()).unwrap();
    let mut held = Vec::new();
    for i in 1..=16 {
        held.push(
            h.admit(format!("2001:db8:1:2::{i:x}").parse().unwrap(), 0)
                .unwrap(),
        );
    }
    assert!(h.admit("2001:db8:1:2::100".parse().unwrap(), 0).is_err());
    assert!(h.admit("2001:db8:1:3::1".parse().unwrap(), 0).is_ok());
}
#[test]
fn anonymous_leases_share_existing_global_cap_and_cleanup_without_ip_entries() {
    let h = Hardening::shared(ServiceKind::BlockBodies, HardeningLimits::testing()).unwrap();
    let g = Gate::experimental(0).unwrap();
    let mut held = Vec::new();
    for _ in 0..8 {
        held.push(g.begin_for(Service::Blocks, &h).unwrap());
    }
    assert!(h.admit("192.0.2.9".parse().unwrap(), 0).is_err());
    assert!(matches!(
        g.begin_for(Service::Transactions, &h),
        Err(Error::Invalid)
    ));
    assert_eq!(h.counters().active_connections(), 8);
    drop(held);
    assert_eq!(h.counters().active_connections(), 0);
    assert_eq!(h.peer_score(&"127.0.0.1".parse().unwrap(), 0), 0);
}
#[test]
fn record_memory_bound_and_stale_work_never_runs_after_session_drop() {
    assert!(std::mem::size_of::<Option<Record>>() <= 256);
    assert!(std::mem::size_of::<Slot>() <= 512);
    eprintln!(
        "AP1 fixed storage: ticket_slot={}B x{} connection_slot={}B x{}",
        std::mem::size_of::<Option<Record>>(),
        TICKETS,
        std::mem::size_of::<Slot>(),
        PRE + ADMITTED
    );
    let g = Gate::experimental(0).unwrap();
    let (s, _) = fresh(&g, Service::Blocks, 0);
    let mut j = s.enqueue(FRAME).unwrap();
    j.reserve_response(FRAME).unwrap();
    assert_eq!(j.reserve_response(1), Err(Error::Invalid));
    drop(s);
    assert_eq!(j.start(), Err(Error::Expired));
    drop(j);
    assert_eq!(g.snapshot().unwrap().bytes, 0);
}
#[test]
fn cpu_only_cost_benchmark_no_production_difficulty_selected() {
    for bits in [16, 18, 20] {
        for trial in 0..3 {
            let g = Gate::experimental(bits).unwrap();
            let p = g.begin(Service::Blocks).unwrap();
            let start = Instant::now();
            let result = solve(p.challenge, 8_000_000, &|| start.elapsed().as_secs() >= 3);
            eprintln!(
                "AP1 CPU trial={trial} bits={bits} result={} elapsed_ms={} max_attempts=8000000",
                result.is_ok(),
                start.elapsed().as_millis()
            );
            if let Ok(n) = result {
                assert!(valid_work(p.challenge, n));
                eprintln!("AP1 attempts={}", n + 1);
            }
        }
    }
    let g = Gate::experimental(20).unwrap();
    let p = g.begin(Service::Blocks).unwrap();
    assert_eq!(solve(p.challenge, 1, &|| true), Err(Error::Expired));
}

#[test]
fn forged_resume_cannot_frame_ticket_owner_and_structural_error_closes_only_session() {
    let g = Gate::experimental(0).unwrap();
    let (s, ticket) = fresh(&g, Service::Blocks, 0);
    let key = ticket.0.verifying_key().to_bytes();
    drop(s);
    let p = g.begin_at(Service::Blocks, 1).unwrap();
    assert!(matches!(
        p.finish_at(
            Proof::Resume {
                key,
                signature: [0; 64]
            },
            1
        ),
        Err(Error::Invalid)
    ));
    let p = g.begin_at(Service::Blocks, 2).unwrap();
    let c = p.challenge;
    let (s, _) = p.finish_at(ticket.resume(c), 2).unwrap();
    assert!(s.allowed().is_ok());
    s.note(Offence::MalformedPacket).unwrap();
    assert_eq!(s.allowed(), Err(Error::Invalid));
    assert!(matches!(s.enqueue(1), Err(Error::Invalid)));
    let (h, _) = fresh(&g, Service::Transactions, 3);
    assert!(h.allowed().is_ok());
}

#[test]
fn simultaneous_resume_is_atomic_and_no_double_admission_occurs() {
    let g = Gate::experimental(0).unwrap();
    let (s, t) = fresh(&g, Service::Blocks, 0);
    drop(s);
    let key = t.0.clone();
    let p = g.begin_at(Service::Blocks, 1).unwrap();
    let q = g.begin_at(Service::Blocks, 1).unwrap();
    let pc = p.challenge;
    let qc = q.challenge;
    let a = std::thread::spawn(move || p.finish_at(t.resume(pc), 1));
    let b = std::thread::spawn(move || q.finish_at(Ticket(key).resume(qc), 1));
    let a = a.join().unwrap();
    let b = b.join().unwrap();
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(g.snapshot().unwrap().admitted, 1);
    drop(a);
    drop(b);
    assert_eq!(g.snapshot().unwrap().admitted, 0);
}

#[test]
fn wire_roundtrip_and_cross_service_client_rejection_cleanup() {
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;
    for wrong in [false, true] {
        let gate = Gate::experimental(8).unwrap();
        let h = Hardening::shared(ServiceKind::BlockBodies, HardeningLimits::default()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pending = gate.begin_for(Service::Blocks, &h).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_nonblocking(true).unwrap();
            wire::server(&mut socket, pending)
        });
        let mut socket = TcpStream::connect(addr).unwrap();
        let result = wire::client(
            &mut socket,
            if wrong {
                Service::Transactions
            } else {
                Service::Blocks
            },
            None,
            8,
            100_000,
            Instant::now() + Duration::from_secs(2),
        );
        assert_eq!(result.is_err(), wrong);
        drop(socket);
        let result = worker.join().unwrap();
        assert_eq!(result.is_err(), wrong);
        drop(result);
        assert_eq!(gate.snapshot().unwrap().pending, 0);
        assert_eq!(gate.snapshot().unwrap().admitted, 0);
        assert_eq!(h.counters().active_connections(), 0);
    }
}

#[test]
fn deadline_stream_rejects_partial_input_without_extending_deadline() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    client.write_all(&[1]).unwrap();
    let mut io =
        wire::DeadlineStream::until(&mut server, Instant::now() + Duration::from_millis(30));
    let mut bytes = [0; 2];
    let error = io.read_exact(&mut bytes).unwrap_err();
    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ));
    drop(client);
    drop(server);
}

#[test]
fn poisoned_budget_state_fails_closed_instead_of_reporting_cleanup_pass() {
    let g = Gate::experimental(0).unwrap();
    let other = g.clone();
    let worker = std::thread::spawn(move || {
        let _held = other.state.lock().unwrap();
        panic!("intentional AP1 poison fixture");
    });
    assert!(worker.join().is_err());
    assert!(matches!(g.begin(Service::Blocks), Err(Error::Poisoned)));
    assert!(matches!(g.snapshot(), Err(Error::Poisoned)));
}

#[test]
fn phase3_deferred_queue_shared_bounds_expiry_and_cleanup() {
    let g = Gate::experimental(0).unwrap();
    let mut sessions = Vec::new();
    let mut leases = Vec::new();
    for i in 0..QUEUED {
        let (s, _) = fresh(
            &g,
            if i % 2 == 0 {
                Service::Blocks
            } else {
                Service::Transactions
            },
            0,
        );
        let lease = s.defer(64).unwrap();
        assert!(
            matches!(s.defer(1), Err(Error::Saturated)),
            "one retained delivery per session"
        );
        leases.push(lease);
        sessions.push(s);
    }
    let (extra, _) = fresh(&g, Service::Transactions, 500);
    assert!(
        matches!(extra.defer(1), Err(Error::Saturated)),
        "both transports share the deferred cap"
    );
    assert!(
        matches!(extra.enqueue(1), Err(Error::Saturated)),
        "wire and deferred work share the original eight queue slots"
    );
    extra.allowed().unwrap();
    drop(extra);
    let snap = g.snapshot().unwrap();
    assert_eq!(snap.deferred, QUEUED);
    assert_eq!(snap.bytes, QUEUED * 128);
    assert!(snap.high_bytes <= BYTES);
    drop(leases.remove(0));
    let mut lease = sessions[0].defer(64).unwrap();
    lease.deadline = Instant::now();
    assert!(matches!(lease.start(), Err(Error::Expired)));
    drop(lease);
    for lease in leases.iter_mut().take(WORKERS) {
        lease.start().unwrap();
    }
    assert!(matches!(leases[WORKERS].start(), Err(Error::Saturated)));
    assert_eq!(g.snapshot().unwrap().workers, WORKERS);
    drop(leases);
    drop(sessions);
    let snap = g.snapshot().unwrap();
    assert_eq!(
        (snap.deferred, snap.bytes, snap.workers, snap.admitted),
        (0, 0, 0, 0)
    );
}

#[test]
fn phase3_deferred_memory_saturation_cannot_penalize_healthy_session() {
    let g = Gate::experimental(0).unwrap();
    let (bad, _) = fresh(&g, Service::Blocks, 0);
    let (good, _) = fresh(&g, Service::Transactions, 0);
    assert!(matches!(bad.defer(FRAME + 1), Err(Error::Saturated)));
    let attribution = bad.attribution().unwrap();
    let mut lease = bad.defer(128).unwrap();
    drop(bad);
    for _ in 0..10 {
        attribution.note(Offence::Spam).unwrap();
    }
    assert!(matches!(lease.start(), Err(Error::Banned)));
    good.allowed().unwrap();
    let mut work = good.enqueue(13).unwrap();
    work.start().unwrap();
    drop(work);
    drop(attribution);
    drop(lease);
    drop(good);
    assert_eq!(g.snapshot().unwrap().bytes, 0);
}

#[test]
fn phase3_deferred_and_wire_storage_share_original_memory_ceiling() {
    let g = Gate::experimental(0).unwrap();
    let mut sessions = Vec::new();
    let mut leases = Vec::new();
    for i in 0..4 {
        let (s, _) = fresh(
            &g,
            if i % 2 == 0 {
                Service::Blocks
            } else {
                Service::Transactions
            },
            0,
        );
        leases.push(s.defer(FRAME).unwrap());
        sessions.push(s);
    }
    assert_eq!(g.snapshot().unwrap().bytes, BYTES);
    let (good, _) = fresh(&g, Service::Transactions, 0);
    assert!(matches!(good.enqueue(1), Err(Error::Saturated)));
    assert!(matches!(good.defer(1), Err(Error::Saturated)));
    good.allowed().unwrap();
    drop(leases.remove(0));
    let mut wire = good.enqueue(FRAME).unwrap();
    wire.reserve_response(FRAME).unwrap();
    assert_eq!(g.snapshot().unwrap().bytes, BYTES);
    assert!(matches!(sessions[0].defer(1), Err(Error::Saturated)));
    drop(wire);
    drop(leases);
    drop(sessions);
    drop(good);
    let s = g.snapshot().unwrap();
    assert_eq!((s.bytes, s.deferred, s.queued), (0, 0, 0));
    assert_eq!(s.high_bytes, BYTES);
}
