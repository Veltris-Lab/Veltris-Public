#!/usr/bin/env node
// Compare-VeltrisBuild.mjs -- decide whether a rebuild reproduces a release
// binary, and account for every byte that differs.
//
// WHY THIS EXISTS
//
// A Rust/MSVC release binary is not bit-reproducible by default, so comparing
// two SHA-256 digests answers only "no" and never "why". That is useless for a
// release decision: the question is not whether the bytes are equal but
// whether every inequality has a cause that is independent of the source.
//
// Three causes are independent of the source and are therefore EXPLAINED:
//
//   1. The PE TimeDateStamp and CheckSum, and the debug-directory entry that
//      points at the PDB. A link stamps the time it ran.
//   2. The CodeView `RSDS` record in .rdata: a 16-byte GUID the linker
//      generates per link, its 4-byte age, and the 4-byte references to it.
//      Two links of identical object files produce different GUIDs by design.
//   3. Import HINTS in the import name table. Each IMAGE_IMPORT_BY_NAME holds
//      a 2-byte hint -- a suggested index into the target DLL's export table
//      -- written from the import library on the build machine. It is
//      advisory: the loader falls back to a name lookup, so a stale hint
//      changes nothing a program can observe. It tracks the Windows SDK
//      version, not the source.
//
// Everything else is UNEXPLAINED, and one unexplained byte is enough to
// refuse. In particular .text, .data, .pdata and .reloc must match exactly:
// those are the code, the initialised data, the unwind tables and the
// relocations, and no source-independent process rewrites them.
//
// WHAT A PASS MEANS, AND WHAT IT DOES NOT
//
// A pass means: this source, with this toolchain and this command, produces
// this binary's code and data exactly. It does NOT establish that the signed
// copy was not tampered with after linking -- that is what the signature is
// for -- and it does NOT establish that the source is correct, only that it
// is the source. Both are separate questions and this tool answers neither.
//
// USAGE
//   node Compare-VeltrisBuild.mjs <release.exe> <rebuild.exe> [--json]
//
// EXIT
//   0  provenance established: every differing byte is explained
//   1  refused: at least one unexplained byte
//   2  the files could not be compared at all

import { readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';

// CYCLE-9: IMPORTABLE. This file used to run its argv check at top level and
// exit with a usage message, so importing it killed the importer -- which is
// why the test carried a second PE parser. On a tool whose entire job is to
// read PE structures, a test that reads them differently is testing something
// else. The guard below makes the exports usable and keeps the CLI identical.
const RUN_AS_CLI = import.meta.url === 'file:///' + process.argv[1]?.replace(/\\/g, '/');
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const paths = argv.filter((a) => !a.startsWith('--'));
if (RUN_AS_CLI && paths.length !== 2) {
  console.error('usage: node Compare-VeltrisBuild.mjs <release.exe> <rebuild.exe> [--json]');
  process.exit(2);
}

/** Parse the parts of a PE image this comparison needs. */
export function parsePe(buf) {
  if (buf.length < 0x40 || buf.toString('ascii', 0, 2) !== 'MZ') throw new Error('not a DOS/PE image');
  const e_lfanew = buf.readUInt32LE(0x3c);
  if (e_lfanew + 24 > buf.length) throw new Error('truncated PE header');
  if (buf.toString('ascii', e_lfanew, e_lfanew + 4) !== 'PE\0\0') throw new Error('no PE signature');
  const coff = e_lfanew + 4;
  const nSections = buf.readUInt16LE(coff + 2);
  const optSize = buf.readUInt16LE(coff + 16);
  const opt = coff + 20;
  const magic = buf.readUInt16LE(opt);
  const pe32plus = magic === 0x20b;
  // The data-directory array starts after the optional header's fixed part:
  // 112 bytes for PE32+, 96 for PE32.
  const dirBase = opt + (pe32plus ? 112 : 96);
  const nDirs = buf.readUInt32LE(opt + (pe32plus ? 108 : 92));
  const dirs = [];
  for (let i = 0; i < nDirs; i++) {
    dirs.push({ rva: buf.readUInt32LE(dirBase + i * 8), size: buf.readUInt32LE(dirBase + i * 8 + 4) });
  }
  const secTable = opt + optSize;
  const sections = [];
  for (let i = 0; i < nSections; i++) {
    const s = secTable + i * 40;
    sections.push({
      name: buf.toString('ascii', s, s + 8).replace(/\0+$/, ''),
      vsize: buf.readUInt32LE(s + 8),
      vaddr: buf.readUInt32LE(s + 12),
      rawSize: buf.readUInt32LE(s + 16),
      rawPtr: buf.readUInt32LE(s + 20),
      // CYCLE-9. This field was NOT read, and `isCodeSection` consults it --
      // so both of the layers that were meant to make a code byte
      // uncreditable were silently inert, and the forged-pointer exploit was
      // caught by the debug-directory validation alone. A guard that reads an
      // undefined field is not a guard, and it fails in the direction that
      // looks like success.
      characteristics: buf.readUInt32LE(s + 36),
      headerAt: s,
    });
  }
  return {
    e_lfanew, coff, opt, optSize, pe32plus, dirs, sections,
    timeStampAt: coff + 4,
    checkSumAt: opt + 64,
    rich: findRich(buf, e_lfanew),
    firstRawPtr: Math.min(...sections.map((s) => s.rawPtr).filter((p) => p > 0)),
  };
}

/**
 * Locate and decode the MSVC "Rich" header.
 *
 * It sits between the DOS stub and the PE signature and is written by link.exe,
 * not by the compiler front end. Each entry is a (product id, build number,
 * object count) triple XOR-encoded with a checksum, and it records WHICH
 * toolset linked the image -- the compiler and linker build numbers and how
 * many objects each contributed. It says nothing about the source.
 *
 * It matters to this comparison for two reasons. It is the one place a
 * toolset difference is recorded, so a release decision should see it rather
 * than have it folded into "explained". And it is VARIABLE LENGTH, so a
 * toolset with a different number of entries shifts `e_lfanew` and with it
 * every header offset -- which is why a naive byte comparison of the headers
 * reports hundreds of differences for what is really one fact.
 *
 * Returns null when there is none (a non-MSVC link, or one that stripped it).
 */
export function findRich(buf, e_lfanew) {
  const end = Math.min(e_lfanew, buf.length - 8);
  for (let i = 0x40; i + 8 <= end; i += 4) {
    if (buf.toString('ascii', i, i + 4) !== 'Rich') continue;
    const key = buf.readUInt32LE(i + 4);
    // Walk back in 4-byte steps looking for `DanS` xor key.
    for (let j = i - 4; j >= 0x40; j -= 4) {
      if ((buf.readUInt32LE(j) ^ key) === 0x536e6144 /* 'DanS' */) {
        const entries = [];
        // 'DanS' plus three XORed zero words, then the triples.
        for (let k = j + 16; k + 8 <= i; k += 8) {
          const idBuild = buf.readUInt32LE(k) ^ key;
          const count = buf.readUInt32LE(k + 4) ^ key;
          entries.push({ prodId: idBuild >>> 16, build: idBuild & 0xffff, count });
        }
        return { start: j, end: i + 8, key, entries };
      }
    }
  }
  return null;
}

/**
 * File offset of an RVA, or -1 when it is in no section.
 *
 * CYCLE-9: EXPORTED. A test that resolves an RVA with its own helper can
 * disagree with this one and then measure the wrong byte -- which happened:
 * a verification script written against field names this parse does not use
 * (`rva`/`virtSize` instead of `vaddr`/`vsize`) resolved every RVA to -1,
 * read a debug pointer out of the DOS header, and mutated a byte of .text it
 * had not meant to touch. It then reported a CONTROL failure that was its own.
 */
export function fileOffsetOf(pe, rva) {
  for (const s of pe.sections) {
    if (rva >= s.vaddr && rva < s.vaddr + Math.max(s.vsize, s.rawSize)) {
      const delta = rva - s.vaddr;
      if (delta < s.rawSize) return s.rawPtr + delta;
      return -1; // inside the virtual tail, which has no file bytes
    }
  }
  return -1;
}

/**
 * Byte ranges that are explained, as [start, endExclusive, why].
 *
 * Built from the IMAGE itSELF, not from a list of magic offsets: the debug
 * directory says where the CodeView record is, and the import directory says
 * where every hint is. A hard-coded offset would be right for one binary and
 * silently wrong for the next.
 */
/**
 * Whether a section bears executable code.
 *
 * CYCLE-9. IMAGE_SCN_CNT_CODE is 0x20 and IMAGE_SCN_MEM_EXECUTE is
 * 0x20000000. Either one is enough: a section the loader will execute is a
 * section no link-time metadata belongs in, whatever it is called. The NAME is
 * deliberately not used -- ".text" is a convention and an attacker picks the
 * names.
 */
export function isCodeSection(s) {
  return !!s && ((s.characteristics & 0x20) !== 0 || (s.characteristics & 0x20000000) !== 0);
}

/** The section a FILE OFFSET falls in, or null. */
export function sectionOfOffset(pe, off) {
  if (off < 0) return null;
  for (const s of pe.sections) {
    if (s.rawPtr > 0 && off >= s.rawPtr && off < s.rawPtr + s.rawSize) return s;
  }
  return null;
}

/**
 * Explained ranges, and the PROBLEMS found while deriving them.
 *
 * CYCLE-9: this used to return ranges only, so a malformed or redirected
 * structure could be skipped in silence. It now returns both, and a problem
 * is a refusal.
 */
export function explainedRanges(buf, pe, problems = []) {
  const out = [];
  const add = (start, len, why) => {
    if (start >= 0 && len > 0 && start + len <= buf.length) out.push([start, start + len, why]);
  };

  // (1) the two stamped header fields
  add(pe.timeStampAt, 4, 'PE TimeDateStamp');
  add(pe.checkSumAt, 4, 'PE CheckSum');

  // (1b) the MSVC Rich header, and the `e_lfanew` that its length determines.
  // Reported as its own cause, never silently absorbed: it is the record of
  // WHICH toolset linked the image.
  if (pe.rich) add(pe.rich.start, pe.rich.end - pe.rich.start, 'MSVC Rich header (toolset identity)');
  add(0x3c, 4, 'e_lfanew (follows the Rich header length)');

  // (2) the debug directory entry and the CodeView record it points at.
  // Data directory index 6 is IMAGE_DIRECTORY_ENTRY_DEBUG.
  //
  // CYCLE-9 L3 AND L4. EVERY FIELD HERE COMES FROM THE IMAGE UNDER TEST, and
  // the previous version believed all of them. A single 32-bit write to
  // `pointerToRawData` made twenty bytes of executable code "explained" and
  // the tool passed a pair whose code differed. The forged pointer sat inside
  // the debug-directory range the tool already explained, so writing it cost
  // nothing.
  //
  // Every rejection below is PUSHED AS A PROBLEM, not dropped. A malformed or
  // redirected pointer is a finding about the image, and an image that
  // carries one must be refused rather than quietly compared well.
  const dbg = pe.dirs[6];
  if (dbg && dbg.rva && dbg.size) {
    const dbgAt = fileOffsetOf(pe, dbg.rva);
    const dbgSec = sectionOfOffset(pe, dbgAt);
    if (dbgAt < 0) {
      problems.push('the debug directory RVA 0x' + dbg.rva.toString(16) + ' resolves to no section');
    } else if (dbg.size % 28 !== 0 || dbg.size === 0) {
      problems.push('the debug directory size ' + dbg.size + ' is not a non-zero multiple of 28');
    } else if (!dbgSec) {
      problems.push('the debug directory does not lie within a section');
    } else if (isCodeSection(dbgSec)) {
      problems.push('the debug directory lies inside the code section ' + dbgSec.name);
    } else if (dbgAt + dbg.size > dbgSec.rawPtr + dbgSec.rawSize) {
      problems.push('the debug directory runs past the end of ' + dbgSec.name);
    } else {
      add(dbgAt, dbg.size, 'debug directory entry');
      for (let off = 0; off + 28 <= dbg.size; off += 28) {
        const e = dbgAt + off;
        const type = buf.readUInt32LE(e + 12);
        const sizeOfData = buf.readUInt32LE(e + 16);
        const pointerToRawData = buf.readUInt32LE(e + 24);
        if (type !== 2 /* IMAGE_DEBUG_TYPE_CODEVIEW */) continue;
        if (pointerToRawData === 0) continue;
        const cvSec = sectionOfOffset(pe, pointerToRawData);
        if (!cvSec) {
          problems.push('a CodeView pointerToRawData 0x' + pointerToRawData.toString(16) + ' lies in no section');
          continue;
        }
        if (isCodeSection(cvSec)) {
          // THE EXPLOIT, NAMED. This is the forged-pointer case.
          problems.push(
            'a CodeView pointerToRawData 0x' + pointerToRawData.toString(16) +
              ' points INTO THE CODE SECTION ' + cvSec.name +
              ' -- debug metadata does not live in executable code, and a pointer that says it does is forged'
          );
          continue;
        }
        if (sizeOfData < 24) {
          problems.push('a CodeView record claims sizeOfData ' + sizeOfData + ', too small for RSDS + GUID + age');
          continue;
        }
        if (pointerToRawData + sizeOfData > cvSec.rawPtr + cvSec.rawSize) {
          problems.push('a CodeView record of ' + sizeOfData + ' bytes runs past the end of ' + cvSec.name);
          continue;
        }
        if (buf.toString('ascii', pointerToRawData, pointerToRawData + 4) !== 'RSDS') {
          problems.push(
            'a CodeView record at 0x' + pointerToRawData.toString(16) +
              ' does not begin with the RSDS signature'
          );
          continue;
        }
        // Only now is it a CodeView record. The GUID and the age vary per
        // link; the PDB path does not, and is deliberately NOT covered -- a
        // different PDB name means a different build command.
        add(pointerToRawData + 4, 20, 'CodeView RSDS GUID and age');
      }
    }
  }

  // (3) import hints. Data directory index 1 is IMAGE_DIRECTORY_ENTRY_IMPORT.
  const imp = pe.dirs[1];
  if (imp && imp.rva && imp.size) {
    const impAt = fileOffsetOf(pe, imp.rva);
    if (impAt >= 0) {
      // IMAGE_IMPORT_DESCRIPTOR is 20 bytes; a zeroed one ends the array.
      for (let off = 0; off + 20 <= imp.size + 20; off += 20) {
        const d = impAt + off;
        if (d + 20 > buf.length) break;
        const originalFirstThunk = buf.readUInt32LE(d + 0);
        const nameRva = buf.readUInt32LE(d + 12);
        const firstThunk = buf.readUInt32LE(d + 16);
        if (originalFirstThunk === 0 && nameRva === 0 && firstThunk === 0) break;
        const thunkRva = originalFirstThunk || firstThunk;
        const thunkAt = fileOffsetOf(pe, thunkRva);
        if (thunkAt < 0) continue;
        const step = pe.pe32plus ? 8 : 4;
        for (let t = thunkAt; t + step <= buf.length; t += step) {
          const lo = buf.readUInt32LE(t);
          const hi = pe.pe32plus ? buf.readUInt32LE(t + 4) : 0;
          if (lo === 0 && hi === 0) break;
          // The top bit set means import-by-ordinal: no name, no hint.
          const byOrdinal = pe.pe32plus ? (hi & 0x80000000) !== 0 : (lo & 0x80000000) !== 0;
          if (byOrdinal) continue;
          const ibnAt = fileOffsetOf(pe, lo);
          if (ibnAt < 0) continue;
          add(ibnAt, 2, 'import hint');
        }
      }
    }
  }
  return { ranges: out, problems };
}

function sha256(buf) {
  return createHash('sha256').update(buf).digest('hex');
}

// ---------------------------------------------------------------- comparison
//
// CYCLE-9: THE CLI BODY, and only the CLI body.
//
// Everything above is exports and pure helpers, so a test can import
// `parsePe`, `isCodeSection`, `sectionOfOffset` and `explainedRanges` and
// read PE structures THE SAME WAY THIS TOOL DOES. Before this, importing
// the module ran the comparison and exited, which is why the test carried a
// second PE parser -- and on a tool whose whole job is reading PE
// structures, a test that reads them differently is testing something else.
if (RUN_AS_CLI) {

let A, B;
try {
  A = readFileSync(paths[0]);
  B = readFileSync(paths[1]);
} catch (e) {
  console.error('could not read: ' + e.message);
  process.exit(2);
}

let pa, pb;
try {
  pa = parsePe(A);
  pb = parsePe(B);
} catch (e) {
  console.error('not a comparable PE image: ' + e.message);
  process.exit(2);
}

const report = {
  release: { path: paths[0], size: A.length, sha256: sha256(A) },
  rebuild: { path: paths[1], size: B.length, sha256: sha256(B) },
  sameSize: A.length === B.length,
  identical: A.length === B.length && A.equals(B),
  sections: [],
  explained: {},
  unexplained: [],
  unexplainedBytes: 0,
  // CYCLE-9: always present, never absent-means-zero. A reader of this JSON
  // should not have to know that a missing field means none were found.
  metadataProblems: 0,
  codeBytesUncovered: 0,
  verdict: 'REFUSED',
};

// A size difference is itself unexplained: none of the three causes changes
// the length of anything.
if (!report.sameSize) {
  report.unexplained.push({
    where: 'file size',
    detail: A.length + ' vs ' + B.length +
      ' -- no link-time cause changes the image size, so the inputs differ',
  });
  report.unexplainedBytes += Math.abs(A.length - B.length);
}

// Explained ranges are taken from BOTH images and unioned: a range that
// exists in one and not the other is still a place a link-time value lives.
//
// CYCLE-9 L2. The derivation now also reports PROBLEMS -- a malformed debug
// directory, a CodeView pointer into code, a record with no RSDS signature --
// and every one of them is a REFUSAL rather than a silently skipped range.
// Dropping a forged range would fix the verdict and hide the forgery, and the
// forgery is the interesting part.
const problemsA = [];
const problemsB = [];
const ra = explainedRanges(A, pa, problemsA);
const rb = explainedRanges(B, pb, problemsB);
const ranges = [...ra.ranges, ...rb.ranges];
for (const [label, list] of [['release', problemsA], ['rebuild', problemsB]]) {
  for (const detail of list) {
    report.unexplained.push({ where: label + ' metadata', detail });
    report.unexplainedBytes++;
    report.metadataProblems = (report.metadataProblems ?? 0) + 1;
  }
}

// CYCLE-9 L2 (second half). A range that touches a code-bearing section is
// refused even if the structure that produced it looked well formed. The two
// checks are not the same: L3 asks "is this metadata honest?" and this asks
// "could this range excuse a code byte?" -- and only the second is a question
// about the OUTCOME.
const codeRanges = [];
for (const [st, en, w] of ranges) {
  for (const sec of [...pa.sections, ...pb.sections]) {
    if (!isCodeSection(sec) || sec.rawPtr <= 0) continue;
    const lo = Math.max(st, sec.rawPtr);
    const hi = Math.min(en, sec.rawPtr + sec.rawSize);
    if (lo < hi) {
      codeRanges.push({ why: w, section: sec.name, from: lo, to: hi });
    }
  }
}
for (const c of codeRanges) {
  report.unexplained.push({
    where: 'explained range inside code',
    detail: '"' + c.why + '" covers 0x' + c.from.toString(16) + '..0x' + c.to.toString(16) +
      ' inside the code section ' + c.section + ' -- no link-time cause writes executable code',
  });
  report.unexplainedBytes++;
  report.metadataProblems = (report.metadataProblems ?? 0) + 1;
}

const covered = new Uint8Array(Math.max(A.length, B.length));
const why = new Map();
for (const [st, en, w] of ranges) {
  for (let i = st; i < en && i < covered.length; i++) {
    covered[i] = 1;
    if (!why.has(i)) why.set(i, w);
  }
}

// CYCLE-9 L1. THE LAYER THAT DOES NOT DEPEND ON MY BEING RIGHT ABOUT PE.
//
// Every byte of every executable section is struck OUT of the covered bitmap,
// unconditionally and after it has been built. So however wrong the range
// logic is -- a structure I failed to validate, a field I misread, a format
// quirk I have never seen -- a differing byte in code cannot be credited to
// anything. The file's own comment has always claimed ".text must match
// exactly"; this is the line that makes it true.
let codeBytesUncovered = 0;
for (const sec of [...pa.sections, ...pb.sections]) {
  if (!isCodeSection(sec) || sec.rawPtr <= 0) continue;
  const end = Math.min(sec.rawPtr + sec.rawSize, covered.length);
  for (let i = sec.rawPtr; i < end; i++) {
    if (covered[i]) {
      covered[i] = 0;
      why.delete(i);
      codeBytesUncovered++;
    }
  }
}
report.codeBytesUncovered = codeBytesUncovered;
report.executableSections = [...new Set(
  [...pa.sections, ...pb.sections].filter(isCodeSection).map((x) => x.name)
)];

// Section-by-section, because a difference in .text means something quite
// different from a difference in .rdata and the report must not blur them.
const names = [...new Set([...pa.sections.map((s) => s.name), ...pb.sections.map((s) => s.name)])];
const limit = Math.min(A.length, B.length);
const tally = {};
for (const nm of names) {
  const sa = pa.sections.find((s) => s.name === nm);
  const sb = pb.sections.find((s) => s.name === nm);
  const row = { name: nm, aRawSize: sa?.rawSize ?? null, bRawSize: sb?.rawSize ?? null, differing: 0, unexplained: 0 };
  if (!sa || !sb) {
    row.note = 'present in only one image';
    report.unexplained.push({ where: nm, detail: 'section present in only one image' });
    report.unexplainedBytes += (sa?.rawSize ?? sb?.rawSize ?? 0);
  } else if (sa.rawSize !== sb.rawSize || sa.rawPtr !== sb.rawPtr) {
    row.note = 'size or placement differs';
    report.unexplained.push({
      where: nm,
      detail: 'raw size ' + sa.rawSize + ' vs ' + sb.rawSize + ', at 0x' +
        sa.rawPtr.toString(16) + ' vs 0x' + sb.rawPtr.toString(16),
    });
    report.unexplainedBytes += Math.abs(sa.rawSize - sb.rawSize) || 1;
  } else {
    for (let i = 0; i < sa.rawSize; i++) {
      const ia = sa.rawPtr + i, ib = sb.rawPtr + i;
      if (ia >= limit || ib >= limit) break;
      if (A[ia] !== B[ib]) {
        row.differing++;
        if (covered[ia]) {
          const w = why.get(ia) ?? 'explained';
          tally[w] = (tally[w] ?? 0) + 1;
        } else {
          row.unexplained++;
          report.unexplainedBytes++;
          if (report.unexplained.length < 40) {
            report.unexplained.push({
              where: nm + ' +0x' + i.toString(16),
              detail: '0x' + A[ia].toString(16).padStart(2, '0') + ' vs 0x' + B[ib].toString(16).padStart(2, '0'),
            });
          }
        }
      }
    }
  }
  report.sections.push(row);
}

// The headers.
//
// Compared in three pieces rather than as one block, because the Rich header
// is VARIABLE LENGTH: when it differs in length, `e_lfanew` moves and every
// PE header byte after it sits at a different FILE offset while being the
// same FIELD. Comparing those at equal file offsets reports hundreds of
// differences for one fact, which is exactly the mistake this tool exists to
// stop. So: the DOS header and stub at absolute offsets, the Rich header as a
// unit, and the PE headers relative to each image's own `e_lfanew`.
{
  const bump = (name, offA, offB, i, rowObj) => {
    if (A[offA] === B[offB]) return;
    rowObj.differing++;
    if (covered[offA] || covered[offB]) {
      const w = why.get(offA) ?? why.get(offB) ?? 'explained';
      tally[w] = (tally[w] ?? 0) + 1;
      return;
    }
    rowObj.unexplained++;
    report.unexplainedBytes++;
    if (report.unexplained.length < 40) {
      report.unexplained.push({
        where: name + ' +0x' + i.toString(16),
        detail: '0x' + A[offA].toString(16).padStart(2, '0') + ' vs 0x' + B[offB].toString(16).padStart(2, '0'),
      });
    }
  };

  // (a) the DOS header and stub, up to the Rich header (or to e_lfanew).
  const dosEndA = pa.rich ? pa.rich.start : pa.e_lfanew;
  const dosEndB = pb.rich ? pb.rich.start : pb.e_lfanew;
  const dosRow = { name: '(dos+stub)', aRawSize: dosEndA, bRawSize: dosEndB, differing: 0, unexplained: 0 };
  if (dosEndA !== dosEndB) {
    dosRow.note = 'stub length differs';
    report.unexplained.push({ where: 'dos stub', detail: dosEndA + ' vs ' + dosEndB + ' bytes' });
    report.unexplainedBytes += Math.abs(dosEndA - dosEndB);
  } else {
    for (let i = 0; i < dosEndA; i++) bump('dos', i, i, i, dosRow);
  }
  report.sections.unshift(dosRow);

  // (b) the Rich header, as one unit, with the toolset decoded.
  const richRow = {
    name: '(rich)',
    aRawSize: pa.rich ? pa.rich.end - pa.rich.start : 0,
    bRawSize: pb.rich ? pb.rich.end - pb.rich.start : 0,
    differing: 0,
    unexplained: 0,
  };
  const fmt = (r) => (r ? r.entries.map((e) => e.prodId + '.' + e.build + 'x' + e.count).join(' ') : '(none)');
  report.toolset = { release: fmt(pa.rich), rebuild: fmt(pb.rich) };
  report.toolsetDiffers = report.toolset.release !== report.toolset.rebuild;
  // Counted, not assumed: compare the two Rich regions relative to their own
  // starts, so the row says how many bytes really differ rather than
  // attributing the whole block to the toolset.
  if (pa.rich && pb.rich && richRow.aRawSize === richRow.bRawSize) {
    for (let i = 0; i < richRow.aRawSize; i++) {
      if (A[pa.rich.start + i] !== B[pb.rich.start + i]) richRow.differing++;
    }
    if (richRow.differing > 0) {
      tally['MSVC Rich header (toolset identity)'] =
        (tally['MSVC Rich header (toolset identity)'] ?? 0) + richRow.differing;
    }
  } else if (richRow.aRawSize !== richRow.bRawSize) {
    richRow.note = 'Rich header length differs, so the toolsets differ in shape';
    richRow.differing = Math.max(richRow.aRawSize, richRow.bRawSize);
    tally['MSVC Rich header (toolset identity)'] =
      (tally['MSVC Rich header (toolset identity)'] ?? 0) + richRow.differing;
  }
  if (report.toolsetDiffers && !richRow.note) richRow.note = 'the linking toolset differs';
  report.sections.splice(1, 0, richRow);

  // (c) the PE headers, each relative to its own e_lfanew.
  const peLenA = pa.firstRawPtr - pa.e_lfanew;
  const peLenB = pb.firstRawPtr - pb.e_lfanew;
  const peRow = { name: '(pe headers)', aRawSize: peLenA, bRawSize: peLenB, differing: 0, unexplained: 0 };
  //
  // The two regions can be different LENGTHS without a single PE structure
  // differing: the headers are followed by zero padding out to the file
  // alignment, and a shorter Rich header leaves more of it. So the overlap is
  // compared field for field, and the tail of the longer one must be ALL
  // ZEROS -- asserted, not assumed, because padding that is not zero is not
  // padding.
  const overlap = Math.min(peLenA, peLenB);
  for (let i = 0; i < overlap; i++) bump('pe', pa.e_lfanew + i, pb.e_lfanew + i, i, peRow);
  const [longBuf, longStart, longLen] = peLenA >= peLenB
    ? [A, pa.e_lfanew, peLenA] : [B, pb.e_lfanew, peLenB];
  let nonZeroTail = 0;
  for (let i = overlap; i < longLen; i++) {
    if (longBuf[longStart + i] !== 0) nonZeroTail++;
  }
  if (peLenA !== peLenB) {
    if (nonZeroTail === 0) {
      peRow.note = 'lengths differ by ' + Math.abs(peLenA - peLenB) + ' bytes of verified zero padding';
      tally['header zero padding (after the section table)'] =
        (tally['header zero padding (after the section table)'] ?? 0) + Math.abs(peLenA - peLenB);
    } else {
      peRow.note = 'the longer header region has ' + nonZeroTail + ' NON-ZERO bytes past the overlap';
      peRow.unexplained += nonZeroTail;
      report.unexplained.push({
        where: 'pe headers tail',
        detail: nonZeroTail + ' non-zero bytes where only padding was expected',
      });
      report.unexplainedBytes += nonZeroTail;
    }
  }
  report.sections.splice(2, 0, peRow);
}
report.explained = tally;
report.verdict = report.unexplainedBytes === 0 ? 'PROVENANCE ESTABLISHED' : 'REFUSED';

if (asJson) {
  console.log(JSON.stringify(report, null, 2));
  process.exit(report.unexplainedBytes === 0 ? 0 : 1);
}

const pad = (s, n) => String(s).padEnd(n);
console.log('VELTRIS -- BUILD PROVENANCE COMPARISON');
console.log('======================================');
console.log('');
console.log('  release  ' + report.release.path);
console.log('           ' + report.release.sha256 + '  ' + report.release.size + ' bytes');
console.log('  rebuild  ' + report.rebuild.path);
console.log('           ' + report.rebuild.sha256 + '  ' + report.rebuild.size + ' bytes');
console.log('');
console.log('  ' + pad('region', 14) + pad('A size', 11) + pad('B size', 11) + pad('differing', 11) + 'unexplained');
for (const r of report.sections) {
  console.log('  ' + pad(r.name, 14) + pad(r.aRawSize ?? '-', 11) + pad(r.bRawSize ?? '-', 11) +
    pad(r.differing, 11) + r.unexplained + (r.note ? '   ' + r.note : ''));
}
console.log('');
console.log('  LINKING TOOLSET, from the MSVC Rich header (product.build x objects):');
console.log('    release  ' + report.toolset.release);
console.log('    rebuild  ' + report.toolset.rebuild);
console.log('    ' + (report.toolsetDiffers
  ? 'THESE DIFFER. The code sections may still match exactly, and below says'
  : 'These match.'));
if (report.toolsetDiffers) {
  console.log('    whether they do. A toolset difference is a fact for the release');
  console.log('    decision, not a defect: it records which linker ran, not what it read.');
}
console.log('');
console.log('  EXPLAINED differences, by cause:');
const causes = Object.keys(tally).sort();
if (causes.length === 0) console.log('    (none)');
for (const c of causes) console.log('    ' + pad(tally[c] + ' bytes', 14) + c);
console.log('');
if (report.unexplainedBytes === 0) {
  console.log('  UNEXPLAINED differences: none.');
  console.log('');
  console.log('  VERDICT: PROVENANCE ESTABLISHED');
  console.log('');
  console.log('  Every byte that differs is a link-time artefact with no dependence on');
  console.log('  the source: the stamped header fields, the per-link CodeView GUID, and');
  console.log('  the advisory import hints. The code, the initialised data, the unwind');
  console.log('  tables and the relocations are identical.');
  console.log('');
  console.log('  This does NOT say the signed copy is untampered -- that is what the');
  console.log('  signature is for -- nor that the source is correct, only that it is');
  console.log('  the source.');
} else {
  console.log('  UNEXPLAINED differences: ' + report.unexplainedBytes + ' bytes.');
  for (const u of report.unexplained) console.log('    ' + pad(u.where, 24) + u.detail);
  console.log('');
  console.log('  VERDICT: REFUSED -- this rebuild does not account for the release binary.');
}
process.exit(report.unexplainedBytes === 0 ? 0 : 1);

}
