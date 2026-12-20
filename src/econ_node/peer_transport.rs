//! Configured endpoint identity, separate from untrusted inbound-source identity.
//! Onion dialing is feature-gated, domain-only SOCKS and AP1; no DNS/fallback.
use std::{
    io,
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum PeerTarget {
    Direct(SocketAddr),
    #[cfg(feature = "experimental-ap1")]
    Onion {
        host: [u8; 62],
        port: u16,
        relay: bool,
        dial: TorDial,
    },
}
impl From<SocketAddr> for PeerTarget {
    fn from(a: SocketAddr) -> Self {
        Self::Direct(a)
    }
}
impl PeerTarget {
    pub(crate) fn connect(self, connect: Duration, deadline: Instant) -> io::Result<TcpStream> {
        let _ = deadline;
        match self {
            Self::Direct(addr) => TcpStream::connect_timeout(&addr, connect),
            #[cfg(feature = "experimental-ap1")]
            Self::Onion {
                host,
                port,
                relay,
                dial,
            } => {
                if !(TorSettings {
                    dial,
                    ingress: None,
                    only: false,
                })
                .valid()
                {
                    return Err(io::Error::other("invalid Tor dial budget"));
                }
                use crate::anonymous_admission::{Service, transport::Endpoint, wire};
                let end = deadline.min(Instant::now() + Duration::from_secs(dial.timeout_seconds));
                let host = String::from_utf8(host.to_vec()).map_err(io::Error::other)?;
                let mut stream = Endpoint::Onion { host, port }.connect(Some(dial.socks5), end)?;
                let _ticket = wire::client(
                    &mut stream,
                    if relay {
                        Service::Transactions
                    } else {
                        Service::Blocks
                    },
                    None,
                    dial.max_difficulty,
                    dial.max_attempts,
                    end,
                )?;
                Ok(stream)
            }
        }
    }
    pub(crate) fn anonymous(self) -> bool {
        match self {
            Self::Direct(_) => false,
            #[cfg(feature = "experimental-ap1")]
            Self::Onion { .. } => true,
        }
    }
}
#[cfg(feature = "experimental-ap1")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "experimental-ap1")]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorDial {
    pub socks5: SocketAddr,
    pub max_difficulty: u8,
    pub max_attempts: u64,
    pub timeout_seconds: u64,
}
/// The Tor settings this build can have, named so that code which only ever
/// passes `None` does not have to mention a type that may not exist.
///
/// WHY THIS ALIAS EXISTS. `Node::peer_target_from` takes
/// `Option<&TorSettings>` and gates every USE of it behind
/// `experimental-ap1`, but a parameter's TYPE cannot be gated away — so
/// without the feature the crate did not compile at all:
///
/// ```text
/// error[E0425]: cannot find type `TorSettings` in module
///               `crate::econ_node::peer_transport`
/// note: found an item that was configured out
/// ```
///
/// (That block is fenced as `text` deliberately. Indented four spaces it is a
/// Markdown code block, which rustdoc compiles as Rust -- and a compiler
/// message is not Rust, so the doctest failed with "unknown start of token".
/// It only ever failed with `experimental-ap1` ON, because without the feature
/// this item is configured out and its documentation is never tested. First
/// seen in the feature-enabled acceptance run, 2026-12-20.)
///
/// A plain `cargo build` on the participant's own checkout failed with that,
/// which reads as a missing type rather than as a missing feature flag. The
/// function's one caller already chooses `None` without the feature; only the
/// spelling of the type was impossible.
#[cfg(feature = "experimental-ap1")]
pub type TorConfig = TorSettings;

/// Without `experimental-ap1` there are no Tor settings, and this type says
/// so in the strongest available way: it is UNINHABITED, so `Option<&TorConfig>`
/// has exactly one possible value — `None`. Nothing can construct one, no
/// configuration can produce one, and the Tor branches that are compiled out
/// could not have been reached even if they were not.
#[cfg(not(feature = "experimental-ap1"))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TorConfig {}

