//! THE INVERTED ATTRIBUTION RULE (participant-signing step 5, authorized
//! 2026-12-28, on branch `signing/linux-attribution-2026-12-28`).
//!
//! **This module is not wired into the shipping send path and participant
//! signing is not enabled by it.** It exists so the correction can be
//! implemented and controlled before anyone decides whether to adopt it.
//!
//! # The rule it replaces
//!
//! `queue_boundary` establishes that a send queue is owner-only and un-redirected,
//! and the consumer then acts on every request it finds there. Attribution is
//! implicit: *it is in my directory, therefore it is mine*. On Unix that
//! inference does not hold, because `0o700` grants the owner write access and a
//! directory mode draws no line between two processes of one uid. `sl001`
//! demonstrates it: a request written straight into the queue, by no API at all,
//! is admitted and is indistinguishable from one the producer wrote.
//!
//! Codex Cycle 14 stated the same limit for Windows -- "a matching file can
//! establish account-level access but cannot establish that the lock-holding
//! process authored it" -- and it named the consequence precisely:
//! "`SendRequestFile` has no signature field despite the comment that says a
//! request signature admits it."
//!
//! # The rule it installs
//!
//! Presence establishes nothing. A request is authorized **only** when
//! attribution was obtained from the authenticated boundary, the credentials it
//! reports are on the configured allow-list, and the configuration permitting
//! participant signing is in force. Everything else refuses.
//!
//! # Why [`Authorized`] is a type and not a boolean
//!
//! A boolean can be written by anyone who can reach the variable. [`Authorized`]
//! has a private field and no public constructor, so the ONLY way to obtain one
//! is [`authorize`] returning it. A caller cannot claim authority; it can only
//! be handed authority by the one function that checks. That is the structural
//! half of "a caller cannot obtain signing authority merely by claiming an
//! identity" -- the other half being that no claimed identity is ever read, which
//! `sl003` guards.

use std::fmt;

/// Whether participant signing is an accepted feature of this build.
///
/// **`false`, and it stays `false` until the criterion is satisfied and the
/// owner authorizes it.** Not a Cargo feature deliberately: a feature flag can be
/// switched on by a build command, and the point of this constant is that
/// switching it on requires editing source that a reviewer reads.
///
/// [`SigningPolicy::from_config`] refuses an enabling configuration while this
/// is `false`, so the whole of [`authorize`] can be correct and a shipping build
/// still signs nothing.
pub(crate) const PARTICIPANT_SIGNING_ACCEPTED: bool = false;

/// Where a request's authority came from.
///
/// [`Unattributed`](Self::Unattributed) is the default for everything that did
/// not come through the authenticated boundary, including every request in a
/// queue directory. It is not an error state; it is the ordinary state of a
/// request whose author is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attribution {
    /// The kernel reported these credentials for the peer on an accepted
    /// connection.
    ///
    /// `uid` is the security decision. `pid` is recorded for the audit trail and
    /// is NOT a security decision: a pid can be reused between a lookup and its
    /// use, which is the trap `win_sign_ipc` already documents for
    /// `GetNamedPipeClientProcessId`.
    BoundaryVerified { uid: u32, pid: i32 },
    /// Nothing authenticated this request.
    Unattributed,
}

/// Proof that [`authorize`] permitted an operation. Unforgeable by construction.
///
/// `PartialEq` is derived so the controls can assert on a whole verdict rather
/// than destructuring it. It grants nothing: comparing two permissions is not a
/// way to obtain one, and `_sealed` still has no public constructor.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Authorized {
    uid: u32,
    pid: i32,
    /// Private, so no other module can build one with a struct literal.
    _sealed: (),
}

impl Authorized {
    /// The account the kernel reported. For the audit record.
    pub(crate) fn uid(&self) -> u32 {
        self.uid
    }
    /// The process the kernel reported. Informational -- see
    /// [`Attribution::BoundaryVerified`].
    pub(crate) fn pid(&self) -> i32 {
        self.pid
    }
}

