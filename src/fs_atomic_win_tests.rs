// Windows file confidentiality, measured. Included by fs_atomic.rs under
// `#[cfg(all(test, windows))]`.
//
// WHY THESE TESTS LOOK LIKE THIS. Every positive assertion here has a
// NEGATIVE TWIN in the same directory: the same question asked of a file made
// the old way (`OpenOptions::create_new`, which is what `create_private` was
// on Windows) and of one made the new way. Without the twin, "the file does
// not grant anyone else access" could be true because the directory happened
// to be tight, and the test would pass just as well with the fix reverted.
//
// The permissive directory is made with `icacls` and a SID, not a name:
// `BUILTIN\Users` is localized, `*S-1-5-32-545` is not.

use super::*;
use std::fs::File;
use std::process::Command;

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let d = std::env::temp_dir().join(format!("vltr_fsatw_{tag}_{}_{nanos}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// BUILTIN\Users, the group every interactive account on this machine is in.
const USERS_SID: &str = "S-1-5-32-545";

/// Grant `BUILTIN\Users` full control of `dir`, inheritable by the files in
/// it. This is what a shared or carelessly created directory looks like --
/// `C:\tmp` on this host is one, which is why the participant instructions
/// name it.
///
/// Returns false if the grant did not take, so a test can say "not
/// established" instead of passing vacuously.
fn make_world_writable(dir: &Path) -> bool {
    let out = Command::new("icacls")
        .arg(dir)
        .arg("/grant")
        .arg(format!("*{USERS_SID}:(OI)(CI)F"))
        .output();
    match out {
        Ok(o) => o.status.success(),
        Err(_) => false,
    }
}

fn observed(f: &File) -> crate::win_private::Observed {
    let user = crate::win_private::current_user().expect("this process has a user SID");
    crate::win_private::observe(f, &user).expect("a file's security descriptor can be read")
}

fn plain_create_new(path: &Path) -> File {
    // Exactly what `create_private` was on Windows before 2026-12-01.
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap()
}

#[test]
fn w01_a_private_file_names_only_this_user() {
    let d = scratch("w01");
    let f = create_private(&d.join("secret")).unwrap();
    let o = observed(&f);
    assert!(o.dacl_present, "it must have an access-control list");
    assert!(o.owner_is_caller, "its owner must be this account");
    assert!(!o.inherited, "no entry may come from the directory");
    assert!(
        o.foreign_grants.is_empty(),
        "no other account may be granted access, got {:?}",
        o.foreign_grants
    );
    assert_eq!(o.unclassified_aces, 0);
}

#[test]
fn w02_the_negative_twin_a_plain_create_new_inherits_a_permissive_directory() {
    let d = scratch("w02");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    // THE OLD BEHAVIOUR, in the same directory as w03.
    let old = plain_create_new(&d.join("old"));
    let o = observed(&old);
    assert!(
        o.inherited,
        "a plain create_new must inherit the directory's entries -- if this fails the \
         directory grant did not take and w03 proves nothing"
    );
    assert!(
        o.foreign_grants.iter().any(|s| s == USERS_SID),
        "it must grant {USERS_SID}; got {:?}",
        o.foreign_grants
    );
    // And the check refuses it, naming the account.
    let user = crate::win_private::current_user().unwrap();
    let err = crate::win_private::require_owner_only(&old, &user)
        .expect_err("a file readable by Users must be refused");
    assert!(err.contains(USERS_SID) || err.contains("inherited"), "{err}");
}

#[test]
fn w03_and_create_private_in_that_same_directory_does_not() {
    let d = scratch("w03");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    let new = create_private(&d.join("new")).unwrap();
    let o = observed(&new);
    assert!(o.dacl_present);
    assert!(o.owner_is_caller);
    assert!(
        !o.inherited,
        "the protected list must suppress the directory's inheritable entries"
    );
    assert!(
        o.foreign_grants.is_empty(),
        "a permissive directory must not reach the file, got {:?}",
        o.foreign_grants
    );
    let user = crate::win_private::current_user().unwrap();
    crate::win_private::require_owner_only(&new, &user).expect("it must pass the check");
}

#[test]
fn w04_set_owner_only_tightens_a_file_that_already_existed() {
    let d = scratch("w04");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    // A wallet written by an earlier build: permissive, and already there.
    let path = d.join("wallet.vwlt");
    {
        let f = plain_create_new(&path);
        let before = observed(&f);
        assert!(
            before.foreign_grants.iter().any(|s| s == USERS_SID),
            "the premise: it starts readable by Users"
        );
    }
    // READ_CONTROL | WRITE_DAC. A read/write handle is NOT enough to narrow a
    // DACL -- `SetSecurityInfo` returns ERROR_ACCESS_DENIED -- which is why
    // `econ_wallet_store` reopens the wallet with these rights rather than
    // with `File::open`. The first version of this test used
    // `.read(true).write(true)` and got exactly that refusal.
    const READ_CONTROL: u32 = 0x0002_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .open(&path)
            .unwrap()
    };
    crate::win_private::set_owner_only(&f).expect("it can be tightened in place");
    let after = observed(&f);
    assert!(!after.inherited);
    assert!(
        after.foreign_grants.is_empty(),
        "after tightening, no other account may remain: {:?}",
        after.foreign_grants
    );
}

#[test]
fn w05_create_private_still_refuses_an_existing_name() {
    let d = scratch("w05");
    let p = d.join("once");
    let _first = create_private(&p).unwrap();
    let again = create_private(&p);
    assert!(
        again.is_err(),
        "CREATE_NEW semantics must be kept: a wallet is never written over"
    );
}

#[test]
fn w06_a_staged_temp_file_is_private_while_it_exists() {
    let d = scratch("w06");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    // `stage` is the path every atomic wallet write takes, and the temp file
    // holds the same bytes as the wallet for as long as it exists.
    let target = d.join("wallet.vwlt");
    let staged = stage(&target, b"not really a wallet").unwrap();
    let tmp = staged.temp().to_path_buf();
    let f = std::fs::OpenOptions::new().read(true).open(&tmp).unwrap();
    let o = observed(&f);
    assert!(
        o.foreign_grants.is_empty() && !o.inherited,
        "the temporary file must be as private as the wallet, got {:?} inherited={}",
        o.foreign_grants,
        o.inherited
    );
    drop(f);
    staged.commit().unwrap();
    let w = std::fs::OpenOptions::new().read(true).open(&target).unwrap();
    let o = observed(&w);
    assert!(
        o.foreign_grants.is_empty() && !o.inherited,
        "and so must the committed wallet, got {:?} inherited={}",
        o.foreign_grants,
        o.inherited
    );
}

// ===========================================================================
// w1xx  CYCLE 12: THE CODEX FINDINGS ON THIS MODULE
//
// Every test below FAILS against the cycle-11 source. Each names its finding.
// ===========================================================================

/// B1. The protected bit is READ BACK, not just set.
///
/// `w03` already showed that `create_private` suppresses the directory's
/// inheritable entries. It could not show that the DESCRIPTOR is marked
/// protected, because nothing read the control word: `Observed` had no such
/// field. A volume that accepts the descriptor and drops the control bit
/// produced a file that passed every check and would collect the parent's
/// entries the next time inheritance was propagated onto it.
#[test]
fn w101_a_private_file_is_marked_protected_from_inheritance() {
    let d = scratch("w101");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    let f = create_private(&d.join("secret")).unwrap();
    let o = observed(&f);
    assert!(
        o.protected,
        "the descriptor's control word must carry SE_DACL_PROTECTED; without it the \
         directory's entries may be applied later even though none has been yet"
    );
    // And the negative twin: the old way is NOT protected, in the same
    // directory. Without this the assertion above could hold because every
    // file on this volume reads back as protected.
    let old = plain_create_new(&d.join("old"));
    let p = observed(&old);
    assert!(
        !p.protected,
        "a plain create_new must NOT be protected -- if it is, this volume marks every \
         file protected and w101 establishes nothing"
    );
}

/// B1. And an unprotected descriptor is REFUSED by the gate, not merely
/// observed.
///
/// THIS TESTS `judge` RATHER THAN A REAL FILE, and the reason is itself a
/// measurement. The first draft created a plain `create_new` in a PRIVATE
/// directory, expecting a file that was uninherited, unshared and
/// unprotected -- the one combination that isolates this check. On this host
/// such a file comes back MARKED PROTECTED: with no applicable inheritable
/// entries the system supplies the token's default list and sets the bit. So
/// there is no fixture that reaches this refusal, and a refusal no fixture can
/// reach is one no test can cover.
///
/// `judge` takes the observation by value, so every refusal is reachable. The
/// FFI that produces an `Observed` is covered by the real files in w01-w06 and
/// w101.
#[test]
fn w102_the_gate_refuses_an_unprotected_descriptor_and_accepts_a_protected_one() {
    use crate::win_private::{judge, Observed};
    let good = || Observed {
        owner_is_caller: true,
        dacl_present: true,
        protected: true,
        inherited: false,
        foreign_grants: Vec::new(),
        unclassified_aces: 0,
    };
    // THE CONTROL FIRST: the all-good observation is accepted. Without it
    // every assertion below could pass because `judge` refuses everything.
    assert!(judge(&good()).is_ok(), "a private protected file must be accepted");

    // The finding: protected is false and NOTHING ELSE IS WRONG.
    let mut o = good();
    o.protected = false;
    let err = judge(&o).expect_err("an unprotected descriptor must be refused");
    assert!(
        err.contains("not marked as protected"),
        "the refusal must name the protected bit, got: {err}"
    );

    // And the other four, each on its own, so the order of the checks cannot
    // hide one behind another.
    let mut o = good();
    o.dacl_present = false;
    assert!(judge(&o).unwrap_err().contains("no access-control list"));

    let mut o = good();
    o.owner_is_caller = false;
    assert!(judge(&o).unwrap_err().contains("owner is not"));

    let mut o = good();
    o.inherited = true;
    assert!(judge(&o).unwrap_err().contains("inherited permissions"));

    let mut o = good();
    o.unclassified_aces = 2;
    assert!(judge(&o).unwrap_err().contains("cannot classify"));

    let mut o = good();
    o.foreign_grants = vec![USERS_SID.to_string()];
    let err = judge(&o).unwrap_err();
    assert!(err.contains(USERS_SID), "{err}");
}

/// B2. The token user SID survives the aligned read and is a valid SID.
///
/// `current_user` read `*const TOKEN_USER` out of a `Vec<u8>` (alignment 1)
/// for a structure needing alignment 8, and accepted the SID on
/// `GetLengthSid != 0` with no `IsValidSid`. Nothing observable went wrong,
/// which is why it survived nine cycles -- so this test asserts the
/// properties the corrected code establishes rather than trying to provoke
/// undefined behaviour, which no test can do reliably.
#[test]
fn w103_the_token_user_sid_is_valid_and_usable() {
    let user = crate::win_private::current_user().expect("this process has a user SID");
    // The SID round-trips through the ACL builder and through a real file's
    // owner comparison. If the bytes copied out of the token were wrong or
    // truncated, `owner_is_caller` below would be false.
    let d = scratch("w103");
    let f = create_private(&d.join("owned")).unwrap();
    let o = crate::win_private::observe(&f, &user).unwrap();
    assert!(
        o.owner_is_caller,
        "the SID read from this process's token must equal the owner of a file it just \
         created; if it does not, the token read is wrong"
    );
    assert!(o.foreign_grants.is_empty(), "{:?}", o.foreign_grants);
    // Two reads must agree: a misaligned or over-long copy would be unstable.
    let again = crate::win_private::current_user().unwrap();
    let o2 = crate::win_private::observe(&f, &again).unwrap();
    assert!(o2.owner_is_caller, "two reads of the token must agree");
}

/// B3. THE SUBSTITUTION. A verified staged file that is replaced before the
/// commit is NOT installed, and the destination is left alone.
///
/// This is the finding itself: `read_back` verified through the handle and
/// `commit` renamed by NAME, so the object verified and the object installed
/// were identified two different ways. The temp is created with
/// `FILE_SHARE_DELETE`, so in a directory another account can write it can be
/// unlinked and replaced in between.
#[test]
fn w104_a_substituted_staging_file_is_refused_and_nothing_is_installed() {
    let d = scratch("w104");
    let target = d.join("wallet.vwlt");
    std::fs::write(&target, b"THE OPERATOR'S WALLET").unwrap();

    let mut staged = stage(&target, b"ours, verified").unwrap();
    // The caller verifies what it staged -- exactly what the wallet store and
    // `migrate`/`decrypt` do before committing.
    assert_eq!(&staged.read_back().unwrap()[..], b"ours, verified");

    // Now something else replaces the temp. Removing and recreating the name
    // is what another process with write access to the directory can do.
    let tmp = staged.temp().to_path_buf();
    std::fs::remove_file(&tmp).unwrap();
    std::fs::write(&tmp, b"SUBSTITUTED BY SOMEONE ELSE").unwrap();

    let err = staged
        .commit()
        .expect_err("a substituted staging file must not be installed");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
    assert!(
        err.to_string().contains("no longer the file this process created"),
        "the refusal must say the file was replaced, got: {err}"
    );
    // THE DESTINATION IS UNTOUCHED: the substituted bytes were not installed.
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"THE OPERATOR'S WALLET",
        "the destination must be exactly as it was"
    );
    // AND THE SUBSTITUTED FILE IS STILL THERE: it is not this process's to
    // delete, which is what this module's header promises.
    assert_eq!(
        std::fs::read(&tmp).unwrap(),
        b"SUBSTITUTED BY SOMEONE ELSE",
        "a file this process did not create must not be removed"
    );
}

