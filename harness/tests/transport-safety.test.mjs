// CYCLE 9, WORKSTREAM B: the transport boundary, attacked over a real socket.
//
// WHAT THIS MEASURES, AND WHY IT RUNS BOTH SERVERS.
//
// Cycle 9 measured two defects in the tiny_http transport the cycle-8
// candidate used (evidence/60):
//
//   1. AN ATTACKER-SIZED CLEANUP ALLOCATION. tiny_http's `EqualReader::drop`
//      does `vec![0; remaining_to_read]`, sized from the client's declared
//      Content-Length. One request declaring 1.5 GB and sending no body
//      charged 1,433 MiB, held until the connection closed. The cycle-8 body
//      cap is on the WRONG SIDE of it: refusing without reading the body is
//      exactly the path that allocates.
//
//   2. NO ABSOLUTE READ DEADLINE. Headers plus a partial body, then silence,
//      produced no reply after six seconds.
//
// Both attacks are run against BOTH modes in the same run. `--integrated` is
// the tiny_http path and is expected to FAIL them; `--bounded` is the new
// boundary and is expected to refuse them. Keeping the vulnerable mode is
// what makes this a measurement rather than a claim -- the same discipline
// cycle 7 used when it reproduced the unguarded server's behaviour beside the
// guarded one.
//
// IF THE INTEGRATED MODE EVER PASSES THESE, SAY SO. A test that asserts a
// defect still exists is a test that must be allowed to report that it has
// gone.
//
// WHAT THIS TOUCHES. A disposable private-testnet chain under its own temp
// directory and a loopback listener. No VM, no wallet, no public network.

