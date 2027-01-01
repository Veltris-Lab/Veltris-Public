//! `wallet encrypt` (M-13 Stage 5): every source state, the backup, the
//! acknowledgement, the policy edit, and an interruption at every durable
//! step. Synthetic keys and passphrases only.

use super::*;
use crate::econ_node::config::WalletEncryption as E;
use crate::econ_node::wallet_policy::WalletPolicyError;
use crate::econ_node::{Node, NodeError, mainnet, testnet};
use crate::econ_wallet_store::Keyring;
use crate::econ_wallet_store::kdf_test_seam::derivations;

const NEW: &[u8] = b"synthetic stage-5 passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let d = std::env::temp_dir().join(format!("vltr_mig_{tag}_{}_{nanos}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A wallet with every persistent key kind, labels, a birth height — and a
/// session key, which a wallet file never holds.
fn rich_doc() -> WalletDocument {
    let mut keyring = Keyring::new();
    keyring.import_secret([0x11; 32], "spend label");
    let mut other = Keyring::new();
    let watched = other.import_secret([0x22; 32], "x");
    let pubkey = other.get(&watched).unwrap().pubkey.unwrap();
    keyring.import_watch_only(pubkey, "watched");
    keyring.import_watch_only_pkh([0x44; 32], "address only");
    keyring.import_session_secret([0x55; 32], "session");
    WalletDocument {
        network: testnet::ADDRESS_NETWORK,
        chain_id: testnet::CHAIN_ID,
        birth_height: 7,
        keyring,
    }
}

/// The document as a file holds it: persistent keys only.
fn persistent(doc: &WalletDocument) -> WalletDocument {
    WalletDocument {
        keyring: doc.keyring.persistent_only(),
        ..doc.clone()
    }
}

/// An initialised directory with a plaintext `rich_doc` wallet and the given
/// policy (`None` = no [wallet] table), and comments in node.toml.
fn plaintext_dir(tag: &str, policy: Option<E>) -> PathBuf {
    let dir = scratch(tag).join("node");
    Node::init(&dir, Some(E::None)).unwrap();
    store::save_at(&dir.join("wallet.vwlt"), &rich_doc()).unwrap();
    let path = NodeConfig::path_in(&dir);
    let text = std::fs::read_to_string(&path).unwrap();
    let text = match policy {
        Some(E::None) => text,
        Some(E::Passphrase) => text.replace("encryption = \"none\"", "encryption = \"passphrase\""),
        None => text.replace("\n[wallet]\nencryption = \"none\"\n", "\n"),
    };
    std::fs::write(&path, format!("# operator comment at the top\n{text}")).unwrap();
    assert_eq!(
        NodeConfig::load(&path).unwrap().wallet_encryption(),
        policy,
        "fixture policy"
    );
    dir
}

#[derive(Default)]
struct TestIo {
    refuse_ack: bool,
    new: Option<Vec<u8>>,
    unlock: Option<Vec<u8>>,
    notices: Vec<String>,
    acks: usize,
    new_asked: usize,
    unlock_asked: usize,
    /// How many notices had been emitted when the acknowledgement was first
    /// asked for. A warning about WHERE the backup goes is only of use before
    /// the operator agrees to it, so the ORDER is asserted and not assumed
    /// (cycle 10).
    notice_count_at_first_ack: Option<usize>,
}

impl TestIo {
    fn new_pass(p: &[u8]) -> TestIo {
        TestIo {
            new: Some(p.to_vec()),
            ..TestIo::default()
        }
    }
    fn unlock_pass(p: &[u8]) -> TestIo {
        TestIo {
            unlock: Some(p.to_vec()),
            ..TestIo::default()
        }
    }
}

impl MigrationIo for TestIo {
    fn notice(&mut self, text: &str) {
        self.notices.push(text.to_string());
    }
    fn acknowledge(&mut self, _backup: &Path) -> Result<(), String> {
        self.acks += 1;
        if self.notice_count_at_first_ack.is_none() {
            self.notice_count_at_first_ack = Some(self.notices.len());
        }
        if self.refuse_ack {
            Err("not acknowledged".into())
        } else {
            Ok(())
        }
    }
    fn new_passphrase(&mut self) -> Result<Passphrase, String> {
        self.new_asked += 1;
        // `for_unlock`, so a too-short one reaches the migration's own check.
        Passphrase::for_unlock(self.new.clone().ok_or("none")?).map_err(|e| format!("{e:?}"))
    }
    fn unlock_passphrase(&mut self) -> Result<Passphrase, String> {
        self.unlock_asked += 1;
        Passphrase::for_unlock(self.unlock.clone().ok_or("none")?).map_err(|e| format!("{e:?}"))
    }
}

fn run(dir: &Path, io: &mut TestIo) -> Result<Outcome, MigrateError> {
    encrypt(dir, &Options::default(), io)
}

fn open_encrypted(dir: &Path, pass: &[u8]) -> WalletDocument {
    store::load_encrypted_for(
        &dir.join("wallet.vwlt"),
        testnet::ADDRESS_NETWORK,
        testnet::CHAIN_ID,
        &Passphrase::for_unlock(pass.to_vec()).unwrap(),
    )
    .unwrap()
    .0
}

fn file(dir: &Path) -> WalletFile {
    wallet_policy::wallet_file(&dir.join("wallet.vwlt")).unwrap()
}

/// Every plaintext-backup FILE at or under `dir`, wherever the plan put it.
///
/// WHY THIS IS NO LONGER A PREFIX MATCH OVER `read_dir` (cycle 17, Codex
/// Cycle 16, verbatim): *"Its count includes directories with the backup
/// prefix, so that failure does not establish that a partial backup file
/// survived."*
///
/// `BackupPlan::SecuredDir` creates `<name>.d/` and writes `<name>` inside
/// it, and `<name>.d` begins with `BACKUP_PREFIX`. On a permissive wallet
/// directory -- which is what a workspace under `C:\tmp` is, and what Codex's
/// environment had -- the old helper counted that DIRECTORY as a backup. So
/// "exactly one backup exists" and "no backup exists" were both answering a
/// different question from the one they asked, and the interruption test's
/// failure at `BackupWrite` was a count of an empty shelter rather than
/// evidence of a surviving partial key file.
///
/// AN EMPTY BACKUP DIRECTORY AND A SURVIVING KEY FILE ARE NOT THE SAME FACT.
/// This counts the second; [`backup_dirs`] counts the first.
fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return v;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with(BACKUP_PREFIX) {
            continue;
        }
        // The metadata is read of the ENTRY, not followed: a link where a
        // backup belongs is neither a backup file nor a backup directory, and
        // counting it as either would hide it.
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_file() {
            v.push(p);
        } else if m.file_type().is_dir()
            && let Ok(inner) = std::fs::read_dir(&p)
        {
            // ONE LEVEL IN, because that is exactly how deep `SecuredDir`
            // goes. A deeper walk would start reporting things this plan
            // never creates.
            for f in inner.flatten() {
                if std::fs::symlink_metadata(f.path()).is_ok_and(|m| m.file_type().is_file()) {
                    v.push(f.path());
                }
            }
        }
    }
    v.sort();
    v
}

/// Every backup DIRECTORY `BackupPlan::SecuredDir` created, empty or not.
///
/// The other half of the distinction [`backups`] describes. A directory here
/// with nothing in `backups` is a shelter that was created and never filled
/// -- which holds no key material and is the harmless outcome of an
/// interruption before the write.
#[allow(dead_code)]
fn backup_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .filter(|e| {
                e.file_name().to_string_lossy().starts_with(BACKUP_PREFIX)
                    && std::fs::symlink_metadata(e.path()).is_ok_and(|m| m.file_type().is_dir())
            })
            .map(|e| e.path())
            .collect(),
        Err(_) => Vec::new(),
    };
    v.sort();
    v
}

