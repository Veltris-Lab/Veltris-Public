// H-7: side-branch retention is bounded by a local resource policy.
// Included from econ_chain_tests.rs, so the test helpers above are in scope.

mod h7 {
    use super::*;
    use crate::block_body::TxInput;

    /// A coinbase-only body whose identity varies with `salt`.
    fn salted_body(height: u64, salt: u64) -> BlockBody {
        let mut tag = [0u8; 24];
        tag[..8].copy_from_slice(&salt.to_le_bytes());
        // Never equal to a `coinbase_body`, so never a copy of an active block.
        tag[8] = 0xA7;
        BlockBody {
            transactions: vec![Transaction::new_coinbase(
                height,
                tag,
                vec![TxOutput {
                    amount: block_subsidy(height),
                    output_type: 0,
                    pkh: [0xC0; 32],
                }],
            )],
        }
    }

    /// A structurally canonical body of about `bytes` whose filler spends
    /// nothing that exists: valid to store, invalid to apply.
    fn filler_body(height: u64, salt: u64, bytes: usize) -> BlockBody {
        let mut body = salted_body(height, salt);
        let per_tx = 4 + 4 + 136 + 4 + 41 + 8;
        let mut size = body.serialize().len();
        let mut i = 0u64;
        while size + per_tx <= bytes {
            let mut prev = [0u8; 32];
            prev[..8].copy_from_slice(&i.to_le_bytes());
            prev[8..16].copy_from_slice(&salt.to_le_bytes());
            body.transactions.push(Transaction {
                version: 1,
                inputs: vec![TxInput {
                    prev_txid: prev,
                    prev_index: 0,
                    pubkey: [7; 32],
                    signature: [9; 64],
                    sequence: 0,
                }],
                outputs: vec![TxOutput {
                    amount: 1,
                    output_type: 0,
                    pkh: [3; 32],
                }],
                locktime: 0,
            });
            size += per_tx;
            i += 1;
        }
        body
    }

    /// A child of `base`'s tip committing `body`, without extending `base`.
    fn child(base: &Miner, body: &BlockBody) -> (Vec<u8>, HeaderId) {
        let mut m = base.clone();
        let h = m.headers.last().unwrap().height + 1;
        m.next_with_body_at(body, T0 + 600 * h)
    }

    /// A chain with `n` active blocks, and the miner that built it.
    fn active(tag: &str, n: u64) -> (EconomicChain, Miner, PathBuf) {
        let dir = tmp(tag);
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        let mut m = Miner::new();
        for _ in 0..n {
            let (h, b, _) = m.next(1);
            chain.connect_block(&h, b).unwrap();
        }
        assert_eq!(chain.economic_tip().height, n);
        (chain, m, dir)
    }

    /// `m` cut back to the block at `height`.
    fn at(m: &Miner, height: usize) -> Miner {
        let mut b = m.clone();
        b.headers.truncate(height + 1);
        b.hashes.truncate(height + 1);
        b
    }

    fn limits(headers: usize, body_cost: u64) -> SideLimits {
        SideLimits { headers, body_cost }
    }

    fn ok(chain: &EconomicChain) {
        chain.check_side_accounting().unwrap();
    }

    /// Every committed block is present and the economic tip is where it was.
    fn active_intact(chain: &EconomicChain, m: &Miner, height: u64) {
        assert_eq!(chain.economic_tip().height, height);
        assert_eq!(chain.economic_tip().hash, m.hashes[height as usize]);
        for (i, h) in m.hashes.iter().enumerate().take(height as usize + 1) {
            assert_eq!(chain.frozen.hash_at(i as u64), Some(*h));
            assert_eq!(chain.block_status(h), Some(HeaderBodyStatus::Active));
        }
    }

    fn side_ids(chain: &EconomicChain) -> std::collections::BTreeSet<HeaderId> {
        chain.graph.values().filter(|n| n.side).map(|n| n.hash).collect()
    }

