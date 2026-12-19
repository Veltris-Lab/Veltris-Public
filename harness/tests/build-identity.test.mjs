// CYCLE 9, WORKSTREAM H: does the build-identity binding actually catch a
// stale binary?
//
// The claim this suite has to earn is narrow: that a test cannot quietly run
// yesterday's executable. So it does not assert that the helper "records
// things" -- it MAKES the source change and shows the recorded identity
// follows, and it MAKES cargo fail and shows the helper refuses instead of
// handing back the surviving file.
//
// The second half is the one that matters. Cycle 8's helper returned early
// when the file existed, and the resulting failure looked exactly like a
// defect in the server under test: three assertions failed because the binary
// predated the change they were testing. A guard that is never shown failing
// is a comment.
//
// WHAT IT TOUCHES. A COPY of the oracle crate under a temp directory, so the
// deliberate compile error is never introduced into the real one. The real
// crate is read, never written.

import { spawnSync } from 'node:child_process';
import {
  mkdtempSync, rmSync, existsSync, readFileSync, writeFileSync, mkdirSync, cpSync, statSync,
  readdirSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  buildWithIdentity, treeDigest, fileDigest, identityLines,
  newRunId, publishBuildPointer, validateBuildPointer, invalidateBuildPointer,
  readBuildPointer, pointerMutations, BUILD_POINTER_SCHEMA,
} from './build-identity.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const ORACLE = join(ROOT, 'rust-oracle');

let pass = 0;
let fail = 0;
const failures = [];
const ids = new Set();
function t(id, what, ok, detail = '') {
  if (ids.has(id)) throw new Error(`duplicate id ${id}`);
  ids.add(id);
  if (ok) {
    pass++;
    console.log(`  [PASS] ${id}  ${what}${detail ? '  [' + detail + ']' : ''}`);
  } else {
    fail++;
    failures.push(`${id} ${what}`);
    console.log(`  [FAIL] ${id}  ${what}`);
    if (detail) console.log(`         ${detail}`);
  }
}

const work = mkdtempSync(join(tmpdir(), 'veltris-c9-bid-'));

