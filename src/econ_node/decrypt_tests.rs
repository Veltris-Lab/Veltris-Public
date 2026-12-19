//! `wallet decrypt` (M-13 reverse migration): every source state, the
//! encrypted backup, the acknowledgement, one key derivation, and a failure
//! at every step. Synthetic keys and passphrases only.

use super::*;
use crate::econ_node::config::WalletEncryption as E;
use crate::econ_node::migrate::{self, MigrationIo};
use crate::econ_node::{Node, mainnet, testnet};
use crate::econ_wallet_store::kdf_test_seam::derivations;
use crate::econ_wallet_store::{Keyring, WalletCipher};

const PASS: &[u8] = b"synthetic reverse passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let d = std::env::temp_dir().join(format!("vltr_dec_{tag}_{}_{nanos}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Every persistent key kind, labels, a birth height, and a session key.
fn rich_doc() -> WalletDocument {
    let mut keyring = Keyring::new();
    keyring.import_secret([0x61; 32], "spend label");
    let mut other = Keyring::new();
    let watched = other.import_secret([0x62; 32], "x");
    let pubkey = other.get(&watched).unwrap().pubkey.unwrap();
    keyring.import_watch_only(pubkey, "watched");
    keyring.import_watch_only_pkh([0x64; 32], "address only");
    keyring.import_session_secret([0x65; 32], "session");
    WalletDocument {
        network: testnet::ADDRESS_NETWORK,
        chain_id: testnet::CHAIN_ID,
        birth_height: 11,
        keyring,
    }
}

fn persistent(doc: &WalletDocument) -> WalletDocument {
    WalletDocument {
        keyring: doc.keyring.persistent_only(),
        ..doc.clone()
    }
}

fn pass() -> Passphrase {
    Passphrase::for_unlock(PASS.to_vec()).unwrap()
}

/// An initialised directory with an encrypted `rich_doc` wallet and the given
/// policy (`None` = no [wallet] table), with a comment in node.toml.
fn encrypted_dir(tag: &str, policy: Option<E>) -> PathBuf {
    let dir = scratch(tag).join("node");
    Node::init(&dir, Some(E::None)).unwrap();
    let path = dir.join("wallet.vwlt");
    std::fs::remove_file(&path).unwrap();
    let cipher = WalletCipher::create(&pass()).unwrap();
    store::save_encrypted_at(&path, &rich_doc(), &cipher).unwrap();
    set_policy(&dir, policy);
    dir
}

fn set_policy(dir: &Path, policy: Option<E>) {
    let path = NodeConfig::path_in(dir);
    let text = std::fs::read_to_string(&path).unwrap();
    let base = text
        .replace("\n[wallet]\nencryption = \"none\"\n", "\n")
        .replace("\n[wallet]\nencryption = \"passphrase\"\n", "\n");
    let text = match policy {
        Some(p) => format!("{base}\n[wallet]\nencryption = \"{}\"\n", p.as_str()),
        None => base,
    };
    let text = if text.starts_with('#') {
        text
    } else {
        format!("# an operator comment\n{text}")
    };
    std::fs::write(&path, text).unwrap();
    assert_eq!(NodeConfig::load(&path).unwrap().wallet_encryption(), policy);
}

#[derive(Default)]
struct TestIo {
    refuse_ack: bool,
    pass: Option<Vec<u8>>,
    notices: Vec<String>,
    acks: usize,
    asked: usize,
}

impl TestIo {
    fn with(p: &[u8]) -> TestIo {
        TestIo {
            pass: Some(p.to_vec()),
            ..TestIo::default()
        }
    }
}

