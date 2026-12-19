//! Explicit experimental local start only. No CLI/config default enables AP-1.
use super::*;
use crate::anonymous_admission::{
    Service,
    runtime::{LocalRuntime, Responder},
};
use std::io;
mod deferred;
pub(super) use deferred::DeferredInbox;
impl Node {
    /// Same-process credential custody: no secret file, CLI argument, account,
    /// signing wallet or credential disclosure to public clients.
    pub fn start_ap1_local_ingress(
        &mut self,
        front: [SocketAddr; 2],
        backend: [SocketAddr; 2],
        identity: Arc<crate::anonymous_admission::connector::Identity>,
        difficulty: u8,
    ) -> io::Result<[SocketAddr; 2]> {
        if self.ap1_ingress.is_some() {
            return Err(io::Error::other("AP1 ingress already running"));
        }
        let addrs = self.start_ap1_local(backend, identity.public(), difficulty)?;
        match crate::anonymous_admission::ingress::LocalIngress::bind(front, addrs, identity) {
            Ok(ingress) => {
                let addrs = ingress.addrs();
                self.ap1_ingress = Some(ingress);
                Ok(addrs)
            }
            Err(e) => {
                if let Some(mut runtime) = self.ap1.take() {
                    let report = runtime.shutdown();
                    if !report.cleanup_pass {
                        return Err(io::Error::other("AP1 startup rollback cleanup failed"));
                    }
                }
                Err(e)
            }
        }
    }
    pub fn start_ap1_local(
        &mut self,
        bind: [SocketAddr; 2],
        connector_public: [u8; 32],
        difficulty: u8,
    ) -> io::Result<[SocketAddr; 2]> {
        if self.ap1.is_some() {
            return Err(io::Error::other("AP1 already running"));
        }
        let block = self
            .hardening
            .iter()
            .find(|h| h.service() == ServiceKind::BlockBodies)
            .cloned()
            .ok_or_else(|| io::Error::other("start hardened block service first"))?;
        let tx = self
            .hardening
            .iter()
            .find(|h| h.service() == ServiceKind::TxRelay)
            .cloned()
            .ok_or_else(|| io::Error::other("start hardened transaction service first"))?;
        let deferred = Arc::new(DeferredInbox::default());
        let inbox = deferred.clone();
        let chain = self.chain.clone();
        let mempool = self.mempool.clone();
        let respond: Responder = Arc::new(move |service, session, frame| {
            if &frame[..4] == b"VAP1" {
                use crate::anonymous_admission::paging::{self, Message};
                let Message::Request {
                    service: requested,
                    cursor,
                } = paging::decode(frame)?
                else {
                    return Err(io::Error::other("AP1 page request expected"));
                };
                if requested != service {
                    return Err(io::Error::other("AP1 page service mismatch"));
                }
                let (ids, next, done) = match service {
                    Service::Blocks => {
                        let c = chain
                            .try_lock()
                            .map_err(|_| io::Error::other("chain temporarily busy"))?;
                        let tip = c.header_tip().height;
                        let first = match cursor {
                            None => 0,
                            Some(hash) => c
                                .header_by_hash(&hash)
                                .filter(|h| c.frozen_chain().hash_at(h.height) == Some(hash))
                                .ok_or_else(|| io::Error::other("stale inventory cursor; restart"))?
                                .height
                                .saturating_add(1),
                        };
                        let last = first.saturating_add(paging::PAGE as u64 - 1).min(tip);
                        let ids = (first..=last)
                            .filter_map(|h| c.frozen_chain().hash_at(h))
                            .filter(|h| c.has_persisted_body(h))
                            .collect();
                        let done = last >= tip;
                        (
                            ids,
                            if done {
                                None
                            } else {
                                c.frozen_chain().hash_at(last)
                            },
                            done,
                        )
                    }
                    Service::Transactions => {
                        let pool = mempool
                            .try_lock()
                            .map_err(|_| io::Error::other("mempool temporarily busy"))?;
                        let ids = pool.ap1_inventory(cursor);
                        let done = ids.len() < paging::PAGE;
                        let next = if done { None } else { ids.last().copied() };
                        (ids, next, done)
                    }
                };
                return paging::encode(&Message::Response {
                    service,
                    next,
                    done,
                    ids,
                });
            }
            if let Some(reply) = inbox.push(service, session, frame)? {
                return Ok(reply);
            }
            match service {
                Service::Blocks => {
                    let c = chain
                        .try_lock()
                        .map_err(|_| io::Error::other("chain temporarily busy"))?;
                    match &frame[..4] {
                        b"VFP1" => {
                            use crate::frozen_p2p::{
                                Message, RejectCode, decode_message, encode_message, respond,
                            };
                            let request = decode_message(frame)
                                .map_err(|_| io::Error::other("header codec"))?;
                            let identity = FrozenIdentity::for_chain(c.frozen_chain());
                            let reply = match &request {
                                Message::GetHeaders { max, locator } => {
                                    let start = locator.iter().find_map(|hash| {
                                        c.header_by_hash(hash)
                                            .filter(|h| {
                                                c.frozen_chain().hash_at(h.height) == Some(*hash)
                                            })
                                            .map(|h| h.height)
                                    });
                                    match start {
                                        Some(h) => Message::Headers(
                                            ((h + 1)..=c.header_tip().height)
                                                .take((*max as usize).min(128))
                                                .filter_map(|height| {
                                                    c.frozen_chain()
                                                        .header_at(height)
                                                        .map(|h| h.serialize())
                                                })
                                                .collect(),
                                        ),
                                        None => Message::Reject {
                                            code: RejectCode::UnknownChain,
                                            reason: "no common ancestor".into(),
                                        },
                                    }
                                }
                                _ => respond(c.frozen_chain(), &identity, &request),
                            };
                            Ok(encode_message(&reply))
                        }
                        b"VBP1" => {
                            use crate::body_p2p::{
                                Message, decode_message, encode_message, respond,
                            };
                            let request = decode_message(frame)
                                .map_err(|_| io::Error::other("body codec"))?;
                            let reply = if let Message::InventoryBodies(ref cursor) = request {
                                if cursor.len() > 1 {
                                    return Err(io::Error::other("AP1 inventory cursor limit"));
                                }
                                let tip = c.header_tip().height;
                                let first = match cursor.first() {
                                    None => 0,
                                    Some(hash) => c
                                        .header_by_hash(hash)
                                        .filter(|h| {
                                            c.frozen_chain().hash_at(h.height) == Some(*hash)
                                        })
                                        .ok_or_else(|| {
                                            io::Error::other("stale body cursor; restart inventory")
                                        })?
                                        .height
                                        .saturating_add(1),
                                };
                                Message::InventoryBodies(
                                    (first..=tip)
                                        .take(128)
                                        .filter_map(|height| c.frozen_chain().hash_at(height))
                                        .filter(|hash| c.has_persisted_body(hash))
                                        .collect(),
                                )
                            } else {
                                respond(&*c, &request)
                            };
                            Ok(encode_message(&reply))
                        }
                        _ => Err(io::Error::other("wrong block frame family")),
                    }
                }
                Service::Transactions => {
                    use crate::tx_p2p::{Message, decode_message, encode_message, respond};
                    let pool = mempool
                        .try_lock()
                        .map_err(|_| io::Error::other("mempool temporarily busy"))?;
                    let request =
                        decode_message(frame).map_err(|_| io::Error::other("transaction codec"))?;
                    let reply = if let Message::InventoryTx(ref cursor) = request {
                        if cursor.len() > 1 {
                            return Err(io::Error::other("AP1 inventory cursor limit"));
                        }
                        Message::InventoryTx(pool.ap1_inventory(cursor.first().copied()))
                    } else {
                        respond(&*pool, &request)
                    };
                    Ok(encode_message(&reply))
                }
            }
        });
        let runtime = LocalRuntime::bind(bind, [block, tx], connector_public, difficulty, respond)?;
        let addrs = runtime.addrs();
        self.ap1 = Some(runtime);
        self.ap1_deferred = Some(deferred);
        Ok(addrs)
    }
    pub fn ap1_snapshot(
        &self,
    ) -> Option<
        std::result::Result<
            crate::anonymous_admission::Snapshot,
            crate::anonymous_admission::Error,
        >,
    > {
        self.ap1.as_ref().map(|r| r.snapshot())
    }
}

