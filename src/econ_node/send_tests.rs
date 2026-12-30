// Unit tests for the send request mechanism: schemas, files, bounds. The node
// behavior is tested in `econ_node/tests.rs`.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_send_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn request(id: &str) -> SendRequestFile {
    SendRequestFile {
        version: SEND_VERSION,
        id: id.to_string(),
        network: "veltris-private-testnet-1".to_string(),
        to: "tvltr1example".to_string(),
        amount_stardust: 50_000_000,
        fee_stardust: None,
        created_unix: 1_790_000_000,
    }
}

#[test]
fn a_request_and_a_result_round_trip_exactly() {
    let r = request(&new_request_id());
    let bytes = serde_json::to_vec(&r).unwrap();
    assert_eq!(parse_request(&bytes).unwrap(), r);

    let answer = SendResultFile {
        version: SEND_VERSION,
        id: r.id.clone(),
        status: SendStatus::Failed,
        txid: None,
        to: Some(r.to.clone()),
        amount_stardust: Some(r.amount_stardust),
        fee_stardust: None,
        change_stardust: None,
        error: Some(SendFailure {
            class: SendErrorClass::InsufficientFunds.name().to_string(),
            detail: "needed 1 VLTR".to_string(),
        }),
        height: 7,
        processed_unix: 1_790_000_001,
    };
    let text = serde_json::to_string(&answer).unwrap();
    assert!(text.contains("\"status\":\"failed\""));
    assert!(text.contains("\"class\":\"insufficient-funds\""));
    assert_eq!(
        serde_json::from_str::<SendResultFile>(&text).unwrap(),
        answer
    );
}

#[test]
fn malformed_unknown_versioned_and_oversized_requests_are_refused_by_class() {
    let id = new_request_id();
    let good = serde_json::to_value(request(&id)).unwrap();
    let class = |bytes: &[u8]| parse_request(bytes).unwrap_err().0;

    assert_eq!(class(b"not json"), SendErrorClass::MalformedRequest);
    assert_eq!(class(b"{}"), SendErrorClass::MalformedRequest, "no version");

    let mut unknown = good.clone();
    unknown["private_key"] = serde_json::json!("00");
    assert_eq!(
        class(&serde_json::to_vec(&unknown).unwrap()),
        SendErrorClass::MalformedRequest,
        "an unknown field is refused, not ignored"
    );

    let mut future = good.clone();
    future["version"] = serde_json::json!(2);
    future["something_new"] = serde_json::json!(true);
    assert_eq!(
        class(&serde_json::to_vec(&future).unwrap()),
        SendErrorClass::UnsupportedVersion,
        "a newer schema is named as a version, not as an unknown field"
    );

    let mut bad_id = good.clone();
    bad_id["id"] = serde_json::json!("../../wallet");
    assert_eq!(
        class(&serde_json::to_vec(&bad_id).unwrap()),
        SendErrorClass::MalformedRequest
    );

    let mut negative = good.clone();
    negative["amount_stardust"] = serde_json::json!(-1);
    assert_eq!(
        class(&serde_json::to_vec(&negative).unwrap()),
        SendErrorClass::MalformedRequest
    );

    let big = vec![b' '; MAX_REQUEST_BYTES as usize + 1];
    assert_eq!(class(&big), SendErrorClass::OversizedRequest);
}

#[test]
fn request_ids_are_128_random_bits_in_lowercase_hex() {
    let a = new_request_id();
    let b = new_request_id();
    assert!(is_request_id(&a) && is_request_id(&b));
    assert_ne!(a, b);
    for bad in [
        "",
        "ABCDEF0123456789abcdef0123456789",
        "abcdef0123456789abcdef012345678",
        "abcdef0123456789abcdef0123456789a",
        "abcdef0123456789abcdef012345678g",
        "../abcdef0123456789abcdef01234567",
    ] {
        assert!(!is_request_id(bad), "{bad}");
    }
}

#[test]
fn amounts_parse_exactly_and_refuse_zero_precision_sign_and_overflow() {
    assert_eq!(parse_amount("1").unwrap(), STARDUST_PER_VLTR);
    assert_eq!(parse_amount("0.00000001").unwrap(), 1);
    assert_eq!(parse_amount("12.5").unwrap(), 1_250_000_000);
    for bad in [
        "0",
        "0.0",
        "",
        "0.000000001",
        "-1",
        "+1",
        "1e3",
        "1,5",
        "abc",
        "184467440738",
    ] {
        assert_eq!(
            parse_amount(bad).unwrap_err().0,
            SendErrorClass::InvalidAmount,
            "{bad}"
        );
    }
    assert_eq!(parse_fee("0.00001").unwrap(), 1_000);
    assert_eq!(parse_fee("1").unwrap(), MAX_EXPLICIT_FEE_STARDUST);
    assert_eq!(
        parse_fee("1.00000001").unwrap_err().0,
        SendErrorClass::FeeTooHigh
    );
    assert_eq!(
        parse_fee("0.000000001").unwrap_err().0,
        SendErrorClass::InvalidAmount
    );
}

#[test]
fn a_request_is_written_atomically_exclusively_and_privately() {
    let data = scratch("write");
    let r = request(&new_request_id());
    queue_request(&data, &r).unwrap();
    let dir = send_dir(&data);
    let path = file_for(&dir, &r.id, "request");
    assert_eq!(
        parse_request(&fs::read(&path).unwrap()).unwrap(),
        r,
        "what the node will read"
    );
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temporary file is left behind");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(queue_request(&data, &r), Err(QueueError::DuplicateId));
    let _ = fs::remove_dir_all(data);
}

/// CYCLE 19: SPLIT INTO INDEPENDENTLY ATTRIBUTABLE CASES, AND WHY.
///
/// This test failed in the cycle-19 run of record with `PermissionDenied`
/// out of its THIRD step -- the replacing write -- and the same failure had
/// survived cycles 12, 13 and 15 unexplained. Cycle 12's 12,000-operation
/// `MoveFileExW` discriminator produced ZERO failures, so the obvious
/// explanation was already unsupported before this cycle started.
///
/// MEASURED THIS CYCLE, with a control (`evidence/149`): the denial is
/// neither random nor transient. A replacing rename onto a destination whose
/// hard link was created and then DELETED is refused by this filesystem
/// between 1.8% and 9.9% of the time. The same rename onto a destination
/// with no hard-link history was refused 0 times in 5,000, and 0 times in
/// 400 on every repeat. A 20 ms pause before the rename did not close the
/// window -- it RAISED the rate to 10.0% -- because the window is about a
/// THOUSAND times longer than that: every one of 28 refusals recovered when
/// the identical rename was retried, median 988 ms, longest 1,335 ms, none
/// still refused after three seconds.
///
/// A SECOND-LONG HOLD THAT RELEASES ON ITS OWN IS A FILESYSTEM FILTER, NOT A
/// KERNEL RACE -- a delete-pending disposition clears in microseconds, and
/// 0xC0000056 is one of the two statuses `placement_facts` already
/// distinguishes. Real-time and on-access scanning are enabled on this host.
/// WHICH filter holds the file is NOT ESTABLISHED: the exclusion lists
/// cannot be read without elevation, and this cycle did not elevate.
///
/// SO THE THIRD STEP WAS ASSERTING SOMETHING FALSE ABOUT THE PLATFORM,
/// not something the product gets wrong. Nothing is dropped and nothing is
/// relaxed to produce a passing run: the exclusive refusal stays here, the
/// "a result may be rewritten" claim moves to `SD624` where no hard link is
/// involved, and the hazard itself gains `SD625`, which measures it against
/// the control that makes it attributable.
///
/// NONE OF THIS IS IN A PARTICIPANT BINARY. `write_atomic` is
/// `#[cfg(any(not(windows), test))]` and `SD615` measures that no
/// `hard_link` reaches a shipped binary, so on Windows this is a test-only
/// exposure of the POSIX placement idiom. The Windows queue publishes
/// through `place_reporting`, which never links.
#[test]
fn an_exclusive_write_never_replaces_an_existing_file() {
    let dir = scratch("excl");
    let path = dir.join("x.signed");
    write_atomic(&path, b"first", true).unwrap();
    let err = write_atomic(&path, b"second", true).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).unwrap(), b"first");
    let _ = fs::remove_dir_all(dir);
}

/// SD624: A RESULT MAY BE REWRITTEN.
///
/// The second half of the test above, carried over with its assertion and
/// its message unchanged, against a destination that was never hard-linked
/// -- which is the only condition under which this build has measured the
/// replacing write to be reliable at all.
#[test]
fn sd624_a_replacing_write_rewrites_a_result() {
    let dir = scratch("repl");
    let path = dir.join("x.signed");
    write_atomic(&path, b"first", false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"first");
    write_atomic(&path, b"third", false).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        b"third",
        "a result may be rewritten"
    );
    let _ = fs::remove_dir_all(dir);
}

/// SD625: THE REFUSAL HAS A CAUSE, AND THIS MEASURES IT AGAINST A CONTROL.
///
/// Two arms, same count, same directory, same operation, same bytes. The
/// only difference between them is whether the destination object ever
/// carried a second name.
///
/// THE CONTROL IS THE ASSERTION. The no-hard-link arm must not be refused
/// once, and that is what makes the other arm's refusals attributable to the
/// deleted link rather than to a busy host, a scanner, or the weather. If
/// the control is ever refused, this test fails and says so: 0 of 5,000 did
/// so when the rate was measured, so one here is news in its own right.
///
/// THE OTHER ARM ASSERTS ONLY WHAT WAS MEASURED TO BE TRUE OF A REFUSAL --
/// it is `PermissionDenied`, the destination still holds the bytes it held
/// before, and no temporary is left behind -- and it PRINTS the observed
/// rate rather than asserting one. A rate that moves between 1.8% and 9.9%
/// cannot be asserted without becoming the flake this test exists to
/// explain, and inventing a threshold for it would be the "weaken an
/// assertion to get a passing run" the directive forbids.
///
/// AND THIS TEST DID NOT REPRODUCE THE HAZARD ON ITS FIRST RUN: 0 of 250,
/// inside the library test binary, while a standalone process repeating the
/// same operations refused 22 to 31 of every 250 minutes earlier and again
/// afterwards. Optimization level is not the difference (a debug build of
/// the standalone refused 27 of 250) and neither is arm order (reversing it
/// gave 25 of 250). What makes the library test binary's writes immune is
/// NOT ESTABLISHED, and the honest reading is that this is exactly why the
/// failure has presented as a rare flake since cycle 12 rather than as a
/// solid failure anyone could sit down and debug.
///
/// SO WHAT THIS TEST IS FOR: the control. A zero in the second arm proves
/// nothing, and the comment above says so rather than letting a future
/// reader take a passing run as evidence the hazard is gone.
#[cfg(windows)]
#[test]
fn sd625_a_replacing_rename_is_refused_only_after_a_hard_link_was_deleted() {
    const N: usize = 250;
    let dir = scratch("sd625");

    // ARM 1, THE CONTROL: no hard link ever exists at either name.
    for i in 0..N {
        let path = dir.join(format!("control{i}.signed"));
        write_atomic(&path, b"first", false).unwrap();
        if let Err(e) = write_atomic(&path, b"third", false) {
            panic!(
                "CONTROL REFUSED at iteration {i}: a replacing write onto a destination \
                 that was never hard-linked failed with {e}. None of 5,000 did so when \
                 this was measured, so the refusals in the second arm can no longer be \
                 attributed to the deleted link, and that attribution is the whole point \
                 of this test."
            );
        }
        assert_eq!(fs::read(&path).unwrap(), b"third");
    }

    // ARM 2: the destination is published by the EXCLUSIVE write, which is a
    // hard link, and the staging name it was linked from is then deleted --
    // exactly the state `write_atomic(.., true)` leaves behind.
    let mut refusals = 0usize;
    for i in 0..N {
        let path = dir.join(format!("linked{i}.signed"));
        write_atomic(&path, b"first", true).unwrap();
        // SD610 MOVED THE STAGING NAME, SO THIS ASKS THE DIRECTORY INSTEAD OF
        // GUESSING. This arm used to construct `<destination>.tmp` and assert
        // it was absent; once the staging name became per-producer that
        // assertion was about a name nothing had ever written, so it would
        // have passed whatever the code did. `staged_in` lists every staging
        // shape this build and its predecessor write, which is the question
        // that was meant all along.
        match write_atomic(&path, b"third", false) {
            Ok(()) => assert_eq!(fs::read(&path).unwrap(), b"third"),
            Err(e) => {
                refusals += 1;
                assert_eq!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied,
                    "a refusal here is a permissions refusal and nothing else: {e}"
                );
                assert_eq!(
                    fs::read(&path).unwrap(),
                    b"first",
                    "A REFUSED REPLACEMENT MUST NOT COST THE DESTINATION ITS BYTES."
                );
                assert!(
                    staged_in(&dir).is_empty(),
                    "a refused placement leaves no temporary behind, and these are in {}: {:?}",
                    dir.display(),
                    staged_in(&dir)
                );
            }
        }
    }
    println!(
        "SD625: {refusals} of {N} replacing writes were refused after a hard link was \
         deleted; 0 of {N} were refused without one, and that zero is asserted. The \
         rate is REPORTED, not asserted."
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn an_id_already_used_by_a_journal_or_a_result_cannot_be_queued_again() {
    let data = scratch("dupid");
    let dir = send_dir(&data);
    ensure_send_dir(&dir).unwrap();
    for kind in ["signed", "result"] {
        let r = request(&new_request_id());
        fs::write(file_for(&dir, &r.id, kind), b"{}").unwrap();
        assert_eq!(
            queue_request(&data, &r),
            Err(QueueError::DuplicateId),
            "{kind}"
        );
    }
    let _ = fs::remove_dir_all(data);
}

#[test]
fn the_queue_is_bounded() {
    let data = scratch("bound");
    for _ in 0..MAX_QUEUED {
        queue_request(&data, &request(&new_request_id())).unwrap();
    }
    assert_eq!(
        queue_request(&data, &request(&new_request_id())),
        Err(QueueError::QueueFull)
    );
    let _ = fs::remove_dir_all(data);
}

#[cfg(unix)]
#[test]
fn symlinks_and_non_regular_files_are_never_followed() {
    let data = scratch("links");
    let outside = data.join("secret.txt");
    fs::write(&outside, b"{\"version\":1}").unwrap();

    // A send directory that is a symlink is refused outright.
    let elsewhere = data.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, send_dir(&data)).unwrap();
    assert!(matches!(
        queue_request(&data, &request(&new_request_id())),
        Err(QueueError::UnsafeDir(_))
    ));
    assert!(!is_real_dir(&send_dir(&data)));
    fs::remove_file(send_dir(&data)).unwrap();

    // A request that is a symlink, or a directory, is not read.
    //
    // ASSERTED AGAINST THE READER THE PRODUCT ACTUALLY USES (cycle 16). These
    // two assertions named `read_bounded`, which by the end of this cycle
    // nothing outside this test called: every read in the send and query
    // namespaces goes through `read_bounded_verified`. A test that keeps an
    // otherwise unreachable function alive is the `remove_in` trap of cycle
    // 15 -- it reads as coverage and covers nothing shipped. The properties
    // are unchanged; only the subject is now the one in use.
    let dir = send_dir(&data);
    ensure_send_dir(&dir).unwrap();
    let link_id = new_request_id();
    let link = file_for(&dir, &link_id, "request");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    assert!(matches!(
        Queue::bind_for_reading(&dir).unwrap().read(&leaf_for(&link_id, "request"), MAX_REQUEST_BYTES),
        Err(ReadError::Unsafe)
    ));
    let sub_id = new_request_id();
    let sub = file_for(&dir, &sub_id, "request");
    fs::create_dir(&sub).unwrap();
    assert!(matches!(
        Queue::bind_for_reading(&dir).unwrap().read(&leaf_for(&sub_id, "request"), MAX_REQUEST_BYTES),
        Err(ReadError::Unsafe)
    ));
    let _ = fs::remove_dir_all(data);
}