impl DecryptIo for TestIo {
    fn notice(&mut self, text: &str) {
        self.notices.push(text.to_string());
    }
    fn acknowledge(&mut self) -> Result<(), String> {
        self.acks += 1;
        if self.refuse_ack {
            Err("not acknowledged".into())
        } else {
            Ok(())
        }
    }
    fn unlock_passphrase(&mut self) -> Result<Passphrase, String> {
        self.asked += 1;
        Passphrase::for_unlock(self.pass.clone().ok_or("none")?).map_err(|e| format!("{e:?}"))
    }
}

const FLAG: Options = Options {
    write_plaintext: true,
};

fn run(dir: &Path, io: &mut TestIo) -> Result<Outcome, DecryptError> {
    decrypt(dir, &FLAG, io)
}

fn file(dir: &Path) -> WalletFile {
    wallet_policy::wallet_file(&dir.join("wallet.vwlt")).unwrap()
}

fn listing(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix))
        .collect();
    v.sort();
    v
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    listing(dir, BACKUP_PREFIX)
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

fn wait_next_second() {
    let s = utc_stamp();
    while utc_stamp() == s {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

// ---------------- the source states ----------------

#[test]
fn plan_covers_every_source_state() {
    use WalletFile as F;
    let t = testnet::profile();
    let m = mainnet::profile();
    assert_eq!(plan(Some(E::None), &t, F::Encrypted), Ok(Plan::Decrypt));
    assert_eq!(
        plan(Some(E::None), &t, F::Plaintext),
        Ok(Plan::AlreadyPlaintext)
    );
    assert_eq!(plan(None, &t, F::Plaintext), Ok(Plan::AlreadyPlaintext));
    assert!(
        plan(Some(E::Passphrase), &t, F::Encrypted)
            .unwrap_err()
            .contains("set `encryption")
    );
    assert!(
        plan(Some(E::Passphrase), &t, F::Plaintext)
            .unwrap_err()
            .contains("wallet encrypt")
    );
    assert!(
        plan(None, &t, F::Encrypted)
            .unwrap_err()
            .contains("explicit")
    );
    for p in [None, Some(E::None), Some(E::Passphrase)] {
        assert!(plan(p, &t, F::Missing).is_err());
    }
    // No legacy exception off the allowlist, for either form.
    assert!(plan(None, &m, F::Plaintext).is_err());
    assert!(plan(None, &m, F::Encrypted).is_err());
}

#[test]
fn an_encrypted_wallet_is_decrypted_with_one_derivation_and_node_toml_untouched() {
    let dir = encrypted_dir("ok", Some(E::None));
    let wallet = dir.join("wallet.vwlt");
    let encrypted = std::fs::read(&wallet).unwrap();
    let toml = std::fs::read(NodeConfig::path_in(&dir)).unwrap();
    let before = derivations();
    let mut io = TestIo::with(PASS);
    let out = run(&dir, &mut io).unwrap();
    assert_eq!(derivations() - before, 1, "exactly one key derivation");
    let Outcome::Decrypted { backup } = out else {
        panic!("{out:?}")
    };
    assert_eq!((io.acks, io.asked), (1, 1));
    // The encrypted original, byte for byte, private, beside the wallet.
    assert_eq!(backup.parent(), Some(dir.as_path()));
    assert_eq!(std::fs::read(&backup).unwrap(), encrypted);
    #[cfg(unix)]
    assert_eq!(mode(&backup), 0o600);
    assert_eq!(
        wallet_policy::wallet_file(&backup).unwrap(),
        WalletFile::Encrypted
    );
    // The wallet: plaintext, the same persistent document, no session key.
    assert_eq!(file(&dir), WalletFile::Plaintext);
    #[cfg(unix)]
    assert_eq!(mode(&wallet), 0o600);
    let plain = store::load(&wallet).unwrap();
    assert_eq!(plain, persistent(&rich_doc()));
    assert_eq!(plain.birth_height, 11);
    assert_eq!(plain.keyring.len(), 3);
    for k in rich_doc().keyring.persistent_keys() {
        let got = plain.keyring.get(&k.pkh).unwrap();
        assert_eq!(got.label, k.label);
        assert_eq!(got.pubkey, k.pubkey);
        assert_eq!(
            got.address(testnet::ADDRESS_NETWORK),
            k.address(testnet::ADDRESS_NETWORK)
        );
    }
    // node.toml byte-identical; no temp; no plaintext backup.
    assert_eq!(std::fs::read(NodeConfig::path_in(&dir)).unwrap(), toml);
    assert!(!dir.join("wallet.vwlt.tmp").exists());
    assert!(listing(&dir, "wallet.vwlt.plaintext-backup-").is_empty());
    // The node opens it as a plaintext wallet now, without a passphrase.
    Node::init_existing(&dir).unwrap();
    // The warning was shown, accurately.
    let w = io.notices.join("\n");
    assert!(w.contains("PLAINTEXT") && w.contains("not encryption"));
    assert!(w.contains("cannot securely erase"));
    assert!(!w.to_lowercase().contains("securely erased"));
    // Again: already plaintext, nothing asked or written.
    let mut again = TestIo::default();
    assert_eq!(
        decrypt(&dir, &Options::default(), &mut again),
        Ok(Outcome::AlreadyPlaintext)
    );
    assert_eq!((again.acks, again.asked), (0, 0));
    assert_eq!(backups(&dir).len(), 1);
}

#[test]
fn without_the_flag_or_the_acknowledgement_nothing_is_read_or_written() {
    let dir = encrypted_dir("noflag", Some(E::None));
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let before = derivations();
    let mut io = TestIo::with(PASS);
    let r = decrypt(&dir, &Options::default(), &mut io);
    assert!(r.unwrap_err().to_string().contains("--write-plaintext"));
    assert_eq!(
        (io.acks, io.asked),
        (0, 0),
        "a passphrase is no acknowledgement"
    );
    let mut io = TestIo {
        refuse_ack: true,
        ..TestIo::with(PASS)
    };
    assert!(run(&dir, &mut io).is_err());
    assert_eq!(io.asked, 0, "acknowledgement comes before the passphrase");
    assert_eq!(derivations(), before);
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert!(backups(&dir).is_empty());
}

#[test]
fn a_wrong_passphrase_or_a_tampered_file_refuses_before_any_write() {
    let dir = encrypted_dir("wrong", Some(E::None));
    let path = dir.join("wallet.vwlt");
    let wallet = std::fs::read(&path).unwrap();
    assert!(run(&dir, &mut TestIo::with(b"x")).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), wallet);
    assert!(backups(&dir).is_empty());
    let mut b = wallet.clone();
    b[90] ^= 1;
    let split = b.len() - 32;
    let mut h = blake3::Hasher::new();
    h.update(b"Veltris/wallet-store/1");
    h.update(&b[..split]);
    b[split..].copy_from_slice(h.finalize().as_bytes());
    std::fs::write(&path, &b).unwrap();
    assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b);
    assert!(backups(&dir).is_empty());
    assert!(!dir.join("wallet.vwlt.tmp").exists());
}