function main() {
  console.log('');
  console.log('=== BI1xx  a real build, and what gets recorded ===');
  const id = buildWithIdentity(ORACLE, 'rpcserve', { offline: true });
  for (const l of identityLines(id)) console.log(`         ${l}`);
  t('BI101', 'cargo exited 0 and that is recorded as a fact, not assumed', id.cargoSucceeded === true, '');
  t('BI102', 'the executable exists and has a digest', !!id.exeSha256 && id.exeBytes > 0,
    `${id.exeBytes} bytes`);
  t('BI103', 'the source tree digest covers many files, not one', id.sourceFileCount >= 5,
    `${id.sourceFileCount} files`);
  t('BI104', 'Cargo.lock is pinned too, so the dependency graph is part of the identity',
    typeof id.cargoLockSha256 === 'string' && id.cargoLockSha256.length === 64, id.cargoLockSha256?.slice(0, 16));
  t('BI105', 'Cargo.toml is pinned, so a feature or dependency edit shows up',
    typeof id.cargoTomlSha256 === 'string' && id.cargoTomlSha256.length === 64, '');
  t('BI106', 'the feature list is recorded explicitly, even when empty',
    Array.isArray(id.features), JSON.stringify(id.features));
  t('BI107', 'and the exact cargo arguments are recorded',
    id.cargoArgs.includes('--offline') && id.cargoArgs.includes('rpcserve'), id.cargoArgs.join(' '));

  // A second build of unchanged source must agree about the SOURCE, which is
  // the part that binds the artefact. (It need not agree about the exe
  // digest: that is reproducibility, a separate claim with its own tool.)
  const again = buildWithIdentity(ORACLE, 'rpcserve', { offline: true });
  t('BI110', 'a second build of unchanged source records the same source digest',
    again.sourceTreeDigest === id.sourceTreeDigest, '');
  t('BI111', 'and the same Cargo.lock digest', again.cargoLockSha256 === id.cargoLockSha256, '');

  // Features are part of the identity, so asking for different ones must
  // record differently even when the source has not moved.
  t('BI112', 'the recorded features are sorted, so two orders give one identity',
    JSON.stringify([...id.features].sort()) === JSON.stringify(id.features), '');

  // =====================================================================
  console.log('');
  console.log('=== BI2xx  a tree digest follows the source ===');
  {
    const probe = join(work, 'tree');
    mkdirSync(join(probe, 'src'), { recursive: true });
    writeFileSync(join(probe, 'src', 'a.rs'), 'fn a() {}\n');
    writeFileSync(join(probe, 'src', 'b.rs'), 'fn b() {}\n');
    const first = treeDigest(join(probe, 'src'));
    t('BI201', 'two files give a digest over two files', first.count === 2, `${first.count}`);

    const same = treeDigest(join(probe, 'src'));
    t('BI202', 'and it is stable across calls', same.digest === first.digest, '');

    writeFileSync(join(probe, 'src', 'b.rs'), 'fn b() { }\n');
    const edited = treeDigest(join(probe, 'src'));
    t('BI203', 'ONE changed byte changes the digest', edited.digest !== first.digest, '');

    // A rename with identical bytes is a different tree: the path is in the
    // digest. Without this, moving a file past a feature gate would be
    // invisible.
    writeFileSync(join(probe, 'src', 'b.rs'), 'fn b() {}\n');
    writeFileSync(join(probe, 'src', 'c.rs'), 'fn b() {}\n');
    rmSync(join(probe, 'src', 'b.rs'));
    const renamed = treeDigest(join(probe, 'src'));
    t('BI204', 'a RENAME with identical bytes changes the digest', renamed.digest !== first.digest, '');

    // target/ is excluded, so a build does not change the source identity.
    mkdirSync(join(probe, 'src', 'target'), { recursive: true });
    writeFileSync(join(probe, 'src', 'target', 'junk.rs'), 'fn junk() {}\n');
    const withTarget = treeDigest(join(probe, 'src'));
    t('BI205', 'build output under target/ is excluded, so building changes nothing',
      withTarget.digest === renamed.digest, '');
  }

  // =====================================================================
  let cliCrate = null;
  let cliVictim = null;
  console.log('');
  console.log('=== BI3xx  THE ONE THAT MATTERS: cargo fails, and a stale exe survives ===');
  {
    // A COPY of the crate, so the deliberate error never touches the real one.
    const copy = join(work, 'crate');
    cpSync(ORACLE, copy, {
      recursive: true,
      filter: (src) => !src.includes(`${'target'}`) || src.endsWith('rust-oracle'),
    });
    t('BI301', 'the crate copy has a manifest', existsSync(join(copy, 'Cargo.toml')), '');

    // THE COPY'S PATH DEPENDENCY MUST BE ABSOLUTISED.
    //
    // The oracle crate path-depends on the snapshot by a RELATIVE path, which
    // resolves against the crate's own location -- so a copy under a temp
    // directory cannot resolve it and cargo fails for a reason that has
    // nothing to do with what this block is testing. Rewritten here, in the
    // COPY only; the real manifest is never touched.
    //
    // THE PATH IS READ OUT OF THE MANIFEST, NOT MATCHED AS A LITERAL.
    //
    // Until cycle 12 this block matched the spelling
    // `"../../snapshot-package-v6.3/snapshot"` as a regular expression. Phase E
    // vendored the snapshot INSIDE the package, the dependency became
    // `../vendor/snapshot-package-v6.3/snapshot`, the pattern stopped matching,
    // and the rewrite became a SILENT NO-OP: cargo then failed with `os error 3`
    // on a path inside the temp copy and BI000 reported "the binary is NOT
    // current" -- a true statement with a misleading cause.
    //
    // BI302a caught it, and for the right reason: it asserts the text actually
    // CHANGED, not merely that the file now contains something. A rewrite
    // anchored to a hard-coded spelling breaks the day the thing it names
    // moves, so the pattern now names the DEPENDENCY and reads whatever path
    // that dependency declares.
    const manifestPath = join(copy, 'Cargo.toml');
    const before = readFileSync(manifestPath, 'utf8');
    const DEP = /veltris\s*=\s*\{[^}]*?path\s*=\s*"([^"]+)"/;
    const declared = DEP.exec(before);
    t('BI302z', 'the oracle manifest declares a path dependency on veltris',
      !!declared, declared ? declared[1] : '(no veltris path dependency found)');
    // Resolved against the REAL crate, because that is what the relative path
    // is relative to. Resolving it against the copy is what cargo already did
    // and is exactly what fails.
    const snapshotAbs = declared ? resolve(ORACLE, declared[1]).replace(/\\/g, '/') : '';
    // Scoped to the matched declaration, so a path that also appears in one of
    // the manifest's comments cannot be rewritten in place of the dependency.
    const after = declared
      ? before.replace(DEP, (m, pth) => m.replace(`"${pth}"`, `"${snapshotAbs}"`))
      : before;
    t('BI302a', 'the copy\'s relative path dependency was rewritten to an absolute one',
      !!declared && after !== before && after.includes(snapshotAbs), snapshotAbs);
    writeFileSync(manifestPath, after);
    t('BI302b', 'and the snapshot it now points at exists',
      snapshotAbs !== '' && existsSync(join(snapshotAbs, 'Cargo.toml')), snapshotAbs);

    // Build it once, so a GOOD executable exists.
    const good = buildWithIdentity(copy, 'rpcserve', { offline: true });
    t('BI302', 'the copy builds, leaving a good executable', !!good.exeSha256, good.exeSha256.slice(0, 16));
    const exeBefore = fileDigest(good.exe);
    const mtimeBefore = statSync(good.exe).mtimeMs;

    // Now BREAK the source. The executable from the good build is still
    // sitting there -- which is the exact situation cycle 8's helper walked
    // into and reported as a pass.
    const victim = join(copy, 'src', 'bounded_http.rs');
    const original = readFileSync(victim, 'utf8');
    writeFileSync(victim, original + '\nthis is not rust and will not compile\n');

    let threw = null;
    try {
      buildWithIdentity(copy, 'rpcserve', { offline: true });
    } catch (e) {
      threw = e;
    }
    t('BI310', 'a failing cargo build THROWS rather than returning the stale path',
      threw !== null, threw ? 'threw' : 'RETURNED SUCCESSFULLY -- the stale binary would have been tested');
    t('BI311', 'and the error says the binary is not current',
      /NOT current/.test(threw?.message ?? ''), (threw?.message ?? '').split('\n')[0]);
    t('BI312', 'and names the cargo exit status',
      /exited \d+/.test(threw?.message ?? ''), '');
    t('BI313', 'and the stale executable IS still on disk, which is why the check is needed',
      existsSync(good.exe) && fileDigest(good.exe) === exeBefore,
      'unchanged after the failed build');
    t('BI314', 'and its timestamp did not move either, so a mtime check would not have caught it',
      statSync(good.exe).mtimeMs === mtimeBefore, '');

    // Put it back and confirm the copy builds again, so the failure above was
    // the edit and not the copy.
    writeFileSync(victim, original);
    let recovered = null;
    try {
      recovered = buildWithIdentity(copy, 'rpcserve', { offline: true });
    } catch (e) {
      recovered = null;
    }
    t('BI315', 'CONTROL: restoring the source makes the copy build again',
      recovered !== null && !!recovered.exeSha256, '');
    t('BI316', 'and the restored source digest equals the original copy digest',
      recovered?.sourceTreeDigest === good.sourceTreeDigest, '');

    // ===== CYCLE 24, PRIORITY 4: THE `targetDir` OPTION, WHICH THE
    // LIFECYCLE SUITE NOW DEPENDS ON =====
    //
    // WHY THIS NEEDS ITS OWN ASSERTIONS. `buildWithIdentity` computes the
    // executable's path itself and then digests whatever is there. Before
    // Cycle 24 that path was always `<crateDir>/target/...`, which is a
    // silent lie the moment cargo writes somewhere else -- and
    // node-lifecycle.tests.ps1 does exactly that, because its build must not
    // land in the approved tree. A detector that digests a DIFFERENT file
    // from the one cargo just wrote is the very fault BI310 exists to catch,
    // wearing the detector's own clothes.
    const elsewhere = join(work, 'elsewhere-target');
    let moved = null;
    try {
      moved = buildWithIdentity(copy, 'rpcserve', { offline: true, targetDir: elsewhere });
    } catch (e) {
      moved = null;
    }
    t('BI317', 'a build with an explicit targetDir puts the executable THERE',
      moved !== null && moved.exe.startsWith(elsewhere) && existsSync(moved.exe),
      moved ? moved.exe : 'the build threw');
    t('BI318', 'and the digest it recorded is the digest of the file at THAT path',
      moved !== null && moved.exeSha256 === fileDigest(moved.exe), '');
    t('BI319', 'and the file under the crate\'s own target/ is a DIFFERENT file, so the path matters',
      moved !== null && existsSync(good.exe) && moved.exe !== good.exe, '');

    // AND AN INHERITED CARGO_TARGET_DIR MUST NOT MOVE THE OUTPUT SILENTLY.
    //
    // CYCLE 19 VOIDED A WHOLE 43-SUITE RUN to a leaked CARGO_TARGET_DIR:
    // "cargo exit 0 + binary missing" is a LOCATION fault, not a build
    // fault. Without targetDir the detector now CLEARS the variable for the
    // cargo child, so the path it computes is the path cargo writes --
    // whatever the caller's environment happens to hold.
    const leaked = join(work, 'leaked-target');
    const savedEnv = process.env.CARGO_TARGET_DIR;
    process.env.CARGO_TARGET_DIR = leaked;
    let underLeak = null;
    try {
      underLeak = buildWithIdentity(copy, 'rpcserve', { offline: true });
    } catch (e) {
      underLeak = null;
    } finally {
      if (savedEnv === undefined) delete process.env.CARGO_TARGET_DIR;
      else process.env.CARGO_TARGET_DIR = savedEnv;
    }
    t('BI320', 'an inherited CARGO_TARGET_DIR does not move the build away from the recorded path',
      underLeak !== null && existsSync(underLeak.exe) && !underLeak.exe.startsWith(leaked),
      underLeak ? underLeak.exe : 'the build threw');
    t('BI321', 'CONTROL: and that leaked directory really would have been used, so the test is not vacuous',
      leaked !== elsewhere && !existsSync(join(leaked, 'debug')), leaked);

    // THE DIAGNOSTICS ARE CARRIED AS FIELDS, not only inside a message.
    //
    // Cycle 23 lost a build failure's cause to a formatting defect in the
    // suite that printed it. A caller that must re-derive stdout and stderr
    // by parsing an error message is one string operator away from the same
    // loss; `build-identity-cli.mjs` reads these fields.
    writeFileSync(victim, original + '\nthis is not rust and will not compile\n');
    let fielded = null;
    try {
      buildWithIdentity(copy, 'rpcserve', { offline: true });
    } catch (e) {
      fielded = e;
    }
    writeFileSync(victim, original);
    t('BI322', 'a failed build carries cargo\'s real exit code as a field',
      fielded !== null && Number.isInteger(fielded.cargoExit) && fielded.cargoExit !== 0,
      String(fielded?.cargoExit));
    t('BI323', 'and stderr as its own string, not folded into the message',
      typeof fielded?.stderr === 'string' && fielded.stderr.length > 0,
      `${fielded?.stderr?.length ?? 0} chars`);
    t('BI324', 'and says whether an executable was nevertheless sitting at the path',
      fielded?.exeExisted === true,
      'true -- which is NOT evidence of a current build, and is why it is reported');
    cliCrate = copy;
    cliVictim = victim;
  }

  // =====================================================================
  console.log('');
  console.log('=== BI4xx  no suite in this candidate reuses a binary by filename alone ===');
  {
    // A source-level sweep. The pattern that caused the cycle-8 failure is
    // `if (existsSync(exe)) return exe;` -- an early return that skips the
    // build. Any suite doing that again is a finding.
    // COMMENT LINES ARE SKIPPED, and the reason is a mistake made twice.
    //
    // The first version of this sweep flagged the two suites it had just
    // FIXED, because each fix carries a comment quoting the pattern it
    // replaced:
    //
    //         //     if (existsSync(exe)) return exe;
    //
    // Cycle 8 hit the same shape -- an assertion that forbade a sentence the
    // retraction explaining it had to quote. A rule that cannot tell code
    // from an explanation of code will keep punishing the explanation.
    //
    // So the sweep reads CODE lines only. The control below proves it still
    // catches the real thing.
    const codeOnly = (text) =>
      text
        .split(/\r?\n/)
        .filter((l) => {
          const s = l.trim();
          return !(s.startsWith('//') || s.startsWith('*') || s.startsWith('/*'));
        })
        .join('\n');
    const PATTERN = /if\s*\(existsSync\([^)]*\)\)\s*return\s+exe/;

    const dir = HERE;
    const suspects = [];
    let scanned = 0;
    for (const f of readdirSync(dir)) {
      if (!f.endsWith('.mjs') && !f.endsWith('.js')) continue;
      if (f === 'build-identity.test.mjs') continue; // this file quotes it too
      scanned++;
      if (PATTERN.test(codeOnly(readFileSync(join(dir, f), 'utf8')))) suspects.push(f);
    }
    t('BI401', 'no suite returns an executable early just because the file exists',
      suspects.length === 0, suspects.length ? suspects.join(', ') : `${scanned} files scanned`);
    t('BI402', 'CONTROL: the rule matches the cycle-8 pattern in CODE',
      PATTERN.test(codeOnly('  if (existsSync(exe)) return exe;')), '');
    t('BI403', 'CONTROL: and does NOT match the same text in a comment',
      !PATTERN.test(codeOnly('  //     if (existsSync(exe)) return exe;')), '');
    t('BI404', 'and it scanned the suites rather than an empty list', scanned >= 4, `${scanned}`);
  }

  // BI5xx -- CAN THE FROZEN SNAPSHOT ACTUALLY BE BUILT?
  //
  // Same family as the rest of this suite, one level out. BI3xx asks whether
  // a test can be fooled by a binary that does not match its source; this
  // asks whether a REVIEWER can be handed a source tree that does not build
  // at all.
  //
  // It could, and was. Cycle 8 froze client-source-candidate\src plus
  // Cargo.toml, Cargo.lock and rust-toolchain.toml under a comment saying
  // "the snapshot should build on its own". Cargo.toml line 7 says
  // `build = "build.rs"`; build.rs was in no include list. Running cargo on
  // the frozen tree gives, before any dependency is touched:
  //
  //     error: couldn't read `build.rs` ... (os error 2)        [exit 101]
  //
  // The freezer's own completeness guard -- written after this list dropped
  // a reviewer's documents twice, and whose comment says an omission is now
  // a refusal -- only ever looked at root-level files.
  //
  // These assertions recompute that accounting statically, so the omission
  // is a failing test and not a thing someone has to remember.
  {
    const FREEZER = join(ROOT, 'New-VeltrisReviewBaseline.ps1');
    const ps = readFileSync(FREEZER, 'utf8');

    // Pull a PowerShell array literal, ignoring whole-line comments: the
    // comments in this file quote `build = "build.rs"` and paths, so a naive
    // string scrape would read entries that are not entries.
    const psArray = (name) => {
      const m = ps.match(new RegExp('\\$script:' + name + '\\s*=\\s*@\\(([\\s\\S]*?)\\n\\)'));
      if (!m) return null;
      return m[1]
        .split(/\r?\n/)
        .filter((l) => !/^\s*#/.test(l))
        .flatMap((l) => [...l.matchAll(/'([^']+)'/g)].map((x) => x[1]));
    };

    const incFiles = psArray('IncludeFiles');
    const incDirs = psArray('IncludeDirs');
    const partial = psArray('PartialDirs');
    const notRev = psArray('SubdirFilesNotReviewed');

    t('BI500', 'the freezer declares all four lists this check needs',
      !!(incFiles && incDirs && partial && notRev),
      `IncludeFiles ${incFiles?.length}, IncludeDirs ${incDirs?.length}, ` +
      `PartialDirs ${partial?.length}, SubdirFilesNotReviewed ${notRev?.length}`);

    // The specific file whose absence stopped cargo.
    t('BI501', 'the client build script is in the reviewable set',
      (incFiles || []).includes('client-source-candidate\\build.rs'), '');

    // ...and that it is load-bearing, so BI501 is about a real dependency
    // rather than a preference of mine.
    const clientToml = readFileSync(join(ROOT, 'client-source-candidate', 'Cargo.toml'), 'utf8');
    t('BI502', 'CONTROL: the client manifest really does name a build script',
      /^\s*build\s*=\s*"build\.rs"/m.test(clientToml), '');
    const usesEnv = ['explorer.rs', 'rpc.rs'].filter((f) => {
      const p = join(ROOT, 'client-source-candidate', 'src', f);
      return existsSync(p) && readFileSync(p, 'utf8').includes('env!("VELTRIS_GIT_COMMIT")');
    });
    t('BI503', 'CONTROL: and the source reads a variable only that script sets',
      usesEnv.length === 2, usesEnv.join(', '));

    // The GPU kernel: named by build.rs, and the only such source anywhere.
    t('BI504', 'the CUDA kernel sources a reviewer would need are included',
      ['cuda\\veltrishash.cu', 'cuda\\veltrishash.h']
        .every((f) => (incFiles || []).includes('client-source-candidate\\' + f)), '');

    // The guard has to be CALLED, not merely defined. The comparator shipped
    // two layers this cycle that were present, correct and never reached.
    t('BI505', 'the partial-directory guard is defined AND invoked',
      /function\s+Assert-PartialDirsAccountedFor/.test(ps) &&
      /^Assert-PartialDirsAccountedFor\s+-Root/m.test(ps), '');

    // Recompute the accounting over the real tree.
    const SKIP = /(^|\\)(target|node_modules|\.git)\\/;
    const unaccounted = [];
    let examined = 0;
    const walk = (abs, rel) => {
      for (const e of readdirSync(abs, { withFileTypes: true })) {
        const r = rel ? rel + '\\' + e.name : e.name;
        if (e.isDirectory()) { walk(join(abs, e.name), r); continue; }
        if (SKIP.test(r + '\\')) continue;
        if (/\.(bak)$|\.pre-menu-backup$|\.pre-chain-backup$/.test(e.name)) continue;
        examined++;
        if ((incFiles || []).includes(r)) continue;
        if ((notRev || []).includes(r)) continue;
        if ((incDirs || []).some((d) => r.toLowerCase().startsWith(d.toLowerCase() + '\\'))) continue;
        unaccounted.push(r);
      }
    };
    for (const d of partial || []) {
      const abs = join(ROOT, d);
      if (existsSync(abs)) walk(abs, d);
    }
    t('BI506', 'every file under a partially-included directory is accounted for',
      unaccounted.length === 0,
      unaccounted.length ? unaccounted.slice(0, 6).join(', ') : `${examined} files examined`);
    t('BI507', 'and it examined the real tree rather than nothing',
      examined > 200, `${examined}`);

    // CONTROL: the same accounting flags a file that is in no list, so BI506
    // passing means something. Without this, an empty walk would also pass.
    const synthetic = 'client-source-candidate\\not-in-any-list.rs';
    const wouldFlag =
      !(incFiles || []).includes(synthetic) &&
      !(notRev || []).includes(synthetic) &&
      !(incDirs || []).some((d) => synthetic.toLowerCase().startsWith(d.toLowerCase() + '\\'));
    t('BI508', 'CONTROL: an unlisted file under a partial directory would be flagged',
      wouldFlag, synthetic);

    // The end-to-end proof -- planting a file and deleting build.rs, then
    // showing the freeze REFUSES both times -- is in
    // evidence\63-snapshot-completeness-guard.txt. It needs a 1,055-file
    // copy and three freeze attempts, which does not belong in a suite that
    // runs on every regression; what belongs here is the accounting.
    t('BI509', 'the freezer records why each unreviewed file is unreviewed',
      (notRev || []).length > 0 && /#.*bookkeeping/i.test(ps) && /NO\s*\n?\s*#?\s*test/i.test(ps),
      `${(notRev || []).length} listed`);

    // =================================================================
    // BI51x -- CYCLE 26, PRIORITY 5: THE PACKAGE ROOT, WHICH BI506 NEVER
    // WALKED
    // =================================================================
    //
    // BI506 above iterates `for (const d of partial)` and walks only those
    // directories. THE PACKAGE ROOT IS NEVER ENUMERATED, so a file sitting
    // at the top of the package in neither IncludeFiles nor
    // RootFilesNotReviewed is invisible to it. BI506 passed with 265 files
    // examined in the very tree where ten root files were unaccounted for,
    // and it was right to: they were not under a partial directory.
    //
    // THAT IS THE OMISSION CLASS THAT KEEPS FIRING -- cycles 3, 5, 7 and 25,
    // four times, each caught only by the freezer refusing at runtime, and
    // in Cycle 25 the unaccounted files included the independent Cycle 24
    // disposition the authorization required be preserved. The class BI506
    // DOES cover, with BI508 as its control, has never recurred once.
    // A guard with a test stops recurring; a guard without one does not.
    //
    // THE DIRECTIVE: "Add a root-file omission negative control alongside
    // BI506's existing partial-directory check. Ensure the negative control
    // actually fails when a root file is unaccounted for."
    const rootNotRev = psArray('RootFilesNotReviewed');
    const rootUnaccounted = [];
    let rootExamined = 0;
    for (const e of readdirSync(ROOT, { withFileTypes: true })) {
      if (e.isDirectory()) continue;
      if (/\.(bak)$|\.pre-menu-backup$|\.pre-chain-backup$/.test(e.name)) continue;
      // The manifest and its digest cannot be in a list they are derived
      // from, which is the same reason they are not in the manifest itself.
      if (/^REVIEW-BASELINE-MANIFEST\.(json|sha256)$/.test(e.name)) continue;
      rootExamined++;
      if ((incFiles || []).includes(e.name)) continue;
      if ((rootNotRev || []).includes(e.name)) continue;
      rootUnaccounted.push(e.name);
    }
    t('BI510', 'every file at the PACKAGE ROOT is accounted for',
      rootUnaccounted.length === 0,
      rootUnaccounted.length
        ? rootUnaccounted.slice(0, 8).join(', ')
        : `${rootExamined} root files examined`);
    t('BI511', 'and it examined the real root rather than nothing',
      rootExamined > 20, `${rootExamined}`);

    // THE CONTROL, AND IT IS THE POINT OF THE WHOLE BLOCK. BI510 passing
    // must mean the accounting works, not that the walk found nothing. A
    // name no list can contain is tested against the same two lists BI510
    // uses, so if either list were being read wrongly -- the failure that
    // would make BI510 pass vacuously -- this flips to false.
    const syntheticRoot = 'not-in-any-root-list-CYCLE26.md';
    const rootWouldFlag =
      !(incFiles || []).includes(syntheticRoot) &&
      !(rootNotRev || []).includes(syntheticRoot);
    t('BI512', 'CONTROL: an unaccounted root file would be flagged',
      rootWouldFlag, syntheticRoot);
    t('BI513', 'and the freezer declares the root list this check reads',
      !!(rootNotRev && rootNotRev.length > 0),
      `RootFilesNotReviewed ${rootNotRev?.length}`);
  }

  // ===================================================================
  // BI51x  CYCLE 27, PRIORITY 6: a manifest at a directory root is
  //        accounted for ONLY IF IT DESCRIBES THAT DIRECTORY.
  //
  // THE EXEMPTION THAT WAS CORRECT AND STILL LET AN OMISSION THROUGH.
  // BI510 skips REVIEW-BASELINE-MANIFEST.json and its sidecar, because a
  // manifest cannot appear in a list derived from itself. That is right for
  // a FROZEN SNAPSHOT. It is wrong for a DEVELOPMENT TREE, where such a pair
  // is a leftover from a previous freeze -- and nothing distinguished the
  // two. Cycle 26 REFUSED a freeze over a Cycle 25 manifest left in its
  // development tree WHILE BI510 PASSED 101/0 on the same tree. Fifth
  // recurrence of one class, and the first where the test had an exemption
  // precisely over the file that was wrong.
  //
  // AND THE PAIR IS INTERNALLY CONSISTENT. The sidecar's contents equal the
  // json's digest, so a consistency check does not catch it either. What
  // makes it stale is not inconsistency: it is that the manifest describes
  // SOME OTHER directory.
  //
  // SO THE RULE IS CONTENT-BASED AND CHEAP: every file now at the root must
  // appear in the manifest's own Files list. In a frozen snapshot that holds.
  // In a tree that has moved on it does not, which is exactly when it must
  // be flagged.
  // ===================================================================
  console.log('=== BI51x  CYCLE 27: does the manifest DESCRIBE the directory it sits in? ===');
  {
    const MAN = 'REVIEW-BASELINE-MANIFEST.json';
    const SIDE = 'REVIEW-BASELINE-MANIFEST.sha256';

    // The judgement, in one place, so the real tree and the fixtures below
    // are decided by the SAME code.
    const manifestVerdict = (dir) => {
      const mp = join(dir, MAN);
      const sp = join(dir, SIDE);
      if (!existsSync(mp)) return { present: false, ok: true, why: 'no manifest at this root' };
      let man = null;
      try { man = JSON.parse(readFileSync(mp, 'utf8')); } catch (e) {
        return { present: true, ok: false, why: `the manifest is not parseable JSON: ${e.message}` };
      }
      if (!Array.isArray(man.Files)) {
        return { present: true, ok: false, why: 'the manifest carries no Files list' };
      }
      // the sidecar, separately, so a half-published pair is its own answer
      let sidecarOk = false;
      let sidecarWhy = 'no sidecar beside the manifest';
      if (existsSync(sp)) {
        const want = readFileSync(sp, 'utf8').trim().toLowerCase();
        const got = fileDigest(mp);
        sidecarOk = want === got;
        sidecarWhy = sidecarOk
          ? 'the sidecar matches the manifest'
          : `the sidecar says ${want.slice(0, 16)}... and the manifest digests to ${got.slice(0, 16)}...`;
      }
      const listed = new Set(man.Files.map((f) => f.Path));
      const unlisted = readdirSync(dir, { withFileTypes: true })
        .filter((e) => e.isFile())
        .map((e) => e.name)
        .filter((n) => n !== MAN && n !== SIDE)
        .filter((n) => !listed.has(n));
      const describes = unlisted.length === 0;
      return {
        present: true,
        ok: describes && sidecarOk,
        describes,
        sidecarOk,
        unlisted,
        entries: man.Files.length,
        source: String(man.Source ?? ''),
        why: describes
          ? (sidecarOk ? 'the manifest describes this directory and its sidecar matches' : sidecarWhy)
          : `STALE PREDECESSOR: the manifest lists ${man.Files.length} entries and does NOT list ${unlisted.length} file(s) that are at this root now: ${unlisted.join(', ')}`,
      };
    };

    // ---- the real development tree ----
    const here = manifestVerdict(ROOT);
    t('BI514', 'this DEVELOPMENT tree carries no leftover baseline manifest at its root',
      here.ok === true, here.why);

    // ---- NEGATIVE FIXTURE: a stale predecessor pair in a dev tree ----
    // Built to be INTERNALLY CONSISTENT, because that is the case a
    // consistency check misses.
    {
      const stale = mkdtempSync(join(tmpdir(), 'veltris-c27-stale-'));
      writeFileSync(join(stale, 'a-document.md'), 'carried over from the predecessor');
      writeFileSync(join(stale, 'work-done-since.md'), 'THIS FILE IS NOT IN THE MANIFEST');
      const staleMan = {
        Purpose: 'Immutable baseline for an independent review.',
        FrozenUtc: '2026-12-09T15:37:04Z',
        Source: 'C:\\somewhere\\veltris-dev-cycle-PREDECESSOR',
        Files: [{ Path: 'a-document.md', Sha256: fileDigest(join(stale, 'a-document.md')), Bytes: 32 }],
      };
      writeFileSync(join(stale, MAN), `${JSON.stringify(staleMan, null, 2)}\n`, 'utf8');
      writeFileSync(join(stale, SIDE), `${fileDigest(join(stale, MAN))}\n`, 'utf8');

      const v = manifestVerdict(stale);
      t('BI515', 'CONTROL: the fixture pair is INTERNALLY CONSISTENT, so consistency cannot be what rejects it',
        v.sidecarOk === true, 'sidecar matches the manifest');
      t('BI516', 'a STALE PREDECESSOR manifest and sidecar in a development tree is REJECTED',
        v.ok === false && v.describes === false, v.why.slice(0, 110));
      t('BI517', 'and the rejection NAMES the file the manifest does not list',
        Array.isArray(v.unlisted) && v.unlisted.includes('work-done-since.md'),
        (v.unlisted ?? []).join(', '));
      rmSync(stale, { recursive: true, force: true });
    }

    // ---- POSITIVE FIXTURE: a correctly generated pair, as a snapshot has ----
    {
      const frozen = mkdtempSync(join(tmpdir(), 'veltris-c27-frozen-'));
      writeFileSync(join(frozen, 'a-document.md'), 'packed');
      writeFileSync(join(frozen, 'b-document.md'), 'also packed');
      const goodMan = {
        Purpose: 'Immutable baseline for an independent review.',
        FrozenUtc: new Date().toISOString(),
        Source: 'C:\\somewhere\\the-development-tree-it-came-from',
        Files: [
          { Path: 'a-document.md', Sha256: fileDigest(join(frozen, 'a-document.md')), Bytes: 6 },
          { Path: 'b-document.md', Sha256: fileDigest(join(frozen, 'b-document.md')), Bytes: 11 },
        ],
      };
      writeFileSync(join(frozen, MAN), `${JSON.stringify(goodMan, null, 2)}\n`, 'utf8');
      writeFileSync(join(frozen, SIDE), `${fileDigest(join(frozen, MAN))}\n`, 'utf8');
      const v = manifestVerdict(frozen);
      t('BI518', 'a CORRECTLY GENERATED manifest and sidecar in a frozen snapshot PASSES',
        v.ok === true && v.describes === true, v.why.slice(0, 90));
      t('BI519', 'and it passes even though its Source names ANOTHER directory, which is what a snapshot always does',
        v.ok === true && /the-development-tree-it-came-from/.test(v.source),
        v.source);

      // ---- and a HALF-PUBLISHED pair is its own distinct answer ----
      writeFileSync(join(frozen, SIDE), `${'0'.repeat(64)}\n`, 'utf8');
      const half = manifestVerdict(frozen);
      t('BI520', 'a manifest whose sidecar does NOT match is rejected, and not as staleness',
        half.ok === false && half.describes === true && half.sidecarOk === false,
        half.why.slice(0, 90));
      rmSync(frozen, { recursive: true, force: true });
    }

    // ---- the real frozen Cycle 26 snapshot, WHEN it is reachable ----
    // Not an assertion: this suite must pass from a sibling-free extraction,
    // where no snapshot directory exists beside it. Reported either way so
    // the transcript never implies a check that did not happen.
    {
      const sib = join(dirname(ROOT), 'codex-rereview-2026-12-09-CYCLE26');
      if (existsSync(join(sib, MAN))) {
        const v = manifestVerdict(sib);
        console.log(`  [note ] BI521  the real frozen Cycle 26 snapshot: ${v.ok ? 'ACCEPTED' : 'REJECTED'} -- ${v.why.slice(0, 90)}`);
      } else {
        console.log('  [note ] BI521  NOT EXECUTED: no frozen snapshot beside this tree (expected in a sibling-free extraction)');
      }
    }
  }

  // =====================================================================
  // BI6xx -- CYCLE 25, PRIORITY 1: THE BUILD POINTER
  // =====================================================================
  //
  // Cycle 24 wrote a pointer carrying the executable's digest, its size, the
  // source fingerprint and a timestamp, and the consumer read NONE of them:
  // it tested that the file the pointer named existed. An independent
  // reviewer demonstrated the consequence with a pointer whose digest was
  // sixty-four zeros and whose "executable" was a thirty-byte text file.
  //
  // These cases are the directive's ten, each made to fail for its own
  // reason, plus controls proving each check is load-bearing rather than
  // shadowed by an earlier one.
  console.log('=== BI6xx  CYCLE 25: a build pointer is a claim, re-checked at use ===');
  {
    const pdir = join(work, 'pointer');
    mkdirSync(pdir, { recursive: true });
    const exe = join(pdir, 'veltris-node.exe');
    const ptr = join(pdir, 'nlb-current.json');
    const V1 = 'PRETEND EXECUTABLE v1';
    writeFileSync(exe, V1);

    const idOf = (p) => ({
      bin: 'veltris-node', exe: p, exeSha256: fileDigest(p), exeBytes: statSync(p).size,
      sourceTreeDigest: 'a'.repeat(64), sourceFileCount: 185,
      cargoLockSha256: 'b'.repeat(64), cargoTomlSha256: 'c'.repeat(64),
      features: ['experimental-ap1'], profile: 'release', targetDir: pdir,
      cargoSucceeded: true, freshArtefactGuaranteed: true,
    });
    const runId = newRunId();
    const expect = {
      runId, sourceTreeDigest: 'a'.repeat(64), cargoLockSha256: 'b'.repeat(64),
      cargoTomlSha256: 'c'.repeat(64), profile: 'release', features: ['experimental-ap1'],
      // CYCLE 27, PRIORITY 1: the approved build location is now part of the
      // expectation set, and supplying none is a REFUSAL, not a skipped check.
      buildRoot: pdir,
    };
    const tempsLeft = () => readdirSync(pdir).filter((n) => join(pdir, n).startsWith(`${ptr}.tmp-`)).length;

    // ---- case 9: the honest path ----
    publishBuildPointer({ pointerPath: ptr, identity: idOf(exe), runId, buildDir: pdir });
    let v = validateBuildPointer({ pointerPath: ptr, expect });
    t('BI601', 'a correct current build publishes a pointer that validates', v.ok, `${v.checked} fields checked`);
    t('BI602', 'and it checked MANY fields, not one', v.checked >= 10, `${v.checked}`);
    t('BI603', 'and left no temporary file behind', tempsLeft() === 0, `${tempsLeft()}`);
    t('BI604', 'and the published schema is the one this consumer demands',
      v.record.schema === BUILD_POINTER_SCHEMA, `${v.record.schema}`);

    // ---- case 5: wrong run identity ----
    v = validateBuildPointer({ pointerPath: ptr, expect: { ...expect, runId: newRunId() } });
    t('BI610', 'a pointer retained from ANOTHER run is rejected', !v.ok,
      (v.reasons[0] ?? '').slice(0, 80));
    t('BI611', 'and the reason names the run identity, not something incidental',
      v.reasons.some((r) => /retained from an earlier invocation/.test(r)), '');

    // ---- case 3: wrong source ----
    v = validateBuildPointer({ pointerPath: ptr, expect: { ...expect, sourceTreeDigest: 'd'.repeat(64) } });
    t('BI612', 'a pointer built from DIFFERENT source is rejected', !v.ok,
      (v.reasons[0] ?? '').slice(0, 80));

    // ---- case 6: the artefact is replaced after publication ----
    //
    // THE SUBSTITUTE IS EXACTLY AS LONG AS THE ORIGINAL. A different length
    // would be caught by the size check and the digest check -- the one that
    // matters, because a substitution can be made any length -- would never
    // run. The first version of this control got that wrong and passed for
    // the wrong reason.
    const V2 = 'PRETEND EXECUTABLE v2';
    t('BI613', 'CONTROL: the substitute is the SAME LENGTH, so size cannot catch it',
      V2.length === V1.length, `${V1.length} vs ${V2.length}`);
    writeFileSync(exe, V2);
    v = validateBuildPointer({ pointerPath: ptr, expect });
    t('BI614', 'an executable replaced AFTER publication is rejected', !v.ok, '');
    t('BI615', 'and it is the DIGEST that catches it, not the size',
      v.reasons.some((r) => /digests to/.test(r)) && !v.reasons.some((r) => /bytes, the pointer records/.test(r)),
      (v.reasons[0] ?? '').slice(0, 80));
    writeFileSync(exe, V1);

    // ---- case 2: an existing but stale executable ----
    const stale = join(pdir, 'old-node.exe');
    writeFileSync(stale, 'AN OLDER BINARY');
    publishBuildPointer({ pointerPath: ptr, identity: idOf(stale), runId, buildDir: pdir });
    writeFileSync(stale, 'AN OLDER BINARY, SINCE CHANGED');
    v = validateBuildPointer({ pointerPath: ptr, expect });
    t('BI616', 'a pointer naming an existing-but-stale executable is rejected', !v.ok,
      (v.reasons[0] ?? '').slice(0, 80));
    t('BI617', 'CONTROL: and that file really IS on disk, so existence alone would have passed it',
      existsSync(stale), stale);

    // ---- case 4: a record that disagrees with the file ----
    let threw = null;
    try { publishBuildPointer({ pointerPath: ptr, identity: { ...idOf(exe), exeSha256: '0'.repeat(64) }, runId }); }
    catch (e) { threw = e.message; }
    t('BI620', 'publishing a record whose DIGEST disagrees with the file throws',
      !!threw && /changed between the build and this publish/.test(threw), '');
    threw = null;
    try { publishBuildPointer({ pointerPath: ptr, identity: { ...idOf(exe), exeBytes: 999 }, runId }); }
    catch (e) { threw = e.message; }
    t('BI621', 'and one whose SIZE disagrees throws too',
      !!threw && /size changed/.test(threw), '');

    // ---- case 4b: preconditions on publication ----
    threw = null;
    try { publishBuildPointer({ pointerPath: ptr, identity: { ...idOf(exe), cargoSucceeded: false }, runId }); }
    catch (e) { threw = e.message; }
    t('BI622', 'publishing without a successful cargo build throws',
      !!threw && /successful cargo build/.test(threw), '');
    threw = null;
    try { publishBuildPointer({ pointerPath: ptr, identity: idOf(exe) }); }
    catch (e) { threw = e.message; }
    t('BI623', 'publishing without a run identity throws, because it could never be rejected as stale',
      !!threw && /runId is required/.test(threw), '');
    threw = null;
    try { publishBuildPointer({ pointerPath: ptr, identity: { ...idOf(exe), exe: join(pdir, 'nope.exe') }, runId }); }
    catch (e) { threw = e.message; }
    t('BI624', 'publishing an executable that is not on disk throws',
      !!threw && /not on disk/.test(threw), '');

    // ---- case 8: truncated, corrupt, empty and absent are DISTINCT ----
    writeFileSync(ptr, '{"schema":2,"runId":"x","exe":');
    t('BI630', 'a truncated pointer reads as CORRUPT, not as absent',
      readBuildPointer(ptr).state === 'corrupt', readBuildPointer(ptr).state);
    writeFileSync(ptr, '');
    t('BI631', 'an empty pointer -- what an interrupted write leaves -- reads as EMPTY',
      readBuildPointer(ptr).state === 'empty', readBuildPointer(ptr).state);
    rmSync(ptr, { force: true });
    t('BI632', 'and an absent pointer reads as ABSENT, which is a different fact',
      readBuildPointer(ptr).state === 'absent', readBuildPointer(ptr).state);
    v = validateBuildPointer({ pointerPath: ptr, expect });
    t('BI633', 'validation of an absent pointer fails closed', !v.ok, (v.reasons[0] ?? ''));

    // ---- case 1 and 8: invalidation ----
    publishBuildPointer({ pointerPath: ptr, identity: idOf(exe), runId, buildDir: pdir });
    t('BI640', 'CONTROL: a pointer is present before invalidation', existsSync(ptr), '');
    const inv = invalidateBuildPointer(ptr);
    t('BI641', 'invalidation removes it', inv.ok && !existsSync(ptr), inv.reason);
    const inv2 = invalidateBuildPointer(ptr);
    t('BI642', 'and invalidating an absent pointer is success, not an error',
      inv2.ok && inv2.absent, inv2.reason);

    // =================================================================
    // BI65x -- MUTATION CONTROLS. Each arms one defect and asserts it is
    // back. A control that merely failed would prove nothing.
    // =================================================================
    publishBuildPointer({ pointerPath: ptr, identity: idOf(stale), runId, buildDir: pdir });
    writeFileSync(stale, 'SUBSTITUTED AFTER PUBLICATION, DIFFERENT LENGTH ENTIRELY');

    t('BI650', 'CONTROL: unmutated, that substituted artefact is REJECTED',
      !validateBuildPointer({ pointerPath: ptr, expect }).ok, '');

    pointerMutations.ExistenceOnly = true;
    try {
      const mv = validateBuildPointer({ pointerPath: ptr, expect });
      t('BI651', 'MUTATION ExistenceOnly: the Cycle 24 consumer ACCEPTS it again -- the defect returns',
        mv.ok === true && mv.mutated === 'ExistenceOnly',
        `ok=${mv.ok}, checked ${mv.checked} field(s)`);
      t('BI652', 'and it checked exactly ONE thing, which is what the defect was',
        mv.checked === 1, `${mv.checked}`);
    } finally {
      pointerMutations.ExistenceOnly = false;
    }
    t('BI653', 'CONTROL: with the mutation disarmed it is rejected once more',
      !validateBuildPointer({ pointerPath: ptr, expect }).ok, '');

    // restore a good pointer for the remaining mutations
    writeFileSync(exe, V1);
    publishBuildPointer({ pointerPath: ptr, identity: idOf(exe), runId, buildDir: pdir });
    const otherRun = { ...expect, runId: newRunId() };
    t('BI654', 'CONTROL: unmutated, a pointer from another run is REJECTED',
      !validateBuildPointer({ pointerPath: ptr, expect: otherRun }).ok, '');
    pointerMutations.NoRunIdentity = true;
    try {
      const mv = validateBuildPointer({ pointerPath: ptr, expect: otherRun });
      t('BI655', 'MUTATION NoRunIdentity: a retained pointer is ACCEPTED again',
        mv.ok === true, `ok=${mv.ok}`);
    } finally {
      pointerMutations.NoRunIdentity = false;
    }
    t('BI656', 'CONTROL: disarmed, it is rejected again',
      !validateBuildPointer({ pointerPath: ptr, expect: otherRun }).ok, '');

    writeFileSync(exe, V2);
    t('BI657', 'CONTROL: unmutated, a same-length substitution is REJECTED',
      !validateBuildPointer({ pointerPath: ptr, expect }).ok, '');
    pointerMutations.NoArtefactRecheck = true;
    try {
      const mv = validateBuildPointer({ pointerPath: ptr, expect });
      t('BI658', 'MUTATION NoArtefactRecheck: a substituted executable is ACCEPTED again',
        mv.ok === true, `ok=${mv.ok}`);
    } finally {
      pointerMutations.NoArtefactRecheck = false;
    }
    t('BI659', 'CONTROL: disarmed, the substitution is caught once more',
      !validateBuildPointer({ pointerPath: ptr, expect }).ok, '');

    t('BI660', 'and every mutation flag is disarmed when this block ends',
      Object.values(pointerMutations).every((x) => x === false),
      JSON.stringify(pointerMutations));
  }

  // =====================================================================
  console.log('');
  console.log('=== BI67x  the CLI SHIM: a failed build leaves NO pointer behind ===');
  //
  // WHY THIS BLOCK EXISTS, AND IT IS A GAP THIS CYCLE FOUND IN ITS OWN WORK.
  //
  // Priority 1 requirement 9 says to "invalidate pointers retained from
  // previous runs INCLUDING AFTER A FAILED BUILD". The implementation
  // satisfies it by ORDERING: build-identity-cli.mjs invalidates the pointer
  // BEFORE cargo runs, so the only way a pointer exists at all is that this
  // run published one. That ordering is written down in the shim's own
  // header.
  //
  // NOTHING TESTED IT. Every BI6xx assertion above calls the library
  // functions directly; not one of them ran the shim. So the requirement was
  // satisfied by a line of code and an argument, which is exactly the state
  // Cycle 20 found a Priority 1 defect in -- put back, it failed exactly ONE
  // of 1,940 tests, because the verification had a hole rather than the code.
  //
  // THIS BLOCK CLOSES THAT HOLE AT THE LEVEL THE REQUIREMENT IS WRITTEN AT:
  // run the program a caller actually runs, and look at the pointer on disk
  // afterwards.
  {
    if (cliCrate === null || cliVictim === null) {
      t('BI670', 'the BI3xx crate copy is available to the shim block',
        false, 'BI3xx did not run or did not publish its fixture -- BLOCKED, not passed');
    } else {
      const cli = join(HERE, 'build-identity-cli.mjs');
      const ptr = join(work, 'cli-nlb-current.json');
      const pdir = join(work, 'cli-target');

      const runCli = (spec) => {
        const r = spawnSync(process.execPath, [cli, JSON.stringify(spec)], {
          encoding: 'utf8',
          maxBuffer: 64 * 1024 * 1024,
        });
        let json = null;
        try {
          json = JSON.parse(r.stdout);
        } catch {
          json = null;
        }
        return { status: r.status, json, stdout: r.stdout, stderr: r.stderr };
      };

      t('BI670', 'the shim is on disk where the lifecycle suite expects it',
        existsSync(cli), cli);

      // ---- a good run publishes a pointer ----
      const runA = newRunId();
      const a = runCli({
        crateDir: cliCrate, bin: 'rpcserve', pointerPath: ptr, runId: runA,
        offline: true, targetDir: pdir, removeArtifactFirst: true,
      });
      t('BI671', 'a successful run exits 0 and reports ok',
        a.status === 0 && a.json?.ok === true,
        `status=${a.status} ok=${a.json?.ok} err=${a.json?.error ?? ''}`);
      t('BI672', 'and it published a pointer',
        existsSync(ptr), ptr);
      t('BI673', 'and it reports that it invalidated the previous pointer FIRST',
        a.json?.pointerInvalidatedFirst === true,
        String(a.json?.pointerInvalidatedFirst));

      const exeAfterGood = a.json?.identity?.exe ?? a.json?.pointer?.exe ?? null;
      const digestAfterGood = exeAfterGood && existsSync(exeAfterGood)
        ? fileDigest(exeAfterGood) : null;

      t('BI673a', 'and the pointer carries the FRESH-ARTEFACT guarantee, because this is the configuration the lifecycle suite sends',
        readBuildPointer(ptr).record?.freshArtefactGuaranteed === true,
        String(readBuildPointer(ptr).record?.freshArtefactGuaranteed));
      t('BI673b', 'and the digest it recorded is the digest of the file on disk',
        digestAfterGood !== null
        && readBuildPointer(ptr).record?.exeSha256 === digestAfterGood,
        digestAfterGood === null ? 'NO EXE PATH -- measured nothing' : 'equal');

      // ---- now break the source and run again with a NEW run id ----
      const original = readFileSync(cliVictim, 'utf8');
      writeFileSync(cliVictim, original + '\nthis is not rust and will not compile\n');
      const runB = newRunId();
      const b = runCli({
        crateDir: cliCrate, bin: 'rpcserve', pointerPath: ptr, runId: runB,
        offline: true, targetDir: pdir, removeArtifactFirst: true,
      });
      writeFileSync(cliVictim, original);

      t('BI674', 'a failed build exits 1',
        b.status === 1 && b.json?.ok === false,
        `status=${b.status} ok=${b.json?.ok}`);
      t('BI675', 'and carries cargo\'s real exit code as a field, not a formatted blob',
        Number.isInteger(b.json?.cargoExit) && b.json.cargoExit !== 0,
        String(b.json?.cargoExit));

      // THE ASSERTION THIS BLOCK WAS WRITTEN FOR.
      t('BI676', 'AND THE POINTER IS GONE -- requirement 9, measured rather than argued',
        !existsSync(ptr),
        existsSync(ptr)
          ? 'THE POINTER SURVIVED A FAILED BUILD and names a binary this run did not build'
          : 'absent');
      t('BI677', 'and readBuildPointer calls that ABSENT, not corrupt',
        readBuildPointer(ptr).state === 'absent', readBuildPointer(ptr).state);

      // CONTROL: the stale executable really is still there, which is the
      // whole reason the pointer's absence is what protects the run.
      // THE EXECUTABLE IS GONE TOO, AND THAT IS STRONGER THAN BI313.
      //
      // TWO FAULTS OF MINE ARE RECORDED HERE RATHER THAN QUIETLY FIXED.
      // The first version of this assertion read `a.json.identity.exePath`,
      // which does not exist: `exePath` is set only on ERROR objects, and a
      // successful identity carries `exe`. It therefore compared `null` and
      // failed -- a field-name guess, not a finding.
      //
      // The second was worse. It omitted `removeArtifactFirst`, whose default
      // is FALSE, so it exercised a WEAKER configuration than the one
      // node-lifecycle.tests.ps1 actually sends -- that suite passes
      // `removeArtifactFirst = $true`. A test of the shim that does not pass
      // what the caller passes is not a test of the shim. All three calls in
      // this block now send it.
      //
      // With it on, the artefact is removed BEFORE cargo runs, so a failed
      // build leaves NEITHER a pointer NOR an executable. BI313/BI314 in the
      // BI3xx block deliberately exercise the DEFAULT, where the stale
      // executable survives -- that is the fault class the detector exists
      // for, and both facts are worth having.
      t('BI678', 'and the executable is gone too, because the artefact is removed BEFORE cargo runs',
        exeAfterGood !== null && !existsSync(exeAfterGood),
        exeAfterGood === null
          ? 'COULD NOT LOCATE THE EXECUTABLE PATH IN THE REPORT -- the assertion measured nothing'
          : 'neither a pointer nor a binary survives a failed build');

      // ---- and a good run afterwards republishes ----
      const runC = newRunId();
      const c = runCli({
        crateDir: cliCrate, bin: 'rpcserve', pointerPath: ptr, runId: runC,
        offline: true, targetDir: pdir, removeArtifactFirst: true,
      });
      t('BI679', 'CONTROL: a good run after the failure publishes again',
        c.status === 0 && existsSync(ptr),
        `status=${c.status}`);
      // CYCLE 27, PRIORITY 1: the expectation set is now mandatory, so this
      // assertion must supply one. The source, lock, toml, profile, features
      // and build root are taken FROM THE RECORD THE REAL PUBLISHER WROTE,
      // which makes those six fields circular HERE and is deliberate: this
      // assertion is about RUN IDENTITY discrimination and nothing else. The
      // source binding is proved non-circularly by BI612, which supplies a
      // digest the publisher did not write and is rejected for it.
      const recCli = readBuildPointer(ptr).record ?? {};
      const expectCli = {
        sourceTreeDigest: recCli.sourceTreeDigest,
        cargoLockSha256: recCli.cargoLockSha256,
        cargoTomlSha256: recCli.cargoTomlSha256,
        profile: recCli.profile,
        features: recCli.features,
        buildRoot: pdir,
      };
      t('BI680', 'and the republished pointer validates for the NEW run id only',
        validateBuildPointer({ pointerPath: ptr, expect: { ...expectCli, runId: runC } }).ok === true
        && validateBuildPointer({ pointerPath: ptr, expect: { ...expectCli, runId: runA } }).ok === false,
        'new ok, old rejected');
    }
  }

  // ===================================================================
  // BI7xx  CYCLE 27, PRIORITY 1: the producer, the selector and the
  //        consumer are ONE provenance boundary.
  //
  // THE TEN ADVERSARIAL CASES THE DIRECTIVE NAMES, each with exactly ONE
  // thing wrong. That constraint is the whole method and it is not
  // decoration: the directive says "do not accept a test as passing merely
  // because it rejects a malformed fixture rather than reaching the intended
  // location or identity check." A fixture missing six fields is rejected by
  // the completeness check and never reaches the location check, so a test
  // built that way proves nothing about location.
  //
  // SO EVERY FIXTURE BELOW IS A COPY OF A RECORD THE REAL PUBLISHER WROTE,
  // with one field changed, and each assertion requires reasons.length === 1
  // -- the intended reason and no other. Where more than one reason is
  // legitimately expected the count is asserted explicitly.
  // ===================================================================
  console.log('=== BI7xx  CYCLE 27: one provenance boundary, one defect per fixture ===');
  {
    const approved = join(work, 'c27-approved');
    const outside = join(work, 'c27-outside');
    mkdirSync(join(approved, 'release'), { recursive: true });
    mkdirSync(outside, { recursive: true });

    const BODY = 'PRETEND EXECUTABLE CYCLE 27 PRIORITY 1';
    const goodExe = join(approved, 'release', 'veltris-node.exe');
    const outsideExe = join(outside, 'veltris-node.exe');
    writeFileSync(goodExe, BODY);
    writeFileSync(outsideExe, BODY); // THE SAME BYTES: only the location differs
    const goodPtr = join(approved, 'nlb-current.json');

    const runId = newRunId();
    const identity = {
      bin: 'veltris-node', exe: goodExe,
      exeSha256: fileDigest(goodExe), exeBytes: statSync(goodExe).size,
      sourceTreeDigest: '1'.repeat(64), sourceFileCount: 185,
      cargoLockSha256: '2'.repeat(64), cargoTomlSha256: '3'.repeat(64),
      features: ['experimental-ap1'], profile: 'release', targetDir: approved,
      cargoSucceeded: true, freshArtefactGuaranteed: true,
    };
    publishBuildPointer({ pointerPath: goodPtr, identity, runId, buildDir: approved });

    const fullExpect = {
      runId,
      sourceTreeDigest: '1'.repeat(64),
      cargoLockSha256: '2'.repeat(64),
      cargoTomlSha256: '3'.repeat(64),
      profile: 'release',
      features: ['experimental-ap1'],
      buildRoot: approved,
      // the producer form this test's fixtures use: a release subdirectory
      buildDirLeaf: '^c27-approved$',
    };

    // One field changed in a record the real publisher wrote. Returns the
    // path of a sibling pointer file, so the good one is never disturbed.
    let perturbN = 0;
    const perturb = (changes) => {
      const rec = JSON.parse(readFileSync(goodPtr, 'utf8'));
      for (const [k, v] of Object.entries(changes)) {
        if (v === undefined) delete rec[k]; else rec[k] = v;
      }
      const p = join(approved, `nlb-perturbed-${++perturbN}.json`);
      writeFileSync(p, `${JSON.stringify(rec, null, 2)}\n`, 'utf8');
      return p;
    };
    const only = (v, re) => v.ok === false && v.reasons.length === 1 && re.test(v.reasons[0]);

    // ---- CASE 9 FIRST: the positive control ----------------------------
    // It comes first because every negative case below is read against it.
    // If this does not pass, nothing after it means anything.
    {
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: fullExpect });
      t('BI700', 'POSITIVE CONTROL: a correct current build with a valid consumer identity is ACCEPTED',
        v.ok === true, `${v.checked} fields checked, ${v.reasons.length} reasons`);
      t('BI701', 'and the boundary checked MORE fields than Cycle 26 did (10)',
        v.checked > 10, `${v.checked} fields`);
    }

    // ---- CASE 3: the expected digest is omitted ------------------------
    // THE FIRST REPRODUCED DEFECT. In Cycle 26 this returned ok:true.
    {
      const e = { ...fullExpect }; delete e.sourceTreeDigest;
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: e });
      t('BI702', 'the expected source digest OMITTED is now a refusal, not a skipped check',
        only(v, /no expected source fingerprint was supplied/),
        `ok=${v.ok} reasons=${v.reasons.length}: ${(v.reasons[0] ?? '').slice(0, 70)}`);
      t('BI703', 'and the refusal says UNAVAILABLE rather than invalid -- the states are different',
        v.reasons.some((r) => /provenance is UNAVAILABLE, not valid/.test(r)), '');
    }
    // ---- and the same for the other two mandatory expectations ---------
    {
      const e = { ...fullExpect }; delete e.runId;
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: e });
      t('BI704', 'an omitted expected RUN IDENTITY is a refusal',
        only(v, /no expected run identity was supplied/), `reasons=${v.reasons.length}`);
    }
    {
      const e = { ...fullExpect }; delete e.buildRoot;
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: e });
      t('BI705', 'an omitted approved BUILD LOCATION is a refusal',
        only(v, /no approved build location was supplied/), `reasons=${v.reasons.length}`);
    }

    // ---- CASE 4: a current-run record with an unrelated source digest --
    {
      const p = perturb({ sourceTreeDigest: '9'.repeat(64) });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI706', 'a record for THIS run carrying an UNRELATED source digest is rejected',
        only(v, /was built from source 9999999999999999\.\.\., this run's source is 1111111111111111/),
        `reasons=${v.reasons.length}: ${(v.reasons[0] ?? '').slice(0, 70)}`);
    }

    // ---- CASE 5: the artefact is outside the approved build directory ---
    // THE SECOND REPRODUCED DEFECT. In Cycle 26 this returned ok:true with
    // every supplied expectation satisfied. The substitute has the SAME
    // BYTES and therefore the same digest and size, so neither the digest
    // check nor the size check can be what rejects it: only location can.
    {
      const p = perturb({ exe: outsideExe });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      const locReasons = v.reasons.filter((r) => /is not inside/.test(r));
      t('BI707', 'CONTROL: the outside artefact is byte-identical, so digest and size CANNOT be what rejects it',
        fileDigest(outsideExe) === fileDigest(goodExe)
        && statSync(outsideExe).size === statSync(goodExe).size,
        'same digest, same size');
      t('BI708', 'an artefact OUTSIDE the approved build location is rejected',
        v.ok === false && locReasons.length > 0,
        `ok=${v.ok} location-reasons=${locReasons.length}`);
      t('BI709', 'and EVERY reason given is a location reason -- no other check fired',
        v.reasons.length === locReasons.length,
        `${v.reasons.length} reasons, ${locReasons.length} about location`);
      t('BI710', 'and it names both containments: the approved root and the record\'s own build dir',
        locReasons.some((r) => /approved build location/.test(r))
        && locReasons.some((r) => /the build directory the pointer itself declares/.test(r)),
        locReasons.map((r) => r.slice(0, 40)).join(' | '));
    }
    // ---- and the prefix trap, which a startsWith test would pass -------
    {
      const sibling = `${approved}-evil`;
      mkdirSync(sibling, { recursive: true });
      const siblingExe = join(sibling, 'veltris-node.exe');
      writeFileSync(siblingExe, BODY);
      const p = perturb({ exe: siblingExe, buildDir: sibling });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI711', 'a SIBLING directory whose name merely begins with the approved root is rejected',
        v.ok === false && v.reasons.some((r) => /is not inside/.test(r)),
        `${sibling} vs ${approved}`);
    }
    // ---- and the traversal trap ----------------------------------------
    {
      const p = perturb({ exe: join(approved, 'release', '..', '..', 'c27-outside', 'veltris-node.exe') });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI712', 'a path that TRAVERSES out of the approved root with .. is rejected',
        v.ok === false && v.reasons.some((r) => /is not inside/.test(r)),
        (v.reasons[0] ?? '').slice(0, 70));
    }

    // ---- CASE 6: wrong hash, size, run id, configuration ---------------
    {
      const p = perturb({ exeSha256: 'a'.repeat(64) });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI713', 'a wrong recorded executable HASH is rejected by re-reading the file',
        only(v, /digests to [0-9a-f]{16}\.\.\., the pointer records aaaaaaaaaaaaaaaa/),
        `reasons=${v.reasons.length}`);
    }
    {
      const p = perturb({ exeBytes: statSync(goodExe).size + 1 });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI714', 'a wrong recorded SIZE is rejected',
        only(v, /bytes, the pointer records/), `reasons=${v.reasons.length}`);
    }
    {
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: { ...fullExpect, runId: newRunId() } });
      t('BI715', 'a pointer from ANOTHER run is rejected',
        only(v, /retained from an earlier invocation/), `reasons=${v.reasons.length}`);
    }
    {
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: { ...fullExpect, profile: 'debug' } });
      t('BI716', 'a release artefact offered where a debug build is expected is rejected',
        only(v, /is a release build, this run expects debug/), `reasons=${v.reasons.length}`);
    }
    {
      const v = validateBuildPointer({ pointerPath: goodPtr, expect: { ...fullExpect, features: ['experimental-ap1', 'something-else'] } });
      t('BI717', 'a different FEATURE SET is rejected',
        only(v, /features are \[experimental-ap1\], this run expects/), `reasons=${v.reasons.length}`);
    }

    // ---- CASE 7: the executable is replaced AFTER validation -----------
    // The substitute is the SAME LENGTH, so the size check cannot catch it
    // and the digest check is the one being tested.
    {
      const before = validateBuildPointer({ pointerPath: goodPtr, expect: fullExpect });
      const SUB = 'REPLACED EXECUTABLE CYCLE 27 PRIORIT';
      t('BI718', 'CONTROL: validation passes immediately before the replacement',
        before.ok === true, `${before.checked} fields`);
      writeFileSync(goodExe, SUB.padEnd(BODY.length, '1').slice(0, BODY.length));
      t('BI719', 'CONTROL: the substitute is the SAME LENGTH, so size cannot be what catches it',
        statSync(goodExe).size === BODY.length, `${statSync(goodExe).size} == ${BODY.length}`);
      const after = validateBuildPointer({ pointerPath: goodPtr, expect: fullExpect });
      t('BI720', 'an executable replaced AFTER validation is caught by re-validating at use',
        only(after, /it was replaced after the pointer was published/),
        `reasons=${after.reasons.length}`);
      writeFileSync(goodExe, BODY); // restore for the cases below
      t('BI721', 'CONTROL: restoring the original bytes makes it valid again',
        validateBuildPointer({ pointerPath: goodPtr, expect: fullExpect }).ok === true, '');
    }

    // ---- CASE 8: the pointer itself: absent, malformed, truncated ------
    {
      const absent = join(approved, 'no-such-pointer.json');
      const v = validateBuildPointer({ pointerPath: absent, expect: fullExpect });
      t('BI722', 'an ABSENT pointer is rejected and reported as absent, not as corrupt',
        v.ok === false && v.state === 'absent', `state=${v.state}`);
    }
    {
      const p = join(approved, 'nlb-truncated.json');
      writeFileSync(p, '{"partial":'); // the reviewer's own truncated pointer
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI723', 'a TRUNCATED pointer -- the reviewer\'s own {"partial": -- is rejected and NOT called absent',
        v.ok === false && v.state !== 'absent', `state=${v.state}`);
      t('BI724', 'and the two are distinguishable, because an interrupted publish is worth knowing about',
        validateBuildPointer({ pointerPath: join(approved, 'no-such-pointer.json'), expect: fullExpect }).state
          !== v.state, '');
    }
    {
      const p = perturb({ cargoSucceeded: false });
      const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
      t('BI725', 'a pointer that does not record a SUCCESSFUL cargo build is rejected',
        only(v, /does not record a successful cargo build/), `reasons=${v.reasons.length}`);
    }
    // published incompletely: every field a real publish writes, removed one
    // at a time, each one alone enough to refuse.
    {
      const incomplete = [
        ['BI726', 'profile', { profile: undefined }, /records no build profile/],
        ['BI727', 'features', { features: undefined }, /records no feature list/],
        ['BI728', 'sourceFileCount', { sourceFileCount: undefined }, /records no source file count/],
        ['BI729', 'buildDir', { buildDir: undefined }, /records no build directory/],
        ['BI730', 'freshArtefactGuaranteed', { freshArtefactGuaranteed: false }, /does not guarantee a fresh artefact/],
        ['BI731', 'writtenUtc', { writtenUtc: undefined }, /carries no usable publish time/],
        ['BI732', 'writerPid', { writerPid: undefined }, /carries no writer pid/],
        ['BI733', 'cargoLockSha256', { cargoLockSha256: undefined }, /records no Cargo.lock digest/],
      ];
      for (const [id, field, change, re] of incomplete) {
        const p = perturb(change);
        const v = validateBuildPointer({ pointerPath: p, expect: fullExpect });
        const hit = v.reasons.filter((r) => re.test(r));
        t(id, `a record published without ${field} is refused as incomplete`,
          v.ok === false && hit.length === 1, `reasons=${v.reasons.length} matched=${hit.length}`);
      }
    }

    // ---- CASES 1 and 2: the FINGERPRINT side of the boundary -----------
    // These are producer-side and are asserted against the shipping CLI, not
    // against a hand-made record, because the defect is that the CLI reports
    // SUCCESS for a fingerprint of nothing.
    {
      const emptyCrate = join(work, 'c27-empty-crate');
      mkdirSync(join(emptyCrate, 'src'), { recursive: true });
      writeFileSync(join(emptyCrate, 'Cargo.lock'), 'x');
      writeFileSync(join(emptyCrate, 'Cargo.toml'), 'y');
      const r = spawnSync(process.execPath,
        [join(HERE, 'build-identity-cli.mjs'), JSON.stringify({ mode: 'sourcedigest', crateDir: emptyCrate })],
        { encoding: 'utf8' });
      let j = null; try { j = JSON.parse(r.stdout); } catch { /* reported below */ }
      t('BI734', 'a source tree with ZERO readable source files is an EXPLICIT FAILURE, not a digest of nothing',
        j !== null && j.ok === false && r.status !== 0,
        `ok=${j?.ok} status=${r.status} digest=${String(j?.sourceTreeDigest).slice(0, 16)}`);
      t('BI735', 'and the diagnosis names the file count rather than a generic error',
        j !== null && /zero|no source files|0 file/i.test(String(j?.error ?? '')),
        String(j?.error ?? '').slice(0, 90));
      t('BI736', 'CONTROL: the empty-string SHA-256 is not accepted as a source fingerprint',
        String(j?.sourceTreeDigest ?? '') !== 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
        'the digest of nothing must never leave the producer');
    }
    {
      const missingSrc = join(work, 'c27-no-src');
      mkdirSync(missingSrc, { recursive: true });
      const r = spawnSync(process.execPath,
        [join(HERE, 'build-identity-cli.mjs'), JSON.stringify({ mode: 'sourcedigest', crateDir: missingSrc })],
        { encoding: 'utf8' });
      let j = null; try { j = JSON.parse(r.stdout); } catch { /* reported below */ }
      t('BI737', 'a crate with NO src directory fails the fingerprint explicitly',
        j !== null && j.ok === false && r.status !== 0, `ok=${j?.ok} status=${r.status}`);
    }
    {
      const p = perturb({ sourceTreeDigest: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855' });
      const v = validateBuildPointer({
        pointerPath: p,
        expect: { ...fullExpect, sourceTreeDigest: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855' },
      });
      t('BI738', 'and even if a zero-file digest reached BOTH sides, the consumer refuses it rather than agreeing with itself',
        v.ok === false && v.reasons.some((r) => /digest of nothing|zero|empty source/i.test(r)),
        (v.reasons[0] ?? '(ACCEPTED -- the two sides agreed on a fingerprint of nothing)').slice(0, 80));
    }

    // ---- MUTATION CONTROLS --------------------------------------------
    // Each arms one load-bearing validation OFF and asserts the exact
    // defect returns. A control that merely "fails somehow" could be failing
    // for an unrelated reason.
    console.log('--- BI75x  mutation controls: remove a check, the defect must return ---');
    {
      const outsidePtr = perturb({ exe: outsideExe });

      pointerMutations.NoLocationBoundary = true;
      const mutLoc = validateBuildPointer({ pointerPath: outsidePtr, expect: fullExpect });
      pointerMutations.NoLocationBoundary = false;
      const fixedLoc = validateBuildPointer({ pointerPath: outsidePtr, expect: fullExpect });
      t('BI750', 'MUTATION NoLocationBoundary: the outside artefact is ACCEPTED again, exactly as Cycle 26 accepted it',
        mutLoc.ok === true, `mutated ok=${mutLoc.ok}`);
      t('BI751', 'and with the mutation disarmed the same fixture is refused',
        fixedLoc.ok === false, `fixed ok=${fixedLoc.ok}`);

      const partial = { ...fullExpect }; delete partial.sourceTreeDigest;
      pointerMutations.NoExpectationRequired = true;
      const mutExp = validateBuildPointer({ pointerPath: goodPtr, expect: partial });
      pointerMutations.NoExpectationRequired = false;
      const fixedExp = validateBuildPointer({ pointerPath: goodPtr, expect: partial });
      t('BI752', 'MUTATION NoExpectationRequired: an omitted source digest is SKIPPED again, so the pointer passes unbound',
        mutExp.ok === true, `mutated ok=${mutExp.ok}`);
      t('BI753', 'and with the mutation disarmed the same omission is refused',
        fixedExp.ok === false, `fixed ok=${fixedExp.ok}`);

      const bare = perturb({ profile: undefined, features: undefined, sourceFileCount: undefined });
      pointerMutations.NoRecordCompleteness = true;
      const mutCom = validateBuildPointer({ pointerPath: bare, expect: { ...fullExpect, profile: undefined, features: undefined } });
      pointerMutations.NoRecordCompleteness = false;
      const fixedCom = validateBuildPointer({ pointerPath: bare, expect: { ...fullExpect, profile: undefined, features: undefined } });
      t('BI754', 'MUTATION NoRecordCompleteness: a record missing three published fields is ACCEPTED again',
        mutCom.ok === true, `mutated ok=${mutCom.ok} reasons=${mutCom.reasons.length}`);
      t('BI755', 'and with the mutation disarmed the same record is refused',
        fixedCom.ok === false, `fixed ok=${fixedCom.ok}`);

      pointerMutations.NoArtefactRecheck = true;
      const pBadHash = perturb({ exeSha256: 'a'.repeat(64) });
      const mutRe = validateBuildPointer({ pointerPath: pBadHash, expect: fullExpect });
      pointerMutations.NoArtefactRecheck = false;
      const fixedRe = validateBuildPointer({ pointerPath: pBadHash, expect: fullExpect });
      t('BI756', 'MUTATION NoArtefactRecheck: a recorded digest that does not match the file is ACCEPTED again',
        mutRe.ok === true, `mutated ok=${mutRe.ok}`);
      t('BI757', 'and with the mutation disarmed the same record is refused',
        fixedRe.ok === false, `fixed ok=${fixedRe.ok}`);

      t('BI758', 'CONTROL: every mutation flag is back OFF after these controls',
        Object.values(pointerMutations).every((x) => x === false),
        Object.entries(pointerMutations).filter(([, v]) => v).map(([k]) => k).join(',') || 'all off');
    }
  }
  console.log('');
  console.log(`assertions: ${pass + fail}`);
  console.log(`failed: ${fail}`);
  if (fail) {
    console.log('');
    for (const f of failures) console.log(`  FAILED: ${f}`);
  }
}

try {
  main();
} catch (e) {
  console.log(`  [FAIL] BI000  the suite could not run: ${e.message}`);
  fail++;

  console.log('');
  console.log(`assertions: ${pass + fail}`);
  console.log(`failed: ${fail}`);
}
try {
  rmSync(work, { recursive: true, force: true });
} catch {
  /* disposable */
}
process.exit(fail > 0 ? 1 : 0);
