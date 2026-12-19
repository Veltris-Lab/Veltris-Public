// CYCLE 8, PRIORITY B: the three things the integration candidate did not do.
//
// Cycle 7 built the guard, the policy, the limits and the dispatch, and
// `tests/integrated-rpc.test.mjs` covers those. Priority B asked for three
// more, and each turned out to be a measurement rather than a feature:
//
//   B-1  EXPLICIT AND VERIFIED LOCAL-SERVICE BINDING. The harness checked the
//        REQUESTED address with a string prefix. A string is not a binding: it
//        says nothing about what the socket ended up on, and nothing at all
//        about whether the port is reachable from off-host. So the BOUND
//        address is read back from the socket, and the port is PROBED on this
//        host's own routable address -- which is the fact an operator cares
//        about, and the one a prefix check cannot establish.
//
//   B-2  SERVER OWNERSHIP. I wrote a lock file for this and then removed it,
//        because it was unreachable: `EconomicChain::open` already refuses a
//        second server on the same directory with `LockContention`, before
//        anything of mine could run. A second mechanism for the same property
//        is not redundancy, it is a stale-file hazard. So what is asserted
//        here is the APPROVED lock, by starting a second server.
//
//   B-3  VERIFIED SHUTDOWN. The first version of the release probe sampled the
//        port once, straight after dropping the listener, and printed
//        `listener-released false`. It was right to: `tiny_http::Server`'s
//        `Drop` sets a close flag and connects to itself to poke the accept
//        thread, THEN RETURNS WITHOUT JOINING IT -- the listening socket
//        belongs to that thread, so the port outlives the value. The probe is
//        now a bounded poll that reports the delay it measured. Measured here:
//        the release takes a couple of hundred milliseconds, which is exactly
//        the window a single sample fell into.
//
// WHAT THIS TOUCHES. A disposable private-testnet chain under its own temp
// directory, a loopback listener on an ephemeral port, and TCP connects to
// this host's own addresses. No VM, no wallet, no network beyond this machine.

import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, existsSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createConnection, createServer } from 'node:net';
import { networkInterfaces } from 'node:os';
import { randomUUID } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const ORACLE = join(ROOT, 'rust-oracle');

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
    if (detail) console.log(`         ${detail}`);
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function ensureBuilt(binary) {
  const exe = join(ORACLE, 'target', 'debug', `${binary}${process.platform === 'win32' ? '.exe' : ''}`);
  // BUILT EVERY TIME, and this is where this suite first failed.
  //
  // The version copied from `integrated-rpc.test.mjs` returned early when the
  // executable already existed -- so it ran a debug build made before the
  // Priority-B changes, and three assertions failed because the server
  // genuinely did not print lines the source clearly contains. "The binary
  // exists" is not "the binary is current", and a suite that tests a stale
  // binary reports on something nobody edited.
  //
  // `cargo build` is already a no-op when nothing changed, so the early
  // return bought nothing and cost a false failure. `--offline`, so nothing
  // is fetched.
  const r = spawnSync('cargo', ['build', '--offline', '--bin', binary], {
    cwd: ORACLE,
    encoding: 'utf8',
    timeout: 900000,
  });
  if (r.status !== 0 || !existsSync(exe)) {
    throw new Error(`${binary} could not be built (cargo exit ${r.status}):\n${(r.stderr ?? '').slice(-1500)}`);
  }
  return exe;
}

/** Whether a TCP connection to host:port is accepted within `ms`. */
function accepts(host, port, ms = 500) {
  return new Promise((resolve) => {
    const s = createConnection({ host, port });
    const done = (v) => {
      s.destroy();
      resolve(v);
    };
    s.setTimeout(ms, () => done(false));
    s.once('connect', () => done(true));
    s.once('error', () => done(false));
  });
}

/**
 * This host's own routable address, learned without sending a packet.
 *
 * The same trick the Rust side uses, for the same reason: a `connect`ed UDP
 * socket sends nothing, it only makes the kernel choose a route and so a
 * source address. 192.0.2.1 is TEST-NET-1 and is never routed.
 */