/// B3 control: an UNsubstituted staged file still commits. Without this the
/// test above would pass just as well if `commit` always refused.
#[test]
fn w105_the_control_an_untouched_staging_file_still_commits() {
    let d = scratch("w105");
    let target = d.join("wallet.vwlt");
    std::fs::write(&target, b"old").unwrap();
    let mut staged = stage(&target, b"new bytes").unwrap();
    assert_eq!(&staged.read_back().unwrap()[..], b"new bytes");
    staged.commit().unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new bytes");
    assert!(!temp_path(&target).exists(), "the temp is gone after a commit");
}

/// B3. Cleanup is by identity too: `abandon` does not delete a file this
/// process did not create.
#[test]
fn w106_abandon_does_not_remove_a_substituted_temp() {
    let d = scratch("w106");
    let target = d.join("wallet.vwlt");
    let staged = stage(&target, b"ours").unwrap();
    let tmp = staged.temp().to_path_buf();
    std::fs::remove_file(&tmp).unwrap();
    std::fs::write(&tmp, b"SOMEONE ELSE'S").unwrap();
    staged.abandon();
    assert_eq!(
        std::fs::read(&tmp).unwrap(),
        b"SOMEONE ELSE'S",
        "abandon removed a file this process did not create"
    );
}

/// B4. The parent directory's permissions are inspected on Windows, and a
/// directory that admits another account is REFUSED.
///
/// `migrate::permissive_parent` was `#[cfg(unix)]` with a `None` stub
/// everywhere else, so on Windows the directory a plaintext wallet is written
/// into was never looked at.
#[test]
fn w107_a_permissive_parent_is_refused_for_a_plaintext_backup() {
    let d = scratch("w107");
    // THE WALLET LIVES SOMEWHERE ELSE, deliberately. The check exempts the
    // wallet's own directory -- see w113 for why it must -- so a fixture that
    // put both in the same place would exercise the exemption and not the
    // refusal.
    let node = d.join("node");
    std::fs::create_dir_all(&node).unwrap();
    let elsewhere = d.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    if !make_world_writable(&elsewhere) {
        panic!(
            "icacls could not grant Users on {}, so this test establishes nothing",
            elsewhere.display()
        );
    }
    let backup = elsewhere.join("wallet-plaintext.vwlt");
    let reason =
        crate::econ_node::migrate::unverifiable_or_permissive_parent(&backup, &node.join("wallet.vwlt"))
            .expect("a directory granting Users must be refused");
    assert!(
        reason.contains(USERS_SID),
        "the refusal must name the account that can read it, got: {reason}"
    );
    assert!(
        reason.contains("given away"),
        "the refusal must say what the exposure is, got: {reason}"
    );
}

/// B4 control: a directory private to this account is NOT refused. Without
/// this, w107 would pass if the check refused everything -- which would make
/// `wallet encrypt --plaintext-backup` unusable rather than safe.
#[test]
fn w108_the_control_a_private_parent_is_accepted() {
    let d = scratch("w108");
    let backup = d.join("wallet-plaintext.vwlt");
    let r = crate::econ_node::migrate::unverifiable_or_permissive_parent(&backup, &d.join("wallet.vwlt"));
    assert!(
        r.is_none(),
        "a directory under this account's own temp must be accepted, got: {r:?}"
    );
}

/// B4. A directory that cannot be inspected at all is refused, not assumed
/// safe. "Unverifiable" and "fine" must not produce the same outcome.
#[test]
fn w109_a_parent_that_cannot_be_inspected_is_refused() {
    let d = scratch("w109");
    // A directory that does not exist cannot have its permissions read.
    let backup = d.join("no-such-directory").join("backup.vwlt");
    let reason = crate::econ_node::migrate::unverifiable_or_permissive_parent(&backup, &d.join("wallet.vwlt"))
        .expect("a directory whose permissions cannot be read must be refused");
    assert!(
        reason.contains("could not be read") || reason.contains("NOT been shown"),
        "the refusal must say it could not establish the permissions, got: {reason}"
    );
}

/// B4. A reparse point at the destination directory is refused, and the fact
/// is read from the SAME handle as the permissions rather than from a second
/// path lookup.
#[test]
fn w110_a_junction_as_the_backup_directory_is_refused() {
    let d = scratch("w110");
    let real = d.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = d.join("link");
    let out = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&real)
        .output();
    let made = matches!(out, Ok(ref o) if o.status.success()) && link.exists();
    if !made {
        panic!("mklink /J could not create a junction, so this test establishes nothing");
    }
    let backup = link.join("backup.vwlt");
    let node = d.join("node");
    std::fs::create_dir_all(&node).unwrap();
    let reason = crate::econ_node::migrate::unverifiable_or_permissive_parent(
        &backup,
        &node.join("wallet.vwlt"),
    )
    .expect("a junction as the destination directory must be refused");
    assert!(
        reason.contains("junction") || reason.contains("symbolic link"),
        "the refusal must say it is a link, got: {reason}"
    );
}

/// B4. THE WALLET'S OWN DIRECTORY IS EXEMPT, AND IT HAS TO BE.
///
/// The DEFAULT backup destination is the directory the wallet is already in.
/// The first version of `unverifiable_or_permissive_parent` had no exemption
/// for it, so a participant whose data directory admits another account --
/// `C:\tmp` on this host is such a directory, which is why the participant
/// instructions name it -- would have had `wallet encrypt` REFUSED outright.
/// That refusal would have blocked the one command that encrypts their
/// wallet and left them on a plaintext one: strictly worse than the exposure
/// it was preventing.
///
/// `unsafe_backup_destination` has had the same exemption, for the same
/// reason, since it was written: the plaintext wallet is ALREADY THERE, so a
/// copy beside it adds no exposure. This asserts the two agree.
///
/// Found by reading the two functions against each other, not by a test --
/// which is why this test now exists.
#[test]
fn w113_the_wallets_own_directory_is_exempt_so_encryption_is_never_blocked() {
    let d = scratch("w113");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    let wallet = d.join("wallet.vwlt");
    // The default backup name: beside the wallet.
    let backup = d.join("wallet.vwlt.plaintext-backup-20261202T000000Z");

    // The permission check does not refuse it...
    let r = crate::econ_node::migrate::unverifiable_or_permissive_parent(&backup, &wallet);
    assert!(
        r.is_none(),
        "a backup beside the wallet must never be refused on permissions -- refusing it \
         blocks `wallet encrypt` and leaves a plaintext wallet in place. Got: {r:?}"
    );
    // ...and neither does the name check, which is the behaviour this agrees
    // with rather than a second opinion.
    assert!(
        crate::econ_node::migrate::unsafe_backup_destination(&backup, &wallet).is_none(),
        "the two destination checks must agree about the wallet's own directory"
    );

    // BUT THE EXPOSURE IS STILL REPORTED, as a notice naming the WALLET's
    // directory -- because that is what is wrong, not the backup.
    let notice = crate::econ_node::migrate::wallet_directory_is_permissive(&wallet)
        .expect("a permissive wallet directory must still be reported");
    assert!(notice.contains(USERS_SID), "{notice}");
    assert!(
        notice.contains("WALLET"),
        "the notice must point at the wallet's directory, not the backup: {notice}"
    );

    // CONTROL: a private wallet directory produces no notice, so the notice
    // above is about the grant and not about every directory.
    let priv_d = scratch("w113_ok");
    assert!(
        crate::econ_node::migrate::wallet_directory_is_permissive(&priv_d.join("wallet.vwlt"))
            .is_none(),
        "a private wallet directory must produce no notice"
    );
}

/// B: INTERRUPTED INSTALLATION, on Windows.
///
/// `replace_config`'s fault points were exercised only by the `#[cfg(all(test,
/// unix))]` module, so the interrupted-installation property -- a failure
/// before the rename leaves the old file exactly as it was and removes the
/// temp this call created -- had never been measured on the platform this
/// client ships for. The seam itself (`FAULT`) is `#[cfg(test)]`, not
/// `cfg(unix)`, so nothing but the test was missing.
#[test]
fn w111_an_interrupted_installation_leaves_the_old_file_and_removes_the_temp() {
    let d = scratch("w111");
    let p = d.join("node.toml");
    std::fs::write(&p, b"the operator's configuration").unwrap();

    FAULT.with(|f| f.set(Some(FaultPoint::ConfigBeforeRename)));
    let r = replace_config(&p, b"replacement that must not land");
    FAULT.with(|f| f.set(None));

    assert!(r.is_err(), "the injected failure must be reported");
    assert_eq!(
        std::fs::read(&p).unwrap(),
        b"the operator's configuration",
        "a failure before the rename must leave the old file byte-identical"
    );
    assert!(
        !temp_path(&p).exists(),
        "and must remove the temp this call created"
    );

    // AFTER the rename the new file is complete even though an error is
    // reported, which is the other half of the property: the caller learns
    // the directory sync failed, not that the write did.
    FAULT.with(|f| f.set(Some(FaultPoint::ConfigAfterRename)));
    let r = replace_config(&p, b"this one does land");
    FAULT.with(|f| f.set(None));
    assert!(r.is_err());
    assert_eq!(std::fs::read(&p).unwrap(), b"this one does land");

    // THE CONTROL: with no fault injected the same call succeeds, so the
    // assertions above are about the injection and not about a write that
    // never works on this platform.
    replace_config(&p, b"and the control").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"and the control");
    assert!(!temp_path(&p).exists());
}

/// B: AND AN INTERRUPTED INSTALLATION IN A PERMISSIVE DIRECTORY LEAVES NOTHING
/// READABLE BEHIND.
///
/// The temp holds the same bytes as the destination for as long as it exists,
/// so a failure that left one behind in a directory another account can read
/// would be a disclosure caused by an error path. `stage` creates it private
/// and verified; this asserts the abandoned case clears up.
#[test]
fn w112_an_abandoned_temp_in_a_permissive_directory_is_removed() {
    let d = scratch("w112");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    let target = d.join("wallet.vwlt");
    let staged = stage(&target, b"secret bytes").unwrap();
    let tmp = staged.temp().to_path_buf();
    assert!(tmp.exists(), "the temp exists while staged");
    staged.abandon();
    assert!(
        !tmp.exists(),
        "an abandoned temp must not be left in a directory another account can read"
    );
    assert!(!target.exists(), "and nothing was installed");
}

// ---------------------------------------------------------------------------
// CYCLE 13 — the Codex Cycle 12 re-review's Windows wallet HOLDs
// ---------------------------------------------------------------------------

/// W114: the ACE trustee bound, checked directly.
///
/// WHY THE PREDICATE AND NOT THE WALK. Windows validates an access-control
/// list when it is applied, so a deliberately short ACE cannot be installed on
/// a file and no fixture can drive `observe` into the read this bound prevents.
/// Cycle 12's lesson was that a refusal no fixture can reach is one no test can
/// cover. So the arithmetic was made reachable
/// (`win_private::ace_admits_sid`), and it is checked here against the sizes
/// that matter -- including the two that used to pass.
#[test]
fn w114_an_ace_too_small_for_its_trustee_is_not_admitted() {
    use crate::win_private::ace_admits_sid;
    // An ACCESS_ALLOWED_ACE is a 4-byte header, a 4-byte mask, then the SID.
    const AT: usize = 8;
    // The smallest real SID: revision, sub-authority count, 6-byte authority.
    const MIN_SID: usize = 8;
    // A SID with 5 sub-authorities, which is what BUILTIN\Users looks like.
    const USERS_SID_BYTES: usize = MIN_SID + 2 * 4;

    // EXACT FIT IS ADMITTED. A bound that rejected this would refuse every
    // real file and the refusal would look like a security finding.
    assert!(
        ace_admits_sid(AT + MIN_SID, MIN_SID),
        "an entry exactly big enough for a minimal SID must be admitted"
    );
    assert!(
        ace_admits_sid(AT + USERS_SID_BYTES, USERS_SID_BYTES),
        "an entry exactly big enough for a 5-sub-authority SID must be admitted"
    );
    assert!(
        ace_admits_sid(64, USERS_SID_BYTES),
        "a roomy entry must be admitted"
    );

    // ONE BYTE SHORT IS NOT. This is the case the old code read past: it took
    // the address of `SidStart` and handed it to `IsValidSid` and `EqualSid`
    // without ever comparing the trustee's extent with `AceSize`.
    assert!(
        !ace_admits_sid(AT + USERS_SID_BYTES - 1, USERS_SID_BYTES),
        "an entry one byte short of its trustee must NOT be admitted"
    );
    assert!(
        !ace_admits_sid(AT + MIN_SID - 1, MIN_SID),
        "an entry one byte short of a minimal SID must NOT be admitted"
    );
    // An entry with no room for a SID at all, and one with no room for the
    // mask either.
    assert!(!ace_admits_sid(AT, MIN_SID), "no room for a trustee");
    assert!(!ace_admits_sid(4, MIN_SID), "header only");
    assert!(!ace_admits_sid(0, MIN_SID), "nothing at all");
    // A SID SHORTER THAN A SID. `GetLengthSid`'s answer on a malformed SID is
    // not meaningful, so a nonsense length must not be treated as a small one.
    assert!(
        !ace_admits_sid(1024, 0),
        "a zero-length trustee must never be admitted, however roomy the entry"
    );
    assert!(!ace_admits_sid(1024, MIN_SID - 1), "a sub-minimal SID length");
    // AND NO WRAPAROUND. `ace_size - SID_OFFSET` on an entry smaller than the
    // offset would underflow if it were written the obvious way.
    assert!(
        !ace_admits_sid(2, usize::MAX),
        "an absurd length must refuse rather than wrap"
    );
}