#[cfg(feature = "experimental-ap1")]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorSettings {
    pub dial: TorDial,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress: Option<TorIngress>,
    /// CYCLE-8 E: TOR-ONLY. When true this node may reach a peer ONLY
    /// through an onion address, and a configuration that names any other
    /// kind is refused before a socket exists.
    ///
    /// Everything needed for this was already here -- onion dialing is
    /// domain-only through a loopback SOCKS5 proxy, so the client resolves
    /// nothing and leaks no DNS, and `PeerTarget::anonymous()` already told
    /// the two kinds apart. What was missing was anything that ENFORCED it:
    /// a node with `[tor.dial]` set would still dial a clearnet peer as soon
    /// as one appeared in `peers`, because `peer_targets_for` tries
    /// `SocketAddr` first and a clearnet entry never reached the onion
    /// branch at all.
    ///
    /// Default FALSE. Turning this on is an operator decision with
    /// consequences -- a node with no onion peers reaches nothing -- and a
    /// default that silently changed how a running node reaches the network
    /// would be the wrong kind of safe.
    #[serde(default)]
    pub only: bool,
}
#[cfg(feature = "experimental-ap1")]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorIngress {
    pub front: [SocketAddr; 2],
    pub backend: [SocketAddr; 2],
    /// Explicit experimental value; no production default.
    pub difficulty: u8,
}
#[cfg(feature = "experimental-ap1")]
impl TorSettings {
    /// Whether `text` is an address this node may reach under these
    /// settings. CYCLE-8 E.
    ///
    /// One function, used by both the configuration check and the place
    /// peer targets are built, so the two cannot drift: a configuration
    /// that passed `check` and then dialled something else would be worse
    /// than no check at all.
    ///
    /// The onion test is `Endpoint::parse`, which verifies the v3 length,
    /// the base32 alphabet, the version byte AND the checksum -- so a
    /// mistyped onion is refused here rather than dialled and timed out.
    pub fn reachable(&self, text: &str) -> bool {
        if !self.only {
            return true;
        }
        use crate::anonymous_admission::transport::Endpoint;
        matches!(Endpoint::parse(text, 1), Ok(Endpoint::Onion { .. }))
    }

    pub(crate) fn valid(&self) -> bool {
        self.dial.socks5.ip().is_loopback()
            && self.dial.socks5.port() != 0
            && self.dial.max_difficulty <= 24
            && self.dial.max_attempts > 0
            && self.dial.max_attempts <= (1 << 26)
            && (1..=30).contains(&self.dial.timeout_seconds)
            && self.ingress.as_ref().is_none_or(|i| {
                i.difficulty <= 24
                    && i.front
                        .iter()
                        .chain(i.backend.iter())
                        .all(|a| a.ip().is_loopback())
            })
    }
}

#[cfg(all(test, not(feature = "experimental-ap1")))]
mod feature_off_tests {
    use super::*;
    #[test]
    fn path_b_default_build_rejects_tor_table_and_preserves_numeric_peers() {
        let mut c = crate::econ_node::NodeConfig::for_dir("unused");
        c.seeds.clear();
        c.peers = vec!["127.0.0.1:29444".into(), "[::1]:29444".into()];
        c.validate().unwrap();
        let text = c.to_toml().unwrap();
        assert!(!text.contains("[tor"));
        assert!(crate::econ_node::NodeConfig::from_toml(&(text+"\n[tor.dial]\nsocks5='127.0.0.1:9050'\nmax_difficulty=0\nmax_attempts=1\ntimeout_seconds=2\n")).is_err());
        assert!(!PeerTarget::Direct("127.0.0.1:29444".parse().unwrap()).anonymous());
    }
}

// ==========================================================================
// CYCLE-8 E: the Tor-only mode
// ==========================================================================
//
// These are about what CAN BE CONSTRUCTED, which is the only kind of
// guarantee worth having here. A test that dialled something and observed
// that it failed would prove one attempt went nowhere; these prove there is
// no clearnet target to dial.
#[cfg(all(test, feature = "experimental-ap1"))]
mod cycle8_tor_only {
    use super::*;
    use crate::econ_node::{Node, NodeConfig, NodeError, Transport, config::ConfigError};

    /// A synthetic v3 onion with a correct checksum, and one nobody can own:
    /// its 32 public-key bytes are all `0xAA`, which is not a valid ed25519
    /// point, so no hidden service can ever exist at this name. The checksum
    /// still has to be right because `Endpoint::parse` verifies it, and a
    /// hand-typed name would be refused -- every test below would then pass
    /// for the wrong reason. Derived as
    /// `base32(pubkey || sha3_256(".onion checksum" || pubkey || 3)[..2] || 3)`.
    const ONION: &str = "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion";