function routableLocalIp() {
  // No socket at all: the interface list is enough. `require` is not defined
  // in an ESM module, which is how the first run of this suite failed -- the
  // import is at the top of the file now.
  const nics = networkInterfaces();
  for (const name of Object.keys(nics)) {
    for (const a of nics[name] ?? []) {
      if (a.family === 'IPv4' && !a.internal) return a.address;
    }
  }
  return null;
}

// BUILT ONCE, HERE, before any server starts.
//
// The second defect this suite found in itself: `ensureBuilt` was called
// again in RB2xx while the RB1xx server was still running from that same
// executable, so cargo could not replace the file and the build failed with
// "Access is denied". A build belongs before the runs, not between them.
const RPCSERVE = ensureBuilt('rpcserve');

const work = mkdtempSync(join(tmpdir(), 'veltris-c8-bind-'));
const servers = [];

async function start(label, args) {
  const exe = RPCSERVE;
  const dir = join(work, label);
  const addrFile = join(work, `${label}.addr`);
  const proc = spawn(exe, ['--dir', dir, '--addr', '127.0.0.1:0', '--addr-file', addrFile, ...args], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  let err = '';
  proc.stdout.on('data', (d) => (out += d.toString()));
  proc.stderr.on('data', (d) => (err += d.toString()));
  const rec = {
    proc,
    dir,
    label,
    get out() {
      return out;
    },
    get err() {
      return err;
    },
  };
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
    await sleep(120);
  }
  throw new Error(`${label} never announced an address\n${out}\n${err}`);
}

async function stopByFile(rec) {
  const { writeFileSync } = await import('node:fs');
  writeFileSync(join(rec.dir, 'STOP'), 'x');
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
  return rec.out;
}