#[test]
fn a_wallet_for_another_chain_is_refused() {
    let dir = encrypted_dir("chain", Some(E::None));
    let path = dir.join("wallet.vwlt");
    std::fs::remove_file(&path).unwrap();
    let mut doc = rich_doc();
    doc.chain_id ^= 0x55;
    store::save_encrypted_at(&path, &doc, &WalletCipher::create(&pass()).unwrap()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(backups(&dir).is_empty());
}

#[test]
fn refused_and_no_op_states_write_nothing() {
    // A: passphrase + encrypted.
    let dir = encrypted_dir("a", Some(E::Passphrase));
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = std::fs::read(NodeConfig::path_in(&dir)).unwrap();
    let mut io = TestIo::with(PASS);
    let e = run(&dir, &mut io).unwrap_err();
    assert!(e.to_string().contains("set `encryption = \"none\"`"), "{e}");
    assert_eq!(io.asked, 0);
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert_eq!(
        std::fs::read(NodeConfig::path_in(&dir)).unwrap(),
        toml,
        "never edited"
    );
    // E-legacy: no [wallet] + encrypted.
    let dir = encrypted_dir("elegacy", None);
    assert!(
        run(&dir, &mut TestIo::with(PASS))
            .unwrap_err()
            .to_string()
            .contains("explicit")
    );
    assert_eq!(file(&dir), WalletFile::Encrypted);
    // B: none + plaintext; C: no [wallet] + plaintext — no-ops, no write.
    for policy in [Some(E::None), None] {
        let dir = scratch("bc").join("node");
        Node::init(&dir, Some(E::None)).unwrap();
        set_policy(&dir, policy);
        let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
        let toml = std::fs::read(NodeConfig::path_in(&dir)).unwrap();
        let mut io = TestIo::default();
        assert_eq!(
            decrypt(&dir, &Options::default(), &mut io),
            Ok(Outcome::AlreadyPlaintext)
        );
        assert_eq!((io.acks, io.asked), (0, 0));
        assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
        assert_eq!(std::fs::read(NodeConfig::path_in(&dir)).unwrap(), toml);
        assert!(backups(&dir).is_empty());
    }
    // D: passphrase + plaintext.
    let dir = scratch("d").join("node");
    Node::init(&dir, Some(E::None)).unwrap();
    set_policy(&dir, Some(E::Passphrase));
    assert!(
        run(&dir, &mut TestIo::with(PASS))
            .unwrap_err()
            .to_string()
            .contains("wallet encrypt")
    );
    // F: no wallet; G: no node.toml; H: damaged wallet; I: damaged node.toml.
    let dir = encrypted_dir("f", Some(E::None));
    std::fs::remove_file(dir.join("wallet.vwlt")).unwrap();
    assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
    assert!(!dir.join("wallet.vwlt").exists());
    let g = scratch("g").join("node");
    std::fs::create_dir_all(&g).unwrap();
    assert!(run(&g, &mut TestIo::with(PASS)).is_err());
    assert_eq!(std::fs::read_dir(&g).unwrap().count(), 0);
    let dir = encrypted_dir("h", Some(E::None));
    std::fs::write(dir.join("wallet.vwlt"), b"garbage").unwrap();
    assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), b"garbage");
    let dir = encrypted_dir("i", Some(E::None));
    std::fs::write(NodeConfig::path_in(&dir), b"[wallet\n").unwrap();
    assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
    assert_eq!(file(&dir), WalletFile::Encrypted);
    // A symlinked wallet: refused, never followed.
    #[cfg(unix)]
    {
        let dir = encrypted_dir("link", Some(E::None));
        let real = dir.join("real.vwlt");
        std::fs::rename(dir.join("wallet.vwlt"), &real).unwrap();
        std::os::unix::fs::symlink(&real, dir.join("wallet.vwlt")).unwrap();
        let bytes = std::fs::read(&real).unwrap();
        assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
        assert_eq!(std::fs::read(&real).unwrap(), bytes);
        assert!(backups(&dir).is_empty());
    }
    // A held lock.
    let dir = encrypted_dir("lock", Some(E::None));
    let _held = WalletLock::acquire(&dir.join("wallet.vwlt")).unwrap();
    let mut io = TestIo::with(PASS);
    assert!(
        run(&dir, &mut io)
            .unwrap_err()
            .to_string()
            .contains("in use")
    );
    assert_eq!(io.acks, 0);
}

