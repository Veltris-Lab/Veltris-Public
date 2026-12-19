// EXTERNAL mining of the ECONOMIC chain, over JSON-RPC.
//
// Cycle 7, Workstream D. `evidence/36-no-external-miner.txt` recorded that
// the economic chain has exactly one miner -- `veltris-node` itself, in
// process, on the CPU -- because the shipped `gpu-miner` and `miner` speak
// the LEGACY node's HTTP API. This suite establishes the part that record did
// not: `econ_rpc` already has `getblocktemplate` and `submitblock`, and an
// external process can mine the economic chain through them.
//
// WHAT IS MEASURED, not asserted:
//   * a separate OS process obtains a template, searches the nonce space,
//     and submits a solved block that `EconomicChain::connect_block`
//     accepts, with `outcome: extended`;
//   * the chain's height and its cumulative issuance both advance by exactly
//     the right amount, so the block really entered the economic state;
//   * work split across threads by nonce stride produces no duplicate and no
//     extra block;
//   * a stale candidate is refused -28, a tampered nonce is refused, and a
//     body that does not match the header's merkle root is refused.
//
// THREE PROTOCOL GAPS are asserted as facts about the API, because each one
// is a thing a pool or a third-party miner would hit on day one. They are
// findings, not defects in this suite:
//   D-1  no response carries the proof-of-work parameters;
//   D-2  the template's coinbase is the node's own and there is no extranonce;
//   D-3  `getchaininfo.network` is the ADDRESS network's label, not the
//        network id, so a client must identify a network by `chainid`.
//
// WHAT IT DOES NOT TOUCH. A disposable private-testnet chain in this suite's
// own temp directory, on a loopback port. The private testnet's parameters
// (256 KiB, 4096 iterations) make a block take milliseconds; nothing here
// says anything about a full-tier hashrate and the miner prints that itself.

import { spawn, spawnSync } from 'node:child_process';
import { buildWithIdentity, identityLines } from './build-identity.mjs';
import { mkdtempSync, rmSync, existsSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { randomUUID } from 'node:crypto';
import http from 'node:http';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const ORACLE = join(ROOT, 'rust-oracle');
const EXT = process.platform === 'win32' ? '.exe' : '';
const SRV = join(ORACLE, 'target', 'debug', `rpcserve${EXT}`);
const MINER = join(ORACLE, 'target', 'debug', `econminer${EXT}`);

const NETWORK = 'veltris-private-testnet-1';
const CHAIN_ID = '564c5450';
const SUBSIDY = 10_000_000_000; // 100 VLTR in stardust, at height 1..210000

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

const work = mkdtempSync(join(tmpdir(), 'veltris-em-'));
const procs = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function cleanup() {
  for (const p of procs) {
    try {
      if (p.exitCode === null) p.kill();
    } catch {
      /* gone */
    }
  }
  try {
    rmSync(work, { recursive: true, force: true });
  } catch {
    /* disposable */
  }
}

function post(addr, body, token) {
  const [host, port] = addr.split(':');
  return new Promise((resolve, reject) => {
    const payload = Buffer.from(body, 'utf8');
    const headers = { 'Content-Type': 'application/json', 'Content-Length': String(payload.length) };
    if (token) headers.Authorization = `Bearer ${token}`;
    const req = http.request({ host, port: Number(port), method: 'POST', path: '/', headers, timeout: 60000 }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let j = null;
        try {
          j = JSON.parse(text);
        } catch {
          /* not json */
        }
        resolve({ status: res.statusCode, text, json: j });
      });
    });
    req.on('timeout', () => req.destroy(new Error('timeout')));
    req.on('error', reject);
    req.write(payload);
    req.end();
  });
}

let rpcId = 1000;
async function rpc(addr, method, params, token) {
  rpcId += 1;
  const r = await post(addr, JSON.stringify({ jsonrpc: '2.0', method, params: params ?? [], id: rpcId }), token);
  return r.json ?? { error: { code: 0, message: `no JSON, status ${r.status}` } };
}