fn config_text(dir: &Path) -> String {
    std::fs::read_to_string(NodeConfig::path_in(dir)).unwrap()
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

fn policy_err<T: core::fmt::Debug>(r: Result<T, NodeError>) -> WalletPolicyError {
    match r {
        Err(NodeError::WalletPolicy(e)) => e,
        other => panic!("expected a wallet policy refusal, got {other:?}"),
    }
}

// ---------------- the source states ----------------

#[test]
fn plan_covers_every_source_state() {
    let t = testnet::profile();
    let m = mainnet::profile();
    use WalletFile as F;
    assert_eq!(
        plan(Some(E::None), &t, F::Plaintext),
        Ok(Plan::Migrate(Source::NonePolicy))
    );
    assert_eq!(
        plan(None, &t, F::Plaintext),
        Ok(Plan::Migrate(Source::Legacy))
    );
    assert_eq!(
        plan(Some(E::Passphrase), &t, F::Encrypted),
        Ok(Plan::AlreadyEncrypted)
    );
    assert_eq!(
        plan(Some(E::Passphrase), &t, F::Plaintext),
        Ok(Plan::Migrate(Source::PassphrasePolicy))
    );
    assert_eq!(plan(Some(E::None), &t, F::Encrypted), Ok(Plan::Resume));
    assert_eq!(plan(None, &t, F::Encrypted), Ok(Plan::Resume));
    for p in [None, Some(E::None), Some(E::Passphrase)] {
        assert!(plan(p, &t, F::Missing).is_err(), "F: {p:?}");
    }
    // J: no legacy exception off the allowlist — mainnet, or any other profile.
    assert!(plan(None, &m, F::Plaintext).is_err());
    assert!(plan(None, &m, F::Encrypted).is_err());
    let other = NetworkProfile {
        id: "veltris-some-future-testnet",
        legacy_plaintext_wallet: false,
        plaintext_wallet_init: false,
        ..testnet::profile()
    };
    assert!(plan(None, &other, F::Plaintext).is_err());
    assert!(plan(None, &other, F::Encrypted).is_err());
    // Explicit policies are unaffected by the allowlist.
    assert_eq!(
        plan(Some(E::None), &m, F::Plaintext),
        Ok(Plan::Migrate(Source::NonePolicy))
    );
}

#[test]
fn a_none_policy_wallet_is_migrated_backed_up_and_verified_with_two_derivations() {
    let dir = plaintext_dir("a", Some(E::None));
    let wallet = dir.join("wallet.vwlt");
    let original = std::fs::read(&wallet).unwrap();
    let toml = config_text(&dir);
    let before = derivations();
    let mut io = TestIo::new_pass(NEW);
    let out = run(&dir, &mut io).unwrap();
    assert_eq!(
        derivations() - before,
        2,
        "encrypt + independent reopen, no more"
    );
    let Outcome::Encrypted {
        source,
        backup,
        config_changed,
    } = out
    else {
        panic!("{out:?}")
    };
    assert_eq!(source, Source::NonePolicy);
    assert!(config_changed);
    assert_eq!((io.acks, io.new_asked, io.unlock_asked), (1, 1, 0));
    // The backup: the original bytes exactly, private, beside the wallet.
    assert_eq!(backup.parent(), Some(dir.as_path()));
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    #[cfg(unix)]
    assert_eq!(mode(&backup), 0o600);
    assert_eq!(backups(&dir), vec![backup.clone()]);
    // The wallet: encrypted, the same persistent document, no session key.
    assert_eq!(file(&dir), WalletFile::Encrypted);
    let reopened = open_encrypted(&dir, NEW);
    assert_eq!(reopened, persistent(&rich_doc()));
    assert_eq!(reopened.keyring.len(), 3);
    assert_eq!(reopened.birth_height, 7);
    let raw = std::fs::read(&wallet).unwrap();
    for needle in [
        &b"spend label"[..],
        b"watched",
        b"address only",
        &[0x11; 32][..],
        NEW,
    ] {
        assert!(!raw.windows(needle.len()).any(|w| w == needle));
    }
    #[cfg(unix)]
    assert_eq!(mode(&wallet), 0o600);
    // The policy: exactly one value changed, the rest byte for byte.
    assert_eq!(
        config_text(&dir),
        toml.replace("encryption = \"none\"", "encryption = \"passphrase\"")
    );
    // The node now needs the passphrase, and opens with it.
    assert_eq!(
        policy_err(Node::init_existing(&dir)),
        WalletPolicyError::CredentialRequired
    );
    Node::init_existing_with(&dir, Some(Passphrase::for_unlock(NEW.to_vec()).unwrap())).unwrap();
    // The warning was shown, and claims no erasure.
    let warning = io.notices.join("\n");
    assert!(warning.contains("PLAINTEXT backup"));
    assert!(warning.contains("cannot securely erase"));
    assert!(warning.contains("moving the funds"));
    assert!(!warning.to_lowercase().contains("securely erased"));
    // Running it again: already encrypted, nothing asked, nothing written.
    let before = derivations();
    let mut again = TestIo::default();
    assert_eq!(run(&dir, &mut again), Ok(Outcome::AlreadyEncrypted));
    assert_eq!(derivations(), before);
    assert_eq!((again.acks, again.new_asked, again.unlock_asked), (0, 0, 0));
    assert_eq!(std::fs::read(&wallet).unwrap(), raw);
    assert_eq!(backups(&dir).len(), 1);
}

#[test]
fn a_legacy_wallet_gains_the_policy_only_by_migrating() {
    let dir = plaintext_dir("b", None);
    let toml = config_text(&dir);
    assert!(!toml.contains("[wallet]"));
    let out = run(&dir, &mut TestIo::new_pass(NEW)).unwrap();
    assert!(matches!(
        out,
        Outcome::Encrypted {
            source: Source::Legacy,
            config_changed: true,
            ..
        }
    ));
    assert_eq!(
        config_text(&dir),
        format!("{toml}\n[wallet]\nencryption = \"passphrase\"\n"),
        "appended; nothing else rewritten"
    );
    assert_eq!(open_encrypted(&dir, NEW), persistent(&rich_doc()));
}

#[test]
fn a_passphrase_policy_with_a_plaintext_wallet_is_completed_without_a_config_write() {
    let dir = plaintext_dir("d", Some(E::Passphrase));
    let toml = config_text(&dir);
    // The node refuses the mismatch; only the command finishes it.
    assert!(matches!(
        policy_err(Node::init_existing(&dir)),
        WalletPolicyError::Mismatch { .. }
    ));
    let out = run(&dir, &mut TestIo::new_pass(NEW)).unwrap();
    assert!(matches!(
        out,
        Outcome::Encrypted {
            source: Source::PassphrasePolicy,
            config_changed: false,
            ..
        }
    ));
    assert_eq!(config_text(&dir), toml);
    assert_eq!(open_encrypted(&dir, NEW), persistent(&rich_doc()));
}

#[test]
fn refused_states_write_nothing() {
    // F: no wallet.
    let dir = plaintext_dir("f", Some(E::None));
    std::fs::remove_file(dir.join("wallet.vwlt")).unwrap();
    assert!(matches!(
        run(&dir, &mut TestIo::new_pass(NEW)),
        Err(MigrateError::Unchanged { .. })
    ));
    assert!(!dir.join("wallet.vwlt").exists());
    // G: no node.toml.
    let dir = scratch("g").join("node");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(run(&dir, &mut TestIo::new_pass(NEW)).is_err());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    // H: a damaged wallet.
    let dir = plaintext_dir("h", Some(E::None));
    std::fs::write(dir.join("wallet.vwlt"), b"not a wallet").unwrap();
    let mut io = TestIo::new_pass(NEW);
    assert!(run(&dir, &mut io).is_err());
    assert_eq!(
        std::fs::read(dir.join("wallet.vwlt")).unwrap(),
        b"not a wallet"
    );
    assert_eq!(io.acks, 0);
    // I: a damaged node.toml.
    let dir = plaintext_dir("i", Some(E::None));
    std::fs::write(NodeConfig::path_in(&dir), b"[wallet\n").unwrap();
    assert!(run(&dir, &mut TestIo::new_pass(NEW)).is_err());
    assert_eq!(file(&dir), WalletFile::Plaintext);
    assert!(backups(&dir).is_empty());
    // A symlinked wallet is refused, never followed.
    #[cfg(unix)]
    {
        let dir = plaintext_dir("link", Some(E::None));
        let real = dir.join("real.vwlt");
        std::fs::rename(dir.join("wallet.vwlt"), &real).unwrap();
        std::os::unix::fs::symlink(&real, dir.join("wallet.vwlt")).unwrap();
        let bytes = std::fs::read(&real).unwrap();
        assert!(run(&dir, &mut TestIo::new_pass(NEW)).is_err());
        assert_eq!(std::fs::read(&real).unwrap(), bytes);
        assert!(backups(&dir).is_empty());
    }
}

#[test]
fn a_held_lock_refuses() {
    let dir = plaintext_dir("lock", Some(E::None));
    let _held = WalletLock::acquire(&dir.join("wallet.vwlt")).unwrap();
    let mut io = TestIo::new_pass(NEW);
    let err = run(&dir, &mut io).unwrap_err();
    assert!(err.to_string().contains("in use"), "{err}");
    assert_eq!((io.acks, io.new_asked), (0, 0));
    assert_eq!(file(&dir), WalletFile::Plaintext);
}

// ---------------- acknowledgement and passphrase ----------------

#[test]
fn without_acknowledgement_nothing_is_written_and_no_passphrase_is_asked() {
    let dir = plaintext_dir("noack", Some(E::None));
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = config_text(&dir);
    let before = derivations();
    let mut io = TestIo {
        refuse_ack: true,
        ..TestIo::new_pass(NEW)
    };
    assert!(matches!(
        run(&dir, &mut io),
        Err(MigrateError::Unchanged { backup: None, .. })
    ));
    assert_eq!(io.new_asked, 0, "acknowledgement comes first");
    assert_eq!(derivations(), before);
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert_eq!(config_text(&dir), toml);
    assert!(backups(&dir).is_empty());
}

#[test]
fn a_new_passphrase_must_meet_the_setting_minimum() {
    let dir = plaintext_dir("short", Some(E::None));
    let before = derivations();
    assert!(run(&dir, &mut TestIo::new_pass(b"eleven byte")).is_err());
    assert_eq!(derivations(), before);
    assert!(backups(&dir).is_empty());
    assert_eq!(file(&dir), WalletFile::Plaintext);
    assert!(run(&dir, &mut TestIo::new_pass(b"twelve bytes")).is_ok());
}

// ---------------- the backup ----------------

#[test]
fn a_chosen_backup_path_is_used_and_never_replaces_anything() {
    let dir = plaintext_dir("custom", Some(E::None));
    let original = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let elsewhere = scratch("custom_out");
    // An existing file, a directory, or a symlink at the path: refused.
    let existing = elsewhere.join("existing");
    std::fs::write(&existing, b"keep me").unwrap();
    let as_dir = elsewhere.join("a-dir");
    std::fs::create_dir(&as_dir).unwrap();
    // `mut` for the symlink case below, which only Unix can build; not mutated
    // on Windows, hence the allow rather than a second `cfg`.
    #[allow(unused_mut)]
    let mut refused = vec![existing.clone(), as_dir.clone()];
    #[cfg(unix)]
    {
        let link = elsewhere.join("link");
        std::os::unix::fs::symlink(elsewhere.join("nowhere"), &link).unwrap();
        refused.push(link);
    }
    for path in refused {
        let mut io = TestIo::new_pass(NEW);
        let r = encrypt(
            &dir,
            &Options {
                backup: Some(path.clone()),
            },
            &mut io,
        );
        assert!(
            matches!(r, Err(MigrateError::Unchanged { backup: None, .. })),
            "{path:?}"
        );
        assert_eq!(io.acks, 0, "refused before the acknowledgement");
    }
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep me");
    assert!(!elsewhere.join("nowhere").exists());
    assert_eq!(file(&dir), WalletFile::Plaintext);
    // A new path: used, byte-identical, private.
    let chosen = elsewhere.join("offline-copy");
    let out = encrypt(
        &dir,
        &Options {
            backup: Some(chosen.clone()),
        },
        &mut TestIo::new_pass(NEW),
    )
    .unwrap();
    assert!(matches!(out, Outcome::Encrypted { ref backup, .. } if *backup == chosen));
    assert_eq!(std::fs::read(&chosen).unwrap(), original);
    #[cfg(unix)]
    assert_eq!(mode(&chosen), 0o600);
    assert!(backups(&dir).is_empty(), "nothing in the data directory");
}

#[cfg(unix)]
#[test]
fn a_permissive_backup_directory_is_warned_about() {
    use std::os::unix::fs::PermissionsExt;
    let dir = plaintext_dir("perm", Some(E::None));
    let open_dir = scratch("perm_out");
    std::fs::set_permissions(&open_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut io = TestIo::new_pass(NEW);
    encrypt(
        &dir,
        &Options {
            backup: Some(open_dir.join("b")),
        },
        &mut io,
    )
    .unwrap();
    assert!(
        io.notices
            .iter()
            .any(|n| n.contains("grants group or other access"))
    );
    let private = scratch("perm_private");
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = plaintext_dir("perm2", Some(E::None));
    let mut io = TestIo::new_pass(NEW);
    encrypt(
        &dir,
        &Options {
            backup: Some(private.join("b")),
        },
        &mut io,
    )
    .unwrap();
    assert!(!io.notices.iter().any(|n| n.contains("grants group")));
}

#[test]
fn session_keys_never_reach_the_backup_or_the_encrypted_wallet() {
    let dir = plaintext_dir("m1", Some(E::None));
    let Outcome::Encrypted { backup, .. } = run(&dir, &mut TestIo::new_pass(NEW)).unwrap() else {
        panic!()
    };
    let session_pkh = {
        let mut k = Keyring::new();
        k.import_session_secret([0x55; 32], "s")
    };
    let backed_up = store::load(&backup).unwrap();
    assert!(backed_up.keyring.get(&session_pkh).is_none());
    assert!(
        open_encrypted(&dir, NEW)
            .keyring
            .get(&session_pkh)
            .is_none()
    );
    let raw = std::fs::read(&backup).unwrap();
    assert!(!raw.windows(32).any(|w| w == [0x55; 32]));
}

// ---------------- state E: an interrupted migration ----------------

/// A migration interrupted after the encrypted wallet was installed, before
/// the policy was written.
fn interrupted(tag: &str, policy: Option<E>) -> PathBuf {
    let dir = plaintext_dir(tag, policy);
    FAULT.with(|f| f.set(Some(FaultPoint::ConfigWrite)));
    let r = run(&dir, &mut TestIo::new_pass(NEW));
    FAULT.with(|f| f.set(None));
    assert!(
        matches!(
            r,
            Err(MigrateError::Incomplete {
                resumable: true,
                ..
            })
        ),
        "{r:?}"
    );
    assert_eq!(file(&dir), WalletFile::Encrypted);
    dir
}

#[test]
fn an_interrupted_migration_is_refused_by_the_node_and_resumed_with_one_derivation() {
    for policy in [Some(E::None), None] {
        let dir = interrupted("e", policy);
        let toml = config_text(&dir);
        let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
        // The node refuses it, with or without a passphrase.
        assert!(Node::init_existing(&dir).is_err());
        assert!(
            Node::init_existing_with(&dir, Some(Passphrase::for_unlock(NEW.to_vec()).unwrap()))
                .is_err()
        );
        // Resume: unlock once, no acknowledgement, no new backup, no wallet write.
        let before = derivations();
        let mut io = TestIo::unlock_pass(NEW);
        assert_eq!(run(&dir, &mut io), Ok(Outcome::Resumed));
        assert_eq!(derivations() - before, 1);
        assert_eq!((io.acks, io.new_asked, io.unlock_asked), (0, 0, 1));
        assert_eq!(backups(&dir).len(), 1);
        assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
        let expected = match policy {
            Some(_) => toml.replace("encryption = \"none\"", "encryption = \"passphrase\""),
            None => format!("{toml}\n[wallet]\nencryption = \"passphrase\"\n"),
        };
        assert_eq!(config_text(&dir), expected);
        Node::init_existing_with(&dir, Some(Passphrase::for_unlock(NEW.to_vec()).unwrap()))
            .unwrap();
    }
}

#[test]
fn a_resume_with_the_wrong_passphrase_or_a_tampered_wallet_changes_nothing() {
    let dir = interrupted("e_wrong", Some(E::None));
    let toml = config_text(&dir);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    assert!(run(&dir, &mut TestIo::unlock_pass(b"not it")).is_err());
    assert_eq!(config_text(&dir), toml);
    // One flipped ciphertext bit, trailer recomputed.
    let mut b = wallet.clone();
    b[90] ^= 1;
    let split = b.len() - 32;
    let mut h = blake3::Hasher::new();
    h.update(b"Veltris/wallet-store/1");
    h.update(&b[..split]);
    b[split..].copy_from_slice(h.finalize().as_bytes());
    std::fs::write(dir.join("wallet.vwlt"), &b).unwrap();
    assert!(run(&dir, &mut TestIo::unlock_pass(NEW)).is_err());
    assert_eq!(
        config_text(&dir),
        toml,
        "never a plaintext fallback or a policy change"
    );
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), b);
}

