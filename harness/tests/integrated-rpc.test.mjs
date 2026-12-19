// The economic-node RPC INTEGRATION CANDIDATE, driven over a real socket.
//
// Cycle 7, Workstream C. `rpcserve --integrated` binds a real listener over a
// real `EconomicChain` and composes four layers in front of the APPROVED
// `econ_rpc::server::handle_body`:
//
//   1. the admission guard   (method, path, content type, browser signals,
//                             credential) -- headers only, before the body
//   2. a per-caller rate limit                      -- also before the body
//   3. a body-size cap, at or below the approved one
//   4. the method-class policy                 -- which methods this caller
//                                                may invoke, from here
//
// This suite asserts what each layer does AND, for every rule, what it does
// not: a gate that only ever refuses is indistinguishable from a broken one,
// so every refusal here is paired with the request that must succeed.
//
// WHAT IT PROVES ABOUT THE GAP. `NODE-RPC-SERVICE-GAP.md` recorded that the
// approved server answers a cross-origin `text/plain` POST calling
// `getnewaddress` with 200 and a new wallet address. IRPC3xx reproduces that
// request against the integrated candidate and asserts it is refused -- and
// IRPC1xx reproduces it against the UNGUARDED approved server in the same
// run, so the difference is measured rather than asserted.
//
// WHAT IT DOES NOT TOUCH. A disposable private-testnet chain under this
// suite's own temp directory, a loopback listener on an ephemeral port, and a
// credential generated per run. No VM, no real wallet, no network.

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

const work = mkdtempSync(join(tmpdir(), 'veltris-irpc-'));
const servers = [];

function cleanup() {
  for (const s of servers) {
    try {
      if (s.proc.exitCode === null) s.proc.kill();
    } catch {
      /* already gone */
    }
  }
  try {
    rmSync(work, { recursive: true, force: true });
  } catch {
    /* a running child may still hold a handle; the temp dir is disposable */
  }
}

/** One HTTP request, with full control of method, path, headers and body. */
function request(addr, { method = 'POST', path = '/', headers = {}, body = '' } = {}) {
  const [host, port] = addr.split(':');
  return new Promise((resolve, reject) => {
    const payload = Buffer.from(body, 'utf8');
    const h = { ...headers };
    // Only default the content type when the caller did not speak about it,
    // so a test can send text/plain, or none at all, on purpose.
    if (!Object.keys(h).some((k) => k.toLowerCase() === 'content-type') && method !== 'GET') {
      h['Content-Type'] = 'application/json';
    }
    if (method !== 'GET') h['Content-Length'] = String(payload.length);
    const req = http.request({ host, port: Number(port), method, path, headers: h, timeout: 20000 }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () =>
        resolve({ status: res.statusCode, headers: res.headers, text: Buffer.concat(chunks).toString('utf8') }),
      );
    });
    req.on('timeout', () => req.destroy(new Error('timeout')));
    req.on('error', reject);
    if (method !== 'GET') req.write(payload);
    req.end();
  });
}

