// CYCLE 9, WORKSTREAM H: bind every compiled binary to the source it came
// from, and refuse a cached one.
//
// WHY. Codex demonstrated that a stale executable could bypass compilation,
// and cycle 8 walked straight into it: a suite helper returned early when the
// executable existed, ran a debug build made before the change it was
// testing, and reported that the server did not print lines the source
// plainly contained. "The binary exists" is not "the binary is current", and
// the failure arrives looking like a defect in the code under test.
//
// WHAT A BUILD IDENTITY IS, HERE. Five things, all recorded, none inferred:
//
//   1. cargo exited 0. Not "the file is there afterwards" -- a previous build
//      leaves the file there after a failure, which is the whole trap.
//   2. the SOURCE TREE digest: every .rs under src/, by path and content.
//   3. the Cargo.lock digest, so the dependency graph is pinned too.
//   4. the exact feature flags passed.
//   5. the executable's own SHA-256, read after the build.
//
// A suite that records this cannot quietly test yesterday's binary: if the
// source digest moves and the exe digest does not, the build did not happen,
// and that is a failure rather than a convenience.
//
// WHAT IT IS NOT. It is not reproducibility: two builds of one source do not
// have to produce one exe digest (they do for this crate, which
// `Compare-VeltrisBuild.mjs` relies on, but that is a separate claim with its
// own tool). It is not a signature. It binds an artefact to a source TREE on
// this machine, at this moment.

import { spawnSync } from 'node:child_process';
import {
  readdirSync, readFileSync, statSync, existsSync,
  writeFileSync, renameSync, unlinkSync, mkdirSync, rmSync,
} from 'node:fs';
import { createHash, randomUUID } from 'node:crypto';
import { join, relative, sep, dirname, resolve, basename } from 'node:path';

const EXT = process.platform === 'win32' ? '.exe' : '';

/** SHA-256 of a file, or null when it is not there. */
export function fileDigest(path) {
  if (!existsSync(path)) return null;
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

/**
 * A digest over a source tree: every file matching `exts`, by relative path
 * and content, in sorted order.
 *
 * Sorted, because a directory listing is not ordered and an unsorted digest
 * changes when nothing has. Path AND content, because a renamed file with
 * identical bytes is a different tree.
 */
export function treeDigest(root, exts = ['.rs', '.toml', '.lock']) {
  const files = [];
  const walk = (dir) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, e.name);
      if (e.isDirectory()) {
        if (e.name === 'target' || e.name === '.git') continue;
        walk(p);
      } else if (e.isFile() && exts.some((x) => e.name.endsWith(x))) {
        files.push(p);
      }
    }
  };
  walk(root);
  files.sort();
  const h = createHash('sha256');
  for (const f of files) {
    h.update(relative(root, f).split(sep).join('/'));
    h.update('\0');
    h.update(readFileSync(f));
    h.update('\0');
  }
  return { digest: h.digest('hex'), count: files.length };
}
/**
 * Build `bin` from `crateDir` and return its identity.
 *
 * ALWAYS RUNS CARGO. `cargo build` is a no-op when nothing changed, so there
 * is nothing to save by guessing, and guessing is what produced the cycle-8
 * stale-binary failure.
 *
 * Throws when cargo fails, rather than returning a path to whatever was left
 * from before. A thrown error stops a suite; a stale path lets it report
 * nonsense with confidence.
 *
 * ===== CYCLE 24, PRIORITY 4 =====
 *
 * FOUR OPTIONS ADDED, ALL OPTIONAL AND ALL DEFAULTING TO THE CYCLE 9
 * BEHAVIOUR, so that a PowerShell suite can REUSE this detector instead of
 * reimplementing it:
 *
 *   targetDir     where cargo writes. Without it the exe path is computed as
 *                 `<crateDir>/target/...`, which is wrong the moment a caller
 *                 sets CARGO_TARGET_DIR -- the detector would then digest a
 *                 DIFFERENT file from the one cargo just wrote, which is the
 *                 exact class of fault it exists to catch.
 *   manifestPath  build a crate named by its manifest rather than by cwd.
 *   locked        `--locked`, which the released Windows build uses.
 *   env           extra environment for the cargo child.
 *
 * AND THE THROWN ERROR NOW CARRIES THE DIAGNOSTICS AS FIELDS. Cycle 23 lost
 * a build failure's cause to a formatting defect in the suite that printed
 * it; a caller that has to re-derive stdout and stderr by parsing a message
 * is one string operation away from the same loss. `cargoExit`, `stdout`,
 * `stderr` and `cargoArgs` are properties on the Error. The MESSAGE is
 * unchanged in shape, so `BI310`'s "it throws" contract still holds.
 */