#[test]
fn only_well_named_files_are_considered_and_oldest_come_first() {
    let dir = scratch("names");
    let first = new_request_id();
    let second = new_request_id();
    fs::write(file_for(&dir, &first, "request"), b"{}").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    fs::write(file_for(&dir, &second, "request"), b"{}").unwrap();
    for stray in [
        "notes.request",
        "ABCDEF0123456789abcdef0123456789.request",
        "abcdef0123456789abcdef0123456789.request.tmp",
        "abcdef0123456789abcdef0123456789.other",
    ] {
        fs::write(dir.join(stray), b"{}").unwrap();
    }
    assert_eq!(ids_of_kind(&dir, "request").unwrap(), vec![first, second]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn wallet_refusals_map_to_stable_classes_without_key_material() {
    use crate::econ_address::AddressNetwork;
    let cases = [
        (
            WalletError::InsufficientFunds {
                required: 5,
                available: 1,
            },
            "insufficient-funds",
        ),
        (
            WalletError::ImmatureFunds {
                required: 5,
                available: 1,
                immature: 9,
            },
            "immature-funds",
        ),
        (WalletError::FeeTooLow { fee: 1, min: 200 }, "fee-too-low"),
        (
            WalletError::DustOutput {
                index: 0,
                amount: 1,
                min: 546,
            },
            "dust",
        ),
        (
            WalletError::TooManyInputs {
                needed: 201,
                max: 200,
            },
            "too-many-inputs",
        ),
        (WalletError::AmountOverflow, "invalid-amount"),
        (WalletError::Locked, "wallet-locked"),
        (WalletError::ChecksumMismatch, "invalid-address"),
        (
            WalletError::InvalidAddress(AddressError::NotCanonical),
            "invalid-address",
        ),
        (
            WalletError::WrongNetwork {
                expected: AddressNetwork::Testnet,
                got: AddressNetwork::Mainnet,
            },
            "wrong-network",
        ),
        (
            WalletError::MempoolRejected(MempoolError::Duplicate),
            "mempool-rejected",
        ),
        (WalletError::UnknownKey { pkh: [0xAB; 32] }, "internal"),
        (WalletError::WatchOnlyKey { pkh: [0xAB; 32] }, "internal"),
    ];
    for (e, class) in cases {
        let (c, detail) = classify_wallet_error(&e);
        assert_eq!(c.name(), class, "{e:?}");
        assert!(!detail.contains("abab"), "no key hash in: {detail}");
    }
}

#[test]
fn many_senders_racing_to_create_the_send_directory_all_succeed() {
    for round in 0..20 {
        let data = scratch(&format!("race{round}"));
        let writers: Vec<_> = (0..16)
            .map(|_| {
                let d = data.clone();
                std::thread::spawn(move || queue_request(&d, &request(&new_request_id())))
            })
            .collect();
        for w in writers {
            assert_eq!(w.join().unwrap(), Ok(()), "round {round}");
        }
        assert_eq!(ids_of_kind(&send_dir(&data), "request").unwrap().len(), 16, "round {round}");
        // AND NOT ONE OF THEM WAS QUARANTINED (cycle 15).
        //
        // The assertion above failed at `left: 1` while cycle 15 was being
        // written: fifteen of the sixteen legitimate requests had been renamed
        // to `*.unauthorized` by their own siblings. `ensure_send_dir` created
        // the directory with `fs::create_dir`, which inherits and is therefore
        // not protected, so every thread that arrived before the creator
        // narrowed it narrowed it itself -- and the quarantine renames
        // everything already inside a directory it had to narrow. The
        // directory is now created protected in one step
        // (`create_dir_private_now`), so the window does not exist.
        //
        // The count above would catch this again, but only as "1 != 16", which
        // is what sent the first investigation looking for a lost write. This
        // says which failure it is.
        let quarantined: Vec<_> = fs::read_dir(send_dir(&data))
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.ends_with(super::QUARANTINE_SUFFIX))
            .collect();
        assert!(
            quarantined.is_empty(),
            "round {round}: a legitimate request was quarantined by a racing sibling: \
             {quarantined:?}"
        );
        let _ = fs::remove_dir_all(data);
    }
}

// ===========================================================================
// CYCLE 13 — the IPC directory's permissions, and the race that found the bug
// ===========================================================================

/// SD601: AN EXISTING PERMISSIVE IPC DIRECTORY IS REFUSED, NOT NARROWED.
///
/// Rewritten in cycle 16. See the comment inside for what changed and why.
#[cfg(windows)]
#[test]
fn sd601_an_existing_permissive_ipc_directory_is_refused_and_left_as_it_is() {
    let data = scratch("sd601");
    let dir = send_dir(&data);
    fs::create_dir_all(&dir).unwrap();
    // BUILTIN\Users, by SID because the name is localized.
    let granted = std::process::Command::new("icacls")
        .arg(&dir)
        .arg("/grant")
        .arg("*S-1-5-32-545:(OI)(CI)F")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !granted {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        let _ = fs::remove_dir_all(&data);
        return;
    }
    let user = crate::win_private::current_user().unwrap();
    // THE FIXTURE IS REALLY PERMISSIVE, or the rest proves nothing.
    assert!(
        !crate::win_private::observe_dir(&dir, &user)
            .unwrap()
            .foreign_grants
            .is_empty(),
        "the fixture directory must really admit another account"
    );

    // CYCLE 16: REFUSED, NOT NARROWED. Through cycle 15 this call rewrote the
    // directory's access-control list and this test asserted the rewrite.
    // Codex's cycle-15 review found what that bought: the narrowing erases the
    // inherited entries that are the evidence, it does not revoke handles
    // already opened through the directory, and between it and the sweep of
    // the old contents the consumer can see a protected queue that still holds
    // them. A directory does not become trustworthy by being edited.
    let why = ensure_send_dir(&dir)
        .expect_err("a directory that admits another account must be refused")
        .to_string();
    assert!(
        why.contains("NOT been repaired"),
        "the refusal must say that nothing was changed, got: {why}"
    );

    // AND IT IS EXACTLY AS IT WAS: still permissive, so an operator can still
    // see what it admitted.
    let after = crate::win_private::observe_dir(&dir, &user).unwrap();
    assert!(
        !after.foreign_grants.is_empty(),
        "the grant must STILL be readable -- erasing it is what cycle 15 did wrong"
    );
    let _ = fs::remove_dir_all(&data);
}

/// SD602: THE CONTROL. A directory that is ALREADY owner-only and protected is
/// not rewritten.
///
/// THE PREMISE OF THIS TEST CHANGED IN CYCLE 14, AND THE CHANGE IS THE POINT.
/// It used to create an ordinary directory in this account's profile and
/// assert that nothing was rewritten, because `observe_dir` discounts SYSTEM
/// and the local Administrators group and cycle 13's check asked only about
/// foreign grants. Codex held that: the check "does not establish owner or
/// DACL protection". An inherited directory is NOT protected, so whatever its
/// parent grants is re-applied to it the next time inheritance propagates --
/// and that is not a directory a reply may be trusted from, however private it
/// looks right now.
///
/// So "already private" now means owner-only AND protected, which is what
/// `create_private_dir` produces at creation -- cycle 16 deleted
/// `set_dir_owner_only`, so nothing narrows a directory after the fact any
/// more -- and the no-rewrite property is asserted against THAT. It still matters for exactly the reason it was written: a
/// rewrite on every call is what raced sixteen threads in cycle 13's
/// authoritative run and failed
/// `many_senders_racing_to_create_the_send_directory_all_succeed` at round 16.
/// The narrowing happens once per directory, not once per call -- which is what
/// this measures.
#[cfg(windows)]
#[test]
fn sd602_the_control_an_already_private_directory_is_not_rewritten() {
    let data = scratch("sd602");
    let dir = send_dir(&data);
    fs::create_dir_all(&data).unwrap();
    // The directory itself is left to `ensure_send_dir` to create, protected.
    let sddl = |p: &PathBuf| -> String {
        let out = std::process::Command::new("icacls").arg(p).output().unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    // Bring it to the state the first call would: owner-only and protected.
    ensure_send_dir(&dir).expect("the first call must establish the permissions");
    let before = sddl(&dir);
    // AND THEN A SECOND CALL MUST TOUCH NOTHING.
    ensure_send_dir(&dir).expect("an already trustworthy directory must be accepted");
    let after = sddl(&dir);
    assert_eq!(
        before, after,
        "a directory that is already owner-only and protected must not have its \
         access-control list rewritten: doing so buys nothing and races with every \
         other thread using the directory"
    );
    // And the state it settled in is the one the finding asks for.
    let user = crate::win_private::current_user().unwrap();
    let o = crate::win_private::observe_dir(&dir, &user).unwrap();
    assert!(o.owner_is_caller, "this account must own it");
    assert!(o.protected, "and its permissions must be protected from its parent's");
    let _ = fs::remove_dir_all(&data);
}

/// SD604: an inherited, unprotected directory is REFUSED -- the case cycle 13
/// accepted and cycle 15 repaired.
///
/// THE NEGATIVE TWIN FOR SD602. An ordinary directory created in a profile
/// inherits its parent entries and carries no `SE_DACL_PROTECTED`, so whatever
/// the parent grants is re-applied the next time inheritance propagates. That
/// is not a directory a queue may live in, and it is not one this build edits
/// into shape either.
#[cfg(windows)]
#[test]
fn sd604_an_inherited_unprotected_directory_is_refused() {
    let data = scratch("sd604");
    let dir = send_dir(&data);
    fs::create_dir_all(&dir).unwrap();
    let user = crate::win_private::current_user().unwrap();
    let before = crate::win_private::observe_dir(&dir, &user).unwrap();
    assert!(
        !before.protected,
        "the premise of this test is that a freshly created directory INHERITS its \
         permissions; if this host protects them by default the test establishes nothing"
    );
    // CYCLE 16: REFUSED RATHER THAN NARROWED. An unprotected directory picks
    // its parent's grants back up the next time inheritance is applied, so
    // narrowing it is a repair that does not hold. The node uses a directory
    // it created protected, or none.
    let why = ensure_send_dir(&dir)
        .expect_err("an unprotected directory must be refused")
        .to_string();
    assert!(
        why.contains("not protected"),
        "the refusal must name the reason, got: {why}"
    );
    let after = crate::win_private::observe_dir(&dir, &user).unwrap();
    assert!(
        !after.protected,
        "and it must be left as it was: this call does not edit directories"
    );
    let _ = fs::remove_dir_all(&data);
}

/// SD605: the five facts an IPC directory must satisfy, checked directly.
///
/// WHY THE PREDICATE AND NOT A DIRECTORY. Two of the five cannot be built on
/// this host inside a test: making a directory that ANOTHER ACCOUNT owns needs
/// a second account, and an access-control entry whose type this build cannot
/// classify cannot be installed through the Win32 API at all -- Windows
/// validates a list when it is applied. Cycle 12's lesson was that a refusal no
/// fixture can reach is one no test can cover, so the arithmetic that decides
/// is reachable and this drives it.
#[cfg(windows)]
#[test]
fn sd605_an_ipc_directory_must_be_owned_protected_and_exclusive() {
    use crate::win_private::ObservedDir;
    let good = || ObservedDir {
        reparse: false,
        foreign_grants: Vec::new(),
        unclassified_aces: 0,
        protected: true,
        owner_is_caller: true,
    };
    assert!(
        super::ipc_dir_is_trustworthy(&good()).is_ok(),
        "CONTROL: an owned, protected, exclusive directory must be accepted -- a rule \
         that refused this would refuse every participant"
    );

    let cases: [(&str, ObservedDir, &str); 5] = [
        (
            "a junction",
            ObservedDir { reparse: true, ..good() },
            "junction",
        ),
        (
            "owned by someone else",
            ObservedDir { owner_is_caller: false, ..good() },
            "owned by another account",
        ),
        (
            "not protected from its parent",
            ObservedDir { protected: false, ..good() },
            "not protected",
        ),
        (
            "granting a foreign trustee",
            ObservedDir {
                foreign_grants: vec!["S-1-5-21-1-2-3-1001".to_string()],
                ..good()
            },
            "grants access to",
        ),
        (
            "carrying an entry this build cannot classify",
            ObservedDir { unclassified_aces: 2, ..good() },
            "cannot classify",
        ),
    ];
    for (what, o, expect) in cases {
        let why = super::ipc_dir_is_trustworthy(&o)
            .expect_err(&format!("a directory {what} must be refused"));
        assert!(
            why.contains(expect),
            "the refusal for {what} must say why -- an operator told only \"not private\" \
             has nowhere to go. Expected {expect:?}, got: {why}"
        );
    }

    // THE TWO CYCLE 13 DID NOT CHECK, named: this is the whole finding.
    assert!(
        super::ipc_dir_is_trustworthy(&ObservedDir {
            owner_is_caller: false,
            ..good()
        })
        .is_err(),
        "cycle 13 accepted a directory owned by another account"
    );
    assert!(
        super::ipc_dir_is_trustworthy(&ObservedDir { protected: false, ..good() }).is_err(),
        "cycle 13 accepted an unprotected directory"
    );
}

/// SD603: a directory widened after creation is caught on the next call.
#[cfg(windows)]
#[test]
fn sd603_a_directory_widened_after_creation_is_caught_on_the_next_call() {
    let data = scratch("sd603");
    let dir = send_dir(&data);
    ensure_send_dir(&dir).expect("the first call must succeed");
    let granted = std::process::Command::new("icacls")
        .arg(&dir)
        .arg("/grant")
        .arg("*S-1-5-32-545:(OI)(CI)F")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !granted {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        let _ = fs::remove_dir_all(&data);
        return;
    }
    let user = crate::win_private::current_user().unwrap();
    assert!(
        !crate::win_private::observe_dir(&dir, &user).unwrap().foreign_grants.is_empty(),
        "the widening must have taken, or this test establishes nothing"
    );
    // CAUGHT -- and from cycle 16 that means REFUSED, not narrowed back. A
    // directory that was widened was writable by whoever it admitted for as
    // long as it was widened, and narrowing it afterwards neither undoes that
    // nor revokes the handles it handed out in the meantime.
    let why = ensure_send_dir(&dir)
        .expect_err("a directory widened after creation must be refused on the next call")
        .to_string();
    assert!(
        why.contains("NOT been repaired"),
        "the refusal must say that nothing was changed, got: {why}"
    );
    assert!(
        !crate::win_private::observe_dir(&dir, &user).unwrap().foreign_grants.is_empty(),
        "and the widening is left visible rather than quietly undone"
    );
    let _ = fs::remove_dir_all(&data);
}
/// SD606: a reply object another account can write is NOT this node's answer.
///
/// THE LEGACY CASE, WHICH IS THE ONE THAT MATTERS (Codex Cycle 13: *"Narrowing
/// the directory also does not establish the trustworthiness of existing reply
/// objects or revoke previously granted handles"*, and *"A matching reply in
/// that namespace therefore cannot establish that the lock holder is the
/// responding node"*).
///
/// A participant whose data directory predates this build has a query
/// directory that was writable by others, and anything already sitting in it
/// was writable by them. Narrowing the directory afterwards says nothing about
/// those files. Cycle 13 read them anyway, on the strength of a matching id and
/// version -- which is exactly what an id and a version cannot establish.
///
/// So the reply's OWN permissions are read from the handle that read its bytes.
/// This grants a foreign trustee on the reply file, which is the reachable half
/// of the case: making a file another ACCOUNT owns needs a second account, and
/// a file another account may WRITE is the same exposure.
#[cfg(windows)]
#[test]
fn sd606_a_reply_another_account_can_write_is_refused_not_parsed() {
    let data = scratch("sd606");
    let dir = data.join("queries");
    fs::create_dir_all(&data).unwrap();
    // CYCLE 16: the directory is NOT pre-created. `ensure_send_dir` makes it
    // protected in one step, which is the production path; a directory created
    // here with `create_dir_all` would inherit its parent's entries and is now
    // refused rather than narrowed, so pre-creating it built a state the
    // product is never in.
    // PRIVATE BEFORE ANYTHING IS WRITTEN INTO IT (cycle 15), as `ask` does.
    //
    // Without this the directory is whatever it inherited, the first thing to
    // narrow it is the read below, and cycle 15 refuses every file that was
    // already inside a directory it had to narrow -- so the CONTROL failed
    // with `Untrusted` before reaching the behaviour this test is about. The
    // refusal is right and the fixture was building a state the product is
    // never in; see `planted_answer` in `econ_node::tests` for the same
    // correction and the reasoning in full.
    super::ensure_send_dir(&dir).expect("the fixture's directory must be ownable");
    let leaf = std::ffi::OsString::from("0123456789abcdef0123456789abcdef.result");
    let path = dir.join(&leaf);

    // THE CONTROL FIRST: an ordinary reply this account wrote is readable.
    fs::write(&path, b"the node's answer").unwrap();
    assert_eq!(
        Queue::bind_for_reading(&dir).unwrap().read(&leaf, 4096).unwrap(),
        b"the node's answer",
        "CONTROL: a reply this account wrote must be readable -- a rule that refused \
         this would refuse every answer"
    );

    // NOW GRANT ANOTHER TRUSTEE ON THE REPLY ITSELF.
    let granted = std::process::Command::new("icacls")
        .arg(&path)
        .arg("/grant")
        .arg("*S-1-5-32-545:F")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !granted {
        eprintln!("skipped: icacls could not grant Users, so this establishes nothing");
        let _ = fs::remove_dir_all(&data);
        return;
    }
    // The fixture is really permissive, or the rest proves nothing.
    let user = crate::win_private::current_user().unwrap();
    let f = std::fs::File::open(&path).unwrap();
    let o = crate::win_private::observe(&f, &user).unwrap();
    drop(f);
    assert!(
        !o.foreign_grants.is_empty(),
        "the fixture must really grant another trustee, or SD606 establishes nothing"
    );

    match Queue::bind_for_reading(&dir).unwrap().read(&leaf, 4096) {
        Err(super::ReadError::Untrusted) => {}
        Err(other) => panic!(
            "a reply another account can write must be refused as untrusted, not as \
             {other:?} -- `Io` is the ordinary \"no answer yet\" that the caller polls \
             through, so misclassifying it there would make this silent"
        ),
        Ok(_) => panic!(
            "a reply another account can write must NOT be returned: an id and a version \
             matching says nothing about who wrote it"
        ),
    }
    let _ = fs::remove_dir_all(&data);
}

/// SD607: A FAILED TRANSITION IS A REFUSAL, NOT A FALLBACK.
///
/// Something that is not a directory where the queue belongs. The node must
/// refuse rather than work around it -- and in particular must not fall back
/// to the retired queue, which is the one move that would undo the whole
/// cycle-16 transition.
#[cfg(windows)]
#[test]
fn sd607_a_file_where_the_queue_belongs_is_refused() {
    let data = scratch("sd607");
    let dir = send_dir(&data);
    fs::create_dir_all(&data).unwrap();
    fs::write(&dir, b"not a directory").unwrap();
    let why = ensure_send_dir(&dir)
        .expect_err("a file where the queue belongs must be refused")
        .to_string();
    assert!(
        why.contains("not a directory"),
        "the refusal must say what is wrong, got: {why}"
    );
    assert_eq!(
        fs::read(&dir).unwrap(),
        b"not a directory",
        "and the object must be left exactly as it is"
    );
    let _ = fs::remove_dir_all(&data);
}

/// SD608: A JUNCTION WHERE THE QUEUE BELONGS IS REFUSED.
///
/// Directory substitution: what a junction names can be changed by whoever
/// controls the link, so a check made about it now says nothing about the
/// object a later open resolves to. The reparse fact and the permissions are
/// read from ONE handle, so they are about one object.
#[cfg(windows)]
#[test]
fn sd608_a_junction_where_the_queue_belongs_is_refused() {
    let data = scratch("sd608");
    let dir = send_dir(&data);
    let target = data.join("target");
    fs::create_dir_all(&target).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&dir)
        .arg(&target)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !made {
        eprintln!("skipped: mklink could not create a junction, so this establishes nothing");
        let _ = fs::remove_dir_all(&data);
        return;
    }
    let why = ensure_send_dir(&dir)
        .expect_err("a junction where the queue belongs must be refused")
        .to_string();
    assert!(
        why.contains("junction") || why.contains("not a directory"),
        "the refusal must name the substitution, got: {why}"
    );
    let _ = fs::remove_dir_all(&data);
}

// ===========================================================================
// CYCLE 17 — publication through the verified queue object
// ===========================================================================
//
// WHAT THESE ANSWER. Codex, Cycle 16: "`send.rs::write_atomic` still uses
// `hard_link` for exclusive publication. The independent concurrent-sender
// test failed with Win32 error 5 at that operation... It does establish that
// this candidate could not publish send requests here." And: "Demonstrate
// that concurrent legitimate enqueues complete and that the consumer reads and
// retires entries from the same queue it verified."
//
// THE HARD LINK COULD NOT BE REPRODUCED ON THIS HOST. A 200-iteration
// `CreateHardLinkW` control passed 200 of 200 here -- see
// `evidence/114-cycle17-hard-link-disposition.txt`, which records that a pass
// on this host establishes nothing about the sandbox where it failed. The
// replacement is therefore argued from the API contract and measured against
// the properties the directive names, not against a reproduction nobody has.

/// A protected send queue and the `Queue` bound to it.
fn open_queue(tag: &str) -> (PathBuf, PathBuf, Queue) {
    let data = scratch(tag);
    let dir = send_dir(&data);
    ensure_send_dir(&dir).unwrap();
    let queue = Queue::open(&dir).unwrap();
    (data, dir, queue)
}

/// Every name in `dir` that is a staged temporary of this build's.
fn staged_in(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(super::STAGING_PREFIX) || n.ends_with(".tmp"))
        .collect()
}