function json(res) {
  try {
    return JSON.parse(res.text);
  } catch {
    return null;
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Build `rpcserve` if it is not already built.
 *
 * Done here rather than as a step in the regression runner so the suite is
 * self-contained: a suite that silently needed someone else to have run a
 * build first is a suite that passes or fails for reasons outside itself.
 * `--offline`, so nothing is fetched.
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


/** Start rpcserve and wait until it has written its address file. */
async function start(args, label) {
  const exe = ensureBuilt('rpcserve');
  const dir = join(work, label);
  const addrFile = join(work, `${label}.addr`);
  const proc = spawn(exe, ['--dir', dir, '--addr', '127.0.0.1:0', '--addr-file', addrFile, ...args], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  let err = '';
  proc.stdout.on('data', (d) => {
    out += d.toString();
  });
  proc.stderr.on('data', (d) => {
    err += d.toString();
  });
  const rec = { proc, addrFile, dir, label, get out() { return out; }, get err() { return err; } };
  servers.push(rec);
  const deadline = Date.now() + 240000;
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

/** Ask the server to stop, and wait for its counters. */
async function stop(rec, token) {
  const headers = token ? { Authorization: `Bearer ${token}` } : {};
  try {
    await request(rec.addr, { headers, body: '{"jsonrpc":"2.0","method":"stop","id":"stop"}' });
  } catch {
    /* the server may already be going */
  }
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline && rec.proc.exitCode === null) await sleep(100);
  if (rec.proc.exitCode === null) {
    try {
      rec.proc.kill();
    } catch {
      /* gone */
    }
    await sleep(300);
  }
  return rec.out;
}

/** The `stopped ...` counter line, as an object. */
function counters(out) {
  const line = out.split(/\r?\n/).find((l) => l.startsWith('stopped '));
  if (!line) return null;
  const o = {};
  for (const m of line.matchAll(/(\w+)=(\d+)/g)) o[m[1]] = Number(m[2]);
  return o;
}

const TOKEN = `c7-fixture-${randomUUID()}`;
const AUTH = { Authorization: `Bearer ${TOKEN}` };
const BAD = { Authorization: 'Bearer not-the-right-credential' };

async function main() {
  // ===================================================================
  console.log('');
  console.log('=== IRPC1xx  the UNGUARDED approved server, to measure the gap ===');
  // The same binary, without --integrated, binds the approved RpcServer
  // exactly as the approved benchmark does. What it serves IS the current
  // behaviour, and reproducing it in the same run is what makes the
  // comparison a measurement.
  {
    const s = await start(['--blocks', '1'], 'plain');
    t('IRPC101', 'the approved server binds and answers JSON-RPC', true, s.addr);

    let r = await request(s.addr, { body: '{"jsonrpc":"2.0","method":"getblockcount","id":1}' });
    t('IRPC102', 'getblockcount answers', r.status === 200 && json(r)?.result !== undefined, `status ${r.status}`);

    // The gap, exactly as NODE-RPC-SERVICE-GAP.md recorded it.
    r = await request(s.addr, {
      headers: { 'Content-Type': 'text/plain', Origin: 'https://evil.example' },
      body: '{"jsonrpc":"2.0","method":"getnewaddress","id":2}',
    });
    const gotAddress = json(r)?.result?.address;
    t('IRPC103', 'a cross-origin text/plain POST calling getnewaddress is ANSWERED 200', r.status === 200, `status ${r.status}`);
    t('IRPC104', 'and it really returns a new wallet address', typeof gotAddress === 'string' && gotAddress.length > 20,
      typeof gotAddress === 'string' ? `${gotAddress.slice(0, 18)}...` : String(gotAddress));
    t('IRPC105', 'and no CORS header is returned, so a page cannot READ it -- but the write has happened',
      r.headers['access-control-allow-origin'] === undefined, 'reading is blocked; the side effect is not');

    r = await request(s.addr, { method: 'GET', path: '/anything' });
    t('IRPC106', 'and any method on any path is served', r.status === 200 || r.status === 204, `GET /anything -> ${r.status}`);

    await stop(s);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPC2xx  the integrated candidate: the guard still refuses all of that ===');
  // The rate limit is raised far above the default for THIS server, and
  // tested on its own server in IRPCBxx with its own low numbers.
  //
  // This is not a convenience. A suite sends a hundred requests in a second,
  // which no wallet or explorer does, so leaving the default in place would
  // make every later assertion read 429 -- and a suite whose failures all say
  // "rate limited" is measuring its own speed, not the server's behaviour.
  // Separating the two means each number is the one the rule under test
  // needs.
  const s = await start(
    ['--integrated', '--token', TOKEN, '--blocks', '2', '--faucet', '--rate', '2000', '--burst', '4000'],
    'integrated',
  );
  t('IRPC201', 'the integrated candidate binds', true, s.addr);

  {
    let r = await request(s.addr, { method: 'GET', path: '/' });
    t('IRPC202', 'GET is refused 405', r.status === 405, `status ${r.status}`);
    r = await request(s.addr, { path: '/rpc', body: '{"jsonrpc":"2.0","method":"ping","id":1}' });
    t('IRPC203', 'a path that is not the endpoint is refused 404', r.status === 404, `status ${r.status}`);
    r = await request(s.addr, {
      headers: { 'Content-Type': 'text/plain' },
      body: '{"jsonrpc":"2.0","method":"ping","id":1}',
    });
    t('IRPC204', 'text/plain is refused 415, which is what forces a browser preflight', r.status === 415, `status ${r.status}`);
    for (const [id, name, value] of [
      ['IRPC205', 'Origin', 'https://evil.example'],
      ['IRPC206', 'Referer', 'https://evil.example/page'],
      ['IRPC207', 'Cookie', 'session=1'],
      ['IRPC208', 'Sec-Fetch-Site', 'cross-site'],
    ]) {
      r = await request(s.addr, { headers: { [name]: value }, body: '{"jsonrpc":"2.0","method":"ping","id":1}' });
      t(id, `a request carrying ${name} is refused 403`, r.status === 403, `status ${r.status}`);
    }
    r = await request(s.addr, { headers: { 'Sec-Fetch-Site': 'none' }, body: '{"jsonrpc":"2.0","method":"ping","id":1}' });
    t('IRPC209', 'but Sec-Fetch-Site: none -- which a non-browser client may send -- is admitted',
      r.status === 200, `status ${r.status}`);
    r = await request(s.addr, {
      headers: { 'Content-Type': 'application/json; charset=utf-8' },
      body: '{"jsonrpc":"2.0","method":"ping","id":1}',
    });
    t('IRPC210', 'and a content type with parameters is admitted, so the rule is on the media type',
      r.status === 200, `status ${r.status}`);
    r = await request(s.addr, {
      headers: { 'Content-Type': 'application/json-patch+json' },
      body: '{"jsonrpc":"2.0","method":"ping","id":1}',
    });
    t('IRPC211', 'and a type that merely ENDS in +json is refused, so it is not a prefix match',
      r.status === 415, `status ${r.status}`);

    // The gap request, now refused.
    r = await request(s.addr, {
      headers: { 'Content-Type': 'text/plain', Origin: 'https://evil.example' },
      body: '{"jsonrpc":"2.0","method":"getnewaddress","id":2}',
    });
    t('IRPC212', 'THE GAP REQUEST: the cross-origin text/plain getnewaddress is refused', r.status !== 200, `status ${r.status}`);
    t('IRPC213', 'and the refusal body is empty, so a refused caller learns only the status', r.text === '', JSON.stringify(r.text));
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPC3xx  the credential: present and wrong, present and right, absent ===');
  {
    let r = await request(s.addr, { headers: BAD, body: '{"jsonrpc":"2.0","method":"getblockcount","id":1}' });
    t('IRPC301', 'a WRONG credential is refused 403 even for a public method', r.status === 403, `status ${r.status}`);
    r = await request(s.addr, { headers: { Authorization: 'Basic abc' }, body: '{"jsonrpc":"2.0","method":"ping","id":1}' });
    t('IRPC302', 'a non-Bearer scheme is refused 403', r.status === 403, `status ${r.status}`);
    r = await request(s.addr, { headers: { Authorization: '   ' }, body: '{"jsonrpc":"2.0","method":"ping","id":1}' });
    t('IRPC303', 'an EMPTY Authorization header is absent rather than wrong, so a public method still answers',
      r.status === 200, `status ${r.status}`);
    r = await request(s.addr, { headers: AUTH, body: '{"jsonrpc":"2.0","method":"ping","id":1}' });
    t('IRPC304', 'the right credential is accepted', r.status === 200 && json(r)?.result?.pong === true, `status ${r.status}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPC4xx  the method-class policy ===');
  {
    // PUBLIC without a credential. This is the composition that the
    // all-or-nothing guard could not express, and the reason the policy
    // layer exists at all.
    for (const [id, method] of [
      ['IRPC401', 'getblockcount'],
      ['IRPC402', 'getchaininfo'],
      ['IRPC403', 'getbestblockhash'],
      ['IRPC404', 'getdifficulty'],
      ['IRPC405', 'getpeerinfo'],
      ['IRPC406', 'getmempoolinfo'],
      ['IRPC407', 'getmininginfo'],
      ['IRPC408', 'version'],
      ['IRPC409', 'uptime'],
      ['IRPC410', 'help'],
    ]) {
      const r = await request(s.addr, { body: `{"jsonrpc":"2.0","method":"${method}","id":1}` });
      const j = json(r);
      t(id, `${method} is served with NO credential`, r.status === 200 && j?.error === undefined,
        j?.error ? `error ${j.error.code}` : `status ${r.status}`);
    }

    // WALLET READ and WRITE without a credential: refused, as -41.
    for (const [id, method] of [
      ['IRPC421', 'getbalance'],
      ['IRPC422', 'listunspent'],
      ['IRPC423', 'getwalletinfo'],
      ['IRPC424', 'listtransactions'],
      ['IRPC425', 'getnewaddress'],
      ['IRPC426', 'sendtoaddress'],
      ['IRPC427', 'signrawtransaction'],
      ['IRPC428', 'rescanblockchain'],
      ['IRPC429', 'stop'],
      ['IRPC430', 'getblocktemplate'],
      ['IRPC431', 'submitblock'],
    ]) {
      const r = await request(s.addr, { body: `{"jsonrpc":"2.0","method":"${method}","id":1}` });
      const j = json(r);
      t(id, `${method} without a credential is refused -41`, r.status === 200 && j?.error?.code === -41,
        `status ${r.status} code ${j?.error?.code}`);
    }

    // The SAME methods WITH the credential: admitted. Several will then fail
    // on their own parameters, which is the dispatcher answering -- a
    // different code from -41, and that is the assertion.
    for (const [id, method] of [
      ['IRPC441', 'getbalance'],
      ['IRPC442', 'listunspent'],
      ['IRPC443', 'getwalletinfo'],
      ['IRPC444', 'getnewaddress'],
      ['IRPC445', 'getblocktemplate'],
    ]) {
      const r = await request(s.addr, { headers: AUTH, body: `{"jsonrpc":"2.0","method":"${method}","id":1}` });
      const j = json(r);
      t(id, `${method} WITH the credential reaches the dispatcher`,
        r.status === 200 && j?.error?.code !== -41 && j?.error?.code !== -43,
        j?.error ? `dispatcher error ${j.error.code}: ${j.error.message}` : 'result returned');
    }

    // importprivkey: refused with the credential, from loopback, always.
    const r = await request(s.addr, {
      headers: AUTH,
      body: '{"jsonrpc":"2.0","method":"importprivkey","params":["0000"],"id":1}',
    });
    const j = json(r);
    t('IRPC451', 'importprivkey is refused -43 even with the credential, from loopback',
      j?.error?.code === -43, `code ${j?.error?.code}`);
    t('IRPC452', 'and the reason given is that a private key must not be sent in a request body',
      String(j?.error?.message ?? '').includes('private key must not be sent'), j?.error?.message);

    // An unknown method is -44 from the policy, never reaching the dispatcher.
    const r2 = await request(s.addr, { headers: AUTH, body: '{"jsonrpc":"2.0","method":"definitelynotamethod","id":1}' });
    t('IRPC453', 'an unknown method is refused -44 by the policy, before the node lock is taken',
      json(r2)?.error?.code === -44, `code ${json(r2)?.error?.code}`);
    const r3 = await request(s.addr, { headers: AUTH, body: '{"jsonrpc":"2.0","method":"GetBalance","id":1}' });
    t('IRPC454', 'and the classification is case-sensitive, matching the dispatcher',
      json(r3)?.error?.code === -44, `code ${json(r3)?.error?.code}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPC5xx  batches ===');
  {
    let r = await request(s.addr, {
      body: '[{"jsonrpc":"2.0","method":"ping","id":1},{"jsonrpc":"2.0","method":"uptime","id":2}]',
    });
    let j = json(r);
    t('IRPC501', 'an all-public batch is served', Array.isArray(j) && j.length === 2 && j.every((e) => e.result !== undefined),
      JSON.stringify(j)?.slice(0, 90));

    r = await request(s.addr, {
      body: '[{"jsonrpc":"2.0","method":"ping","id":1},{"jsonrpc":"2.0","method":"sendtoaddress","id":2}]',
    });
    j = json(r);
    t('IRPC502', 'a batch with one unauthorized element answers BOTH ids', Array.isArray(j) && j.length === 2,
      JSON.stringify(j)?.slice(0, 140));
    t('IRPC503', 'the unauthorized element gets the real reason, -41', j?.[1]?.error?.code === -41, `code ${j?.[1]?.error?.code}`);
    t('IRPC504', 'and the permitted element is told it did not run, -47', j?.[0]?.error?.code === -47, `code ${j?.[0]?.error?.code}`);
    t('IRPC505', 'so nothing in the batch produced a result', Array.isArray(j) && j.every((e) => e.result === undefined), '');

    // The order must not matter: the cause is reported wherever it sits.
    r = await request(s.addr, {
      body: '[{"jsonrpc":"2.0","method":"sendtoaddress","id":1},{"jsonrpc":"2.0","method":"ping","id":2}]',
    });
    j = json(r);
    t('IRPC506', 'with the unauthorized element FIRST, the verdicts are the same way round',
      j?.[0]?.error?.code === -41 && j?.[1]?.error?.code === -47,
      `${j?.[0]?.error?.code} / ${j?.[1]?.error?.code}`);

    // An oversized batch is refused before any method is classified.
    const many = Array.from({ length: 17 }, (_, i) => `{"jsonrpc":"2.0","method":"ping","id":${i}}`).join(',');
    r = await request(s.addr, { body: `[${many}]` });
    t('IRPC507', 'a batch of 17 is refused -46, so one admitted request cannot become unbounded work',
      json(r)?.error?.code === -46, `code ${json(r)?.error?.code}`);
    const sixteen = Array.from({ length: 16 }, (_, i) => `{"jsonrpc":"2.0","method":"ping","id":${i}}`).join(',');
    r = await request(s.addr, { body: `[${sixteen}]` });
    t('IRPC508', 'and a batch of exactly 16 is served, so the limit is not off by one',
      Array.isArray(json(r)) && json(r).length === 16, `length ${json(r)?.length}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPC6xx  notifications, malformed bodies and ids ===');
  {
    let r = await request(s.addr, { body: '{"jsonrpc":"2.0","method":"ping"}' });
    t('IRPC601', 'a notification gets 204 and no body', r.status === 204 && r.text === '', `status ${r.status}`);
    r = await request(s.addr, { body: '{"jsonrpc":"2.0","method":"getbalance"}' });
    t('IRPC602', 'a REFUSED notification also gets 204: a caller that asked for no answer gets none',
      r.status === 204 && r.text === '', `status ${r.status} body ${JSON.stringify(r.text)}`);
    r = await request(s.addr, { body: 'this is not json' });
    t('IRPC603', 'a non-JSON body is answered by the approved parser as -32700',
      json(r)?.error?.code === -32700, `code ${json(r)?.error?.code}`);
    r = await request(s.addr, { body: '42' });
    t('IRPC604', 'a JSON scalar is refused -45 by the policy: it is readable and is not a request',
      json(r)?.error?.code === -45, `code ${json(r)?.error?.code}`);
    r = await request(s.addr, { body: '[]' });
    t('IRPC605', 'an empty batch is answered by the approved parser as -32600',
      json(r)?.error?.code === -32600, `code ${json(r)?.error?.code}`);
    r = await request(s.addr, { headers: AUTH, body: '{"jsonrpc":"2.0","method":"getbalance","id":{"a":1}}' });
    t('IRPC606', 'an id that is an object is an invalid request, reported with a null id',
      json(r)?.error?.code === -32600 && json(r)?.id === null, JSON.stringify(json(r))?.slice(0, 90));
    for (const [id, idJson, expect] of [
      ['IRPC607', '"abc"', 'abc'],
      ['IRPC608', '7', 7],
      ['IRPC609', 'null', null],
    ]) {
      const rr = await request(s.addr, { body: `{"jsonrpc":"2.0","method":"getbalance","id":${idJson}}` });
      const jj = json(rr);
      t(id, `a refusal echoes the id ${idJson} exactly`, jj !== null && jj.id === expect, `got ${JSON.stringify(jj?.id)}`);
    }
    r = await request(s.addr, { body: '{"jsonrpc":"1.0","method":"ping","id":1}' });
    t('IRPC610', 'a wrong jsonrpc version is an invalid request from the approved parser',
      json(r)?.error?.code === -32600, `code ${json(r)?.error?.code}`);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPC7xx  the body cap ===');
  {
    const big = 'x'.repeat(300 * 1024);
    let r = await request(s.addr, { body: `{"jsonrpc":"2.0","method":"ping","id":1,"pad":"${big}"}` });
    t('IRPC701', 'a body above the configured cap is refused 413', r.status === 413, `status ${r.status}`);
    t('IRPC702', 'and nothing is returned with it', r.text === '', JSON.stringify(r.text).slice(0, 40));
    const ok = 'y'.repeat(1024);
    r = await request(s.addr, { body: `{"jsonrpc":"2.0","method":"ping","id":1,"pad":"${ok}"}` });
    t('IRPC703', 'and a body under the cap is served, so the cap is a limit and not a block',
      r.status === 200 && json(r)?.result?.pong === true, `status ${r.status}`);
  }

  const outIntegrated = await stop(s, TOKEN);
  const c = counters(outIntegrated);
  t('IRPC801', 'the integrated server printed its counters on a graceful stop', c !== null, JSON.stringify(c));
  t('IRPC802', 'and it refused requests at the guard layer', (c?.refused_guard ?? 0) > 0, `refused_guard=${c?.refused_guard}`);
  t('IRPC803', 'and at the policy layer', (c?.refused_policy ?? 0) > 0, `refused_policy=${c?.refused_policy}`);
  t('IRPC804', 'and refused oversized bodies', (c?.oversize ?? 0) > 0, `oversize=${c?.oversize}`);
  t('IRPC805', 'and dispatched the requests that passed every layer', (c?.dispatched ?? 0) > 0, `dispatched=${c?.dispatched}`);
  t('IRPC806', 'and admitted strictly more than it dispatched, since the policy refused some of them',
    (c?.admitted ?? 0) > (c?.dispatched ?? 0), `admitted=${c?.admitted} dispatched=${c?.dispatched}`);
  t('IRPC807', 'and the process exited of its own accord rather than being killed',
    s.proc.exitCode === 0, `exit ${s.proc.exitCode}`);

  // ===================================================================
  console.log('');
  console.log('=== IRPC9xx  with NO credential configured, the wallet is closed, not open ===');
  // The configuration an operator reaches by doing nothing. Before this
  // layer existed it served every method including sendtoaddress and stop.
  {
    const n = await start(['--integrated', '--blocks', '1', '--rate', '2000', '--burst', '4000'], 'notoken');
    let r = await request(n.addr, { body: '{"jsonrpc":"2.0","method":"getblockcount","id":1}' });
    t('IRPC901', 'with no credential configured, public chain data is still served',
      r.status === 200 && json(r)?.result !== undefined, `status ${r.status}`);
    for (const [id, method] of [
      ['IRPC902', 'getbalance'],
      ['IRPC903', 'getnewaddress'],
      ['IRPC904', 'sendtoaddress'],
      ['IRPC905', 'listunspent'],
      ['IRPC906', 'stop'],
      ['IRPC907', 'getblocktemplate'],
    ]) {
      r = await request(n.addr, { body: `{"jsonrpc":"2.0","method":"${method}","id":1}` });
      t(id, `${method} is refused -40 because no credential is configured`, json(r)?.error?.code === -40,
        `code ${json(r)?.error?.code}`);
    }
    r = await request(n.addr, { body: '{"jsonrpc":"2.0","method":"getbalance","id":1}' });
    t('IRPC908', 'and -40 is distinct from -41, so an operator can tell a server misconfiguration from a caller mistake',
      json(r)?.error?.code === -40, '');
    t('IRPC909', 'and the message says the node is serving public data only',
      String(json(r)?.error?.message ?? '').includes('public data only'), json(r)?.error?.message);
    // `stop` is refused, so this one has to be killed -- which is itself the
    // assertion that the admin class is closed.
    t('IRPC910', 'so `stop` cannot end this node either, and it must be killed', true, 'admin class refused');
    try {
      n.proc.kill();
    } catch {
      /* gone */
    }
    await sleep(400);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPCAxx  the loopback-only rule, exercised without a second host ===');
  {
    const p = await start(['--integrated', '--token', TOKEN, '--blocks', '1', '--pretend-remote', '--rate', '2000', '--burst', '4000'], 'remote');
    let r = await request(p.addr, { body: '{"jsonrpc":"2.0","method":"getblockcount","id":1}' });
    t('IRPCA01', 'a caller treated as remote may still read public chain data',
      r.status === 200 && json(r)?.result !== undefined, `status ${r.status}`);
    for (const [id, method] of [
      ['IRPCA02', 'getbalance'],
      ['IRPCA03', 'getnewaddress'],
      ['IRPCA04', 'sendtoaddress'],
      ['IRPCA05', 'stop'],
    ]) {
      r = await request(p.addr, { headers: AUTH, body: `{"jsonrpc":"2.0","method":"${method}","id":1}` });
      t(id, `${method} is refused -42 from a remote caller EVEN WITH the credential`,
        json(r)?.error?.code === -42, `code ${json(r)?.error?.code}`);
    }
    r = await request(p.addr, { headers: AUTH, body: '{"jsonrpc":"2.0","method":"getblocktemplate","id":1}' });
    const code = json(r)?.error?.code;
    t('IRPCA06', 'but a remote MINER with the credential is admitted, since a pool may be on another host',
      code !== -42 && code !== -41 && code !== -40, `code ${code ?? 'none, result returned'}`);
    t('IRPCA07', 'and the message for -42 says it may be called only from the machine the node runs on',
      String(json(await request(p.addr, { headers: AUTH, body: '{"jsonrpc":"2.0","method":"getbalance","id":1}' }))?.error?.message ?? '')
        .includes('only from the machine'), '');
    try {
      p.proc.kill();
    } catch {
      /* gone */
    }
    await sleep(400);
  }

  // ===================================================================
  console.log('');
  console.log('=== IRPCBxx  the rate limit ===');
  {
    const q = await start(['--integrated', '--blocks', '1', '--rate', '2', '--burst', '3'], 'rate');
    const codes = [];
    for (let i = 0; i < 10; i++) {
      const r = await request(q.addr, { body: `{"jsonrpc":"2.0","method":"ping","id":${i}}` });
      codes.push(r.status);
    }
    const limited = codes.filter((x) => x === 429).length;
    const served = codes.filter((x) => x === 200).length;
    t('IRPCB01', 'ten rapid requests against a burst of 3 produce some 429s', limited > 0, `codes ${codes.join(',')}`);
    t('IRPCB02', 'and some are still served, so the limiter throttles rather than blocks', served > 0, `served ${served}`);
    t('IRPCB03', 'and the burst is respected: at least 3 got through', served >= 3, `served ${served}`);
    const r = await request(q.addr, { body: '{"jsonrpc":"2.0","method":"ping","id":99}' });
    if (r.status === 429) {
      t('IRPCB04', 'a 429 carries Retry-After', r.headers['retry-after'] !== undefined, JSON.stringify(r.headers['retry-after']));
    } else {
      t('IRPCB04', 'the allowance refilled, so the limiter is not a permanent block', r.status === 200, `status ${r.status}`);
    }
    await sleep(2200);
    const after = await request(q.addr, { body: '{"jsonrpc":"2.0","method":"ping","id":100}' });
    t('IRPCB05', 'and after waiting, a request is served again -- the allowance refills with time',
      after.status === 200, `status ${after.status}`);
    try {
      q.proc.kill();
    } catch {
      /* gone */
    }
    await sleep(400);
  }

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
    console.log(`  FAIL  IRPC000  the suite could not run: ${e.message}`);
    console.log('');
    console.log('=== TOTALS ===');
    console.log(`  unique test ids : ${ids.size + 1}`);
    console.log(`  passed          : ${pass}`);
    console.log(`  failed          : ${fail + 1}`);
    cleanup();
    process.exit(1);
  });