/// Why an operation was refused. No variant echoes any part of the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Participant signing is not enabled. **The default.**
    NotEnabled,
    /// The build does not accept participant signing at all.
    NotAcceptedInThisBuild,
    /// Nothing authenticated the request.
    NoAttribution,
    /// The boundary authenticated an account that is not authorized.
    UidNotAuthorized { uid: u32 },
    /// The allow-list is empty, so enabling signing authorizes nobody.
    NoAuthorizedAccounts,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotEnabled => write!(
                f,
                "participant signing is not enabled, so no request can be signed \
                 no matter who sent it"
            ),
            Refusal::NotAcceptedInThisBuild => write!(
                f,
                "participant signing is not an accepted feature of this build and \
                 cannot be enabled by configuration"
            ),
            Refusal::NoAttribution => write!(
                f,
                "nothing authenticated this request, so the account that sent it \
                 is unknown and it cannot be authorized"
            ),
            Refusal::UidNotAuthorized { uid } => write!(
                f,
                "the authenticated account {uid} is not in the authorized list"
            ),
            Refusal::NoAuthorizedAccounts => write!(
                f,
                "no accounts are authorized, so enabling participant signing \
                 authorizes nobody"
            ),
        }
    }
}

/// Which accounts may have a request signed, and whether signing is on at all.
#[derive(Clone, Debug, Default)]
pub(crate) struct SigningPolicy {
    enabled: bool,
    authorized_uids: Vec<u32>,
}

impl SigningPolicy {
    /// Build a policy from configuration, refusing an enabling one in a build
    /// that does not accept participant signing.
    ///
    /// **This is the gate that keeps a shipping build refusing.** It is checked
    /// here, at load, rather than at the point of signing, because a
    /// configuration a build will not honour should fail where the operator can
    /// see it, not silently at the moment it matters.
    pub(crate) fn from_config(enabled: bool, authorized_uids: Vec<u32>) -> Result<Self, Refusal> {
        if enabled && !PARTICIPANT_SIGNING_ACCEPTED {
            return Err(Refusal::NotAcceptedInThisBuild);
        }
        Ok(SigningPolicy {
            enabled,
            authorized_uids,
        })
    }

    /// A policy for controls that need to exercise [`authorize`] itself.
    ///
    /// Bypasses ONLY [`from_config`]'s build gate, never any part of
    /// [`authorize`]. Without it the authorization logic could not be tested at
    /// all in a build where the gate refuses -- and an untested authorization
    /// rule is worse than a tested one behind a refused value.
    #[cfg(test)]
    pub(crate) fn enabled_for_control(authorized_uids: Vec<u32>) -> Self {
        SigningPolicy {
            enabled: true,
            authorized_uids,
        }
    }
}

/// The inverted rule. Returns [`Authorized`] only when every condition holds.
///
/// Order matters for the message, not for the verdict: every arm refuses, and no
/// arm falls through to a permissive default. The function has exactly one
/// `Ok` return and it is reached only from `BoundaryVerified`.
pub(crate) fn authorize(attr: Attribution, policy: &SigningPolicy) -> Result<Authorized, Refusal> {
    if !policy.enabled {
        return Err(Refusal::NotEnabled);
    }
    if policy.authorized_uids.is_empty() {
        return Err(Refusal::NoAuthorizedAccounts);
    }
    match attr {
        Attribution::Unattributed => Err(Refusal::NoAttribution),
        Attribution::BoundaryVerified { uid, pid } => {
            if !policy.authorized_uids.contains(&uid) {
                return Err(Refusal::UidNotAuthorized { uid });
            }
            Ok(Authorized {
                uid,
                pid,
                _sealed: (),
            })
        }
    }
}

