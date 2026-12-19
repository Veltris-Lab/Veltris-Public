// ===== CYCLE 24, PRIORITY 4: THE STALE-BINARY DETECTOR, CALLABLE FROM
// POWERSHELL =====
//
// WHY THIS FILE EXISTS. The authorized correction says, in terms: "Reuse the
// existing stale-binary detector in the lifecycle suite." That detector is
// `buildWithIdentity` in build-identity.mjs -- the one BI3xx proves catches
// the exact fault Cycle 23 hit ("cargo fails, and a stale exe survives",
// BI310/BI313/BI314). The lifecycle suite is PowerShell and cannot import an
// ES module, so the choice was between calling the detector and writing a
// second one in another language.
//
// A SECOND IMPLEMENTATION IS NOT A REUSE. It would have its own bugs, it
// would drift, and BI3xx would go on proving things about the copy nobody
// runs. This shim is twenty lines of marshalling and holds NO policy: every
// decision -- cargo's exit code before the file's existence, the digest after
// the build, the throw rather than a stale path -- stays in the module BI3xx
// tests.
//
// CONTRACT. argv[2] is a JSON object of buildWithIdentity's arguments.
// Exactly one JSON object is printed on stdout, with `ok` true or false, and
// the process exit code is 0 or 1 to match. A failure carries cargo's REAL
// exit code, its stdout and its stderr as separate string fields -- not a
// formatted message -- because Cycle 23 lost a build failure's cause to a
// formatting defect in the caller, and a structured field cannot be
// collapsed into "System.Object[]" by a string operator.

// ===== CYCLE 25, PRIORITY 1 =====
//
// THE SHIM NOW CARRIES THE POINTER TOO, and for the same reason it carried
// the build: the alternative was a second implementation in PowerShell.
//
// THE ORDER MATTERS AND IS THE POINT. `build` INVALIDATES THE POINTER BEFORE
// CARGO RUNS, not after a failure. Invalidating after a failure still leaves
// a window -- a crash, a timeout, a killed process between the two -- in
// which the previous run's pointer is live and names a binary this run did
// not build. Removing it first means the only way a pointer exists at all is
// that THIS run published one, and publication is the last thing that
// happens.
//
// STILL NO POLICY HERE. Every decision stays in build-identity.mjs, which is
// what the BI suite tests.

import {
  buildWithIdentity, identityLines,
  publishBuildPointer, validateBuildPointer, invalidateBuildPointer, pointerLines,
  treeDigest, fileDigest,
} from './build-identity.mjs';
import { existsSync } from 'node:fs';

// The SHA-256 of zero bytes. Named so the guard below reads as a statement
// about meaning rather than as a magic constant.
const EMPTY_SHA256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';
import { join } from 'node:path';

function emit(obj, code) {
  process.stdout.write(JSON.stringify(obj, null, 2) + '\n');
  process.exit(code);
}

let spec;
try {
  spec = JSON.parse(process.argv[2] ?? '{}');
} catch (e) {
  emit({ ok: false, stage: 'spec', error: `argv[2] is not JSON: ${e.message}` }, 1);
}

const { mode = 'build', crateDir, bin, pointerPath, runId, expect, ...opts } = spec;

// ----- MODE: invalidate -------------------------------------------------
if (mode === 'invalidate') {
  if (!pointerPath) emit({ ok: false, stage: 'spec', error: 'pointerPath is required to invalidate' }, 1);
  const r = invalidateBuildPointer(pointerPath);
  emit({ ok: r.ok, stage: 'invalidate', ...r }, r.ok ? 0 : 1);
}

// ----- MODE: sourcedigest -----------------------------------------------
//
// The source fingerprint of a crate, computed by the SAME function the build
// records, so a consumer can bind a pointer to the tree this run was pointed
// at. Two implementations of "the source digest" is how two honest components
// come to disagree about whether they are looking at the same code.
if (mode === 'sourcedigest') {
  if (!crateDir) emit({ ok: false, stage: 'spec', error: 'crateDir is required' }, 1);
  const srcRoot = join(crateDir, 'src');
  if (!existsSync(srcRoot)) {
    emit({ ok: false, stage: 'sourcedigest', error: `no src directory under ${crateDir}` }, 1);
  }
  const tree = treeDigest(srcRoot);
  // ===== CYCLE 27, PRIORITY 1: A FINGERPRINT OF NOTHING IS NOT A
  //       FINGERPRINT ======================================================
  //
  // WHAT THIS RETURNED BEFORE, on a src/ holding no .rs, .toml or .lock file
  // at all:
  //
  //     "ok": true,
  //     "sourceTreeDigest": "e3b0c442...b7852b855",   <- SHA-256 of ""
  //     "sourceFileCount": 0
  //
  // The selector adopted that as this run's expectation, the consumer
  // compared the pointer against it and AGREED, and the transcript printed
  // "build provenance VERIFIED". Both halves agreed and the agreement was
  // vacuous: the artefact was bound to the digest of an empty byte string.
  //
  // This is the directive's required negative test -- "source tree contains
  // zero readable source files" -- and the shipped code answered it with
  // success. An empty fingerprint is now an EXPLICIT FAILURE with a
  // diagnosis that names the count, because a caller that cannot be told
  // what the source is must be told that, not handed a plausible hex string.
  if (!Number.isInteger(tree.count) || tree.count === 0) {
    emit(
      {
        ok: false,
        stage: 'sourcedigest',
        crateDir,
        sourceFileCount: tree.count,
        error:
          `the source tree under ${srcRoot} contains zero readable source files, so its ` +
          `fingerprint would be the SHA-256 of nothing (${tree.digest.slice(0, 16)}...). ` +
          `A digest over 0 files binds an artefact to no source at all. Provenance is ` +
          `UNAVAILABLE, not established.`,
      },
      1
    );
  }
  if (tree.digest === EMPTY_SHA256) {
    emit(
      {
        ok: false,
        stage: 'sourcedigest',
        crateDir,
        sourceFileCount: tree.count,
        error:
          `the source fingerprint is the SHA-256 of the empty byte string over ` +
          `${tree.count} file(s); it cannot identify a source tree. Provenance is UNAVAILABLE.`,
      },
      1
    );
  }
  emit(

    {
      ok: true,
      stage: 'sourcedigest',
      crateDir,
      sourceTreeDigest: tree.digest,
      sourceFileCount: tree.count,
      cargoLockSha256: fileDigest(join(crateDir, 'Cargo.lock')),
      cargoTomlSha256: fileDigest(join(crateDir, 'Cargo.toml')),
    },
    0
  );
}