export function buildWithIdentity(
  crateDir,
  bin,
  {
    features = [],
    release = false,
    offline = true,
    locked = false,
    targetDir = null,
    manifestPath = null,
    env = null,
    removeArtifactFirst = false,
  } = {}
) {
  const args = ['build', '--bin', bin];
  if (offline) args.push('--offline');
  if (locked) args.push('--locked');
  if (release) args.push('--release');
  if (features.length) args.push('--features', features.join(','));
  if (manifestPath) args.push('--manifest-path', manifestPath);

  const childEnv = { ...process.env, ...(env ?? {}) };
  // CARGO_TARGET_DIR IS SET EXPLICITLY RATHER THAN INHERITED. An inherited
  // one would silently move the output away from where the exe path below
  // says it is; an explicitly cleared one keeps the Cycle 9 default honest.
  if (targetDir) childEnv.CARGO_TARGET_DIR = targetDir;
  else delete childEnv.CARGO_TARGET_DIR;

  const root = targetDir ?? join(crateDir, 'target');
  const exe = join(root, release ? 'release' : 'debug', `${bin}${EXT}`);

  // ===== CYCLE 25, PRIORITY 1 requirement 2 =====
  //
  // REMOVE THE ARTEFACT BEFORE BUILDING, so that "cargo exited 0 AND the file
  // is there" means THIS cargo invocation produced it. Without this, the two
  // facts are independent: a surviving executable from an earlier run
  // satisfies the second while the first is about something else entirely.
  //
  // This is strictly stronger than comparing digests afterwards. A digest
  // comparison can only notice a survivor whose CONTENT differs; two runs of
  // the same source produce the same bytes for this crate, so a survivor is
  // invisible to it precisely when the source has not changed -- which is the
  // common case and therefore the dangerous one.
  //
  // IT KEEPS THE CACHE. Only the final artefact is removed, never the target
  // directory, so cargo still reuses every compiled dependency. The build
  // stays incremental; only the last link step is forced.
  //
  // DEFAULT OFF, DELIBERATELY. BI313 asserts that a failed build leaves the
  // stale executable on disk -- that assertion documents the fault this whole
  // module exists for, and silently repairing it would delete the evidence
  // that the fault is real. Callers that want the protection ask for it.
  let artefactRemoved = false;
  let artefactRemovalError = null;
  const artefactExistedBefore = existsSync(exe);
  if (removeArtifactFirst && artefactExistedBefore) {
    try {
      rmSync(exe, { force: true });
      artefactRemoved = !existsSync(exe);
      if (!artefactRemoved) artefactRemovalError = 'the file is still present after rmSync';
    } catch (err) {
      artefactRemovalError = String(err && err.message ? err.message : err);
    }
    // A REFUSED REMOVAL IS FATAL, NOT A WARNING. If the old artefact cannot be
    // moved out of the way -- a lock, a running process, an ACL -- then the
    // guarantee above does not hold, and continuing would produce a build
    // record whose central claim is false. Windows refuses to delete a
    // running executable, which is exactly the case worth refusing on.
    if (!artefactRemoved) {
      const e = new Error(
        `the previous ${bin} artefact could not be removed before building, so a ` +
          `successful build could not be distinguished from a survivor.\n` +
          `  path  : ${exe}\n` +
          `  reason: ${artefactRemovalError}`
      );
      e.cargoExit = null;
      e.stdout = '';
      e.stderr = '';
      e.cargoArgs = args;
      e.exePath = exe;
      e.exeExisted = true;
      e.artefactRemovalFailed = true;
      throw e;
    }
  }

  const started = Date.now();
  const r = spawnSync('cargo', args, {
    cwd: crateDir,
    encoding: 'utf8',
    timeout: 1_800_000,
    env: childEnv,
  });

  // 1. cargo exited 0. Checked BEFORE the file, because the file may be a
  //    survivor of an earlier successful build.
  if (r.status !== 0) {
    const e = new Error(
      `cargo build --bin ${bin} exited ${r.status}; the binary is NOT current.\n` +
        `  args: ${args.join(' ')}\n` +
        `  cwd : ${crateDir}\n` +
        (r.stderr ?? '').slice(-1500)
    );
    e.cargoExit = r.status;
    e.stdout = r.stdout ?? '';
    e.stderr = r.stderr ?? '';
    e.cargoArgs = args;
    e.exePath = exe;
    e.exeExisted = existsSync(exe);
    throw e;
  }
  if (!existsSync(exe)) {
    const e = new Error(`cargo reported success but ${exe} does not exist`);
    e.cargoExit = 0;
    e.stdout = r.stdout ?? '';
    e.stderr = r.stderr ?? '';
    e.cargoArgs = args;
    e.exePath = exe;
    e.exeExisted = false;
    throw e;
  }

  // ===== CYCLE 26, PRIORITY 1 requirement 5: A FINGERPRINT OVER NOTHING IS
  // NOT A FINGERPRINT =====
  //
  // "Fail closed if source fingerprint calculation fails or returns an empty
  // or invalid result."
  //
  // `treeDigest` over a tree with no matching files returns a perfectly
  // well-formed digest -- e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca
  // 495991b7852b855, the sha256 of an empty stream -- with `count: 0`. It is
  // the SAME value for every such tree, so two builds from two different
  // unreadable sources would carry one identical "source fingerprint" and
  // compare equal to each other. A missing `src` throws (ENOENT) and fails
  // closed already; an EMPTY or extension-less one did not.
  //
  // THE CHECK IS ON THE COUNT, not on the digest, because the digest is
  // valid-looking by construction and only the count says what it covered.
  // BI103 has always asserted that the count is many rather than one; this
  // refuses the case where it is none.
  const tree = treeDigest(join(crateDir, 'src'));
  if (!Number.isInteger(tree.count) || tree.count < 1) {
    const e = new Error(
      `the source fingerprint for ${join(crateDir, 'src')} covered ${tree.count} files, ` +
        `so it is the digest of an empty stream and identifies no source. The build is ` +
        `NOT accepted as current: a fingerprint that matches every unreadable tree ` +
        `cannot establish that this executable came from this source.`,
    );
    e.sourceFingerprintEmpty = true;
    e.sourceFileCount = tree.count;
    e.cargoArgs = args;
    e.exePath = exe;
    throw e;
  }
  const lock = fileDigest(join(crateDir, 'Cargo.lock'));
  const manifest = fileDigest(join(crateDir, 'Cargo.toml'));
  const st = statSync(exe);

  return {
    bin,
    exe,
    exeSha256: fileDigest(exe),
    exeBytes: st.size,
    exeMtimeMs: st.mtimeMs,
    sourceTreeDigest: tree.digest,
    sourceFileCount: tree.count,
    cargoLockSha256: lock,
    cargoTomlSha256: manifest,
    features: [...features].sort(),
    profile: release ? 'release' : 'debug',
    offline,
    locked,
    targetDir: root,
    cargoArgs: args,
    cargoStdout: r.stdout ?? '',
    cargoStderr: r.stderr ?? '',
    builtAtMs: started,
    // The build was NOT skipped: cargo ran and returned 0. Recorded as a
    // field so a report can state it rather than imply it.
    cargoSucceeded: true,
    // CYCLE 25: whether the "this cargo produced this file" guarantee is in
    // force for this record. A consumer that needs it must check it rather
    // than assume it, because it is off by default.
    artefactRemovedBeforeBuild: artefactRemoved,
    artefactExistedBeforeBuild: artefactExistedBefore,
    // THE GUARANTEE IS "NO EARLIER ARTEFACT SURVIVED INTO THIS BUILD", which
    // holds in two ways: one was there and was removed, or there was none to
    // begin with. An earlier version of this line required a removal, so a
    // COLD build -- the case where the guarantee is most obviously true --
    // reported that it did not hold, and a consumer demanding freshness would
    // have rejected the first good build of a clean tree.
    freshArtefactGuaranteed: removeArtifactFirst === true && !artefactExistedBefore ? true
      : removeArtifactFirst === true && artefactRemoved === true,
  };
}