#[cfg(test)]
mod phase2_tests {
    use super::*;
    #[test]
    fn phase2_workspace_private_wallet_creation_probe() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!(
                "ap1-wallet-probe-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&root).unwrap();
        struct Owned(std::path::PathBuf);
        impl Drop for Owned {
            fn drop(&mut self) {
                if let Err(e) = std::fs::remove_dir_all(&self.0) {
                    eprintln!("owned workspace probe cleanup FAIL {e}");
                }
            }
        }
        let _owned = Owned(root.clone());
        let plain = std::fs::write(root.join("plain"), b"capability only");
        let exclusive = crate::fs_atomic::create_private(&root.join("exclusive"));
        eprintln!(
            "PHASE2 Rust workspace plain_write={} private_exclusive={:?}",
            plain.is_ok(),
            exclusive.as_ref().map(|_| ()).map_err(|e| e.raw_os_error())
        );
        drop(exclusive);
        let initialized = Node::init(&root.join("node"), Some(WalletEncryption::None));
        eprintln!(
            "PHASE2 workspace Node::init={:?}",
            initialized.as_ref().map(|_| ()).map_err(|e| e.to_string())
        );
        assert!(
            initialized.is_ok(),
            "authorized workspace wallet fixture remains blocked"
        );
    }
}