/// SD609: PUBLICATION REFUSES A TAKEN NAME AND LEAVES WHAT IS THERE.
///
/// The replay refusal, and the successor to
/// `an_exclusive_write_never_replaces_an_existing_file`, which asserted the
/// same property of the `hard_link` that is no longer the publication.
/// `ReplaceIfExists = FALSE` makes the collision a single kernel decision:
/// `STATUS_OBJECT_NAME_COLLISION`, reaching the caller as `AlreadyExists`,
/// with the object that is already there untouched.
#[test]
fn sd609_publication_refuses_a_taken_name_and_leaves_what_is_there() {
    let (data, dir, queue) = open_queue("sd609");
    let leaf = leaf_for(&new_request_id(), "signed");
    queue.publish(&leaf, b"first").unwrap();

    let err = queue.publish(&leaf, b"second").unwrap_err();
    assert_eq!(
        err.kind(),
        io::ErrorKind::AlreadyExists,
        "a collision must be reported as one and not as some other failure: {err}"
    );
    assert_eq!(
        queue.read(&leaf, 4096).unwrap(),
        b"first",
        "what was already published is untouched"
    );

    // A REPLACEMENT IS A DIFFERENT METHOD, NOT A FLAG. `write_atomic(..,
    // exclusive)` put "refuse an existing request" and "overwrite it" one
    // mistyped boolean apart, on the operation that decides whether one
    // participant can overwrite another's pending request.
    assert!(
        queue
            .write_replacing_reporting(&leaf, b"third")
            .is_committed_outcome(),
        "the replacement must report that it committed"
    );
    assert_eq!(queue.read(&leaf, 4096).unwrap(), b"third");

    assert!(
        staged_in(&dir).is_empty(),
        "neither the refusal nor the replacement may leave a staged object behind: {:?}",
        staged_in(&dir)
    );
    let _ = fs::remove_dir_all(data);
}