    fn tor_settings(only: bool) -> TorSettings {
        TorSettings {
            dial: TorDial {
                socks5: "127.0.0.1:9250".parse().unwrap(),
                max_difficulty: 8,
                max_attempts: 1024,
                timeout_seconds: 20,
            },
            ingress: None,
            only,
        }
    }

    fn tor_only_config() -> NodeConfig {
        let mut c = NodeConfig::for_dir("unused");
        c.seeds.clear();
        c.peers.clear();
        c.relay_peers.clear();
        c.tor = Some(tor_settings(true));
        c
    }

    /// The fixture must be a name the approved parser accepts.
    #[test]
    fn e_the_onion_fixture_is_one_the_approved_parser_accepts() {
        use crate::anonymous_admission::transport::Endpoint;
        assert_eq!(ONION.len(), 62);
        assert!(matches!(
            Endpoint::parse(ONION, 1),
            Ok(Endpoint::Onion { .. })
        ));
    }

    #[test]
    fn e_tor_only_refuses_every_non_onion_address_and_accepts_onions() {
        let t = tor_settings(true);
        assert!(t.reachable(ONION));
        for bad in [
            "127.0.0.1:29444",
            "[::1]:29444",
            "203.0.113.5:29444",
            "seed.example.invalid:29444",
            "example.onion",
            // 62 characters with a WRONG checksum, so a mistyped onion
            // cannot pass as one.
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.onion",
        ] {
            assert!(!t.reachable(bad), "{bad} was accepted");
        }
    }

    /// With the flag off nothing changes, which is what makes this safe to
    /// ship: an existing configuration behaves exactly as before.
    #[test]
    fn e_with_the_flag_off_every_address_is_still_reachable() {
        let t = tor_settings(false);
        for any in ["127.0.0.1:29444", "203.0.113.5:29444", "nonsense"] {
            assert!(t.reachable(any));
        }
    }

    /// Refused BEFORE a socket exists, naming the list it came from.
    #[test]
    fn e_a_clearnet_entry_in_any_list_is_refused_by_validate() {
        let cases: [(&str, &str); 3] = [
            ("peers", "127.0.0.1:29444"),
            ("relay_peers", "203.0.113.5:29445"),
            ("seeds", "seed.example.invalid:29444"),
        ];
        for (field, entry) in cases {
            let mut c = tor_only_config();
            match field {
                "peers" => c.peers = vec![entry.to_string()],
                "relay_peers" => c.relay_peers = vec![entry.to_string()],
                _ => c.seeds = vec![entry.to_string()],
            }
            match c.validate() {
                Err(ConfigError::BadAddress { field: f, .. }) => assert_eq!(f, field),
                other => panic!("{field}: expected BadAddress, got {other:?}"),
            }
        }
    }

    /// An all-onion configuration passes, so the mode is usable and not
    /// merely restrictive.
    #[test]
    fn e_an_all_onion_configuration_validates() {
        let mut c = tor_only_config();
        c.peers = vec![ONION.to_string()];
        c.relay_peers = vec![ONION.to_string()];
        c.validate()
            .expect("an all-onion Tor-only config must validate");
    }

    /// THE GUARANTEE. Not "the dial failed" -- there is no clearnet target
    /// to dial. `peer_target_from` is the only place a `PeerTarget` is built
    /// from configuration, so a `Direct` it will not produce is a `Direct`
    /// that cannot reach a socket. Checked independently of `validate`,
    /// because a caller that skipped validation must not get one either.
    #[test]
    fn e_no_direct_target_can_be_constructed_under_tor_only() {
        let tor = tor_settings(true);
        for clearnet in ["127.0.0.1:29444", "[::1]:29444", "203.0.113.5:29444"] {
            match Node::peer_target_from(clearnet, Some(&tor), Transport::Blocks) {
                Err(NodeError::BadPeer(why)) => assert!(why.contains("Tor-only"), "{why}"),
                Ok(t) => panic!("{clearnet} became a target: {t:?}"),
                Err(other) => panic!("{clearnet}: unexpected error {other:?}"),
            }
        }
    }