/**
 * Lines a suite can print so its evidence carries the identity.
 *
 * Printed rather than only returned, because a per-suite transcript that says
 * which binary ran is the thing that makes a result comparable across runs.
 */
export function identityLines(id) {
  return [
    `build-identity bin            ${id.bin}`,
    `build-identity profile        ${id.profile}${id.offline ? ' (offline)' : ''}`,
    `build-identity features       ${id.features.length ? id.features.join(',') : '(none)'}`,
    `build-identity cargo-args     ${id.cargoArgs.join(' ')}`,
    `build-identity cargo-exit     0`,
    `build-identity target-dir     ${id.targetDir ?? "(crate)/target"}`,
    `build-identity locked         ${id.locked ? "--locked" : "(not pinned)"}`,
    `build-identity source-tree    ${id.sourceTreeDigest}  (${id.sourceFileCount} files)`,
    `build-identity Cargo.lock     ${id.cargoLockSha256}`,
    `build-identity Cargo.toml     ${id.cargoTomlSha256}`,
    `build-identity exe-sha256     ${id.exeSha256}`,
    `build-identity exe-bytes      ${id.exeBytes}`,
  ];
}

// ===========================================================================
// CYCLE 25, PRIORITY 1: THE BUILD POINTER
// ===========================================================================
//
// WHAT WAS WRONG. Cycle 24 replaced a hard-coded temp path with a pointer
// file, %LOCALAPPDATA%\Veltris\nlb-current.json, carrying the executable's
// digest, its size, the source fingerprint and the time it was written. The
// PRODUCER wrote all of that correctly and only after a verified build.
//
// Nothing read it. The consumer -- Invoke-VeltrisRegression.ps1 -- tested
// `Test-Path -LiteralPath $nlp.exe -PathType Leaf` and nothing else, and
// nothing ever deleted the pointer, so a FAILED build left an earlier run's
// pointer naming a binary hours or days old and the suites downstream
// reported passes against it.
//
// An independent reviewer demonstrated it with a pointer whose exeSha256 was
// sixty-four zeros, whose sourceDigest was sixty-four ones, whose size was
// 999, whose timestamp was in the year 2000 and whose "executable" was a
// thirty-byte text file. It was accepted. The recorded identity was never
// compared with anything, so no value in it could have failed.
//
// THE RULE THIS IMPLEMENTS. A pointer is a CLAIM, and a claim is worth
// exactly what re-checking it costs. Every field the producer writes is
// checked by the consumer against the world as it is at the moment of use --
// not against the pointer's own copy of itself, which is what "the digest is
// present and well-formed" would amount to.
//
// WHY IT LIVES HERE. The directive says to reuse the existing build-identity
// tests rather than build a competing mechanism. This module already owns
// "what is a build identity"; the pointer is that identity made durable and
// handed to another process, so it belongs beside it and is proved by the
// same suite.

/** The schema version written and demanded. Bumped when fields change. */
export const BUILD_POINTER_SCHEMA = 2;