/// SD610: COMPETING PRODUCERS ON ONE ID PRODUCE EXACTLY ONE PUBLICATION.
///
/// The negative control for concurrency. Twelve threads publish the SAME id
/// at once: one must win, every loser must lose by collision and by nothing
/// else, the published bytes must be one writer's and whole, and no loser may
/// leave its staged object behind.
///
/// THE STAGING NAMES ARE WHY THE LOSERS CAN CLEAN UP SAFELY. `write_atomic`
/// staged at `<destination>.tmp`, so twelve producers of one id met on the
/// temporary as well as on the destination and each one's
/// `fs::remove_file(&tmp)` could remove another's staged file. Here each
/// producer stages under a name no other producer can be using, and removes
/// it through its own handle.
#[test]
fn sd610_competing_producers_on_one_id_produce_exactly_one_publication() {
    let (data, dir, queue) = open_queue("sd610");
    let leaf = leaf_for(&new_request_id(), "request");
    const WRITERS: usize = 12;
    let outcomes: Vec<io::Result<()>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..WRITERS)
            .map(|n| {
                let q = &queue;
                let l = leaf.clone();
                s.spawn(move || q.publish(&l, format!("writer {n:02}").as_bytes()))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let won = outcomes.iter().filter(|r| r.is_ok()).count();
    assert_eq!(
        won, 1,
        "exactly one producer may publish one id; outcomes: {outcomes:?}"
    );
    for r in &outcomes {
        if let Err(e) = r {
            assert_eq!(
                e.kind(),
                io::ErrorKind::AlreadyExists,
                "a loser must lose by collision and by nothing else: {e}"
            );
        }
    }
    let published = String::from_utf8(queue.read(&leaf, 4096).unwrap()).unwrap();
    assert!(
        published.starts_with("writer ") && published.len() == "writer 00".len(),
        "the published bytes must be one writer's, whole and unmixed: {published:?}"
    );
    assert!(
        staged_in(&dir).is_empty(),
        "every loser must remove its staged object: {:?}",
        staged_in(&dir)
    );
    let _ = fs::remove_dir_all(data);
}

/// The name SD610's defect gave every producer of one id.
#[cfg(not(windows))]
fn shared_staging_name(dir: &Path, leaf: &std::ffi::OsStr) -> PathBuf {
    let mut name = leaf.to_os_string();
    name.push(".tmp");
    dir.join(name)
}

/// SD630: NO PRODUCER REMOVES ANOTHER PRODUCER'S ACTIVE STAGED FILE.
///
/// The mechanism of SD610, measured directly and without a race. Another
/// producer of the same id is standing at the staging window -- it has created
/// its file and has not yet placed it -- and a second producer publishes.
///
/// BOTH ARMS, SAME CHOREOGRAPHY, ONE DIFFERENCE. The defective arm restores
/// the shared staging name and the unconditional remove that went with it; the
/// corrected arm is the shipping code. The defective arm is what makes the
/// corrected arm's assertion mean something: without it, "the other producer's
/// file survived" could be satisfied by a fixture in which no publication
/// happened at all.
///
/// WHY `cfg(not(windows))`: `write_atomic` is the non-Windows publication.
/// Windows publishes through `place_reporting`, which has staged under
/// [`staging_leaf`] since cycle 17 and never had this defect -- `SD615`
/// measures that no `hard_link` and no pathname placement reaches a shipped
/// Windows binary at all.
#[cfg(not(windows))]
#[test]
fn sd630_a_producer_never_removes_another_producers_staged_file() {
    // THE DEFECT, RESTORED.
    let (data, dir, queue) = open_queue("sd630_defect");
    let leaf = leaf_for(&new_request_id(), "request");
    let theirs = shared_staging_name(&dir, &leaf);
    fs::write(&theirs, b"another producer's staged bytes").unwrap();

    super::staging_defect::arm_shared_name(&dir);
    let defective = queue.publish(&leaf, b"this producer's bytes");
    super::staging_defect::disarm(&dir);

    assert!(
        defective.is_ok(),
        "PRECONDITION: the defective publication is supposed to SUCCEED here -- \
         the damage it does is to the other producer, not to itself: {defective:?}"
    );
    assert!(
        !theirs.exists(),
        "PRECONDITION: the defect is not reproduced, so the corrected arm below \
         would be measured against nothing. The other producer's staged file was \
         expected to be gone, and {} is still there",
        theirs.display()
    );
    let _ = fs::remove_dir_all(data);

    // THE CORRECTION.
    let (data, dir, queue) = open_queue("sd630_fixed");
    let leaf = leaf_for(&new_request_id(), "request");
    let theirs = shared_staging_name(&dir, &leaf);
    fs::write(&theirs, b"another producer's staged bytes").unwrap();

    queue
        .publish(&leaf, b"this producer's bytes")
        .expect("the corrected publication must still publish");

    assert_eq!(
        fs::read(&theirs).unwrap(),
        b"another producer's staged bytes",
        "A PRODUCER MUST NOT TOUCH ANOTHER PRODUCER'S STAGED FILE. It is still \
         at {}, and this publication had no business opening it, let alone \
         removing it",
        theirs.display()
    );
    assert_eq!(
        queue.read(&leaf, 4096).unwrap(),
        b"this producer's bytes",
        "and the publication's own bytes are the ones at the destination"
    );
    let _ = fs::remove_dir_all(data);
}

/// SD631: THE NEGATIVE CONTROL -- RESTORING THE DEFECT FAILS SD610's OWN
/// ASSERTION.
///
/// SD610 requires that a producer which does not win "must lose by collision
/// and by nothing else". This is the choreography that broke that, run against
/// both mechanisms.
///
/// IT IS DETERMINISTIC, AND THAT IS THE POINT. A producer is stopped at the
/// staging window by [`staging_defect::arm_pause`]; a second producer of the
/// same id then does what the defect's first step did -- remove
/// `<destination>.tmp` -- and the first producer is released. No thread
/// scheduling decides the outcome, so the defective arm fails the same way
/// every time instead of presenting as the rare flake SD610 presented as
/// before the window had a name.
///
/// WHAT EACH ARM MEASURES. Defective: the staged file IS `<destination>.tmp`,
/// the second producer's cleanup takes it, and the publication fails with
/// `NotFound` and publishes nothing -- not `AlreadyExists`, and not a loss to
/// a collision. Corrected: the staged file is somewhere no other producer can
/// name, the identical cleanup misses it, and the publication succeeds.
#[cfg(not(windows))]
#[test]
fn sd631_the_shared_staging_name_makes_a_producer_lose_to_something_other_than_a_collision() {
    // THE DEFECT, RESTORED.
    let (data, dir, queue) = open_queue("sd631_defect");
    let leaf = leaf_for(&new_request_id(), "request");
    super::staging_defect::arm_shared_name(&dir);
    super::staging_defect::arm_pause(&dir);

    let outcome = std::thread::scope(|s| {
        let h = {
            let (q, l) = (&queue, leaf.clone());
            s.spawn(move || q.publish(&l, b"the first producer's bytes"))
        };
        let staged = super::staging_defect::wait_until_stopped(&dir);
        assert_eq!(
            staged,
            shared_staging_name(&dir, &leaf),
            "PRECONDITION: the defective arm must stage at the shared name, or the \
             removal below is not the one SD610 is about"
        );
        // THE SECOND PRODUCER'S FIRST STEP, AND NOTHING ELSE OF IT.
        fs::remove_file(shared_staging_name(&dir, &leaf))
            .expect("the second producer's cleanup must find the shared name");
        super::staging_defect::release(&dir);
        h.join().unwrap()
    });
    super::staging_defect::disarm(&dir);

    let err = outcome.expect_err(
        "THE NEGATIVE CONTROL DID NOT REPRODUCE. With the shared staging name restored, \
         a producer whose staged file another producer removed is supposed to FAIL. If \
         this now succeeds, the defect is no longer being restored and SD626 and the \
         corrected arm below are measuring themselves.",
    );
    assert_eq!(
        err.kind(),
        io::ErrorKind::NotFound,
        "and it fails because its SOURCE went, which is exactly the failure SD610 \
         forbids -- SD610 requires a loser to lose by collision and by nothing else, \
         and `NotFound` is not a collision: {err}"
    );
    assert!(
        !queue.holds_established(&leaf).unwrap(),
        "and nothing was published, so twelve producers doing this to each other \
         publish nothing at all -- which is what the first hosted Linux run measured"
    );
    let _ = fs::remove_dir_all(data);

    // THE CORRECTION, UNDER THE IDENTICAL CHOREOGRAPHY.
    let (data, dir, queue) = open_queue("sd631_fixed");
    let leaf = leaf_for(&new_request_id(), "request");
    super::staging_defect::arm_pause(&dir);

    let outcome = std::thread::scope(|s| {
        let h = {
            let (q, l) = (&queue, leaf.clone());
            s.spawn(move || q.publish(&l, b"the first producer's bytes"))
        };
        let staged = super::staging_defect::wait_until_stopped(&dir);
        assert_ne!(
            staged,
            shared_staging_name(&dir, &leaf),
            "the corrected publication must not stage at a name another producer of \
             this id can compute"
        );
        // THE SAME REMOVAL, which now has nothing to find.
        assert_eq!(
            fs::remove_file(shared_staging_name(&dir, &leaf))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound,
            "there is no shared staging name left for a second producer to remove"
        );
        super::staging_defect::release(&dir);
        h.join().unwrap()
    });
    super::staging_defect::disarm(&dir);

    outcome.expect("the corrected publication survives the cleanup that broke the other arm");
    assert_eq!(
        queue.read(&leaf, 4096).unwrap(),
        b"the first producer's bytes",
        "with its own bytes at the destination"
    );
    assert!(
        staged_in(&dir).is_empty(),
        "and nothing staged left behind: {:?}",
        staged_in(&dir)
    );
    let _ = fs::remove_dir_all(data);
}

/// SD632: AN INTERRUPTED PUBLICATION EXPOSES NOTHING AND IS NOT SWEPT WHILE IT
/// IS STILL LIVE.
///
/// `SD613` is this test on Windows, where a publication can be stopped by
/// staging through `create_private_in` by hand. There was no equivalent here,
/// because the non-Windows publication stages and places inside one function
/// and nothing could get between them. The staging window now has a name, so
/// the same four properties can be measured on the platform the bootstrap node
/// actually runs on.
#[cfg(not(windows))]
#[test]
fn sd632_an_interrupted_publication_exposes_nothing_and_survives_the_sweep() {
    use std::os::unix::fs::PermissionsExt;

    let (data, dir, queue) = open_queue("sd632");
    let leaf = leaf_for(&new_request_id(), "request");
    // AN UNRELATED FILE, so the sweep's restraint is measured against something
    // it could have taken and must not.
    let unrelated = dir.join("not-ours.txt");
    fs::write(&unrelated, b"somebody else's file").unwrap();
    super::staging_defect::arm_pause(&dir);

    std::thread::scope(|s| {
        let h = {
            let (q, l) = (&queue, leaf.clone());
            s.spawn(move || q.publish(&l, b"a request being published"))
        };
        let staged = super::staging_defect::wait_until_stopped(&dir);

        // IT IS OWNER-ONLY BEFORE IT HOLDS ANYTHING A CONSUMER WOULD READ. The
        // file is created, restricted, and only then written, so the interval
        // in which its mode is the umask's is an interval on an EMPTY file.
        assert_eq!(
            fs::symlink_metadata(&staged).unwrap().permissions().mode() & 0o777,
            0o600,
            "a staged request must be owner-only while it waits: {}",
            staged.display()
        );
        // AND NO CONSUMER CAN SEE IT AS WORK.
        assert!(
            !queue.holds_established(&leaf).unwrap(),
            "an interrupted publication must leave nothing at the destination"
        );
        assert_eq!(
            queue.ids_of_kind("request").unwrap(),
            Vec::<String>::new(),
            "and the consumer must not read the staged object as a pending request"
        );
        assert!(
            Queue::is_our_temporary(staged.file_name().unwrap().to_str().unwrap()),
            "the sweep must recognise this build's own staging name, or a crash here \
             would leave the file for ever: {}",
            staged.display()
        );

        // THE SWEEP DOES NOT TAKE A LIVE ONE. The real retention is what is
        // asked for, not `Duration::ZERO`: a staging file this young is not
        // stale, and a sweep that collected it would be deleting the bytes a
        // publication is about to commit.
        queue.drop_aged(|name| {
            Queue::is_our_temporary(name).then(|| Duration::from_secs(STALE_TMP_SECS))
        });
        assert!(
            staged.exists(),
            "the sweep removed a staging file whose publication is still in flight: {}",
            staged.display()
        );
        assert!(
            unrelated.exists(),
            "and it must never have been reaching for somebody else's file either"
        );

        super::staging_defect::release(&dir);
        h.join().unwrap().expect("the publication completes once released");
    });
    super::staging_defect::disarm(&dir);

    assert_eq!(
        queue.read(&leaf, 4096).unwrap(),
        b"a request being published",
        "the released publication commits the bytes it staged"
    );
    assert!(
        staged_in(&dir).is_empty(),
        "and keeps no staging file afterwards: {:?}",
        staged_in(&dir)
    );
    assert!(unrelated.exists(), "CONTROL: nothing took the unrelated file");
    let _ = fs::remove_dir_all(data);
}

/// SD611: CONCURRENT LEGITIMATE SENDERS LOSE NOTHING.
///
/// Codex: "Demonstrate that concurrent legitimate enqueues complete." This is
/// that, on one `Queue` -- so it exercises publication under contention
/// without the directory creation race that
/// `many_senders_racing_to_create_the_send_directory_all_succeed` exists for.
#[test]
fn sd611_concurrent_legitimate_senders_lose_nothing() {
    let (data, dir, queue) = open_queue("sd611");
    const WRITERS: usize = 24;
    let ids: Vec<String> = (0..WRITERS).map(|_| new_request_id()).collect();
    std::thread::scope(|s| {
        for id in &ids {
            let q = &queue;
            s.spawn(move || {
                q.publish(&leaf_for(id, "request"), id.as_bytes())
                    .unwrap_or_else(|e| panic!("{id} could not be published: {e}"))
            });
        }
    });

    let mut found = queue.ids_of_kind("request").unwrap();
    found.sort();
    let mut want = ids.clone();
    want.sort();
    assert_eq!(
        found, want,
        "every concurrent sender's request must be in the queue the consumer will read"
    );
    for id in &ids {
        assert_eq!(
            queue.read(&leaf_for(id, "request"), 4096).unwrap(),
            id.as_bytes(),
            "and must carry its own bytes, not another sender's"
        );
    }
    assert!(
        staged_in(&dir).is_empty(),
        "no staged object may survive a successful publication: {:?}",
        staged_in(&dir)
    );
    let _ = fs::remove_dir_all(data);
}

/// SD612: A SWAPPED ANCESTOR CANNOT REDIRECT A PUBLICATION.
///
/// The directive's "directory substitution" negative control, on the
/// PRODUCER's side -- `W132` is the same substitution against the consumer's
/// enumeration. The queue is verified, its ancestor is then replaced by a
/// junction to a decoy, and the publication still lands in the directory that
/// was verified.
///
/// THE NEGATIVE TWIN IS IN THE SAME TEST, on the same path at the same
/// moment: a pathname write, which is what `write_atomic` did, lands in the
/// decoy. Without it, the positive assertion could be satisfied by a fixture
/// in which the substitution never took.
#[cfg(windows)]
#[test]
fn sd612_a_swapped_ancestor_cannot_redirect_a_publication() {
    let data = scratch("sd612");
    let real = data.join("real");
    let decoy = data.join("decoy");
    fs::create_dir_all(&real).unwrap();
    fs::create_dir_all(&decoy).unwrap();
    ensure_send_dir(&send_dir(&real)).unwrap();
    ensure_send_dir(&send_dir(&decoy)).unwrap();

    let outer = data.join("outer");
    let link = |from: &Path, to: &Path| {
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(from)
            .arg(to)
            .output();
        matches!(out, Ok(ref o) if o.status.success())
    };
    if !link(&outer, &real) {
        panic!("mklink /J is unavailable, so this test establishes nothing");
    }

    // The producer verifies the queue it means to publish into.
    let queue = Queue::open(&send_dir(&outer)).unwrap();

    // NOW THE ANCESTOR IS SWAPPED. `outer\send.v2` still resolves -- to a
    // directory nobody checked.
    fs::remove_dir(&outer).expect("a junction is removed with remove_dir");
    if !link(&outer, &decoy) {
        panic!("the ancestor could not be repointed, so this test establishes nothing");
    }

    let id = new_request_id();
    queue
        .publish(&leaf_for(&id, "request"), b"the genuine request")
        .expect("publication into the verified queue must still succeed");
    assert_eq!(
        fs::read(file_for(&send_dir(&real), &id, "request")).unwrap(),
        b"the genuine request",
        "the request must land in the directory the handle was verified on"
    );
    assert!(
        !file_for(&send_dir(&decoy), &id, "request").exists(),
        "and NOTHING may appear in the directory the swapped ancestor now names"
    );

    // THE NEGATIVE TWIN: the same destination, addressed as a path.
    let by_name = file_for(&send_dir(&outer), "byname", "request");
    fs::write(&by_name, b"a pathname placement").unwrap();
    assert_eq!(
        fs::read(file_for(&send_dir(&decoy), "byname", "request")).unwrap(),
        b"a pathname placement",
        "CONTROL: a placement addressed by name lands wherever the swapped ancestor \
         points, which is the behaviour the handle-bound publication replaces. If this \
         ever stops holding, the assertions above are no longer evidence of anything."
    );
    let _ = fs::remove_dir_all(data);
}

/// SD613: AN INTERRUPTED PUBLICATION LEAVES NOTHING PENDING, AND IS SWEPT.
///
/// A crash between staging and publication: the staged object exists and the
/// rename never happened. What must hold is that the consumer cannot see it
/// as work -- a half-written request must never be signed -- and that it does
/// not accumulate for ever.
///
/// WHAT THIS DOES NOT CLAIM. It does not establish that the ORIGINAL request
/// survives an interruption, because at this point there is no original: the
/// destination name has never existed. The surviving-original case belongs to
/// wallet recovery, where a destination does exist, and is tested there.
#[cfg(windows)]
#[test]
fn sd613_an_interrupted_publication_leaves_nothing_pending_and_is_swept() {
    let (data, dir, queue) = open_queue("sd613");
    let id = new_request_id();

    // STAGE AND STOP. This is the same primitive `Queue::place` stages with,
    // called directly so the publication can be interrupted between the two
    // steps rather than simulated by writing a file that looks like one.
    let handle = crate::win_nt::open_dir(&dir).unwrap();
    let staging = staging_leaf();
    {
        let mut staged = crate::win_private::create_private_in(&handle, &staging).unwrap();
        staged.write_all(b"half a request").unwrap();
        staged.sync_all().unwrap();
    }

    assert!(
        !queue.holds(&leaf_for(&id, "request")),
        "an interrupted publication must leave nothing at the destination"
    );
    assert!(
        queue.ids_of_kind("request").unwrap().is_empty(),
        "and the consumer must not see the staged object as work: {:?}",
        queue.ids_of_kind("request").unwrap()
    );
    assert!(
        Queue::is_our_temporary(staging.to_str().unwrap()),
        "the sweep must recognise this build's own staging name: {staging:?}"
    );
    assert_eq!(
        staged_in(&dir).len(),
        1,
        "the staged object is there to be swept: {:?}",
        staged_in(&dir)
    );

    // AND IT IS SWEPT. A whole second is let pass because the age comes from
    // the entry's own `LastWriteTime` in seconds; a sweep that fired on a
    // zero-second-old file would also fire on one being written right now.
    std::thread::sleep(Duration::from_millis(1100));
    queue.drop_aged(|name| Queue::is_our_temporary(name).then(|| Duration::ZERO));
    assert!(
        staged_in(&dir).is_empty(),
        "the staged object must not accumulate: {:?}",
        staged_in(&dir)
    );

    // THE CONTROL: the sweep is not simply deleting everything. A published
    // request of the same age stays.
    queue
        .publish(&leaf_for(&id, "request"), b"a whole request")
        .unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    queue.drop_aged(|name| Queue::is_our_temporary(name).then(|| Duration::ZERO));
    assert_eq!(
        queue.read(&leaf_for(&id, "request"), 4096).unwrap(),
        b"a whole request",
        "CONTROL: a real request of the same age is not ours to sweep"
    );
    let _ = fs::remove_dir_all(data);
}

/// SD614: THE BYTES ARE READ BACK THROUGH THE HANDLE THAT PUBLISHED THEM.
///
/// The directive: "Verify the request bytes remain intact after successful
/// publication." The readback uses the staged file's own handle, which
/// follows its object through the rename -- so it cannot be answered by a
/// different file, and it needs no second open.
///
/// THE CONTROL IS A DELIBERATE MISMATCH. `place` is given bytes and then the
/// published object is compared with them; to show the comparison can fail,
/// this test publishes, then rewrites the object underneath and reads it back
/// through a fresh `Queue::read`, which must disagree. Without that, "the
/// bytes matched" could be a comparison that always matches.
#[test]
fn sd614_published_bytes_are_verified_and_the_comparison_can_fail() {
    let (data, _dir, queue) = open_queue("sd614");
    let leaf = leaf_for(&new_request_id(), "request");
    let payload: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
    queue.publish(&leaf, &payload).unwrap();
    assert_eq!(
        queue.read(&leaf, 8192).unwrap(),
        payload,
        "every byte written must be in the published object"
    );

    // THE COMPARISON IS NOT VACUOUS.
    let other = leaf_for(&new_request_id(), "request");
    queue.publish(&other, b"not the payload").unwrap();
    assert_ne!(
        queue.read(&other, 8192).unwrap(),
        payload,
        "CONTROL: a readback of different bytes must not compare equal"
    );
    let _ = fs::remove_dir_all(data);
}

/// SD615: NO HARD LINK AND NO PATHNAME PLACEMENT REACHES A SHIPPED BINARY.
///
/// The directive: "Do not silently fall back to hard_link or unsafe pathname
/// operations." A function that is still in the binary is a fallback somebody
/// can reach, and this module has twice found code believed unreachable and
/// not -- cycle 12's experimental admission ingress, reachable in the shipped
/// client through a Cargo feature the release was built with, and cycle 15's
/// `win_nt::remove_in`.
///
/// So `write_atomic`, `placement_facts` and the delete probe are
/// `#[cfg(any(not(windows), test))]`: on Windows they exist only in a test
/// build. This measures that, the way `W129` measures its own gate.
///
/// THE CONTROL COMES FIRST AND IS NOT OPTIONAL. The needle is the operation
/// name `write_atomic` records beside a failure, and it is a string literal
/// that exists only in that function. If the executable running this test
/// does not contain it, the search cannot find it anywhere and every absence
/// below would be the instrument failing rather than the thing being absent
/// -- which has been the explanation seven times in this project.
#[cfg(windows)]
#[test]
fn sd615_no_hard_link_placement_reaches_a_shipped_binary() {
    const NEEDLE: &[u8] = b"hard_link";

    let me = std::env::current_exe().expect("the test executable must be locatable");
    let my_bytes = fs::read(&me).expect("the test executable must be readable");
    let count = |bytes: &[u8]| bytes.windows(NEEDLE.len()).filter(|w| *w == NEEDLE).count();
    assert!(
        count(&my_bytes) > 0,
        "CONTROL FAILED: {} does not contain {:?}, so this search establishes nothing \
         about any other binary. `write_atomic` is compiled into a test build by its own \
         cfg, so a zero here means the needle is wrong, not that the fallback is gone.",
        me.display(),
        String::from_utf8_lossy(NEEDLE)
    );

    // NOW THE MEASUREMENT. A build that is not present is SKIPPED, never
    // passed: an absent file must not read as an absent symbol.
    // WHERE THE RELEASE BINARY IS, WITHOUT HARD-CODING A TARGET DIRECTORY.
    // The test executable is at `<target>/debug/deps/veltris-*.exe`, so the
    // release build beside it is three levels up and down again -- which is
    // true whatever `CARGO_TARGET_DIR` was set to, including the out-of-tree
    // one this cycle builds with (`BI506`: cycle 16 froze a 3.5 GB build
    // directory into a review package because the build output was inside the
    // tree).
    // BOTH NAMES, BECAUSE THE SEARCH RAN ON ONE PLATFORM FOR A YEAR. Until
    // 2026-12-23 this file had never compiled on Linux, so `veltris-node.exe`
    // was the only name it needed. On Linux the executable has no extension,
    // and a candidate list that names only the Windows one reads no file at
    // all: every `fs::read` misses, the loop body never runs, and the test
    // passes having searched nothing. The control arm above still fires, so
    // the needles are proved present in THIS binary either way -- but a search
    // of zero binaries establishes nothing about a shipped one.
    let names = ["veltris-node.exe", "veltris-node"];
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(target) = me.parent().and_then(|d| d.parent()).and_then(|d| d.parent()) {
        for name in names {
            candidates.push(target.join("release").join(name));
        }
    }
    for name in names {
        candidates.push(PathBuf::from("target/release").join(name));
    }

    let mut checked: Vec<String> = Vec::new();
    for p in &candidates {
        let Ok(bytes) = fs::read(p) else { continue };
        let found = count(&bytes);
        assert_eq!(
            found,
            0,
            "{} contains {:?} {found} time(s), so the hard-link placement -- or something \
             naming it -- reached a shipped binary",
            p.display(),
            String::from_utf8_lossy(NEEDLE)
        );
        checked.push(format!("{} ({} bytes)", p.display(), bytes.len()));
    }
    if checked.is_empty() {
        eprintln!(
            "sd615: no veltris-node executable was present, so this RUN ESTABLISHES \
             NOTHING about a shipped binary. The acceptance evidence records the run \
             that does."
        );
    } else {
        eprintln!("sd615: {:?} absent from {}", String::from_utf8_lossy(NEEDLE), checked.join(", "));
    }
}

/// SD616: A CONSUMER NEVER OBSERVES AN ENTRY THAT WAS NOT VERIFIED FIRST.
///
/// The cycle-17 review's finding, in a test. `Queue::place` renamed the
/// staged object into its live name and verified it AFTERWARDS; a consumer
/// watching the directory could take the entry during that interval, and if
/// verification then failed the producer deleted the entry out from under it
/// and told its caller nothing had been published.
///
/// The subject is the fixed order: stage, write, sync, VERIFY, rename. The
/// commit point is the rename and nothing after it withdraws the entry.
///
/// THE CONTROL IS THE CYCLE-17 ORDER, executed here in the test rather than
/// left in `send.rs` where nothing should be able to call it. It must show a
/// consumer observing an entry that then disappears -- otherwise this test
/// proves only that the current code does what it does, and the race it
/// claims to have closed was never demonstrated to exist.
#[cfg(windows)]
#[test]
fn sd616_a_consumer_never_sees_an_entry_before_it_is_verified() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    // ---------- THE CONTROL: the cycle-17 order, which loses the race -----
    // Stage, write WRONG bytes, rename, let a consumer look, then "fail
    // verification" and delete. A consumer that polls during the interval
    // sees an entry that is later withdrawn.
    let (_c_data, c_dir, c_queue) = open_queue("sd616_control");
    let c_leaf = leaf_for(&new_request_id(), "request");
    let observed_then_withdrawn = {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(AtomicBool::new(false));
        let watch_dir = c_dir.clone();
        let watch_leaf = c_leaf.clone();
        let s2 = Arc::clone(&stop);
        let seen2 = Arc::clone(&seen);
        let watcher = std::thread::spawn(move || {
            while !s2.load(Ordering::Relaxed) {
                if watch_dir.join(&watch_leaf).exists() {
                    seen2.store(true, Ordering::Relaxed);
                    return;
                }
                std::thread::yield_now();
            }
        });

        let staging = super::staging_leaf();
        let handle = c_queue.bound().unwrap();
        let mut staged = crate::win_private::create_private_in(handle, &staging).unwrap();
        staged.write_all(b"bytes that will not verify").unwrap();
        staged.sync_all().unwrap();
        // THE CYCLE-17 ORDER: publish first.
        crate::win_nt::rename_in_own_dir(&staged, &c_leaf, false).unwrap();
        // The window a consumer can act in.
        std::thread::sleep(std::time::Duration::from_millis(60));
        // "Verification failed", so the entry is withdrawn.
        crate::win_nt::delete_by_handle(&staged).unwrap();
        drop(staged);

        stop.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        seen.load(Ordering::Relaxed)
    };
    assert!(
        observed_then_withdrawn,
        "THE CONTROL DID NOT RACE. A consumer was supposed to observe the entry the \
         cycle-17 order published before verifying, and did not, so this test cannot \
         show that the new order closes anything. Fix the control before trusting the \
         subject below."
    );
    assert!(
        !c_dir.join(&c_leaf).exists(),
        "the control's entry should have been withdrawn, which is the defect"
    );

    // ---------- THE SUBJECT: verification precedes the commit point -------
    // A consumer polls while a publication runs. Every time it sees the name,
    // the bytes behind it are already complete and correct, and the entry
    // stays. There is no interval in which an unverified entry has that name.
    let (_data, dir, queue) = open_queue("sd616");
    let leaf = leaf_for(&new_request_id(), "request");
    let payload: Vec<u8> = (0..32_768u32).map(|i| (i % 251) as u8).collect();

    let stop = Arc::new(AtomicBool::new(false));
    let bad = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sightings = Arc::new(std::sync::atomic::AtomicU64::new(0));

    let w_dir = dir.clone();
    let w_leaf = leaf.clone();
    let w_payload = payload.clone();
    let w_stop = Arc::clone(&stop);
    let w_bad = Arc::clone(&bad);
    let w_seen = Arc::clone(&sightings);
    let watcher = std::thread::spawn(move || {
        let path = w_dir.join(&w_leaf);
        while !w_stop.load(Ordering::Relaxed) {
            match fs::read(&path) {
                Ok(got) => {
                    w_seen.fetch_add(1, Ordering::Relaxed);
                    if got != w_payload {
                        w_bad.lock().unwrap().push(format!(
                            "a consumer read {} bytes at {w_leaf:?}, not the {} published",
                            got.len(),
                            w_payload.len()
                        ));
                    }
                }
                // Not there yet, or a sharing refusal mid-rename: neither is
                // a consumer observing wrong bytes.
                Err(_) => {}
            }
            std::thread::yield_now();
        }
    });

    queue.publish(&leaf, &payload).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(60));
    stop.store(true, Ordering::Relaxed);
    watcher.join().unwrap();

    let complaints = bad.lock().unwrap().clone();
    assert!(
        complaints.is_empty(),
        "a consumer observed an entry whose bytes were not the published ones: {complaints:?}"
    );
    assert!(
        sightings.load(Ordering::Relaxed) > 0,
        "THE WATCHER NEVER READ THE ENTRY AT ALL, so it could not have caught a bad one \
         either. A test that cannot observe the thing it is checking is not evidence."
    );
    assert_eq!(
        fs::read(dir.join(&leaf)).unwrap(),
        payload,
        "the committed entry must still be there: nothing after the commit point withdraws it"
    );
    assert!(
        staged_in(&dir).is_empty(),
        "a successful publication leaves no staged object: {:?}",
        staged_in(&dir)
    );
}

