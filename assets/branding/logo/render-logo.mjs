// Veltris logo rasterizer — self-contained, no external dependencies.
//
// Renders the canonical Veltris mark (gold circle ring + bold "V" + three
// diagonal stripes) to PNGs at the brand sizes/variants using only Node's
// built-in `zlib`. This is a faithful VECTOR RECONSTRUCTION of the supplied
// reference logo: it preserves the proportions, colors, circle thickness, "V"
// geometry, and three diagonal stripes. The same geometry defines
// `veltris-logo.svg`. Regenerate all PNGs with:  node render-logo.mjs
//
// Colors are the official brand palette (see docs/branding/Brand-Guidelines.md).

import zlib from "node:zlib";
import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const OUT = dirname(fileURLToPath(import.meta.url));

// ---- brand palette --------------------------------------------------------
const GOLD = [0xc4, 0xa1, 0x5c]; // #C4A15C  Veltris Gold
const GOLD_HI = [0xd8, 0xbc, 0x7e]; // #D8BC7E  subtle top highlight
const INK = [0x0a, 0x0a, 0x0a]; // #0A0A0A  Ink Black

// ---- geometry (normalized 0..1, y down; shared with the SVG) --------------
const CENTER = [0.5, 0.5];
const RING_MID = 0.32; // ring centreline radius
const RING_HALF = 0.0085; // half the ring stroke width

// The "V": one filled polygon, flat tops, single bottom point, inner notch.
const V = [
  [0.3, 0.35], // top-left outer
  [0.43, 0.35], // top-left inner (thick left arm)
  [0.512, 0.62], // inner notch
  [0.585, 0.35], // right arm inner-top
  [0.65, 0.35], // right arm outer-top
  [0.545, 0.8], // bottom point
];
// Two further diagonal stripes, parallel to the V's right arm, progressively
// shorter and to the right — together with the right arm they read as the
// three-stripe motif.
const STRIPE2 = [
  [0.675, 0.35],
  [0.725, 0.35],
  [0.6515, 0.665],
  [0.6015, 0.665],
];
const STRIPE3 = [
  [0.74, 0.35],
  [0.778, 0.35],
  [0.7197, 0.6],
  [0.6817, 0.6],
];

function pointInPoly(x, y, poly) {
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const [xi, yi] = poly[i];
    const [xj, yj] = poly[j];
    const hit = yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi;
    if (hit) inside = !inside;
  }
  return inside;
}

// Is the normalized point part of the gold mark?
function isGold(nx, ny) {
  const dx = nx - CENTER[0];
  const dy = ny - CENTER[1];
  const d = Math.hypot(dx, dy);
  if (Math.abs(d - RING_MID) <= RING_HALF) return true;
  return pointInPoly(nx, ny, V) || pointInPoly(nx, ny, STRIPE2) || pointInPoly(nx, ny, STRIPE3);
}

// Inside the ring's outer edge (used by the disc-black badge variant).
function insideDisc(nx, ny) {
  return Math.hypot(nx - CENTER[0], ny - CENTER[1]) <= RING_MID + RING_HALF;
}

// A gentle vertical gold gradient for the metallic feel.
function goldAt(ny) {
  const t = Math.max(0, Math.min(1, (ny - 0.3) / 0.5));
  return [
    Math.round(GOLD_HI[0] + (GOLD[0] - GOLD_HI[0]) * t),
    Math.round(GOLD_HI[1] + (GOLD[1] - GOLD_HI[1]) * t),
    Math.round(GOLD_HI[2] + (GOLD[2] - GOLD_HI[2]) * t),
  ];
}

// Render one variant to an RGBA buffer of side `size` with supersampling `ss`.
// mode: "square-black" | "transparent" | "disc-black"
function render(size, mode, ss) {
  const M = size * ss;
  const rgba = Buffer.alloc(size * size * 4);
  for (let py = 0; py < size; py++) {
    for (let px = 0; px < size; px++) {
      let r = 0,
        g = 0,
        b = 0,
        a = 0;
      for (let sy = 0; sy < ss; sy++) {
        for (let sx = 0; sx < ss; sx++) {
          const nx = (px * ss + sx + 0.5) / M;
          const ny = (py * ss + sy + 0.5) / M;
          let sr, sg, sb, sa;
          if (isGold(nx, ny)) {
            const c = goldAt(ny);
            [sr, sg, sb, sa] = [c[0], c[1], c[2], 255];
          } else if (mode === "square-black") {
            [sr, sg, sb, sa] = [INK[0], INK[1], INK[2], 255];
          } else if (mode === "disc-black" && insideDisc(nx, ny)) {
            [sr, sg, sb, sa] = [INK[0], INK[1], INK[2], 255];
          } else {
            [sr, sg, sb, sa] = [0, 0, 0, 0];
          }
          r += sr * sa;
          g += sg * sa;
          b += sb * sa;
          a += sa;
        }
      }
      const n = ss * ss;
      const alpha = a / n;
      const off = (py * size + px) * 4;
      if (alpha > 0) {
        rgba[off] = Math.round(r / a);
        rgba[off + 1] = Math.round(g / a);
        rgba[off + 2] = Math.round(b / a);
      }
      rgba[off + 3] = Math.round(alpha);
    }
  }
  return rgba;
}

// ---- minimal PNG encoder (RGBA, 8-bit) ------------------------------------
function crc32(buf) {
  let c = ~0 >>> 0;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1;
  }
  return (~c) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([len, typeBuf, data, crc]);
}
function encodePng(size, rgba) {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // colour type RGBA
  // rows with filter byte 0 prepended.
  const stride = size * 4;
  const raw = Buffer.alloc((stride + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (stride + 1)] = 0;
    rgba.copy(raw, y * (stride + 1) + 1, y * stride, y * stride + stride);
  }
  const idat = zlib.deflateSync(raw, { level: 9 });
  return Buffer.concat([sig, chunk("IHDR", ihdr), chunk("IDAT", idat), chunk("IEND", Buffer.alloc(0))]);
}

function write(name, size, mode) {
  const ss = size <= 256 ? 4 : size <= 512 ? 3 : 2;
  const rgba = render(size, mode, ss);
  writeFileSync(join(OUT, name), encodePng(size, rgba));
  console.log(`wrote ${name} (${size}x${size}, ${mode})`);
}

// Named variants.
write("veltris-logo.png", 1024, "square-black"); // canonical
write("veltris-logo-dark.png", 1024, "transparent"); // for dark surfaces
write("veltris-logo-light.png", 1024, "disc-black"); // badge for light surfaces
write("veltris-logo-transparent.png", 1024, "transparent");
// Size set (canonical gold-on-black square).
for (const s of [1024, 512, 256, 128, 64, 32]) {
  write(`veltris-logo-${s}.png`, s, "square-black");
}
console.log("done");
