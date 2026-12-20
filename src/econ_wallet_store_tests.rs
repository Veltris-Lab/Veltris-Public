// Tests for wallet key material and persistent wallet storage (Phase 115).
// Included from econ_wallet_store.rs via `include!`, so `super::*` is in scope.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const CHAIN_ID: u32 = 0x564C_5454;

/// A directory no other run can collide with — the process id alone is not
/// enough, because Windows recycles pids and these directories outlive the run.
fn tmpdir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_wstore_{tag}_{}_{}_{}",
        std::process::id(),
        nanos,
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn doc_with(keys: usize) -> WalletDocument {
    let mut keyring = Keyring::new();
    for i in 0..keys {
        keyring.import_secret([i as u8 + 1; 32], &format!("key-{i}"));
    }
    WalletDocument {
        network: AddressNetwork::Testnet,
        chain_id: CHAIN_ID,
        birth_height: 0,
        keyring,
    }
}

// ============================== positive ==============================

#[test]
fn generate_produces_a_usable_distinct_key() {
    let mut kr = Keyring::new();
    let a = kr.generate("a");
    let b = kr.generate("b");
    assert_ne!(a, b, "the CSPRNG must not repeat");
    assert_eq!(kr.len(), 2);
    let key = kr.get(&a).unwrap();
    assert!(key.is_spendable());
    assert_eq!(key.kind(), KeyKind::Spendable);
    // The identifier is the consensus pkh of the public key.
    assert_eq!(key.pkh, pubkey_hash(&key.pubkey.unwrap()));
    // And it signs.
    let sig = {
        use ed25519_dalek::Signer;
        key.secret().unwrap().signing_key().sign(b"message")
    };
    use ed25519_dalek::Verifier;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(&key.pubkey.unwrap()).unwrap();
    assert!(vk.verify(b"message", &sig).is_ok());
}

#[test]
fn import_derives_the_same_public_key_and_pkh() {
    let mut kr = Keyring::new();
    let pkh = kr.import_secret([42u8; 32], "imported");
    let expected_pub = ed25519_dalek::SigningKey::from_bytes(&[42u8; 32])
        .verifying_key()
        .to_bytes();
    let key = kr.get(&pkh).unwrap();
    assert_eq!(key.pubkey, Some(expected_pub));
    assert_eq!(key.pkh, pubkey_hash(&expected_pub));
    assert_eq!(pkh, key.pkh);
}

#[test]
fn watch_only_keys_are_tracked_but_not_spendable() {
    let mut kr = Keyring::new();
    let pubkey = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32])
        .verifying_key()
        .to_bytes();
    let pkh = kr.import_watch_only(pubkey, "watch");
    let key = kr.get(&pkh).unwrap();
    assert_eq!(key.kind(), KeyKind::WatchOnlyPubkey);
    assert!(!key.is_spendable());
    assert!(key.secret().is_none());
    assert!(kr.owns(&pkh));
}

#[test]
fn a_key_address_round_trips() {
    let mut kr = Keyring::new();
    let pkh = kr.import_secret([9u8; 32], "k");
    let key = kr.get(&pkh).unwrap();
    let addr = key.address(AddressNetwork::Testnet);
    assert_eq!(addr.pkh(), pkh);
    assert_eq!(Address::decode(&addr.encode()).unwrap(), addr);
}

#[test]
fn store_round_trips_exactly() {
    let dir = tmpdir("rt");
    let path = dir.join("wallet.vwlt");
    let doc = doc_with(3);
    save_at(&path, &doc).unwrap();
    let back = load(&path).unwrap();
    assert_eq!(back, doc);
    assert_eq!(back.keyring.len(), 3);
    for k in back.keyring.keys() {
        assert!(k.is_spendable());
    }
}

#[test]
fn restart_reopens_the_same_keys() {
    let dir = tmpdir("restart");
    let path = dir.join("wallet.vwlt");
    let doc = doc_with(2);
    let before: Vec<[u8; 32]> = doc.keyring.pkhs();
    save_at(&path, &doc).unwrap();
    drop(doc);
    // A fresh "process": load from disk only.
    let reopened = load_for(&path, AddressNetwork::Testnet, CHAIN_ID).unwrap();
    assert_eq!(reopened.keyring.pkhs(), before);
    assert_eq!(reopened.chain_id, CHAIN_ID);
    assert_eq!(reopened.network, AddressNetwork::Testnet);
}

#[test]
fn backup_export_and_restore_preserves_key_material() {
    let dir = tmpdir("backup");
    let path = dir.join("wallet.vwlt");
    let backup = dir.join("backup.vwlt");
    let doc = doc_with(4);
    save_at(&path, &doc).unwrap();
    // Export = write the same canonical document elsewhere.
    let loaded = load(&path).unwrap();
    save_at(&backup, &loaded).unwrap();
    // Destroy the original and restore from the backup.
    std::fs::remove_file(&path).unwrap();
    let restored = load(&backup).unwrap();
    save_at(&path, &restored).unwrap();
    let final_doc = load(&path).unwrap();
    assert_eq!(final_doc, doc);
    for k in final_doc.keyring.keys() {
        assert!(k.is_spendable(), "a restored key must still be able to sign");
    }
}

#[test]
fn a_mixed_keyring_round_trips_deterministically() {
    let mut kr = Keyring::new();
    kr.import_secret([1u8; 32], "spendable");
    let pubkey = ed25519_dalek::SigningKey::from_bytes(&[2u8; 32])
        .verifying_key()
        .to_bytes();
    kr.import_watch_only(pubkey, "watch");
    let doc = WalletDocument {
        network: AddressNetwork::Devnet,
        chain_id: 7,
        birth_height: 12,
        keyring: kr,
    };
    let a = doc.encode();
    let b = doc.encode();
    assert_eq!(a, b, "encoding must be deterministic");
    let back = WalletDocument::decode(&a).unwrap();
    assert_eq!(back, doc);
    assert_eq!(back.birth_height, 12);
    let spendable = back.keyring.keys().filter(|k| k.is_spendable()).count();
    assert_eq!(spendable, 1);
}

#[test]
fn atomic_save_leaves_no_temporary_behind() {
    let dir = tmpdir("atomic");
    let path = dir.join("wallet.vwlt");
    save_at(&path, &doc_with(1)).unwrap();
    save_at(&path, &doc_with(2)).unwrap();
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    assert!(!PathBuf::from(tmp).exists());
    assert_eq!(load(&path).unwrap().keyring.len(), 2);
}

// ============================== negative ==============================

#[test]
fn duplicate_import_is_idempotent_and_never_loses_a_secret() {
    let mut kr = Keyring::new();
    let pkh = kr.import_secret([3u8; 32], "first");
    let again = kr.import_secret([3u8; 32], "second");
    assert_eq!(pkh, again);
    assert_eq!(kr.len(), 1, "the same key must not be stored twice");

    // A later watch-only import of the same key must not downgrade it.
    let pubkey = kr.get(&pkh).unwrap().pubkey.unwrap();
    kr.import_watch_only(pubkey, "watch");
    assert_eq!(kr.len(), 1);
    assert!(
        kr.get(&pkh).unwrap().is_spendable(),
        "a watch-only import must never discard a private key"
    );
}

#[test]
fn a_corrupted_store_is_detected() {
    let dir = tmpdir("corrupt");
    let path = dir.join("wallet.vwlt");
    save_at(&path, &doc_with(2)).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    let i = bytes.len() / 2;
    bytes[i] ^= 0xff;
    std::fs::write(&path, &bytes).unwrap();
    match load(&path) {
        Err(WalletStoreError::Corrupt(_)) => {}
        other => panic!("expected corruption, got {other:?}"),
    }
}

#[test]
fn a_flipped_integrity_digest_is_detected() {
    let doc = doc_with(1);
    let mut bytes = doc.encode();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    match WalletDocument::decode(&bytes) {
        Err(WalletStoreError::Corrupt(_)) => {}
        other => panic!("expected corruption, got {other:?}"),
    }
}

#[test]
fn a_tampered_public_key_is_rejected() {
    let doc = doc_with(1);
    let mut bytes = doc.encode();
    // The first key's pubkey starts after the header + kind + secret.
    let at = HEADER_LEN + 1 + 32;
    bytes[at] ^= 0xff;
    // Re-seal so the integrity digest passes and only the key mismatch remains.
    let split = bytes.len() - INTEGRITY_LEN;
    let mut h = blake3::Hasher::new();
    h.update(TAG_STORE);
    h.update(&bytes[..split]);
    bytes[split..].copy_from_slice(h.finalize().as_bytes());
    match WalletDocument::decode(&bytes) {
        Err(WalletStoreError::Corrupt(m)) => {
            assert!(m.contains("public key"), "unexpected message: {m}")
        }
        other => panic!("expected a key mismatch, got {other:?}"),
    }
}

#[test]
fn an_unsupported_version_is_rejected() {
    let doc = doc_with(1);
    let mut bytes = doc.encode();
    bytes[4..8].copy_from_slice(&99u32.to_le_bytes());
    assert_eq!(
        WalletDocument::decode(&bytes).unwrap_err(),
        WalletStoreError::UnsupportedVersion {
            got: 99,
            expected: STORE_VERSION,
        }
    );
}