/**
 * A unique identity for one regression invocation.
 *
 * Time-ordered first so a human reading two pointers can tell which is newer,
 * random second so two runs starting in the same millisecond cannot collide.
 */
export function newRunId() {
  return `${new Date().toISOString().replace(/[-:.]/g, '').slice(0, 15)}-${randomUUID().slice(0, 12)}`;
}

/**
 * Delete a build pointer, and say what happened.
 *
 * REQUIREMENT 8. This is called at the START of the producing suite, before
 * any build is attempted, so that a pointer retained from a previous run
 * cannot survive a build that then fails. The window Cycle 24 left open was
 * exactly this one: the write was guarded, and nothing cleared the old value
 * when the guard refused.
 *
 * Absence is success. The post-condition is "no pointer is on disk", not "a
 * file was deleted".
 */
export function invalidateBuildPointer(pointerPath) {
  if (!existsSync(pointerPath)) return { removed: false, absent: true, ok: true, reason: 'no pointer was present' };
  try {
    unlinkSync(pointerPath);
    const gone = !existsSync(pointerPath);
    return {
      removed: gone,
      absent: gone,
      ok: gone,
      reason: gone ? 'pointer removed' : 'unlink returned but the file is still present',
    };
  } catch (err) {
    return {
      removed: false,
      absent: false,
      ok: false,
      reason: `could not remove the pointer: ${String(err && err.message ? err.message : err)}`,
    };
  }
}

/**
 * Publish a build pointer atomically.
 *
 * REQUIREMENT 4 -- a successful current build is a PRECONDITION, enforced
 * here and not only at the call site. A caller that forgets the check cannot
 * publish an unverified artefact through this function.
 *
 * REQUIREMENT 5 -- the executable is re-digested HERE, immediately before the
 * record is written, and compared with the identity the build returned. That
 * closes the gap between "cargo finished" and "the pointer was published": if
 * anything replaced the file in between, this refuses instead of certifying
 * the replacement.
 *
 * REQUIREMENT 6 -- atomic, with collision and interruption handling. The
 * record is written to a temporary name unique to this process and then
 * renamed over the destination, which is a single filesystem operation. A
 * reader therefore sees either the old pointer or the new one, never a half
 * written one, and an interruption at any point leaves a temp file that is
 * not the pointer and that the next publish sweeps away.
 */
export function publishBuildPointer({ pointerPath, identity, runId, buildDir = null, extra = null }) {
  if (!pointerPath) throw new Error('publishBuildPointer: pointerPath is required');
  if (!identity) throw new Error('publishBuildPointer: identity is required');
  if (!runId) throw new Error('publishBuildPointer: runId is required -- a pointer with no run identity cannot be rejected as stale');
  if (identity.cargoSucceeded !== true) {
    throw new Error('publishBuildPointer: refusing to publish -- the identity does not record a successful cargo build');
  }
  if (!identity.exe || !identity.exeSha256) {
    throw new Error('publishBuildPointer: refusing to publish -- the identity carries no executable path or digest');
  }
  if (!existsSync(identity.exe)) {
    throw new Error(`publishBuildPointer: refusing to publish -- the executable is not on disk: ${identity.exe}`);
  }

  // Re-read, do not trust the record we were handed.
  const nowDigest = fileDigest(identity.exe);
  const nowSize = statSync(identity.exe).size;
  if (nowDigest !== identity.exeSha256) {
    throw new Error(
      `publishBuildPointer: refusing to publish -- the executable changed between the build and this publish.\n` +
        `  path    : ${identity.exe}\n` +
        `  built   : ${identity.exeSha256}\n` +
        `  on disk : ${nowDigest}`
    );
  }
  if (nowSize !== identity.exeBytes) {
    throw new Error(
      `publishBuildPointer: refusing to publish -- the executable's size changed between the build and this publish: ` +
        `built ${identity.exeBytes}, on disk ${nowSize}`
    );
  }

  const record = {
    schema: BUILD_POINTER_SCHEMA,
    runId,
    exe: identity.exe,
    exeSha256: identity.exeSha256,
    exeBytes: identity.exeBytes,
    sourceTreeDigest: identity.sourceTreeDigest,
    sourceFileCount: identity.sourceFileCount,
    cargoLockSha256: identity.cargoLockSha256,
    cargoTomlSha256: identity.cargoTomlSha256,
    features: [...(identity.features ?? [])].sort(),
    profile: identity.profile,
    buildDir: buildDir ?? identity.targetDir ?? null,
    cargoSucceeded: true,
    freshArtefactGuaranteed: identity.freshArtefactGuaranteed === true,
    writtenUtc: new Date().toISOString(),
    writerPid: process.pid,
    ...(extra ?? {}),
  };

  const dir = dirname(pointerPath);
  mkdirSync(dir, { recursive: true });

  // Sweep this process's own leftovers from an interrupted earlier attempt.
  // Another process's temps are left alone: they may be in flight.
  const prefix = `${pointerPath}.tmp-`;
  try {
    for (const name of readdirSync(dir)) {
      const full = join(dir, name);
      if (full.startsWith(`${prefix}${process.pid}-`)) {
        try { rmSync(full, { force: true }); } catch { /* a leftover we cannot remove is not fatal */ }
      }
    }
  } catch { /* the directory listing is a courtesy, not a precondition */ }

  const tmp = `${prefix}${process.pid}-${randomUUID().slice(0, 8)}`;
  writeFileSync(tmp, `${JSON.stringify(record, null, 2)}\n`, 'utf8');
  try {
    renameSync(tmp, pointerPath);
  } catch (err) {
    try { rmSync(tmp, { force: true }); } catch { /* best effort */ }
    throw new Error(`publishBuildPointer: the atomic rename failed: ${String(err && err.message ? err.message : err)}`);
  }
  return record;
}

