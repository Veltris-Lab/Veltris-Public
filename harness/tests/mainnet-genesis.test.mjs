// The mainnet parameter inventory, and the candidate-genesis verifier.
//
// Cycle 7, Workstream B. Mainnet cannot be started: two launch values are
// `Placeholder::Unset` and the profile has no seeds. This suite asserts what
// IS decided in the approved source, what is not, and that the verifier
// `mainnetgenesis` behaves as a verifier must -- accepting a correct
// candidate, refusing an incorrect one, and selecting nothing.
//
// WHY THE VERIFIER EXISTS. `econ_node::ceremony` has the right discipline,
// including a FIRST-nonce check, and it REFUSES the mainnet profile: its
// genesis is `GenesisSource::FrozenLaunch` and the ceremony accepts only
// `GenesisSource::Ceremony`. The approved test
// `the_private_testnet_and_mainnet_profiles_cannot_be_ground_or_verified`
// asserts that refusal. So on the day of the mainnet ceremony there is no
// approved entry point that verifies its result. This suite drives the
// reference verifier offered in its place.
//
// NOTHING HERE SELECTS A GENESIS VALUE. Every timestamp used below is
// deliberately absurd -- 1, 2, 1000 -- so no output could be mistaken for a
// candidate, and the suite asserts that the tool refuses to proceed without
// values the caller supplied.

import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const ORACLE = join(ROOT, 'rust-oracle');
const EXT = process.platform === 'win32' ? '.exe' : '';
const TOOL = join(ORACLE, 'target', 'debug', `mainnetgenesis${EXT}`);

let pass = 0;
let fail = 0;
const ids = new Set();

function t(id, what, ok, detail = '') {
  if (ids.has(id)) {
    console.log(`  FAIL  ${id}  DUPLICATE TEST ID`);
    fail++;
    return;
  }
  ids.add(id);
  if (ok) {
    pass++;
    console.log(`  PASS  ${id}  ${what}${detail ? `  [${detail}]` : ''}`);
  } else {
    fail++;
    console.log(`  FAIL  ${id}  ${what}`);
    if (detail) console.log(`          ${detail}`);
  }
}

// CARGO IS THE FRESHNESS CHECK, and it must be allowed to do that job.
//
// This was `if (existsSync(TOOL)) return;` until 2026-12-01, which is the
// defect the build-identity suite exists to catch (BI314): an existing binary
// is not a CURRENT binary, so a change to `mainnetgenesis.rs` was tested
// against whatever had been built before it. It mattered immediately -- this
// cycle changed the tool, and the stale binary had none of it.
//
// `cargo build` is run every time. It is a no-op when nothing changed.
function ensureBuilt() {
  const r = spawnSync('cargo', ['build', '--offline', '--locked', '--bin', 'mainnetgenesis'], {
    cwd: ORACLE,
    encoding: 'utf8',
    timeout: 900000,
  });
  if (r.status !== 0 || !existsSync(TOOL)) {
    throw new Error(
      `mainnetgenesis could not be built (cargo exit ${r.status}):\n${(r.stderr ?? '').slice(-1200)}`,
    );
  }
}

function run(args) {
  const r = spawnSync(TOOL, args, { encoding: 'utf8', timeout: 600000 });
  let j = null;
  const line = (r.stdout ?? '').split(/\r?\n/).reverse().find((l) => l.trim().startsWith('{'));
  if (line) {
    try {
      j = JSON.parse(line);
    } catch {
      /* not json */
    }
  }
  return { code: r.status, out: (r.stdout ?? '') + (r.stderr ?? ''), json: j };
}