/// W114b: THE CONTROL for W114. The bound must not have made the walk blind:
/// a directory that really does grant another account is still reported as
/// granting it. Without this, W114 would pass just as well if every ACE were
/// now discarded as unclassified.
#[test]
fn w114b_the_control_a_real_foreign_grant_is_still_seen_through_the_bound() {
    let d = scratch("w114b");
    if !make_world_writable(&d) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", d.display());
    }
    let user = crate::win_private::current_user().unwrap();
    let o = crate::win_private::observe_dir(&d, &user).unwrap();
    assert!(
        !o.foreign_grants.is_empty(),
        "the bound must not swallow real entries: a directory granting Users must still \
         report a foreign grant"
    );
    assert_eq!(
        o.unclassified_aces, 0,
        "and a well-formed list must produce no unclassified entries, or the bound is \
         refusing ordinary files: {o:?}",
    );
}

/// W115: while a file is staged, the directory it is going into cannot be
/// renamed or removed.
///
/// This is the lease `win_private::open_dir_for_rename` takes by omitting
/// `FILE_SHARE_DELETE`. It is what makes the destination's directory STABLE
/// across the staging window: the install names the directory by path, so if
/// the directory could be swapped the bytes could land somewhere else.
#[test]
fn w115_a_staged_file_holds_its_destination_directory_in_place() {
    let parent = scratch("w115");
    let dir = parent.join("data");
    std::fs::create_dir(&dir).unwrap();
    let target = dir.join("wallet.vwlt");

    // CONTROL FIRST: with nothing staged, the directory moves freely. Without
    // this the assertion below could be true because the rename never works.
    let moved = parent.join("moved");
    std::fs::rename(&dir, &moved).unwrap();
    std::fs::rename(&moved, &dir).unwrap();

    let staged = stage(&target, b"new bytes").unwrap();
    assert!(
        std::fs::rename(&dir, &parent.join("swapped")).is_err(),
        "while a file is staged into it, the destination's directory must not be renamable \
         -- otherwise the install's path could be made to mean another directory"
    );
    assert!(
        std::fs::remove_dir(&dir).is_err(),
        "nor removable"
    );
    staged.commit().unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new bytes");
    // AND THE LEASE IS RELEASED WITH THE STAGING, not held for the process's
    // life: a lock that outlives its purpose is a bug of its own.
    std::fs::rename(&dir, &parent.join("after")).expect(
        "once the commit is done the directory must be free again",
    );
}

/// W116: the handle that comes back from a commit is a handle on the INSTALLED
/// file, so a caller can confirm the thing it installed rather than whatever
/// its path resolves to afterwards.
///
/// This is what removed the wallet store's second lookup. Codex: "its final
/// pathname lookup does not prove the installed wallet is that same object."
#[test]
fn w116_the_commit_hands_back_a_handle_on_the_installed_file() {
    use std::io::{Read, Seek, SeekFrom};
    let d = scratch("w116");
    let target = d.join("wallet.vwlt");
    std::fs::write(&target, b"old").unwrap();

    let staged = stage(&target, b"installed bytes").unwrap();
    let staged_id = identity(staged.file_handle()).unwrap();
    let mut back = staged.commit_keeping_handle().unwrap();

    // THE SAME OBJECT, by identity and not by name.
    assert_eq!(
        identity(&back).unwrap(),
        staged_id,
        "the handle returned must be the object that was staged"
    );
    // AND IT IS THE WALLET: the name now resolves to that same object.
    assert_eq!(
        identity_of_path(&target).unwrap(),
        staged_id,
        "and the destination's name must now resolve to it"
    );
    let mut bytes = Vec::new();
    back.seek(SeekFrom::Start(0)).unwrap();
    back.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"installed bytes");
    // The permission confirmation the wallet store makes through this handle
    // must be answerable, which means the handle carries READ_CONTROL.
    let user = crate::win_private::current_user().unwrap();
    crate::win_private::require_owner_only(&back, &user)
        .expect("the installed handle must be able to answer the privacy question");
}

/// W117: THE PREVIOUS UNSAFE BEHAVIOUR, DEMONSTRATED. A rename by NAME
/// installs whatever is at that name; the staged commit refuses.
///
/// W104 shows the refusal. This shows what the refusal is instead of, using
/// nothing but `std` -- so it measures the old behaviour rather than asserting
/// a claim about it.
#[test]
fn w117_the_negative_twin_a_rename_by_name_installs_a_substituted_file() {
    let d = scratch("w117");

    // The old way: stage a file, have it replaced, rename by name.
    let old_target = d.join("old.vwlt");
    std::fs::write(&old_target, b"the operator's wallet").unwrap();
    let old_tmp = temp_path(&old_target);
    std::fs::write(&old_tmp, b"what this process wrote").unwrap();
    std::fs::remove_file(&old_tmp).unwrap();
    std::fs::write(&old_tmp, b"what someone else put there").unwrap();
    std::fs::rename(&old_tmp, &old_target).unwrap();
    assert_eq!(
        std::fs::read(&old_target).unwrap(),
        b"what someone else put there",
        "a rename by name installs whatever is at the name -- this is the behaviour being \
         replaced, measured here so the refusal below has something to be better than"
    );

    // The new way: the same substitution, through this module.
    let target = d.join("new.vwlt");
    std::fs::write(&target, b"the operator's wallet").unwrap();
    let staged = stage(&target, b"what this process wrote").unwrap();
    let tmp = temp_path(&target);
    std::fs::remove_file(&tmp).unwrap();
    std::fs::write(&tmp, b"what someone else put there").unwrap();
    let err = staged.commit().expect_err("a substituted temp must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"the operator's wallet",
        "and the destination must be untouched"
    );
    assert_eq!(
        std::fs::read(&tmp).unwrap(),
        b"what someone else put there",
        "and the substituted file is left alone: it is not this process's to delete"
    );
}

/// W118: a directory created for a plaintext backup is private even when its
/// parent admits everyone, and it is PROTECTED from inheriting that parent.
///
/// This is what replaced the warning. Codex: "never relies on a warning for
/// directory integrity."
#[test]
fn w118_a_created_backup_directory_does_not_inherit_a_permissive_parent() {
    let parent = scratch("w118");
    if !make_world_writable(&parent) {
        panic!("icacls could not grant Users on {}, so this test establishes nothing", parent.display());
    }
    let user = crate::win_private::current_user().unwrap();

    // THE NEGATIVE TWIN: a directory made the ordinary way inherits the grant.
    let plain = parent.join("plain");
    std::fs::create_dir(&plain).unwrap();
    let po = crate::win_private::observe_dir(&plain, &user).unwrap();
    assert!(
        !po.foreign_grants.is_empty(),
        "an ordinary directory in a permissive parent must inherit its grants, or this \
         test's parent is not permissive and it establishes nothing"
    );

    // AND THE ONE THIS CYCLE CREATES DOES NOT.
    let private = parent.join("private");
    crate::win_private::create_private_dir(&private).unwrap();
    let o = crate::win_private::observe_dir(&private, &user).unwrap();
    assert!(
        o.foreign_grants.is_empty(),
        "a created backup directory must admit no other account, got {:?}",
        o.foreign_grants
    );
    assert!(
        o.protected,
        "and it must be protected from inheriting its parent's entries, or it collects \
         them the next time they are propagated"
    );
    assert!(!o.reparse, "and it must be a real directory");
    assert_eq!(o.unclassified_aces, 0, "with no unclassifiable entries");

    // A FILE WRITTEN INSIDE IT IS PRIVATE TOO, which is the point of the
    // directory: the backup's own list was already owner-only, and what the
    // directory adds is that the accounts the parent admits cannot delete or
    // replace it.
    let f = create_private(&private.join("backup")).unwrap();
    let fo = observed(&f);
    assert!(fo.foreign_grants.is_empty() && fo.protected, "{fo:?}");

    // AND IT REFUSES AN EXISTING NAME, so it never adopts someone else's
    // directory.
    assert!(
        crate::win_private::create_private_dir(&private).is_err(),
        "creating it twice must fail rather than adopt what is there"
    );
}

/// W119: a file is removed through its handle, so a substituted name is left
/// alone. The cleanup half of the same correction, and the defect found in
/// `migrate::write_backup` while making it.
#[test]
fn w119_delete_by_handle_removes_the_object_and_not_the_name() {
    let d = scratch("w119");
    let path = d.join("partial-backup");

    // The object this process made is removed.
    let f = create_private(&path).unwrap();
    crate::win_private::delete_by_handle(&f).unwrap();
    assert!(path.exists(), "the deletion takes effect when the last handle closes");
    drop(f);
    assert!(!path.exists(), "and then the object is gone");

    // A SUBSTITUTED NAME IS NOT TOUCHED. The old code's `remove_file(path)`
    // after an error would have deleted this.
    let f = create_private(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, b"someone else's file").unwrap();
    let _ = crate::win_private::delete_by_handle(&f);
    drop(f);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"someone else's file",
        "a handle-bound deletion must not remove a different file that took the name"
    );
}

// ---------------------------------------------------------------------------
// CYCLE 14 — the Codex Cycle 13 re-review's Windows HOLDs
// ---------------------------------------------------------------------------

/// W120: a SID's extent is decided before anything dereferences it.
///
/// THE FINDING, IN ONE SENTENCE. `current_user` called `IsValidSid` -- which
/// READS the revision byte and the sub-authority count -- and only afterwards
/// checked that the pointer lay inside the token buffer. So the first read
/// through an out-of-buffer pointer had already happened by the time anything
/// looked at where the pointer pointed.
///
/// WHY THIS IS THE PREDICATE AND NOT `current_user`. No fixture can hand
/// `current_user` a malformed token: the buffer comes from
/// `GetTokenInformation`. Codex asked for short and out-of-buffer headers to be
/// covered, which is only possible against the arithmetic, so the arithmetic is
/// `win_private::sid_extent` and this drives it directly. W121 then checks that
/// the real path agrees with Windows.
#[test]
fn w120_a_sid_header_outside_the_buffer_is_refused_before_it_is_read() {
    use crate::win_private::sid_extent;

    // A well-formed SID: revision 1, 5 sub-authorities, authority 5.
    let mut buf = vec![0u8; 64];
    buf[0] = 1;
    buf[1] = 5;
    buf[7] = 5;
    const FIVE_SUB: usize = 8 + 5 * 4; // 28

    // EXACT FIT IS ACCEPTED. A bound that refused this would refuse every real
    // token, and the refusal would read as a security finding.
    assert_eq!(
        sid_extent(&buf[..FIVE_SUB], 0),
        Ok(FIVE_SUB),
        "a SID that exactly fills its buffer must be readable"
    );
    assert_eq!(sid_extent(&buf, 0), Ok(FIVE_SUB), "and so must a roomy one");
    // At a non-zero offset, which is where a token's `User.Sid` actually points.
    let mut off_buf = vec![0u8; 64];
    off_buf[16] = 1;
    off_buf[17] = 5;
    assert_eq!(
        sid_extent(&off_buf, 16),
        Ok(FIVE_SUB),
        "a SID partway into the buffer must be readable"
    );

    // THE HEADER DOES NOT FIT. Seven bytes left of a buffer cannot hold the
    // eight-byte fixed part, and this is the case `IsValidSid` would have read
    // past. The message must say so rather than being a bare error.
    for short in 0..8usize {
        let r = sid_extent(&buf[..short], 0);
        assert!(r.is_err(), "a {short}-byte buffer cannot hold a SID header");
        assert!(
            r.unwrap_err().contains("header"),
            "a refusal for a truncated header must say the header is the problem"
        );
    }
    // THE HEADER IS PAST THE END ENTIRELY.
    assert!(
        sid_extent(&buf, 64).is_err(),
        "an offset at the end of the buffer must be refused"
    );
    assert!(
        sid_extent(&buf, 64 - 7).is_err(),
        "an offset leaving seven bytes must be refused"
    );
    assert!(
        sid_extent(&buf, usize::MAX).is_err(),
        "an offset that would overflow an address must be refused, not wrapped"
    );

    // THE HEADER FITS BUT THE BODY DOES NOT. This is the second read: the
    // sub-authority array. A count of 5 needs 28 bytes and 20 are left.
    let r = sid_extent(&buf[..20], 0);
    assert!(r.is_err(), "5 sub-authorities do not fit in 20 bytes");
    let why = r.unwrap_err();
    assert!(
        why.contains("sub-authorities"),
        "the refusal must name what did not fit, got: {why}"
    );
    assert!(
        sid_extent(&buf[..FIVE_SUB - 1], 0).is_err(),
        "one byte short of the declared length must be refused"
    );

    // STRUCTURAL NONSENSE. A SID with no sub-authorities names no account, and
    // a count above SID_MAX_SUB_AUTHORITIES is not something Windows wrote.
    let mut zero = vec![0u8; 64];
    zero[0] = 1;
    assert!(
        sid_extent(&zero, 0).is_err(),
        "a SID declaring no sub-authorities must be refused"
    );
    let mut many = vec![0u8; 256];
    many[0] = 1;
    many[1] = 16;
    assert!(
        sid_extent(&many, 0).is_err(),
        "16 sub-authorities is above the documented maximum and must be refused \
         even though the bytes are there"
    );
    let mut max_ok = vec![0u8; 256];
    max_ok[0] = 1;
    max_ok[1] = 15;
    assert_eq!(
        sid_extent(&max_ok, 0),
        Ok(8 + 15 * 4),
        "CONTROL: exactly 15 sub-authorities is legal and must be accepted"
    );
}