#[test]
fn a_taken_backup_name_is_refused_before_anything_is_asked() {
    let dir = encrypted_dir("taken", Some(E::None));
    // Occupy every name this second could produce, with a file, a directory
    // and a dangling symlink in turn.
    for kind in 0..3 {
        wait_next_second();
        let name = dir.join(format!("{BACKUP_PREFIX}{}", utc_stamp()));
        match kind {
            0 => std::fs::write(&name, b"keep").unwrap(),
            1 => std::fs::create_dir(&name).unwrap(),
            _ => {
                #[cfg(unix)]
                std::os::unix::fs::symlink(dir.join("nowhere"), &name).unwrap();
                #[cfg(not(unix))]
                std::fs::write(&name, b"keep").unwrap();
            }
        }
        let mut io = TestIo::with(PASS);
        let r = run(&dir, &mut io);
        if utc_stamp() != name.file_name().unwrap().to_string_lossy()[BACKUP_PREFIX.len()..] {
            continue; // the second rolled over mid-test; nothing to assert
        }
        assert!(r.unwrap_err().to_string().contains("never replaces"));
        assert_eq!(io.acks, 0);
        assert_eq!(file(&dir), WalletFile::Encrypted);
    }
    assert!(!dir.join("nowhere").exists());
}

#[test]
fn session_keys_never_reach_the_plaintext_wallet() {
    let dir = encrypted_dir("m1", Some(E::None));
    run(&dir, &mut TestIo::with(PASS)).unwrap();
    let raw = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    assert!(!raw.windows(32).any(|w| w == [0x65; 32]));
    let session_pkh = Keyring::new().import_session_secret([0x65; 32], "s");
    assert!(
        store::load(&dir.join("wallet.vwlt"))
            .unwrap()
            .keyring
            .get(&session_pkh)
            .is_none()
    );
}