#[test]
fn an_encrypted_wallet_without_policy_off_the_allowlist_is_not_resumable() {
    // Only the plan decides this; the profile here is not allowlisted.
    let other = NetworkProfile {
        id: "veltris-some-future-testnet",
        legacy_plaintext_wallet: false,
        plaintext_wallet_init: false,
        ..testnet::profile()
    };
    assert!(plan(None, &other, WalletFile::Encrypted).is_err());
}

// ---------------- an interruption at every durable step ----------------

#[test]
fn every_interruption_leaves_a_recoverable_state_and_a_retry_finishes() {
    use FaultPoint as P;
    let doc = persistent(&rich_doc());
    for point in [
        P::BeforeBackup,
        P::BackupWrite,
        P::BackupVerify,
        P::AfterBackup,
        P::TempWrite,
        P::TempVerify,
        P::BeforeRename,
        P::AfterRename,
        P::FinalReopen,
        P::ConfigWrite,
        P::ConfigReload,
    ] {
        let dir = plaintext_dir("fault", Some(E::None));
        let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
        let toml = config_text(&dir);
        FAULT.with(|f| f.set(Some(point)));
        let r = run(&dir, &mut TestIo::new_pass(NEW));
        FAULT.with(|f| f.set(None));
        let err = r.expect_err("the injected failure stops it");
        let installed = matches!(
            point,
            P::AfterRename | P::FinalReopen | P::ConfigWrite | P::ConfigReload
        );
        // Never a wallet temp left behind by our own failure.
        assert!(!dir.join("wallet.vwlt.tmp").exists(), "{point:?}");
        if installed {
            assert!(
                matches!(err, MigrateError::Incomplete { .. }),
                "{point:?}: {err:?}"
            );
            assert_eq!(file(&dir), WalletFile::Encrypted, "{point:?}");
            assert_eq!(
                open_encrypted(&dir, NEW),
                doc,
                "{point:?}: the keys are safe"
            );
            assert_eq!(backups(&dir).len(), 1, "{point:?}: the backup exists");
            // The node refuses to start until the policy matches.
            if point != P::ConfigReload {
                assert_eq!(config_text(&dir), toml, "{point:?}");
                assert!(Node::init_existing(&dir).is_err(), "{point:?}");
            }
        } else {
            assert!(
                matches!(err, MigrateError::Unchanged { .. }),
                "{point:?}: {err:?}"
            );
            assert_eq!(
                std::fs::read(dir.join("wallet.vwlt")).unwrap(),
                wallet,
                "{point:?}"
            );
            assert_eq!(config_text(&dir), toml, "{point:?}");
            let expect_backup =
                !matches!(point, P::BeforeBackup | P::BackupWrite | P::BackupVerify);
            assert_eq!(backups(&dir).len(), usize::from(expect_backup), "{point:?}");
            if expect_backup {
                assert_eq!(std::fs::read(&backups(&dir)[0]).unwrap(), wallet);
            }
            Node::init_existing(&dir).unwrap();
        }
        // The retry: a fresh migration, a resume, or nothing left to do. A
        // real retry comes later; here, wait for the next second so the
        // default backup name (to the second) is free again.
        let stamp = utc_stamp();
        while utc_stamp() == stamp {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut io = if installed {
            TestIo::unlock_pass(NEW)
        } else {
            TestIo::new_pass(NEW)
        };
        let again = run(&dir, &mut io).unwrap_or_else(|e| panic!("{point:?}: retry: {e}"));
        match point {
            P::ConfigReload => assert_eq!(again, Outcome::AlreadyEncrypted),
            _ if installed => assert_eq!(again, Outcome::Resumed, "{point:?}"),
            _ => assert!(matches!(again, Outcome::Encrypted { .. }), "{point:?}"),
        }
        assert_eq!(open_encrypted(&dir, NEW), doc, "{point:?}");
        assert_eq!(
            NodeConfig::load(&NodeConfig::path_in(&dir))
                .unwrap()
                .wallet_encryption(),
            Some(E::Passphrase)
        );
        Node::init_existing_with(&dir, Some(Passphrase::for_unlock(NEW.to_vec()).unwrap()))
            .unwrap_or_else(|e| panic!("{point:?}: {e}"));
    }
}

#[test]
fn an_atomic_config_failure_before_or_after_its_rename_is_recoverable() {
    use crate::fs_atomic::{FAULT as CONFIG_FAULT, FaultPoint as C};
    for point in [C::ConfigBeforeRename, C::ConfigAfterRename] {
        let dir = plaintext_dir("cfgfault", Some(E::None));
        let toml = config_text(&dir);
        CONFIG_FAULT.with(|f| f.set(Some(point)));
        let r = run(&dir, &mut TestIo::new_pass(NEW));
        CONFIG_FAULT.with(|f| f.set(None));
        assert!(
            matches!(
                r,
                Err(MigrateError::Incomplete {
                    resumable: true,
                    ..
                })
            ),
            "{point:?}"
        );
        assert!(!dir.join("node.toml.tmp").exists());
        match point {
            C::ConfigBeforeRename => {
                assert_eq!(config_text(&dir), toml, "the old node.toml survives whole");
                assert_eq!(
                    run(&dir, &mut TestIo::unlock_pass(NEW)),
                    Ok(Outcome::Resumed)
                );
            }
            C::ConfigAfterRename => {
                assert!(config_text(&dir).contains("encryption = \"passphrase\""));
                assert_eq!(
                    run(&dir, &mut TestIo::default()),
                    Ok(Outcome::AlreadyEncrypted)
                );
            }
        }
    }
}

// ---------------- the policy edit ----------------

#[test]
fn the_policy_edit_preserves_every_other_byte() {
    let dir = plaintext_dir("text", Some(E::None));
    let path = NodeConfig::path_in(&dir);
    let base = std::fs::read_to_string(&path).unwrap();
    // Comments everywhere, odd spacing, a quoted look-alike, and a trailing
    // comment on the line itself.
    let text = base
        .replace(
            "[wallet]\nencryption = \"none\"",
            "# before the table: encryption = \"none\"\n[wallet]   # the table\n\
             # encryption = \"none\" in a comment\n  encryption   =   \"none\"   # chosen at init",
        )
        .replace(
            "[mining]\n",
            "[mining]\n# a comment in another table: encryption = \"none\"\n",
        );
    let text = text.replace(
        "coinbase_tag = \"veltris-node/1\"",
        "coinbase_tag = \"encryption = 'none'\"",
    );
    assert!(
        text.contains("encryption = 'none'\""),
        "the look-alike is in place"
    );
    std::fs::write(&path, &text).unwrap();
    let original = NodeConfig::from_toml(&text).unwrap();
    let candidate = policy_candidate(&text, &original).unwrap().unwrap();
    let expected = text.replace(
        "  encryption   =   \"none\"   # chosen at init",
        "  encryption   =   \"passphrase\"   # chosen at init",
    );
    assert_eq!(candidate, expected);
    assert_eq!(
        candidate.len(),
        text.len() + "passphrase".len() - "none".len()
    );
    let parsed = NodeConfig::from_toml(&candidate).unwrap();
    let mut want = original.clone();
    want.wallet = Some(WalletSettings {
        encryption: E::Passphrase,
        signing: None,
        boundary: None,
    });
    assert_eq!(parsed, want);
    // Through the command, the file on disk is exactly that.
    run(&dir, &mut TestIo::new_pass(NEW)).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
}

#[test]
fn the_line_edit_touches_only_the_wallet_table_and_refuses_ambiguity() {
    // Another table's key of the same name is not touched.
    let t = "[other]\nencryption = \"none\"\n[wallet]\nencryption = \"none\"\n";
    assert_eq!(
        replace_none_line(t).unwrap(),
        "[other]\nencryption = \"none\"\n[wallet]\nencryption = \"passphrase\"\n"
    );
    // Not the plain form: refused, never guessed.
    for t in [
        "wallet = { encryption = \"none\" }\n",
        "wallet.encryption = \"none\"\n",
        "[wallet]\nencryption = 'none'\n",
        "[wallet]\n\"encryption\" = \"none\"\n",
        "[[wallet]]\nencryption = \"none\"\n",
        "[wallet]\nencryptions = \"none\"\n",
        "[wallet]\nencryption = \"none\" extra\n",
        "[wallet]\nencryption = \"none\"\nencryption = \"none\"\n",
    ] {
        assert!(replace_none_line(t).is_err(), "{t:?}");
    }
    // Header comments and spacing are understood.
    assert!(replace_none_line("[ wallet ] # c\nencryption=\"none\"\n").is_ok());
}

#[test]
fn a_config_the_command_cannot_edit_safely_is_refused_before_anything_is_written() {
    let dir = plaintext_dir("inline", Some(E::None));
    let path = NodeConfig::path_in(&dir);
    let text = config_text(&dir).replace(
        "[wallet]\nencryption = \"none\"\n",
        "[wallet]\nencryption = 'none'\n",
    );
    std::fs::write(&path, &text).unwrap();
    assert_eq!(
        NodeConfig::from_toml(&text).unwrap().wallet_encryption(),
        Some(E::None)
    );
    let mut io = TestIo::new_pass(NEW);
    let err = run(&dir, &mut io).unwrap_err();
    assert!(err.to_string().contains("by hand"), "{err}");
    assert_eq!(io.acks, 0);
    assert!(backups(&dir).is_empty());
    assert_eq!(file(&dir), WalletFile::Plaintext);
    assert_eq!(config_text(&dir), text);
}

// ---------------- ownership ----------------

#[test]
fn ownership_is_kept_or_the_command_refuses() {
    let owner = (1000, 1000);
    assert_eq!(ownership(Some(1000), owner, owner), Ok(Some(owner)));
    assert_eq!(
        ownership(Some(0), owner, owner),
        Ok(Some(owner)),
        "root writes as the owner"
    );
    assert!(
        ownership(Some(1001), owner, owner).is_err(),
        "anyone else refused"
    );
    assert!(
        ownership(Some(0), owner, (1001, 1000)).is_err(),
        "mixed owners refused"
    );
    assert_eq!(ownership(None, owner, owner), Ok(None));
}

#[test]
fn the_default_backup_name_is_the_frozen_form() {
    let s = utc_stamp();
    assert_eq!(s.len(), 16, "{s}");
    assert_eq!(&s[8..9], "T");
    assert!(s.ends_with('Z'));
    assert!(s[..8].bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(BACKUP_PREFIX, "wallet.vwlt.plaintext-backup-");
}

// ---------------------------------------------------------------------------
// WHERE A PLAINTEXT BACKUP MAY GO (cycle 10)
// ---------------------------------------------------------------------------
//
// The only destination check this command used to make was "it does not
// already exist". The directory itself was looked at AFTER the plaintext
// wallet had been written into it, only as a notice, and only on Unix --
// `permissive_parent` is `cfg(unix)` and returns None everywhere else, so on
// WINDOWS there was no destination check at all.
//
// These assert the refusals, the warning, and -- the part that matters most --
// that nothing is written and no passphrase is asked when a destination is
// refused.

/// A directory that publishes its contents is refused BEFORE the
/// acknowledgement, so no plaintext ever reaches it.
#[test]
fn a_published_backup_directory_is_refused_before_anything_is_written() {
    let dir = plaintext_dir("pub_refuse", Some(E::None));
    let out = scratch("pub_refuse_out");
    // Names chosen to exercise each rule. The directories are real, so the
    // refusal cannot be coming from "the parent does not exist".
    let cases: Vec<(PathBuf, &str)> = vec![
        (out.join("OneDrive"), "cloud-synchronised"),
        (out.join("Dropbox"), "cloud-synchronised"),
        (out.join("$Recycle.Bin"), "recycle bin"),
    ];
    for (d, why) in &cases {
        std::fs::create_dir_all(d).unwrap();
        let mut io = TestIo::new_pass(NEW);
        let r = encrypt(
            &dir,
            &Options {
                backup: Some(d.join("wallet-copy")),
            },
            &mut io,
        );
        match r {
            Err(MigrateError::Unchanged { reason, backup }) => {
                assert!(
                    backup.is_none(),
                    "no backup may have been written: {backup:?}"
                );
                assert!(
                    reason.contains(why),
                    "the refusal must say why ({why}): {reason}"
                );
            }
            other => panic!("{d:?} was not refused: {other:?}"),
        }
        assert_eq!(io.acks, 0, "refused before the acknowledgement");
        assert_eq!(io.new_asked, 0, "and before any passphrase was asked");
        assert!(
            std::fs::read_dir(d).unwrap().next().is_none(),
            "{d:?} must be empty"
        );
    }
    // The wallet is untouched by every one of them.
    assert_eq!(file(&dir), WalletFile::Plaintext);
}

/// THE CONTROL. An ordinary directory with none of those names is accepted,
/// so the refusal is about the place and not about every place.
#[test]
fn an_ordinary_backup_directory_is_still_accepted() {
    let dir = plaintext_dir("ord_ok", Some(E::None));
    let original = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let out = scratch("ord_ok_out").join("my-offline-copies");
    std::fs::create_dir_all(&out).unwrap();
    let chosen = out.join("wallet-copy");
    let r = encrypt(
        &dir,
        &Options {
            backup: Some(chosen.clone()),
        },
        &mut TestIo::new_pass(NEW),
    )
    .unwrap();
    assert!(matches!(r, Outcome::Encrypted { ref backup, .. } if *backup == chosen));
    assert_eq!(std::fs::read(&chosen).unwrap(), original);
}

/// A parent that does not exist is refused by name rather than created.
#[test]
fn a_backup_directory_that_does_not_exist_is_refused() {
    let dir = plaintext_dir("nodir", Some(E::None));
    let missing = scratch("nodir_out").join("not-created").join("b");
    let mut io = TestIo::new_pass(NEW);
    match encrypt(
        &dir,
        &Options {
            backup: Some(missing.clone()),
        },
        &mut io,
    ) {
        Err(MigrateError::Unchanged { reason, backup }) => {
            assert!(backup.is_none());
            assert!(reason.contains("is not an existing directory"), "{reason}");
        }
        other => panic!("not refused: {other:?}"),
    }
    assert_eq!(io.acks, 0);
    assert!(!missing.parent().unwrap().exists(), "nothing was created");
}

/// A link in the path is refused on both platforms: it makes the path a
/// redirection rather than a location, and defeats every other check here.
#[test]
fn a_linked_backup_directory_is_refused() {
    let dir = plaintext_dir("link_dir", Some(E::None));
    let out = scratch("link_dir_out");
    let real = out.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = out.join("link");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&real, &link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&real, &link).is_ok();
    if !made {
        // On Windows a symlink needs developer mode or elevation. Say so
        // rather than passing on a link that was never created.
        eprintln!("skipped: this account cannot create a directory symlink");
        return;
    }
    let mut io = TestIo::new_pass(NEW);
    match encrypt(
        &dir,
        &Options {
            backup: Some(link.join("b")),
        },
        &mut io,
    ) {
        Err(MigrateError::Unchanged { reason, backup }) => {
            assert!(backup.is_none());
            assert!(reason.contains("symbolic link or junction"), "{reason}");
        }
        other => panic!("a link was not refused: {other:?}"),
    }
    assert_eq!(io.acks, 0);
    assert!(
        std::fs::read_dir(&real).unwrap().next().is_none(),
        "nothing was written through the link"
    );
}

/// The DEFAULT destination is the wallet's own directory and is never refused
/// by these rules, whatever the data directory is called or wherever it is --
/// the plaintext wallet is already there, so a copy beside it discloses
/// nothing new. This is also what keeps the disposable fixtures usable.
#[test]
fn the_default_backup_beside_the_wallet_is_never_refused() {
    let dir = plaintext_dir("beside", Some(E::None));
    assert!(
        unsafe_backup_destination(
            &dir.join("wallet.vwlt.plaintext-backup-x"),
            &dir.join("wallet.vwlt")
        )
        .is_none()
    );
    let out = encrypt(&dir, &Options { backup: None }, &mut TestIo::new_pass(NEW)).unwrap();
    let written = match out {
        Outcome::Encrypted { backup, .. } => backup,
        other => panic!("{other:?}"),
    };
    assert_eq!(written.parent().unwrap(), dir.as_path());
    assert_eq!(backups(&dir).len(), 1);
}

/// A temporary directory WARNS and does not refuse, and the warning arrives
/// before the acknowledgement -- while the operator can still choose
/// somewhere else.
#[test]
fn a_temporary_backup_directory_warns_before_the_acknowledgement() {
    let dir = plaintext_dir("vol", Some(E::None));
    // scratch() is under the system temp directory by construction.
    let out = scratch("vol_out");
    let mut io = TestIo::new_pass(NEW);
    encrypt(
        &dir,
        &Options {
            backup: Some(out.join("b")),
        },
        &mut io,
    )
    .unwrap();
    assert!(
        io.notices.iter().any(|n| n.contains("temporary directory")),
        "no volatility warning in {:?}",
        io.notices
    );
    assert_eq!(io.acks, 1, "it warned and then asked, rather than refusing");
    // And the order: every notice is emitted before the acknowledgement, so
    // the operator who types the phrase has already been told.
    assert_eq!(
        io.notice_count_at_first_ack,
        Some(io.notices.len()),
        "a notice arrived after the acknowledgement: {:?}",
        io.notices
    );
}

/// The encrypted wallet's temporary file is written BESIDE the wallet, never
/// in a system temporary directory: a staged wallet that lands on another
/// volume cannot be renamed into place atomically, and one that lands in TEMP
/// is a wallet in TEMP.
#[test]
fn the_staging_file_is_beside_the_wallet() {
    let dir = plaintext_dir("staging", Some(E::None));
    let wallet = dir.join("wallet.vwlt");
    let staged = crate::fs_atomic::temp_path(&wallet);
    assert_eq!(staged.parent().unwrap(), dir.as_path());
    assert!(
        staged
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".tmp")
    );
    // And after a completed migration no temporary file is left behind.
    encrypt(&dir, &Options { backup: None }, &mut TestIo::new_pass(NEW)).unwrap();
    assert!(!staged.exists(), "a staging file survived the migration");
}