/// W121: and the real token path agrees with Windows about its own SID.
///
/// THE CONTROL FOR W120. W120 drives arithmetic over synthetic bytes; if
/// `current_user` had been wired to it wrongly, W120 would still pass. This
/// checks the thing that actually runs: `current_user` now computes the extent
/// from the bytes and refuses unless `GetLengthSid` reports the same number, so
/// it succeeding at all means the two independent answers matched.
#[test]
fn w121_the_real_token_sid_extent_matches_windows_own_answer() {
    let user = crate::win_private::current_user()
        .expect("this process must be able to read its own token user SID");
    let shown = crate::win_private::user_sid_bytes(&user);
    // A real account SID: revision 1, and the length the header declares.
    assert!(shown.len() >= 8, "a SID is at least its 8-byte header");
    assert_eq!(shown[0], 1, "SID revision 1");
    assert_eq!(
        crate::win_private::sid_extent(shown, 0),
        Ok(shown.len()),
        "the bytes `current_user` returned must be exactly the SID its own \
         header declares -- and `current_user` only returns them when \
         GetLengthSid agreed with that number too"
    );
}

/// W122: a pre-existing object at the temporary name is removed through a
/// handle on it, and a directory or a link there is REFUSED rather than
/// followed.
///
/// THE OLD BEHAVIOUR, VERBATIM. `stage` began with
///
///     let _ = std::fs::remove_file(&tmp);
///
/// which resolved a path, deleted whatever it found, and threw the answer
/// away. This checks the three cases that line handled wrongly.
#[test]
fn w122_a_stale_temporary_file_is_cleared_by_handle_and_a_directory_there_is_refused() {
    let d = scratch("w122");
    let dest = d.join("wallet.vwlt");
    let tmp = crate::fs_atomic::temp_path(&dest);

    // 1. A STALE TEMP FROM A CRASH IS CLEARED, which is the one thing the old
    // unlink was there for, so the correction must not break it.
    std::fs::write(&tmp, b"left behind by a crash").unwrap();
    let staged = crate::fs_atomic::stage(&dest, b"the new wallet")
        .expect("a stale temporary file must not stop a write");
    staged.commit().expect("and the write must complete");
    assert_eq!(std::fs::read(&dest).unwrap(), b"the new wallet");
    assert!(!tmp.exists(), "the temporary file must be gone after a commit");

    // 2. A DIRECTORY AT THE TEMPORARY NAME IS REFUSED. `remove_file` cannot
    // remove a directory, so the old code discarded that failure and then
    // failed confusingly inside the create. The kernel refuses it now, because
    // the relative open carries FILE_NON_DIRECTORY_FILE.
    std::fs::remove_file(&dest).ok();
    std::fs::create_dir(&tmp).unwrap();
    let r = crate::fs_atomic::stage(&dest, b"must not be written");
    assert!(
        r.is_err(),
        "a directory at the temporary name must be refused"
    );
    assert!(
        tmp.is_dir(),
        "and the directory must still be there: a refusal that deleted it would be the \
         old behaviour wearing a new error message"
    );
    assert!(
        !dest.exists(),
        "nothing may be installed at the destination when staging refused"
    );
    drop(r);
    std::fs::remove_dir(&tmp).unwrap();

    // 3. A JUNCTION AT THE TEMPORARY NAME IS REFUSED, AND ITS TARGET IS LEFT
    // ALONE. This is the case that mattered: `remove_file` on a link removes
    // the link, and a *directory* junction there made the old code's behaviour
    // depend on what the link pointed at.
    let elsewhere = d.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let keep = elsewhere.join("someone-elses-file");
    std::fs::write(&keep, b"not mine to delete").unwrap();
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&tmp)
        .arg(&elsewhere)
        .output();
    if !matches!(made, Ok(ref o) if o.status.success()) {
        panic!("mklink /J could not create a junction, so this case establishes nothing");
    }
    let r = crate::fs_atomic::stage(&dest, b"must not be written");
    assert!(
        r.is_err(),
        "a junction at the temporary name must be refused, not followed"
    );
    assert_eq!(
        std::fs::read(&keep).unwrap(),
        b"not mine to delete",
        "and nothing inside the junction's target may be touched"
    );
    assert!(!dest.exists(), "and nothing may be installed");
}

/// W123: the install resolves against the DIRECTORY HANDLE, so replacing an
/// ancestor with a junction cannot redirect it.
///
/// THE NEGATIVE TWIN IS IN THIS TEST. It performs the same substitution twice:
/// once through `fs_atomic` (handle-bound, cycle 14) and once through
/// `std::fs::rename` on the same paths (the pathname install). The second one
/// is what cycle 13 shipped for the destination half, and it writes the wallet
/// into the decoy directory. Codex's finding was that the lease on the
/// immediate parent "does not establish that the destination path continues to
/// resolve to that directory"; this is that sentence, measured.
#[test]
fn w123_an_ancestor_replaced_by_a_junction_cannot_redirect_a_handle_bound_install() {
    let d = scratch("w123");
    // real/inner is where the wallet belongs; decoy/inner is where an attacker
    // would like it to go.
    let real = d.join("real");
    let decoy = d.join("decoy");
    std::fs::create_dir_all(real.join("inner")).unwrap();
    std::fs::create_dir_all(decoy.join("inner")).unwrap();
    // `outer` is the ancestor that gets swapped. It starts as a junction to
    // `real`, because a directory cannot be replaced by a junction while a
    // handle inside it is held -- and a participant's data directory behind a
    // junction is a supported setup, which is exactly why this is the shape
    // the finding is about.
    let outer = d.join("outer");
    let link = |from: &std::path::Path, to: &std::path::Path| {
        let out = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(from).arg(to).output();
        matches!(out, Ok(ref o) if o.status.success())
    };
    if !link(&outer, &real) {
        panic!("mklink /J is unavailable, so this test establishes nothing");
    }
    let dest = outer.join("inner").join("wallet.vwlt");

    // Stage through the junction, as a participant would.
    let staged = crate::fs_atomic::stage(&dest, b"the genuine wallet").unwrap();
    // NOW SWAP THE ANCESTOR. The junction is removed and recreated pointing at
    // the decoy, so `dest` still RESOLVES -- to a different directory.
    std::fs::remove_dir(&outer).expect("a junction is removed with remove_dir");
    if !link(&outer, &decoy) {
        panic!("the ancestor could not be repointed, so this test establishes nothing");
    }
    staged.commit().expect("the handle-bound install must still succeed");

    // THE WALLET IS WHERE IT WAS STAGED, not where the path now leads.
    assert_eq!(
        std::fs::read(real.join("inner").join("wallet.vwlt")).unwrap(),
        b"the genuine wallet",
        "the install must land in the directory the handle was opened on"
    );
    assert!(
        !decoy.join("inner").join("wallet.vwlt").exists(),
        "and NOTHING may appear in the directory the swapped ancestor points at"
    );

    // THE NEGATIVE TWIN: the same substitution, with a pathname rename.
    let src = decoy.join("inner").join("staged.tmp");
    std::fs::write(&src, b"a pathname install").unwrap();
    let through_the_path = outer.join("inner").join("by-name.vwlt");
    std::fs::rename(&src, &through_the_path).expect("a pathname rename follows the junction");
    assert_eq!(
        std::fs::read(decoy.join("inner").join("by-name.vwlt")).unwrap(),
        b"a pathname install",
        "CONTROL: a rename addressed by name lands wherever the swapped ancestor points, \
         which is the behaviour the handle-bound install replaces"
    );
    assert!(
        !real.join("inner").join("by-name.vwlt").exists(),
        "CONTROL: and not in the real directory at all"
    );
}

/// W124: a failed no-replace write removes the object it created, by handle.
#[test]
fn w124_a_failed_no_replace_write_removes_what_it_created_through_its_handle() {
    let d = scratch("w124");
    let dest = d.join("node.toml");
    // A no-replace commit refuses an existing name, which is the guarantee the
    // handle-relative creation had to keep.
    std::fs::write(&dest, b"already here").unwrap();
    let staged = crate::fs_atomic::stage(&dest, b"new configuration").unwrap();
    let e = staged
        .commit_no_replace()
        .expect_err("a no-replace commit must refuse an existing destination");
    assert_eq!(
        e.kind(),
        std::io::ErrorKind::AlreadyExists,
        "and it must say so as AlreadyExists, got: {e}"
    );
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        b"already here",
        "the existing file must be untouched"
    );

    // AND THE CONTROL: with nothing there, it installs and the temp is gone.
    let fresh = d.join("fresh.toml");
    let staged = crate::fs_atomic::stage(&fresh, b"new configuration").unwrap();
    staged.commit_no_replace().expect("a free name must be installable");
    assert_eq!(std::fs::read(&fresh).unwrap(), b"new configuration");
    assert!(
        !crate::fs_atomic::temp_path(&fresh).exists(),
        "the temporary file must not be left behind"
    );
}

// ---------------------------------------------------------------------------
// CYCLE 16: the same-directory rename, and why it cannot leave the directory.
//
// `win_nt::rename_in_own_dir` replaced `rename_in`, which took a destination
// directory and passed it as `RootDirectory`. Codex reproduced that form
// failing with `STATUS_INVALID_HANDLE` (Win32 error 6) on an independently
// built candidate -- in W116 and in a disposable `veltris-node init` that then
// created no wallet -- and measured a native control in which changing ONLY
// `RootDirectory` to null made the same three operations work.
//
// THESE TESTS DO NOT DEMONSTRATE THAT THE FAILURE IS FIXED. The failure does
// not occur on this host: W116 passed 400 consecutive times with the rooted
// form in cycle 15. What they demonstrate is the property the new form is
// supposed to have -- that the destination is the source's own directory and
// cannot be pointed anywhere else -- which is a claim that can be tested here
// and must not be left as prose.
// ---------------------------------------------------------------------------

/// Open an existing file in `dir` with the access a rename needs.
#[cfg(test)]
fn open_for_rename(dir: &File, leaf: &str) -> File {
    crate::win_nt::open_in(
        dir,
        std::ffi::OsStr::new(leaf),
        crate::win_nt::Open::ExistingForDelete,
    )
    .unwrap_or_else(|e| panic!("{leaf} must be openable for rename: {e}"))
}

#[test]
fn w125_a_rename_that_is_not_a_single_name_is_refused_so_it_cannot_leave_the_directory() {
    let d = scratch("w125");
    std::fs::write(d.join("src.bin"), b"payload").unwrap();
    let elsewhere = d.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let dir = crate::win_nt::open_dir(&d).unwrap();

    // Every one of these is a way of saying "somewhere else", and every one
    // must be refused BEFORE the kernel is asked, because the only input this
    // rename takes is the name.
    let refused = [
        "elsewhere\\taken.bin",       // a separator
        "elsewhere/taken.bin",        // the other separator
        "..\\taken.bin",              // up and out
        "..",                         // the parent itself
        ".",                          // the directory itself
        "C:\\Windows\\Temp\\taken.bin", // an absolute path
        "\\\\?\\C:\\taken.bin",       // an absolute path, native spelling
        "\\\\server\\share\\taken",   // a UNC path
        "src.bin:hidden",             // an alternate data stream
        "src.bin::$DATA",             // the same file by another name
        "taken*.bin",                 // a wildcard, not a name
        "taken.bin ",                 // a trailing space Win32 would strip
        "taken.bin.",                 // a trailing dot Win32 would strip
    ];
    for name in refused {
        let f = open_for_rename(&dir, "src.bin");
        let e = crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new(name), true)
            .expect_err(&format!("{name:?} must be refused as a destination"));
        drop(f);
        // AND NOTHING MOVED. A refusal that still renamed would be worse than
        // no refusal at all, so the source is checked after every one.
        assert!(
            d.join("src.bin").exists(),
            "{name:?} was refused ({e}) but the source is gone"
        );
        assert_eq!(
            std::fs::read(d.join("src.bin")).unwrap(),
            b"payload",
            "{name:?} was refused ({e}) but the source changed"
        );
    }
    // AND THE CONTROL: a plain name in the same directory is accepted, so the
    // refusals above are about the names and not about the mechanism.
    let f = open_for_rename(&dir, "src.bin");
    crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new("taken.bin"), false)
        .expect("an ordinary single name must be accepted");
    drop(f);
    assert_eq!(std::fs::read(d.join("taken.bin")).unwrap(), b"payload");
    assert!(!d.join("src.bin").exists(), "the source name is consumed");
}

#[test]
fn w126_the_rename_lands_in_the_source_files_own_directory_and_nowhere_else() {
    // THE DESTINATION DIRECTORY IS NOT AN ARGUMENT. This is the whole security
    // argument for the cycle-16 form, so it is measured rather than asserted:
    // the file is renamed with a bare leaf while TWO other directories are
    // plausible places for a bare leaf to land -- a sibling that also exists,
    // and this process's current working directory -- and it must land in
    // neither.
    let d = scratch("w126");
    let home = d.join("home");
    let decoy = d.join("decoy");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&decoy).unwrap();
    std::fs::write(home.join("src.bin"), b"payload").unwrap();

    let home_dir = crate::win_nt::open_dir(&home).unwrap();
    // A handle on the decoy is held open for the whole rename. Under the old
    // signature this is exactly the handle that would have been passed as
    // `RootDirectory`, and the file would have landed in the decoy.
    let _decoy_dir = crate::win_nt::open_dir(&decoy).unwrap();

    let f = open_for_rename(&home_dir, "src.bin");
    crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new("landed.bin"), false).unwrap();
    drop(f);

    assert_eq!(
        std::fs::read(home.join("landed.bin")).unwrap(),
        b"payload",
        "it must land in the directory the source file was opened through"
    );
    assert!(
        !decoy.join("landed.bin").exists(),
        "it must NOT land in another directory held open at the same time"
    );
    assert!(
        !std::path::Path::new("landed.bin").exists(),
        "and it must not be resolved against this process's working directory"
    );
}

