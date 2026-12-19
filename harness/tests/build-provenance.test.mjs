// Compare-VeltrisBuild.mjs -- does its verdict actually discriminate?
//
// Cycle 7, Workstream A. The tool decides whether a rebuild accounts for a
// release binary: it classifies every differing byte as EXPLAINED (a
// link-time artefact independent of the source) or UNEXPLAINED, and passes
// only when there are none of the latter.
//
// A verdict tool is worth exactly what its failure mode is worth, so this
// suite does not merely run it on the real pair and read the answer. It takes
// a real binary, MUTATES one byte at a time in a known region, and asserts
// the verdict that mutation must produce:
//
//   * a byte in .text, .data, .pdata or .reloc  -> REFUSED
//   * the PE TimeDateStamp                      -> still ESTABLISHED
//   * the CodeView debug GUID                   -> still ESTABLISHED
//   * an import hint                            -> still ESTABLISHED
//   * a byte in .rdata that is none of those    -> REFUSED
//
// The last one is the one that matters most: .rdata holds both the explained
// things and the string literals, so a tool that waved the whole section
// through would pass this suite's real comparison and miss a changed message.
//
// It also asserts the two REAL verdicts, which are the cycle's result:
// the preserved commit-04b4f60 source ESTABLISHES the signed binary, and the
// upstream snapshot tree, built with the identical recipe, is REFUSED.

import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, existsSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(HERE);
const TOOL = join(ROOT, 'Compare-VeltrisBuild.mjs');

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

const work = mkdtempSync(join(tmpdir(), 'veltris-prov-'));
function cleanup() {
  try {
    rmSync(work, { recursive: true, force: true });
  } catch {
    /* disposable */
  }
}

/** Run the tool and return {code, report}. */
function compare(a, b) {
  const r = spawnSync(process.execPath, [TOOL, a, b, '--json'], { encoding: 'utf8', timeout: 180000 });
  let report = null;
  try {
    report = JSON.parse(r.stdout);
  } catch {
    /* not json */
  }
  return { code: r.status, report, stderr: r.stderr };
}

/** Parse just enough PE to find a section and the explained offsets. */
function pe(buf) {
  const e = buf.readUInt32LE(0x3c);
  const coff = e + 4;
  const n = buf.readUInt16LE(coff + 2);
  const optSize = buf.readUInt16LE(coff + 16);
  const opt = coff + 20;
  const pe32plus = buf.readUInt16LE(opt) === 0x20b;
  const dirBase = opt + (pe32plus ? 112 : 96);
  const table = opt + optSize;
  const sections = [];
  for (let i = 0; i < n; i++) {
    const s = table + i * 40;
    sections.push({
      name: buf.toString('ascii', s, s + 8).replace(/\0+$/, ''),
      vaddr: buf.readUInt32LE(s + 12),
      rawSize: buf.readUInt32LE(s + 16),
      rawPtr: buf.readUInt32LE(s + 20),
    });
  }
  const rvaToFile = (rva) => {
    for (const s of sections) {
      if (rva >= s.vaddr && rva < s.vaddr + s.rawSize) return s.rawPtr + (rva - s.vaddr);
    }
    return -1;
  };
  const dbg = { rva: buf.readUInt32LE(dirBase + 6 * 8), size: buf.readUInt32LE(dirBase + 6 * 8 + 4) };
  const imp = { rva: buf.readUInt32LE(dirBase + 1 * 8), size: buf.readUInt32LE(dirBase + 1 * 8 + 4) };
  return { e, coff, opt, sections, rvaToFile, dbg, imp, pe32plus, timeStampAt: coff + 4 };
}

/** The file offset of the CodeView GUID's first byte. */
function codeviewGuidAt(buf, p) {
  const at = p.rvaToFile(p.dbg.rva);
  if (at < 0) return -1;
  for (let off = 0; off + 28 <= p.dbg.size; off += 28) {
    const e = at + off;
    if (buf.readUInt32LE(e + 12) === 2) {
      const raw = buf.readUInt32LE(e + 24);
      if (raw > 0) return raw + 4; // past "RSDS"
    }
  }
  return -1;
}

