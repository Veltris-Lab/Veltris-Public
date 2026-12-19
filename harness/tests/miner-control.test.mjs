// CYCLE 8, PRIORITY C: the miner behaviours cycle 7 did not have.
//
// Cycle 7 established that the economic chain can be mined by a separate
// process -- `tests/econ-mining.test.mjs` covers the template, the nonce
// search and a block `connect_block` accepts. Priority C asked for the
// CONTROL behaviours around that, and this suite is about those:
//
//   C-1  the proof-of-work parameters, now published by the node, are
//        CONSUMED -- verified by the miner against the ones it is about to
//        hash with, and a disagreement refuses before a single hash;
//   C-3  the GPU decision is made once, at startup, by trying it, and the
//        default on failure is to STOP rather than quietly mine on a CPU;
//   C-4  duplicate work: the same accepted block, submitted again, and
//        whatever the node says recorded as what it said;
//   C-5  controlled shutdown through a stop file, and a final line that names
//        why the run ended.
//
// WHY C-1 IS TESTED AGAINST A NODE THAT PUBLISHES NOTHING. `rpcserve` links
// the APPROVED snapshot, which has no `powparams` member -- the publication
// is in the client source candidate. That is not a gap in this suite, it is
// the more interesting half: a miner has to work against both, and "I was
// told" must not read the same as "I checked". So the absent case is asserted
// here against the approved server, and the present case is asserted in the
// client candidate's own tests (`c8_d1_*` in `src/econ_rpc/tests.rs`), where
// the publication can be compared against the chain's own accessors.
//
// WHAT THIS TOUCHES. A disposable private-testnet chain under its own temp
// directory and a loopback listener. No VM, no wallet, no public network, and
// the mainnet profile is never mined -- it cannot be.

import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, existsSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { randomUUID } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const ORACLE = join(ROOT, 'rust-oracle');
const EXT = process.platform === 'win32' ? '.exe' : '';

let pass = 0;
let fail = 0;
const failures = [];