#[test]
fn w127_the_no_replace_rename_refuses_a_taken_name_and_keeps_what_is_there() {
    // DIRECTIVE CASES 2 AND 3, at the native call. `commit_no_replace` does
    // not reach `rename_in_own_dir` on Windows -- it writes at the destination
    // with an exclusive create -- so W124 does not cover `replace_existing
    // false`. Codex measured both of these in its control and this is the
    // same pair against the shipped code path.
    let d = scratch("w127");
    std::fs::write(d.join("src.bin"), b"payload").unwrap();
    std::fs::write(d.join("taken.bin"), b"already here").unwrap();
    let dir = crate::win_nt::open_dir(&d).unwrap();

    // 2. No-replace with an existing destination: refused, old bytes kept.
    let f = open_for_rename(&dir, "src.bin");
    let e = crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new("taken.bin"), false)
        .expect_err("a no-replace rename must refuse a name that is taken");
    drop(f);
    assert_eq!(
        e.kind(),
        std::io::ErrorKind::AlreadyExists,
        "and it must say so as AlreadyExists, got: {e}"
    );
    assert_eq!(
        std::fs::read(d.join("taken.bin")).unwrap(),
        b"already here",
        "the existing destination must be untouched"
    );
    assert_eq!(
        std::fs::read(d.join("src.bin")).unwrap(),
        b"payload",
        "and so must the source"
    );
    // THE RAW STATUS SURVIVES. `0xC0000035` is STATUS_OBJECT_NAME_COLLISION;
    // the diagnostics cycle 15 added are what made cycle 16's correction
    // possible and they must not have been lost in making it.
    let text = e.to_string();
    assert!(
        text.contains("0xc0000035"),
        "the NT status must still be in the message, got: {text}"
    );
    assert!(
        text.contains("root directory NULL"),
        "and the message must record the form that was used, got: {text}"
    );

    // 3. No-replace with an absent destination: it installs.
    let f = open_for_rename(&dir, "src.bin");
    crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new("free.bin"), false)
        .expect("a free name must be installable");
    drop(f);
    assert_eq!(std::fs::read(d.join("free.bin")).unwrap(), b"payload");
    assert!(!d.join("src.bin").exists(), "the source name is consumed");
}

#[test]
fn w128_the_negative_twin_only_the_name_check_stops_a_rename_leaving_the_directory() {
    // THIS IS WHY W125 MATTERS, AND IT IS NOT WHAT WAS FIRST ASSUMED.
    //
    // This is the same native call with `one_component` taken out of the way,
    // so it answers the only question that decides what the validation is
    // worth: with `RootDirectory` null, which names does the KERNEL refuse by
    // itself? MEASURED on this host, three spellings of "somewhere else":
    //
    //   subdirectory-relative   (elsewhere, separator, taken.bin)
    //       REFUSED, NT status 0xC0000033
    //   DOS absolute            (C:, separator, ... , taken.bin)
    //       REFUSED, NT status 0xC0000033
    //   NT object namespace     (separator, two question marks, separator, C:, ...)
    //       **ACCEPTED** -- the file leaves the directory entirely
    //
    // 0xC0000033 is STATUS_OBJECT_NAME_INVALID. The third spelling SUCCEEDS
    // and installs the file in an unrelated directory, so a null
    // `RootDirectory` does NOT by itself confine the rename to the source
    // file's own directory: it refuses two spellings and obeys the third.
    //
    // THE NAME CHECK IS THEREFORE THE GUARD, not a second opinion on one.
    // This test exists so that nobody reads the confinement argument on
    // `rename_in_own_dir` as something the kernel enforces.
    let sep = std::path::MAIN_SEPARATOR;
    // NEVER A LITERAL SEPARATOR: a collapsed escape already changed the name
    // under test in this file once, and the test passed while measuring a
    // name with a TAB in it instead of a backslash.
    let bs = char::from(92u8);
    let d = scratch("w128");
    let home = d.join("home");
    std::fs::create_dir_all(home.join("elsewhere")).unwrap();
    let other = d.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let dir = crate::win_nt::open_dir(&home).unwrap();

    let relative = format!("elsewhere{sep}taken.bin");
    let dos = other.join("taken.bin").display().to_string();
    let nt = format!("{bs}??{bs}{}{bs}taken2.bin", other.display());
    for name in [&relative, &dos, &nt] {
        assert!(
            name.contains(bs),
            "the name under test must really contain a separator: {name:?}"
        );
    }

    // (a) subdirectory-relative: the kernel refuses it.
    std::fs::write(home.join("a.bin"), b"payload").unwrap();
    let f = open_for_rename(&dir, "a.bin");
    let e = crate::win_nt::rename_in_own_dir_unvalidated(&f, std::ffi::OsStr::new(&relative), true)
        .expect_err("the kernel refuses a subdirectory-relative name with a null root");
    drop(f);
    assert!(
        e.to_string().contains("0xc0000033"),
        "expected STATUS_OBJECT_NAME_INVALID, got: {e}"
    );
    assert!(!home.join("elsewhere").join("taken.bin").exists());

    // (b) a DOS absolute path: refused too, because it is not a path in the
    // NT object namespace.
    std::fs::write(home.join("b.bin"), b"payload").unwrap();
    let f = open_for_rename(&dir, "b.bin");
    let e = crate::win_nt::rename_in_own_dir_unvalidated(&f, std::ffi::OsStr::new(&dos), true)
        .expect_err("the kernel refuses a DOS absolute path with a null root");
    drop(f);
    assert!(
        e.to_string().contains("0xc0000033"),
        "expected STATUS_OBJECT_NAME_INVALID, got: {e}"
    );
    assert!(!other.join("taken.bin").exists());

    // (c) AND THE ONE THAT WORKS. If this ever starts failing, the
    // confinement claim becomes too WEAK rather than too strong -- the safe
    // direction -- but it must be RE-MEASURED and not assumed, because the
    // whole argument for the name check rests on this line.
    std::fs::write(home.join("c.bin"), b"payload").unwrap();
    let f = open_for_rename(&dir, "c.bin");
    crate::win_nt::rename_in_own_dir_unvalidated(&f, std::ffi::OsStr::new(&nt), true)
        .expect("an NT-namespace absolute path IS accepted with a null root");
    drop(f);
    assert_eq!(
        std::fs::read(other.join("taken2.bin")).unwrap(),
        b"payload",
        "the file moved to an unrelated directory, so the name check is the guard"
    );
    assert!(!home.join("c.bin").exists());

    // AND THE VALIDATED ENTRY POINT REFUSES ALL THREE, which is the point.
    for name in [&relative, &dos, &nt] {
        std::fs::write(home.join("v.bin"), b"payload").unwrap();
        let f = open_for_rename(&dir, "v.bin");
        let e = crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new(name), true)
            .unwrap_err();
        drop(f);
        assert!(
            home.join("v.bin").exists(),
            "{name:?} was refused ({e}) but the source is gone"
        );
        std::fs::remove_file(home.join("v.bin")).unwrap();
    }
}

#[test]
fn w129_no_cfg_test_code_reaches_the_shipped_binary() {
    // CYCLE 12'S LESSON, APPLIED TO THIS CYCLE'S OWN TEST HATCH. The
    // experimental admission ingress was reachable in the SHIPPED client
    // because it was gated on a Cargo FEATURE that the release was in fact
    // built with. `win_nt::rename_in_own_dir_unvalidated` -- which skips
    // `one_component`, the guard W128 shows is load-bearing -- is gated on
    // `cfg(test)` instead. That is a different kind of gate, but "a different
    // kind of gate" is an argument, and last time the argument was wrong.
    //
    // THE FIRST VERSION OF THIS TEST WAS USELESS AND SAID NOTHING. It looked
    // for the FUNCTION NAME in the release binary and found zero -- but a
    // release build emits no Rust function names at all, so zero was what it
    // would have reported whether or not the function was compiled in. The
    // needle is now a STRING LITERAL that exists only in test code, and the
    // method is checked against a positive control before its absence is
    // believed: four times in this project a 100% negative has been the
    // instrument failing rather than the thing being absent.
    const MARKER: &str = "w129-marker-this-literal-exists-only-in-cfg-test-code";

    // THE CONTROL FIRST. If the marker is not in the executable running this
    // test, the search cannot find it anywhere and every absence below is
    // meaningless.
    let me = std::env::current_exe().expect("the test executable must be locatable");
    let my_bytes = std::fs::read(&me).expect("the test executable must be readable");
    let found_in_me = my_bytes
        .windows(MARKER.len())
        .any(|w| w == MARKER.as_bytes());
    assert!(
        found_in_me,
        "CONTROL FAILED: {} does not contain the marker, so this search \
         cannot establish anything about any other binary",
        me.display()
    );

    // NOW THE MEASUREMENT. A build that is not present is SKIPPED, never
    // passed: an absent file must not read as an absent symbol.
    let mut checked: Vec<String> = Vec::new();
    for rel in [
        ".build16/release/veltris-node.exe",
        "target/release/veltris-node.exe",
    ] {
        let p = std::path::Path::new(rel);
        let Ok(bytes) = std::fs::read(p) else { continue };
        let found = bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes());
        assert!(
            !found,
            "{} contains a cfg(test) marker, so test-only code -- including \
             the rename that skips name validation -- reached a shipped binary",
            p.display()
        );
        checked.push(format!("{} ({} bytes)", p.display(), bytes.len()));
    }
    if checked.is_empty() {
        eprintln!(
            "w129: no veltris-node executable was present beside this build, so \
             this RUN ESTABLISHES NOTHING about the shipped binary. The release \
             check recorded in the acceptance evidence is the one that counts."
        );
    } else {
        eprintln!("w129: marker absent from {}", checked.join(", "));
    }
}

/// W130: the handle-bound listing returns exactly what the directory holds,
/// and `.` and `..` are not in it.
///
/// THE BASELINE. Everything below it is about the listing being bound to the
/// handle; this one is about the listing being CORRECT, because a reader that
/// is correctly bound to the wrong answer is no use. The control is
/// `fs::read_dir` on the same directory at the same moment -- the call this
/// replaces -- so a disagreement is a defect in the new reader and not an
/// opinion about what the directory ought to contain.
#[test]
fn w130_the_handle_bound_listing_matches_the_directory_and_omits_dot_entries() {
    let d = scratch("w130");
    let q = d.join("send.v2");
    std::fs::create_dir_all(&q).unwrap();
    for n in ["req-0001.json", "req-0002.json", "res-0001.json", "journal.log"] {
        std::fs::write(q.join(n), b"x").unwrap();
    }
    std::fs::create_dir(q.join("quarantine")).unwrap();

    let handle = crate::win_nt::open_dir(&q).expect("the queue must open");
    let mut through_handle: Vec<String> = crate::win_nt::entries_in(&handle)
        .expect("the queue must list through its own handle")
        .into_iter()
        .map(|e| e.name.to_string_lossy().into_owned())
        .collect();
    through_handle.sort();

    let mut by_name: Vec<String> = std::fs::read_dir(&q)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    by_name.sort();

    // NOT VACUOUS. An empty listing would satisfy "matches" against an empty
    // control if the control were also broken, so the count is asserted
    // against the five objects this test created.
    assert_eq!(
        through_handle.len(),
        5,
        "five objects were created, so five must come back: {through_handle:?}"
    );
    assert_eq!(
        through_handle, by_name,
        "the handle-bound listing must agree with the pathname listing it replaces"
    );
    assert!(
        !through_handle.iter().any(|n| n == "." || n == ".."),
        "the kernel returns `.` and `..` as ordinary records and they must be dropped: \
         {through_handle:?}"
    );
}