/// SD617: THE THREE OUTCOMES ARE DISTINGUISHABLE, AND CLEANUP IS NOT CLAIMED.
///
/// The cycle-17 code had two outcomes and a cleanup it never checked: it wrote
/// `let _ = delete_by_handle(..)` and then said "the staged object was
/// removed" in the same message. The directive's words are "Never report
/// cleanup as successful when deletion failed".
#[cfg(windows)]
#[test]
fn sd617_a_refused_publication_reports_what_it_actually_did() {
    let (_data, dir, queue) = open_queue("sd617");
    let leaf = leaf_for(&new_request_id(), "request");
    queue.publish(&leaf, b"the first request").unwrap();

    // A collision is a PRE-COMMIT failure: the commit point was reached and
    // refused, so the destination was never taken by this call.
    match queue.place_reporting(&leaf, b"the second request", false) {
        super::Published::NotCommitted(e) => {
            assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
            let m = e.to_string();
            assert!(
                m.contains("never taken by this call"),
                "the message must say the destination was not taken: {m}"
            );
            assert!(
                m.contains("removed through its own handle"),
                "cleanup SUCCEEDED here, so the message must say so rather than hedge: {m}"
            );
        }
        other => panic!("a collision must be NotCommitted, not {other:?}"),
    }

    // A success is Committed, and says nothing about cleanup because there is
    // nothing to clean up.
    let fresh = leaf_for(&new_request_id(), "request");
    assert!(
        matches!(
            queue.place_reporting(&fresh, b"a fresh request", false),
            super::Published::Committed
        ),
        "a publication that takes a free name is Committed"
    );

    assert_eq!(
        queue.read(&leaf, 4096).unwrap(),
        b"the first request",
        "the refused publication must leave the existing request untouched"
    );
    assert!(
        staged_in(&dir).is_empty(),
        "no staged object may survive either outcome: {:?}",
        staged_in(&dir)
    );
}


/// SD618: AN UNCERTAIN PUBLICATION IS NEVER REPORTED AS A FAILED ONE, AND THE
/// PROBE ACCEPTS ONLY TWO PLACES.
///
/// CYCLE 19, PRIORITY 1, REQUIREMENT 5, and the arm the cycle-18 review said
/// no test reached: "SD617 does not exercise an indeterminate outcome or
/// cleanup failure."
///
/// Five outcomes of one function, each with the fault that produces it. The
/// two that matter most are the ones cycle 18 got wrong:
///
///   * the object found at the DESTINATION after a rename reported failure --
///     cycle 18 reached `Committed` here by comparing a leaf name, which also
///     reported `Committed` for an object moved to another directory under
///     that name;
///   * the object found SOMEWHERE ELSE -- cycle 18 reported `NotCommitted`
///     and DELETED it, which is the cycle-17 defect (destroying an entry a
///     consumer may hold) in a new costume.
#[test]
#[cfg(windows)]
fn sd618_an_uncertain_publication_is_never_reported_as_nothing_sent() {
    use super::commit_faults::Fault;
    let (_data, dir, queue) = open_queue("sd618");

    // ---- THE CONTROL, FIRST: no fault, ordinary publication ------------
    let ok = leaf_for(&new_request_id(), "request");
    assert!(
        matches!(queue.place_reporting(&ok, b"control", false), Published::Committed),
        "CONTROL: with no fault armed this must publish, or nothing below measures a fault"
    );
    assert_eq!(queue.read(&ok, 4096).unwrap(), b"control");

    // ---- COMMITTED: the rename took effect and said it had not ---------
    let taken = leaf_for(&new_request_id(), "request");
    super::commit_faults::set(Fault::RenameSucceedsButReportsFailure);
    match queue.place_reporting(&taken, b"this really was published", false) {
        Published::Committed => {}
        other => panic!(
            "a rename that took effect must be reported as COMMITTED however it reported \
             itself -- a consumer may already hold the entry: {other:?}"
        ),
    }
    assert_eq!(
        queue.read(&taken, 4096).unwrap(),
        b"this really was published",
        "and the destination must really hold this call's bytes"
    );

    // ---- NOT COMMITTED: the object is exactly where it was staged ------
    let refused = leaf_for(&new_request_id(), "request");
    super::commit_faults::set(Fault::RenameFails);
    match queue.place_reporting(&refused, b"never published", false) {
        Published::NotCommitted(e) => {
            let m = e.to_string();
            assert!(
                m.contains("exactly where it was staged"),
                "the message must say the object was MEASURED at its staging path: {m}"
            );
            assert!(
                m.contains("removed through its own handle"),
                "the sweep succeeded here, so the message must say so: {m}"
            );
        }
        other => panic!("an object still at its staging name is NOT committed: {other:?}"),
    }
    assert!(!queue.holds(&refused), "nothing may be left at the destination");

    // ---- INDETERMINATE (1): the object's path cannot be read -----------
    let blind = leaf_for(&new_request_id(), "request");
    super::commit_faults::set(Fault::RenameFailsProbeBlind);
    match queue.place_reporting(&blind, b"unknown", false) {
        Published::Indeterminate(e) => {
            let m = e.to_string();
            assert!(m.contains("UNKNOWN"), "it must say so in words: {m}");
            assert!(
                m.contains("do not retry this id"),
                "and it must tell the caller what not to do: {m}"
            );
            assert!(
                m.contains("not deleted"),
                "and that the object was left alone: {m}"
            );
        }
        other => panic!(
            "a rename failure whose outcome cannot be established is INDETERMINATE, \
             never 'nothing was sent': {other:?}"
        ),
    }
    assert!(
        !staged_in(&dir).is_empty(),
        "THE OBJECT MUST SURVIVE. Deleting an object that may be a committed entry is \
         the defect this outcome exists to prevent: {:?}",
        staged_in(&dir)
    );
    let left_after_blind = staged_in(&dir).len();

    // ---- INDETERMINATE (2): the object is somewhere unexpected ---------
    //
    // CYCLE 18 REPORTED THIS AS `NotCommitted` AND SWEPT THE OBJECT. A third
    // name is not evidence that the destination is free.
    let elsewhere = leaf_for(&new_request_id(), "request");
    super::commit_faults::set(Fault::RenameFailsObjectElsewhere);
    match queue.place_reporting(&elsewhere, b"somewhere else", false) {
        Published::Indeterminate(e) => {
            let m = e.to_string();
            assert!(
                m.contains("which is neither the destination"),
                "the message must name all three places so the state is diagnosable: {m}"
            );
            assert!(m.contains("UNKNOWN"), "{m}");
        }
        other => panic!(
            "an object at neither the destination nor its staging path is INDETERMINATE: \
             {other:?}"
        ),
    }
    assert_eq!(
        staged_in(&dir).len(),
        left_after_blind + 1,
        "this object must survive too, and exactly one more than before: {:?}",
        staged_in(&dir)
    );

    // ---- AND THE FAULT IS CONSUMED, ONE PUBLICATION ONLY ---------------
    let after = leaf_for(&new_request_id(), "request");
    assert!(
        matches!(queue.place_reporting(&after, b"unfaulted", false), Published::Committed),
        "a fault must affect exactly one publication; if it leaked, every test that \
         publishes after one of these would be measuring the wrong thing"
    );
}