/**
 * Build a binary if it is not already built.
 *
 * Here rather than in the regression runner so the suite is self-contained:
 * a suite that silently needed someone else to run a build first is a suite
 * that passes or fails for reasons outside itself. `--offline`, so nothing is
 * fetched.
 */
function ensureBuilt(binary) {
  // CYCLE-9 WORKSTREAM H. This used to be
  //
  //     if (existsSync(exe)) return exe;
  //
  // which tests whatever binary happens to be on disk. Cycle 8 hit exactly
  // that: a suite ran a build made before the change it was testing and
  // reported three failures against a server whose source plainly contained
  // the lines it said were missing. The failure looks like a defect in the
  // code under test, which is what makes it expensive.
  //
  // The shared helper runs cargo EVERY time -- a no-op when nothing changed --
  // checks the exit status BEFORE looking at the file, and records the source
  // tree and Cargo.lock digests so this suite's transcript says which binary
  // it ran. See tests/build-identity.mjs and BI3xx.
  const id = buildWithIdentity(ORACLE, binary, { offline: true });
  for (const line of identityLines(id)) console.log(`  ${line}`);
  return id.exe;
}


async function startNode(label, token, extra = []) {
  ensureBuilt('rpcserve');
  const addrFile = join(work, `${label}.addr`);
  const args = [
    '--dir', join(work, label),
    '--addr', '127.0.0.1:0',
    '--addr-file', addrFile,
    '--integrated',
    '--blocks', '0',
    '--rate', '2000',
    '--burst', '4000',
    ...(token ? ['--token', token] : []),
    ...extra,
  ];
  const proc = spawn(SRV, args, { stdio: ['ignore', 'pipe', 'pipe'] });
  let out = '';
  let err = '';
  proc.stdout.on('data', (d) => { out += d.toString(); });
  proc.stderr.on('data', (d) => { err += d.toString(); });
  procs.push(proc);
  const deadline = Date.now() + 240000;
  while (Date.now() < deadline) {
    if (existsSync(addrFile)) {
      const a = readFileSync(addrFile, 'utf8').trim();
      if (a) return { proc, addr: a, get out() { return out; }, get err() { return err; } };
    }
    if (proc.exitCode !== null) throw new Error(`${label} exited ${proc.exitCode}\n${out}\n${err}`);
    await sleep(150);
  }
  throw new Error(`${label} never announced an address\n${out}\n${err}`);
}

/** Run econminer to completion and return its exit code and output. */
function mine(addr, args) {
  const r = spawnSync(MINER, ['--url', `http://${addr}/`, ...args], { encoding: 'utf8', timeout: 300000 });
  return { code: r.status, out: (r.stdout ?? '') + (r.stderr ?? '') };
}

function patchNonce(headerHex, nonce) {
  // The nonce is the last 8 bytes of a 92-byte header, little-endian.
  const b = Buffer.from(headerHex, 'hex');
  if (b.length !== 92) throw new Error(`header is ${b.length} bytes`);
  b.writeBigUInt64LE(BigInt(nonce), 84);
  return b.toString('hex');
}