/// W131: a queue larger than one buffer is returned WHOLE.
///
/// WHY THIS IS THE TEST THAT MATTERS MOST HERE. `NtQueryDirectoryFile` fills
/// the buffer it is given and then stops; it does not report that it stopped
/// early, it simply returns fewer records and expects to be called again. A
/// reader that calls it ONCE is correct on every small directory and silently
/// drops entries on a busy one -- which, for a send queue, means losing
/// transactions under exactly the load that produces them. `fs::read_dir` has
/// no such failure mode, so replacing it with a single-call reader would be a
/// regression no small-queue test could see.
///
/// 800 entries with 100-character names is about four 64 KiB buffers, so the
/// loop is exercised and not merely present.
#[test]
fn w131_a_queue_larger_than_one_buffer_is_listed_completely() {
    let d = scratch("w131");
    let q = d.join("send.v2");
    std::fs::create_dir_all(&q).unwrap();
    const COUNT: usize = 800;
    let pad = "p".repeat(90);
    for i in 0..COUNT {
        std::fs::write(q.join(format!("{i:05}-{pad}")), b"x").unwrap();
    }

    let handle = crate::win_nt::open_dir(&q).expect("the queue must open");
    let entries = crate::win_nt::entries_in(&handle).expect("a large queue must list");

    // THE CONTROL IS THE BUFFER ARITHMETIC, not a round number. Each record is
    // 64 bytes of fixed fields plus 200 bytes of name, so one 64 KiB buffer
    // holds at most 248 of them. If this directory fitted in a single buffer
    // the test would pass without ever exercising the loop, so that is
    // asserted rather than assumed.
    let per_buffer = 65536 / (64 + 2 * (5 + 1 + 90));
    assert!(
        COUNT > per_buffer * 2,
        "the fixture must span at least three buffers to exercise the loop, but one \
         buffer holds about {per_buffer} of these records"
    );
    assert_eq!(
        entries.len(),
        COUNT,
        "every entry must come back across every buffer, not just the first bufferful"
    );
    let mut names: Vec<String> = entries
        .into_iter()
        .map(|e| e.name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(
        names.len(),
        COUNT,
        "and they must be distinct: a restarted scan would repeat the first bufferful"
    );
}

/// W132: an ancestor replaced by a junction cannot redirect a handle-bound
/// listing -- and DOES redirect the pathname listing it replaces.
///
/// THIS IS THE FINDING, MEASURED. Codex Cycle 16: "`process_send_requests`
/// holds a checked directory handle, but enumeration, journal operations,
/// publication, and cleanup still use paths or reopen the directory by path."
/// Holding the handle is not the same as USING it. The handle is a lease on
/// the queue directory, so that directory cannot be renamed or deleted under
/// it -- but nothing stops an ANCESTOR being swapped, after which the queue's
/// PATH names a different directory entirely. The consumer would then verify
/// one directory and read another's contents.
///
/// The negative twin is in the same test, on the same two directories at the
/// same moment, so the difference cannot be put down to the fixture.
#[test]
fn w132_a_swapped_ancestor_cannot_redirect_a_handle_bound_listing() {
    let d = scratch("w132");
    let real = d.join("real");
    let decoy = d.join("decoy");
    std::fs::create_dir_all(real.join("send.v2")).unwrap();
    std::fs::create_dir_all(decoy.join("send.v2")).unwrap();
    std::fs::write(real.join("send.v2").join("genuine-request.json"), b"mine").unwrap();
    std::fs::write(decoy.join("send.v2").join("injected-request.json"), b"theirs").unwrap();

    let outer = d.join("outer");
    let link = |from: &std::path::Path, to: &std::path::Path| {
        let out = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(from).arg(to).output();
        matches!(out, Ok(ref o) if o.status.success())
    };
    if !link(&outer, &real) {
        panic!("mklink /J is unavailable, so this test establishes nothing");
    }
    let queue_path = outer.join("send.v2");

    // The consumer opens and verifies the queue, as it does today.
    let handle = crate::win_nt::open_dir(&queue_path).expect("the queue must open");

    // NOW SWAP THE ANCESTOR. The path still resolves -- to someone else's
    // directory.
    std::fs::remove_dir(&outer).expect("a junction is removed with remove_dir");
    if !link(&outer, &decoy) {
        panic!("the ancestor could not be repointed, so this test establishes nothing");
    }

    let through_handle: Vec<String> = crate::win_nt::entries_in(&handle)
        .expect("the verified queue must still list")
        .into_iter()
        .map(|e| e.name.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        through_handle,
        vec!["genuine-request.json".to_string()],
        "the listing must come from the directory the handle was verified on, not from \
         wherever its name now leads"
    );

    // THE NEGATIVE TWIN: the same directory, enumerated by name.
    let by_name: Vec<String> = std::fs::read_dir(&queue_path)
        .expect("the pathname listing still resolves")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        by_name,
        vec!["injected-request.json".to_string()],
        "CONTROL: `fs::read_dir` on the same path reads the SWAPPED directory, which is \
         the behaviour the handle-bound listing replaces. If this ever stops holding, the \
         positive assertion above is no longer evidence of anything."
    );
}

/// W133: what an entry IS comes out of the record the kernel already filled
/// in, so no second look by name can disagree with it.
///
/// `ids_of_kind` sorted by modification time by calling `symlink_metadata` on
/// every entry's PATH -- one more name resolution per entry, each one another
/// moment at which the name could mean something else. The attributes and the
/// write time are in the record the listing already returned.
#[test]
fn w133_an_entrys_kind_and_write_time_come_from_the_listing_itself() {
    let d = scratch("w133");
    let q = d.join("send.v2");
    std::fs::create_dir_all(&q).unwrap();
    std::fs::write(q.join("req.json"), b"x").unwrap();
    std::fs::create_dir(q.join("sub")).unwrap();

    let handle = crate::win_nt::open_dir(&q).expect("the queue must open");
    let entries = crate::win_nt::entries_in(&handle).expect("the queue must list");
    assert_eq!(entries.len(), 2, "one file and one directory were created");

    let file = entries.iter().find(|e| e.name == "req.json").expect("the file must be listed");
    let dir = entries.iter().find(|e| e.name == "sub").expect("the subdirectory must be listed");
    assert!(
        file.is_regular_file(),
        "a plain file must classify as one from its own record"
    );
    assert!(
        !dir.is_regular_file(),
        "a directory must NOT, or a consumer would try to read it as a request"
    );
    assert!(
        file.last_write > 0,
        "the ordering key must come back with the entry; it is what replaces a \
         per-entry `symlink_metadata` by path"
    );
}

/// W134: WHAT A DELETE-PENDING STAGED FILE CAN AND CANNOT DO.
///
/// WHY THIS IS A MEASUREMENT AND NOT A CHANGE (cycle 17, Codex Cycle 16:
/// "`fs_atomic.rs::commit_keeping_handle` now attempts handle-based cleanup
/// on flush failure, but a crash can leave a protected temporary containing
/// plaintext").
///
/// Cleanup code cannot run after a crash. The only mechanism that can is the
/// kernel's own: mark the staged temporary for deletion when it is created,
/// and the system removes it when the dying process's handles close. The mark
/// is cleared immediately before the install.
///
/// WHETHER THAT IS USABLE DEPENDS ON FACTS ABOUT THIS PLATFORM THAT ARGUMENT
/// CANNOT SETTLE: whether a delete-pending file can still be written, whether
/// its name can still be opened (`Staged::install` re-opens the temporary by
/// name to confirm its identity), and whether the mark can be cleared and the
/// file then renamed into place. Each is asserted here against what the
/// kernel actually does, so a later change to that behaviour is a test
/// failure rather than a silent loss of a wallet.
#[test]
fn w134_a_delete_pending_staged_file_can_be_kept_and_then_installed() {
    let d = scratch("w134");
    let handle = crate::win_nt::open_dir(&d).unwrap();
    let leaf = std::ffi::OsStr::new("staged.tmp");
    let mut f = crate::win_private::create_private_in(&handle, leaf).unwrap();

    // MARKED FOR DELETION AT BIRTH.
    crate::win_private::delete_by_handle(&f).expect("a fresh temporary must be markable");

    // CAN IT STILL BE WRITTEN? If not, the whole approach is unusable: the
    // bytes have to go in after the mark, because marking has to happen at
    // creation for the crash window to be closed.
    let writable = f.write_all(b"plaintext key material").and_then(|()| f.sync_all());
    assert!(
        writable.is_ok(),
        "a delete-pending file must still accept writes, or a staged temporary cannot be \
         protected this way: {writable:?}"
    );

    // CAN ITS NAME STILL BE OPENED? `Staged::install` opens the temporary by
    // name to confirm the object at that name is the object it created.
    let by_name = crate::win_nt::open_in(&handle, leaf, crate::win_nt::Open::ExistingRead);
    let name_openable = by_name.is_ok();
    drop(by_name);

    // CAN THE MARK BE CLEARED, AND THE FILE THEN INSTALLED?
    crate::win_private::keep_by_handle(&f).expect("the mark must be clearable");
    crate::win_nt::rename_in_own_dir(&f, std::ffi::OsStr::new("installed.bin"), false)
        .expect("a kept file must still install");
    drop(f);
    assert_eq!(
        std::fs::read(d.join("installed.bin")).unwrap(),
        b"plaintext key material",
        "and the installed object must carry the bytes that were written while it was \
         delete-pending"
    );

    // THE CONTROL: a file left marked really does go when its handle closes.
    // Without this, "the mark was cleared" could be true of a mark that never
    // did anything.
    let mut g = crate::win_private::create_private_in(&handle, std::ffi::OsStr::new("doomed.tmp"))
        .unwrap();
    g.write_all(b"should not survive").unwrap();
    crate::win_private::delete_by_handle(&g).unwrap();
    drop(g);
    assert!(
        !d.join("doomed.tmp").exists(),
        "CONTROL: a file still marked for deletion must be gone once its last handle \
         closes -- that is the whole mechanism, and if it does not hold, clearing the \
         mark proves nothing"
    );

    eprintln!(
        "w134: delete-pending temporary is writable; its NAME is {} while pending",
        if name_openable { "OPENABLE" } else { "NOT openable" }
    );
    let _ = std::fs::remove_dir_all(d);
}

/// W135: A VOLATILE STAGE LEAVES NOTHING WHEN THE PROCESS STOPS -- AND AN
/// ORDINARY ONE DOES, WHICH IS THE TWIN.
///
/// WHAT IS BEING SIMULATED, exactly. When a process dies -- a panic that
/// unwinds past the cleanup, `TerminateProcess`, an `abort`, the user closing
/// the console -- the only thing that happens on its behalf is that the kernel
/// closes its handles. No `Drop` is guaranteed to run; `Staged` has none
/// anyway. So DROPPING A `Staged` WITHOUT COMMITTING OR ABANDONING IT is not
/// an approximation of a crash: it is the same event, closing the same
/// handles, minus the process exiting around it.
///
/// The twin is in this test, in the same directory, at the same moment: the
/// ordinary `stage` is still there afterwards. Without it, "the volatile temp
/// is gone" could be true because the temporary never existed, because the
/// name was wrong, or because something else swept the directory -- which is
/// how a 100% result has turned out to be an instrument fault seven times in
/// this project.
#[test]
fn w135_a_volatile_stage_cannot_outlive_the_process_and_an_ordinary_one_can() {
    let d = scratch("w135");

    // THE TWIN FIRST, so a failure here is read as "the instrument is broken"
    // rather than as "the fix does not work".
    let plain_dest = d.join("ordinary.bin");
    let plain = stage(&plain_dest, b"ordinary bytes").unwrap();
    let plain_tmp = plain.temp().to_path_buf();
    assert!(
        !plain.is_volatile(),
        "`stage` must not claim a property it did not ask for"
    );
    assert!(
        plain_tmp.exists(),
        "CONTROL: the ordinary staged temporary must be on disk before anything is dropped"
    );
    drop(plain);
    assert!(
        plain_tmp.exists(),
        "TWIN: an ordinary stage's temporary SURVIVES its handles closing -- which is \
         precisely the defect being fixed, and if this does not hold the other half of \
         this test is measuring nothing"
    );
    std::fs::remove_file(&plain_tmp).unwrap();

    // AND NOW THE SUBJECT.
    let dest = d.join("volatile.bin");
    let staged = stage_volatile(&dest, b"plaintext key material").unwrap();
    let tmp = staged.temp().to_path_buf();
    assert!(
        staged.is_volatile(),
        "on Windows `stage_volatile` must really have marked it; a `false` here would \
         mean the mark silently did not happen and every assertion below is vacuous"
    );
    // The bytes went in AFTER the mark; that they are readable through the
    // handle is what makes the mark usable at all.
    let mut back = Vec::new();
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut h = staged.file_handle().try_clone().unwrap();
        h.seek(SeekFrom::Start(0)).unwrap();
        h.read_to_end(&mut back).unwrap();
    }
    assert_eq!(
        back, b"plaintext key material",
        "a delete-pending staged file must still hold what was written to it"
    );

    drop(staged);
    assert!(
        !tmp.exists(),
        "THE FINDING: a volatile temporary must be GONE once its handles close, with no \
         cleanup code having run -- that is the only form of cleanup a crashed process \
         gets"
    );
    assert!(
        !dest.exists(),
        "and nothing must have been installed: this stage was never committed"
    );

    eprintln!(
        "w135: ordinary stage survives handle close; volatile stage does not. \
         Both measured in {}",
        d.display()
    );
}

/// W136: AND A VOLATILE STAGE THAT IS COMMITTED PRODUCES A FILE THAT STAYS.
///
/// The hazard the mark creates is the mirror of the one it removes: a file
/// installed with the mark still set is deleted the moment the last handle on
/// it closes, so the wallet would vanish as soon as the store finished with
/// it. `Staged::settle` clears the mark one syscall before the rename, and
/// this is the assertion that it really does -- through
/// `commit_keeping_handle`, which is the path the wallet store takes, and with
/// the returned handle DROPPED before the file is looked for, because that is
/// the moment a still-marked file would disappear.
#[test]
fn w136_a_committed_volatile_stage_survives_its_handle_closing() {
    let d = scratch("w136");
    let dest = d.join("wallet.vwlt");
    let staged = stage_volatile(&dest, b"the installed wallet").unwrap();
    assert!(staged.is_volatile(), "it must be marked before the commit");

    let installed = staged.commit_keeping_handle().expect(
        "a volatile stage must be installable -- `settle` clears the mark first, and \
         without that `same_object`'s open of a delete-pending NAME is refused",
    );
    assert!(
        dest.exists(),
        "the destination must exist while the handle is still open"
    );
    drop(installed);
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        b"the installed wallet",
        "AND IT MUST STILL BE THERE WITH THE LAST HANDLE CLOSED. A file installed with \
         the delete-on-close mark still set would be gone by now"
    );

    eprintln!("w136: committed volatile stage survives at {}", dest.display());
}