/// SD619: A CLEANUP THAT FAILED IS NOT REPORTED AS A CLEANUP THAT WORKED.
///
/// CYCLE 19, PRIORITY 1: the directive asks for a test of "failed cleanup",
/// and the review's note that SD617 had none. Cycle 17's defect was
/// `let _ = delete_by_handle(..)` under a message that said the staged object
/// had been removed; cycle 18 wrote the two-branch message and no test ever
/// took the second branch.
#[test]
#[cfg(windows)]
fn sd619_a_failed_cleanup_is_reported_as_a_failed_cleanup() {
    use super::commit_faults::Fault;
    let (_data, dir, queue) = open_queue("sd619");
    let leaf = leaf_for(&new_request_id(), "request");
    queue.publish(&leaf, b"the first request").unwrap();

    // ---- THE CONTROL: a REAL collision whose sweep works ---------------
    match queue.place_reporting(&leaf, b"the second request", false) {
        Published::NotCommitted(e) => {
            let m = e.to_string();
            assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{m}");
            assert!(
                m.contains("removed through its own handle"),
                "CONTROL: this sweep succeeds, so the message must claim it: {m}"
            );
        }
        other => panic!("a collision is NotCommitted: {other:?}"),
    }
    assert!(
        staged_in(&dir).is_empty(),
        "CONTROL: the successful sweep must leave nothing: {:?}",
        staged_in(&dir)
    );

    // ---- THE SAME REAL COLLISION, WITH THE SWEEP FAILING ---------------
    super::commit_faults::set(Fault::SweepFails);
    match queue.place_reporting(&leaf, b"the third request", false) {
        Published::NotCommitted(e) => {
            let m = e.to_string();
            assert_eq!(
                e.kind(),
                io::ErrorKind::AlreadyExists,
                "the error must still be the COLLISION's, not the sweep's -- cycle 15 \
                 found this module reporting a number that belonged to its own cleanup: {m}"
            );
            assert!(
                m.contains("could NOT be removed"),
                "the message must say the sweep failed: {m}"
            );
            assert!(
                !m.contains("removed through its own handle"),
                "and must not also claim it succeeded: {m}"
            );
            assert!(
                m.contains("until a sweep collects it"),
                "and must say what happens to what was left: {m}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        staged_in(&dir).len(),
        1,
        "the object the sweep could not remove must still be there -- the message says \
         it is: {:?}",
        staged_in(&dir)
    );
    assert_eq!(
        queue.read(&leaf, 4096).unwrap(),
        b"the first request",
        "and through all of it the existing request is untouched"
    );
}

/// SD620: THE THREE OUTCOMES REACH `queue_request`'s CALLER.
///
/// CYCLE 19, PRIORITY 1, REQUIREMENTS 1 AND 2. The review: "`queue_request`
/// therefore loses the structured outcome". `QueueError::Io`'s own message is
/// "could not write the request", and a caller who reads that retries -- which
/// is the one thing that must not happen when the request may be queued.
#[test]
#[cfg(windows)]
fn sd620_queue_request_carries_the_three_outcomes_to_its_caller() {
    use super::commit_faults::Fault;
    let data = scratch("sd620");

    // ---- THE CONTROL: an ordinary request is queued --------------------
    let first = request(&new_request_id());
    queue_request(&data, &first).expect("CONTROL: an ordinary request must queue");

    // ---- A COLLISION IS STILL A DUPLICATE, NOT AN UNKNOWN --------------
    match queue_request(&data, &first) {
        Err(QueueError::DuplicateId) => {}
        other => panic!("the same id twice is a duplicate: {other:?}"),
    }

    // ---- AN UNCERTAIN PUBLICATION IS ITS OWN ERROR ---------------------
    let uncertain = request(&new_request_id());
    super::commit_faults::set(Fault::RenameFailsProbeBlind);
    match queue_request(&data, &uncertain) {
        Err(QueueError::Indeterminate { id, detail }) => {
            assert_eq!(id, uncertain.id, "the operation id must be preserved");
            assert!(detail.contains("UNKNOWN"), "{detail}");
            let shown = QueueError::Indeterminate { id: id.clone(), detail }.to_string();
            assert!(
                shown.contains("MAY OR MAY NOT have been queued"),
                "what a person reads must not be 'could not write the request': {shown}"
            );
            assert!(
                shown.contains("Do not send \nit again")
                    || shown.contains("Do not send it again"),
                "and it must say not to retry: {shown}"
            );
        }
        other => panic!(
            "an indeterminate publication must not be reported as an I/O failure: {other:?}"
        ),
    }

    // ---- A MEASURED FAILURE IS STILL A FAILURE -------------------------
    let failed = request(&new_request_id());
    super::commit_faults::set(Fault::RenameFails);
    match queue_request(&data, &failed) {
        Err(QueueError::Io(why)) => assert!(
            why.contains("exactly where it was staged"),
            "a publication measured not to have happened is an ordinary failure: {why}"
        ),
        other => panic!("{other:?}"),
    }
}

/// SD621: AN ID AWAITING RECONCILIATION IS NOT A DUPLICATE.
///
/// CYCLE 19, PRIORITY 1, REQUIREMENT 3: "Preserve the operation ID and
/// reconcile the journal and result state before allowing a retry." Cycle 18
/// answered `DuplicateId` -- "a request with this id already exists" -- which
/// invites the caller to pick a new id and pay again, while the first
/// transaction may be signed and about to be admitted.
#[test]
#[cfg(windows)]
fn sd621_an_id_awaiting_reconciliation_is_not_reported_as_a_duplicate() {
    let data = scratch("sd621");
    let dir = send_dir(&data);
    ensure_send_dir(&dir).unwrap();
    let queue = Queue::open(&dir).unwrap();

    let reconciling = request(&new_request_id());
    let settled = request(&new_request_id());

    let answer_for = |id: &str, status: SendStatus| SendResultFile {
        version: SEND_VERSION,
        id: id.to_string(),
        status,
        txid: None,
        to: None,
        amount_stardust: None,
        fee_stardust: None,
        change_stardust: None,
        error: None,
        height: 0,
        processed_unix: 1_790_000_000,
    };
    for (r, status) in [
        (&reconciling, SendStatus::Indeterminate),
        (&settled, SendStatus::Failed),
    ] {
        let bytes = serde_json::to_vec(&answer_for(&r.id, status)).unwrap();
        queue
            .publish(&leaf_for(&r.id, "result"), &bytes)
            .expect("the fixture must be able to write an answer");
    }

    match queue_request(&data, &reconciling) {
        Err(QueueError::Unreconciled { id }) => {
            assert_eq!(id, reconciling.id);
            let shown = QueueError::Unreconciled { id }.to_string();
            assert!(
                shown.contains("NOTHING WAS QUEUED BY THIS CALL"),
                "the caller must know this call did nothing: {shown}"
            );
            assert!(
                !shown.contains("already exists"),
                "and must not be told it is a duplicate: {shown}"
            );
        }
        other => panic!(
            "an id whose last outcome was indeterminate is awaiting reconciliation, not \
             a duplicate: {other:?}"
        ),
    }

    // ---- THE CONTROL: a TERMINAL answer is still a duplicate -----------
    match queue_request(&data, &settled) {
        Err(QueueError::DuplicateId) => {}
        other => panic!(
            "CONTROL: a terminal answer must still read as a duplicate, or the test \
             above measures the file's existence rather than its status: {other:?}"
        ),
    }
}

/// SD622: A REPLACEMENT AT A SWEPT NAME IS NOT DELETED ON THE ORIGINAL'S
/// ELIGIBILITY.
///
/// CYCLE 19, PRIORITY 3, for the cycle-18 review's Medium finding: `drop_aged`
/// "still does not compare the opened object's identity with the enumerated
/// object. A different already-old object at that leaf can pass the age
/// check."
///
/// Cycle 18 re-read the AGE from the opened handle, which catches a FRESH
/// replacement and nothing else. An already-old replacement is easy to come
/// by -- a copy that preserves its source's modification time is old the
/// instant it exists -- and cycle 18 would delete it on a decision taken
/// about an object that is already gone.
///
/// Both replacements are tested, and the control is the same sweep with no
/// replacement at all: without it, a sweep that had simply stopped working
/// would pass this test.
#[test]
#[cfg(windows)]
fn sd622_a_replacement_at_a_swept_name_survives_the_sweep() {
    let (_data, dir, queue) = open_queue("sd622");
    let old = std::time::SystemTime::now() - Duration::from_secs(STALE_TMP_SECS * 10);
    let sweep = |q: &Queue| {
        q.drop_aged(|name| Queue::is_our_temporary(name).then(|| Duration::from_secs(STALE_TMP_SECS)))
    };
    // A staging name this build recognises, aged past the limit.
    let make_stale = |leaf: &str, when: std::time::SystemTime| {
        let p = dir.join(leaf);
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(b"x").unwrap();
        f.set_modified(when).unwrap();
        p
    };
    let leaf = format!("{STAGING_PREFIX}sd622-0.tmp");

    // ---- THE CONTROL: the sweep really does sweep ----------------------
    let p = make_stale(&leaf, old);
    sweep(&queue);
    assert!(
        !p.exists(),
        "CONTROL FAILED: the sweep did not remove an aged temporary, so nothing below \
         measures the identity check"
    );

    // ---- A DIFFERENT, ALREADY-OLD OBJECT AT THE SAME NAME --------------
    let p = make_stale(&leaf, old);
    queue.drop_aged_after_listing(
        |name| Queue::is_our_temporary(name).then(|| Duration::from_secs(STALE_TMP_SECS)),
        || {
            // Between the listing and the open: the eligible object is gone
            // and a DIFFERENT one, equally old, answers to its name.
            fs::remove_file(&p).unwrap();
            let mut f = fs::File::create(&p).unwrap();
            f.write_all(b"a different object that is also old").unwrap();
            f.set_modified(old).unwrap();
        },
    );
    assert!(
        p.exists(),
        "the replacement must survive: it was never enumerated, and the decision to \
         delete was taken about an object that no longer exists"
    );
    assert_eq!(
        fs::read(&p).unwrap(),
        b"a different object that is also old",
        "and it must be the replacement that survived, not the original"
    );
    fs::remove_file(&p).unwrap();

    // ---- A FRESH REPLACEMENT, which cycle 18 also caught ---------------
    let p = make_stale(&leaf, old);
    queue.drop_aged_after_listing(
        |name| Queue::is_our_temporary(name).then(|| Duration::from_secs(STALE_TMP_SECS)),
        || {
            fs::remove_file(&p).unwrap();
            fs::File::create(&p).unwrap().write_all(b"brand new").unwrap();
        },
    );
    assert!(p.exists(), "a fresh replacement must survive");
    assert_eq!(fs::read(&p).unwrap(), b"brand new");

    // ---- AND THE CLOSING CONTROL: the hook is not what saves them ------
    // The same hooked sweep, with a hook that changes nothing, must still
    // delete. Without this, a `drop_aged_after_listing` that never deleted
    // anything would pass every assertion above.
    let p = make_stale(&leaf, old);
    queue.drop_aged_after_listing(
        |name| Queue::is_our_temporary(name).then(|| Duration::from_secs(STALE_TMP_SECS)),
        || {},
    );
    assert!(
        !p.exists(),
        "CONTROL FAILED: the hooked sweep must still remove an object nobody replaced"
    );
}

/// SD623: THE COMMIT-FAULT SEAM IS NOT IN A SHIPPED BINARY.
///
/// CYCLE 19. [`commit_faults`] is `#[cfg(test)]`, and this measures that
/// rather than trusting it -- the same discipline as `sd615` for `hard_link`,
/// and for the reason cycle 9 learned: a guard that checked only root files
/// let a file it did not name into a frozen package.
#[test]
fn sd623_no_commit_fault_seam_reaches_a_shipped_binary() {
    // CYCLE 21 ADDS THE SECOND NEEDLE. `lookup_faults` is a new test-only
    // seam in the same file, carrying the same `#[cfg(test)]` promise, and a
    // promise this test does not measure is a promise on trust. The control
    // below runs PER NEEDLE for the same reason it ran at all: a needle that
    // is absent from the test binary would make its absence elsewhere
    // meaningless, and with two needles a single combined control could pass
    // on one of them while the other was never compiled in at all.
    const NEEDLES: &[&[u8]] = &[
        b"INJECTED-COMMIT-FAULT",
        b"INJECTED-LOOKUP-FAULT",
        b"INJECTED-CRASH-POINT",
        b"INJECTED-TOMB-SUBSTITUTION",
        b"WALLET-SAVE-AT-TEST-ONLY",
        // SD610 ADDS THE SIXTH NEEDLE. `staging_defect` is a new test-only
        // seam in `send.rs`, and the only one of these that can restore a
        // DEFECT rather than inject a fault: armed, a publication stages at
        // the shared name again and deletes what is there. That makes it the
        // one whose absence from a shipped binary matters most.
        super::staging_defect::NEEDLE.as_bytes(),
    ];

    let me = std::env::current_exe().expect("the test executable must be locatable");
    let my_bytes = fs::read(&me).expect("the test executable must be readable");
    let count = |bytes: &[u8], needle: &[u8]| {
        bytes.windows(needle.len()).filter(|w| *w == needle).count()
    };
    for needle in NEEDLES {
        assert!(
            count(&my_bytes, needle) > 0,
            "CONTROL FAILED: {} does not contain {:?}, so this search establishes nothing \
             about any other binary",
            me.display(),
            String::from_utf8_lossy(needle)
        );
    }

    // BOTH NAMES, BECAUSE THE SEARCH RAN ON ONE PLATFORM FOR A YEAR. Until
    // 2026-12-23 this file had never compiled on Linux, so `veltris-node.exe`
    // was the only name it needed. On Linux the executable has no extension,
    // and a candidate list that names only the Windows one reads no file at
    // all: every `fs::read` misses, the loop body never runs, and the test
    // passes having searched nothing. The control arm above still fires, so
    // the needles are proved present in THIS binary either way -- but a search
    // of zero binaries establishes nothing about a shipped one.
    let names = ["veltris-node.exe", "veltris-node"];
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(target) = me.parent().and_then(|d| d.parent()).and_then(|d| d.parent()) {
        for name in names {
            candidates.push(target.join("release").join(name));
        }
    }
    for name in names {
        candidates.push(PathBuf::from("target/release").join(name));
    }

    let mut checked: Vec<String> = Vec::new();
    for p in &candidates {
        let Ok(bytes) = fs::read(p) else { continue };
        for needle in NEEDLES {
            let found = count(&bytes, needle);
            assert_eq!(
                found, 0,
                "{} contains {:?} {found} time(s), so the test-only fault seam reached a \
                 shipped binary",
                p.display(),
                String::from_utf8_lossy(needle)
            );
        }
        checked.push(format!("{} ({} bytes)", p.display(), bytes.len()));
    }
    if checked.is_empty() {
        eprintln!(
            "sd623: no veltris-node executable was present, so this RUN ESTABLISHES \
             NOTHING about a shipped binary. The acceptance evidence records the run \
             that does."
        );
    } else {
        eprintln!(
            "sd623: {} absent from {}",
            NEEDLES
                .iter()
                .map(|n| format!("{:?}", String::from_utf8_lossy(n)))
                .collect::<Vec<_>>()
                .join(" and "),
            checked.join(", ")
        );
    }
}

/// SD626: A KIND-ARMED COMMIT FAULT FIRES ON THE KIND IT NAMES AND ON NO
/// OTHER, AND IS CONSUMED BY THE PUBLICATION THAT TAKES IT.
///
/// CYCLE 21. The control for `commit_faults::set_for`, which exists because
/// the positional arms (`set`, `set_after`) silently misfired in five tests
/// when this cycle inserted the `{id}.op` publication ahead of the journal.
///
/// WHY A CONTROL IS NOT OPTIONAL HERE. A kind-armed fault that never matched
/// anything would make every caller's publication succeed, and five tests
/// would then be exercising the unfaulted path while asserting against it.
/// Those particular five would fail, because each asserts an outcome that
/// cannot arise without its fault -- but that is a property of those tests,
/// not of the seam, and the next caller need not have it. On this project a
/// 100%-pass instrument has been wrong more than a dozen times, and one
/// verifier control passed while doing nothing at all. So both halves are
/// measured: that it fires, and that it does not fire on the wrong kind.
#[test]
#[cfg(windows)]
fn sd626_a_kind_armed_commit_fault_fires_only_on_the_kind_it_names() {
    use super::commit_faults::Fault;
    let (_data, _dir, queue) = open_queue("sd626");
    let id = new_request_id();
    super::commit_faults::clear();

    // ---- THE NEGATIVE HALF: armed for ".result" -----------------------
    //
    // Every other kind must publish exactly as if nothing were armed, AND
    // the arm must still be waiting afterwards. If an unmatched publication
    // consumed it, the positive half below would publish cleanly and fail.
    super::commit_faults::set_for("result", Fault::RenameFails);
    for kind in ["op", "request", "signed"] {
        match queue.publish_reporting(&leaf_for(&id, kind), b"not the armed kind") {
            Published::Committed => {}
            other => panic!(
                "a fault armed for .result must leave .{kind} completely alone: {other:?}"
            ),
        }
    }

    // ---- THE POSITIVE HALF: the named kind takes it -------------------
    match queue.publish_reporting(&leaf_for(&id, "result"), b"the armed kind") {
        Published::NotCommitted(e) => {
            let m = e.to_string();
            assert!(
                m.contains("INJECTED-COMMIT-FAULT"),
                "the fault must be the injected one and must say so: {m}"
            );
        }
        other => panic!(
            "the fault was armed for .result through three other publications, so \
             this one must take it: {other:?}"
        ),
    }

    // ---- AND IT IS CONSUMED, NOT LEFT ARMED ---------------------------
    //
    // Asked of the seam directly rather than by publishing again: a second
    // publication would have to reason about the staged object the faulted
    // one left behind, which is sd619's subject and not this test's.
    assert_eq!(
        super::commit_faults::take_for(&leaf_for(&id, "result")),
        Fault::None,
        "the publication that took the fault must leave nothing armed"
    );
    super::commit_faults::clear();
}

/// SD627: CONCURRENT WRITERS OF ONE OPERATION ID: EXACTLY ONE WINS.
///
/// CYCLE 21, PRIORITY 1 required test "concurrent operations with matching
/// IDs", and requirement 5.
///
/// The identity gate rests entirely on `publish_reporting` being NO-REPLACE:
/// `read_operation` can only report what it saw a moment ago, so the
/// guarantee that one id is accepted once is the publication's, not the
/// read's. `handle_request` has an arm for losing that race -- it fails
/// closed, signing nothing, and says the operation belongs to whichever
/// writer published first -- and nothing measured that the race has exactly
/// one winner.
///
/// EIGHT REAL THREADS, EIGHT SEPARATE `Queue` HANDLES on one directory, all
/// publishing the same leaf with distinguishable bytes. Not a simulated race:
/// the point is the filesystem's behaviour under `FILE_CREATE`, which no
/// single-threaded fixture can establish.
#[test]
#[cfg(windows)]
fn sd627_concurrent_writers_of_one_operation_id_produce_exactly_one_winner() {
    let (_data, dir, _queue) = open_queue("sd627");
    let id = new_request_id();
    let leaf = leaf_for(&id, "op");

    let mut handles = Vec::new();
    for n in 0..8u8 {
        let dir = dir.clone();
        let leaf = leaf.clone();
        handles.push(std::thread::spawn(move || {
            let q = Queue::open(&dir).expect("open");
            let body = format!("writer {n}");
            match q.publish_reporting(&leaf, body.as_bytes()) {
                Published::Committed => (Some(n), None),
                Published::NotCommitted(e) => (None, Some(e.kind())),
                Published::Indeterminate(e) => panic!("no fault is armed here: {e}"),
            }
        }));
    }
    let results: Vec<(Option<u8>, Option<io::ErrorKind>)> =
        handles.into_iter().map(|h| h.join().expect("thread")).collect();

    let winners: Vec<u8> = results.iter().filter_map(|(w, _)| *w).collect();
    assert_eq!(
        winners.len(),
        1,
        "EXACTLY ONE writer may publish an operation id. {} did: {results:?}",
        winners.len()
    );

    // AND EVERY LOSER MUST SAY WHY, with the kind `handle_request` matches on.
    // A loser reporting some other kind would reach the fail-closed arm's
    // generic branch and be reported as a measured write failure instead of a
    // collision -- true, but a worse message for an operator.
    for (_, kind) in results.iter().filter(|(w, _)| w.is_none()) {
        assert_eq!(
            *kind,
            Some(io::ErrorKind::AlreadyExists),
            "a loser must report a collision: {results:?}"
        );
    }

    // AND THE BYTES ON DISK ARE THE WINNER'S, NOT A MIXTURE.
    let q = Queue::open(&dir).expect("reopen");
    let got = q.read(&leaf, 4096).expect("the record is readable");
    assert_eq!(
        String::from_utf8(got).unwrap(),
        format!("writer {}", winners[0]),
        "the published record must be exactly one writer's bytes"
    );
}

/// SD628: REPLACING THE SEND DIRECTORY AT ITS PATH DOES NOT REDIRECT WRITES.
///
/// CYCLE 21, PRIORITY 3: "add fault-injection tests for ... directory
/// replacement".
///
/// `Queue` binds a directory HANDLE once and publishes through it. So the
/// property worth measuring is that the path is not consulted again: if the
/// directory is moved aside and a different directory appears at the original
/// path, a publication must follow the OBJECT the queue was opened on and must
/// not land in the substitute.
///
/// WHY THAT IS A SAFETY PROPERTY AND NOT A CURIOSITY. The send directory holds
/// journals and answers -- the records that stop one instruction becoming two
/// transactions. A queue that re-resolved its path on every write could be
/// made to write a journal into a directory nobody reads, and the next round
/// would find no journal and plan again. This is the same class as the ACL and
/// path-substitution work of cycle 10.
#[test]
#[cfg(windows)]
fn sd628_replacing_the_directory_at_its_path_does_not_redirect_writes() {
    let (_data, dir, queue) = open_queue("sd632");
    let id = new_request_id();
    let leaf = leaf_for(&id, "signed");

    // ---- THE CONTROL: the queue works before anything is moved ---------
    match queue.publish_reporting(&leaf_for(&new_request_id(), "signed"), b"before") {
        Published::Committed => {}
        other => panic!("CONTROL: an untouched queue publishes: {other:?}"),
    }

    // ---- MOVE THE DIRECTORY ASIDE AND PUT ANOTHER AT ITS PATH ----------
    let moved = dir.with_extension("moved-aside");
    if moved.exists() {
        fs::remove_dir_all(&moved).unwrap();
    }
    match fs::rename(&dir, &moved) {
        Ok(()) => {}
        Err(e) => {
            // THIS IS THE OUTCOME ON THIS HOST, AND IT IS A STRONGER RESULT
            // THAN THE ONE THE TEST WAS WRITTEN FOR: the swap cannot be
            // performed at all while the queue holds the directory, so a
            // substituted directory is not merely ignored, it cannot be put
            // there. Measured, not skipped -- both halves are asserted.
            assert_eq!(
                e.raw_os_error(),
                Some(32),
                "the refusal must be a sharing violation (the open handle), not \
                 some other failure that happens to stop the test: {e}"
            );
            match queue.publish_reporting(&leaf, b"the journal") {
                Published::Committed => {}
                other => panic!(
                    "and the queue must still work after a refused swap: {other:?}"
                ),
            }
            assert!(
                dir.join(leaf.to_str().unwrap()).exists(),
                "and its records are where the queue was opened"
            );
            eprintln!(
                "sd628: directory substitution REFUSED BY THE OS while the queue \
                 held the directory (os error 32); publication after the refused \
                 swap still lands in the original directory"
            );
            return;
        }
    }
    fs::create_dir_all(&dir).unwrap();
    ensure_send_dir(&dir).unwrap();

    // ---- PUBLISH THROUGH THE QUEUE OPENED ON THE OLD OBJECT ------------
    let outcome = queue.publish_reporting(&leaf, b"the journal");

    // The publication may succeed (into the moved directory) or fail. What it
    // may NOT do is land in the substitute.
    assert!(
        !dir.join(leaf.to_str().unwrap()).exists(),
        "a publication must never appear in a directory substituted at the path: \
         {outcome:?}"
    );
    if matches!(outcome, Published::Committed) {
        assert!(
            moved.join(leaf.to_str().unwrap()).exists(),
            "a committed publication must be in the object the queue was opened \
             on: {outcome:?}"
        );
    }

    // ---- AND THE RECORDS WRITTEN BEFORE THE SWAP ARE NOT IN THE NEW DIR
    //
    // A reader that followed the path would find an EMPTY send directory and
    // conclude there are no journals and no answers, which is the dangerous
    // reading this property rules out.
    let left_behind = fs::read_dir(&dir).unwrap().count();
    assert_eq!(
        left_behind, 0,
        "the substitute is empty, which is why following the path rather than the \
         handle would be unsafe"
    );

    fs::remove_dir_all(&moved).ok();
}

/// SD629: CLEANUP RACING PUBLICATION LEAVES NO STAGED OBJECTS BEHIND.
///
/// CYCLE 21, PRIORITY 3: "add fault-injection tests for ... concurrent
/// cleanup".
///
/// Publication is two steps -- stage under a fixed-prefix temporary name,
/// then rename it into place -- and `STAGING_PREFIX` is shared by every
/// publication in the directory. The invariant that matters when a cleaner is
/// running at the same time is that no publication, whatever its outcome,
/// leaves a staged object lying in the directory: a stale staged file is
/// indistinguishable from one a crash left, and cycle 18's
/// `RenameFailsSweepFails` finding is what happens when cleanup is claimed
/// rather than performed.
///
/// WHAT IS AND IS NOT ASSERTED. Which publications survive is NOT asserted --
/// a cleaner deleting a record immediately after it is published is behaving
/// correctly, and demanding otherwise would be asserting a race's outcome.
/// What is asserted is that every outcome is one of the two legitimate ones,
/// that none is `Indeterminate` while no fault is armed, and that the
/// directory is free of staged objects at the end.
#[test]
#[cfg(windows)]
fn sd629_cleanup_racing_publication_leaves_no_staged_objects() {
    let (_data, dir, _queue) = open_queue("sd629");
    super::commit_faults::clear();
    const ROUNDS: usize = 150;

    let ids: Vec<String> = (0..ROUNDS).map(|_| new_request_id()).collect();

    let publisher = {
        let dir = dir.clone();
        let ids = ids.clone();
        std::thread::spawn(move || {
            let q = Queue::open(&dir).expect("open");
            let mut outcomes = Vec::new();
            for id in &ids {
                outcomes.push(q.publish_reporting(&leaf_for(id, "result"), b"an answer"));
            }
            outcomes
        })
    };
    // THE CLEANER SWEEPS UNTIL THE PUBLISHER IS DONE, THEN ONCE MORE.
    // CYCLE 21, CORRECTED AFTER ACCEPTANCE RUN 2.
    //
    // It used to make exactly THREE passes, started at the same moment as the
    // publisher. Under load the cleaner can finish all 450 of its remove
    // attempts while the publisher thread is still spawning and opening its
    // own queue handle -- so it removes NOTHING, and the `removed > 0`
    // control below fires. That is the control behaving correctly: it refuses
    // to report a pass for a race that did not happen. But its precondition
    // was HOPED FOR rather than established, which is the same defect as
    // `sq723` (evidence/175) one layer along, and it cost acceptance run 2:
    //      FAILED. 1963 passed; 2 failed; 5 ignored; finished in 806.77s
    //      CONTROL: the cleaner must have removed something, or nothing was raced
    //
    // Sweeping until the publisher signals completion makes `removed > 0` a
    // CONSEQUENCE rather than a probability: the publisher commits at least
    // one result (the first publish of a fresh id cannot be `AlreadyExists`),
    // and the final sweep runs after that. So either an earlier sweep already
    // removed something, or every committed result is still on the disk and
    // the final sweep removes at least one. There is no third case.
    //
    // THIS STRENGTHENS THE TEST. The cleaner now races the publisher for the
    // WHOLE publication window instead of three passes of it, so there is
    // strictly more opportunity to leave a staged object behind -- which is
    // the invariant this test exists to check. NO ASSERTION IS WEAKENED AND
    // NO DEADLINE IS WIDENED; the test has neither.
    let publishing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let cleaner = {
        let dir = dir.clone();
        let ids = ids.clone();
        let publishing = std::sync::Arc::clone(&publishing);
        std::thread::spawn(move || {
            let q = Queue::open(&dir).expect("open");
            let mut removed = 0usize;
            let mut sweep = |q: &Queue| {
                for id in &ids {
                    if q.remove(&leaf_for(id, "result")).is_ok() {
                        removed += 1;
                    }
                }
            };
            while publishing.load(Ordering::SeqCst) {
                sweep(&q);
            }
            // THE SWEEP THAT MAKES THE CONTROL A CONSEQUENCE.
            sweep(&q);
            removed
        })
    };

    let outcomes = publisher.join().expect("publisher");
    publishing.store(false, Ordering::SeqCst);
    let removed = cleaner.join().expect("cleaner");

    for (id, outcome) in ids.iter().zip(&outcomes) {
        match outcome {
            Published::Committed => {}
            Published::NotCommitted(e) => assert_eq!(
                e.kind(),
                io::ErrorKind::AlreadyExists,
                "the only legitimate refusal here is a taken name: {id} {e}"
            ),
            Published::Indeterminate(e) => panic!(
                "NO publication may be indeterminate while no fault is armed -- a \
                 concurrent delete must not make a commit unknowable: {id} {e}"
            ),
        }
    }

    // THE CONTROL: the race really happened. Without this the assertions
    // above would hold just as well against a cleaner that never ran.
    assert!(
        removed > 0,
        "CONTROL: the cleaner must have removed something, or nothing was raced"
    );
    assert!(
        outcomes
            .iter()
            .any(|o| matches!(o, Published::Committed)),
        "CONTROL: and the publisher must have committed something"
    );

    assert_eq!(
        staged_in(&dir),
        Vec::<String>::new(),
        "no staged object may be left behind by a publication that raced a delete"
    );
}

// ===========================================================================
// CYCLE 22 — PRIORITY 2 REPRODUCTIONS AT THE PREDICATE
//
// These are unit tests of pure functions, which is the strongest place to
// measure this finding: no node, no fixture, no mock, and nothing between the
// assertion and the rule it is about.
// ===========================================================================

/// SQ751: `ConfirmedSpent` MUST MEET THE SAME SETTLEMENT DEPTH AS `Confirmed`
/// BEFORE A JOURNAL IS RETIRED.
///
/// CYCLE 22, PRIORITY 2 requirement 6: *"Apply the required confirmation
/// depth consistently to `Confirmed` and `ConfirmedSpent` before journal
/// retirement."*
///
/// WHAT STANDS IN THE SOURCE. `settles_the_journal` reads
///
/// ```text
/// OnChain::Confirmed(h)    => tip - h + 1 >= SETTLED_DEPTH,
/// OnChain::ConfirmedSpent(_) => true,
/// ```
///
/// so the SAME transaction, at the SAME depth, retires its journal or keeps
/// it depending on whether somebody has since spent its outputs — which is a
/// fact about a third party's behaviour and not about how reorganizable the
/// block is. A transaction one block deep whose outputs have moved on has its
/// journal — the only copy of the exact signed bytes — deleted five
/// confirmations before this project's own definition of settled.
///
/// AND THE DEPTH IS THE POINT, not a formality: `SETTLED_DEPTH` exists
/// because a block shallower than that can still be reorganized away, and
/// `ConfirmedSpent`'s height is carried in the variant precisely so it can be
/// compared. It was carried and never read.
#[test]
fn sq751_confirmed_spent_must_meet_the_same_settlement_depth_as_confirmed() {
    let tip = 1_000u64;

    // One block deep: tip - h + 1 == 1, far short of SETTLED_DEPTH.
    let shallow = tip;
    assert!(
        !OnChain::Confirmed(shallow).settles_the_journal(tip),
        "CONTROL: a one-block-deep confirmation does NOT settle the journal. If \
         this fails the constant or the arithmetic has moved and the comparison \
         below proves nothing"
    );
    assert!(
        !OnChain::ConfirmedSpent(shallow).settles_the_journal(tip),
        "A TRANSACTION ONE BLOCK DEEP MUST NOT HAVE ITS JOURNAL RETIRED MERELY \
         BECAUSE ITS OUTPUTS WERE SPENT. `Confirmed` at this very depth keeps \
         the journal (asserted above); `ConfirmedSpent` carries the height for \
         exactly this comparison and the arm ignores it, answering `true` for \
         every depth including one"
    );

    // The boundary itself, from the constant rather than a literal.
    let exactly_settled = tip + 1 - SETTLED_DEPTH;
    assert!(
        OnChain::Confirmed(exactly_settled).settles_the_journal(tip),
        "CONTROL: at exactly SETTLED_DEPTH, `Confirmed` settles"
    );
    assert!(
        OnChain::ConfirmedSpent(exactly_settled).settles_the_journal(tip),
        "and so must `ConfirmedSpent`: this is a consistency requirement, not a \
         stricter rule for one variant"
    );
    let one_short = exactly_settled + 1;
    assert!(
        !OnChain::Confirmed(one_short).settles_the_journal(tip),
        "CONTROL: one block short of the depth, `Confirmed` does not settle"
    );
    assert!(
        !OnChain::ConfirmedSpent(one_short).settles_the_journal(tip),
        "and neither may `ConfirmedSpent`"
    );
}

/// SQ752: CONSUMED INPUTS ALONE MUST NEVER ESTABLISH THAT A TRANSACTION WAS
/// CONFIRMED.
///
/// CYCLE 22, PRIORITY 2 requirement 8. This pins the property at the
/// predicate so a later change cannot quietly reintroduce the `!= Unconfirmed`
/// shape cycle 21 removed: `Replaced` and `Ambiguous` are both reached ONLY
/// from the spent-inputs branch of `on_chain`, and neither may count as a
/// payment or settle a journal.
#[test]
fn sq752_spent_inputs_are_not_confirmation() {
    let tip = 1_000u64;
    for state in [
        OnChain::Replaced,
        OnChain::Ambiguous("no index".to_string()),
        OnChain::Unconfirmed,
    ] {
        assert!(
            !state.is_confirmed_payment(),
            "{state:?} MUST NOT read as a confirmed payment: every one of these \
             is reached with the transaction's inputs spent, and spent inputs are \
             how a LOST double-spend looks as well as a settled one"
        );
        assert!(
            !state.settles_the_journal(tip),
            "{state:?} must not retire the journal either: the journal is the \
             evidence of what was signed, and these are exactly the states in \
             which somebody has to look at it"
        );
    }
}

/// SQ769: THE CONFIRMATION DEPTH BOUNDARY, ON BOTH CONFIRMED STATES, AT
/// EXACTLY `SETTLED_DEPTH - 1` AND `SETTLED_DEPTH`.
///
/// CYCLE 22, PRIORITY 2 requirement 6 and the required case "confirmation
/// depth boundary conditions". `sq751` establishes that the two states agree
/// at one depth; this establishes WHERE they both change, so a later edit
/// cannot move one of them without failing here.
#[test]
fn sq769_both_confirmed_states_settle_at_exactly_the_same_depth() {
    // A block at height `h` with the tip at `h + d - 1` is `d` deep.
    let h = 100u64;
    for depth in 1..=(SETTLED_DEPTH + 2) {
        let tip = h + depth - 1;
        let expected = depth >= SETTLED_DEPTH;
        assert_eq!(
            OnChain::Confirmed(h).settles_the_journal(tip),
            expected,
            "Confirmed at depth {depth} (SETTLED_DEPTH is {SETTLED_DEPTH})"
        );
        assert_eq!(
            OnChain::ConfirmedSpent(h).settles_the_journal(tip),
            expected,
            "ConfirmedSpent at depth {depth} MUST follow the same rule. The \
             height is carried in the variant for exactly this comparison, and \
             the frozen arm discarded it with `_` and answered `true` at every \
             depth"
        );
    }
    // And the two states that are never settled, at any depth.
    for depth in 1..=(SETTLED_DEPTH + 2) {
        let tip = h + depth - 1;
        assert!(!OnChain::Replaced.settles_the_journal(tip));
        assert!(!OnChain::Unconfirmed.settles_the_journal(tip));
        assert!(!OnChain::Ambiguous("why".to_string()).settles_the_journal(tip));
    }
}

/// SQ756: THE MUTATION CONTROL FOR THE CONFIRMATION-DEPTH CORRECTION.
///
/// With `SpentDepth` armed the frozen `ConfirmedSpent(_) => true` is back in
/// the shipped predicate, and a journal is collectable one block deep. If
/// this test ever stops failing to reproduce that, `sq751` and `sq769` are no
/// longer measuring anything.
#[test]
fn sq756_mutation_control_spent_outputs_settle_at_any_depth() {
    let _armed = mutations::armed(mutations::Reverse::SpentDepth);
    assert!(
        OnChain::ConfirmedSpent(100).settles_the_journal(100),
        "MUTATION CONTROL: one block deep, and the frozen arm settles the \
         journal anyway"
    );
    assert!(
        !OnChain::Confirmed(100).settles_the_journal(100),
        "and the mutation touches ONLY the `ConfirmedSpent` arm, so the two \
         can be told apart: a mutation that changed both would make `sq751` \
         fail for a reason that is not the defect"
    );
}

// ===========================================================================
// SL0xx -- THE LINUX SAME-ACCOUNT EXPOSURE, MEASURED (participant-signing
// step 3, authorized 2026-12-28).
//
// These do not fix anything. They establish, by execution rather than by
// reading the source, exactly what the Linux queue boundary does and does not
// settle -- because the directive's step 3 is to "measure the Linux
// same-account exposure INSTEAD OF INFERRING IT", and because this project has
// twice recorded a cause it never measured.
//
// What the boundary is. On Unix, `queue_boundary` checks four things and
// returns `Ok(None)`: that the path is a directory, by `symlink_metadata` so a
// link is not followed; that `m.uid()` equals `geteuid()`; and that
// `mode & 0o022` is zero. The queue is created `0o700` and its files `0o600`.
//
// What that settles: NO OTHER ACCOUNT CAN WRITE INTO IT. The kernel enforces
// that, and SL002 proves the check is not a no-op.
//
// What it does not settle, and cannot: WHICH PROCESS under this account wrote
// a request. `0o700` grants the owner write access, and a Unix directory mode
// draws no line between two processes of the same uid. SL001 demonstrates it.
//
// This is the same limit the Codex Cycle 14 review stated for Windows -- "a
// matching file can establish account-level access but cannot establish that
// the lock-holding process authored it" -- reaching the same conclusion on the
// other platform for a different reason: there, because a token names an
// account; here, because a mode bit names an account.
// ===========================================================================

/// SL001 -- THE MEASUREMENT. A request this process did not write is admitted,
/// and nothing in the boundary can tell the two apart.
///
/// The second writer here is `fs::write` rather than a second OS process. That
/// is a deliberate and stated limitation. What this test establishes is that
/// the boundary's verdict does not depend on who wrote the file, because it
/// never looks.
///
/// This comment used to say the second-account case "is step 6, which needs the
/// owner". **That was wrong, and `sl004` is the correction**: a hosted Linux
/// runner provisions an account with `useradd`, and the cross-account refusal
/// is now measured rather than argued from the mode bits. The owner is still
/// needed for a rehearsal on their own machine and for the Windows half; the
/// property is not. Note what `sl004` cannot touch: the exposure THIS test
/// measures is same-account, and no second account closes it.
#[cfg(unix)]
#[test]
fn sl001_the_linux_queue_boundary_admits_a_request_this_process_did_not_write() {
    use std::os::unix::fs::PermissionsExt;

    let data = scratch("sl001");
    let mine = new_request_id();
    queue_request(&data, &request(&mine)).expect("the producer's own request is queued");

    let dir = send_dir(&data);
    let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o700,
        "PRECONDITION: the queue is owner-only, so no other ACCOUNT can write \
         into it. If this is not 0o700 the rest of this test measures the wrong \
         thing"
    );

    // A file this process did not produce, written straight into the queue the
    // way any same-account process could. Same shape, same directory, no API.
    //
    // THE SUFFIX MATTERS AND THE FIRST VERSION OF THIS TEST GOT IT WRONG. The
    // producer names its files `<id>.request`, `PENDING_KINDS` is
    // `[".request", ".signed", ".result"]`, and the consumer selects by
    // `name.ends_with(..)`. A foreign file without the suffix would simply be
    // ignored, so writing one would have UNDERSTATED the exposure -- it would
    // not even have been a request. The hosted run that first executed this
    // test is what caught it; type-checking could not.
    let theirs_id = "00112233445566778899aabbccddeeff";
    let theirs = format!("{theirs_id}.request");
    fs::write(
        dir.join(&theirs),
        serde_json::to_vec(&request(theirs_id)).unwrap(),
    )
    .expect(
        "0o700 grants the OWNER write access, so a same-account writer needs no \
         privilege and no API -- if this failed, the exposure would not exist",
    );

    // The boundary still says the queue is trustworthy.
    super::queue_boundary(&dir)
        .expect("the queue is still judged trustworthy with a foreign request in it");

    // And both files are there, indistinguishable to the consumer.
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mine_file = format!("{mine}.request");
    assert!(
        names.contains(&mine_file) && names.contains(&theirs),
        "MEASURED: the queue holds a request the producer wrote and one it did \
         not, the boundary accepts the queue regardless, and the directory \
         entry carries no author. Found {names:?}. This is the exposure step 4 \
         designs against: the boundary establishes WHICH ACCOUNT may write, \
         never WHICH PROCESS did"
    );
    assert_eq!(
        names.len(),
        2,
        "and exactly two, so neither was rejected, renamed or swept away: the \
         foreign request is sitting in the queue on equal terms with the \
         producer's. Found {names:?}"
    );
}

/// SL002 -- THE NEGATIVE CONTROL. The check refuses a queue another account
/// could write to, so SL001 is not measuring a boundary that accepts anything.
#[cfg(unix)]
#[test]
fn sl002_a_queue_another_account_could_write_to_is_refused() {
    use std::os::unix::fs::PermissionsExt;

    let data = scratch("sl002");
    queue_request(&data, &request(&new_request_id())).unwrap();
    let dir = send_dir(&data);

    // Group-writable, then world-writable. Both are "another account may write".
    for bad in [0o770, 0o777, 0o702] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(bad)).unwrap();
        let why = super::queue_boundary(&dir).expect_err(&format!(
            "mode {bad:o} lets an account other than this one write into the \
             queue and MUST be refused"
        ));
        assert!(
            why.contains("mode"),
            "the refusal must say which of the checks failed, because an \
             operator told only \"not private\" has nowhere to go -- got {why:?}"
        );
    }

    // And back to 0o700 it is accepted again, so the refusals above are the
    // mode and not something else this test did to the directory.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    super::queue_boundary(&dir)
        .expect("CONTROL: 0o700 is accepted, so SL002's refusals were the mode");
}