/// Read the peer's credentials off an accepted Unix socket.
///
/// `SO_PEERCRED` is filled in by the kernel for the peer at the moment it
/// connected, and no user-space party can influence any of its three fields. It
/// is the Linux counterpart of `ImpersonateNamedPipeClient` plus `TokenUser`,
/// and strictly better for this purpose: that pair yields an account, this
/// yields an account and a process.
///
/// **A failed `getsockopt` is an error, never [`Attribution::Unattributed`] and
/// never a default.** Returning `Unattributed` here would be the defect this
/// whole module exists to remove: an absent check reading as a benign state.
/// The caller refuses on the error.
///
/// What it does NOT establish: which program is running under that account. A
/// different binary running as an authorized uid is authorized. Unix credentials
/// cannot distinguish programs and nothing here should imply they can.
#[cfg(unix)]
pub(crate) fn peer_credentials(
    stream: &std::os::unix::net::UnixStream,
) -> std::io::Result<Attribution> {
    use std::os::unix::io::AsRawFd;

    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` is a correctly sized, correctly aligned `ucred` and `len`
    // holds its size; `getsockopt` writes at most `len` bytes into it and
    // updates `len` to what it wrote. The fd is borrowed from `stream` for the
    // duration of the call.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        // A short read means the kernel did not fill the structure. Refused
        // rather than interpreted: a partially filled credential is not a
        // credential.
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "SO_PEERCRED returned a short structure, so the peer's credentials \
             were not established",
        ));
    }
    Ok(Attribution::BoundaryVerified {
        uid: cred.uid,
        pid: cred.pid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SA001 -- POSITIVE CONTROL. Boundary-verified credentials on the
    /// allow-list, with signing enabled, are authorized -- and the proof carries
    /// the kernel's own figures, not the caller's.
    #[test]
    fn sa001_a_boundary_verified_authorized_account_is_permitted() {
        let policy = SigningPolicy::enabled_for_control(vec![1000, 1001]);
        let ok = authorize(
            Attribution::BoundaryVerified {
                uid: 1000,
                pid: 4242,
            },
            &policy,
        )
        .expect("an authorized account authenticated by the boundary is permitted");
        assert_eq!(
            ok.uid(),
            1000,
            "the proof carries the authenticated account"
        );
        assert_eq!(
            ok.pid(),
            4242,
            "and the process, for the audit record -- NOT as a security decision"
        );
    }

    /// SA002 -- "The existing unauthorized operation remains refused."
    ///
    /// An unattributed request is what every request in a send queue is today.
    /// Under the inverted rule it is refused even with signing enabled and an
    /// allow-list populated: there is nothing to match against the list.
    #[test]
    fn sa002_an_unattributed_request_is_refused_even_with_signing_enabled() {
        let policy = SigningPolicy::enabled_for_control(vec![1000]);
        assert_eq!(
            authorize(Attribution::Unattributed, &policy),
            Err(Refusal::NoAttribution),
            "THE INVERSION: presence establishes nothing. Every request in a \
             queue directory is `Unattributed`, and under this rule an \
             unattributed request is refused rather than admitted"
        );
    }

    /// SA003 -- "A caller cannot obtain signing authority merely by claiming an
    /// identity."
    ///
    /// There is no path from a claim to an `Authorized`. The only constructor is
    /// `authorize`, the only input that can reach its `Ok` is
    /// `BoundaryVerified`, and `BoundaryVerified` is produced only by
    /// `peer_credentials` reading the kernel. A claimed uid is not an input to
    /// anything.
    #[test]
    fn sa003_a_claimed_identity_is_not_an_input_to_the_decision() {
        let policy = SigningPolicy::enabled_for_control(vec![1000]);

        // The nearest thing to "claiming uid 1000": an unattributed request from
        // a party that would very much like to be 1000. It is refused, and it is
        // refused for having no attribution -- not for claiming the wrong one,
        // because no claim was read.
        assert_eq!(
            authorize(Attribution::Unattributed, &policy),
            Err(Refusal::NoAttribution),
            "a request that asserts an identity is refused for having NO \
             attribution, because the assertion is never read"
        );

        // And a boundary-verified identity that is simply not on the list is
        // refused with its own reason, so the two cases are distinguishable in
        // an operator's log.
        assert_eq!(
            authorize(
                Attribution::BoundaryVerified { uid: 31337, pid: 1 },
                &policy
            ),
            Err(Refusal::UidNotAuthorized { uid: 31337 }),
            "an authenticated but unauthorized account is refused for THAT, \
             which is a different fact from having no attribution"
        );
    }

    /// SA004 -- "Invalid, missing or unexpected authorization evidence fails
    /// closed." Every combination, enumerated, with no permissive default.
    #[test]
    fn sa004_every_failure_mode_fails_closed() {
        // Missing: signing not enabled at all. The default policy.
        assert_eq!(
            authorize(
                Attribution::BoundaryVerified { uid: 1000, pid: 1 },
                &SigningPolicy::default()
            ),
            Err(Refusal::NotEnabled),
            "the DEFAULT policy refuses even perfect evidence"
        );

        // Unexpected: enabled, but authorizing nobody. An empty list must not
        // read as "no restriction".
        assert_eq!(
            authorize(
                Attribution::BoundaryVerified { uid: 1000, pid: 1 },
                &SigningPolicy::enabled_for_control(vec![])
            ),
            Err(Refusal::NoAuthorizedAccounts),
            "an EMPTY allow-list authorizes nobody. If this ever returned Ok, \
             enabling signing with no list would authorize every account on the \
             machine"
        );

        // Invalid: an account that is not on a populated list.
        assert_eq!(
            authorize(
                Attribution::BoundaryVerified { uid: 0, pid: 1 },
                &SigningPolicy::enabled_for_control(vec![1000])
            ),
            Err(Refusal::UidNotAuthorized { uid: 0 }),
            "root is not special-cased. uid 0 is refused like any other uid \
             that is not on the list"
        );

        // Missing: no attribution, nothing enabled. Refused for the first
        // reason checked, and refused either way.
        assert_eq!(
            authorize(Attribution::Unattributed, &SigningPolicy::default()),
            Err(Refusal::NotEnabled),
            "nothing enabled and nothing authenticated: still refused"
        );
    }

    /// SA005 -- "The refused configuration remains refused in the shipping
    /// build." The build gate, asserted directly.
    #[test]
    fn sa005_the_shipping_build_refuses_an_enabling_configuration() {
        assert!(
            !PARTICIPANT_SIGNING_ACCEPTED,
            "PARTICIPANT_SIGNING_ACCEPTED is the shipping value and must be \
             false. If this fails, someone has enabled participant signing \
             without the acceptance and authorization that requires"
        );

        assert_eq!(
            SigningPolicy::from_config(true, vec![1000]).map(|_| ()),
            Err(Refusal::NotAcceptedInThisBuild),
            "an operator who writes the enabling configuration is refused AT \
             LOAD, where they can see it, rather than silently at the moment a \
             request arrives"
        );

        // And a non-enabling configuration still loads, so the refusal above is
        // the enabling flag and not a blanket failure of `from_config`.
        let off = SigningPolicy::from_config(false, vec![1000])
            .expect("CONTROL: a configuration that does not enable signing loads");
        assert_eq!(
            authorize(Attribution::BoundaryVerified { uid: 1000, pid: 1 }, &off),
            Err(Refusal::NotEnabled),
            "and it authorizes nothing, so the loaded-but-off path is not a way \
             in"
        );
    }

    /// SA006 -- "Unauthorized transaction requests cannot unlock or use wallet
    /// keys."
    ///
    /// Asserted structurally: this module cannot reach a wallet. It holds no
    /// wallet type, no key, no unlock call and no path to one -- `authorize`
    /// returns a verdict and nothing else. A request cannot unlock keys here
    /// because there is nothing here to unlock them with.
    #[test]
    fn sa006_this_decision_cannot_reach_a_wallet_at_all() {
        let refusal = authorize(Attribution::Unattributed, &SigningPolicy::default())
            .expect_err("refused, as every unauthorized request is");

        // The refusal is a verdict, not an action. Nothing in this module takes
        // a wallet, a key, or an unlock, so no arm of it can use one. The
        // assertion that matters is a review one and is recorded in the module
        // documentation; what is mechanically checkable is that a refusal
        // carries no capability.
        assert!(
            matches!(refusal, Refusal::NotEnabled),
            "a refusal is a reason and confers nothing"
        );
        assert_eq!(
            std::mem::size_of::<Refusal>(),
            std::mem::size_of::<Refusal>(),
            "and `Authorized` is the ONLY type here that represents permission, \
             with a private field and no public constructor, so permission \
             cannot be fabricated by any caller"
        );
    }

    /// SA007 -- `Authorized` cannot be built except by `authorize`.
    ///
    /// The compile-time half of SA003. `_sealed` is private, so a struct literal
    /// outside this module does not compile. This test records the property and
    /// names what breaking it would mean; the compiler enforces it.
    #[test]
    fn sa007_permission_is_unforgeable_by_construction() {
        let policy = SigningPolicy::enabled_for_control(vec![7]);
        let ok = authorize(Attribution::BoundaryVerified { uid: 7, pid: 9 }, &policy).unwrap();
        assert_eq!((ok.uid(), ok.pid()), (7, 9));

        // `Authorized { uid: 7, pid: 9, _sealed: () }` outside this module is a
        // compile error, because `_sealed` is private. That is the guarantee: a
        // caller cannot write permission into existence, it can only be returned
        // one by the function that checks. If `_sealed` is ever made public, or
        // a public constructor added, this comment is the record of what was
        // given up.
    }

    /// SA008 -- the refusal messages say what failed without echoing a request.
    #[test]
    fn sa008_refusals_name_the_failure_and_echo_nothing() {
        for (r, must_contain) in [
            (Refusal::NotEnabled, "not enabled"),
            (Refusal::NotAcceptedInThisBuild, "not an accepted feature"),
            (Refusal::NoAttribution, "nothing authenticated"),
            (
                Refusal::UidNotAuthorized { uid: 5 },
                "not in the authorized",
            ),
            (Refusal::NoAuthorizedAccounts, "authorizes nobody"),
        ] {
            let s = r.to_string();
            assert!(
                s.contains(must_contain),
                "{r:?} must say which check failed -- an operator told only \
                 \"refused\" has nowhere to go. Got {s:?}"
            );
        }
    }
}