/// CYCLE 12, Codex finding B4, END TO END: a backup directory that admits
/// another account is refused by `encrypt` itself, before the
/// acknowledgement and before any passphrase, and the wallet is left exactly
/// as it was.
///
/// `unsafe_backup_destination` refuses a destination by NAME and says in its
/// own documentation that it cannot see a permission. `permissive_parent` was
/// the function that could -- and it was `#[cfg(unix)]` with a `None` stub
/// everywhere else, so on Windows the directory a plaintext wallet is written
/// into was never looked at. `w107` covers the new check in isolation; this
/// covers it where it matters, in the command an operator runs.
#[cfg(windows)]
#[test]
fn a_backup_directory_another_account_can_read_is_refused_before_the_passphrase() {
    let dir = plaintext_dir("perm_parent", Some(E::None));
    let out = scratch("perm_parent_out");
    // BUILTIN\Users, by SID because the name is localized.
    let granted = std::process::Command::new("icacls")
        .arg(&out)
        .arg("/grant")
        .arg("*S-1-5-32-545:(OI)(CI)F")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !granted {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        return;
    }

    let wallet = dir.join("wallet.vwlt");
    let before = std::fs::read(&wallet).unwrap();

    let mut io = TestIo::new_pass(NEW);
    match encrypt(
        &dir,
        &Options {
            backup: Some(out.join("b")),
        },
        &mut io,
    ) {
        Err(MigrateError::Unchanged { reason, backup }) => {
            assert!(backup.is_none(), "no backup may be named by a refusal");
            assert!(
                reason.contains("S-1-5-32-545"),
                "the refusal must name the account that could read it: {reason}"
            );
            assert!(
                reason.contains("given away"),
                "and say what the exposure is: {reason}"
            );
        }
        other => panic!("a world-readable backup directory was not refused: {other:?}"),
    }

    // REFUSED BEFORE THE OPERATOR WAS ASKED FOR ANYTHING.
    assert_eq!(io.acks, 0, "refused before the acknowledgement");
    // AND THE WALLET IS BYTE-IDENTICAL. "Preserve existing wallets on every
    // refusal" is the property; this is it measured rather than reasoned.
    assert_eq!(
        std::fs::read(&wallet).unwrap(),
        before,
        "the wallet must be byte-identical after a refusal"
    );
    assert!(
        backups(&dir).is_empty(),
        "no backup was written beside the wallet"
    );
    assert!(
        std::fs::read_dir(&out).unwrap().next().is_none(),
        "and nothing was written into the refused directory"
    );
}