/// W137: WITHIN ONE WINDOWS ACCOUNT THERE IS NO PROCESS BOUNDARY -- MEASURED.
///
/// WHY A TEST AND NOT A SENTENCE (cycle 17, Priority 4: "Keep two threat
/// models separate: A. Other Windows accounts. B. Other processes operating
/// under the same Windows account. Do not describe file ownership as proof of
/// process identity").
///
/// Every same-account IPC design this project might reach for -- a shared
/// secret in a protected file, a named pipe with an owner check, a
/// handshake, a capability token -- rests on one assumption: that a hostile
/// process running as the participant cannot simply take what the node has.
/// On Windows that assumption is FALSE BY DEFAULT, because a process's
/// default security descriptor grants its owner full access to it. The design
/// note `CYCLE-17-SAME-ACCOUNT-TRUST.md` turns on this fact, so the fact is
/// measured here rather than cited.
///
/// `PROCESS_ALL_ACCESS` includes `PROCESS_VM_READ`, `PROCESS_VM_WRITE` and
/// `PROCESS_CREATE_THREAD`: a handle with it can read the node's memory, write
/// to it, and run code inside it. No secret the node holds survives that, and
/// no authentication built on one means anything.
///
/// THE CONTROL IS A PROCESS THIS ACCOUNT MAY NOT OPEN. Without it, a success
/// here could mean `OpenProcess` hands out handles to anyone -- a 100% result
/// has been an instrument fault seven times in this project.
#[test]
fn w137_a_same_account_process_can_be_opened_for_full_access() {
    // THE REAL BINDINGS, NOT A LOCAL `extern` BLOCK. This crate already
    // declares `CloseHandle` twice with two different handle types; a third
    // declaration is one more chance for the signatures to disagree.
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_ALL_ACCESS};
    /// The System process. Owned by the kernel, not by this account.
    const SYSTEM_PID: u32 = 4;

    // A SIBLING, started by this account, doing nothing of interest.
    let mut child = Command::new("cmd")
        .args(["/c", "ping", "-n", "20", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("a child process is needed to have something to open");
    let pid = child.id();

    // SAFETY: a pid of a live process; the handle is closed below.
    let h = unsafe { OpenProcess(PROCESS_ALL_ACCESS, 0, pid) };
    let opened = !h.is_null();
    let why = if opened { 0 } else { unsafe { GetLastError() } };
    if opened {
        unsafe { CloseHandle(h) };
    }
    let _ = &why;

    // THE CONTROL, before the child is reaped so both are measured in the
    // same moment.
    // SAFETY: a constant pid; the handle, if any, is closed below.
    let sys = unsafe { OpenProcess(PROCESS_ALL_ACCESS, 0, SYSTEM_PID) };
    let system_opened = !sys.is_null();
    if system_opened {
        unsafe { CloseHandle(sys) };
    }

    let _ = child.kill();
    let _ = child.wait();

    assert!(
        !system_opened,
        "CONTROL: this account must NOT be able to open the System process for full \
         access. If it can, `OpenProcess` is not enforcing anything here and the \
         assertion below measures nothing"
    );
    assert!(
        opened,
        "THE POINT OF PRIORITY 4: a process started by this account must be openable \
         by this account with PROCESS_ALL_ACCESS -- read its memory, write its memory, \
         create a thread in it. It was not (error {why}), which would be a surprising \
         result worth investigating before any same-account design is written"
    );

    eprintln!(
        "w137: same-account pid {pid} opened with PROCESS_ALL_ACCESS; System pid 4 refused. \
         A same-account process is not a security boundary."
    );
}

/// W138: THE DIRECTORY-RECORD PARSER REFUSES MALFORMED INPUT.
///
/// The cycle-17 review's parser finding, at the boundary. Until cycle 18 the
/// decoding lived inside `entries_in`'s enumeration loop, so reaching it
/// required owning a real directory handle AND persuading the kernel to
/// produce a malformed record -- which is to say there was no way to test it.
/// `decode_dir_records` was split out for exactly this.
///
/// Every case below is a buffer the kernel should never produce. The point is
/// what happens if one ever does: a refusal, not a plausible-looking name or
/// a walk into whatever the buffer held before.
#[cfg(windows)]
#[test]
fn w138_the_directory_record_parser_refuses_malformed_records() {
    use crate::win_nt::{decode_dir_records, DirEntry};

    /// One well-formed record. `next` 0 means "last".
    fn record(name: &str, next: u32) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let name_bytes: Vec<u8> = units.iter().flat_map(|u| u.to_ne_bytes()).collect();
        // The fixed header is `DIR_NAME` bytes; build it from the offsets the
        // production code uses so the test cannot drift from the struct.
        let mut r = vec![0u8; crate::win_nt::DIR_NAME + name_bytes.len()];
        r[crate::win_nt::DIR_NEXT..crate::win_nt::DIR_NEXT + 4]
            .copy_from_slice(&next.to_ne_bytes());
        r[crate::win_nt::DIR_NAMELEN..crate::win_nt::DIR_NAMELEN + 4]
            .copy_from_slice(&(name_bytes.len() as u32).to_ne_bytes());
        r[crate::win_nt::DIR_NAME..].copy_from_slice(&name_bytes);
        r
    }

    let decode = |b: &[u8]| -> std::io::Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        decode_dir_records(b, &mut out)?;
        Ok(out)
    };

    // ---- THE POSITIVE CONTROL, FIRST -----------------------------------
    // If a well-formed buffer did not decode, every refusal below would be
    // the parser refusing everything, which proves nothing at all.
    let a = record("wallet.vwlt", 0);
    let got = decode(&a).expect("a well-formed single record must decode");
    assert_eq!(got.len(), 1, "one record in, one entry out");
    assert_eq!(got[0].name, std::ffi::OsString::from("wallet.vwlt"));

    // Two chained records, so the `next` path is exercised by something that
    // is supposed to work.
    let first = record("one.request", 0);
    let mut two = record("one.request", first.len() as u32);
    two.extend_from_slice(&record("two.request", 0));
    let got = decode(&two).expect("two chained records must decode");
    assert_eq!(got.len(), 2, "both records, not just the first: {got:?}");

    // ---- AN ODD UTF-16 LENGTH IS REFUSED -------------------------------
    // `chunks_exact(2)` silently DROPPED a trailing odd byte, so this used to
    // produce a name one character short -- a name that looks fine and does
    // not match the one the caller meant.
    let mut odd = record("abcd.request", 0);
    let bad_len = (("abcd.request".len() * 2) - 1) as u32;
    odd[crate::win_nt::DIR_NAMELEN..crate::win_nt::DIR_NAMELEN + 4]
        .copy_from_slice(&bad_len.to_ne_bytes());
    let e = decode(&odd).expect_err("an odd name length must be refused");
    assert!(
        e.to_string().contains("whole number of UTF-16 units"),
        "the refusal must say why: {e}"
    );

    // ---- A NAME LONGER THAN THE BUFFER IS REFUSED ----------------------
    let mut over = record("x.request", 0);
    over[crate::win_nt::DIR_NAMELEN..crate::win_nt::DIR_NAMELEN + 4]
        .copy_from_slice(&4096u32.to_ne_bytes());
    let e = decode(&over).expect_err("a name past the buffer must be refused");
    assert!(
        e.to_string().contains("more bytes than the kernel returned"),
        "{e}"
    );

    // ---- A TRUNCATED HEADER IS REFUSED ---------------------------------
    let short = &record("y.request", 0)[..crate::win_nt::DIR_NAME - 1];
    let e = decode(short).expect_err("a truncated header must be refused");
    assert!(e.to_string().contains("ran past the bytes"), "{e}");

    // ---- A NEXT OFFSET THAT DOES NOT CLEAR THE RECORD IS REFUSED -------
    // An offset pointing back inside the record just read would decode
    // overlapping fields as though they were a new entry.
    let mut overlap = record("z.request", 8);
    overlap.extend_from_slice(&record("w.request", 0));
    let e = decode(&overlap).expect_err("an overlapping next offset must be refused");
    assert!(e.to_string().contains("does not clear the record"), "{e}");

    // ---- A NEXT OFFSET OUTSIDE THE RETURNED BYTES IS REFUSED -----------
    // THIS IS THE FINDING ITSELF: the bound used to be the 64 KiB allocation,
    // so an offset past the returned extent walked into stale contents --
    // zeroes on the first call, the PREVIOUS call's records after that.
    let outside = record("v.request", 9_000);
    let e = decode(&outside).expect_err("a next offset past the returned bytes must be refused");
    assert!(
        e.to_string().contains("outside the bytes the kernel returned"),
        "{e}"
    );

    // ---- AN EMPTY BUFFER DECODES TO NOTHING, WITHOUT READING -----------
    // `entries_in` ends the walk before calling this on a zero-byte success,
    // and this is the second line of that defence.
    let e = decode(&[]).expect_err("an empty buffer has no record to decode");
    assert!(e.to_string().contains("ran past the bytes"), "{e}");
}

/// W139: WHAT CAN BE ASKED ABOUT A DELETE-PENDING OBJECT.
///
/// A MEASUREMENT, taken because cycle 18 needs to know whether the identity
/// check `commit_keeping_handle` performs can be moved AHEAD of the step that
/// clears the delete disposition -- which is what the cycle-17 review asked
/// for, to shrink the interval in which a crash can leave protected plaintext
/// on disk.
///
/// W134 already established that a delete-pending NAME cannot be opened, which
/// is why cycle 17 put `settle()` first. The question here is whether the OPEN
/// HANDLE can still answer "what am I called", because that would be an
/// identity check needing no name lookup.
#[cfg(windows)]
#[test]
fn w139_what_a_delete_pending_object_can_still_be_asked() {
    let dir = scratch("w139");
    let root = crate::win_nt::open_dir(&dir).unwrap();
    let leaf = std::ffi::OsString::from("w139.tmp");
    let f = crate::win_private::create_private_in(&root, &leaf).unwrap();

    // THE CONTROL: both questions answer before the mark is set.
    let before = crate::win_private::final_path_of(&f)
        .expect("an ordinary staged object must report its own path");
    assert!(
        before.file_name() == Some(leaf.as_os_str()),
        "the control must report the staged leaf, not {before:?}"
    );
    assert!(
        crate::win_nt::open_in(&root, &leaf, crate::win_nt::Open::ExistingRead).is_ok(),
        "and its name must be openable while it is an ordinary file"
    );

    // THE MARK.
    crate::win_nt::delete_by_handle(&f).unwrap();

    // W134's fact, restated here so the two measurements sit together.
    let by_name = crate::win_nt::open_in(&root, &leaf, crate::win_nt::Open::ExistingRead);
    assert!(
        by_name.is_err(),
        "a delete-pending NAME must not be openable -- this is why the identity check \
         cannot be done by name before the mark comes off"
    );

    // THE QUESTION THIS TEST EXISTS FOR.
    let after = crate::win_private::final_path_of(&f);
    eprintln!(
        "w139: final_path_of on a delete-pending handle -> {:?}",
        after.as_ref().map(|p| p.display().to_string())
    );
    match after {
        Ok(p) => assert_eq!(
            p, before,
            "if the handle answers at all it must answer with the same path, or it is no \
             use as an identity check"
        ),
        Err(e) => panic!(
            "MEASURED: final_path_of REFUSES a delete-pending handle ({e}). The pre-settle \
             identity check cycle 18 planned is therefore not available by this route, and \
             the commit order must stay as it is. Record this rather than working around it."
        ),
    }
}

// ===================== W140: the commit boundary, killed =====================
//
// Cycle 18, Priority 3: "Test interruptions at the final commit boundary…
// Verify preservation of the encrypted original or a validated recovery copy…
// Do not claim protection across power loss without supporting evidence."
//
// THIS IS A REAL KILL OF A REAL CHILD PROCESS, not a simulated one. The child
// stages a wallet-sized plaintext next to a destination that already holds the
// bytes standing in for the encrypted original, stops at one of the two sides
// of the delete-on-close mark coming off, and reports ready; the parent kills
// it with `TerminateProcess` (`Child::kill`) and then looks at the directory.
//
// WHAT IT CANNOT SAY. A kill is not a power loss. `TerminateProcess` closes
// the process's handles, which is what makes delete-on-close fire; a power cut
// does not run that code, and nothing here measures one. The claim this test
// supports is about process interruption and is stated that way everywhere it
// appears.

/// What the child does before it stops and waits to be killed.
const W140_BEFORE: &str = "before-settle";
const W140_AFTER: &str = "after-settle";

/// The bytes standing in for an encrypted wallet already on disk.
const W140_ORIGINAL: &[u8] = b"VLTR-ENCRYPTED-ORIGINAL-w140-do-not-lose-these-bytes";
/// The bytes standing in for what `wallet decrypt` stages: PLAINTEXT.
const W140_PLAINTEXT: &[u8] = b"VLTR-PLAINTEXT-SECRET-w140-this-must-not-survive-a-crash";