/**
 * Read a pointer, saying precisely why it is unusable when it is.
 *
 * A truncated, corrupted or unreadable pointer is NOT the same as an absent
 * one, and the two must not collapse into a single "no build available"
 * message: one of them means a publish was interrupted, which is worth
 * knowing.
 */
export function readBuildPointer(pointerPath) {
  if (!pointerPath) return { ok: false, reason: 'no pointer path was given', record: null, state: 'no-path' };
  if (!existsSync(pointerPath)) return { ok: false, reason: 'no build pointer is present', record: null, state: 'absent' };
  let text;
  try {
    text = readFileSync(pointerPath, 'utf8');
  } catch (err) {
    return { ok: false, reason: `the pointer could not be read: ${String(err && err.message ? err.message : err)}`, record: null, state: 'unreadable' };
  }
  if (!text.trim()) return { ok: false, reason: 'the pointer is empty, which is what an interrupted write leaves', record: null, state: 'empty' };
  let record;
  try {
    record = JSON.parse(text);
  } catch (err) {
    return { ok: false, reason: `the pointer is not valid JSON, so it is truncated or corrupted: ${String(err && err.message ? err.message : err)}`, record: null, state: 'corrupt' };
  }
  if (!record || typeof record !== 'object' || Array.isArray(record)) {
    return { ok: false, reason: 'the pointer does not contain an object', record: null, state: 'corrupt' };
  }
  return { ok: true, reason: 'read', record, state: 'read' };
}

/**
 * Validate a build pointer against what this run expects, and against the
 * executable as it exists right now.
 *
 * REQUIREMENTS 7 and 9. Every field is checked, and the artefact is
 * re-digested at the moment of validation rather than trusted from the
 * record. Call this IMMEDIATELY BEFORE launching the executable: the value of
 * the check decays with every millisecond between it and the launch, because
 * another process may replace the file in that window.
 *
 * RETURNS REASONS, PLURAL, AND DOES NOT STOP AT THE FIRST. A caller that
 * reports only the first mismatch makes a second run necessary to learn the
 * second, and the suites that consume this are slow.
 *
 * `expect` fields are all optional; each one supplied is checked. Supplying
 * none still checks internal consistency and the artefact itself -- but note
 * that WITHOUT `runId` this cannot reject a pointer retained from an earlier
 * run, which is the whole of requirement 8. Callers should pass it.
 */
/**
 * ===== MUTATION CONTROLS =====
 *
 * Each flag puts back ONE of the defects this cycle closed, and the test that
 * arms it ASSERTS THE DEFECT IS BACK. That is deliberate and it is the whole
 * value: a control which merely "fails somehow" could be failing for an
 * unrelated reason, while a control that names the exact damage cannot.
 *
 * The directive asks, in terms, for a control "demonstrating that removing the
 * consumer's identity validation causes the tests to fail". `ExistenceOnly` is
 * that control: it reduces this function to precisely what Cycle 24 shipped --
 * does the file the pointer names exist -- and the test proves that the stale
 * pointer an independent reviewer built is then ACCEPTED again.
 *
 * NEVER SET THESE OUTSIDE A TEST. They are module state with no env-var or
 * command-line route in, so no shipped suite can arm one by configuration or
 * accident; arming requires importing this object and assigning to it, which
 * only build-identity.test.mjs does.
 */
export const pointerMutations = {
  /** Cycle 24's consumer: existence is the entire check. */
  ExistenceOnly: false,
  /** Check every field EXCEPT the run identity, so a retained pointer passes. */
  NoRunIdentity: false,
  /** Trust the recorded digest and size instead of re-reading the artefact. */
  NoArtefactRecheck: false,
  // ===== CYCLE 27, PRIORITY 1 ==========================================
  /**
   * Cycle 26's consumer, restored exactly: an expectation the CALLER did not
   * supply is SKIPPED instead of refused. Arming this re-opens the fail-open
   * path an independent reviewer demonstrated -- a pointer whose source
   * fingerprint is sixty-four ones is accepted, because nothing was supplied
   * to compare it against.
   */
  NoExpectationRequired: false,
  /**
   * Skip the approved-location boundary. Arming this re-opens the SECOND
   * reproduced defect: with run identity and source digest both CORRECT, a
   * text file outside every build directory is accepted as the artefact.
   */
  NoLocationBoundary: false,
  /**
   * Accept a record that is missing the fields a real publish always writes
   * (profile, features, source file count, build directory, freshness,
   * writtenUtc, writerPid). Arming this accepts the reviewer's hand-made
   * record, which carried seven of them as `undefined` while the transcript
   * printed "verdict VALID" beside "profile undefined".
   */
  NoRecordCompleteness: false,
};