/// THE CONTROL for the test above: the same command, with the backup going
/// somewhere private, succeeds. Without it the refusal could be coming from
/// anything.
#[cfg(windows)]
#[test]
fn the_control_a_private_backup_directory_is_still_accepted() {
    let dir = plaintext_dir("perm_ok", Some(E::None));
    let out = scratch("perm_ok_out");
    let mut io = TestIo::new_pass(NEW);
    let r = encrypt(
        &dir,
        &Options {
            backup: Some(out.join("b")),
        },
        &mut io,
    );
    match r {
        Ok(Outcome::Encrypted { .. }) => {}
        other => {
            panic!("a backup directory private to this account must be accepted, got {other:?}")
        }
    }
}

// ---------------------------------------------------------------------------
// CYCLE 13 — the destination is MADE private rather than warned about
// ---------------------------------------------------------------------------

/// Grant `BUILTIN\Users` full control of `dir`, inheritable. By SID, because
/// the name is localized. False if the grant did not take.
#[cfg(windows)]
fn grant_users(dir: &Path) -> bool {
    std::process::Command::new("icacls")
        .arg(dir)
        .arg("/grant")
        .arg("*S-1-5-32-545:(OI)(CI)F")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// MG610: `wallet encrypt` SUCCEEDS from a wallet directory that admits other
/// accounts, and the plaintext backup does not go into it.
///
/// THIS IS THE GAP CODEX NAMED. Its Cycle 12 words: "W113 proves the exemption
/// and warning, while safe end-to-end encryption from that condition remains
/// unverified." W113 checks the two predicates. Nothing ran the command.
///
/// The old behaviour: the backup was written beside the wallet in the
/// permissive directory, its own access-control list kept it unreadable, and
/// an account the directory admits could delete or REPLACE it. The new
/// behaviour: a directory is created for it, protected from the parent, read
/// back, and refused if it does not check out.
#[cfg(windows)]
#[test]
fn mg610_encryption_from_a_permissive_wallet_directory_secures_its_own_backup() {
    let dir = plaintext_dir("mg610", Some(E::None));
    if !grant_users(&dir) {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        return;
    }
    let user = crate::win_private::current_user().unwrap();
    // THE FIXTURE IS REALLY PERMISSIVE, or the rest of this proves nothing.
    assert!(
        !crate::win_private::observe_dir(&dir, &user)
            .unwrap()
            .foreign_grants
            .is_empty(),
        "the wallet directory must really admit another account"
    );

    let mut io = TestIo::new_pass(NEW);
    let out = encrypt(&dir, &Options::default(), &mut io);
    let backup = match out {
        Ok(Outcome::Encrypted { backup, .. }) => backup,
        other => panic!(
            "encryption must NOT be refused because the wallet's own directory is \
             permissive -- refusing it is what leaves a plaintext wallet in place. Got \
             {other:?}"
        ),
    };

    // THE BACKUP IS NOT IN THE PERMISSIVE DIRECTORY. This is the behaviour
    // change, stated as the assertion it is.
    assert_ne!(
        backup.parent().unwrap(),
        dir.as_path(),
        "the plaintext backup must not be written directly into a directory that admits \
         other accounts"
    );
    assert!(backup.exists(), "and it must exist where it says it is");

    // AND THE DIRECTORY IT IS IN IS PRIVATE AND PROTECTED, read back from the
    // object rather than assumed from the call that made it.
    let bdir = backup.parent().unwrap();
    let o = crate::win_private::observe_dir(bdir, &user).unwrap();
    assert!(
        o.foreign_grants.is_empty(),
        "the backup's directory must admit no other account, got {:?}",
        o.foreign_grants
    );
    assert!(o.protected, "and must not inherit its parent's entries");
    assert_eq!(o.unclassified_aces, 0, "with nothing unclassifiable");

    // THE BACKUP IS THE WALLET, in plaintext, which is the whole point of it.
    let restored = store::load(&backup).unwrap();
    assert_eq!(
        restored,
        persistent(&rich_doc()),
        "the backup must be the wallet"
    );

    // AND THE WALLET IS NOW ENCRYPTED AND OPENS.
    assert_eq!(open_encrypted(&dir, NEW), persistent(&rich_doc()));

    // The operator was still TOLD, because the wallet's own directory is still
    // wrong and this command cannot fix that. The notice is now information
    // rather than the control.
    assert!(
        io.notices.iter().any(|n| n.contains("S-1-5-32-545")),
        "the exposure must still be reported: {:?}",
        io.notices
    );
    assert!(
        io.notices
            .iter()
            .any(|n| n.contains("readable only by you")),
        "and the operator must be told where the backup actually went: {:?}",
        io.notices
    );
}

/// MG611: THE CONTROL. A private wallet directory is untouched by the change:
/// the backup lands beside the wallet under the name it always had.
///
/// Without this, MG610 could be passing because the backup is now always
/// nested, which would be a change to every participant to fix a case that
/// affects some.
#[cfg(windows)]
#[test]
fn mg611_the_control_a_private_wallet_directory_still_backs_up_beside_the_wallet() {
    let dir = plaintext_dir("mg611", Some(E::None));
    let mut io = TestIo::new_pass(NEW);
    let backup = match encrypt(&dir, &Options::default(), &mut io) {
        Ok(Outcome::Encrypted { backup, .. }) => backup,
        other => panic!("a private wallet directory must encrypt normally: {other:?}"),
    };
    assert_eq!(
        backup.parent().unwrap(),
        dir.as_path(),
        "on a private wallet directory the backup must still be written beside the wallet"
    );
    assert_eq!(
        backups(&dir).len(),
        1,
        "exactly one backup, where it always was"
    );
    assert!(
        !io.notices
            .iter()
            .any(|n| n.contains("readable only by you")),
        "and no directory was created for it: {:?}",
        io.notices
    );
}

/// MG612: a refused acknowledgement creates nothing, including the directory
/// that would have sheltered the backup.
///
/// THE ORDER IS THE PROPERTY. The destination is decided before the operator
/// is asked, so the path can be shown to them; it is CREATED after they agree,
/// so a refusal leaves the filesystem as it was. "Preserve existing encrypted
/// wallets on every refusal" is the standing instruction, and an empty
/// directory left behind by a refusal is the beginning of not doing that.
#[cfg(windows)]
#[test]
fn mg612_a_refusal_in_a_permissive_directory_creates_nothing() {
    let dir = plaintext_dir("mg612", Some(E::None));
    if !grant_users(&dir) {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        return;
    }
    let wallet = dir.join("wallet.vwlt");
    let before = std::fs::read(&wallet).unwrap();
    let entries_before = std::fs::read_dir(&dir).unwrap().count();

    let mut io = TestIo {
        refuse_ack: true,
        ..TestIo::new_pass(NEW)
    };
    match encrypt(&dir, &Options::default(), &mut io) {
        Err(MigrateError::Unchanged { backup, .. }) => {
            assert!(backup.is_none(), "a refusal names no backup");
        }
        other => panic!("a refused acknowledgement must refuse the migration: {other:?}"),
    }
    assert_eq!(io.acks, 1, "the operator was asked exactly once");
    assert_eq!(io.new_asked, 0, "and never asked for a passphrase");
    assert_eq!(
        std::fs::read(&wallet).unwrap(),
        before,
        "the wallet must be byte-identical after a refusal"
    );
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        entries_before,
        "and nothing may have been created in the directory -- no backup and no directory \
         for one"
    );
}