// ---------------- a failure at every step ----------------

#[test]
fn every_failure_is_recoverable_and_handled_errors_leave_no_plaintext_temp() {
    use FaultPoint as P;
    let doc = persistent(&rich_doc());
    for point in [
        P::BackupWrite,
        P::BackupVerify,
        P::TempWrite,
        P::TempVerify,
        P::BeforeRename,
        P::AfterRename,
        P::FinalCheck,
    ] {
        let dir = encrypted_dir("fault", Some(E::None));
        let encrypted = std::fs::read(dir.join("wallet.vwlt")).unwrap();
        let toml = std::fs::read(NodeConfig::path_in(&dir)).unwrap();
        FAULT.with(|f| f.set(Some(point)));
        let r = run(&dir, &mut TestIo::with(PASS));
        FAULT.with(|f| f.set(None));
        let err = r.expect_err("the injected failure stops it");
        assert!(
            !dir.join("wallet.vwlt.tmp").exists(),
            "{point:?}: no plaintext temp"
        );
        assert_eq!(
            std::fs::read(NodeConfig::path_in(&dir)).unwrap(),
            toml,
            "{point:?}"
        );
        let installed = matches!(point, P::AfterRename | P::FinalCheck);
        if installed {
            assert!(
                matches!(err, DecryptError::Unverified { .. }),
                "{point:?}: {err:?}"
            );
            assert!(err.to_string().contains("Manual recovery"), "{point:?}");
            assert_eq!(file(&dir), WalletFile::Plaintext, "{point:?}");
            // The encrypted original is kept and opens with the passphrase.
            let b = backups(&dir);
            assert_eq!(b.len(), 1, "{point:?}");
            assert_eq!(std::fs::read(&b[0]).unwrap(), encrypted, "{point:?}");
            let (reopened, _) = store::load_encrypted_for(
                &b[0],
                testnet::ADDRESS_NETWORK,
                testnet::CHAIN_ID,
                &pass(),
            )
            .unwrap();
            assert_eq!(reopened, doc, "{point:?}");
            // No automatic restore: the plaintext stays.
            assert_eq!(
                store::load(&dir.join("wallet.vwlt")).unwrap(),
                doc,
                "{point:?}"
            );
        } else {
            assert!(
                matches!(err, DecryptError::Unchanged { .. }),
                "{point:?}: {err:?}"
            );
            assert_eq!(
                std::fs::read(dir.join("wallet.vwlt")).unwrap(),
                encrypted,
                "{point:?}"
            );
            let expect_backup = !matches!(point, P::BackupWrite | P::BackupVerify);
            assert_eq!(backups(&dir).len(), usize::from(expect_backup), "{point:?}");
            // Still `none` + encrypted: a plain retry finishes it.
            wait_next_second();
            let again = run(&dir, &mut TestIo::with(PASS)).unwrap();
            assert!(matches!(again, Outcome::Decrypted { .. }), "{point:?}");
            assert_eq!(
                store::load(&dir.join("wallet.vwlt")).unwrap(),
                doc,
                "{point:?}"
            );
        }
    }
}