#[test]
fn bad_magic_and_truncation_are_distinct() {
    let doc = doc_with(1);
    let mut bytes = doc.encode();
    let full = bytes.len();
    bytes[0] = b'X';
    assert_eq!(
        WalletDocument::decode(&bytes).unwrap_err(),
        WalletStoreError::BadMagic
    );
    let short = doc.encode();
    match WalletDocument::decode(&short[..HEADER_LEN]) {
        Err(WalletStoreError::Truncated { available, .. }) => assert_eq!(available, HEADER_LEN),
        other => panic!("expected truncation, got {other:?}"),
    }
    assert!(full > HEADER_LEN);
}

#[test]
fn a_wrong_network_or_chain_is_refused() {
    let dir = tmpdir("wrongnet");
    let path = dir.join("wallet.vwlt");
    save_at(&path, &doc_with(1)).unwrap();
    assert_eq!(
        load_for(&path, AddressNetwork::Mainnet, CHAIN_ID).unwrap_err(),
        WalletStoreError::WrongNetwork {
            expected: AddressNetwork::Mainnet,
            got: AddressNetwork::Testnet,
        }
    );
    assert_eq!(
        load_for(&path, AddressNetwork::Testnet, 1234).unwrap_err(),
        WalletStoreError::WrongChainId {
            expected: 1234,
            got: CHAIN_ID,
        }
    );
}

#[test]
fn an_oversized_file_is_refused_without_being_read() {
    let dir = tmpdir("toolarge");
    let path = dir.join("wallet.vwlt");
    let big = vec![0u8; (MAX_WALLET_FILE_BYTES + 1) as usize];
    std::fs::write(&path, &big).unwrap();
    match load(&path) {
        Err(WalletStoreError::TooLarge { got, max }) => {
            assert_eq!(got, MAX_WALLET_FILE_BYTES + 1);
            assert_eq!(max, MAX_WALLET_FILE_BYTES);
        }
        other => panic!("expected a size refusal, got {other:?}"),
    }
}

#[test]
fn an_oversized_label_is_rejected() {
    let doc = doc_with(1);
    let mut bytes = doc.encode();
    let at = HEADER_LEN + 1 + 32 + 32 + 32;
    bytes[at..at + 4].copy_from_slice(&(MAX_LABEL_BYTES as u32 + 1).to_le_bytes());
    let split = bytes.len() - INTEGRITY_LEN;
    let mut h = blake3::Hasher::new();
    h.update(TAG_STORE);
    h.update(&bytes[..split]);
    bytes[split..].copy_from_slice(h.finalize().as_bytes());
    match WalletDocument::decode(&bytes) {
        Err(WalletStoreError::Corrupt(m)) => assert!(m.contains("label"), "{m}"),
        other => panic!("expected a label refusal, got {other:?}"),
    }
}

#[test]
fn lock_contention_is_reported() {
    let dir = tmpdir("lock");
    let path = dir.join("wallet.vwlt");
    let first = WalletLock::acquire(&path).unwrap();
    match WalletLock::acquire(&path) {
        Err(WalletStoreError::LockContention(_)) => {}
        other => panic!("expected lock contention, got {other:?}"),
    }
    drop(first);
    // Released: the lock can be taken again.
    let again = WalletLock::acquire(&path);
    assert!(again.is_ok(), "{again:?}");
}

/// Phase 127 M3R / PE-5. A wallet lock file left behind by a killed pre-M3R
/// process must not lock the operator out of their own wallet.
#[test]
fn a_wallet_lock_file_left_by_a_pre_m3r_release_does_not_block_opening() {
    let dir = tmpdir("legacylock");
    let path = dir.join("wallet.vwlt");
    std::fs::write(dir.join("wallet.vwlt.lock"), b"424242").unwrap();

    let lock = WalletLock::acquire(&path);
    assert!(lock.is_ok(), "a stale sentinel must be inert: {lock:?}");
}

// ============================== security ==============================

#[test]
fn secrets_never_appear_in_debug_output() {
    let secret_bytes = [0xABu8; 32];
    let secret_hex = hex::encode(secret_bytes);
    let mut kr = Keyring::new();
    let pkh = kr.import_secret(secret_bytes, "label");
    let key = kr.get(&pkh).unwrap();

    let rendered = format!("{:?} {:?} {:?}", key.secret().unwrap(), key, kr);
    assert!(
        !rendered.contains(&secret_hex),
        "a private key leaked into Debug output"
    );
    assert!(!rendered.to_lowercase().contains(&secret_hex.to_lowercase()));
    assert!(rendered.contains("<redacted>"));
    // The public identity is still visible (it is not secret).
    assert!(rendered.contains(&hex::encode(key.pubkey.unwrap())));

    // Documents and errors must be equally safe.
    let doc = WalletDocument {
        network: AddressNetwork::Testnet,
        chain_id: CHAIN_ID,
        birth_height: 0,
        keyring: kr,
    };
    let d = format!("{doc:?}");
    assert!(!d.contains(&secret_hex));
    let e = WalletStoreError::Corrupt(format!("{doc:?}"));
    assert!(!format!("{e} {e:?}").contains(&secret_hex));
}

#[test]
fn store_bytes_hold_the_secret_but_debug_of_the_error_does_not() {
    // The file itself necessarily contains the key (it is the wallet); what must
    // never happen is that key reaching a rendered string.
    let secret_bytes = [0x5Au8; 32];
    let mut kr = Keyring::new();
    kr.import_secret(secret_bytes, "k");
    let doc = WalletDocument {
        network: AddressNetwork::Testnet,
        chain_id: CHAIN_ID,
        birth_height: 0,
        keyring: kr,
    };
    let bytes = doc.encode();
    assert!(
        bytes.windows(32).any(|w| w == secret_bytes),
        "the stored file is expected to carry the key"
    );
    // Every error this module can produce for that file is secret-free.
    let mut broken = bytes.clone();
    broken[HEADER_LEN] = 9; // unknown key kind
    let split = broken.len() - INTEGRITY_LEN;
    let mut h = blake3::Hasher::new();
    h.update(TAG_STORE);
    h.update(&broken[..split]);
    broken[split..].copy_from_slice(h.finalize().as_bytes());
    let err = WalletDocument::decode(&broken).unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(!text.contains(&hex::encode(secret_bytes)));
}

// ============================== property ==============================

#[test]
fn property_document_round_trip_for_many_keyrings() {
    for n in 0..12usize {
        let doc = doc_with(n);
        let bytes = doc.encode();
        let back = WalletDocument::decode(&bytes).unwrap();
        assert_eq!(back, doc);
        assert_eq!(back.encode(), bytes, "encoding is canonical");
    }
}

#[test]
fn property_key_order_is_independent_of_import_order() {
    let seeds: Vec<u8> = (1..=8u8).collect();
    let mut forward = Keyring::new();
    for s in &seeds {
        forward.import_secret([*s; 32], "k");
    }
    let mut reverse = Keyring::new();
    for s in seeds.iter().rev() {
        reverse.import_secret([*s; 32], "k");
    }
    assert_eq!(forward.pkhs(), reverse.pkhs());
    let a = WalletDocument {
        network: AddressNetwork::Testnet,
        chain_id: CHAIN_ID,
        birth_height: 0,
        keyring: forward,
    };
    let b = WalletDocument {
        network: AddressNetwork::Testnet,
        chain_id: CHAIN_ID,
        birth_height: 0,
        keyring: reverse,
    };
    assert_eq!(a.encode(), b.encode());
}

#[test]
fn property_every_truncation_prefix_is_refused_without_panicking() {
    let bytes = doc_with(3).encode();
    for cut in 0..bytes.len() {
        let r = WalletDocument::decode(&bytes[..cut]);
        assert!(r.is_err(), "a truncated file must never decode ({cut})");
    }
    assert!(WalletDocument::decode(&bytes).is_ok());
}

// ---- H-6: a secret file is private from the instant it exists ----