    /// And an onion still builds, anonymous, on both transports.
    #[test]
    fn e_an_onion_still_builds_an_anonymous_target_on_both_transports() {
        let tor = tor_settings(true);
        for transport in [Transport::Blocks, Transport::Relay] {
            let t = Node::peer_target_from(ONION, Some(&tor), transport)
                .expect("an onion must build under Tor-only");
            assert!(t.anonymous(), "{transport:?} built a non-anonymous target");
        }
    }

    /// With the flag off, a clearnet peer still builds a Direct target --
    /// the negative control that proves the two tests above measure the
    /// flag and not something else about the fixture.
    #[test]
    fn e_with_the_flag_off_a_clearnet_peer_still_builds_a_direct_target() {
        let tor = tor_settings(false);
        let t = Node::peer_target_from("127.0.0.1:29444", Some(&tor), Transport::Blocks)
            .expect("a clearnet peer must still build with the flag off");
        assert!(!t.anonymous());
        assert!(matches!(t, PeerTarget::Direct(_)));
    }
}

// ==========================================================================
// CYCLE 8 E, the part my own first version missed
// ==========================================================================
//
// `validate()` checked the three lists an operator writes. `peers_for` dials
// `all_peers()`, which merges the PROFILE'S compiled-in `seeds` too -- so a
// Tor-only node on a network with clearnet seeds would have passed `check`
// and then refused every seed at dial time. The guarantee held (nothing can
// construct a clearnet target) but the refusal arrived in the wrong place.
#[cfg(all(test, feature = "experimental-ap1"))]
mod cycle8_tor_only_seeds {
    use super::*;
    use crate::econ_node::{NodeConfig, config::ConfigError};

    const ONION: &str = "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion";

    fn tor_only() -> TorSettings {
        TorSettings {
            dial: TorDial {
                socks5: "127.0.0.1:9250".parse().unwrap(),
                max_difficulty: 8,
                max_attempts: 1024,
                timeout_seconds: 20,
            },
            ingress: None,
            only: true,
        }
    }

    /// The networks this build serves today have no compiled-in seeds, so an
    /// all-onion configuration still validates. This is the observation that
    /// makes the sweep below currently moot -- recorded, because a ceremony
    /// that sets a mainnet seed list changes it.
    #[test]
    fn e_no_network_in_this_build_has_a_compiled_in_seed() {
        for p in crate::econ_node::profile::NetworkProfile::all() {
            let n = p.seeds.map(|s| s.len()).unwrap_or(0);
            assert_eq!(
                n, 0,
                "{} now ships {} compiled-in seed(s); each must be checked against \
                 the Tor-only rule and this test updated deliberately",
                p.id, n
            );
        }
    }

    /// `all_peers()` is what `peers_for` dials, so it is what `validate` must
    /// sweep. With no compiled-in seeds it is the operator's own lists, and an
    /// all-onion configuration passes.
    #[test]
    fn e_the_sweep_covers_what_peers_for_actually_dials() {
        let mut c = NodeConfig::for_dir("unused");
        c.seeds.clear();
        c.peers = vec![ONION.to_string()];
        c.relay_peers = vec![ONION.to_string()];
        c.tor = Some(tor_only());
        c.validate()
            .expect("an all-onion Tor-only config must validate");
        // Everything `peers_for` would dial is reachable under the rule.
        let tor = tor_only();
        for t in [
            crate::econ_node::Transport::Blocks,
            crate::econ_node::Transport::Relay,
        ] {
            for entry in c.peers_for(t) {
                assert!(
                    tor.reachable(&entry),
                    "{entry} would be dialled and is not an onion"
                );
            }
        }
    }

    /// And the sweep still catches a clearnet entry that reaches `all_peers`
    /// through the operator's `seeds`, with a field name that names a list.
    #[test]
    fn e_a_clearnet_seed_is_still_caught_by_name() {
        let mut c = NodeConfig::for_dir("unused");
        c.peers.clear();
        c.relay_peers.clear();
        c.seeds = vec!["203.0.113.5:29444".to_string()];
        c.tor = Some(tor_only());
        match c.validate() {
            Err(ConfigError::BadAddress { field, .. }) => assert_eq!(field, "seeds"),
            other => panic!("expected a BadAddress refusal, got {other:?}"),
        }
    }
}