// ---------------- both directions ----------------

struct EncryptIo;

impl MigrationIo for EncryptIo {
    fn notice(&mut self, _text: &str) {}
    fn acknowledge(&mut self, _backup: &Path) -> Result<(), String> {
        Ok(())
    }
    fn new_passphrase(&mut self) -> Result<Passphrase, String> {
        Ok(pass())
    }
    fn unlock_passphrase(&mut self) -> Result<Passphrase, String> {
        Ok(pass())
    }
}

#[test]
fn a_wallet_round_trips_through_encrypt_and_decrypt_unchanged() {
    let dir = scratch("round").join("node");
    Node::init(&dir, Some(E::None)).unwrap();
    store::save_at(&dir.join("wallet.vwlt"), &rich_doc()).unwrap();
    let original = store::load(&dir.join("wallet.vwlt")).unwrap();
    let address = Node::init_existing(&dir).unwrap().1;
    // plaintext -> encrypted
    assert!(matches!(
        migrate::encrypt(&dir, &migrate::Options::default(), &mut EncryptIo).unwrap(),
        migrate::Outcome::Encrypted { .. }
    ));
    assert_eq!(file(&dir), WalletFile::Encrypted);
    // The operator records the opt-out; the node refuses to start meanwhile.
    set_policy(&dir, Some(E::None));
    assert!(Node::init_existing(&dir).is_err());
    // encrypted -> plaintext
    assert!(matches!(
        run(&dir, &mut TestIo::with(PASS)).unwrap(),
        Outcome::Decrypted { .. }
    ));
    assert_eq!(store::load(&dir.join("wallet.vwlt")).unwrap(), original);
    assert_eq!(
        Node::init_existing(&dir).unwrap().1,
        address,
        "same address"
    );
}

#[test]
fn encrypt_still_finishes_its_own_interrupted_state() {
    // `none` + encrypted is decrypt's input, and also an interrupted encrypt:
    // `wallet encrypt` keeps its Stage-5 meaning for it.
    let dir = encrypted_dir("overlap", Some(E::None));
    assert_eq!(
        migrate::encrypt(&dir, &migrate::Options::default(), &mut EncryptIo),
        Ok(migrate::Outcome::Resumed)
    );
    assert_eq!(
        NodeConfig::load(&NodeConfig::path_in(&dir))
            .unwrap()
            .wallet_encryption(),
        Some(E::Passphrase)
    );
    assert_eq!(file(&dir), WalletFile::Encrypted);
    // And decrypt now refuses it (A), until the operator sets `none` again.
    assert!(run(&dir, &mut TestIo::with(PASS)).is_err());
}