const HEX64 = /^[0-9a-f]{64}$/;
const EMPTY_TREE_SHA256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';

/**
 * Is `child` the same path as `parent`, or inside it?
 *
 * WHY THIS IS NOT `startsWith`. Three ways a naive prefix test is wrong, and
 * all three are reachable from a pointer file an attacker or a stale run
 * controls:
 *
 *   1. `C:\build-evil\x.exe` starts with `C:\build` and is NOT inside it.
 *      Containment requires a SEPARATOR at the boundary, or exact equality.
 *   2. `C:\build\..\elsewhere\x.exe` starts with `C:\build` and resolves
 *      outside it. Both sides are resolved before comparison.
 *   3. Windows paths differ in case and in separator while naming one file.
 *      Comparison is case-insensitive on win32 only, and separators are
 *      normalised by `resolve`.
 *
 * WHAT IT DOES NOT ESTABLISH, stated so nothing downstream over-reads it: a
 * path inside the approved root may still be a SYMLINK or a junction whose
 * target lies outside. This function is a textual containment test on
 * resolved paths, not a filesystem-level jail. The pointer's artefact is also
 * re-digested against the record, so a redirected path cannot change WHAT is
 * run without that digest check failing -- but a reader should not take this
 * helper alone as proof of location.
 */
function pathIsInside(child, parent) {
  if (typeof child !== 'string' || typeof parent !== 'string') return false;
  if (!child.length || !parent.length) return false;
  let c = resolve(child);
  let p = resolve(parent);
  if (process.platform === 'win32') { c = c.toLowerCase(); p = p.toLowerCase(); }
  if (c === p) return true;
  const withSep = p.endsWith(sep) ? p : p + sep;
  return c.startsWith(withSep);
}