    #[test]
    fn h7_defaults_are_finite_and_in_force() {
        let (chain, _m, dir) = active("h7_defaults", 1);
        assert_eq!(chain.side_limits(), limits(MAX_SIDE_HEADERS, MAX_SIDE_BODY_COST));
        assert_eq!(chain.side_header_count(), 0);
        assert_eq!(chain.side_body_usage(), (0, 0));
        // The largest body a block can carry is far below the body budget, so
        // one body can never wrap or saturate the accounting by itself.
        let max = filler_body(1, 0, crate::block_body::MAX_BLOCK_BODY_BYTES);
        assert!(max.serialize().len() <= crate::block_body::MAX_BLOCK_BODY_BYTES);
        let cost = body_cost(&max);
        assert!(cost > max.serialize().len() as u64, "an upper bound on the heap");
        assert!(cost * 32 < MAX_SIDE_BODY_COST);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_many_siblings_stay_within_the_header_budget_and_replays_change_nothing() {
        let (mut chain, m, dir) = active("h7_siblings", 6);
        chain.set_side_limits(limits(16, MAX_SIDE_BODY_COST));
        let base = at(&m, 2);
        let mut sent = Vec::new();
        for i in 0..120u64 {
            let (h, _) = child(&base, &salted_body(3, 1000 + i));
            chain.add_header(&h).unwrap();
            sent.push(h);
            assert!(chain.side_header_count() <= 16);
        }
        assert_eq!(chain.side_header_count(), 16);
        assert_eq!(chain.graph.len(), 7 + 16);
        active_intact(&chain, &m, 6);
        ok(&chain);
        // Replays: retained ones are duplicates, evicted ones are judged again
        // and accepted again — and nothing grows.
        let kept = side_ids(&chain);
        for _ in 0..3 {
            for h in &sent {
                match chain.add_header(h) {
                    Ok(_) | Err(ChainIntegrationError::DuplicateHeader { .. }) => {}
                    Err(e) => panic!("a valid header is never refused: {e:?}"),
                }
            }
            assert_eq!(chain.side_header_count(), 16);
            assert_eq!(side_ids(&chain), kept, "the same sixteen win every time");
            ok(&chain);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_a_deep_losing_branch_is_cut_back_from_its_tip() {
        let (mut chain, m, dir) = active("h7_deep", 40);
        chain.set_side_limits(limits(8, MAX_SIDE_BODY_COST));
        let mut b = at(&m, 0);
        let mut branch = Vec::new();
        for i in 0..30u64 {
            let h = b.headers.last().unwrap().height + 1;
            let (ser, id) = b.next_with_body_at(&salted_body(h, 7_000 + i), T0 + 600 * h);
            // Once the budget is full the new tip is the lowest-ranked leaf and
            // is not retained, so its child arrives with an unknown parent.
            match chain.add_header(&ser) {
                Ok(_) | Err(ChainIntegrationError::UnknownParent { .. }) => {}
                Err(e) => panic!("{e:?}"),
            }
            branch.push((ser, id));
            assert!(chain.side_header_count() <= 8);
        }
        // Leaves go first, so what remains is the branch's own base: never a
        // node without its parent.
        let expected: std::collections::BTreeSet<HeaderId> =
            branch.iter().take(8).map(|(_, id)| *id).collect();
        assert_eq!(side_ids(&chain), expected);
        active_intact(&chain, &m, 40);
        ok(&chain);
        // Replaying the whole branch: its upper part is judged again and cut
        // again; nothing accumulates.
        for (ser, _) in &branch {
            let _ = chain.add_header(ser);
        }
        assert_eq!(side_ids(&chain), expected);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_large_side_bodies_stay_within_the_byte_budget_and_replays_change_nothing() {
        let (mut chain, m, dir) = active("h7_bodies", 6);
        let base = at(&m, 2);
        let bodies: Vec<BlockBody> = (0..10u64).map(|i| filler_body(3, 50 + i, 60_000)).collect();
        let cost = body_cost(&bodies[0]);
        assert!(bodies.iter().all(|b| body_cost(b) == cost));
        chain.set_side_limits(limits(64, 3 * cost));
        let mut ids = Vec::new();
        for b in &bodies {
            let (h, id) = child(&base, b);
            chain.add_header(&h).unwrap();
            assert_eq!(chain.add_body(id, b.clone()).unwrap(), ConnectOutcome::SideBranch);
            ids.push(id);
            assert!(chain.side_body_usage().1 <= 3 * cost);
        }
        assert_eq!(chain.side_body_usage(), (3, 3 * cost));
        assert_eq!(chain.side_header_count(), 10, "headers outlive their bodies");
        // A dropped body leaves its header waiting on a body, not invalid.
        for id in &ids {
            assert!(matches!(
                chain.block_status(id),
                Some(HeaderBodyStatus::HeaderOnly | HeaderBodyStatus::BodyAvailable)
            ));
        }
        let kept: Vec<HeaderId> = ids
            .iter()
            .copied()
            .filter(|id| chain.block_status(id) == Some(HeaderBodyStatus::BodyAvailable))
            .collect();
        // Replays of every body: accepted, and still within budget.
        for _ in 0..2 {
            for (id, b) in ids.iter().zip(&bodies) {
                chain.add_body(*id, b.clone()).unwrap();
            }
            assert_eq!(chain.side_body_usage(), (3, 3 * cost));
            ok(&chain);
        }
        let again: Vec<HeaderId> = ids
            .iter()
            .copied()
            .filter(|id| chain.block_status(id) == Some(HeaderBodyStatus::BodyAvailable))
            .collect();
        assert_eq!(kept, again, "the same three win every time");
        active_intact(&chain, &m, 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_body_budget_boundaries_and_arithmetic() {
        let (mut chain, m, dir) = active("h7_arith", 4);
        let base = at(&m, 1);
        let big = filler_body(2, 1, crate::block_body::MAX_BLOCK_BODY_BYTES);
        let cost = body_cost(&big);
        let add = |chain: &mut EconomicChain, salt: u64| {
            let b = filler_body(2, salt, crate::block_body::MAX_BLOCK_BODY_BYTES);
            assert_eq!(body_cost(&b), cost);
            let (h, id) = child(&base, &b);
            chain.add_header(&h).unwrap();
            chain.add_body(id, b).unwrap();
        };
        // Exactly two bodies' worth holds two; one unit less holds one.
        chain.set_side_limits(limits(64, 2 * cost));
        for s in 0..3 {
            add(&mut chain, s);
        }
        assert_eq!(chain.side_body_usage(), (2, 2 * cost));
        chain.set_side_limits(limits(64, 2 * cost - 1));
        assert_eq!(chain.side_body_usage(), (1, cost));
        // A budget smaller than one body holds none, and nothing underflows.
        chain.set_side_limits(limits(64, cost - 1));
        assert_eq!(chain.side_body_usage(), (0, 0));
        ok(&chain);
        // The largest budget cannot overflow the running total.
        chain.set_side_limits(limits(64, u64::MAX));
        for s in 3..6 {
            add(&mut chain, s);
        }
        // The three dropped earlier are not back (not re-sent); the three new
        // ones are all kept.
        assert_eq!(chain.side_body_usage(), (3, 3 * cost));
        ok(&chain);
        // A header budget of zero retains no side header at all.
        chain.set_side_limits(limits(0, u64::MAX));
        assert_eq!(chain.side_header_count(), 0);
        assert_eq!(chain.side_body_usage(), (0, 0));
        active_intact(&chain, &m, 4);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_a_low_work_flood_never_displaces_the_strongest_competing_branch() {
        let (mut chain, m, dir) = active("h7_best", 8);
        chain.set_side_limits(limits(10, MAX_SIDE_BODY_COST));
        // A competing branch off height 3, four blocks long: the strongest side
        // state (tip work just below the active tip).
        let mut c = at(&m, 3);
        let mut competing = Vec::new();
        for _ in 0..4 {
            let h = c.headers.last().unwrap().height + 1;
            let (ser, id) = c.next_with_body_at(&salted_body(h, 88), T0 + 600 * h + 5);
            chain.add_header(&ser).unwrap();
            competing.push(id);
        }
        // A flood of lower-work siblings off height 1.
        let low = at(&m, 1);
        for i in 0..80u64 {
            let (h, _) = child(&low, &salted_body(2, 500 + i));
            chain.add_header(&h).unwrap();
        }
        assert_eq!(chain.side_header_count(), 10);
        for id in &competing {
            assert!(chain.graph.contains_key(id), "the strongest branch is intact");
        }
        // The flood is still applied to everything else.
        assert_eq!(
            side_ids(&chain).difference(&competing.iter().copied().collect()).count(),
            6
        );
        active_intact(&chain, &m, 8);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_a_heavier_branch_still_assembles_and_reorganizes_under_a_flood() {
        let (mut chain, m, dir) = active("h7_heavier", 5);
        let small = body_cost(&salted_body(1, 0));
        chain.set_side_limits(limits(8, 6 * small));
        // Fill both budgets with low-work state first.
        let low = at(&m, 1);
        for i in 0..20u64 {
            let b = salted_body(2, 900 + i);
            let (h, id) = child(&low, &b);
            chain.add_header(&h).unwrap();
            let _ = chain.add_body(id, b);
        }
        assert_eq!(chain.side_header_count(), 8);
        // A heavier branch off height 2: five blocks, tip at height 7.
        let mut c = at(&m, 2);
        let mut reorganized = false;
        for _ in 0..5 {
            let h = c.headers.last().unwrap().height + 1;
            let b = salted_body(h, 77);
            let (ser, id) = c.next_with_body_at(&b, T0 + 600 * h + 3);
            reorganized |= matches!(
                chain.connect_block(&ser, b).unwrap(),
                ConnectOutcome::Reorganized { .. }
            );
            assert!(chain.graph.contains_key(&id));
            ok(&chain);
        }
        assert!(reorganized);
        assert_eq!(chain.economic_tip().hash, c.tip_hash());
        assert_eq!(chain.economic_tip().height, 7);
        chain.verify_replay().unwrap();
        // The old active blocks above the fork are side state now, and counted.
        assert!(chain.side_header_count() <= 8);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_a_short_honest_fork_is_kept_and_can_win() {
        let (mut chain, m, dir) = active("h7_short", 5);
        chain.set_side_limits(limits(4, MAX_SIDE_BODY_COST));
        // A rival for the tip, with its body.
        let mut rival = at(&m, 4);
        let h = 5;
        let b = salted_body(h, 31);
        let (ser, rid) = rival.next_with_body_at(&b, T0 + 600 * h + 9);
        assert_eq!(chain.connect_block(&ser, b).unwrap(), ConnectOutcome::SideBranch);
        // A low-work flood.
        let low = at(&m, 0);
        for i in 0..40u64 {
            let (s, _) = child(&low, &salted_body(1, 300 + i));
            chain.add_header(&s).unwrap();
        }
        assert_eq!(chain.block_status(&rid), Some(HeaderBodyStatus::BodyAvailable));
        // The rival's child makes it heavier: it wins.
        let b6 = salted_body(6, 31);
        let (ser6, _) = rival.next_with_body_at(&b6, T0 + 600 * 6 + 9);
        assert!(matches!(
            chain.connect_block(&ser6, b6).unwrap(),
            ConnectOutcome::Reorganized { .. }
        ));
        assert_eq!(chain.economic_tip().hash, rival.tip_hash());
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_eviction_depends_on_the_graph_not_on_arrival_order() {
        let base_chain = |tag: &str| active(tag, 4);
        let (_, m, d0) = base_chain("h7_det0");
        let _ = std::fs::remove_dir_all(&d0);
        let base = at(&m, 1);
        let mut headers: Vec<(Vec<u8>, HeaderId)> =
            (0..40u64).map(|i| child(&base, &salted_body(2, 60 + i))).collect();
        // Equal work: the smallest identities go first, the largest stay.
        let mut ids: Vec<HeaderId> = headers.iter().map(|(_, id)| *id).collect();
        ids.sort_unstable();
        let expected: std::collections::BTreeSet<HeaderId> =
            ids[ids.len() - 12..].iter().copied().collect();
        let mut results = Vec::new();
        for (k, order) in ["forward", "reverse", "interleaved"].iter().enumerate() {
            match k {
                1 => headers.reverse(),
                2 => headers.sort_by_key(|(_, id)| id[31]),
                _ => {}
            }
            let (mut chain, _m, dir) = base_chain(&format!("h7_det_{order}"));
            chain.set_side_limits(limits(12, MAX_SIDE_BODY_COST));
            for (h, _) in &headers {
                chain.add_header(h).unwrap();
            }
            ok(&chain);
            results.push(side_ids(&chain));
            let _ = std::fs::remove_dir_all(&dir);
        }
        for r in &results {
            assert_eq!(r, &expected);
        }
    }

    #[test]
    fn h7_eviction_leaves_no_dangling_node_child_or_index_entry() {
        let (mut chain, m, dir) = active("h7_subtree", 12);
        // A tree of side state: a branch off genesis with siblings at each level.
        let mut b = at(&m, 0);
        for level in 0..6u64 {
            let h = b.headers.last().unwrap().height + 1;
            for s in 0..3u64 {
                let (ser, _) = child(&b, &salted_body(h, 100 * level + s));
                chain.add_header(&ser).unwrap();
            }
            let (ser, _) = b.next_with_body_at(&salted_body(h, 999), T0 + 600 * h);
            chain.add_header(&ser).unwrap();
        }
        ok(&chain);
        for cap in [20, 9, 4, 1, 0] {
            chain.set_side_limits(limits(cap, MAX_SIDE_BODY_COST));
            assert_eq!(chain.side_header_count(), cap.min(24));
            ok(&chain);
        }
        assert_eq!(chain.graph.len(), 13);
        assert_eq!(chain.known_headers.len(), 13);
        active_intact(&chain, &m, 12);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_dropping_and_restoring_a_side_body_keeps_completeness_exact() {
        let (mut chain, m, dir) = active("h7_complete", 8);
        let mut b = at(&m, 0);
        let mut branch = Vec::new();
        for _ in 0..4 {
            let h = b.headers.last().unwrap().height + 1;
            let body = salted_body(h, 4242);
            let (ser, id) = b.next_with_body_at(&body, T0 + 600 * h + 1);
            chain.connect_block(&ser, body.clone()).unwrap();
            branch.push((id, body));
        }
        let tip = branch[3].0;
        assert!(chain.graph[&tip].complete);
        let one = body_cost(&branch[0].1);
        // Room for three: the lowest-work body (the branch's base) goes, and the
        // whole branch above it is incomplete.
        chain.set_side_limits(limits(64, 3 * one));
        assert_eq!(chain.block_status(&branch[0].0), Some(HeaderBodyStatus::HeaderOnly));
        for (id, _) in &branch {
            assert!(!chain.graph[id].complete);
        }
        ok(&chain);
        // Re-supplied, with room again: complete again.
        chain.set_side_limits(limits(64, 4 * one));
        assert_eq!(
            chain.add_body(branch[0].0, branch[0].1.clone()).unwrap(),
            ConnectOutcome::SideBranch
        );
        for (id, _) in &branch {
            assert!(chain.graph[id].complete);
        }
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_hash_counts_hold_under_eviction_and_a_dropped_header_is_judged_again() {
        let (mut chain, m, dir) = active("h7_hashes", 4);
        chain.set_side_limits(limits(2, MAX_SIDE_BODY_COST));
        let base = at(&m, 1);
        let hs: Vec<(Vec<u8>, HeaderId)> =
            (0..6u64).map(|i| child(&base, &salted_body(2, 10 + i))).collect();
        for (h, _) in &hs {
            pow_count::take();
            chain.add_header(h).unwrap();
            assert_eq!(pow_count::take(), 1, "a new valid header: one hash");
        }
        for (h, id) in &hs {
            pow_count::take();
            let r = chain.add_header(h);
            if chain.side_ids_contains(id) && r.is_err() {
                assert_eq!(pow_count::take(), 0, "a retained duplicate: none");
            } else {
                // Dropped earlier, so new again: judged once, accepted — never
                // treated as invalid.
                assert!(r.is_ok());
                assert_eq!(pow_count::take(), 1);
            }
        }
        // Unknown parent and malformed input still cost nothing.
        let mut orphan = CanonicalHeader::deserialize(&hs[0].0).unwrap();
        orphan.prev_hash = [0xAB; 32];
        pow_count::take();
        assert!(chain.add_header(&orphan.serialize()).is_err());
        assert!(chain.add_header(&[1u8; 7]).is_err());
        assert_eq!(pow_count::take(), 0);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_flood_work_is_linear_not_quadratic() {
        let (mut chain, m, dir) = active("h7_linear", 4);
        chain.set_side_limits(limits(32, MAX_SIDE_BODY_COST));
        let base = at(&m, 1);
        let hs: Vec<Vec<u8>> = (0..400u64)
            .map(|i| child(&base, &salted_body(2, 20_000 + i)).0)
            .collect();
        crate::econ_chain::ops::take();
        for h in &hs {
            chain.add_header(h).unwrap();
        }
        let (walk, _) = crate::econ_chain::ops::take();
        assert!(walk <= 2 * hs.len() as u64, "{walk} completeness steps for {}", hs.len());
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_a_failed_reorg_persists_none_of_its_candidate_bodies() {
        let (mut chain, m, dir) = active("h7_failed_reorg", 3);
        let bodies_file = dir.join("test").join(BODIES_FILE);
        let persisted = chain.persisted_body_count();
        let size = std::fs::metadata(&bodies_file).unwrap().len();
        // Heavier than the active chain, complete, and invalid from height 2.
        let mut b = at(&m, 0);
        let mut failed = false;
        for h in 1..=5u64 {
            let body = if h == 1 {
                salted_body(1, 9)
            } else {
                filler_body(h, 70 + h, 20_000)
            };
            let (ser, id) = b.next_with_body_at(&body, T0 + 600 * h + 7);
            chain.add_header(&ser).unwrap();
            match chain.add_body(id, body) {
                Err(ChainIntegrationError::ReorgFailure(_)) => failed = true,
                Ok(_) => {}
                Err(e) => panic!("{e:?}"),
            }
        }
        assert!(failed, "the reorg was attempted and failed");
        active_intact(&chain, &m, 3);
        assert_eq!(chain.persisted_body_count(), persisted);
        assert_eq!(std::fs::metadata(&bodies_file).unwrap().len(), size);
        assert_eq!(
            chain.block_status(&b.hashes[2]),
            Some(HeaderBodyStatus::InvalidBody)
        );
        ok(&chain);
        drop(chain);
        let reopened = EconomicChain::open(config(), &dir).unwrap();
        assert_eq!(reopened.persisted_body_count(), persisted);
        assert_eq!(std::fs::metadata(&bodies_file).unwrap().len(), size);
        assert_eq!(reopened.economic_tip().hash, m.hashes[3]);
        ok(&reopened);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_an_invalid_branch_ranks_below_every_valid_one() {
        let (mut chain, m, dir) = active("h7_invalid_rank", 3);
        // The failed-reorg branch from above: heavier, but invalid from height 2.
        let mut b = at(&m, 0);
        for h in 1..=5u64 {
            let body = if h == 1 {
                salted_body(1, 9)
            } else {
                filler_body(h, 70 + h, 2_000)
            };
            let (ser, id) = b.next_with_body_at(&body, T0 + 600 * h + 7);
            chain.add_header(&ser).unwrap();
            let _ = chain.add_body(id, body);
        }
        ok(&chain);
        // Lower-work but valid side headers displace the invalid part first.
        chain.set_side_limits(limits(4, MAX_SIDE_BODY_COST));
        let low = at(&m, 0);
        for i in 0..3u64 {
            let (s, _) = child(&low, &salted_body(1, 400 + i));
            chain.add_header(&s).unwrap();
        }
        // Heights 2..5 of the invalid branch go; its valid block 1 and the three
        // valid siblings stay.
        assert_eq!(chain.side_header_count(), 4);
        assert!(chain.graph.contains_key(&b.hashes[1]));
        for h in 2..=5 {
            assert!(!chain.graph.contains_key(&b.hashes[h]));
        }
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h7_restart_starts_with_no_side_state_and_the_policy_still_holds() {
        let (mut chain, m, dir) = active("h7_restart", 5);
        let base = at(&m, 2);
        for i in 0..30u64 {
            let b = salted_body(3, 70_000 + i);
            let (h, id) = child(&base, &b);
            chain.add_header(&h).unwrap();
            chain.add_body(id, b).unwrap();
        }
        let persisted = chain.persisted_body_count();
        drop(chain);
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        assert_eq!(chain.side_header_count(), 0);
        assert_eq!(chain.side_body_usage(), (0, 0));
        assert_eq!(chain.persisted_body_count(), persisted, "side bodies never hit disk");
        active_intact(&chain, &m, 5);
        ok(&chain);
        chain.set_side_limits(limits(5, MAX_SIDE_BODY_COST));
        for i in 0..30u64 {
            let (h, _) = child(&base, &salted_body(3, 70_000 + i));
            chain.add_header(&h).unwrap();
        }
        assert_eq!(chain.side_header_count(), 5);
        ok(&chain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    impl EconomicChain {
        fn side_ids_contains(&self, id: &HeaderId) -> bool {
            self.graph.get(id).is_some_and(|n| n.side)
        }
    }
}