/// The child half. Ignored, so it never runs in an ordinary suite; the parent
/// launches it by exact name.
#[test]
#[ignore]
fn w140_child_stops_at_the_commit_boundary() {
    let Some(dir) = std::env::var_os("VLTR_W140_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let stop = std::env::var("VLTR_W140_STOP").unwrap();
    let dest = dir.join("wallet.vwlt");

    let staged = stage_volatile(&dest, W140_PLAINTEXT).expect("stage");
    if stop == W140_AFTER {
        // Exactly what `commit_keeping_handle` does before the rename, and
        // nothing after it: the identity check, then the mark comes off.
        staged.still_at_its_staged_name().expect("identity");
        staged.settle().expect("settle");
    }
    std::fs::write(dir.join("ready"), b"1").unwrap();
    // The process is killed here. `staged` is still alive and its handle is
    // still open, which is the state a kill actually finds.
    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Run the child to `stop`, kill it, and hand back the directory.
fn w140_kill_a_child_at(tag: &str, stop: &str) -> PathBuf {
    let dir = scratch(tag);
    std::fs::write(dir.join("wallet.vwlt"), W140_ORIGINAL).unwrap();
    let log = std::fs::File::create(dir.join("child.log")).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "fs_atomic::win_tests::w140_child_stops_at_the_commit_boundary",
            "--nocapture",
        ])
        .env("VLTR_W140_DIR", &dir)
        .env("VLTR_W140_STOP", stop)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .expect("the test binary must be able to launch itself");

    let ready = dir.join("ready");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ready.exists() {
        if let Ok(Some(status)) = child.try_wait() {
            panic!(
                "the child exited ({status}) instead of waiting at the boundary; its log:\n{}",
                std::fs::read_to_string(dir.join("child.log")).unwrap_or_default()
            );
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the child never reached the commit boundary; its log:\n{}",
            std::fs::read_to_string(dir.join("child.log")).unwrap_or_default()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.kill().expect("kill");
    child.wait().expect("reap");
    dir
}

/// W140: A KILL BEFORE THE MARK COMES OFF LEAVES NOTHING. The protection
/// `stage_volatile` exists for, measured rather than argued.
#[test]
fn w140_a_kill_before_the_commit_leaves_no_plaintext_at_all() {
    let dir = w140_kill_a_child_at("w140a", W140_BEFORE);
    let dest = dir.join("wallet.vwlt");
    let tmp = temp_path(&dest);
    assert!(
        !tmp.exists(),
        "a staged plaintext must not survive the process that staged it: {} is still there",
        tmp.display()
    );
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        W140_ORIGINAL,
        "and the encrypted original must be byte-identical -- the rename never happened"
    );
}

/// W141: A KILL AFTER THE MARK COMES OFF LEAVES THE PLAINTEXT, AND STARTUP
/// RECOVERY REMOVES IT.
///
/// The residual window the cycle-17 review named, measured at both ends: the
/// hazard is real (the file is there, and it holds the plaintext), the
/// encrypted original is preserved whole, and `remove_stale_temp` -- which
/// `Node::start` now calls before it binds anything -- takes it away.
#[test]
fn w141_a_kill_after_the_commit_boundary_leaves_a_plaintext_that_recovery_removes() {
    let dir = w140_kill_a_child_at("w141", W140_AFTER);
    let dest = dir.join("wallet.vwlt");
    let tmp = temp_path(&dest);

    // ---- THE HAZARD IS REAL ----------------------------------------------
    // Asserted positively, because a sweep that passes against a file that was
    // never there measures nothing. This is the eighth instrument fault's
    // lesson applied before the fact.
    assert!(
        tmp.exists(),
        "the window this test is about must actually leave the temporary behind; if it \
         does not, the commit order changed and this test is no longer measuring it"
    );
    assert_eq!(
        std::fs::read(&tmp).unwrap(),
        W140_PLAINTEXT,
        "and what it holds is the PLAINTEXT, which is why it is not left there"
    );

    // ---- THE ENCRYPTED ORIGINAL IS PRESERVED ------------------------------
    // The directive's "Verify preservation of the encrypted original". The
    // rename is the commit point and it never ran, so the destination is the
    // object and the bytes it always was.
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        W140_ORIGINAL,
        "an interrupted commit must leave the original intact: it is the participant's \
         only copy"
    );

    // ---- THE PROTECTION THAT DOES SURVIVE ---------------------------------
    // The file is owner-only, so the plaintext was never readable by another
    // account even while it sat there. That is the whole of what cycle 17's
    // `create_private` buys here, and it is not more than that.
    {
        let f = std::fs::File::open(&tmp).unwrap();
        let o = observed(&f);
        assert!(
            o.foreign_grants.is_empty(),
            "the abandoned plaintext must still be owner-only: {o:?}"
        );
    }

    // ---- RECOVERY ---------------------------------------------------------
    assert!(
        remove_stale_temp(&dest).expect("the sweep must succeed on this account's own file"),
        "the sweep must report that it removed something"
    );
    assert!(!tmp.exists(), "and the plaintext must be gone");
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        W140_ORIGINAL,
        "the sweep must not have touched the wallet itself"
    );

    // IDEMPOTENT, AND IT SAYS SO. A second sweep finds nothing and reports
    // `false` rather than an error -- a node that starts twice is ordinary.
    assert!(
        !remove_stale_temp(&dest).expect("a sweep with nothing to do must succeed"),
        "a second sweep must report that there was nothing to remove"
    );
}

/// W142: THE SWEEP REFUSES A TEMPORARY THIS ACCOUNT DOES NOT OWN.
///
/// `remove_stale_temp` deletes; the rule that makes deleting safe is cycle
/// 15's -- the object is identified through the handle that would delete it,
/// and one this account does not own is refused and left alone. Without a
/// second account on this host the foreign case cannot be built, so what is
/// established here is the half that can be: the sweep's answer on a file this
/// account DOES own is to remove it, and its answer on a name occupied by a
/// DIRECTORY -- which no commit of ours ever creates -- is to refuse rather
/// than to recurse into it.
#[test]
fn w142_the_sweep_refuses_what_is_not_an_abandoned_temporary() {
    let dir = scratch("w142");
    let dest = dir.join("wallet.vwlt");
    std::fs::write(&dest, W140_ORIGINAL).unwrap();
    let tmp = temp_path(&dest);

    // A DIRECTORY at the temporary's name.
    std::fs::create_dir(&tmp).unwrap();
    std::fs::write(tmp.join("something.txt"), b"not ours").unwrap();
    let refused = remove_stale_temp(&dest);
    assert!(
        refused.is_err(),
        "a directory at the temporary's name must be refused, not removed: {refused:?}"
    );
    assert!(tmp.is_dir(), "and it must still be there");
    assert_eq!(std::fs::read(&dest).unwrap(), W140_ORIGINAL);

    // THE CONTROL: with the directory gone and an ordinary temporary of this
    // account's in its place, the same call removes it. The refusal above is
    // about WHAT WAS THERE, not about the sweep being unable to do anything.
    std::fs::remove_dir_all(&tmp).unwrap();
    std::fs::write(&tmp, W140_PLAINTEXT).unwrap();
    assert!(remove_stale_temp(&dest).expect("the control must succeed"));
    assert!(!tmp.exists());
}


/// W143: A SUCCESSFUL LISTING THAT RETURNED NO RECORDS IS NOT A FINISHED
/// LISTING.
///
/// CYCLE 19, PRIORITY 1, for the cycle-18 review's High finding:
/// "`win_nt.rs::entries_in` treats a successful call with zero returned bytes
/// as completed enumeration. Windows documents that response on a subsequent
/// call when no complete record fits and directs the caller to retry with a
/// larger buffer. The incomplete scan can therefore still be reported as
/// complete."
///
/// WHAT THIS TEST DOES AND DOES NOT ESTABLISH. It establishes the DECISION:
/// for every buffer size this build will use, a zero-byte success either grows
/// the buffer or reports the enumeration incomplete, and never completes it. It
/// does NOT establish the kernel behaviour: that response was not observed on
/// this host with a 64 KiB buffer, by this cycle or by the review, and no
/// fixture here can make the kernel produce it. The branch is fixed because the
/// documented contract permits it, and this is said plainly rather than left
/// for a reader to assume the stronger thing.
#[test]
fn w143_a_zero_byte_listing_is_never_a_complete_one() {
    use crate::win_nt::{zero_byte_listing, ZeroByteListing};

    // The size `entries_in` starts with, and the ceiling it stops at.
    const START: usize = 8192;
    const MAX: usize = 1024 * 1024;

    // Below the ceiling: grow, doubling, and never report completion.
    let mut words = START;
    let mut steps = 0;
    while words < MAX {
        match zero_byte_listing(words, MAX) {
            ZeroByteListing::Grow(next) => {
                assert_eq!(next, words * 2, "the buffer must double from {words}");
                assert!(next > words, "and it must actually grow");
                words = next;
            }
            ZeroByteListing::Incomplete => panic!(
                "a {words}-word buffer is below the {MAX}-word ceiling, so there is a \
                 larger one to ask for"
            ),
        }
        steps += 1;
        assert!(steps < 64, "the doubling must terminate");
    }
    assert_eq!(words, MAX, "the doubling must land exactly on the ceiling");

    // AT the ceiling and above it: incomplete, which is an error upstream.
    for words in [MAX, MAX + 1, MAX * 2] {
        assert_eq!(
            zero_byte_listing(words, MAX),
            ZeroByteListing::Incomplete,
            "at or past the ceiling the enumeration is incomplete, never complete"
        );
    }

    // AND THE CONTROL: there is no value this function answers "finished"
    // with. The enumeration above walks every size this build can reach;
    // `ZeroByteListing` has no third variant, so "complete" is not a thing it
    // can say. Asserting the exhaustiveness makes that structural rather than
    // a property of the loop above.
    let answers: Vec<ZeroByteListing> = (0..24)
        .map(|i| zero_byte_listing(START << i, MAX))
        .collect();
    assert!(
        answers.iter().any(|a| matches!(a, ZeroByteListing::Grow(_))),
        "CONTROL: some size must grow, or the loop above proved nothing"
    );
    assert!(
        answers.iter().any(|a| matches!(a, ZeroByteListing::Incomplete)),
        "CONTROL: some size must be incomplete, or the ceiling is unreachable"
    );
}

/// W144: WHAT A STARTUP SWEEP DOES TO AN ACTIVE WRITER'S TEMPORARY.
///
/// ============ CYCLE 19, PRIORITY 3. ============
///
/// The cycle-18 review: "verify that an active writer cannot lose its
/// temporary. The evidence's no-delete-sharing explanation is insufficient on
/// its own because the native create path includes `FILE_SHARE_DELETE`;
/// operation serialization needs its own coverage."
///
/// THE OLD EXPLANATION IS WRONG AND THIS TEST SAYS SO. It claimed the sweep
/// could not open an active writer's temporary because the writer held it
/// without delete sharing. The staging create path passes `FILE_SHARE_DELETE`,
/// so the sweep CAN open it, and the only honest thing to do is measure what
/// happens next rather than argue about it.
///
/// WHAT IS MEASURED HERE, and nothing is asserted that was not:
///   1. whether the sweep removes the temporary of a writer that still holds
///      it open, in the same account;
///   2. what the writer's own commit then does.
///
/// (2) IS THE PROPERTY THAT MATTERS. A writer that loses its temporary must
/// not go on to install anything or report success -- the destination must be
/// left exactly as it was. Whether the name survives is a liveness question;
/// whether a lost temporary can be mistaken for a committed write is a
/// correctness one, and that is what is asserted.
///
/// WHAT PROTECTS THIS IN A RUNNING NODE, and why it is not this test's claim
/// to make: two processes cannot reach one data directory at the same time,
/// because the data-directory lock serializes them -- the same lock whose
/// read-only `status` path cycle 10 measured killing a starting node. That is
/// SERIALIZATION, which is what the review asked to be covered separately,
/// and it is covered by the lock's own tests rather than by pretending a share
/// mode does it.
#[test]
fn w144_a_sweep_cannot_turn_an_active_writer_into_a_silent_success() {
    let dir = scratch("w144");
    let dest = dir.join("wallet.vwlt");
    std::fs::write(&dest, W140_ORIGINAL).unwrap();

    // AN ACTIVE WRITER: staged, verified, holding its handle, not committed.
    let mut staged = stage(&dest, W140_PLAINTEXT).unwrap();
    assert_eq!(
        &staged.read_back().unwrap()[..],
        W140_PLAINTEXT,
        "CONTROL: the writer must really have staged its bytes, or nothing below is \
         about an active writer"
    );
    let tmp = staged.temp().to_path_buf();
    assert!(tmp.exists(), "CONTROL: the temporary must be there");

    // ---- (1) THE SWEEP, WHILE THE WRITER STILL HOLDS IT ----------------
    let swept = remove_stale_temp(&dest);

    // ---- (2) AND THEN THE WRITER'S OWN COMMIT --------------------------
    let committed = staged.commit();

    // THE CORRECTNESS CLAIM. Exactly one of these is true, and both of the
    // permitted outcomes leave the destination intact:
    //
    //   * the sweep refused or did nothing, and the commit installed; or
    //   * the sweep removed it, and the commit REFUSED.
    //
    // What must never happen is a commit that reports success after its
    // temporary was taken, because the caller would record a wallet write
    // that did not happen.
    match (&swept, &committed) {
        (Ok(false), Ok(())) | (Err(_), Ok(())) => {
            assert_eq!(
                std::fs::read(&dest).unwrap(),
                W140_PLAINTEXT,
                "the sweep left the writer alone, so the commit's bytes must be at the \
                 destination"
            );
            eprintln!(
                "w144: the sweep did not take the active writer's temporary (swept={swept:?}); \
                 the commit installed normally. Serialization, not share mode, is what \
                 keeps the two apart in a node."
            );
        }
        (Ok(true), Err(e)) => {
            assert_eq!(
                std::fs::read(&dest).unwrap(),
                W140_ORIGINAL,
                "A COMMIT THAT LOST ITS TEMPORARY MUST LEAVE THE DESTINATION AS IT WAS: {e}"
            );
            eprintln!(
                "w144: the sweep DID remove the active writer's temporary in the same \
                 account, and the writer's commit then refused ({e}) with the destination \
                 unchanged. The refusal is the protection; the share mode is not."
            );
        }
        (Ok(true), Ok(())) => panic!(
            "THE SWEEP REMOVED THE WRITER'S TEMPORARY AND THE COMMIT STILL REPORTED \
             SUCCESS. A caller would record a wallet write that did not happen. \
             Destination now holds {:?}",
            std::fs::read(&dest).unwrap()
        ),
        (Ok(false), Err(e)) | (Err(_), Err(e)) => {
            // The sweep did not take it and the commit still failed. Not the
            // scenario under test, but it must not have cost the destination.
            assert_eq!(
                std::fs::read(&dest).unwrap(),
                W140_ORIGINAL,
                "a failed commit must leave the destination as it was: {e}"
            );
            eprintln!("w144: commit refused for an unrelated reason ({e}); destination intact");
        }
    }
}