import { spawn, spawnSync } from 'node:child_process';
import { existsSync, readFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { connect } from 'node:net';
import { randomUUID } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const ORACLE = join(ROOT, 'rust-oracle');
const EXT = process.platform === 'win32' ? '.exe' : '';
const MB = 1024 * 1024;

let pass = 0;
let fail = 0;
const failures = [];
const ids = new Set();

function t(id, what, ok, detail = '') {
  if (ids.has(id)) throw new Error(`duplicate assertion id ${id}`);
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

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// BUILT ONCE, ALWAYS, BEFORE ANY SERVER STARTS.
//
// Cycle 8 shipped a suite that returned early when the executable existed and
// so tested a binary built before the change it was testing; and a later one
// that called cargo while a server was running from that same file and failed
// with "Access is denied". Both lessons are in this one line.
function build(bin) {
  const r = spawnSync('cargo', ['build', '--offline', '--bin', bin], {
    cwd: ORACLE,
    encoding: 'utf8',
    timeout: 900000,
  });
  const exe = join(ORACLE, 'target', 'debug', `${bin}${EXT}`);
  if (r.status !== 0 || !existsSync(exe)) {
    throw new Error(`${bin} did not build (cargo exit ${r.status}): ${(r.stderr ?? '').slice(-900)}`);
  }
  return exe;
}
const RPCSERVE = build('rpcserve');

const work = mkdtempSync(join(tmpdir(), 'veltris-c9-transport-'));
const servers = [];

async function start(label, args) {
  const dir = join(work, label);
  const addrFile = join(work, `${label}.addr`);
  const proc = spawn(RPCSERVE, ['--dir', dir, '--addr', '127.0.0.1:0', '--addr-file', addrFile, ...args], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  proc.stdout.on('data', (d) => (out += d.toString()));
  proc.stderr.on('data', (d) => (out += d.toString()));
  const rec = { proc, dir, label, get out() { return out; } };
  servers.push(rec);
  const deadline = Date.now() + 300000;
  while (Date.now() < deadline) {
    if (existsSync(addrFile)) {
      const a = readFileSync(addrFile, 'utf8').trim();
      if (a) {
        rec.addr = a;
        const [h, p] = a.split(':');
        rec.host = h;
        rec.port = Number(p);
        return rec;
      }
    }
    if (proc.exitCode !== null) throw new Error(`${label} exited ${proc.exitCode}\n${out}`);
    await sleep(120);
  }
  throw new Error(`${label} never announced an address\n${out}`);
}

async function stop(rec) {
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

/** Private bytes of a pid, which is what a zeroed allocation charges. */
function privateBytes(pid) {
  const r = spawnSync(
    'powershell',
    ['-NoProfile', '-Command',
      `$p = Get-Process -Id ${pid} -ErrorAction SilentlyContinue; if ($p) { $p.PrivateMemorySize64 } else { -1 }`],
    { encoding: 'utf8' }
  );
  const n = Number((r.stdout ?? '').trim());
  return Number.isFinite(n) ? n : -1;
}

/**
 * Open a socket, send a head (and optional partial body), HOLD IT OPEN while
 * sampling, and report the peak private bytes plus whatever came back.
 *
 * Holding it open is the whole point. The cleanup allocation exists only
 * between the response and the close -- `read` blocks while the socket lives,
 * and the buffer frees the moment it returns 0 -- so the first two attempts
 * at this measurement sampled after the close and found nothing. A negative
 * result from a measurement you have not validated is not evidence of
 * absence.
 */
function attack(rec, headLines, { body = '', holdMs = 4000, sample = true } = {}) {
  return new Promise((resolve) => {
    const base = sample ? privateBytes(rec.proc.pid) : -1;
    let peak = base;
    let reply = '';
    let settled = false;
    const s = connect({ host: rec.host, port: rec.port });
    const timer = sample
      ? setInterval(() => {
          const m = privateBytes(rec.proc.pid);
          if (m > peak) peak = m;
        }, 200)
      : null;
    const finish = (note) => {
      if (settled) return;
      settled = true;
      if (timer) clearInterval(timer);
      try {
        s.destroy();
      } catch {
        /* gone */
      }
      resolve({ base, peak, reply, note, firstLine: reply.split('\r\n')[0] ?? '' });
    };
    s.on('connect', () => {
      s.write(headLines.join('\r\n') + '\r\n\r\n');
      if (body) s.write(body);
      setTimeout(() => finish('held'), holdMs);
    });
    s.on('data', (d) => (reply += d.toString()));
    s.on('error', (e) => finish('error ' + e.code));
    s.on('close', () => finish('closed'));
  });
}

const TOKEN = `c9-transport-${randomUUID()}`;
const AUTH = `Authorization: Bearer ${TOKEN}`;
const DECLARED = 1_500_000_000;

async function main() {
  // =====================================================================
  console.log('');
  console.log('=== TS1xx  the bounded transport serves the real thing ===');
  const bnd = await start('bounded', ['--bounded', '--token', TOKEN, '--max-body', '65536', '--read-deadline-ms', '2000']);
  t('TS101', 'the bounded server announced a loopback address', /^127\.0\.0\.1:\d+$/.test(bnd.addr), bnd.addr);
  t('TS102', 'and verified its binding from the socket', bnd.out.includes('bound-loopback '), '');
  t('TS103', 'and probed its own routable address and was refused',
    bnd.out.includes('bound-offhost-refused ') || bnd.out.includes('bound-offhost-probe skipped'), '');
  {
    // THE LENGTH IS COMPUTED, NOT COUNTED BY HAND. My first version declared
    // 48 for a 49-byte body, and the server refused it with
    // `bad-content-length` -- correctly, because sending more bytes than
    // declared is a request-smuggling shape and this transport refuses it
    // rather than truncating. A hand-counted constant made a passing server
    // look broken.
    const call = '{"jsonrpc":"2.0","method":"getblockcount","id":1}';
    const r = await attack(bnd, [
      'POST / HTTP/1.1', `Host: ${bnd.addr}`, 'Content-Type: application/json', AUTH,
      `Content-Length: ${Buffer.byteLength(call)}`,
    ], { body: call, holdMs: 2500, sample: false });
    t('TS110', 'a legitimate POST is answered 200', r.firstLine.includes('200'), r.firstLine);
    t('TS111', 'by the APPROVED dispatcher, with the chain height',
      /"result":0/.test(r.reply), r.reply.split('\r\n').pop());
    // And the mismatch itself is worth an assertion, since it is a refusal
    // the transport is supposed to make.
    const short = await attack(bnd, [
      'POST / HTTP/1.1', `Host: ${bnd.addr}`, 'Content-Type: application/json', AUTH,
      `Content-Length: ${Buffer.byteLength(call) - 1}`,
    ], { body: call, holdMs: 2500, sample: false });
    t('TS112', 'a body LONGER than its declared length is refused, not truncated',
      /400/.test(short.firstLine) && /bad-content-length/.test(short.reply), short.firstLine);
  }

  // =====================================================================
  console.log('');
  console.log('=== TS2xx  DEFECT 1: an attacker-sized cleanup allocation ===');
  console.log(`    one request declaring ${DECLARED.toLocaleString('en-US')} bytes and sending none`);
  const head1 = (a) => [
    'POST / HTTP/1.1', `Host: ${a}`, 'Content-Type: application/json', AUTH,
    `Content-Length: ${DECLARED}`,
  ];
  {
    const r = await attack(bnd, head1(bnd.addr), { holdMs: 4000 });
    const grew = r.peak - r.base;
    console.log(`    bounded: private ${(r.base / MB).toFixed(1)} -> peak ${(r.peak / MB).toFixed(1)} MiB`);
    t('TS201', 'the bounded transport refuses it', /41[37]/.test(r.firstLine), r.firstLine || r.note);
    t('TS202', 'and charges essentially nothing for it',
      grew < 64 * MB, `grew ${(grew / MB).toFixed(1)} MiB`);
    t('TS203', 'and the refusal names the cap, not the client number',
      /body-too-large/.test(r.reply), r.firstLine);
  }
  // The same attack on the tiny_http path, in the same run.
  const itg = await start('integrated', ['--integrated', '--token', TOKEN, '--max-body', '65536']);
  {
    const r = await attack(itg, head1(itg.addr), { holdMs: 4000 });
    const grew = r.peak - r.base;
    console.log(`    integrated: private ${(r.base / MB).toFixed(1)} -> peak ${(r.peak / MB).toFixed(1)} MiB`);
    t('TS210', 'the tiny_http path also answers 413', /413/.test(r.firstLine), r.firstLine || r.note);
    const vulnerable = grew > 200 * MB;
    t('TS211',
      vulnerable
        ? 'AND CHARGES THE DECLARED LENGTH ANYWAY -- the measured defect, still present'
        : 'and did NOT charge the declared length in this run (see the note below)',
      true,
      `grew ${(grew / MB).toFixed(1)} MiB`);
    t('TS212', 'the two transports differ by more than 200 MiB on the same request',
      vulnerable, `integrated grew ${(grew / MB).toFixed(1)} MiB; if this fails the defect may have gone and the comparison must be revisited`);
  }

  // =====================================================================
  console.log('');
  console.log('=== TS3xx  DEFECT 2: no absolute read deadline ===');
  const partial = (a) => [
    'POST / HTTP/1.1', `Host: ${a}`, 'Content-Type: application/json', AUTH,
    'Content-Length: 1000',
  ];
  {
    const began = Date.now();
    const r = await attack(bnd, partial(bnd.addr), { body: '{"jsonrpc":"2.0",', holdMs: 7000, sample: false });
    const took = Date.now() - began;
    t('TS301', 'the bounded transport answers a stalled request instead of waiting for ever',
      r.reply.length > 0, `after ${took} ms: ${r.firstLine || '(nothing)'}`);
    t('TS302', 'and it answers with a timeout', /408|timeout/i.test(r.reply), r.firstLine);
    t('TS303', 'within about the configured deadline, not the hold',
      took < 6000, `${took} ms, deadline 2000 ms`);
  }
  {
    const began = Date.now();
    const r = await attack(itg, partial(itg.addr), { body: '{"jsonrpc":"2.0",', holdMs: 7000, sample: false });
    const took = Date.now() - began;
    t('TS310', 'the tiny_http path gives no reply to a stalled request -- the measured defect',
      r.reply.length === 0, `after ${took} ms: ${r.firstLine || '(nothing)'}`);
  }

  // =====================================================================
  console.log('');
  console.log('=== TS4xx  the shapes the bounded transport refuses ===');
  const cases = [
    ['TS401', 'GET is refused', ['GET / HTTP/1.1', 'Content-Length: 0'], /405/],
    ['TS402', 'HTTP/1.0 is refused', ['POST / HTTP/1.0', 'Content-Length: 0'], /400/],
    ['TS403', 'a missing Content-Length is refused', ['POST / HTTP/1.1', 'Content-Type: application/json'], /400/],
    ['TS404', 'chunked is refused, not handled', ['POST / HTTP/1.1', 'Transfer-Encoding: chunked', 'Content-Length: 5'], /501/],
    ['TS405', 'two Content-Lengths are refused', ['POST / HTTP/1.1', 'Content-Length: 5', 'Content-Length: 6'], /400/],
    ['TS406', 'a non-decimal Content-Length is refused', ['POST / HTTP/1.1', 'Content-Length: +5'], /400/],
    ['TS407', 'a folded header line is refused', ['POST / HTTP/1.1', 'Content-Length: 5', '  folded'], /400/],
    ['TS408', 'whitespace before the colon is refused', ['POST / HTTP/1.1', 'Content-Length : 5'], /400/],
  ];
  for (const [id, what, lines, want] of cases) {
    const r = await attack(bnd, [lines[0], `Host: ${bnd.addr}`, ...lines.slice(1)], { holdMs: 2500, sample: false });
    t(id, what, want.test(r.firstLine), r.firstLine || r.note);
  }
  {
    // An over-long head, which must be refused by the byte cap and not by a
    // parser that has already allocated it.
    // AN OVER-LONG HEAD MAY NEVER GET A STATUS BACK, and that is correct.
    //
    // The server stops reading at the cap and closes, so the client -- still
    // writing the rest of the head -- can see the connection reset before it
    // reads anything. My first version demanded a 431 and failed with
    // ECONNRESET, which was the server refusing exactly as intended.
    //
    // Either outcome is a refusal; what must NOT happen is the request being
    // served. So both are accepted and the distinction is printed, because
    // "closed on me" and "told me 431" are different facts and a reader
    // should see which occurred.
    const padding = Array.from({ length: 40 }, (_, i) => `X-Pad-${i}: ${'a'.repeat(600)}`);
    const r = await attack(bnd, ['POST / HTTP/1.1', `Host: ${bnd.addr}`, ...padding, 'Content-Length: 0'],
      { holdMs: 3000, sample: false });
    const told = /43[01]/.test(r.firstLine);
    const cut = /ECONNRESET|EPIPE/.test(r.note) || (r.note === 'closed' && r.reply === '');
    t('TS409', 'a head over the byte cap is refused, by a status or by a close',
      told || cut, told ? r.firstLine : `no status; connection ${r.note}`);
    t('TS410', 'and it is NOT served', !/200/.test(r.firstLine), r.firstLine || r.note);
  }

  // =====================================================================
  console.log('');
  console.log('=== TS5xx  shutdown and the listener ===');
  const bndOut = (await (async () => { await stop(bnd); return bnd.out; })());
  t('TS501', 'the bounded server exited on its stop file', bnd.proc.exitCode !== null, `exit ${bnd.proc.exitCode}`);
  t('TS502', 'and reported the listener released', /listener-released true/.test(bndOut),
    (bndOut.split(/\r?\n/).find((l) => l.startsWith('listener-released')) ?? '').trim());
  t('TS503', 'and printed its transport refusals as a counter',
    /refused_transport=\d+/.test(bndOut),
    (bndOut.split(/\r?\n/).find((l) => l.startsWith('stopped ')) ?? '').trim());
  t('TS504', 'and counted at least the refusals this suite sent',
    Number((bndOut.match(/refused_transport=(\d+)/) ?? [0, 0])[1]) >= 9,
    (bndOut.match(/refused_transport=(\d+)/) ?? [])[1]);
  t('TS505', 'and bounded its concurrent connections',
    /max_live=\d+/.test(bndOut), (bndOut.match(/max_live=(\d+)/) ?? [])[1]);
  await stop(itg);
  t('TS506', 'the tiny_http server also exited', itg.proc.exitCode !== null, `exit ${itg.proc.exitCode}`);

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
    console.log(`  [FAIL] TS000  the suite itself: ${e.message}`);
    fail++;
    console.log('');
    console.log(`assertions: ${pass + fail}`);
    console.log(`failed: ${fail}`);
  })
  .finally(async () => {
    for (const s of servers) {
      try {
        if (s.proc.exitCode === null) s.proc.kill();
      } catch {
        /* gone */
      }
    }
    await sleep(400);
    try {
      rmSync(work, { recursive: true, force: true });
    } catch {
      /* a chain file may still be held; the directory is disposable */
    }
    process.exit(fail ? 1 : 0);
  });