// CYCLE 10 PHASE C. The sentence printed immediately before private keys are
// written in the clear has to describe the mechanism that is actually there.
// It has now been wrong twice in opposite directions: cycle 8 found it
// claiming `0600` on a platform with no mode bits, and cycle 10 made its
// replacement ("the file carries only the permissions it inherits from its
// directory") false by giving the file permissions of its own. A test is the
// only thing that makes the third version stay true.
#[test]
fn the_plaintext_warning_describes_this_platform_s_real_protection() {
    let w = plaintext_warning(std::path::Path::new("backup.vwlt"));
    // True on every platform, and the part that must never be softened.
    assert!(w.contains("PLAINTEXT"), "{w}");
    assert!(w.contains("not encryption"), "{w}");
    #[cfg(unix)]
    assert!(w.contains("0600"), "{w}");
    #[cfg(windows)]
    {
        assert!(
            w.contains("only your Windows account may read it"),
            "the warning must state that the file is restricted to this account: {w}"
        );
        assert!(
            w.contains("whatever the folder allows"),
            "and that it does not depend on the folder: {w}"
        );
        // THE CLAIM THAT IS NO LONGER TRUE. Windows files written by this
        // build do not take their permissions from the directory.
        assert!(
            !w.contains("inherits from its directory"),
            "the cycle-8 wording describes behaviour this build no longer has: {w}"
        );
        assert!(!w.contains("no file mode bits"), "{w}");
    }
}

// ---------------------------------------------------------------------------
// CYCLE 13 — decryption will not write plaintext into an unsafe destination
// ---------------------------------------------------------------------------

/// DC610: `wallet decrypt` is REFUSED when the wallet's own directory admits
/// other accounts, before the acknowledgement and before the passphrase, and
/// the encrypted wallet is byte-identical afterwards.
///
/// WHAT WAS WRONG. Codex, Cycle 12: "`econ_node/decrypt.rs::decrypt` also
/// installs a plaintext wallet through the shared staging path." This command
/// had no destination check of any kind -- only `permissive_parent` on the
/// encrypted backup, as a notice, and that notice was emitted AFTER the backup
/// had already been written. The one command whose purpose is to put
/// unencrypted keys on disk was the one that never looked at where they were
/// going.
///
/// WHY THIS REFUSES WHERE `wallet encrypt` DOES NOT, which is the part worth
/// understanding. Refusing to encrypt leaves the participant on a PLAINTEXT
/// wallet, so the refusal causes the exposure it means to prevent -- that is
/// why `encrypt` exempts the wallet's own directory and secures the backup's
/// destination instead. Refusing to decrypt leaves the wallet ENCRYPTED. There
/// is nothing traded away, so this one fails closed.
#[cfg(windows)]
#[test]
fn dc610_decryption_into_a_permissive_wallet_directory_is_refused() {
    let dir = encrypted_dir("dc610", Some(E::None));
    let granted = std::process::Command::new("icacls")
        .arg(&dir)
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

    let mut io = TestIo::with(PASS);
    match run(&dir, &mut io) {
        Err(DecryptError::Unchanged { reason, backup }) => {
            assert!(
                backup.is_none(),
                "a refusal before anything was written names no backup"
            );
            assert!(
                reason.contains("S-1-5-32-545"),
                "the refusal must name the account that could reach it: {reason}"
            );
            assert!(
                reason.contains("ENCRYPTED"),
                "and must say that refusing leaves the wallet encrypted, which is why it \
                 refuses: {reason}"
            );
        }
        other => panic!(
            "writing a plaintext wallet into a directory that admits other accounts must be \
             refused: {other:?}"
        ),
    }

    // REFUSED BEFORE THE OPERATOR WAS ASKED FOR ANYTHING. A destination check
    // that runs after the acknowledgement has taken the operator's agreement
    // for something it then refuses, and after the passphrase it has read a
    // secret it had no use for.
    assert_eq!(io.acks, 0, "refused before the acknowledgement");
    assert_eq!(io.asked, 0, "and before the passphrase");

    // AND THE WALLET IS BYTE-IDENTICAL, which is the standing instruction
    // measured rather than reasoned.
    assert_eq!(
        std::fs::read(&wallet).unwrap(),
        before,
        "the encrypted wallet must be byte-identical after a refusal"
    );
    assert!(
        listing(&dir, "wallet.vwlt.plaintext-backup-").is_empty(),
        "and no backup may have been written"
    );
    assert!(
        !crate::fs_atomic::temp_path(&wallet).exists(),
        "and no staging file may be left holding plaintext"
    );
}