/// CYCLE 21, PRIORITY 6: A BACKUP IS A WALLET FILE, SO IT IS LOCKED LIKE ONE.
///
/// `export_backup` wrote a complete wallet file to an ARBITRARY destination
/// while this process held only the lock for its OWN wallet. A backup aimed at
/// another wallet's path therefore overwrote a file that a different process
/// could be holding the lock for, and the locking protocol never saw it -- the
/// low-level writer took a bare path and no lock. See `evidence/174`.
///
/// DELIBERATELY OUTSIDE `mod h6`, AND THIS IS THE SECOND THING THIS TEST
/// MEASURED. It was first written inside that module, which is
/// `#[cfg(unix)]` -- so on the platform this client ships on it did not
/// compile, did not run, and reported nothing, while a filtered run looked
/// clean because the name simply was not there. A Priority 6 gate that cannot
/// execute is NOT VERIFIED however green the run is.
///
/// THIS IS NOT A SECOND SECURITY PRINCIPAL AND IS NOT OFFERED AS ONE. The
/// lock held below is held by this same account, contending for the same
/// file, which is exactly what a wallet lock is for. The foreign-account gate
/// stays NOT VERIFIED and needs a second principal this host does not have.
#[test]
fn p6_a_backup_cannot_overwrite_a_wallet_file_another_process_is_using() {
    /// The secret whose bytes mark a plaintext wallet file as this wallet's.
    const P6_MARK: [u8; 32] = [0x5A; 32];
    fn holds_the_mark(p: &Path) -> bool {
        std::fs::read(p)
            .unwrap()
            .windows(P6_MARK.len())
            .any(|w| w == P6_MARK)
    }

    let dir = tmpdir("p6_backup_lock");
    let mut w =
        crate::econ_wallet::Wallet::open(&dir.join("wallet.vwlt"), AddressNetwork::Testnet, CHAIN_ID)
            .unwrap();
    w.import_private_key(P6_MARK, "throwaway").unwrap();

    // A SECOND WALLET FILE, IN USE.
    let other = dir.join("other-wallet.vwlt");
    save_at(&other, &doc_with(7)).unwrap();
    let before = std::fs::read(&other).unwrap();
    assert!(
        !holds_the_mark(&other),
        "the file that is there must not already look like this wallet's"
    );
    let held = WalletLock::acquire(&other).unwrap();

    let refused = w.export_backup(&other);
    assert!(
        matches!(refused, Err(crate::econ_wallet::WalletError::LockContention)),
        "a backup aimed at a wallet file in use must be refused: {refused:?}"
    );
    // A REFUSAL THAT STILL WROTE IS NOT A REFUSAL. The bytes are compared, not
    // the error.
    assert_eq!(
        std::fs::read(&other).unwrap(),
        before,
        "the destination was overwritten anyway"
    );

    // THE CONTROL. With the lock released, THE SAME CALL on THE SAME PATH
    // writes -- so the refusal above measures the lock and not a function that
    // declines to write anywhere.
    drop(held);
    w.export_backup(&other).unwrap();
    assert_ne!(std::fs::read(&other).unwrap(), before, "the control did not write");
    assert!(
        holds_the_mark(&other),
        "the backup must be THIS wallet's document, not the file that was there"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
mod h6 {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    /// Throwaway key material, recognisable on disk (the file is plaintext).
    const MARK: [u8; 32] = [0x5A; 32];
    /// Set only in the child process `in_child_with_umask` starts.
    const PROBE: &str = "VELTRIS_H6_UMASK_PROBE";

    fn mode(p: &Path) -> u32 {
        std::fs::symlink_metadata(p).unwrap().mode() & 0o777
    }

    fn marked_doc() -> WalletDocument {
        let mut keyring = Keyring::new();
        keyring.import_secret(MARK, "throwaway");
        WalletDocument {
            network: AddressNetwork::Testnet,
            chain_id: CHAIN_ID,
            birth_height: 0,
            keyring,
        }
    }

    fn holds_mark(p: &Path) -> bool {
        std::fs::read(p).unwrap().windows(32).any(|w| w == MARK)
    }

    /// Save `rounds` times while a watcher opens each new temp file the moment it
    /// appears (inotify) and records its mode at that instant. Returns the modes.
    fn race(dir: &Path, rounds: usize) -> Vec<u32> {
        let doc = marked_doc();
        race_with(dir, rounds, |path| save_at(path, &doc).unwrap())
    }

    /// [`race`] with the save done by `save_once`, for the encrypted form.
    fn race_with(dir: &Path, rounds: usize, save_once: impl Fn(&Path)) -> Vec<u32> {
        use std::ffi::CString;
        use std::os::fd::FromRawFd;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let path = dir.join("wallet.vwlt");
        let stop = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));
        let watcher = {
            let (dir, stop, ready) = (dir.to_path_buf(), Arc::clone(&stop), Arc::clone(&ready));
            std::thread::spawn(move || {
                let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
                assert!(fd >= 0);
                let d = CString::new(dir.to_str().unwrap()).unwrap();
                assert!(unsafe { libc::inotify_add_watch(fd, d.as_ptr(), libc::IN_CREATE) } >= 0);
                ready.store(true, Ordering::SeqCst);
                let tmp = CString::new(dir.join("wallet.vwlt.tmp").to_str().unwrap()).unwrap();
                let mut modes = Vec::new();
                let mut buf = [0u8; 4096];
                while !stop.load(Ordering::SeqCst) {
                    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n <= 0 {
                        std::hint::spin_loop();
                        continue;
                    }
                    let f = unsafe { libc::open(tmp.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
                    if f >= 0 {
                        let file = unsafe { File::from_raw_fd(f) };
                        modes.push(file.metadata().unwrap().mode() & 0o777);
                    }
                }
                unsafe { libc::close(fd) };
                modes
            })
        };
        while !ready.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        for _ in 0..rounds {
            save_once(&path);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.store(true, Ordering::SeqCst);
        watcher.join().unwrap()
    }

    /// The umask is process-wide, so it is changed only here, in a child process
    /// running just this test (see `in_child_with_umask`). In the shared test run
    /// the variable is unset and this returns at once.
    #[test]
    fn h6_child_probe() {
        let Ok(m) = std::env::var(PROBE) else {
            return;
        };
        let umask = u32::from_str_radix(&m, 8).unwrap();
        unsafe { libc::umask(umask as libc::mode_t) };
        let dir = tmpdir("h6_probe");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The creation primitive, observed before any chmod could run.
        let p = dir.join("probe.tmp");
        let f = create_secret_file(&p).unwrap();
        assert_eq!(mode(&p), 0o600, "umask {m}: private at creation");
        drop(f);
        // A watcher racing every save never sees a group- or world-readable temp.
        let modes = race(&dir, 1_500);
        assert!(!modes.is_empty(), "the watcher caught temp files");
        assert!(modes.iter().all(|&md| md == 0o600), "umask {m}: modes seen {modes:?}");
        assert_eq!(mode(&dir.join("wallet.vwlt")), 0o600);
        println!("H6-PROBE-RAN umask={m} temp files observed={}", modes.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn in_child_with_umask(umask: &str) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "econ_wallet_store::tests::h6::h6_child_probe",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PROBE, umask)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{text}");
        assert!(text.contains(&format!("H6-PROBE-RAN umask={umask}")), "{text}");
    }

    // ---- the same for the encrypted form (M-13 §19) ----

    /// Set only in the child process `in_child_with_umask_encrypted` starts.
    const PROBE_ENC: &str = "VELTRIS_H6_UMASK_PROBE_ENCRYPTED";

    /// A cheap, in-cap cipher: these tests exercise file creation, not cost.
    fn cheap_cipher() -> WalletCipher {
        WalletCipher::derive(
            &Passphrase::for_unlock(b"synthetic h6 passphrase".to_vec()).unwrap(),
            [0x44; SALT_LEN],
            KdfParams {
                m_kib: 8,
                t: 1,
                p: 1,
            },
        )
        .unwrap()
    }

    #[test]
    fn h6_encrypted_child_probe() {
        let Ok(m) = std::env::var(PROBE_ENC) else {
            return;
        };
        let umask = u32::from_str_radix(&m, 8).unwrap();
        unsafe { libc::umask(umask as libc::mode_t) };
        let dir = tmpdir("h6_probe_enc");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cipher = cheap_cipher();
        let doc = marked_doc();
        let modes = race_with(&dir, 1_500, |path| save_encrypted_at(path, &doc, &cipher).unwrap());
        assert!(!modes.is_empty(), "the watcher caught temp files");
        assert!(modes.iter().all(|&md| md == 0o600), "umask {m}: modes seen {modes:?}");
        let wallet = dir.join("wallet.vwlt");
        assert_eq!(mode(&wallet), 0o600);
        assert!(!holds_mark(&wallet), "the encrypted file holds no secret");
        println!("H6-ENC-PROBE-RAN umask={m} temp files observed={}", modes.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn in_child_with_umask_encrypted(umask: &str) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "econ_wallet_store::tests::h6::h6_encrypted_child_probe",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PROBE_ENC, umask)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{text}");
        assert!(text.contains(&format!("H6-ENC-PROBE-RAN umask={umask}")), "{text}");
    }

    #[test]
    fn h6_encrypted_private_from_creation_under_umask_0022() {
        in_child_with_umask_encrypted("022");
    }

    #[test]
    fn h6_encrypted_private_from_creation_under_umask_0077() {
        in_child_with_umask_encrypted("077");
    }

    #[test]
    fn h6_encrypted_a_stale_temp_is_unlinked_not_written_into() {
        let dir = tmpdir("h6_enc_stale");
        let path = dir.join("wallet.vwlt");
        let tmp = dir.join("wallet.vwlt.tmp");
        let cipher = cheap_cipher();
        std::fs::write(&tmp, b"stale").unwrap();
        let other = dir.join("other-name");
        std::fs::hard_link(&tmp, &other).unwrap();
        save_encrypted_at(&path, &marked_doc(), &cipher).unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"stale", "that inode got nothing");
        let target = dir.join("target");
        std::fs::write(&target, b"untouched").unwrap();
        std::os::unix::fs::symlink(&target, &tmp).unwrap();
        save_encrypted_at(&path, &marked_doc(), &cipher).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        assert_eq!(mode(&path), 0o600);
        assert!(!holds_mark(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_encrypted_a_temp_left_by_a_failed_save_is_private_and_sealed() {
        let dir = tmpdir("h6_enc_fail");
        let path = dir.join("wallet.vwlt");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("occupied"), b"x").unwrap();
        assert!(save_encrypted_at(&path, &marked_doc(), &cheap_cipher()).is_err());
        // Ciphertext-only and owner-only are still required of any temp that
        // survives; see `a_failed_save_exposed_nothing` for why its EXISTENCE is
        // not, and why the absent case is the stronger one.
        a_failed_save_exposed_nothing(&path, &dir.join("wallet.vwlt.tmp"), true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_encrypted_repeated_saves_replace_the_wallet_and_stay_private() {
        let dir = tmpdir("h6_enc_repeat");
        let path = dir.join("wallet.vwlt");
        let cipher = cheap_cipher();
        for _ in 0..5 {
            save_encrypted_at(&path, &marked_doc(), &cipher).unwrap();
            assert_eq!(mode(&path), 0o600);
        }
        let (doc, _) = load_encrypted_for(
            &path,
            AddressNetwork::Testnet,
            CHAIN_ID,
            &Passphrase::for_unlock(b"synthetic h6 passphrase".to_vec()).unwrap(),
        )
        .unwrap();
        assert_eq!(doc, marked_doc());
        assert!(!dir.join("wallet.vwlt.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_encrypted_a_backup_export_uses_the_same_private_creation() {
        let dir = tmpdir("h6_enc_backup");
        let mut w = crate::econ_wallet::Wallet::create_encrypted(
            &dir.join("wallet.vwlt"),
            AddressNetwork::Testnet,
            CHAIN_ID,
            Passphrase::for_setting(b"synthetic h6 passphrase".to_vec()).unwrap(),
        )
        .unwrap();
        w.import_private_key(MARK, "throwaway").unwrap();
        let backup = dir.join("backup.vwlt");
        w.export_backup(&backup).unwrap();
        assert_eq!(mode(&backup), 0o600);
        assert!(!holds_mark(&backup));
        assert!(matches!(
            classify(&std::fs::read(&backup).unwrap()),
            Ok(FileState::Encrypted(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_private_from_creation_under_umask_0022() {
        in_child_with_umask("022");
    }

    #[test]
    fn h6_private_from_creation_under_umask_0077() {
        in_child_with_umask("077");
    }

    #[test]
    fn h6_an_object_already_at_the_temp_path_is_refused() {
        // What a racer could put there after the stale temp was removed: the
        // exclusive create refuses it, and writes nothing into it.
        let dir = tmpdir("h6_excl");
        let existing = dir.join("a.tmp");
        std::fs::write(&existing, b"someone else's").unwrap();
        assert!(create_secret_file(&existing).is_err());
        assert_eq!(std::fs::read(&existing).unwrap(), b"someone else's");
        let target = dir.join("target");
        std::fs::write(&target, b"untouched").unwrap();
        let link = dir.join("b.tmp");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(create_secret_file(&link).is_err(), "a symlink is not followed");
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        let dangling = dir.join("c.tmp");
        std::os::unix::fs::symlink(dir.join("nowhere"), &dangling).unwrap();
        assert!(create_secret_file(&dangling).is_err(), "not even a dangling one");
        assert!(!dir.join("nowhere").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_a_stale_temp_is_unlinked_not_written_into() {
        let dir = tmpdir("h6_stale");
        let path = dir.join("wallet.vwlt");
        let tmp = dir.join("wallet.vwlt.tmp");
        // A stale regular temp, also reachable by another name.
        std::fs::write(&tmp, b"stale").unwrap();
        let other = dir.join("other-name");
        std::fs::hard_link(&tmp, &other).unwrap();
        save_at(&path, &marked_doc()).unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"stale", "that inode got no secret");
        // A symlink at the temp name: the link goes, its target is untouched.
        let target = dir.join("target");
        std::fs::write(&target, b"untouched").unwrap();
        std::os::unix::fs::symlink(&target, &tmp).unwrap();
        save_at(&path, &marked_doc()).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        assert!(holds_mark(&path));
        assert_eq!(mode(&path), 0o600);
        assert_eq!(load(&path).unwrap(), marked_doc());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_a_temp_left_by_a_failed_save_is_private() {
        // The rename fails (the destination is a non-empty directory), after the
        // secret was written: the temp it leaves is 0600.
        let dir = tmpdir("h6_fail");
        let path = dir.join("wallet.vwlt");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("occupied"), b"x").unwrap();
        assert!(save_at(&path, &marked_doc()).is_err());
        a_failed_save_exposed_nothing(&path, &dir.join("wallet.vwlt.tmp"), false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// WHAT A FAILED SAVE MUST ESTABLISH -- ON EVERY PLATFORM.
    ///
    /// These tests used to assert that a failed save LEAVES a private temp, and
    /// on Linux all three failed because the temp was not there. The diagnostic
    /// run said why: the refusal is `EISDIR` from the rename, and
    /// `commit_keeping_handle` SWEEPS the temp on that path. It does so
    /// deliberately -- the cycle-16 finding was that a `?` returning with the
    /// staged temporary still on disk could leave PLAINTEXT KEY MATERIAL behind,
    /// and every error path there now removes it. On Windows the failure lands
    /// where the temp remains, private, until the next save unlinks it.
    ///
    /// So "a temp is left, and it is private" was never the invariant. It was an
    /// artifact of WHERE the failure lands, which differs by platform, and the
    /// absent temp is the STRONGER outcome: nothing to be private about.
    ///
    /// This asserts the invariant the tests exist for:
    ///
    /// * **no invalid wallet was published** -- the destination is exactly what
    ///   it was before;
    /// * **valid data was not overwritten** -- what was there is still there;
    /// * **nothing private was exposed** -- an absent temp exposes nothing, and
    ///   a temp that does survive must be owner-only;
    /// * **success was not falsely reported** -- each caller has already
    ///   required `is_err()` before calling this.
    ///
    /// It is NOT a widened assertion that accepts whatever happens. It still
    /// fails on a published wallet, on destroyed data, on a world-readable
    /// temp, and -- for the encrypted form -- on a temp that is not ciphertext.
    /// The one thing it no longer insists on is that the temp EXIST, which is
    /// the only part that was ever platform-specific.
    fn a_failed_save_exposed_nothing(dest: &std::path::Path, tmp: &std::path::Path, sealed: bool) {
        assert!(
            dest.is_dir(),
            "the failed save replaced the destination: an invalid wallet was published over it"
        );
        assert!(
            dest.join("occupied").exists(),
            "the failed save destroyed the data that was already there"
        );
        if tmp.exists() {
            assert_eq!(
                mode(tmp),
                0o600,
                "a temp survived a failed save and is not owner-only"
            );
            if sealed {
                assert!(!holds_mark(tmp), "the surviving temp holds the secret in the clear");
                assert!(
                    matches!(
                        classify(&std::fs::read(tmp).unwrap()),
                        Ok(FileState::Encrypted(_))
                    ),
                    "the surviving temp is not ciphertext"
                );
            }
        }
    }

    #[test]
    fn h6_repeated_saves_replace_the_wallet_and_keep_its_keys() {
        let dir = tmpdir("h6_repeat");
        let path = dir.join("wallet.vwlt");
        save_at(&path, &doc_with(1)).unwrap();
        for _ in 0..5 {
            save_at(&path, &doc_with(3)).unwrap();
            assert_eq!(mode(&path), 0o600);
        }
        assert_eq!(load(&path).unwrap(), doc_with(3), "replaced, exactly");
        assert!(!dir.join("wallet.vwlt.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h6_a_backup_export_uses_the_same_private_creation() {
        let dir = tmpdir("h6_backup");
        let mut w = crate::econ_wallet::Wallet::new(AddressNetwork::Testnet, CHAIN_ID);
        w.import_private_key(MARK, "throwaway").unwrap();
        let backup = dir.join("backup.vwlt");
        w.export_backup(&backup).unwrap();
        assert_eq!(mode(&backup), 0o600);
        assert!(holds_mark(&backup));
        assert_eq!(load(&backup).unwrap(), marked_doc());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- M-1: a session key is used but never written ----

mod m1 {
    use super::*;

    const SESSION: [u8; 32] = [0x5A; 32];
    const OWN: [u8; 32] = [0x3C; 32];

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    fn doc_of(keyring: Keyring) -> WalletDocument {
        WalletDocument {
            network: AddressNetwork::Testnet,
            chain_id: CHAIN_ID,
            birth_height: 0,
            keyring,
        }
    }

    #[test]
    fn m1_a_session_secret_signs_but_is_never_encoded() {
        let mut k = Keyring::new();
        k.import_secret(OWN, "own");
        let pkh = k.import_session_secret(SESSION, "faucet");
        assert!(k.owns(&pkh));
        assert!(k.get(&pkh).unwrap().is_spendable(), "usable while running");
        assert!(k.is_session_only(&pkh));
        assert_eq!((k.len(), k.persistent_len()), (2, 1));
        assert_eq!(k.keys().count(), 2);

        let bytes = doc_of(k).encode();
        assert!(!contains(&bytes, &SESSION), "the session secret is not in the encoding");
        assert!(contains(&bytes, &OWN), "the wallet's own secret still is");
        let back = WalletDocument::decode(&bytes).unwrap();
        assert!(!back.keyring.owns(&pkh));
        assert_eq!(back.keyring.len(), 1);
    }

    #[test]
    fn m1_negative_control_a_persistent_import_of_the_same_secret_is_encoded() {
        // What the faucet did before: an ordinary import, which is written.
        let mut k = Keyring::new();
        k.import_secret(SESSION, "faucet");
        assert!(contains(&doc_of(k).encode(), &SESSION));
    }

    #[test]
    fn m1_a_session_secret_never_reaches_the_file_or_a_backup_copy() {
        let dir = tmpdir("m1_file");
        let path = dir.join("wallet.vwlt");
        let copy = dir.join("backup.vwlt");
        let mut k = Keyring::new();
        k.import_secret(OWN, "own");
        k.import_session_secret(SESSION, "faucet");
        let doc = doc_of(k);
        save_at(&path, &doc).unwrap();
        save_at(&copy, &doc).unwrap();
        for f in [&path, &copy] {
            let raw = std::fs::read(f).unwrap();
            assert!(!contains(&raw, &SESSION));
            assert!(contains(&raw, &OWN));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m1_a_session_import_leaves_an_existing_persistent_entry_as_it_is() {
        // A wallet that already holds the key keeps it, exactly as before:
        // a session import neither removes nor migrates it.
        let mut k = Keyring::new();
        let pkh = k.import_secret(SESSION, "older");
        k.import_session_secret(SESSION, "faucet");
        assert!(!k.is_session_only(&pkh));
        assert_eq!(k.persistent_len(), 1);
        assert!(contains(&doc_of(k).encode(), &SESSION));
    }

    #[test]
    fn m1_a_session_secret_signs_for_an_address_the_wallet_only_watches() {
        let pubkey = ed25519_dalek::SigningKey::from_bytes(&SESSION)
            .verifying_key()
            .to_bytes();
        let mut k = Keyring::new();
        let pkh = k.import_watch_only(pubkey, "watched");
        k.import_session_secret(SESSION, "faucet");
        assert!(k.get(&pkh).unwrap().is_spendable());
        // The file keeps the watch-only entry and never the secret.
        let bytes = doc_of(k).encode();
        assert!(!contains(&bytes, &SESSION));
        let back = WalletDocument::decode(&bytes).unwrap();
        assert_eq!(back.keyring.get(&pkh).unwrap().kind(), KeyKind::WatchOnlyPubkey);
    }
}

// ============================== M-13 encrypted codec ==============================

mod m13 {
    use super::*;
    use std::collections::HashSet;

    /// Cheap Argon2 parameters for tests that exercise the codec, not the cost.
    /// Valid and inside the caps (`m = 8·p`).
    const CHEAP: KdfParams = KdfParams {
        m_kib: 8,
        t: 1,
        p: 1,
    };
    const PASS: &[u8] = b"synthetic test passphrase";
    const SECRET: [u8; 32] = [0x5Au8; 32];
    const SESSION: [u8; 32] = [0xC3u8; 32];

    fn pass(bytes: &[u8]) -> Passphrase {
        Passphrase::for_unlock(bytes.to_vec()).unwrap()
    }

    fn cheap(bytes: &[u8]) -> WalletCipher {
        WalletCipher::derive(&pass(bytes), [0x11u8; SALT_LEN], CHEAP).unwrap()
    }

    fn mixed() -> WalletDocument {
        let mut keyring = Keyring::new();
        keyring.import_secret(SECRET, "spend-label");
        let watched = SigningKey::from_bytes(&[9u8; 32]).verifying_key().to_bytes();
        keyring.import_watch_only(watched, "watch-label");
        keyring.import_watch_only_pkh([5u8; 32], "");
        WalletDocument {
            network: AddressNetwork::Testnet,
            chain_id: CHAIN_ID,
            birth_height: 3,
            keyring,
        }
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// Recompute the BLAKE3 trailer, as anyone who edits a file can.
    fn reseal(bytes: &mut [u8]) {
        let split = bytes.len() - INTEGRITY_LEN;
        let d = integrity(&bytes[..split]);
        bytes[split..].copy_from_slice(&d);
    }

    fn open(bytes: &[u8], p: &[u8]) -> Result<WalletDocument, WalletStoreError> {
        WalletDocument::decode_encrypted(bytes, AddressNetwork::Testnet, CHAIN_ID, &pass(p))
            .map(|(doc, _)| doc)
    }

    fn params_err() -> WalletStoreError {
        WalletStoreError::Corrupt("encryption parameters out of range".into())
    }

    // ---------------- plaintext regression ----------------

    /// The plaintext form, built field by field from the v1 layout and compared
    /// byte for byte with `encode`: the shared-payload refactor changed no byte.
    #[test]
    fn m13_plaintext_encoding_is_the_v1_layout_byte_for_byte() {
        let doc = mixed();
        let mut want = Vec::new();
        want.extend_from_slice(b"VWLT");
        want.extend_from_slice(&1u32.to_le_bytes());
        want.push(AddressNetwork::Testnet.to_byte());
        want.push(0);
        want.extend_from_slice(&[0, 0]);
        want.extend_from_slice(&CHAIN_ID.to_le_bytes());
        want.extend_from_slice(&3u64.to_le_bytes());
        want.extend_from_slice(&3u32.to_le_bytes());
        let mut records: Vec<([u8; 32], Vec<u8>)> = Vec::new();
        let spend_pub = SigningKey::from_bytes(&SECRET).verifying_key().to_bytes();
        let watch_pub = SigningKey::from_bytes(&[9u8; 32]).verifying_key().to_bytes();
        for (kind, secret, pubkey, pkh, label) in [
            (0u8, SECRET, spend_pub, pubkey_hash(&spend_pub), "spend-label"),
            (1u8, [0u8; 32], watch_pub, pubkey_hash(&watch_pub), "watch-label"),
            (2u8, [0u8; 32], [0u8; 32], [5u8; 32], ""),
        ] {
            let mut r = vec![kind];
            r.extend_from_slice(&secret);
            r.extend_from_slice(&pubkey);
            r.extend_from_slice(&pkh);
            r.extend_from_slice(&(label.len() as u32).to_le_bytes());
            r.extend_from_slice(label.as_bytes());
            records.push((pkh, r));
        }
        records.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, r) in records {
            want.extend_from_slice(&r);
        }
        let mut h = blake3::Hasher::new();
        h.update(b"Veltris/wallet-store/1");
        h.update(&want);
        want.extend_from_slice(h.finalize().as_bytes());
        assert_eq!(doc.encode(), want);
        assert_eq!(WalletDocument::decode(&want).unwrap(), doc);
        assert_eq!(classify(&want).unwrap(), FileState::Plaintext);
    }

    #[test]
    fn m13_the_plaintext_decoder_still_refuses_an_encrypted_file() {
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        assert_eq!(WalletDocument::decode(&bytes), Err(WalletStoreError::Encrypted));
    }

    // ---------------- encrypted form ----------------

    #[test]
    fn m13_round_trip_with_the_right_passphrase() {
        let doc = mixed();
        let c = cheap(PASS);
        let bytes = doc.encode_encrypted(&c).unwrap();
        let (back, c2) = WalletDocument::decode_encrypted(
            &bytes,
            AddressNetwork::Testnet,
            CHAIN_ID,
            &pass(PASS),
        )
        .unwrap();
        assert_eq!(back, doc);
        assert_eq!((c2.salt(), c2.kdf()), (c.salt(), c.kdf()));
        assert_eq!(
            WalletDocument::decode_encrypted_with(&bytes, AddressNetwork::Testnet, CHAIN_ID, &c2)
                .unwrap(),
            doc
        );
        // The layout the design fixes.
        assert_eq!(bytes.len(), ENC_HEADER_LEN + doc.payload_len() + TAG_LEN + INTEGRITY_LEN);
        assert_eq!(&bytes[0..4], b"VWLT");
        assert_eq!(&bytes[4..8], &1u32.to_le_bytes());
        assert_eq!(bytes[9], 0x01);
        assert_eq!(bytes[16], SUITE_ARGON2ID_XCHACHA20POLY1305);
        assert_eq!(&bytes[17..20], &[0, 0, 0]);
        assert_eq!(&bytes[32..48], &[0x11u8; 16]);
        let ct_len = u32::from_le_bytes(bytes[72..76].try_into().unwrap()) as usize;
        assert_eq!(ct_len, doc.payload_len() + TAG_LEN);
        match classify(&bytes).unwrap() {
            FileState::Encrypted(h) => {
                assert_eq!(h.kdf, CHEAP);
                assert_eq!(h.ct_len as usize, ct_len);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn m13_a_wrong_passphrase_does_not_authenticate() {
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        assert_eq!(open(&bytes, b"another passphrase"), Err(WalletStoreError::BadPassword));
        assert_eq!(open(&bytes, b"x"), Err(WalletStoreError::BadPassword));
    }

    #[test]
    fn m13_tampering_without_the_trailer_is_damage_and_with_it_fails_authentication() {
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        let ct_end = bytes.len() - INTEGRITY_LEN;
        // Every ciphertext and tag byte.
        for i in ENC_HEADER_LEN..ct_end {
            let mut t = bytes.clone();
            t[i] ^= 0x01;
            assert_eq!(
                open(&t, PASS),
                Err(WalletStoreError::Corrupt("integrity check failed".into())),
                "byte {i}, trailer stale"
            );
            reseal(&mut t);
            assert_eq!(open(&t, PASS), Err(WalletStoreError::BadPassword), "byte {i}, trailer recomputed");
        }
        // Authenticated header fields that still parse: salt, nonce, and a
        // different valid cost — each changes the key or the associated data.
        for i in 32..72 {
            let mut t = bytes.clone();
            t[i] ^= 0x08;
            reseal(&mut t);
            assert_eq!(open(&t, PASS), Err(WalletStoreError::BadPassword), "header byte {i}");
        }
        // m = 8 → 24 KiB: still valid and inside the caps, so it is derived —
        // and the key it gives does not open the file.
        let mut t = bytes.clone();
        t[20] ^= 0x10;
        reseal(&mut t);
        assert_eq!(open(&t, PASS), Err(WalletStoreError::BadPassword));
    }

    #[test]
    fn m13_public_framing_faults_are_refused_before_key_derivation() {
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        let edit = |at: usize, v: u8| {
            let mut t = bytes.clone();
            t[at] = v;
            reseal(&mut t);
            t
        };
        assert_eq!(
            open(&edit(9, 0x03), PASS),
            Err(WalletStoreError::Corrupt("unknown flag bits".into()))
        );
        assert_eq!(
            open(&edit(9, 0x80), PASS),
            Err(WalletStoreError::Corrupt("unknown flag bits".into()))
        );
        for at in [10, 11, 17, 18, 19] {
            assert_eq!(
                open(&edit(at, 1), PASS),
                Err(WalletStoreError::Corrupt("reserved bytes are not zero".into())),
                "reserved byte {at}"
            );
        }
        assert_eq!(
            open(&edit(16, 2), PASS),
            Err(WalletStoreError::UnsupportedEncryption { suite: 2 })
        );
        assert_eq!(open(&edit(9, 0x00), PASS), Err(WalletStoreError::NotEncrypted));
        assert!(matches!(
            open(&edit(8, AddressNetwork::Mainnet.to_byte()), PASS),
            Err(WalletStoreError::WrongNetwork { .. })
        ));
        assert!(matches!(open(&edit(12, 0x00), PASS), Err(WalletStoreError::WrongChainId { .. })));
        assert!(matches!(open(&edit(8, 0xEE), PASS), Err(WalletStoreError::Corrupt(_))));
        assert!(matches!(open(&edit(0, b'X'), PASS), Err(WalletStoreError::BadMagic)));
        assert!(matches!(
            open(&edit(4, 2), PASS),
            Err(WalletStoreError::UnsupportedVersion { got: 2, .. })
        ));
        // ct_len must describe the file exactly.
        let ct = u32::from_le_bytes(bytes[72..76].try_into().unwrap());
        for bad in [ct - 1, ct + 1, 0, 27, u32::MAX] {
            let mut t = bytes.clone();
            t[72..76].copy_from_slice(&bad.to_le_bytes());
            reseal(&mut t);
            assert_eq!(
                open(&t, PASS),
                Err(WalletStoreError::Corrupt(
                    "ciphertext length does not match the file".into()
                )),
                "ct_len {bad}"
            );
        }
    }

    #[test]
    fn m13_every_truncation_is_refused_without_panicking() {
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        for cut in 0..bytes.len() {
            assert!(classify(&bytes[..cut]).is_err(), "prefix {cut}");
            assert!(open(&bytes[..cut], PASS).is_err(), "prefix {cut}");
        }
        // Shorter than the smallest encrypted file, but long enough for v1.
        let mut short = bytes[..ENC_MIN_FILE_LEN - 1].to_vec();
        reseal(&mut short);
        assert_eq!(
            classify(&short),
            Err(WalletStoreError::Truncated {
                needed: ENC_MIN_FILE_LEN,
                available: ENC_MIN_FILE_LEN - 1
            })
        );
    }

    /// Random framing, with and without a valid prefix and trailer: refused or
    /// classified, never a panic and never key derivation outside the caps.
    #[test]
    fn m13_random_input_is_refused_without_panicking() {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for round in 0..2000usize {
            let len = (next() % 400) as usize;
            let mut b: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            if round % 2 == 0 && b.len() >= ENC_MIN_FILE_LEN {
                b[0..4].copy_from_slice(b"VWLT");
                b[4..8].copy_from_slice(&1u32.to_le_bytes());
                b[8] = AddressNetwork::Testnet.to_byte();
                b[9] = 0x01;
                b[10] = 0;
                b[11] = 0;
                b[12..16].copy_from_slice(&CHAIN_ID.to_le_bytes());
                b[16] = 1;
                b[17..20].copy_from_slice(&[0, 0, 0]);
                b[20..24].copy_from_slice(&8u32.to_le_bytes());
                b[24..28].copy_from_slice(&1u32.to_le_bytes());
                b[28..32].copy_from_slice(&1u32.to_le_bytes());
                let ct = (b.len() - ENC_HEADER_LEN - INTEGRITY_LEN) as u32;
                b[72..76].copy_from_slice(&ct.to_le_bytes());
                reseal(&mut b);
                assert!(matches!(classify(&b), Ok(FileState::Encrypted(_))));
                assert_eq!(open(&b, PASS), Err(WalletStoreError::BadPassword));
            } else {
                if let Ok(FileState::Encrypted(h)) = classify(&b) {
                    assert!(h.kdf.within_caps());
                }
                let _ = WalletDocument::decode(&b);
            }
        }
    }

    // ---------------- key derivation defence ----------------

    #[test]
    fn m13_parameters_outside_the_caps_are_refused_before_allocation() {
        // Each of these would need gigabytes, or an absurd pass count, if it
        // reached Argon2; refusal is immediate because nothing is allocated.
        for kdf in [
            KdfParams { m_kib: KDF_MAX_M_KIB + 1, t: 1, p: 1 },
            KdfParams { m_kib: u32::MAX, t: 1, p: 1 },
            KdfParams { m_kib: 64, t: KDF_MAX_T + 1, p: 1 },
            KdfParams { m_kib: 64, t: u32::MAX, p: 1 },
            KdfParams { m_kib: 128, t: 1, p: KDF_MAX_P + 1 },
            KdfParams { m_kib: u32::MAX, t: 1, p: u32::MAX },
            KdfParams { m_kib: 64, t: 0, p: 1 },
            KdfParams { m_kib: 64, t: 1, p: 0 },
            KdfParams { m_kib: 63, t: 1, p: 8 },
            KdfParams { m_kib: 7, t: 1, p: 1 },
            KdfParams { m_kib: 0, t: 0, p: 0 },
        ] {
            assert!(!kdf.within_caps(), "{kdf:?}");
            assert_eq!(
                WalletCipher::derive(&pass(PASS), [0u8; SALT_LEN], kdf).unwrap_err(),
                params_err(),
                "{kdf:?}"
            );
            // And through the file: refused by the classifier.
            let mut t = mixed().encode_encrypted(&cheap(PASS)).unwrap();
            t[20..24].copy_from_slice(&kdf.m_kib.to_le_bytes());
            t[24..28].copy_from_slice(&kdf.t.to_le_bytes());
            t[28..32].copy_from_slice(&kdf.p.to_le_bytes());
            reseal(&mut t);
            assert_eq!(classify(&t), Err(params_err()), "{kdf:?}");
            assert_eq!(open(&t, PASS), Err(params_err()), "{kdf:?}");
        }
    }

    #[test]
    fn m13_the_cap_boundaries_are_inclusive_and_the_writer_default_is_inside() {
        assert!(KdfParams { m_kib: KDF_MAX_M_KIB, t: KDF_MAX_T, p: KDF_MAX_P }.within_caps());
        assert!(KdfParams { m_kib: 64, t: 1, p: 8 }.within_caps());
        assert!(KdfParams { m_kib: 8, t: 1, p: 1 }.within_caps());
        assert!(KDF_WRITER_DEFAULT.within_caps());
        assert_eq!(KDF_WRITER_DEFAULT, KdfParams { m_kib: 65_536, t: 3, p: 4 });
        // Inside the caps Argon2 always accepts the parameters: its own
        // minimum (8 KiB) is implied by m ≥ 8·p.
        for kdf in [CHEAP, KDF_WRITER_DEFAULT, KdfParams { m_kib: KDF_MAX_M_KIB, t: KDF_MAX_T, p: KDF_MAX_P }] {
            let params = kdf.argon2_params().unwrap();
            assert!(params.block_count() <= KDF_MAX_M_KIB as usize);
            assert!(params.block_count().checked_mul(Block::SIZE).is_some());
        }
        // Argon2's own refusal is mapped, not propagated as a panic.
        assert!(Params::new(7, 1, 1, Some(KEY_LEN)).is_err());
    }

    // ---------------- passphrases ----------------

    #[test]
    fn m13_passphrase_length_rules() {
        let unlock = |n: usize| Passphrase::for_unlock(vec![b'a'; n]);
        let setting = |n: usize| Passphrase::for_setting(vec![b'a'; n]);
        let unlock_err = WalletStoreError::PassphraseLength { min: 1, max: 1024 };
        let setting_err = WalletStoreError::PassphraseLength { min: 12, max: 1024 };
        assert_eq!(unlock(0).unwrap_err(), unlock_err);
        assert!(unlock(1).is_ok());
        assert!(unlock(1024).is_ok());
        assert_eq!(unlock(1025).unwrap_err(), unlock_err);
        assert_eq!(setting(0).unwrap_err(), setting_err);
        assert_eq!(setting(11).unwrap_err(), setting_err);
        assert!(setting(12).is_ok());
        assert!(setting(1024).is_ok());
        assert_eq!(setting(1025).unwrap_err(), setting_err);
        // Bytes as given: no normalization, no trimming.
        let p = Passphrase::for_unlock(b" a\n".to_vec()).unwrap();
        assert_eq!(p.expose(), b" a\n");
    }

    // ---------------- randomness ----------------

    #[test]
    fn m13_every_write_has_a_fresh_nonce_and_the_salt_belongs_to_the_wallet() {
        let doc = mixed();
        let c = cheap(PASS);
        let writes: Vec<Vec<u8>> = (0..8).map(|_| doc.encode_encrypted(&c).unwrap()).collect();
        let nonces: HashSet<&[u8]> = writes.iter().map(|w| &w[48..72]).collect();
        assert_eq!(nonces.len(), writes.len(), "a nonce repeated");
        let files: HashSet<&Vec<u8>> = writes.iter().collect();
        assert_eq!(files.len(), writes.len());
        for w in &writes {
            assert_eq!(&w[32..48], &c.salt(), "one salt per wallet");
            assert_eq!(open(w, PASS).unwrap(), doc);
        }
    }

    /// The writer default, end to end: a new cipher draws its own salt, writes
    /// the frozen parameters, and opens again from the passphrase alone.
    #[test]
    fn m13_a_new_cipher_uses_the_writer_default_and_a_fresh_salt() {
        let p = Passphrase::for_setting(b"synthetic setting phrase".to_vec()).unwrap();
        let a = WalletCipher::create(&p).unwrap();
        let b = WalletCipher::create(&p).unwrap();
        assert_ne!(a.salt(), b.salt());
        assert_eq!(a.kdf(), KDF_WRITER_DEFAULT);
        let doc = mixed();
        let bytes = doc.encode_encrypted(&a).unwrap();
        assert_eq!(&bytes[20..24], &65_536u32.to_le_bytes());
        assert_eq!(&bytes[24..28], &3u32.to_le_bytes());
        assert_eq!(&bytes[28..32], &4u32.to_le_bytes());
        assert_eq!(open(&bytes, b"synthetic setting phrase").unwrap(), doc);
        // Same passphrase, other salt: not this wallet's key.
        assert_eq!(
            WalletDocument::decode_encrypted_with(&bytes, AddressNetwork::Testnet, CHAIN_ID, &b),
            Err(WalletStoreError::BadPassword)
        );
    }

    // ---------------- secret exposure ----------------

    #[test]
    fn m13_nothing_that_describes_the_keys_is_in_the_encrypted_file() {
        let doc = mixed();
        let bytes = doc.encode_encrypted(&cheap(PASS)).unwrap();
        let spend_pub = SigningKey::from_bytes(&SECRET).verifying_key().to_bytes();
        for needle in [
            &SECRET[..],
            hex::encode(SECRET).as_bytes(),
            &spend_pub[..],
            &pubkey_hash(&spend_pub)[..],
            &[5u8; 32][..],
            b"spend-label",
            b"watch-label",
            PASS,
        ] {
            assert!(!contains(&bytes, needle));
        }
    }

    #[test]
    fn m13_secret_holders_and_errors_render_nothing_secret() {
        let p = pass(PASS);
        let c = cheap(PASS);
        let shown = format!("{p:?} {c:?}");
        assert!(!shown.contains("synthetic"));
        assert!(!shown.contains(&hex::encode(&c.key[..])));
        assert!(!shown.contains(&format!("{:?}", &c.key[..])));
        let bytes = mixed().encode_encrypted(&c).unwrap();
        for e in [
            open(&bytes, b"wrong").unwrap_err(),
            Passphrase::for_setting(b"short".to_vec()).unwrap_err(),
        ] {
            let text = format!("{e} {e:?}");
            assert!(!text.contains("synthetic") && !text.contains("short"));
            assert!(!text.contains(&hex::encode(SECRET)));
        }
    }

    #[test]
    fn m13_session_keys_never_enter_the_encrypted_payload() {
        let mut k = Keyring::new();
        k.import_secret(SECRET, "own");
        let session = k.import_session_secret(SESSION, "faucet");
        let doc = WalletDocument {
            network: AddressNetwork::Testnet,
            chain_id: CHAIN_ID,
            birth_height: 0,
            keyring: k,
        };
        let back = open(&doc.encode_encrypted(&cheap(PASS)).unwrap(), PASS).unwrap();
        assert!(!back.keyring.owns(&session));
        assert_eq!(back.keyring.persistent_len(), 1);
        assert_eq!(back.keyring.len(), 1);
    }

    // ---------------- the authenticated payload ----------------

    fn payload_of(doc: &WalletDocument) -> Vec<u8> {
        let mut p = Vec::new();
        doc.write_payload(&mut p);
        p
    }

    fn sealed(payload: &[u8]) -> Vec<u8> {
        seal(AddressNetwork::Testnet, CHAIN_ID, &cheap(PASS), payload).unwrap()
    }

    #[test]
    fn m13_the_authenticated_payload_is_held_to_every_v1_record_rule() {
        let good = payload_of(&mixed());
        assert_eq!(open(&sealed(&good), PASS).unwrap(), mixed());
        // Watch-only and address-only records alone.
        let mut w = Keyring::new();
        w.import_watch_only_pkh([1u8; 32], "a");
        w.import_watch_only(SigningKey::from_bytes(&[2u8; 32]).verifying_key().to_bytes(), "b");
        let watch = WalletDocument {
            network: AddressNetwork::Testnet,
            chain_id: CHAIN_ID,
            birth_height: 7,
            keyring: w,
        };
        assert_eq!(open(&sealed(&payload_of(&watch)), PASS).unwrap(), watch);

        let one = |kind: u8, secret: [u8; 32], pubkey: [u8; 32], pkh: [u8; 32], label: &[u8]| {
            let mut p = Vec::new();
            p.extend_from_slice(&0u64.to_le_bytes());
            p.extend_from_slice(&1u32.to_le_bytes());
            p.push(kind);
            p.extend_from_slice(&secret);
            p.extend_from_slice(&pubkey);
            p.extend_from_slice(&pkh);
            p.extend_from_slice(&(label.len() as u32).to_le_bytes());
            p.extend_from_slice(label);
            p
        };
        let spub = SigningKey::from_bytes(&SECRET).verifying_key().to_bytes();
        let corrupt = |p: Vec<u8>| match open(&sealed(&p), PASS) {
            Err(WalletStoreError::Corrupt(_)) => {}
            other => panic!("expected Corrupt, got {other:?}"),
        };
        corrupt(one(0, SECRET, [1u8; 32], pubkey_hash(&spub), b"")); // pubkey ≠ secret
        corrupt(one(0, SECRET, spub, [1u8; 32], b"")); // pkh ≠ pubkey
        corrupt(one(1, [0u8; 32], spub, [1u8; 32], b"")); // watch pkh ≠ pubkey
        corrupt(one(2, [0u8; 32], spub, [1u8; 32], b"")); // address-only with a pubkey
        corrupt(one(3, [0u8; 32], [0u8; 32], [1u8; 32], b"")); // unknown kind
        corrupt(one(2, [0u8; 32], [0u8; 32], [1u8; 32], &[0xFF, 0xFE])); // not UTF-8
        corrupt(one(2, [0u8; 32], [0u8; 32], [1u8; 32], &[b'x'; MAX_LABEL_BYTES + 1]));
        let mut trailing = good.clone();
        trailing.push(0);
        corrupt(trailing); // payload not consumed exactly
        let mut overcount = good.clone();
        overcount[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(
            open(&sealed(&overcount), PASS),
            Err(WalletStoreError::Corrupt("authenticated payload is truncated".into()))
        );
        // A payload too short to hold its own counts makes a file shorter than
        // the smallest encrypted wallet: refused before anything is derived.
        assert_eq!(
            open(&sealed(&good[..5]), PASS),
            Err(WalletStoreError::Truncated {
                needed: ENC_MIN_FILE_LEN,
                available: ENC_HEADER_LEN + 5 + TAG_LEN + INTEGRITY_LEN
            })
        );
    }

    #[test]
    fn m13_a_file_over_the_size_cap_is_neither_written_nor_read() {
        let big = vec![0u8; MAX_WALLET_FILE_BYTES as usize];
        assert!(matches!(
            seal(AddressNetwork::Testnet, CHAIN_ID, &cheap(PASS), &big),
            Err(WalletStoreError::TooLarge { .. })
        ));
        let over = vec![0u8; MAX_WALLET_FILE_BYTES as usize + 1];
        assert!(matches!(classify(&over), Err(WalletStoreError::TooLarge { .. })));
    }

    // ---------------- §4.4: what a pre-encryption decoder sees ----------------

    /// §4.4, step by step: an encrypted file meets every precondition of the
    /// shipped v1 decoder up to its `Encrypted` return — and that return comes
    /// before the decoder reads offset 10 or beyond. (A real pre-encryption
    /// binary refusing a file is separate release evidence.)
    #[test]
    fn m13_an_encrypted_file_meets_every_old_decoder_precondition_until_encrypted() {
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        // 1. Within the size cap an old binary reads.
        assert!(bytes.len() as u64 <= MAX_WALLET_FILE_BYTES);
        // 2. Length >= 136 > 60 (the old minimum, header + trailer).
        assert_eq!(HEADER_LEN + INTEGRITY_LEN, 60);
        assert!(bytes.len() >= 136, "{}", bytes.len());
        //    Magic `VWLT` and version 1.
        assert_eq!(bytes[0..4], STORE_MAGIC);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1);
        assert_eq!(STORE_VERSION, 1);
        // 3. The BLAKE3 trailer verifies under the v1 tag over the same span.
        let split = bytes.len() - INTEGRITY_LEN;
        assert_eq!(integrity(&bytes[..split]), bytes[split..]);
        // 4. A known network byte at offset 8.
        assert_eq!(
            AddressNetwork::from_byte(bytes[8]),
            Some(AddressNetwork::Testnet)
        );
        // 5. `flags & 0x01`: the decoder returns `Encrypted`.
        assert_eq!(bytes[9] & FLAG_ENCRYPTED, FLAG_ENCRYPTED);
        assert_eq!(WalletDocument::decode(&bytes), Err(WalletStoreError::Encrypted));
        // ... before reading offset 10 or beyond: whatever is there (trailer
        // kept valid), the answer is the same.
        let mut garbled = bytes.clone();
        for b in garbled[10..split].iter_mut() {
            *b = 0xEE;
        }
        reseal(&mut garbled);
        assert_eq!(WalletDocument::decode(&garbled), Err(WalletStoreError::Encrypted));
        // And it is never `UnsupportedVersion`: the version stays 1 on purpose.
        assert_ne!(
            WalletDocument::decode(&bytes),
            Err(WalletStoreError::UnsupportedVersion {
                got: 1,
                expected: STORE_VERSION
            })
        );
    }

    // ---------------- §5.3: zeroization, where observable ----------------

    /// Compiles only if `$t` does not implement `Clone`. A macro, not a
    /// generic function: the check needs the concrete type at the use site
    /// (inside a generic function it would hold vacuously).
    macro_rules! assert_not_clone {
        ($t:ty) => {{
            trait AmbiguousIfClone<A> {
                fn some_item() {}
            }
            impl<T: ?Sized> AmbiguousIfClone<()> for T {}
            #[allow(dead_code)]
            struct IsClone;
            impl<T: ?Sized + Clone> AmbiguousIfClone<IsClone> for T {}
            let _ = <$t as AmbiguousIfClone<_>>::some_item;
        }};
    }

    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}

    /// §5.3's holders: the passphrase and the derived key are never cloned,
    /// and each sits in a `Zeroizing` holder (wiped on drop) — checked at
    /// compile time, by the field types themselves.
    #[test]
    fn m13_secret_holders_wipe_on_drop_and_are_never_cloned() {
        assert_not_clone!(Passphrase);
        assert_not_clone!(WalletCipher);
        fn passphrase_holder(p: &Passphrase) -> &Zeroizing<Vec<u8>> {
            &p.bytes
        }
        fn key_holder(c: &WalletCipher) -> &Zeroizing<[u8; KEY_LEN]> {
            &c.key
        }
        assert_zeroize_on_drop::<Zeroizing<Vec<u8>>>();
        assert_zeroize_on_drop::<Zeroizing<[u8; KEY_LEN]>>();
        assert_zeroize_on_drop::<Zeroizing<Box<[argon2::Block]>>>();
        let p = pass(PASS);
        assert_eq!(&passphrase_holder(&p)[..], PASS);
        assert_eq!(key_holder(&cheap(PASS)).len(), KEY_LEN);
    }

    /// §5.3: the caller-owned Argon2 blocks are all zero after a derivation —
    /// observed by the test-only hook, which wipes them with the same call
    /// `Zeroizing`'s drop makes. They had been used (so the wipe did work).
    #[test]
    fn m13_the_argon2_working_blocks_are_zero_after_a_derivation() {
        use crate::econ_wallet_store::kdf_test_seam::take_wipes;
        let _ = take_wipes();
        let _cipher = cheap(PASS);
        let wipes = take_wipes();
        assert_eq!(wipes.len(), 1, "one derivation, one wipe");
        let w = wipes[0];
        assert_eq!(w.blocks, CHEAP.m_kib as usize, "the whole working memory");
        assert!(w.used, "Argon2 wrote to the caller-owned blocks");
        assert!(w.zero_after, "every byte is zero after the wipe");
        // A wrong passphrase derives too, and is wiped the same way.
        let bytes = mixed().encode_encrypted(&cheap(PASS)).unwrap();
        let _ = take_wipes();
        assert!(open(&bytes, b"not it").is_err());
        let wipes = take_wipes();
        assert_eq!(wipes.len(), 1);
        assert!(wipes[0].used && wipes[0].zero_after);
    }
}

// ===========================================================================
// WL5xx  CYCLE 12: THE WALLET LOCK HAS THREE OUTCOMES, NOT TWO
// (Codex findings C1 and C2)
//
// `proc_lock` already distinguished `LockError::Contention` from
// `LockError::Io`, and its doc comment named what `Io` means: "a missing
// parent that could not be created, a read-only filesystem, a permission
// problem." `WalletLock::acquire` mapped BOTH to
// `WalletStoreError::LockContention`, and its callers reduced that to
// `.is_err()`. So a probe that FAILED and a probe that found the lock HELD
// arrived as the same thing, and "I could not ask" became "a node is
// running".
//
// One test per state, each with a control, because a probe that always said
// the same thing would satisfy any one of them on its own.
// ===========================================================================
mod lock_states {
    use super::*;
    use crate::econ_wallet_store::{WalletLock, WalletLockState, WalletStoreError};

    /// State 1: LOCK AVAILABLE. Nothing holds it.
    #[test]
    fn wl501_an_unheld_wallet_lock_probes_as_available() {
        let d = tmpdir("wl501");
        let wallet = d.join("wallet.vwlt");
        match WalletLock::probe(&wallet) {
            WalletLockState::Available => {}
            other => panic!("an unheld lock must probe as Available, got {other:?}"),
        }
    }

    /// State 2: CONFIRMED CONTENTION. Something else holds it, and the probe
    /// says so without claiming to know who.
    #[test]
    fn wl502_a_held_wallet_lock_probes_as_held() {
        let d = tmpdir("wl502");
        let wallet = d.join("wallet.vwlt");
        let held = WalletLock::acquire(&wallet).expect("the first acquire succeeds");
        match WalletLock::probe(&wallet) {
            WalletLockState::Held { .. } => {}
            other => panic!("a held lock must probe as Held, got {other:?}"),
        }
        // AND IT GOES BACK TO AVAILABLE when the holder lets go, so `Held` is
        // about the lock and not about the path.
        drop(held);
        match WalletLock::probe(&wallet) {
            WalletLockState::Available => {}
            other => panic!("after the holder drops it the lock must be Available, got {other:?}"),
        }
    }

    /// State 3: LOCK-PROBE FAILURE. The lock could not be reached at all, and
    /// this is NOT reported as contention.
    ///
    /// The lock file lives beside the wallet, so a wallet whose parent
    /// directory is actually a FILE cannot have its lock created:
    /// `ProcessLock::acquire` fails in `create_dir_all`, which is
    /// `LockError::Io` and not contention.
    #[test]
    fn wl503_an_unreachable_lock_probes_as_probe_failed_not_contention() {
        let d = tmpdir("wl503");
        let blocker = d.join("not-a-directory");
        std::fs::write(&blocker, b"this is a file, not a directory").unwrap();
        let wallet = blocker.join("wallet.vwlt");
        match WalletLock::probe(&wallet) {
            WalletLockState::ProbeFailed { reason } => {
                assert!(!reason.is_empty(), "a probe failure must carry its reason");
            }
            WalletLockState::Held { .. } => panic!(
                "A PROBE FAILURE WAS REPORTED AS CONTENTION. This is Codex finding C1: \
                 nothing holds this lock, it could not be created, and reporting it as held \
                 tells a caller a process is running when none is."
            ),
            other => panic!("an unreachable lock must probe as ProbeFailed, got {other:?}"),
        }
    }

    /// And the same distinction survives in the error type `acquire` returns,
    /// which is what callers that take the lock for real see.
    #[test]
    fn wl504_acquire_reports_contention_and_probe_failure_as_different_errors() {
        let d = tmpdir("wl504");
        let wallet = d.join("wallet.vwlt");
        let _held = WalletLock::acquire(&wallet).unwrap();
        match WalletLock::acquire(&wallet) {
            Err(WalletStoreError::LockContention(_)) => {}
            other => panic!("a second acquire must be LockContention, got {other:?}"),
        }
        let blocker = d.join("blocker");
        std::fs::write(&blocker, b"file").unwrap();
        match WalletLock::acquire(&blocker.join("wallet.vwlt")) {
            Err(WalletStoreError::LockProbeFailed(_)) => {}
            Err(WalletStoreError::LockContention(e)) => panic!(
                "an unreachable lock was reported as contention: {e}. Codex finding C1."
            ),
            other => panic!("an unreachable lock must be LockProbeFailed, got {other:?}"),
        }
    }

    /// THE WALLET-ONLY HOLDER. Taking the wallet lock does NOT make this
    /// process a node, and the lock cannot tell the difference -- which is
    /// why the CLI asks the holder to identify itself rather than inferring
    /// it from contention (Codex finding C2). This records the property the
    /// lock itself has: it carries contention, never identity.
    #[test]
    fn wl505_the_lock_says_nothing_about_who_holds_it() {
        let d = tmpdir("wl505");
        let wallet = d.join("wallet.vwlt");
        // This test process is a wallet-only holder: there is no node here.
        let _held = WalletLock::acquire(&wallet).unwrap();
        match WalletLock::probe(&wallet) {
            WalletLockState::Held { holder } => {
                // `holder` is a pid hint at most. Nothing in the state names a
                // node, and nothing in it could: the holder here is a test.
                let _ = holder;
            }
            other => panic!("expected Held, got {other:?}"),
        }
    }
}