/// MG613: AN ORDINARY DIRECTORY IS NOT `SE_DACL_PROTECTED`, which is why
/// `judge_plaintext_destination` must not require that bit.
///
/// This test exists because a comment needed it. The plaintext-destination
/// check refuses a directory that is not owned by this account (cycle 15,
/// Codex Cycle 14 Priority 1) and deliberately does NOT refuse one whose
/// permissions are unprotected, and the reason given was that an ordinary
/// directory has inheritance enabled, so requiring the bit would refuse very
/// nearly every real installation. That was a belief about Windows stated in
/// a comment. Cycle 15's own evidence file argues that a comment asserting a
/// mechanism nobody measured is worse than no comment, so here is the
/// measurement.
///
/// THE CONTROL IS THE SECOND HALF: `create_private_dir` -- the helper used
/// where the bit IS required -- produces a directory that reads as protected
/// on this same host. Without it this test would also pass against an
/// `ObservedDir::protected` that was hard-coded to `false`.
#[cfg(windows)]
#[test]
fn mg613_an_ordinary_directory_is_not_protected_but_a_private_one_is() {
    let dir = scratch("mg613");
    let user = crate::win_private::current_user().unwrap();

    // As an operator makes one: Explorer, `mkdir`, or `create_dir`.
    let ordinary = dir.join("ordinary");
    std::fs::create_dir(&ordinary).unwrap();
    let o = crate::win_private::observe_dir(&ordinary, &user).unwrap();
    assert!(
        !o.protected,
        "an ordinary directory must read as UNPROTECTED -- if this ever fails, the \
         reasoning in `judge_plaintext_destination` is wrong and the bit should be \
         required of a plaintext destination after all"
    );
    assert!(
        o.owner_is_caller,
        "and it must be owned by the account that made it, which is the fact the \
         plaintext-destination check now requires"
    );

    // THE CONTROL: the helper that is used where the bit is required does set it.
    let private = dir.join("private");
    crate::win_private::create_private_dir(&private).unwrap();
    let p = crate::win_private::observe_dir(&private, &user).unwrap();
    assert!(
        p.protected,
        "CONTROL: a directory created private must read as PROTECTED, or the assertion \
         above is measuring a field that is always false"
    );
    assert!(
        p.foreign_grants.is_empty(),
        "CONTROL: and it must grant nobody else"
    );
}