/** The file offset of the first import hint. */
function firstImportHintAt(buf, p) {
  const at = p.rvaToFile(p.imp.rva);
  if (at < 0) return -1;
  for (let off = 0; off + 20 <= p.imp.size + 20; off += 20) {
    const d = at + off;
    const oft = buf.readUInt32LE(d);
    const ft = buf.readUInt32LE(d + 16);
    if (oft === 0 && buf.readUInt32LE(d + 12) === 0 && ft === 0) break;
    const thunk = p.rvaToFile(oft || ft);
    if (thunk < 0) continue;
    const step = p.pe32plus ? 8 : 4;
    for (let k = thunk; ; k += step) {
      const lo = buf.readUInt32LE(k);
      const hi = p.pe32plus ? buf.readUInt32LE(k + 4) : 0;
      if (lo === 0 && hi === 0) break;
      const byOrdinal = p.pe32plus ? (hi & 0x80000000) !== 0 : (lo & 0x80000000) !== 0;
      if (byOrdinal) continue;
      const ibn = p.rvaToFile(lo);
      if (ibn >= 0) return ibn;
    }
  }
  return -1;
}

async function main() {
  // The release binary lives beside the candidate, not inside it: it is a
  // frozen artefact of an earlier cycle and nothing here may modify it.
  // Host-specific input. The default is the in-repo location the import assumed;
  // VELTRIS_SIGNED_RELEASE points at the preserved freeze without committing a
  // 3.3 MB signed release binary into Git. No check is changed by this.
  const signed = process.env.VELTRIS_SIGNED_RELEASE
    || join(homedir(), 'veltris-launch-backup', '2026-11-03',
            'windows-open6-2026-11-14', 's5-evidence-freeze-2026-11-17', 'package',
            'veltris-node.exe');
  t('BP001', 'the comparison tool is present', existsSync(TOOL), TOOL);
  t('BP002', 'and the validated release binary is present to compare against', existsSync(signed), signed);
  if (!existsSync(TOOL) || !existsSync(signed)) return;

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== BP1xx  a binary compared with ITSELF ===');
  {
    const copy = join(work, 'same.exe');
    writeFileSync(copy, readFileSync(signed));
    const { code, report } = compare(signed, copy);
    t('BP101', 'an identical copy is reported identical', report?.identical === true, `identical ${report?.identical}`);
    t('BP102', 'with no unexplained bytes', report?.unexplainedBytes === 0, `${report?.unexplainedBytes}`);
    t('BP103', 'and the verdict is PROVENANCE ESTABLISHED', report?.verdict === 'PROVENANCE ESTABLISHED', report?.verdict);
    t('BP104', 'and the exit code is 0', code === 0, `exit ${code}`);
    t('BP105', 'and .text is reported as not differing at all',
      report?.sections?.find((s) => s.name === '.text')?.differing === 0, '');
  }

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== BP2xx  ONE mutated byte, per region: does the verdict follow? ===');
  const buf = readFileSync(signed);
  const p = pe(buf);

  const mutate = (offset, label) => {
    const b = Buffer.from(buf);
    b[offset] = b[offset] ^ 0xff;
    const f = join(work, `mut-${label}.exe`);
    writeFileSync(f, b);
    return compare(signed, f);
  };

  // Regions that MUST refuse.
  const mustRefuse = [
    ['BP201', '.text'],
    ['BP202', '.data'],
    ['BP203', '.pdata'],
    ['BP204', '.reloc'],
  ];
  for (const [id, name] of mustRefuse) {
    const s = p.sections.find((x) => x.name === name);
    if (!s || s.rawSize < 64) {
      t(id, `a mutated byte in ${name} is REFUSED`, false, `section ${name} not found or too small`);
      continue;
    }
    // Pick an offset in the middle, away from any boundary.
    const off = s.rawPtr + Math.floor(s.rawSize / 2);
    const { code, report } = mutate(off, name.replace('.', ''));
    const ok = report?.verdict === 'REFUSED' && report?.unexplainedBytes >= 1 && code === 1;
    t(id, `ONE mutated byte in ${name} is REFUSED`, ok,
      `verdict ${report?.verdict}, unexplained ${report?.unexplainedBytes}, exit ${code}`);
  }

  // Regions that MUST still pass.
  {
    const { code, report } = mutate(p.timeStampAt, 'timestamp');
    t('BP211', 'a mutated PE TimeDateStamp is EXPLAINED and still passes',
      report?.verdict === 'PROVENANCE ESTABLISHED' && code === 0,
      `verdict ${report?.verdict}, causes ${Object.keys(report?.explained ?? {}).join(', ')}`);
    t('BP212', 'and it is attributed to the timestamp, not to something vague',
      Object.keys(report?.explained ?? {}).some((k) => k.includes('TimeDateStamp')), '');
  }
  {
    const guid = codeviewGuidAt(buf, p);
    if (guid < 0) {
      t('BP213', 'a mutated CodeView GUID is EXPLAINED and still passes', false, 'no CodeView record found');
    } else {
      const { code, report } = mutate(guid + 3, 'guid');
      t('BP213', 'a mutated CodeView debug GUID is EXPLAINED and still passes',
        report?.verdict === 'PROVENANCE ESTABLISHED' && code === 0,
        `verdict ${report?.verdict}, causes ${Object.keys(report?.explained ?? {}).join(', ')}`);
      t('BP214', 'and is attributed to the RSDS record',
        Object.keys(report?.explained ?? {}).some((k) => k.includes('RSDS')), '');
    }
  }
  {
    const hint = firstImportHintAt(buf, p);
    if (hint < 0) {
      t('BP215', 'a mutated import hint is EXPLAINED and still passes', false, 'no import hint found');
    } else {
      const { code, report } = mutate(hint, 'hint');
      t('BP215', 'a mutated import hint is EXPLAINED and still passes',
        report?.verdict === 'PROVENANCE ESTABLISHED' && code === 0,
        `verdict ${report?.verdict}, causes ${Object.keys(report?.explained ?? {}).join(', ')}`);
      t('BP216', 'and is attributed to an import hint',
        Object.keys(report?.explained ?? {}).some((k) => k.includes('import hint')), '');
      // The byte AFTER the two-byte hint is the imported function's NAME, and
      // a changed name is a changed program. It must refuse.
      const { report: r2 } = mutate(hint + 2, 'impname');
      t('BP217', 'but a mutated byte in the imported function NAME, two bytes later, is REFUSED',
        r2?.verdict === 'REFUSED', `verdict ${r2?.verdict}`);
    }
  }
  {
    // The one that matters most: .rdata holds the explained things AND the
    // program's string literals. A tool that waved the section through would
    // pass everything above and miss a changed message.
    const rdata = p.sections.find((x) => x.name === '.rdata');
    const guid = codeviewGuidAt(buf, p);
    // Pick an offset well away from the debug record and the import tables.
    let off = rdata.rawPtr + 64;
    if (guid >= 0 && Math.abs(off - guid) < 4096) off = rdata.rawPtr + rdata.rawSize - 4096;
    const { code, report } = mutate(off, 'rdata');
    t('BP221', 'a mutated byte of ordinary .rdata -- a string literal -- is REFUSED',
      report?.verdict === 'REFUSED' && code === 1,
      `verdict ${report?.verdict}, unexplained ${report?.unexplainedBytes}`);
    t('BP222', 'and the refusal names the section and the offset, so it can be looked at',
      (report?.unexplained ?? []).some((u) => String(u.where).startsWith('.rdata +0x')),
      JSON.stringify(report?.unexplained?.[0]));
  }

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== BP3xx  a truncated or differently sized image ===');
  {
    const b = buf.subarray(0, buf.length - 512);
    const f = join(work, 'short.exe');
    writeFileSync(f, b);
    const { code, report } = compare(signed, f);
    t('BP301', 'an image of a different SIZE is REFUSED', report?.verdict === 'REFUSED' && code === 1,
      `verdict ${report?.verdict}`);
    t('BP302', 'and the reason says no link-time cause changes the image size',
      (report?.unexplained ?? []).some((u) => String(u.detail).includes('no link-time cause changes the image size')),
      JSON.stringify(report?.unexplained?.[0]?.detail)?.slice(0, 110));
  }
  {
    const f = join(work, 'notpe.bin');
    writeFileSync(f, Buffer.from('this is not a PE image at all, not even close'));
    const { code } = compare(signed, f);
    t('BP303', 'a file that is not a PE image exits 2, distinct from a refusal', code === 2, `exit ${code}`);
  }

  // -----------------------------------------------------------------
  console.log('');
  console.log('=== BP4xx  the two REAL verdicts of this cycle ===');
  // These need the rebuilds, which live outside the candidate. When they are
  // absent the suite says so rather than passing: the result is recorded in
  // evidence/40-build-provenance.txt and is not re-derived here.
  // The cycle-28 import recorded these two as the suite's one open defect:

  // hardcoded rebuild paths under one machine's %TEMP%. Now overridable, and
  // the defaults are derived from os.tmpdir()/os.homedir() rather than spelling
  // out an account, so the same files resolve on this host and the test carries
  // no host identity. Verified: the signed release still resolves (BP002).
  const c2 = process.env.VELTRIS_REBUILD_COMMIT2
    || join(tmpdir(), 'veltris-c7-commit2-build-R', 'x86_64-pc-windows-msvc', 'release', 'veltris-node.exe');
  const sn = process.env.VELTRIS_REBUILD_SNAPSHOT
    || join(tmpdir(), 'veltris-c7-snapshot-build-R', 'x86_64-pc-windows-msvc', 'release', 'veltris-node.exe');
  if (existsSync(c2)) {
    const { code, report } = compare(signed, c2);
    t('BP401', 'the preserved commit-04b4f60 rebuild ESTABLISHES the signed binary',
      report?.verdict === 'PROVENANCE ESTABLISHED' && code === 0, `verdict ${report?.verdict}`);
    t('BP402', 'with .text byte-identical', report?.sections?.find((s) => s.name === '.text')?.differing === 0,
      `differing ${report?.sections?.find((s) => s.name === '.text')?.differing}`);
    t('BP403', 'and .data, .pdata and .reloc byte-identical too',
      ['.data', '.pdata', '.reloc'].every((n) => report?.sections?.find((s) => s.name === n)?.differing === 0), '');
    t('BP404', 'and every differing byte attributed to a named link-time cause',
      Object.keys(report?.explained ?? {}).length >= 4, Object.keys(report?.explained ?? {}).join('; '));
    t('BP405', 'and the linker build recorded in the Rich header is reported, since it DID differ',
      report?.toolsetDiffers === true, `release ${report?.toolset?.release?.split(' ').pop()} vs rebuild ${report?.toolset?.rebuild?.split(' ').pop()}`);
  } else {
    t('BP401', 'the commit-2 rebuild is available for the real comparison', false,
      `NOT PRESENT: ${c2} -- see evidence/40-build-provenance.txt for the recorded result`);
  }
  if (existsSync(sn)) {
    const { code, report } = compare(signed, sn);
    t('BP411', 'the UPSTREAM SNAPSHOT rebuilt with the identical recipe is REFUSED',
      report?.verdict === 'REFUSED' && code === 1, `verdict ${report?.verdict}`);
    t('BP412', 'and its .text is a different SIZE, which is the passphrase-prompt code commit 2 adds',
      report?.sections?.find((s) => s.name === '.text')?.aRawSize !==
        report?.sections?.find((s) => s.name === '.text')?.bRawSize,
      `${report?.sections?.find((s) => s.name === '.text')?.aRawSize} vs ${report?.sections?.find((s) => s.name === '.text')?.bRawSize}`);
    t('BP413', 'so the tool discriminates on the SOURCE and not on the build flags, which were identical',
      report?.unexplainedBytes > 1000, `unexplained ${report?.unexplainedBytes}`);
  } else {
    t('BP411', 'the snapshot rebuild is available for the negative control', false,
      `NOT PRESENT: ${sn} -- see evidence/40-build-provenance.txt for the recorded result`);
  }


  // -----------------------------------------------------------------
  // BP5xx  ADVERSARIAL METADATA
  //
  // Cycle 7's Codex review demonstrated that forged debug metadata could
  // conceal changes to executable code. It could, and cycle 9 reproduced it
  // before fixing it:
  //
  //     verdict          : PROVENANCE ESTABLISHED
  //     unexplainedBytes : 0
  //     .text differing  : 20  of which unexplained: 0
  //
  // One 32-bit write to the CodeView entry's \`pointerToRawData\` made twenty
  // bytes of .text "explained", and the forged pointer sat inside a range the
  // tool already explained, so writing it cost nothing. BP2xx mutated .text
  // only at offsets deliberately AWAY from the debug record, so it never saw
  // this.
  //
  // These cases use the tool's OWN exported PE helpers. The suite's private
  // parser is kept for the BP2xx offsets it already computes, but anything
  // that has to agree with the tool about where a structure lives now asks
  // the tool. A verification script written against the wrong field names
  // resolved every RVA to -1, read a debug pointer out of the DOS header and
  // mutated a .text byte it never meant to touch -- then reported its own bug
  // as a control failure. One implementation, or this keeps happening.
  console.log('');
  console.log('=== BP5xx  forged debug metadata must not excuse code ===');
  {
    const tool = await import('file:///' + TOOL.replace(/\\\\/g, '/'));
    const img = readFileSync(signed);
    const pi = tool.parsePe(img);
    const code = pi.sections.filter(tool.isCodeSection);
    t('BP501', 'the tool identifies at least one executable section', code.length >= 1,
      code.map((x) => x.name + ' 0x' + x.characteristics.toString(16)).join(', '));
    t('BP502', 'and does so from CHARACTERISTICS, not from the name .text',
      code.every((x) => (x.characteristics & 0x20) !== 0 || (x.characteristics & 0x20000000) !== 0),
      code.map((x) => '0x' + x.characteristics.toString(16)).join(', '));

    const text = code[0];
    const dbg = pi.dirs[6];
    const dbgAt = tool.fileOffsetOf(pi, dbg.rva);
    t('BP503', 'the debug directory resolves to a file offset', dbgAt >= 0, '0x' + dbgAt.toString(16));
    t('BP504', 'and it does NOT lie inside a code section',
      !tool.isCodeSection(tool.sectionOfOffset(pi, dbgAt)), '');

    let cv = -1;
    for (let off = 0; off + 28 <= dbg.size; off += 28) {
      if (img.readUInt32LE(dbgAt + off + 12) === 2) { cv = dbgAt + off; break; }
    }
    t('BP505', 'a CodeView debug entry is present to forge', cv >= 0, '0x' + cv.toString(16));
    if (cv < 0 || !text) return;

    const mutate = (name, edit) => {
      const b = Buffer.from(img);
      edit(b);
      const f = join(work, name);
      writeFileSync(f, b);
      return compare(signed, f);
    };

    // THE EXPLOIT. Repoint the CodeView record into code, then change code.
    {
      const target = text.rawPtr + 0x1000;
      const { code: ec, report } = mutate('forged-cv-pointer.exe', (b) => {
        b.writeUInt32LE(target - 4, cv + 24);
        for (let i = 0; i < 20; i++) b[target + i] ^= 0xff;
      });
      const tsec = report?.sections?.find((x) => x.name === text.name);
      t('BP510', 'THE CYCLE-7 EXPLOIT IS REFUSED: a CodeView pointer into code plus 20 changed code bytes',
        report?.verdict === 'REFUSED' && ec === 1, `${report?.verdict} exit ${ec}`);
      t('BP511', 'and all twenty code bytes are counted as UNEXPLAINED',
        tsec?.differing === 20 && tsec?.unexplained === 20,
        `differing ${tsec?.differing} unexplained ${tsec?.unexplained}`);
      t('BP512', 'and the forged pointer is reported as a metadata problem in its own right',
        (report?.metadataProblems ?? 0) >= 1, `${report?.metadataProblems}`);
      t('BP513', 'and the refusal names the code section the pointer claimed to be in',
        (report?.unexplained ?? []).some((u) => String(u.detail).includes(text.name)),
        JSON.stringify((report?.unexplained ?? [])[0] ?? null));
    }

    // The forged pointer ALONE, with no code change: still a refusal. A
    // forged pointer is a fact about the image, not only a means to an end.
    {
      const { code: ec, report } = mutate('forged-cv-pointer-only.exe', (b) => {
        b.writeUInt32LE(text.rawPtr + 0x2000 - 4, cv + 24);
      });
      t('BP520', 'a forged CodeView pointer is refused even when no code byte changed',
        report?.verdict === 'REFUSED' && ec === 1, `${report?.verdict} exit ${ec}`);
    }

    // Malformed metadata, each refused on its own merits.
    {
      const { report } = mutate('cv-bad-signature.exe', (b) => {
        b.write('XXXX', b.readUInt32LE(cv + 24), 'ascii');
      });
      t('BP530', 'a CodeView record whose signature is not RSDS is refused',
        report?.verdict === 'REFUSED', report?.verdict);
      t('BP531', 'and the reason names the RSDS signature',
        (report?.unexplained ?? []).some((u) => String(u.detail).includes('RSDS signature')), '');
    }
    {
      const { report } = mutate('cv-small-sizeofdata.exe', (b) => b.writeUInt32LE(8, cv + 16));
      t('BP540', 'a CodeView record too small to hold RSDS + GUID + age is refused',
        report?.verdict === 'REFUSED', report?.verdict);
    }
    {
      const dirOff = pi.opt + (pi.pe32plus ? 112 : 96) + 6 * 8;
      const { report } = mutate('dbg-bad-size.exe', (b) => b.writeUInt32LE(dbg.size + 1, dirOff + 4));
      t('BP550', 'a debug directory size that is not a multiple of 28 is refused',
        report?.verdict === 'REFUSED', report?.verdict);
      t('BP551', 'and the reason says so',
        (report?.unexplained ?? []).some((u) => String(u.detail).includes('multiple of 28')), '');
    }

    // THE BACKSTOP, TESTED DIRECTLY. L1 strikes every code byte out of the
    // covered bitmap after it is built, so even a range the validation let
    // through cannot excuse code. Nothing above exercises it -- the
    // validation refuses first -- and an untested backstop is a comment. So
    // it is driven here through the exported range derivation: a range that
    // overlaps a code section must be REPORTED, which is what L2 does with
    // what L1 then erases.
    {
      const problems = [];
      const r = tool.explainedRanges(img, pi, problems);
      t('BP560', 'the honest image yields explained ranges and NO metadata problems',
        r.ranges.length > 0 && problems.length === 0,
        `${r.ranges.length} ranges, ${problems.length} problems`);
      t('BP561', 'and not one of them overlaps an executable section',
        !r.ranges.some(([st, en]) => code.some((c) =>
          Math.max(st, c.rawPtr) < Math.min(en, c.rawPtr + c.rawSize))),
        '');
    }

    // AND THE POSITIVE CASE STILL PASSES. The established source
    // correspondence for commit 04b4f60 rests on an honest pair, and a fix
    // that refused everything would have destroyed the evidence it protects.
    {
      const copy = join(work, 'unforged.exe');
      writeFileSync(copy, img);
      const { code: ec, report } = compare(signed, copy);
      t('BP570', 'CONTROL: an unforged identical copy still establishes provenance',
        report?.verdict === 'PROVENANCE ESTABLISHED' && ec === 0, `${report?.verdict} exit ${ec}`);
      t('BP571', 'and reports no metadata problems', (report?.metadataProblems ?? 0) === 0,
        `${report?.metadataProblems}`);
    }
  }

  console.log('');
  console.log('=== TOTALS ===');
  console.log(`  unique test ids : ${ids.size}`);
  console.log(`  passed          : ${pass}`);
  console.log(`  failed          : ${fail}`);
}

try {
  await main();
} catch (e) {
  console.log(`  FAIL  BP000  the suite could not run: ${e.message}`);
  fail++;
  console.log('');
  console.log('=== TOTALS ===');
  console.log(`  unique test ids : ${ids.size + 1}`);
  console.log(`  passed          : ${pass}`);
  console.log(`  failed          : ${fail}`);
}
cleanup();
process.exit(fail > 0 ? 1 : 0);