function main() {
  ensureBuilt();
  t('MG001', 'the genesis tool is built', existsSync(TOOL), TOOL);

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== MG1xx  the inventory: what is decided, from the approved source ===');
  {
    const r = run(['--inventory', '--json']);
    t('MG101', 'the inventory runs', r.code === 0, `exit ${r.code}`);
    const j = r.json ?? {};
    t('MG102', 'the network id is veltris-mainnet', j.network_id === 'veltris-mainnet', j.network_id);
    t('MG103', 'the magic is VLTM = 564c544d', j.magic === '564c544d', j.magic);
    t('MG104', 'and the sighash chain id EQUALS the magic, so a signature verifies on no other network',
      j.chain_id === j.magic, `${j.chain_id} vs ${j.magic}`);
    t('MG105', 'addresses use the vltr prefix', j.address_hrp === 'vltr', j.address_hrp);
    t('MG106', 'the genesis nbits is decided', j.genesis_nbits === '1f080000', j.genesis_nbits);
    t('MG107', 'the proof-of-work parameters are the FULL tier: 16 MiB and 2^19 iterations',
      j.pow_scratchpad_bytes === 16 * 1024 * 1024 && j.pow_iterations === 524288,
      `${j.pow_scratchpad_bytes} bytes, ${j.pow_iterations} iterations`);
    t('MG108', 'and they are 64x the memory and 128x the work of the private testnet',
      j.pow_scratchpad_bytes / (256 * 1024) === 64 && j.pow_iterations / 4096 === 128, '');
    t('MG109', 'mainnet has NO premine: the genesis UTXO set is empty', j.premine_outputs === 0,
      `${j.premine_outputs} outputs`);
    t('MG110', 'the ports are decided', j.p2p_port === 30444 && j.relay_port === 30445 && j.rpc_port === 30446,
      `${j.p2p_port}/${j.relay_port}/${j.rpc_port}`);
    t('MG111', 'and a pool port is reserved but is not one of the defaults', j.pool_port === 30447, `${j.pool_port}`);

    t('MG121', 'THE GENESIS TIMESTAMP IS UNSET -- and it is a decision', j.genesis_timestamp === 'UNSET', j.genesis_timestamp);
    t('MG122', 'the genesis NONCE is unset -- and it is NOT a decision: it follows from the timestamp',
      j.genesis_nonce === 'UNSET', j.genesis_nonce);
    t('MG123', 'the genesis HASH is unset -- and it is not a decision either: it follows from both',
      j.genesis_hash === null, String(j.genesis_hash));
    t('MG124', 'THE SEED LIST IS UNSET -- and it is the second decision', j.seeds === null, String(j.seeds));
    t('MG125', 'so mainnet is not runnable', j.runnable === false, '');

    const text = run(['--inventory']).out;
    t('MG131', 'and the human inventory states that there are TWO decisions, not four',
      /SO: TWO decisions, not four/.test(text), '');
    t('MG132', 'and that the ceremony module refuses the mainnet profile',
      /REFUSES the mainnet profile/.test(text), '');
    t('MG133', 'and that nothing enforces the first-nonce rule for mainnet',
      /nothing enforces the FIRST-nonce rule/.test(text), '');
    t('MG134', 'and it prints the two runnable networks for comparison',
      /private testnet/.test(text) && /public testnet/.test(text), '');
  }

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== MG2xx  the verifier: a candidate it must refuse, and one it must accept ===');
  {
    let r = run(['--verify', '--json']);
    t('MG201', 'verifying without a timestamp and a nonce is refused', r.code === 2, `exit ${r.code}`);
    r = run(['--verify', '--timestamp', '1', '--json']);
    t('MG202', 'and without a nonce it is still refused', r.code === 2, `exit ${r.code}`);

    // A nonce that does not meet the target. The mainnet target is 2^243, so
    // the odds of an arbitrary nonce meeting it are 2^-13: a handful of
    // specific small nonces will not.
    r = run(['--verify', '--timestamp', '1', '--nonce', '0', '--json']);
    t('MG211', 'a candidate whose nonce does not meet the target is REFUSED',
      r.json?.verdict === 'REFUSED' && r.code === 1, `verdict ${r.json?.verdict}`);
    t('MG212', 'and the refusal says the digest is above the target, with both values',
      (r.json?.problems ?? []).some((p) => p.includes('does not meet the genesis target')),
      JSON.stringify(r.json?.problems?.[0])?.slice(0, 120));
    t('MG213', 'and it reports the digest it computed, so the claim can be checked',
      typeof r.json?.digest === 'string' && r.json.digest.length === 64, r.json?.digest);
    // 2^243 as 64 big-endian hex digits: 0x0008 then sixty zeros. Written out
    // in full rather than computed, so the assertion cannot agree with a
    // wrong value by sharing its arithmetic.
    t('MG214', 'and the target it compared against is exactly 2^243',
      r.json?.target === '0008' + '0'.repeat(60), r.json?.target);
    t('MG215', 'and the serialized header it hashed is 92 bytes of hex', (r.json?.header_hex ?? '').length === 184,
      `${(r.json?.header_hex ?? '').length} hex chars`);

    // A wrong claimed hash must be refused even when the work is fine.
    r = run(['--verify', '--timestamp', '1', '--nonce', '0', '--hash', 'ff'.repeat(32), '--json']);
    t('MG221', 'a claimed hash that does not match what the header hashes to is refused',
      (r.json?.problems ?? []).some((p) => p.includes('and the header hashes to')), '');
    r = run(['--verify', '--timestamp', '1', '--nonce', '0', '--hash', 'NOTHEX', '--json']);
    t('MG222', 'and a malformed hash is refused as malformed rather than as a mismatch',
      (r.json?.problems ?? []).some((p) => p.includes('64 lowercase hex digits')), '');
    r = run(['--verify', '--timestamp', '1', '--nonce', '0', '--hash', 'FF'.repeat(32), '--json']);
    t('MG223', 'and an UPPERCASE hash is refused, because the convention is lowercase',
      (r.json?.problems ?? []).some((p) => p.includes('64 lowercase hex digits')), '');

    // Determinism: the same inputs give the same digest, twice.
    const a = run(['--verify', '--timestamp', '1000', '--nonce', '7', '--json']).json;
    const b = run(['--verify', '--timestamp', '1000', '--nonce', '7', '--json']).json;
    t('MG231', 'the construction is deterministic: the same timestamp and nonce give the same digest',
      a?.digest === b?.digest && typeof a?.digest === 'string', a?.digest);
    const c = run(['--verify', '--timestamp', '1001', '--nonce', '7', '--json']).json;
    t('MG232', 'and a different timestamp gives a different digest, so the timestamp is in the preimage',
      a?.digest !== c?.digest, `${a?.digest?.slice(0, 16)} vs ${c?.digest?.slice(0, 16)}`);
    const d = run(['--verify', '--timestamp', '1000', '--nonce', '8', '--json']).json;
    t('MG233', 'and a different nonce gives a different digest, so the nonce is in it too',
      a?.digest !== d?.digest, `${a?.digest?.slice(0, 16)} vs ${d?.digest?.slice(0, 16)}`);
    t('MG234', 'and the serialized header differs only in the nonce field between those two',
      a?.header_hex?.slice(0, 168) === d?.header_hex?.slice(0, 168) &&
        a?.header_hex?.slice(168) !== d?.header_hex?.slice(168), '');

    t('MG241', 'and --first is reported as NOT CHECKED unless asked for, rather than silently assumed',
      /NOT CHECKED/.test(run(['--verify', '--timestamp', '1', '--nonce', '0']).out), '');
    r = run(['--verify', '--timestamp', '1', '--nonce', '0', '--first', '--json']);
    t('MG242', 'and asking for --first on a nonce that does not itself work is refused, not reported as first',
      (r.json?.problems ?? []).some((p) => p.includes('--first was asked for a nonce that does not itself work')), '');
  }

  // -----------------------------------------------------------------
  // MG25x  THE ACCEPT PATH. Added in cycle 10, because until then it had
  // never been executed: mainnet's target is 2^243, a valid nonce costs
  // 8,192 full-tier hashes in expectation -- about four hours of one core on
  // this host -- so every case above uses a nonce that FAILS. The refusals
  // were covered in detail and the "yes" had never run once.
  //
  // `--rehearse-target-pow2` compares the SAME digest from the SAME approved
  // construction against an easier target. Nothing about the header, the
  // preimage or the hash changes; only the number it is compared with. The
  // tool refuses a target that is not strictly easier than mainnet's and
  // gives a rehearsal a DIFFERENT VERDICT WORD, so no output of it can be
  // read as a mainnet verification.
  //
  // THE FIXTURE. Timestamp 1 (1970-01-01, which no ceremony could choose)
  // against 2^252: the first two nonces that meet it are 31 and 56, found by
  // searching upward from zero. Both are facts about the approved
  // construction, so they are written here as vectors -- if the construction
  // ever changes, these fail and say so. NEITHER meets the real mainnet
  // target, which MG253 asserts rather than assumes.
  console.log('');
  console.log('=== MG25x  the verifier ACCEPTS a working candidate (rehearsal target) ===');
  {
    const REHEARSE = ['--rehearse-target-pow2', '252'];
    const FIRST_VALID = '31';
    const SECOND_VALID = '56';

    let r = run(['--verify', '--timestamp', '1', '--nonce', '0', '--rehearse-target-pow2', '243', '--json']);
    t('MG251', 'a rehearsal target that is not STRICTLY EASIER than mainnet-s is refused',
      r.code === 2 && /STRICTLY EASIER/.test(r.out), `exit ${r.code}`);

    r = run(['--verify', '--timestamp', '1', '--nonce', FIRST_VALID, ...REHEARSE, '--json']);
    t('MG252', 'THE ACCEPT PATH: a nonce that meets the target is ACCEPTED, with no problems',
      r.code === 0 && r.json?.verdict === 'REHEARSAL_VALID' && (r.json?.problems ?? []).length === 0,
      `exit ${r.code}, verdict ${r.json?.verdict}, problems ${JSON.stringify(r.json?.problems)}`);
    t('MG253', 'and it is reported as NOT meeting the real mainnet target, which is still what `target` says',
      r.json?.meets_target === true && r.json?.meets_mainnet_target === false &&
        r.json?.target === '0008' + '0'.repeat(60) && r.json?.rehearsal === true,
      `meets ${r.json?.meets_target}, mainnet ${r.json?.meets_mainnet_target}, target ${r.json?.target}`);
    const digest = r.json?.digest;
    t('MG254', 'and the verdict is a DIFFERENT WORD from a real verification, never plain VALID',
      r.json?.verdict !== 'VALID' && /REHEARSAL/.test(r.json?.verdict ?? ''), r.json?.verdict);

    const text = run(['--verify', '--timestamp', '1', '--nonce', FIRST_VALID, ...REHEARSE]);
    t('MG255', 'the human output says, above the verdict, that this is not a mainnet verification',
      /THIS IS NOT A MAINNET VERIFICATION/.test(text.out) &&
        /REHEARSAL VALID/.test(text.out) && !/VERDICT: VALID/.test(text.out), '');

    // THE POSITIVE HALF OF THE HASH CHECK. MG221-MG223 cover three ways for
    // --hash to be wrong; none of them covered it being right.
    r = run(['--verify', '--timestamp', '1', '--nonce', FIRST_VALID, '--hash', digest ?? 'x', ...REHEARSE, '--json']);
    t('MG256', 'a CORRECT --hash is accepted, which no case before this one covered',
      r.code === 0 && (r.json?.problems ?? []).length === 0, JSON.stringify(r.json?.problems));

    // THE FIRST-NONCE RULE, DEMONSTRATED IN BOTH DIRECTIONS. This is the
    // check mainnet has no approved entry point for (MG133), and until now
    // only its refusal-on-an-invalid-nonce had been exercised.
    r = run(['--verify', '--timestamp', '1', '--nonce', FIRST_VALID, '--first', ...REHEARSE, '--json']);
    t('MG257', 'and --first CONFIRMS the first working nonce: every nonce below it was checked',
      r.code === 0 && r.json?.first_checked === true && r.json?.earlier_nonce === null &&
        (r.json?.problems ?? []).length === 0,
      `exit ${r.code}, earlier ${JSON.stringify(r.json?.earlier_nonce)}`);
    r = run(['--verify', '--timestamp', '1', '--nonce', SECOND_VALID, '--first', ...REHEARSE, '--json']);
    t('MG258', 'while a LATER working nonce is refused as not the first, and the earlier one is named',
      r.code === 1 && String(r.json?.earlier_nonce) === FIRST_VALID &&
        (r.json?.problems ?? []).some((p) => p.includes(`nonce ${FIRST_VALID} also meets the target`)),
      `earlier ${JSON.stringify(r.json?.earlier_nonce)}: ${JSON.stringify(r.json?.problems?.[0])}`);

    // AND THE SAME CANDIDATE AGAINST THE REAL TARGET, in the same run: the
    // rehearsal cannot be confused with a verification because the thing it
    // accepted is still refused when the target is mainnet's.
    r = run(['--verify', '--timestamp', '1', '--nonce', FIRST_VALID, '--json']);
    t('MG259', 'and without the rehearsal flag that same candidate is REFUSED against 2^243',
      r.code === 1 && r.json?.verdict === 'REFUSED' && r.json?.meets_target === false,
      `verdict ${r.json?.verdict}`);
  }

  // -----------------------------------------------------------------
  // MG5xx  THE CEREMONY RECORD (cycle 10, phase E)
  //
  // The mainnet ceremony happens once, and everyone who was not in the room
  // has to decide whether to believe its result. A record that states the
  // answer is a claim. A record whose every derived value is RECOMPUTED from
  // its two inputs by the approved construction, and refused on any
  // disagreement, is a check.
  //
  // SO EVERY ASSERTION BELOW THAT SAYS "ACCEPTED" HAS A MUTATION TWIN THAT
  // SAYS "REFUSED". A re-verifier that cannot refuse is a rubber stamp, and
  // the only way to know it can is to break a record and watch it bite. The
  // unchanged control (MG403) is there because the first run of this
  // mutation set failed ELEVEN TIMES OUT OF ELEVEN, including the control --
  // PowerShell had written the records with a byte-order mark, and the
  // control is what said so.
  console.log('');
  console.log('=== MG5xx  the ceremony record, re-derived and mutated ===');
  {
    const REHEARSE = ['--rehearse-target-pow2', '252'];
    const FIRST_VALID = '31';
    const SECOND_VALID = '56';
    const dir = mkdtempSync(join(tmpdir(), 'vltr-mg4-'));
    const base = join(dir, 'record.json');

    let r = run([
      '--verify', '--timestamp', '1', '--nonce', FIRST_VALID, ...REHEARSE, '--first',
      '--record', base, '--seeds', 'seed-a.invalid:19333,seed-b.invalid:19333',
    ]);
    t('MG501', 'a verification can write a ceremony record', r.code === 0 && existsSync(base), `exit ${r.code}`);

    let rec = {};
    try {
      rec = JSON.parse(readFileSync(base, 'utf8'));
    } catch (e) {
      rec = {};
    }
    const REQUIRED = [
      'kind', 'record_version', 'network_id', 'parameters_digest', 'timestamp', 'nonce',
      'digest', 'header_hex', 'target', 'meets_mainnet_target', 'rehearsal',
      'first_from_zero_checked', 'authentication',
    ];
    const missing = REQUIRED.filter((k) => !(k in rec));
    t('MG502', 'and it carries every field the re-verifier requires', missing.length === 0,
      `missing ${JSON.stringify(missing)}`);

    // Writes a record derived from `base` with `mutate` applied, and returns
    // what the re-verifier made of it. No byte-order mark: see the note above.
    const probe = (name, mutate, extra = []) => {
      const copy = JSON.parse(JSON.stringify(rec));
      mutate(copy);
      const p = join(dir, `${name}.json`);
      writeFileSync(p, `${JSON.stringify(copy, null, 2)}\n`, 'utf8');
      return run(['--verify-record', p, ...extra]);
    };

    r = probe('control', () => {});
    t('MG503', 'THE CONTROL: an unchanged record re-derives and is accepted',
      r.code === 0 && /VERDICT: REHEARSAL_RECORD_CONSISTENT/.test(r.out), `exit ${r.code}`);
    t('MG504', 'and it states that it does NOT authenticate whoever wrote it',
      /says NOTHING about who wrote the record/.test(r.out) && /no signature over it/.test(r.out));
    t('MG505', 'and that the first-from-zero claim was carried forward, not re-established',
      /CARRIED FORWARD/.test(r.out));

    r = probe('nonce', (o) => { o.nonce = Number(SECOND_VALID); });
    t('MG506', 'a changed nonce is REFUSED: the recorded digest is not what it produces',
      r.code === 1 && /RECORD_REFUSED/.test(r.out) && /recorded digest .* is not what timestamp 1 and nonce 56 produce/.test(r.out));

    r = probe('digest', (o) => { o.digest = '0'.repeat(64); });
    t('MG507', 'a changed digest is REFUSED', r.code === 1 && /RECORD_REFUSED/.test(r.out));

    r = probe('header', (o) => { o.header_hex = `ff${o.header_hex.slice(2)}`; });
    t('MG508', 'a changed header is REFUSED', r.code === 1 && /recorded header is not the header/.test(r.out));

    r = probe('target', (o) => { o.target = 'f'.repeat(64); });
    t('MG509', 'a changed target is REFUSED, naming mainnet-s real one',
      r.code === 1 && /is not mainnet's genesis target/.test(r.out));

    r = probe('params', (o) => { o.parameters_digest = 'a'.repeat(64); });
    t('MG510', 'a record made under different consensus parameters is REFUSED, and nothing further is compared',
      r.code === 1 && /are not the ones this build has/.test(r.out) && /Nothing further was compared/.test(r.out));

    // THE ONE THAT MATTERS MOST: a rehearsal that hides what it is would be
    // a rehearsal read as a mainnet verification.
    r = probe('hide-rehearsal', (o) => { o.rehearsal = false; });
    t('MG511', 'a rehearsal record with its flag cleared is REFUSED, because its nonce does not meet the real target',
      r.code === 1 && /must satisfy the real target/.test(r.out));

    r = probe('claim-mainnet', (o) => { o.meets_mainnet_target = true; });
    t('MG512', 'a record claiming it met mainnet-s target when it did not is REFUSED',
      r.code === 1 && /recomputation says false/.test(r.out));

    r = probe('kind', (o) => { o.kind = 'something-else'; });
    t('MG513', 'a file that is not a ceremony record is refused as such',
      r.code === 2 && /is not a mainnet genesis ceremony record/.test(r.out));

    r = probe('version', (o) => { o.record_version = 2; });
    t('MG514', 'a record from another format version is refused rather than re-interpreted',
      r.code === 2 && /is not 1, the only version this build reads/.test(r.out));

    // FAIL CLOSED. A missing `rehearsal` read as `false` is exactly the
    // MG511 case arriving by omission instead of by edit.
    r = probe('omit-rehearsal', (o) => { delete o.rehearsal; });
    t('MG515', 'a MISSING field is refused and nothing is assumed for it',
      r.code === 2 && /has no `rehearsal` field, and nothing is assumed for it/.test(r.out));

    // A byte-order mark is not a damaged record; Windows tooling adds one.
    const bom = join(dir, 'bom.json');
    writeFileSync(bom, `﻿${JSON.stringify(rec, null, 2)}\n`, 'utf8');
    r = run(['--verify-record', bom]);
    t('MG516', 'a leading byte-order mark is tolerated, not reported as corruption',
      r.code === 0 && /REHEARSAL_RECORD_CONSISTENT/.test(r.out), `exit ${r.code}`);

    // THE EXPENSIVE CHECK, opt-in, actually re-searching.
    r = probe('first-ok', () => {}, ['--recheck-first']);
    t('MG517', '--recheck-first RE-ESTABLISHES the first-from-zero rule by searching',
      r.code === 0 && /RE-ESTABLISHED by searching every nonce below it/.test(r.out), `exit ${r.code}`);

    const later = join(dir, 'later.json');
    run(['--verify', '--timestamp', '1', '--nonce', SECOND_VALID, ...REHEARSE, '--record', later]);
    const laterRec = JSON.parse(readFileSync(later, 'utf8'));
    laterRec.first_from_zero_checked = true;
    const lying = join(dir, 'lying.json');
    writeFileSync(lying, `${JSON.stringify(laterRec, null, 2)}\n`, 'utf8');
    r = run(['--verify-record', lying, '--recheck-first']);
    t('MG518', 'and it CATCHES a false first-from-zero claim, naming the earlier nonce',
      r.code === 1 && /nonce 31 also meets the target/.test(r.out), `exit ${r.code}`);

    // A refusal is recorded too: a record only of successes is a record of
    // what someone chose to keep.
    const refused = join(dir, 'refused.json');
    r = run(['--verify', '--timestamp', '1', '--nonce', '2', ...REHEARSE, '--record', refused]);
    let refusedRec = {};
    try {
      refusedRec = JSON.parse(readFileSync(refused, 'utf8'));
    } catch {
      refusedRec = {};
    }
    t('MG519', 'a REFUSED verification is recorded as well, carrying its verdict',
      r.code === 1 && refusedRec.verdict === 'REHEARSAL_REFUSED' &&
        (refusedRec.problems ?? []).length > 0,
      `verdict ${refusedRec.verdict}`);

    t('MG520', 'the seed list is recorded and marked UNVERIFIED, because the digest does not depend on it',
      Array.isArray(rec.seeds) && rec.seeds.length === 2 && rec.seeds_verified === false &&
        /does not depend/.test(rec.seeds_note ?? ''),
      `seeds ${JSON.stringify(rec.seeds)}, verified ${rec.seeds_verified}`);
    t('MG521', 'and the record says in its own text that it authenticates nobody',
      rec.authentication === 'none' && /launch blocker 9/.test(rec.authentication_note ?? ''));
    t('MG522', 'the parameters digest is reproducible from the text the record carries',
      typeof rec.parameters_text === 'string' && /genesis_target=/.test(rec.parameters_text) &&
        /pow_iterations=/.test(rec.parameters_text));

    // ---------------------------------------------------------------
    // MG53x  CYCLE 12: THE FOUR THINGS THE RE-VERIFIER DID NOT CHECK
    //
    // Codex returned an overall HOLD on the frozen cycle-10 snapshot, and
    // four of its findings are about this function. Every test below FAILED
    // against the cycle-11 binary; each names the finding it closes.
    //
    // All four share a shape worth stating: the record format carried a field
    // the verifier wrote and never read back. A field nothing reads is not a
    // neutral extra — a reader of the record believes it was checked, because
    // the point of the whole file is that nothing in it is trusted.
    console.log('');
    console.log('=== MG53x  cycle 12: fields the re-verifier wrote and never checked ===');

    // D1. The rehearsal fixture's nonce 31 meets 2^252. Nonce 2 does not meet
    // anything. A record that says "rehearsal against 2^252" while carrying
    // nonce 2's own derived fields is INTERNALLY consistent — every digest,
    // header and target in it is right for nonce 2 — and its nonce has done
    // no work at all. That is exactly what the rehearsal verdict used to
    // accept.
    const noWork = join(dir, 'rehearsal-no-work.json');
    run(['--verify', '--timestamp', '1', '--nonce', '2', ...REHEARSE, '--record', noWork]);
    let noWorkRec = {};
    try {
      noWorkRec = JSON.parse(readFileSync(noWork, 'utf8'));
    } catch {
      noWorkRec = {};
    }
    // Its own `problems` are cleared so the only thing left to catch it is the
    // proof-of-work check this cycle added.
    noWorkRec.problems = [];
    noWorkRec.verdict = 'REHEARSAL_VALID';
    const noWorkPath = join(dir, 'rehearsal-no-work-clean.json');
    writeFileSync(noWorkPath, `${JSON.stringify(noWorkRec, null, 2)}\n`, 'utf8');
    r = run(['--verify-record', noWorkPath]);
    t('MG531', 'D1: a rehearsal record whose nonce does not meet its OWN recorded target is REFUSED',
      r.code === 1 && /does not meet it/.test(r.out) && /RECORD_REFUSED/.test(r.out),
      `exit ${r.code}`);
    t('MG532', 'D1 control: the rehearsal record whose nonce DOES meet its target is still accepted',
      probe('d1-control', () => {}).code === 0, '');

    // D2. The first-from-zero re-search used `rehearsal_target` straight out
    // of the record and was NOT guarded by `rehearsal`. An unsatisfiable
    // target made the search find nothing, so the verifier printed its
    // strongest statement -- "RE-ESTABLISHED by searching every nonce below
    // it" -- about a search that could never succeed, decided by a field the
    // record controls.
    r = probe('d2-mainnet-with-rehearsal-target', (c) => {
      c.rehearsal = false;
      c.rehearsal_target = '0'.repeat(63) + '1';
      c.meets_mainnet_target = false;
    });
    t('MG533', 'D2: a record that says rehearsal=false and still carries a rehearsal_target is REFUSED',
      r.code === 1 && /carries a `rehearsal_target`/.test(r.out), `exit ${r.code}`);

    r = probe('d2-impossible-target', (c) => {
      c.rehearsal_target = '0'.repeat(63) + '1';
    }, ['--recheck-first']);
    t('MG534', 'D2: a rehearsal_target harder than mainnet-s is REFUSED, not used as the search target',
      r.code === 1 && /not strictly easier/.test(r.out), `exit ${r.code}`);
    t('MG535', 'D2: and the search is never reported as re-established off a refused target',
      !/RE-ESTABLISHED by searching/.test(r.out), '');

    r = probe('d2-malformed-target', (c) => {
      c.rehearsal_target = 'not-a-target';
    });
    t('MG536', 'D2: a MALFORMED rehearsal_target is REFUSED rather than falling back to mainnet-s',
      r.code === 1 && /not 64 hexadecimal/.test(r.out), `exit ${r.code}`);

    r = probe('d2-missing-target', (c) => {
      delete c.rehearsal_target;
    });
    t('MG537', 'D2: a rehearsal record with NO rehearsal_target is REFUSED, nothing is assumed',
      r.code === 1 && /rehearsal_target/.test(r.out), `exit ${r.code}`);

    r = probe('d2-zero-target', (c) => {
      c.rehearsal_target = '0'.repeat(64);
    });
    t('MG538', 'D2: a zero rehearsal_target is REFUSED: no digest can meet it',
      r.code === 1 && /is zero/.test(r.out), `exit ${r.code}`);

    // The positive half: the accepted target is reported, so a reader can see
    // WHICH target the nonce was judged against rather than inferring it.
    r = probe('d2-reports-target', () => {}, ['--json']);
    t('MG539', 'D2: an accepted rehearsal reports the target it used AND that the nonce meets it',
      r.code === 0 && typeof r.json?.rehearsal_target_accepted === 'string' &&
        r.json?.rehearsal_nonce_meets_its_target === true &&
        r.json?.target_source === 'compiled into this build from the approved snapshot',
      `accepted ${r.json?.rehearsal_target_accepted}, meets ${r.json?.rehearsal_nonce_meets_its_target}`);

    // D3. `--recheck-first` against a record that claims nothing used to skip
    // the search, record no problem, and exit 0 with RECORD_CONSISTENT. The
    // operator asked for a verification, it did not run, and nothing said so.
    r = probe('d3-no-claim', (c) => {
      c.first_from_zero_checked = false;
    }, ['--recheck-first']);
    t('MG540', 'D3: --recheck-first on a record that claims no first-from-zero is REFUSED, not skipped',
      r.code === 1 && /was NOT performed/.test(r.out), `exit ${r.code}`);
    t('MG541', 'D3 control: without --recheck-first the same record is accepted and says NOT CLAIMED',
      (() => {
        const c = probe('d3-control', (x) => {
          x.first_from_zero_checked = false;
        });
        return c.code === 0 && /NOT CLAIMED/.test(c.out);
      })(), '');

    // D4. digest_be256 was written into every record and was absent from the
    // required-field list, so it was never compared. A consumer reading the
    // big-endian form rather than `digest` took an unverified number.
    r = probe('d4-be256', (c) => {
      c.digest_be256 = '0'.repeat(63) + '7';
    });
    t('MG542', 'D4: a digest_be256 that contradicts the record-s own digest is REFUSED',
      r.code === 1 && /digest_be256/.test(r.out), `exit ${r.code}`);
    r = probe('d4-be256-missing', (c) => {
      delete c.digest_be256;
    });
    // EXIT 2, NOT 1, AND THE DIFFERENCE IS THE POINT: a record with a field
    // left out is MALFORMED (2), a record whose field disagrees with the
    // recomputation is REFUSED (1). MG542 asserts the second. The first draft
    // of this test expected 1 and was wrong about the tool, not the other way
    // round.
    t('MG543', 'D4: and a MISSING digest_be256 is refused as malformed, nothing assumed for it',
      r.code === 2 && /digest_be256/.test(r.out) && /nothing is assumed/.test(r.out),
      `exit ${r.code}`);

    // D4. `authentication` was read as a required string and copied into this
    // tool-s own JSON output unchecked. A record claiming to be signed had
    // that claim repeated by the one tool a reader trusts about it.
    r = probe('d4-auth-claim', (c) => {
      c.authentication = 'signed by the Veltris release key';
    });
    t('MG544', 'D4: a record CLAIMING authentication is REFUSED, because no key can make that true',
      r.code === 1 && /only value this build accepts/.test(r.out), `exit ${r.code}`);
    r = probe('d4-auth-claim-json', (c) => {
      c.authentication = 'signed by the Veltris release key';
    }, ['--json']);
    t('MG545', 'D4: and the refusal records authentication_accepted=false beside the claim it refused',
      r.json?.authentication_accepted === false && r.json?.authenticates_the_publisher === false,
      `accepted ${r.json?.authentication_accepted}`);

    // D4. earlier_nonce was null both when a search found nothing and when no
    // search ran. A machine consumer reading it beside RECORD_CONSISTENT
    // concluded the claim had been established.
    r = probe('d4-not-searched', () => {}, ['--json']);
    t('MG546', 'D4: a record verified WITHOUT --recheck-first reports first_from_zero_searched=false',
      r.code === 0 && r.json?.first_from_zero_searched === false && r.json?.earlier_nonce === null,
      `searched ${r.json?.first_from_zero_searched}`);
    r = probe('d4-searched', () => {}, ['--recheck-first', '--json']);
    t('MG547', 'D4: and WITH it, searched=true -- so a null earlier_nonce now means "searched, found none"',
      r.code === 0 && r.json?.first_from_zero_searched === true && r.json?.earlier_nonce === null,
      `searched ${r.json?.first_from_zero_searched}`);

    // -----------------------------------------------------------------
    console.log('');
    console.log('=== MG6xx  cycle 13: the writer fields the reader still never took out ===');

    // CODEX, CYCLE 12: "`verify_record` still leaves writer fields including
    // `earlier_nonce`, the original `verdict`, and `parameters_text`
    // unchecked. It can also report the first-nonce search as re-established
    // for a refused record whose candidate nonce itself fails the selected
    // target."
    //
    // Every field below is written into every record by `write_record` and was
    // never read back, so a record could carry any value for it. The `probe`
    // helper above mutates the ACCEPTED control record, so each case differs
    // from a passing record in exactly one field — which is what makes a
    // refusal attributable.

    // --- parameters_text: the field a HUMAN reads ---
    r = probe('c13-params-text-contradicts-digest', (c) => {
      c.parameters_text = c.parameters_text.replace('premine_outputs=0', 'premine_outputs=9999');
    });
    t('MG601', 'parameters_text that does not hash to parameters_digest is REFUSED',
      r.code === 1 && /does not hash to `parameters_digest`/.test(r.out), `exit ${r.code}`);
    t('MG602', 'and the refusal says why it matters: the text is what a reader reads',
      /what a reader reads/.test(r.out), '');
    r = probe('c13-params-text-missing', (c) => {
      delete c.parameters_text;
    });
    t('MG603', 'a MISSING parameters_text is refused and nothing is assumed for it',
      r.code === 1 && /no `parameters_text`/.test(r.out), `exit ${r.code}`);

    // --- verdict: the ceremony's own conclusion ---
    r = probe('c13-verdict-unknown', (c) => {
      c.verdict = 'PROBABLY_FINE';
    });
    t('MG604', 'a verdict this tool never writes is REFUSED rather than ignored',
      r.code === 1 && /not one of the four this tool writes/.test(r.out), `exit ${r.code}`);
    r = probe('c13-verdict-mainnet-on-rehearsal', (c) => {
      c.verdict = 'VALID';
    });
    t('MG605', 'a MAINNET verdict on a rehearsal record is REFUSED: the two must not be confused',
      r.code === 1 && /rehearsal verdict on a mainnet record/.test(r.out), `exit ${r.code}`);
    r = probe('c13-verdict-valid-with-problems', (c) => {
      c.problems = ['the ceremony recorded this as a problem'];
    });
    t('MG606', 'a VALID verdict beside its own listed problems is REFUSED',
      r.code === 1 && /did not conclude that it was valid/.test(r.out), `exit ${r.code}`);
    r = probe('c13-verdict-refused-without-problems', (c) => {
      c.verdict = 'REHEARSAL_REFUSED';
    });
    t('MG607', 'and a REFUSED verdict with nothing to account for it is REFUSED too',
      r.code === 1 && /nothing in it to account for the refusal/.test(r.out), `exit ${r.code}`);
    r = probe('c13-verdict-missing', (c) => {
      delete c.verdict;
    });
    t('MG608', 'a MISSING verdict is refused, nothing assumed',
      r.code === 1 && /no `verdict`/.test(r.out), `exit ${r.code}`);
    r = probe('c13-problems-not-strings', (c) => {
      c.problems = [{ hidden: 'inside an object a loose reader would skip' }];
    });
    t('MG609', 'a problems list holding anything but strings is refused, not filtered',
      r.code === 1 && /`problems`\[0\] is not a string/.test(r.out), `exit ${r.code}`);

    // --- earlier_nonce: half of the first-from-zero claim ---
    r = probe('c13-earlier-not-below', (c) => {
      c.earlier_nonce = Number(FIRST_VALID);
    });
    t('MG610', 'an earlier_nonce that is not below the nonce is REFUSED',
      r.code === 1 && /is not below the record's nonce/.test(r.out), `exit ${r.code}`);
    r = probe('c13-earlier-with-no-problems', (c) => {
      c.earlier_nonce = 7;
    });
    t('MG611', 'an earlier_nonce named beside an empty problems list is REFUSED as self-contradictory',
      r.code === 1 && /self-contradictory/.test(r.out), `exit ${r.code}`);
    r = probe('c13-earlier-missing', (c) => {
      delete c.earlier_nonce;
    });
    t('MG612', 'a MISSING earlier_nonce is refused: present-but-null and absent are different',
      r.code === 1 && /no `earlier_nonce`/.test(r.out), `exit ${r.code}`);
    // MG613 IS THE CONTROL FOR MG614, and the first version of it was WRONG.
    // It asserted that this record is refused, and it is not: an
    // `earlier_nonce` of 3 below a nonce of 31, a non-empty problems list and a
    // REHEARSAL_REFUSED verdict are mutually consistent -- that is precisely
    // the correct record of a ceremony whose first-from-zero search failed.
    // Nothing is wrong with it until the search is RE-RUN and disagrees. The
    // test was asking the tool to refuse a well-formed record; the tool was
    // right and the assertion was not. Kept as the control it should have been,
    // because it is what makes MG614's refusal attributable to the re-run
    // rather than to the mutation.
    r = probe('c13-earlier-carried-forward', (c) => {
      c.earlier_nonce = 3;
      c.problems = ['nonce 3 also meets the target, so 31 is not the first from zero'];
      c.verdict = 'REHEARSAL_REFUSED';
    });
    t('MG613', 'CONTROL: that same record is CONSISTENT without a re-run, and says it carried the claim forward',
      r.code === 0 && /CARRIED FORWARD/.test(r.out), `exit ${r.code}`);
    r = probe('c13-earlier-disagrees-rerun', (c) => {
      c.earlier_nonce = 3;
      c.problems = ['nonce 3 also meets the target, so 31 is not the first from zero'];
      c.verdict = 'REHEARSAL_REFUSED';
    }, ['--recheck-first']);
    t('MG614', 'the re-established search compares its answer with the record-s, and says so when they differ',
      r.code === 1 && /search disagrees with the record/.test(r.out), `exit ${r.code}`);

    // --- seeds_verified: a claim no build can make ---
    r = probe('c13-seeds-verified', (c) => {
      c.seeds_verified = true;
    });
    t('MG615', 'a record claiming its seeds were verified is REFUSED: no build can establish that',
      r.code === 1 && /no build can establish it/.test(r.out), `exit ${r.code}`);

    // --- THE FALSE FIRST-NONCE CLAIM, which is the sharpest of these ---
    //
    // A rehearsal target strictly easier than mainnet's (so it passes
    // `required_rehearsal_target`) but harder than the control nonce's digest
    // (so the candidate FAILS it). The record is refused for the failing
    // nonce either way; what used to happen alongside the refusal is that the
    // verifier searched every nonce below it, found none, and printed its
    // strongest sentence -- "RE-ESTABLISHED by searching every nonce below
    // it" -- about the record it was refusing. Finding no hit below a failing
    // candidate establishes nothing: there is no first hit for it to be first
    // of.
    const HARD_BUT_LEGAL = '0100000000000000000000000000000000000000000000000000000000000000';
    r = probe('c13-failing-candidate', (c) => {
      c.rehearsal_target = HARD_BUT_LEGAL;
    }, ['--recheck-first', '--json']);
    t('MG616', 'a candidate that fails its own target is REFUSED', r.code === 1,
      `exit ${r.code}`);
    t('MG617', 'and the first-from-zero claim is NOT reported as re-established',
      !/RE-ESTABLISHED by searching/.test(r.json?.first_from_zero ?? ''),
      r.json?.first_from_zero ?? '(none)');
    t('MG618', 'it says instead that there is no first-from-zero hit for it to be first of',
      /no first-from-zero hit for it to be first of/.test(r.json?.first_from_zero ?? ''),
      r.json?.first_from_zero ?? '(none)');
    t('MG619', 'and first_from_zero_searched is false, so earlier_nonce=null claims nothing',
      r.json?.first_from_zero_searched === false && r.json?.earlier_nonce === null,
      `searched ${r.json?.first_from_zero_searched}`);
    t('MG620', 'and the target it was judged against is still the recorded rehearsal one, not mainnet-s',
      r.json?.rehearsal_target_accepted === HARD_BUT_LEGAL &&
        r.json?.rehearsal_nonce_meets_its_target === false,
      `${r.json?.rehearsal_target_accepted}`);

    // THE CONTROL for MG616-MG620. The same flags on the unchanged record DO
    // re-establish the claim -- so the four assertions above are measuring the
    // candidate check and not a search that has stopped running.
    r = probe('c13-failing-candidate-control', () => {}, ['--recheck-first', '--json']);
    t('MG621', 'CONTROL: a candidate that DOES meet its target still re-establishes the search',
      r.code === 0 && /RE-ESTABLISHED by searching/.test(r.json?.first_from_zero ?? '') &&
        r.json?.first_from_zero_searched === true,
      r.json?.first_from_zero ?? '(none)');

    // A record of another chain has nothing to re-establish here either: the
    // comparison block stops at the parameter mismatch, so searching under
    // THIS build's parameters would answer a question nobody asked.
    r = probe('c13-other-parameters', (c) => {
      c.parameters_digest = 'f'.repeat(64);
    }, ['--recheck-first', '--json']);
    t('MG622', 'a record made under other consensus parameters re-establishes nothing',
      r.code === 1 && /other consensus parameters/.test(r.json?.first_from_zero ?? '') &&
        r.json?.first_from_zero_searched === false,
      r.json?.first_from_zero ?? '(none)');

    rmSync(dir, { recursive: true, force: true });
  }

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== MG3xx  the ceremony compute budget ===');
  {
    const r = run(['--cost', '--samples', '2', '--json']);
    t('MG301', 'the cost mode runs', r.code === 0, `exit ${r.code}`);
    const j = r.json ?? {};
    t('MG302', 'it reports the FULL-tier parameters, not a testnet one',
      j.scratchpad_bytes === 16 * 1024 * 1024 && j.iterations === 524288, `${j.scratchpad_bytes}/${j.iterations}`);
    t('MG303', 'and the expected hash count is 8192, computed from the 2^243 target',
      j.expected_hashes === 8192, String(j.expected_hashes));
    t('MG304', 'and it measured a real per-hash time on this host', (j.seconds_per_hash ?? 0) > 0,
      `${j.seconds_per_hash?.toFixed(4)} s per hash`);
    t('MG305', 'and took as many samples as it was asked for', (j.samples ?? []).length === 2, `${j.samples?.length}`);
    t('MG306', 'and the expected single-threaded time is the product of the two',
      Math.abs((j.expected_seconds_single_threaded ?? 0) - j.expected_hashes * j.seconds_per_hash) < 1e-6, '');
    const text = run(['--cost', '--samples', '1']).out;
    t('MG307', 'and it says plainly that this is a measurement on THIS host, not a promise about the ceremony machine',
      /not a promise about the ceremony/.test(text), '');
    t('MG308', 'and that the search is memoryless, so the expectation is not a deadline',
      /memoryless/.test(text), '');
    t('MG309', 'and that nothing was selected: the timing used timestamp 1 and nonces from zero',
      /Nothing was selected/.test(text) && /timestamp 1 and nonces from zero/.test(text), '');
  }

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== MG4xx  the tool selects nothing ===');
  {
    const r = run(['--grind']);
    t('MG401', 'there is no mode that chooses a timestamp: an unknown flag is refused', r.code === 2, `exit ${r.code}`);
    const text = run(['--verify', '--timestamp', '1000', '--nonce', '7']).out;
    t('MG402', 'and a successful verification says it has not endorsed the timestamp',
      /says NOTHING about whether the timestamp is the right one/.test(text) || /VERDICT: REFUSED/.test(text), '');
    t('MG403', 'and the inventory does not print any candidate value for the two blanks',
      !/genesis timestamp   [0-9]/.test(run(['--inventory']).out), '');
  }

  console.log('');
  console.log('=== TOTALS ===');
  console.log(`  unique test ids : ${ids.size}`);
  console.log(`  passed          : ${pass}`);
  console.log(`  failed          : ${fail}`);
}

try {
  main();
} catch (e) {
  console.log(`  FAIL  MG000  the suite could not run: ${e.message}`);
  fail++;
  console.log('');
  console.log('=== TOTALS ===');
  console.log(`  unique test ids : ${ids.size + 1}`);
  console.log(`  passed          : ${pass}`);
  console.log(`  failed          : ${fail}`);
}
process.exit(fail > 0 ? 1 : 0);