/// DC611: THE CONTROL. The same command, in a directory private to this
/// account, still decrypts. Without it the refusal above could be coming from
/// anything.
#[cfg(windows)]
#[test]
fn dc611_the_control_a_private_wallet_directory_still_decrypts() {
    let dir = encrypted_dir("dc611", Some(E::None));
    let mut io = TestIo::with(PASS);
    match run(&dir, &mut io) {
        Ok(Outcome::Decrypted { .. }) => {}
        other => panic!("a private wallet directory must decrypt normally: {other:?}"),
    }
    assert_eq!(io.acks, 1, "and the operator was asked");
}

/// DC612: the binding check reads the destination's CURRENT state through the
/// handle the install will use, not a snapshot taken earlier.
///
/// THE FINDING (Codex Cycle 13): *"`econ_node/decrypt.rs::decrypt` adds a
/// refusal for an unsafe location, but the check does not bind the subsequent
/// plaintext install to the checked destination."* The early refusal resolves a
/// path; the install resolved it again. Between the two, the directory could
/// be a different object, or the same object with different permissions.
///
/// `decrypt` now asks the question a second time, of the directory handle
/// `stage` has held since before the temporary file existed. This drives that
/// predicate directly and shows it is LIVE: the handle is opened while the
/// directory is private, the directory is then widened, and the same handle
/// now refuses. A check that had cached its answer at open time would not.
#[cfg(windows)]
#[test]
fn dc612_the_destination_check_through_the_held_handle_sees_a_later_widening() {
    let d = scratch("dc612");
    let dir = d.join("data");
    let wallet = dir.join("wallet.vwlt");

    // Private to this account, and protected, as `init` leaves it.
    //
    // CYCLE 16: created private in ONE step rather than created wide and then
    // narrowed. `set_dir_owner_only` is gone -- narrowing an existing
    // directory is the operation Codex's cycle-15 review showed cannot make a
    // directory trustworthy, and it had no caller left outside this line.
    crate::win_private::create_private_dir(&dir).unwrap();

    // THE HANDLE IS OPENED NOW, while the directory is acceptable.
    let handle = crate::win_nt::open_dir(&dir).unwrap();
    assert!(
        migrate::unsafe_plaintext_destination_handle(&handle, &wallet).is_none(),
        "CONTROL: a private destination must be accepted through the handle -- a check \
         that refused this would refuse every decryption"
    );
    // And the path entry point must agree, or there are two policies.
    assert!(
        migrate::unsafe_plaintext_destination(&wallet).is_none(),
        "the two entry points must agree on the same directory"
    );

    // NOW WIDEN IT, with the handle still open.
    let granted = std::process::Command::new("icacls")
        .arg(&dir)
        .arg("/grant")
        .arg("*S-1-5-32-545:(OI)(CI)F")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !granted {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        let _ = std::fs::remove_dir_all(&d);
        return;
    }

    // THE SAME HANDLE MUST NOW REFUSE.
    let reason = migrate::unsafe_plaintext_destination_handle(&handle, &wallet).expect(
        "a destination that has been widened since the handle was opened must be refused: \
         the check is about the object's state now, not about when it was opened",
    );
    assert!(
        reason.contains("grants access to") || reason.contains("other than you"),
        "the refusal must name what it found, got: {reason}"
    );
    assert!(
        reason.contains("ENCRYPTED"),
        "and it must say the wallet is left encrypted, which is the safer outcome and the \
         whole reason this is a refusal: {reason}"
    );
    // And both entry points still agree.
    assert!(
        migrate::unsafe_plaintext_destination(&wallet).is_some(),
        "the path entry point must refuse it too"
    );
    drop(handle);
    let _ = std::fs::remove_dir_all(&d);
}