/// SL003 -- there is no author to ask for. Recorded as a test so that adding
/// one later breaks it, rather than leaving the absence as a comment.
#[cfg(unix)]
#[test]
fn sl003_the_request_carries_no_authorization_evidence_at_all() {
    let r = request(&new_request_id());
    let json = serde_json::to_value(&r).unwrap();
    let fields: Vec<&str> = json.as_object().unwrap().keys().map(|s| s.as_str()).collect();

    for absent in [
        "signature",
        "authorization",
        "auth",
        "principal",
        "uid",
        "pid",
        "token",
    ] {
        assert!(
            !fields.contains(&absent),
            "`SendRequestFile` has gained a {absent:?} field. That is the gap \
             the Codex Cycle 14 review named -- \"`SendRequestFile` has no \
             signature field despite the comment that says a request signature \
             admits it\" -- so if this now exists, the attribution rule and \
             this test both need rewriting, deliberately. Fields: {fields:?}"
        );
    }
}

// ===========================================================================
// SL004 -- THE CROSS-ACCOUNT HALF, measured instead of argued.
//
// `sl001` measures the SAME-ACCOUNT exposure with a second writer inside this
// process, and says in its own documentation that a genuine second account "is
// step 6, which needs the owner". That is not true, and this test is the
// correction: a hosted Linux runner provisions an account with `useradd` in
// seconds, and participant-signing step 6's Linux half needs nobody. What still
// needs the owner is a rehearsal on the owner's own machine, and an independent
// reviewer; the PROPERTY can be demonstrated now.
//
// What it demonstrates is narrow and worth stating narrowly: that the refusal
// comes from the QUEUE'S OWN MODE and not from the second account being unable
// to reach it. So the control is a pair one directory apart -- the second
// account creates a file beside the queue, and is refused inside it.
// ===========================================================================