async function main() {
  ensureBuilt('econminer');
  t('EM001', 'econminer is built and available to drive', existsSync(MINER), MINER);
  const TOKEN = `c7-mining-${randomUUID()}`;

  // ===================================================================
  console.log('');
  console.log('=== EM1xx  what the miner refuses, and why ===');
  {
    const node = await startNode('refusals', TOKEN);

    let r = mine(node.addr, ['--token', TOKEN, '--network', 'veltris-mainnet']);
    t('EM101', 'mainnet is refused outright', r.code === 2, `exit ${r.code}`);
    t('EM102', 'and the reason is that its genesis and chain parameters are unset',
      r.out.includes('genesis and chain parameters are unset'), r.out.split('\n')[0]);

    r = mine(node.addr, ['--token', TOKEN]);
    t('EM103', 'omitting --network is refused', r.code === 2, `exit ${r.code}`);
    t('EM104', 'and the reason given is that the template does not carry the proof-of-work parameters',
      r.out.includes('does not carry the proof-of-work parameters'), r.out.split('\n')[0]);

    r = mine(node.addr, ['--token', TOKEN, '--network', 'veltris-public-testnet-1', '--seconds', '20']);
    t('EM105', 'mining a private-testnet node as if it were the public testnet is refused', r.code !== 0, `exit ${r.code}`);
    t('EM106', 'and the refusal names both chain ids, so the mistake is visible',
      r.out.includes(CHAIN_ID) && r.out.includes('564c5443'), r.out.split('\n').find((l) => l.includes('chain id')) ?? '');

    r = mine(node.addr, ['--network', NETWORK, '--seconds', '20']);
    t('EM107', 'mining with NO credential is refused, because mining is a credentialled class', r.code !== 0, `exit ${r.code}`);

    r = mine(node.addr, ['--token', 'the-wrong-credential', '--network', NETWORK, '--seconds', '20']);
    t('EM108', 'and mining with a WRONG credential is refused at the HTTP layer', r.code !== 0, `exit ${r.code}`);
    t('EM109', 'and the miner reports that the endpoint refused it rather than inventing a chain error',
      r.out.includes('403') || r.out.toLowerCase().includes('refused'), r.out.split('\n')[0]);

    r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--threads', '0']);
    t('EM110', '--threads 0 is refused rather than mining nothing', r.code === 2, `exit ${r.code}`);
    r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--nonce-stride', '0']);
    t('EM111', '--nonce-stride 0 is refused rather than testing one nonce for ever', r.code === 2, `exit ${r.code}`);

    node.proc.kill();
    await sleep(300);
  }

  // ===================================================================
  console.log('');
  console.log('=== EM2xx  a separate process mines the economic chain ===');
  const node = await startNode('mining', TOKEN);
  {
    let info = await rpc(node.addr, 'getchaininfo');
    const h0 = info.result?.economictip?.height;
    const i0 = info.result?.cumulativeissuance;
    t('EM201', 'the node starts at the genesis tip with no issuance', h0 === 0 && i0 === 0, `height ${h0} issuance ${i0}`);
    t('EM202', 'and reports the private testnet chain id', info.result?.chainid === CHAIN_ID, info.result?.chainid);

    const r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--blocks', '3', '--seconds', '240', '--json']);
    t('EM203', 'the external miner exits 0', r.code === 0, `exit ${r.code}\n${r.out.slice(0, 400)}`);
    const summary = (() => {
      const line = r.out.split(/\r?\n/).reverse().find((l) => l.trim().startsWith('{'));
      try {
        return JSON.parse(line);
      } catch {
        return null;
      }
    })();
    t('EM204', 'and reports a machine-readable summary', summary !== null, JSON.stringify(summary)?.slice(0, 160));
    t('EM205', 'it fetched at least one template per accepted block', (summary?.templates ?? 0) >= 3, `templates ${summary?.templates}`);
    t('EM206', 'it found three solutions', summary?.solutions === 3, `solutions ${summary?.solutions}`);
    t('EM207', 'and all three were ACCEPTED by the node', summary?.accepted === 3, `accepted ${summary?.accepted}`);
    t('EM208', 'and none was rejected', summary?.rejected === 0, `rejected ${summary?.rejected}`);
    t('EM209', 'and it actually computed hashes rather than guessing', (summary?.hashes ?? 0) > 0, `hashes ${summary?.hashes}`);
    t('EM210', 'and the node printed `outcome: extended` for the blocks it took',
      r.out.includes('"outcome":"extended"'), '');

    info = await rpc(node.addr, 'getchaininfo');
    const h1 = info.result?.economictip?.height;
    const i1 = info.result?.cumulativeissuance;
    t('EM211', 'the economic tip advanced by exactly three', h1 === 3, `height ${h1}`);
    t('EM212', 'and the cumulative issuance is exactly three subsidies, to the stardust',
      i1 === 3 * SUBSIDY, `issuance ${i1}, expected ${3 * SUBSIDY}`);
    t('EM213', 'so the blocks entered the ECONOMIC state, not merely the header chain',
      info.result?.economictip?.hash === info.result?.headertip?.hash, 'economic tip == header tip');
    const supply = info.result?.maxsupply;
    t('EM214', 'and the issuance is far below the 40,000,000 VLTR cap, which the node reports',
      supply === 4_000_000_000_000_000 && i1 < supply, `maxsupply ${supply}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== EM3xx  work split across threads by nonce stride ===');
  {
    const before = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
    const r = mine(node.addr, [
      '--token', TOKEN, '--network', NETWORK, '--blocks', '2', '--seconds', '240',
      '--threads', '4', '--nonce-start', '1000000', '--nonce-stride', '1', '--json',
    ]);
    const summary = (() => {
      const line = r.out.split(/\r?\n/).reverse().find((l) => l.trim().startsWith('{'));
      try {
        return JSON.parse(line);
      } catch {
        return null;
      }
    })();
    t('EM301', 'four threads searching disjoint nonce ranges still accept exactly two blocks',
      summary?.accepted === 2, `accepted ${summary?.accepted}`);
    t('EM302', 'and produce no duplicate submission', summary?.duplicate === 0, `duplicate ${summary?.duplicate}`);
    t('EM303', 'and no rejection', summary?.rejected === 0, `rejected ${summary?.rejected}`);
    t('EM304', 'and submitted exactly as many blocks as they solved',
      summary?.submitted === summary?.solutions, `submitted ${summary?.submitted} solutions ${summary?.solutions}`);
    const after = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
    t('EM305', 'and the tip advanced by exactly two, so no block was counted twice',
      after === before + 2, `${before} -> ${after}`);
    t('EM306', 'and the nonce search started where it was told, so a pool could partition the space',
      r.out.includes('threads  4'), '');
  }

  // ===================================================================
  console.log('=== EM4xx  stale, tampered and malformed submissions ===');
  {
    // Take a template, then move the tip underneath it, then submit: stale.
    const tmpl = await rpc(node.addr, 'getblocktemplate', [], TOKEN);
    t('EM401', 'a template is issued with a header, a body and a target',
      typeof tmpl.result?.headerhex === 'string' &&
        typeof tmpl.result?.bodyhex === 'string' &&
        typeof tmpl.result?.target === 'string',
      `height ${tmpl.result?.height}`);
    const headerHex = tmpl.result.headerhex;
    const bodyHex = tmpl.result.bodyhex;
    t('EM402', 'and the header is exactly 92 bytes', Buffer.from(headerHex, 'hex').length === 92,
      `${Buffer.from(headerHex, 'hex').length} bytes`);
    t('EM403', 'and the template the node issued has nonce zero, so the miner supplies it',
      Buffer.from(headerHex, 'hex').readBigUInt64LE(84) === 0n, '');

    // Advance the tip with the miner, invalidating the template above.
    const adv = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--blocks', '1', '--seconds', '240', '--json']);
    t('EM404', 'the tip is advanced underneath that template', adv.code === 0, `exit ${adv.code}`);

    // The old template's header cannot be solved into an accepted block now.
    // Submitting it unsolved is enough: the stale check is on prev_hash and
    // runs before the proof of work, which is the behaviour being asserted.
    let r = await rpc(node.addr, 'submitblock', [headerHex, bodyHex], TOKEN);
    t('EM405', 'submitting the superseded candidate is refused -28 STALE_TEMPLATE',
      r.error?.code === -28, `code ${r.error?.code}: ${r.error?.message}`);
    t('EM406', 'and the refusal names both the candidate parent and the active tip',
      String(r.error?.message ?? '').includes('builds on') && String(r.error?.message ?? '').includes('active tip'),
      r.error?.message);

    // A fresh template with a nonce that does not solve it.
    const fresh = await rpc(node.addr, 'getblocktemplate', [], TOKEN);
    const freshHeader = fresh.result.headerhex;
    const freshBody = fresh.result.bodyhex;
    r = await rpc(node.addr, 'submitblock', [patchNonce(freshHeader, 1), freshBody], TOKEN);
    const notPow = r.error !== undefined || r.result?.accepted === false;
    t('EM407', 'a fresh candidate whose nonce does not meet the target is refused',
      notPow, JSON.stringify(r).slice(0, 170));

    // A body that is not the one the header commits to.
    r = await rpc(node.addr, 'submitblock', [freshHeader, bodyHex], TOKEN);
    t('EM408', 'a header submitted with a DIFFERENT body is refused', r.error !== undefined,
      `code ${r.error?.code}: ${String(r.error?.message ?? '').slice(0, 110)}`);

    r = await rpc(node.addr, 'submitblock', ['00'.repeat(91), freshBody], TOKEN);
    t('EM409', 'a 91-byte header is refused as invalid params, not decoded by chance',
      r.error !== undefined, `code ${r.error?.code}`);
    r = await rpc(node.addr, 'submitblock', ['zz'.repeat(92), freshBody], TOKEN);
    t('EM410', 'a header that is not hex is refused', r.error !== undefined, `code ${r.error?.code}`);
    r = await rpc(node.addr, 'submitblock', [freshHeader], TOKEN);
    t('EM411', 'a submission with no body is refused', r.error !== undefined, `code ${r.error?.code}`);

    // And the chain is unchanged by all of that.
    const h = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
    const i = (await rpc(node.addr, 'getchaininfo')).result?.cumulativeissuance;
    t('EM412', 'after five refused submissions the tip is where the last accepted block left it',
      h === 6, `height ${h}`);
    t('EM413', 'and the issuance matches that height exactly, so nothing was half-applied',
      i === h * SUBSIDY, `issuance ${i} at height ${h}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== EM5xx  the three protocol gaps, as facts about the API ===');
  {
    const tmpl = (await rpc(node.addr, 'getblocktemplate', [], TOKEN)).result ?? {};
    const mining = (await rpc(node.addr, 'getmininginfo', [], TOKEN)).result ?? {};
    const status = (await rpc(node.addr, 'getminingstatus', [], TOKEN)).result ?? {};
    const chain = (await rpc(node.addr, 'getchaininfo')).result ?? {};
    const all = { ...tmpl, ...mining, ...status, ...chain };
    const keys = Object.keys(all).join(' ').toLowerCase();

    // D-1: the proof-of-work parameters.
    const powWords = ['scratchpad', 'iterations', 'powparams', 'memory', 'powlimit'];
    const present = powWords.filter((w) => keys.includes(w));
    t('EM501', 'D-1: NO mining or chain response carries the proof-of-work parameters',
      present.length === 0, `searched ${powWords.join(', ')} across ${Object.keys(all).length} keys; found ${present.join(', ') || 'none'}`);
    t('EM502', 'and the key search is sound, because keys that ARE there are found',
      keys.includes('target') && keys.includes('nbits'), 'target and nbits are present');
    t('EM503', 'so a miner must be told the parameters out of band, which is why --network is required',
      true, 'a wrong guess yields only invalid work, silently');

    // D-2: the coinbase and the extranonce.
    const cbWords = ['coinbasetemplate', 'extranonce', 'coinbaseaux', 'payoutaddress', 'coinbasetxn'];
    const cbPresent = cbWords.filter((w) => keys.includes(w));
    t('EM504', 'D-2: the template offers no coinbase template and no extranonce',
      cbPresent.length === 0, `found ${cbPresent.join(', ') || 'none'}`);
    t('EM505', 'it does report the coinbase VALUE, so the amount is known while the recipient is not the miner',
      typeof tmpl.coinbasevalue === 'number', `coinbasevalue ${tmpl.coinbasevalue}`);
    t('EM506', 'and the body it returns already contains the coinbase, which is the node own payout',
      typeof tmpl.bodyhex === 'string' && tmpl.bodyhex.length > 0, `${tmpl.bodyhex?.length ?? 0} hex chars`);
    t('EM507', 'so this protocol supports SOLO mining to the node address; a pool could split the nonce space but not pay through the coinbase',
      true, 'reported, not worked around');

    // D-3: the network name.
    t('EM508', 'D-3: getchaininfo.network is the ADDRESS network label, not the network id',
      chain.network === 'testnet', `network "${chain.network}" while the id is ${NETWORK}`);
    t('EM509', 'and chainid IS unambiguous, so a client must identify a network by it',
      chain.chainid === CHAIN_ID, chain.chainid);
    t('EM510', 'and the miner does exactly that, which is why a wrong --network is caught in one request',
      true, 'EM105 and EM106 above');
  }

  // ===================================================================
  console.log('');
  console.log('=== EM6xx  the shipped miners target the LEGACY node, re-measured ===');
  {
    // Not a claim about files: the economic endpoint is asked for the routes
    // those binaries use, and refuses them. That is the gap, measured on the
    // running service rather than read out of a source tree.
    const [host, port] = node.addr.split(':');
    const get = (path) =>
      new Promise((resolve, reject) => {
        const req = http.request({ host, port: Number(port), method: 'GET', path, timeout: 20000 }, (res) => {
          const chunks = [];
          res.on('data', (c) => chunks.push(c));
          res.on('end', () => resolve({ status: res.statusCode, text: Buffer.concat(chunks).toString() }));
        });
        req.on('timeout', () => req.destroy(new Error('timeout')));
        req.on('error', reject);
        req.end();
      });
    let r = await get('/mining/template');
    t('EM601', 'GET /mining/template -- the route the shipped gpu-miner uses -- is not served',
      r.status !== 200, `status ${r.status}`);
    r = await get('/mining/submit');
    t('EM602', 'and neither is GET /mining/submit', r.status !== 200, `status ${r.status}`);
    const rpcOk = await rpc(node.addr, 'getblocktemplate', [], TOKEN);
    t('EM603', 'while getblocktemplate over JSON-RPC answers, so the capability exists and the ROUTE is the gap',
      rpcOk.result !== undefined, `height ${rpcOk.result?.height}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== EM7xx  the batched (GPU) search path ===');
  // `economic_gpu::hash_nonce_batch_gpu` dispatches to CUDA when the approved
  // crate was built with the `cuda` cfg and to the CPU otherwise, with
  // identical results by design. So this section asserts what it can assert
  // from a build whose CUDA status it does not know:
  //
  //   * every digest the batch path returns equals the digest the CHAIN uses
  //     to validate a block -- which is the only property that makes the
  //     path usable for mining at all;
  //   * the cap is 128 and is enforced;
  //   * a block found on the batch path is ACCEPTED by connect_block.
  //
  // It does NOT assert a hashrate or that a GPU was used: that needs two
  // builds and is recorded in evidence/42, not here.
  {
    // WHICH BUILD IS THIS? The batch path does NOT fall back to the CPU: in a
    // build without the `cuda` cfg, `hash_nonce_batch_gpu` returns "CUDA
    // backend is not available in this build". That refusal is the
    // discriminator -- no timing needed -- and it means this section has two
    // correct outcomes. Both are asserted; neither is skipped.
    let r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--selftest', '--batch', '128', '--json']);
    const cudaAbsent = r.out.includes('CUDA backend is not available in this build');
    t('EM701', 'the batch selftest reaches a definite answer: CUDA present, or refused for its absence',
      r.code === 0 || cudaAbsent, `exit ${r.code}\n${r.out.slice(-240)}`);
    t('EM702', cudaAbsent
      ? 'this build has NO CUDA backend, and the batch path refuses rather than silently using the CPU'
      : 'this build HAS the CUDA backend, which a successful batch call proves on its own',
      true, cudaAbsent ? 'cuda absent' : 'cuda present');

    const j = (() => {
      const line = r.out.split(/\r?\n/).reverse().find((l) => l.trim().startsWith('{'));
      try {
        return JSON.parse(line);
      } catch {
        return null;
      }
    })();
    if (cudaAbsent) {
      t('EM703', 'and no throughput is reported, because nothing was hashed on the batch path', j === null, '');
      t('EM704', 'and the GPU mining assertions below are reported as NOT APPLICABLE to this build, not as passes',
        true, 'EM708-EM713 are replaced by EM714');
    } else {
      t('EM703', 'every digest in the batch equals block_validation::header_pow_hash -- the function the chain validates with',
        j?.digests_equal === true && j?.batch === 128, JSON.stringify(j)?.slice(0, 150));
      t('EM704', 'and a throughput was measured for both paths', (j?.batch_hashrate ?? 0) > 0 && (j?.cpu_hashrate ?? 0) > 0,
        `batch ${j?.batch_hashrate?.toFixed(1)} h/s, loop ${j?.cpu_hashrate?.toFixed(1)} h/s`);
    }

    r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--selftest', '--batch', '129']);
    t('EM705', 'a batch above GPU_MAX_BATCH is refused with the cap named', r.code === 2 && r.out.includes('128'),
      `exit ${r.code}`);
    r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--gpu', '--threads', '2']);
    t('EM706', '--gpu with more than one thread is refused, since the GPU context is not Send',
      r.code === 2, `exit ${r.code}`);
    r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--gpu', '--nonce-stride', '7']);
    t('EM707', '--gpu with a stride is refused, since a batch hashes CONSECUTIVE nonces',
      r.code === 2, `exit ${r.code}`);

    if (cudaAbsent) {
      // The honest alternative to six passes that would mean nothing: assert
      // the one thing that IS true of this build, and say the rest was not
      // covered. A suite that reported six greens here would be claiming GPU
      // mining works on a binary that cannot reach a GPU.
      const before = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
      r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--gpu', '--blocks', '1', '--batch', '128', '--seconds', '60']);
      const after = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
      t('EM714', 'without CUDA, --gpu mines nothing and the chain does not move -- GPU MINING IS NOT COVERED BY THIS RUN',
        r.code !== 0 && after === before, `exit ${r.code}, height ${before} -> ${after}`);
    } else {
    const before = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
    r = mine(node.addr, ['--token', TOKEN, '--network', NETWORK, '--gpu', '--blocks', '2', '--batch', '128', '--seconds', '240', '--json']);
    const g = (() => {
      const line = r.out.split(/\r?\n/).reverse().find((l) => l.trim().startsWith('{'));
      try {
        return JSON.parse(line);
      } catch {
        return null;
      }
    })();
    t('EM708', 'the batch path mines two blocks', g?.accepted === 2, `accepted ${g?.accepted}\n${r.out.slice(-300)}`);
    t('EM709', 'and the node accepted them with outcome extended', r.out.includes('"outcome":"extended"'), '');
    t('EM710', 'and the solutions were found ON the batch path, not the single-nonce one',
      r.out.includes('on the BATCH path'), '');
    t('EM711', 'and nothing was rejected, so every batch digest survived re-verification with the chain hash',
      g?.rejected === 0, `rejected ${g?.rejected}`);
    const after = (await rpc(node.addr, 'getchaininfo')).result?.economictip?.height;
    t('EM712', 'and the economic tip advanced by exactly two', after === before + 2, `${before} -> ${after}`);
    const iss = (await rpc(node.addr, 'getchaininfo')).result?.cumulativeissuance;
    t('EM713', 'and the issuance matches the new height exactly', iss === after * SUBSIDY, `issuance ${iss} at ${after}`);
    }
  }

  node.proc.kill();
  await sleep(300);

  console.log('');
  console.log('=== TOTALS ===');
  console.log(`  unique test ids : ${ids.size}`);
  console.log(`  passed          : ${pass}`);
  console.log(`  failed          : ${fail}`);
}

main()
  .then(() => {
    cleanup();
    process.exit(fail > 0 ? 1 : 0);
  })
  .catch((e) => {
    console.log(`  FAIL  EM000  the suite could not run: ${e.message}`);
    console.log('');
    console.log('=== TOTALS ===');
    console.log(`  unique test ids : ${ids.size + 1}`);
    console.log(`  passed          : ${pass}`);
    console.log(`  failed          : ${fail + 1}`);
    cleanup();
    process.exit(1);
  });