// ----- MODE: validate ---------------------------------------------------
if (mode === 'validate') {
  if (!pointerPath) emit({ ok: false, stage: 'spec', error: 'pointerPath is required to validate' }, 1);
  const r = validateBuildPointer({ pointerPath, expect: expect ?? {} });
  emit(
    {
      ok: r.ok,
      stage: 'validate',
      state: r.state,
      // REASONS AS A LIST OF STRINGS, and ALSO pre-joined. PowerShell 5.1
      // renders a string array as "System.Object[]" the moment it is used in
      // a string context, which is exactly how Cycle 23 lost a build
      // failure's cause. The caller gets both and cannot lose it by accident.
      reasons: r.reasons,
      reasonText: r.reasons.join(' | '),
      checked: r.checked,
      record: r.record,
      lines: pointerLines(r),
    },
    r.ok ? 0 : 1
  );
}

// ----- MODE: build ------------------------------------------------------
if (!crateDir || !bin) {
  emit({ ok: false, stage: 'spec', error: 'crateDir and bin are both required' }, 1);
}

// REQUIREMENT 8, DONE FIRST. See the note at the top of this file: the
// pointer is cleared BEFORE cargo runs, so no failure path -- including a
// crash or a timeout that reaches no catch block -- can leave a previous
// run's pointer live.
let invalidated = null;
if (pointerPath) {
  invalidated = invalidateBuildPointer(pointerPath);
  if (!invalidated.ok) {
    emit(
      {
        ok: false,
        stage: 'invalidate',
        error:
          `the previous build pointer could not be invalidated, so a stale pointer ` +
          `could survive this run: ${invalidated.reason}`,
        pointerPath,
        ...invalidated,
      },
      1
    );
  }
}

try {
  const id = buildWithIdentity(crateDir, bin, opts);
  let pointer = null;
  if (pointerPath) {
    if (!runId) {
      emit({ ok: false, stage: 'publish', error: 'runId is required when pointerPath is given', identity: id }, 1);
    }
    try {
      pointer = publishBuildPointer({ pointerPath, identity: id, runId, buildDir: opts.targetDir ?? null });
    } catch (pe) {
      // A PUBLICATION FAILURE IS A RUN FAILURE. The build succeeded, but
      // nothing downstream may use it, and the pointer must not be left in
      // whatever state the failure found it in.
      const cleanup = invalidateBuildPointer(pointerPath);
      emit(
        {
          ok: false,
          stage: 'publish',
          error: pe.message,
          identity: id,
          lines: identityLines(id),
          pointerPath,
          pointerCleanedUp: cleanup.ok,
        },
        1
      );
    }
  }
  emit(
    {
      ok: true,
      identity: id,
      lines: [...identityLines(id), ...(pointer ? [`build-pointer published ${pointerPath}`, `build-pointer run-id   ${pointer.runId}`] : [])],
      pointer,
      pointerPath: pointerPath ?? null,
      pointerInvalidatedFirst: invalidated ? invalidated.ok : null,
    },
    0
  );
} catch (e) {
  emit(
    {
      ok: false,
      stage: 'build',
      error: e.message,
      // THE THREE THINGS THE DIRECTIVE NAMES, each on its own.
      cargoExit: e.cargoExit ?? null,
      stdout: e.stdout ?? '',
      stderr: e.stderr ?? '',
      cargoArgs: e.cargoArgs ?? null,
      // AND THE TRAP, STATED: the executable may well be sitting there. That
      // is not evidence of anything and the caller must not read it as such.
      exePath: e.exePath ?? null,
      exeExisted: e.exeExisted ?? null,
      // CYCLE 25: and that no pointer survives this failure. The invalidation
      // happened before cargo ran, so this is a statement about the world,
      // not a promise about a cleanup that may not have run.
      pointerPath: pointerPath ?? null,
      pointerInvalidatedFirst: invalidated ? invalidated.ok : null,
      pointerPresentNow: pointerPath ? existsSync(pointerPath) : null,
      artefactRemovalFailed: e.artefactRemovalFailed ?? false,
    },
    1
  );
}