export function validateBuildPointer({ pointerPath, expect = {}, recheckArtefact = true } = {}) {
  // ----- MUTATION: the Cycle 24 consumer, restored exactly -----
  if (pointerMutations.ExistenceOnly) {
    const read = readBuildPointer(pointerPath);
    if (!read.ok) return { ok: false, state: read.state, reasons: [read.reason], record: null, checked: 0 };
    const present = typeof read.record.exe === 'string' && read.record.exe.length > 0 && existsSync(read.record.exe);
    return {
      ok: present,
      state: present ? 'valid' : 'rejected',
      reasons: present ? [] : ['the executable the pointer names is not on disk'],
      record: read.record,
      checked: 1,
      mutated: 'ExistenceOnly',
    };
  }
  if (pointerMutations.NoArtefactRecheck) recheckArtefact = false;

  const read = readBuildPointer(pointerPath);
  if (!read.ok) {
    return { ok: false, state: read.state, reasons: [read.reason], record: null, checked: 0 };
  }
  const r = read.record;
  const reasons = [];
  let checked = 0;
  const need = (cond, why) => { checked += 1; if (!cond) reasons.push(why); };

  // ===== CYCLE 27, PRIORITY 1: THE EXPECTATION SET IS MANDATORY ========
  //
  // THE DEFECT THIS REPLACES, and it was mine, not the reviewer's. Every
  // `expect.*` comparison below used to be guarded by `!== undefined`. That
  // reads as prudence -- compare what you were given -- and it is the fault.
  // The producer in Invoke-VeltrisRegression.ps1 added sourceTreeDigest to
  // the expectation ONLY when fingerprinting succeeded, and dropped it
  // silently otherwise. An omission on the producer's side therefore became
  // a SKIPPED CHECK on the consumer's side, and the two halves agreed that
  // nothing was wrong.
  //
  // Cycle 27 reproduced it on the frozen source: expectation {runId} alone
  // returned ok:true, 10 fields "checked", on a pointer whose source digest
  // was 1111...1111 and whose artefact was a 26-byte text file. Adding the
  // one real digest to the expectation took it to 11 checks and REJECTED.
  // One field was the whole difference.
  //
  // SO ABSENCE IS NOW A REFUSAL. A caller who cannot say what it expects
  // cannot be told that what it found is right. This is the inversion the
  // directive asks for: "treat unsuccessful, missing, empty, or invalid
  // source fingerprinting as an explicit build-unavailable state."
  const requireExpectations = !pointerMutations.NoExpectationRequired;
  if (requireExpectations) {
    need(typeof expect.runId === 'string' && expect.runId.length > 0,
      'no expected run identity was supplied, so a pointer retained from an earlier run could not be told apart from this run\'s -- provenance is UNAVAILABLE, not valid');
    need(typeof expect.sourceTreeDigest === 'string' && HEX64.test(expect.sourceTreeDigest),
      'no expected source fingerprint was supplied, or it is not a SHA-256, so the artefact could not be bound to the source this run was pointed at -- provenance is UNAVAILABLE, not valid');
    need(typeof expect.buildRoot === 'string' && expect.buildRoot.length > 0,
      'no approved build location was supplied, so the artefact could not be required to be a build output of this run -- provenance is UNAVAILABLE, not valid');
  }

  need(r.schema === BUILD_POINTER_SCHEMA,
    `pointer schema is ${JSON.stringify(r.schema)}, this consumer requires ${BUILD_POINTER_SCHEMA}`);
  need(r.cargoSucceeded === true,
    'the pointer does not record a successful cargo build');
  need(typeof r.runId === 'string' && r.runId.length > 0,
    'the pointer carries no run identity, so it cannot be told apart from a previous run\'s');
  need(typeof r.exe === 'string' && r.exe.length > 0,
    'the pointer names no executable');
  need(typeof r.exeSha256 === 'string' && HEX64.test(r.exeSha256),
    `the recorded executable digest is not a SHA-256: ${JSON.stringify(r.exeSha256)}`);
  need(Number.isInteger(r.exeBytes) && r.exeBytes > 0,
    `the recorded executable size is not a positive integer: ${JSON.stringify(r.exeBytes)}`);
  need(typeof r.sourceTreeDigest === 'string' && HEX64.test(r.sourceTreeDigest),
    `the recorded source fingerprint is not a SHA-256: ${JSON.stringify(r.sourceTreeDigest)}`);
  // CYCLE 27: and it must not be the digest OF NOTHING. The producer now
  // refuses to emit this, but a pointer written by an older producer, or by
  // hand, can still carry it -- and if BOTH sides carried it they would
  // agree with each other about a source neither had read. Fail closed on
  // the value itself, so the agreement cannot happen.
  need(r.sourceTreeDigest !== EMPTY_TREE_SHA256,
    `the recorded source fingerprint is the SHA-256 of an empty byte string -- a digest of nothing identifies no source tree`);

  // ===== CYCLE 27: THE RECORD MUST BE COMPLETE ========================
  //
  // A real publish writes every one of these. The reviewer's counterexample
  // carried none of them, and Cycle 26 printed the evidence -- "profile
  // undefined", "fresh NOT GUARANTEED", "written undefined by pid undefined"
  // -- on the same screen as "verdict VALID". The incompleteness was
  // DISPLAYED AND NOT ACTED ON, which is worse than not having looked.
  if (!pointerMutations.NoRecordCompleteness) {
    need(typeof r.profile === 'string' && r.profile.length > 0,
      `the pointer records no build profile: ${JSON.stringify(r.profile)} -- a release and a debug artefact are not interchangeable`);
    need(Array.isArray(r.features),
      `the pointer records no feature list: ${JSON.stringify(r.features)} -- the same source builds differently under different features`);
    need(Number.isInteger(r.sourceFileCount) && r.sourceFileCount > 0,
      `the pointer records no source file count: ${JSON.stringify(r.sourceFileCount)} -- a digest over zero files is a digest of nothing`);
    need(typeof r.cargoLockSha256 === 'string' && HEX64.test(r.cargoLockSha256),
      'the pointer records no Cargo.lock digest, so the dependency graph is unpinned');
    need(typeof r.cargoTomlSha256 === 'string' && HEX64.test(r.cargoTomlSha256),
      'the pointer records no Cargo.toml digest');
    need(typeof r.buildDir === 'string' && r.buildDir.length > 0,
      `the pointer records no build directory: ${JSON.stringify(r.buildDir)} -- there is then nothing to check the artefact's location against`);
    need(r.freshArtefactGuaranteed === true,
      'the pointer does not guarantee a fresh artefact: the executable was not removed before the build, so a previous build\'s file could be standing in for this one');
    need(typeof r.writtenUtc === 'string' && !Number.isNaN(Date.parse(r.writtenUtc)),
      `the pointer carries no usable publish time: ${JSON.stringify(r.writtenUtc)}`);
    need(Number.isInteger(r.writerPid) && r.writerPid > 0,
      `the pointer carries no writer pid: ${JSON.stringify(r.writerPid)}`);
  }

  // ----- what THIS run expects -----
  if (expect.runId !== undefined && !pointerMutations.NoRunIdentity) {
    need(r.runId === expect.runId,
      `the pointer belongs to run ${JSON.stringify(r.runId)}, not to this run ${JSON.stringify(expect.runId)} -- it was retained from an earlier invocation`);
  }
  if (expect.sourceTreeDigest !== undefined) {
    need(r.sourceTreeDigest === expect.sourceTreeDigest,
      `the pointer was built from source ${String(r.sourceTreeDigest).slice(0, 16)}..., this run's source is ${String(expect.sourceTreeDigest).slice(0, 16)}...`);
  }
  if (expect.cargoLockSha256 !== undefined) {
    need(r.cargoLockSha256 === expect.cargoLockSha256, 'the pointer\'s Cargo.lock digest is not this run\'s');
  }
  if (expect.cargoTomlSha256 !== undefined) {
    need(r.cargoTomlSha256 === expect.cargoTomlSha256, 'the pointer\'s Cargo.toml digest is not this run\'s');
  }
  if (expect.profile !== undefined) {
    need(r.profile === expect.profile, `the pointer is a ${r.profile} build, this run expects ${expect.profile}`);
  }
  if (expect.features !== undefined) {
    const want = [...expect.features].sort().join(',');
    const got = [...(r.features ?? [])].sort().join(',');
    need(want === got, `the pointer's features are [${got}], this run expects [${want}]`);
  }

  // ===== CYCLE 27: THE APPROVED LOCATION BOUNDARY =====================
  //
  // THE SECOND REPRODUCED DEFECT, and it is independent of the first. With
  // the run identity CORRECT and the source digest CORRECT -- every supplied
  // expectation satisfied, 11 fields checked -- a 26-byte ASCII file named
  // `veltris-node.exe` in a directory called `not-a-build-dir\release` was
  // accepted as the build artefact. Nothing in the schema or the validator
  // had any concept of where a build output may live.
  //
  // TWO CONTAINMENTS, NOT ONE. The artefact must be inside the build
  // directory the record itself declares, AND that directory must be inside
  // the approved root this run supplies. Checking only the second would let a
  // record name the approved root and park the file anywhere beneath it;
  // checking only the first would let a record declare its own root.
  if (!pointerMutations.NoLocationBoundary) {
    if (typeof expect.buildRoot === 'string' && expect.buildRoot.length > 0) {
      need(pathIsInside(r.buildDir, expect.buildRoot),
        `the pointer's build directory ${JSON.stringify(r.buildDir)} is not inside this run's approved build location ${JSON.stringify(expect.buildRoot)}`);
      need(pathIsInside(r.exe, expect.buildRoot),
        `the artefact ${JSON.stringify(r.exe)} is not inside this run's approved build location ${JSON.stringify(expect.buildRoot)} -- it is not an output of this build`);
    }
    // AND THE BUILD DIRECTORY MUST HAVE THE PRODUCER'S OWN FORM.
    //
    // THIS IS THE CHECK THAT ACTUALLY KILLS THE RECOVERED COUNTEREXAMPLE,
    // and without it the containment above buys nothing. The producer's
    // approved root is %LOCALAPPDATA%\\Veltris and its build directories are
    // named nlb-<16 hex of the source key>. The independent reviewer planted
    // its stand-in at %LOCALAPPDATA%\\Veltris\\nlb-none\\release\\ -- INSIDE
    // that root. A containment test against the root alone therefore ACCEPTS
    // the reviewer's own artefact. The leaf form does not: "nlb-none" is not
    // nlb- followed by sixteen hex digits.
    //
    // The caller supplies the form, because only the caller knows what its
    // producer names things.
    if (typeof expect.buildDirLeaf === 'string' && expect.buildDirLeaf.length > 0) {
      let leaf = '';
      try { leaf = basename(resolve(String(r.buildDir ?? ''))); } catch { leaf = ''; }
      let re = null;
      try { re = new RegExp(expect.buildDirLeaf); } catch { re = null; }
      need(re !== null && re.test(leaf),
        `the pointer's build directory is named ${JSON.stringify(leaf)}, which is not the form this run's producer creates (${expect.buildDirLeaf}) -- it was not made by this build`);
    }
    if (typeof r.buildDir === 'string' && r.buildDir.length > 0) {
      need(pathIsInside(r.exe, r.buildDir),
        `the artefact ${JSON.stringify(r.exe)} is not inside the build directory the pointer itself declares, ${JSON.stringify(r.buildDir)}`);
    }
  }

  // ----- and the artefact itself, as it is NOW -----
  if (recheckArtefact) {
    if (typeof r.exe !== 'string' || !r.exe.length) {
      checked += 1;
      reasons.push('cannot recheck the artefact: the pointer names no executable');
    } else if (!existsSync(r.exe)) {
      checked += 1;
      reasons.push(`the executable the pointer names is not on disk: ${r.exe}`);
    } else {
      let st = null;
      try { st = statSync(r.exe); } catch (err) {
        reasons.push(`the executable could not be examined: ${String(err && err.message ? err.message : err)}`);
      }
      if (st) {
        need(st.size === r.exeBytes,
          `the executable on disk is ${st.size} bytes, the pointer records ${r.exeBytes} -- it is not the file that was built`);
        const now = fileDigest(r.exe);
        need(now === r.exeSha256,
          `the executable on disk digests to ${String(now).slice(0, 16)}..., the pointer records ${String(r.exeSha256).slice(0, 16)}... -- it was replaced after the pointer was published`);
      }
    }
  }

  return {
    ok: reasons.length === 0,
    state: reasons.length === 0 ? 'valid' : 'rejected',
    reasons,
    record: r,
    checked,
  };
}

/** Lines a suite can print so its transcript says what the pointer claimed. */
export function pointerLines(result) {
  const r = result.record;
  if (!r) return [`build-pointer          UNUSABLE: ${result.reasons.join('; ')}`];
  return [
    `build-pointer run-id   ${r.runId}`,
    `build-pointer exe      ${r.exe}`,
    `build-pointer exe-sha  ${r.exeSha256}`,
    `build-pointer exe-size ${r.exeBytes}`,
    `build-pointer source   ${r.sourceTreeDigest}  (${r.sourceFileCount} files)`,
    `build-pointer profile  ${r.profile}  features ${(r.features ?? []).join(',') || '(none)'}`,
    `build-pointer fresh    ${r.freshArtefactGuaranteed ? 'yes (artefact removed before build)' : 'NOT GUARANTEED'}`,
    `build-pointer written  ${r.writtenUtc}  by pid ${r.writerPid}`,
    `build-pointer verdict  ${result.ok ? 'VALID' : 'REJECTED'}  (${result.checked} fields checked)`,
    ...(result.ok ? [] : result.reasons.map((x) => `build-pointer reason   ${x}`)),
  ];
}