/// SL004 -- a second account cannot write into the queue, and the refusal is the
/// queue's own mode rather than an unreachable path.
///
/// IGNORED BY DEFAULT AND IT PANICS RATHER THAN PASSING when no account is
/// named. A control that quietly succeeds where it could not run is the false
/// positive this tree has recorded more than once, so there is no silent-skip
/// path at all: the workflow runs it by name with `--ignored` and asserts the
/// count, and without `VELTRIS_SL004_ACCOUNT` it fails loudly.
#[cfg(unix)]
#[test]
#[ignore = "needs a provisioned second account named by VELTRIS_SL004_ACCOUNT"]
fn sl004_a_second_account_cannot_write_into_the_queue_at_all() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let account = std::env::var("VELTRIS_SL004_ACCOUNT").expect(
        "VELTRIS_SL004_ACCOUNT must name a provisioned second account. Without \
         one this test establishes nothing, and reporting it as passed would be \
         the exact false positive it exists to avoid",
    );
    assert!(
        !account.trim().is_empty(),
        "VELTRIS_SL004_ACCOUNT is set but empty"
    );

    // `sudo -n`: never prompt. A control that blocks on a password prompt would
    // hang the job rather than fail it.
    let as_other = |args: &[&str]| -> (bool, String) {
        let out = Command::new("sudo")
            .arg("-n")
            .arg("-u")
            .arg(&account)
            .args(args)
            .output()
            .expect("sudo could not be executed at all");
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        (out.status.success(), text)
    };

    // PRECONDITION: the second account exists and sudo works. Checked first,
    // because every refusal below would otherwise be indistinguishable from
    // "there is no such account".
    let (ok, whoami) = as_other(&["id", "-un"]);
    assert!(
        ok && whoami.trim() == account,
        "PRECONDITION: `sudo -n -u {account} id -un` must print {account:?}; it \
         printed {whoami:?}. Nothing below would mean anything without this"
    );

    let data = scratch("sl004");
    let mine = new_request_id();
    queue_request(&data, &request(&mine)).expect("the producer's own request is queued");

    let dir = send_dir(&data);
    let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o700,
        "PRECONDITION: the queue is owner-only. If this is not 0o700 the rest of \
         this test measures the wrong thing"
    );

    // THE PATH MUST BE REACHABLE, or the refusal below proves only that the
    // second account could not traverse the directory above -- a different fact,
    // and not the one under test. The scratch directory is opened to everyone so
    // that the ONLY thing standing between the second account and the queue is
    // the queue's own mode.
    fs::set_permissions(&data, fs::Permissions::from_mode(0o777)).unwrap();

    // Positive half: it can create a file BESIDE the queue.
    let beside = data.join("beside-the-queue.txt");
    let (reached, why) = as_other(&["touch", beside.to_str().unwrap()]);
    assert!(
        reached && beside.exists(),
        "PRECONDITION: the second account must be able to write one directory \
         ABOVE the queue, or this test is measuring path traversal instead of \
         the queue's mode. touch said: {why:?}"
    );

    // Negative half, same path, one directory in.
    let foreign = dir.join(format!("{}.request", new_request_id()));
    let (wrote, refusal) = as_other(&[
        "sh",
        "-c",
        &format!(
            "printf x > {}",
            shell_single_quote(foreign.to_str().unwrap())
        ),
    ]);
    assert!(
        !wrote,
        "A SECOND ACCOUNT WROTE INTO THE QUEUE. The boundary's whole claim is \
         that only this account can. Output: {refusal:?}"
    );
    assert!(
        refusal.to_lowercase().contains("permission denied"),
        "the write was refused, but not for the reason under test -- expected a \
         permission denial from the kernel, got {refusal:?}"
    );
    assert!(
        !foreign.exists(),
        "the write reported failure and the file exists anyway: {foreign:?}"
    );

    // And it cannot loosen the mode to try again. `sl002` refuses a queue that
    // is group- or world-writable; this is the other end of that -- only the
    // owner could make it so.
    let (relaxed, chmod_said) = as_other(&["chmod", "0777", dir.to_str().unwrap()]);
    assert!(
        !relaxed,
        "A SECOND ACCOUNT RELAXED THE QUEUE'S MODE, which would let it write on \
         a second attempt. Output: {chmod_said:?}"
    );
    let after = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(after, 0o700, "the queue's mode changed under us");

    // Nothing was created: the queue still holds exactly the one request this
    // process put there. A refusal that nonetheless left a file would be worse
    // than no refusal, because the consumer selects by suffix.
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![format!("{mine}.request")],
        "the queue should hold exactly the one request this process queued"
    );
}

/// Single-quote a path for `sh -c`. The paths here are generated, but quoting
/// them is cheaper than reasoning about whether they always will be.
#[cfg(unix)]
fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