/// MG614: INTERRUPTION ON THE PERMISSIVE-DIRECTORY BRANCH, TESTED SEPARATELY.
///
/// WHY SEPARATELY (cycle 17, Codex Cycle 16: *"Test permissive-parent
/// migration separately from ordinary private-directory migration"*).
/// `every_interruption_leaves_a_recoverable_state_and_a_retry_finishes` runs
/// on a private wallet directory, so it exercises `BackupPlan::AsNamed` and
/// never the `SecuredDir` branch -- the branch that creates a directory
/// before it writes anything, and therefore the only one where an
/// interruption can leave a shelter behind. In Codex's environment the
/// WORKSPACE was permissive, so that test silently ran the other branch and
/// its backup-entry count then failed on the directory rather than on a file.
///
/// WHAT THIS ESTABLISHES AT EVERY BACKUP FAULT POINT:
///
///   * the encrypted wallet is reachable afterwards -- either the original
///     plaintext wallet is byte-for-byte intact, or the wallet is encrypted
///     and opens to the same document. That is the directive's "an
///     interrupted operation preserves the original encrypted wallet or a
///     usable verified recovery copy", asserted rather than assumed.
///   * AN EMPTY BACKUP DIRECTORY IS NOT A SURVIVING KEY FILE. The count that
///     decides whether a partial plaintext backup survived is a count of
///     FILES (`backups`), and the shelter is counted separately
///     (`backup_dirs`) and required to be empty when no backup completed.
///   * a retry finishes.
#[cfg(windows)]
#[test]
fn mg614_an_interrupted_migration_from_a_permissive_directory_leaves_no_key_material() {
    use FaultPoint as P;
    let doc = persistent(&rich_doc());
    // ONLY THE BACKUP POINTS. Everything after the backup is the same code on
    // both branches, and is already covered; what differs here is the
    // destination, which exists only until the backup is written.
    for point in [
        P::BeforeBackup,
        P::BackupWrite,
        P::BackupVerify,
        P::AfterBackup,
    ] {
        let dir = plaintext_dir("mg614", Some(E::None));
        if !grant_users(&dir) {
            eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
            return;
        }
        // THE FIXTURE IS REALLY PERMISSIVE, or this test runs the other
        // branch and establishes nothing about this one -- which is exactly
        // how the ordinary interruption test came to be running this branch
        // without saying so.
        let user = crate::win_private::current_user().unwrap();
        assert!(
            !crate::win_private::observe_dir(&dir, &user)
                .unwrap()
                .foreign_grants
                .is_empty(),
            "{point:?}: the wallet directory must really admit another account"
        );

        let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
        let toml = config_text(&dir);
        FAULT.with(|f| f.set(Some(point)));
        let r = run(&dir, &mut TestIo::new_pass(NEW));
        FAULT.with(|f| f.set(None));
        let err = r.expect_err("the injected failure stops it");
        assert!(
            matches!(err, MigrateError::Unchanged { .. }),
            "{point:?}: a failure at or before the backup leaves the wallet alone: {err:?}"
        );

        // THE ORIGINAL IS INTACT. This is the "or a usable verified recovery
        // copy" half resolved in the first direction: nothing was installed,
        // so the source wallet must be exactly what it was.
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "{point:?}: the original wallet must survive byte for byte"
        );
        assert_eq!(config_text(&dir), toml, "{point:?}");
        assert!(!dir.join("wallet.vwlt.tmp").exists(), "{point:?}");

        // KEY MATERIAL, COUNTED AS FILES. `BeforeBackup`, `BackupWrite` and
        // `BackupVerify` all stop before a backup is complete, and a failed
        // backup is removed through its own handle -- so there must be no
        // plaintext backup file anywhere, including inside the shelter.
        let completed = matches!(point, P::AfterBackup);
        let files = backups(&dir);
        assert_eq!(
            files.len(),
            usize::from(completed),
            "{point:?}: backup FILES present: {files:?}"
        );
        if completed {
            assert_eq!(
                std::fs::read(&files[0]).unwrap(),
                wallet,
                "{point:?}: a completed backup must be the wallet, whole"
            );
        }

        // AND THE SHELTER, COUNTED SEPARATELY. A directory with nothing in it
        // holds no keys; the distinction is the point of this assertion and
        // the reason the old count could not establish what it claimed.
        //
        // NOT VACUOUS: the loop below says nothing if there is no shelter, so
        // the branch this test exists for is required to have run. Only
        // `BeforeBackup` stops before `BackupPlan::prepare` creates it.
        let shelters = backup_dirs(&dir);
        assert_eq!(
            shelters.len(),
            usize::from(point != P::BeforeBackup),
            "{point:?}: the SecuredDir branch must have been taken, or this test is              running the private-directory path and establishing nothing about this              one: {shelters:?}"
        );
        for d in shelters {
            let inside: Vec<_> = std::fs::read_dir(&d)
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            if completed {
                assert_eq!(
                    inside.len(),
                    1,
                    "{point:?}: {} must hold exactly the backup: {inside:?}",
                    d.display()
                );
            } else {
                assert!(
                    inside.is_empty(),
                    "{point:?}: {} survived an interrupted backup and is NOT empty, so \
                     key material outlived the failure: {inside:?}",
                    d.display()
                );
            }
        }

        // The node still starts on the untouched plaintext wallet.
        Node::init_existing(&dir).unwrap();

        // THE RETRY FINISHES. The backup name carries the time to the second,
        // so wait for the next one before asking again.
        let stamp = utc_stamp();
        while utc_stamp() == stamp {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let again = run(&dir, &mut TestIo::new_pass(NEW))
            .unwrap_or_else(|e| panic!("{point:?}: retry: {e}"));
        assert!(
            matches!(again, Outcome::Encrypted { .. }),
            "{point:?}: {again:?}"
        );
        assert_eq!(
            open_encrypted(&dir, NEW),
            doc,
            "{point:?}: and the encrypted wallet opens to the same document"
        );
    }
}
