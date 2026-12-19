//! Bounded anonymous push handoff. No synthetic IP, consensus shortcut or
//! acceptance acknowledgment. Wire buffers are retained only until validation.
use super::*;
use crate::anonymous_admission::{Attribution, Deferred, Session};
use std::collections::VecDeque;
struct Item {
    service: Service,
    claimed: [u8; 32],
    frame: Vec<u8>,
    attribution: Attribution,
    lease: Deferred,
}
#[derive(Default)]
pub(in crate::econ_node) struct DeferredInbox(Mutex<VecDeque<Item>>);
impl DeferredInbox {
    pub(super) fn push(
        &self,
        service: Service,
        session: &Session,
        frame: &[u8],
    ) -> io::Result<Option<Vec<u8>>> {
        use crate::{body_p2p as b, tx_p2p as t};
        let fail = || {
            let _ = session.note(Offence::InvalidOrdering);
            io::Error::other("AP1 push ordering")
        };
        let (announced, delivered, receipt) = match service {
            Service::Blocks if frame.get(..4) == Some(b"VBP1") => {
                match b::decode_message(frame).map_err(|_| io::Error::other("body codec"))? {
                    b::Message::BodyAnnouncement(id) => (
                        Some(id),
                        false,
                        b::encode_message(&b::Message::RequestBodies(vec![id])),
                    ),
                    b::Message::BlockBody { .. } => (None, true, Vec::new()),
                    _ => return Ok(None),
                }
            }
            Service::Transactions => {
                match t::decode_message(frame).map_err(|_| io::Error::other("tx codec"))? {
                    t::Message::Announcement(id) => (
                        Some(id),
                        false,
                        t::encode_message(&t::Message::RequestTx(vec![id])),
                    ),
                    t::Message::Transaction(_) => (None, true, Vec::new()),
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        if let Some(id) = announced {
            session.announce(id).map_err(io::Error::other)?;
            return Ok(Some(receipt));
        }
        if delivered {
            let claimed = session.announced().map_err(|_| fail())?;
            let mut queue = self
                .0
                .try_lock()
                .map_err(|_| io::Error::other("AP1 push queue busy"))?;
            queue.retain(|x| !x.lease.expired());
            if queue.len() >= crate::anonymous_admission::QUEUED {
                return Err(io::Error::other("AP1 push queue full"));
            }
            let lease = session.defer(frame.len()).map_err(io::Error::other)?;
            let attribution = session.attribution().map_err(io::Error::other)?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(frame.len())
                .map_err(io::Error::other)?;
            bytes.extend_from_slice(frame);
            queue.push_back(Item {
                service,
                claimed,
                frame: bytes,
                attribution,
                lease,
            });
            let receipt = match service {
                Service::Blocks => b::encode_message(&b::Message::InventoryBodies(vec![claimed])),
                Service::Transactions => t::encode_message(&t::Message::InventoryTx(vec![claimed])),
            };
            return Ok(Some(receipt));
        }
        Ok(None)
    }
    fn next(&self, service: Service) -> io::Result<Option<Item>> {
        let mut queue = match self.0.try_lock() {
            Ok(q) => q,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("AP1 push queue poisoned"));
            }
        };
        queue.retain(|x| !x.lease.expired());
        let Some(pos) = queue.iter().position(|x| x.service == service) else {
            return Ok(None);
        };
        match queue[pos].lease.start() {
            Ok(()) => Ok(queue.remove(pos)),
            Err(crate::anonymous_admission::Error::Saturated) => Ok(None),
            Err(
                crate::anonymous_admission::Error::Banned
                | crate::anonymous_admission::Error::Expired
                | crate::anonymous_admission::Error::Invalid,
            ) => {
                queue.remove(pos);
                Ok(None)
            }
            Err(e) => {
                queue.remove(pos);
                Err(io::Error::other(e))
            }
        }
    }
}
impl Node {
    pub(in crate::econ_node) fn admit_ap1_deferred(
        &mut self,
        service: Service,
    ) -> Result<usize, NodeError> {
        use crate::block_body::{BlockBody, Transaction};
        use crate::block_validation::header_pow_hash;
        use crate::econ_chain::{ChainIntegrationError, HeaderBodyStatus};
        use crate::{body_p2p as b, tx_p2p as t};
        let Some(inbox) = self.ap1_deferred.clone() else {
            return Ok(0);
        };
        let mut accepted = 0;
        // Match the existing node-thread validation cadence, never drain forever.
        let cap = match service {
            Service::Blocks => PUSHED_BLOCKS_PER_ROUND,
            Service::Transactions => PUSH_ADMIT_PER_ROUND,
        };
        for _ in 0..cap {
            let Some(item) = inbox.next(service).map_err(|_| NodeError::Unavailable)? else {
                break;
            };
            match service {
                Service::Transactions => {
                    let t::Message::Transaction(bytes) =
                        t::decode_message(&item.frame).map_err(|_| NodeError::Unavailable)?
                    else {
                        continue;
                    };
                    let tx = match Transaction::deserialize(&bytes) {
                        Ok(t) => t,
                        Err(_) => {
                            let _ = item.attribution.note(Offence::MalformedPacket);
                            continue;
                        }
                    };
                    if tx.txid() != item.claimed {
                        let _ = item.attribution.note(Offence::InvalidOrdering);
                        continue;
                    }
                    if self.relay_state.is_recently_rejected(&item.claimed)
                        || self.relay_state.is_variant_rejected(&tx.wtxid())
                    {
                        continue;
                    }
                    let mut pool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
                    match self.relay_state.deliver(&mut pool, tx) {
                        RelayOutcome::Accepted { .. } => accepted += 1,
                        RelayOutcome::Rejected { reason, .. } if push::scorable(&reason) => {
                            let _ = item.attribution.note(Offence::Spam);
                        }
                        _ => {}
                    }
                }
                Service::Blocks => {
                    let b::Message::BlockBody { header, body } =
                        b::decode_message(&item.frame).map_err(|_| NodeError::Unavailable)?
                    else {
                        continue;
                    };
                    let (magic, pow) = {
                        let c = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
                        (c.network_magic(), c.pow_params())
                    };
                    let actual = header_pow_hash(magic, &header, &pow);
                    if actual != item.claimed {
                        let _ = item.attribution.note(Offence::InvalidOrdering);
                        continue;
                    }
                    let body = match BlockBody::deserialize(&body) {
                        Ok(b) => b,
                        Err(_) => {
                            let _ = item.attribution.note(Offence::MalformedPacket);
                            continue;
                        }
                    };
                    let mut c = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
                    if matches!(c.block_status(&actual), Some(s) if s != HeaderBodyStatus::HeaderOnly)
                    {
                        continue;
                    }
                    let result = match c.add_header(&header) {
                        Ok(_) | Err(ChainIntegrationError::DuplicateHeader { .. }) => {
                            c.add_body(actual, body).map(|_| ())
                        }
                        Err(e) => Err(e),
                    };
                    drop(c);
                    match result {
                        Ok(()) => accepted += 1,
                        Err(e) if push::block_scorable(&e) => {
                            let _ = item.attribution.note(Offence::MalformedPacket);
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        Ok(accepted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anonymous_admission::{Gate, Proof};
    #[test]
    fn phase3_banned_deferred_delivery_is_not_a_node_error_or_collective_penalty() {
        use crate::tx_p2p::{Message, encode_message};
        let gate = Gate::experimental(0).unwrap();
        let inbox = DeferredInbox::default();
        let (bad, _) = gate
            .begin(Service::Transactions)
            .unwrap()
            .finish(Proof::Work(0))
            .unwrap();
        let (good, _) = gate
            .begin(Service::Transactions)
            .unwrap()
            .finish(Proof::Work(0))
            .unwrap();
        for (n, s) in [&bad, &good].into_iter().enumerate() {
            inbox
                .push(
                    Service::Transactions,
                    s,
                    &encode_message(&Message::Announcement([n as u8; 32])),
                )
                .unwrap();
            inbox
                .push(
                    Service::Transactions,
                    s,
                    &encode_message(&Message::Transaction(vec![0])),
                )
                .unwrap();
        }
        for _ in 0..10 {
            bad.note(Offence::Spam).unwrap();
        }
        assert!(inbox.next(Service::Transactions).unwrap().is_none());
        let item = inbox
            .next(Service::Transactions)
            .unwrap()
            .expect("healthy delivery survives banned predecessor");
        assert_eq!(item.claimed, [1; 32]);
        good.allowed().unwrap();
        drop(item);
        drop(inbox);
        drop(bad);
        drop(good);
        let s = gate.snapshot().unwrap();
        assert_eq!((s.bytes, s.deferred, s.workers), (0, 0, 0));
    }
}