function ok(id, what, condition, detail = '') {
  if (condition) {
    pass++;
    console.log(`  [PASS] ${id}  ${what}`);
  } else {
    fail++;
    failures.push(`${id} ${what}`);
    console.log(`  [FAIL] ${id}  ${what}`);
    if (detail) console.log(`         ${String(detail).slice(0, 600)}`);
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Build every binary this suite needs, ONCE, before anything runs. */
function buildAll(binaries) {
  const out = {};
  for (const b of binaries) {
    const r = spawnSync('cargo', ['build', '--offline', '--bin', b], {
      cwd: ORACLE,
      encoding: 'utf8',
      timeout: 900000,
    });
    const exe = join(ORACLE, 'target', 'debug', `${b}${EXT}`);
    if (r.status !== 0 || !existsSync(exe)) {
      throw new Error(`${b} could not be built (cargo exit ${r.status}):\n${(r.stderr ?? '').slice(-1200)}`);
    }
    out[b] = exe;
  }
  return out;
}

const BIN = buildAll(['rpcserve', 'econminer']);
const work = mkdtempSync(join(tmpdir(), 'veltris-c8-miner-'));
const servers = [];

async function startServer(label, args) {
  const dir = join(work, label);
  const addrFile = join(work, `${label}.addr`);
  const proc = spawn(BIN.rpcserve, ['--dir', dir, '--addr', '127.0.0.1:0', '--addr-file', addrFile, ...args], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  let err = '';
  proc.stdout.on('data', (d) => (out += d.toString()));
  proc.stderr.on('data', (d) => (err += d.toString()));
  const rec = { proc, dir, label, get out() { return out; }, get err() { return err; } };
  servers.push(rec);
  const deadline = Date.now() + 300000;
  while (Date.now() < deadline) {
    if (existsSync(addrFile)) {
      const a = readFileSync(addrFile, 'utf8').trim();
      if (a) {
        rec.addr = a;
        return rec;
      }
    }
    if (proc.exitCode !== null) throw new Error(`${label} exited ${proc.exitCode}\n${out}\n${err}`);
    await sleep(150);
  }
  throw new Error(`${label} never announced an address\n${out}\n${err}`);
}

async function stopServer(rec) {
  try {
    writeFileSync(join(rec.dir, 'STOP'), 'x');
  } catch {
    /* already gone */
  }
  const deadline = Date.now() + 60000;
  while (Date.now() < deadline && rec.proc.exitCode === null) await sleep(100);
  if (rec.proc.exitCode === null) {
    try {
      rec.proc.kill();
    } catch {
      /* gone */
    }
    await sleep(300);
  }
}

/** Run econminer to completion and return its output and status. */
function miner(args, timeout = 600000) {
  const r = spawnSync(BIN.econminer, args, { encoding: 'utf8', timeout });
  return { status: r.status, text: `${r.stdout ?? ''}${r.stderr ?? ''}` };
}

const PRIVATE = 'veltris-private-testnet-1';
const PUBLIC = 'veltris-public-testnet-1';

async function main() {
  const TOKEN = `c8-miner-${randomUUID()}`;

  console.log('');
  console.log('=== MC1xx  arguments the miner refuses before it touches a node ===');
  // Each of these is refused with a reason, and none of them needs a server.
  // A miner that accepted any of them would mine work nobody can use.
  {
    const cases = [
      [['--network', 'veltris-mainnet'], /cannot be mined/, 'mainnet'],
      [['--network', 'veltris-nonsense'], /unknown network/, 'an unknown network'],
      [['--network', PRIVATE, '--threads', '0'], /would mine nothing/, '--threads 0'],
      [['--network', PRIVATE, '--nonce-stride', '0'], /for ever/, '--nonce-stride 0'],
      [['--network', PRIVATE, '--batch', '0'], /would hash nothing/, '--batch 0'],
      [['--network', PRIVATE, '--batch', '4096'], /GPU_MAX_BATCH/, '--batch above the cap'],
      [['--network', PRIVATE, '--gpu', '--threads', '2'], /one batched thread/, '--gpu with threads'],
      [['--network', PRIVATE, '--gpu', '--nonce-stride', '2'], /consecutive nonces/, '--gpu with a stride'],
      [['--network', PRIVATE, '--gpu-fallback', 'cpu'], /only means anything with --gpu/, '--gpu-fallback without --gpu'],
      [['--network', PRIVATE, '--gpu', '--gpu-fallback', 'maybe'], /takes `refuse` or `cpu`/, 'an unknown --gpu-fallback'],
    ];
    for (const [args, re, label] of cases) {
      const r = miner(['--url', 'http://127.0.0.1:1/', ...args], 60000);
      ok(`MC1-${label}`, `${label} is refused`, r.status !== 0 && re.test(r.text), r.text);
    }
    // CONTROL: the arguments those cases vary ARE otherwise acceptable --
    // they get past parsing and fail on the unreachable node instead.
    const good = miner(['--url', 'http://127.0.0.1:1/', '--network', PRIVATE, '--blocks', '1', '--seconds', '5'], 60000);
    ok('MC1-control', 'CONTROL: a well-formed command gets past parsing and fails at the node', /getchaininfo failed/.test(good.text), good.text);
  }

  console.log('');
  console.log('=== MC2xx  the network cross-check, against a real node ===');
  const s = await startServer('mc2', ['--integrated', '--token', TOKEN, '--blocks', '2']);
  {
    // The right network: accepted, and it says what it checked.
    //
    // `--blocks 1`, not 0. The powparams line is printed when a template
    // arrives, and `--blocks 0` means "mine nothing" -- so the loop never
    // runs and the line never appears. That is this suite's error, not the
    // miner's: a miner that fetched a template when told to mine nothing
    // would be the wrong fix.
    const r = miner(['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--blocks', '1', '--seconds', '120'], 300000);
    ok('MC201', 'the correct --network is accepted', r.status === 0, r.text);
    ok('MC202', 'the node published no powparams, and the miner SAYS SO', /powparams NOT PUBLISHED/.test(r.text), r.text);
    ok('MC203', 'it names the cross-check it used instead', /chainid cross-check/.test(r.text), r.text);
    // The wrong network: refused on the chain id, which is in the preimage of
    // every hash, so a wrong one cannot produce work anyone accepts.
    const w = miner(['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PUBLIC, '--blocks', '0', '--seconds', '1'], 120000);
    ok('MC204', 'a wrong --network is refused', w.status !== 0, w.text);
    ok('MC205', 'the refusal is on the chain id', /chain id/.test(w.text), w.text);
    ok('MC206', 'and it explains why mining anyway would be useless', /invalid work/.test(w.text), w.text);
  }

  console.log('');
  console.log('=== MC3xx  the GPU decision, made once and out loud ===');
  {
    // Whichever is true of this build, the miner must say which and must not
    // be silent about it. A build with no CUDA must REFUSE by default.
    const r = miner(['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--gpu', '--blocks', '0', '--seconds', '1'], 180000);
    const available = /gpu\s+AVAILABLE/.test(r.text);
    const refused = /no GPU backend is available/.test(r.text);
    ok('MC301', 'the miner reported the GPU decision one way or the other', available || refused, r.text);
    if (refused) {
      ok('MC302', 'with no GPU, --gpu alone REFUSES rather than mining on the CPU', r.status !== 0, r.text);
      ok('MC303', 'the refusal says nothing was mined', /Nothing was\s+mined/.test(r.text), r.text);
      ok('MC304', 'it names the two ways forward', /nvcc/.test(r.text) && /--gpu-fallback cpu/.test(r.text), r.text);
      // And the fallback, asked for by name, says it is NOT a GPU run.
      const f = miner(['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--gpu', '--gpu-fallback', 'cpu', '--blocks', '0', '--seconds', '1'], 180000);
      ok('MC305', '--gpu-fallback cpu continues', f.status === 0, f.text);
      ok('MC306', 'and says in capitals that it is not a GPU run', /IT IS NOT A GPU RUN/.test(f.text), f.text);
      // A selftest must refuse outright: with no GPU both paths are the same
      // code, so the comparison would pass and mean nothing.
      const t = miner(['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--selftest'], 180000);
      ok('MC307', '--selftest refuses with no GPU backend', t.status !== 0, t.text);
      ok('MC308', 'and says why a CPU-only selftest would be meaningless', /meaningless|same code/.test(t.text), t.text);
    } else {
      ok('MC302', 'with a GPU, --gpu proceeds', r.status === 0, r.text);
      ok('MC303', 'the probe was a real one-nonce batch', /one-nonce batch returned a digest/.test(r.text), r.text);
      const t = miner(['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--selftest'], 600000);
      ok('MC304', '--selftest runs and compares every digest', t.status === 0 && /digests equal/.test(t.text), t.text);
    }
  }

  console.log('');
  console.log('=== MC4xx  mining one block, then submitting it again ===');
  {
    const r = miner(
      ['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--blocks', '1', '--seconds', '240', '--resubmit'],
      600000,
    );
    ok('MC401', 'the miner accepted a block', r.status === 0 && /accepted height/.test(r.text), r.text);
    ok('MC402', 'it then submitted the SAME block again', /resubmit height/.test(r.text), r.text);
    // Whatever the node answers is recorded as what it answered. Both
    // outcomes are legitimate -- the point is that it is measured.
    const again = /resubmit height \d+ ACCEPTED AGAIN/.test(r.text);
    const refusedAgain = /resubmit height \d+ refused/.test(r.text);
    ok('MC403', 'the duplicate submission has a recorded outcome', again || refusedAgain, r.text);
    console.log(`         duplicate outcome: ${again ? 'accepted again' : 'refused'}`);
    ok('MC404', 'the summary counts the cancellations', /cancelled=\d+/.test(r.text), r.text);
    ok('MC405', 'the run says why it ended', /^ended\s+/m.test(r.text), r.text);
    ok(
      'MC406',
      'the hashrate note still says this is a private-testnet number',
      /PRIVATE-TESTNET hashrate/.test(r.text),
      r.text,
    );
  }

  console.log('');
  console.log('=== MC5xx  the stop file ends a run between blocks ===');
  {
    const stopFile = join(work, 'miner-stop');
    writeFileSync(stopFile, 'x');
    // Already present, so the very first loop check ends it: nothing is
    // searched and nothing is submitted.
    const r = miner(
      ['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--blocks', '5', '--seconds', '120', '--stop-file', stopFile],
      180000,
    );
    ok('MC501', 'the run ends cleanly', r.status === 0, r.text);
    ok('MC502', 'it names the stop file as the reason', /ended\s+stop file appeared/.test(r.text), r.text);
    ok('MC503', 'no template was fetched', /templates=0/.test(r.text), r.text);
    ok('MC504', 'and nothing was submitted', /submitted=0/.test(r.text), r.text);
    // CONTROL: without the stop file the same command DOES fetch a template.
    const c = miner(
      ['--url', `http://${s.addr}/`, '--token', TOKEN, '--network', PRIVATE, '--blocks', '1', '--seconds', '60'],
      180000,
    );
    ok('MC505', 'CONTROL: without the stop file a template IS fetched', /templates=[1-9]/.test(c.text), c.text);
  }

  await stopServer(s);

  console.log('');
  console.log(`assertions: ${pass + fail}`);
  console.log(`failed: ${fail}`);
  if (fail) {
    console.log('');
    for (const f of failures) console.log(`  FAILED: ${f}`);
  }
}

main()
  .catch((e) => {
    console.log(`  [FAIL] MC000  the suite itself: ${e.message}`);
    fail++;
    console.log('');
    console.log(`assertions: ${pass + fail}`);
    console.log(`failed: ${fail}`);
  })
  .finally(() => {
    for (const s of servers) {
      try {
        if (s.proc.exitCode === null) s.proc.kill();
      } catch {
        /* gone */
      }
    }
    try {
      rmSync(work, { recursive: true, force: true });
    } catch {
      /* a chain file may still be held; the temp directory is disposable */
    }
    process.exit(fail ? 1 : 0);
  });