async function main() {
  const TOKEN = `c8-bind-${randomUUID()}`;

  console.log('');
  console.log('=== RB1xx  the binding, read back from the socket and probed ===');
  const s = await start('rb1', ['--integrated', '--token', TOKEN]);
  const [boundHost, boundPortText] = s.addr.split(':');
  const boundPort = Number(boundPortText);

  ok('RB101', 'the server announced an address', Boolean(s.addr), s.addr);
  ok('RB102', 'the announced address is loopback', boundHost === '127.0.0.1', s.addr);
  ok('RB103', 'the announced port is not 0', boundPort > 0, s.addr);

  // The line the server itself printed, from the socket rather than from the
  // argument that asked for it.
  const loopbackLine = s.out.split(/\r?\n/).find((l) => l.startsWith('bound-loopback '));
  ok('RB104', 'the server printed the address it read back from the socket', Boolean(loopbackLine), s.out.slice(0, 400));
  ok(
    'RB105',
    'that address is the one it announced',
    loopbackLine?.trim() === `bound-loopback ${s.addr}`,
    `${loopbackLine} vs ${s.addr}`,
  );

  // THE FACT THAT MATTERS: not reachable from off-host.
  const probeLine = s.out.split(/\r?\n/).find((l) => l.startsWith('bound-offhost-'));
  ok('RB106', 'the server reported an off-host probe', Boolean(probeLine), s.out.slice(0, 400));
  const routable = routableLocalIp();
  if (routable) {
    ok(
      'RB107',
      'the server probed its own routable address and was refused',
      probeLine?.startsWith('bound-offhost-refused '),
      probeLine,
    );
    // And independently, from here, with a different implementation. One
    // process asserting its own refusal is a claim; two agreeing is a
    // measurement.
    const reachable = await accepts(routable, boundPort, 600);
    ok('RB108', `the port is NOT reachable on ${routable} from this suite either`, reachable === false);
    const onLoopback = await accepts('127.0.0.1', boundPort, 600);
    ok('RB109', 'CONTROL: the same port IS reachable on 127.0.0.1', onLoopback === true);
  } else {
    ok('RB107', 'the server said the off-host probe was skipped for want of a routable address',
      probeLine?.startsWith('bound-offhost-probe skipped'), probeLine);
  }

  console.log('');
  console.log('=== RB2xx  ownership: the APPROVED chain lock, not a second one ===');
  // A second server on the same directory. The refusal comes from
  // `EconomicChain::open`, which is approved code, and it names the directory
  // and tells the operator what to do.
  {
    const exe = RPCSERVE;
    const r = spawnSync(exe, ['--dir', s.dir, '--integrated', '--addr', '127.0.0.1:0'], {
      encoding: 'utf8',
      timeout: 120000,
    });
    const text = `${r.stdout ?? ''}${r.stderr ?? ''}`;
    ok('RB201', 'a second server on the same directory exits non-zero', r.status !== 0, `status ${r.status}`);
    ok('RB202', 'the refusal is lock contention from the approved chain', /LockContention/.test(text), text.slice(0, 300));
    ok('RB203', 'it names the directory it could not take', text.includes('b-smoke') || text.includes(s.dir) || /using .+chain/.test(text), text.slice(0, 300));
    ok('RB204', 'it tells the operator what to do', /stop it first/.test(text), text.slice(0, 300));
    ok('RB205', 'no second lock file of our own was left behind', !existsSync(join(s.dir, 'rpcserve.owner')));
    // And the first server is still serving: the refusal cost it nothing.
    ok('RB206', 'the first server still holds its port', (await accepts('127.0.0.1', boundPort, 600)) === true);
  }

  console.log('');
  console.log('=== RB3xx  shutdown, verified rather than asserted ===');
  const out = await stopByFile(s);
  ok('RB301', 'the server exited', s.proc.exitCode !== null, `exitCode ${s.proc.exitCode}`);
  const releaseLine = out.split(/\r?\n/).find((l) => l.startsWith('listener-released '));
  ok('RB302', 'it reported whether the listener was released', Boolean(releaseLine), out.slice(-400));
  ok('RB303', 'the listener WAS released', /^listener-released true/.test(releaseLine ?? ''), releaseLine);
  const ms = Number((releaseLine ?? '').match(/after (\d+)ms/)?.[1] ?? -1);
  ok('RB304', 'it reported how long the release took', ms >= 0, releaseLine);
  // THE REASON THE POLL EXISTS. A single sample taken at 0 ms printed
  // `false`: tiny_http's Drop does not join the thread that owns the socket.
  // So a non-zero delay here is not noise, it is the thing being measured.
  console.log(`         measured release delay: ${ms} ms`);
  ok('RB305', 'the delay is a real measurement, not an assumed zero', ms >= 0 && ms < 5000, `${ms} ms`);
  // And from here, independently: the port is gone.
  ok('RB306', 'the port no longer accepts, checked from this suite', (await accepts('127.0.0.1', boundPort, 600)) === false);
  // The port is free for something else, which is the operator-visible form
  // of "released".
  const reuse = await new Promise((resolve) => {
    const srv = createServer();
    srv.once('error', () => resolve(false));
    srv.listen(boundPort, '127.0.0.1', () => srv.close(() => resolve(true)));
  });
  ok('RB307', 'the port can be bound again', reuse === true, `port ${boundPort}`);
  ok('RB308', 'the stopped counters were printed', /^stopped admitted=/m.test(out), out.slice(-300));

  console.log('');
  console.log('=== RB4xx  a non-loopback --addr is refused before any bind ===');
  {
    const exe = RPCSERVE;
    const dir = join(work, 'rb4');
    for (const addr of ['0.0.0.0:0', '192.0.2.1:0', 'localhost:0']) {
      const r = spawnSync(exe, ['--dir', dir, '--integrated', '--addr', addr], {
        encoding: 'utf8',
        timeout: 120000,
      });
      const text = `${r.stdout ?? ''}${r.stderr ?? ''}`;
      ok(`RB4-${addr}`, `--addr ${addr} is refused`, r.status !== 0 && /must be loopback/.test(text), text.slice(0, 200));
      ok(`RB4b-${addr}`, `--addr ${addr} never reached a bind`, !/bound-loopback/.test(text) && !/ready/.test(text), text.slice(0, 200));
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

main()
  .catch((e) => {
    console.log(`  [FAIL] RB000  the suite itself: ${e.message}`);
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
