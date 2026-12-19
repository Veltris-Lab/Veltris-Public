# Veltris Brand Guidelines

**Status: Official (Branding Phase 1).** This document defines the official
Veltris visual identity. The logo here is canonical until explicitly replaced.

> **Asset provenance.** The raster/vector assets in `assets/branding/logo/` are a
> faithful **vector reconstruction** of the supplied reference logo, preserving
> its proportions, colors, circle thickness, "V" geometry, and three diagonal
> stripes. If a pixel-exact master raster is available, drop it in as
> `veltris-logo.png` (and re-export the sizes) to supersede the reconstruction —
> the geometry and palette here are the reference of record until then. All PNGs
> are generated deterministically by `assets/branding/logo/render-logo.mjs`
> (`node render-logo.mjs`), which shares its geometry with `veltris-logo.svg`.

---

## 1. The logo

The Veltris mark is a **metallic gold circle** enclosing a **bold "V"** with
**three diagonal stripes**, on an **Ink Black** field.

![Veltris logo](../../assets/branding/logo/veltris-logo-512.png)

Elements — all mandatory, none optional:

- the thin **gold circle ring**;
- the bold **"V"** (thick left arm, tapered right arm, single bottom point);
- the **three diagonal stripes** ascending to the upper right;
- **metallic gold on black** as the default appearance.

---

## 2. Official brand colors

Sampled from the logo. These are the brand colors of record.

| Token | Hex | RGB | Use |
|---|---|---|---|
| **Veltris Gold** | `#C4A15C` | `196, 161, 92` | The emblem — primary brand color |
| Gold Highlight | `#D8BC7E` | `216, 188, 126` | Top of the metallic gradient / highlights |
| Gold Shadow | `#9C7C3C` | `156, 124, 60` | Lower gradient / engraving depth |
| **Ink Black** | `#0A0A0A` | `10, 10, 10` | Canonical background |
| Off-White | `#F5F3EE` | `245, 243, 238` | Light-surface background (when required) |

The emblem uses a gentle vertical gold gradient (Gold Highlight → Veltris Gold)
for the metallic feel; a flat `#C4A15C` is acceptable where gradients are not
practical (very small sizes, single-color print).

---

## 3. Logo files

All in `assets/branding/logo/`:

| File | Contents |
|---|---|
| `veltris-logo.svg` | Master vector (canonical, Ink Black background) |
| `veltris-logo.png` | Canonical: gold emblem on Ink Black, 1024×1024 |
| `veltris-logo-dark.png` | Gold emblem on **transparent** — for dark surfaces |
| `veltris-logo-light.png` | Gold emblem on a filled **black disc** (transparent outside) — a self-contained badge for light surfaces |
| `veltris-logo-transparent.png` | Gold emblem only, transparent background |
| `veltris-logo-1024/512/256/128/64/32.png` | Canonical gold-on-black at each size |

---

## 4. Clear space

Maintain clear space around the logo equal to **the radius of the inner "V"
counter** — as a simple rule, at least **10% of the logo's width** on every
side. Keep this margin free of text, other marks, and busy imagery.

```
+--------------------------+
|         ↑ ≥10%           |
|   +------------------+   |
|   |                  |   |
| →|      (logo)       |← |   (≥10% each side)
|   |                  |   |
|   +------------------+   |
|         ↓ ≥10%           |
+--------------------------+
```

---

## 5. Minimum size

- **Digital:** no smaller than **32×32 px** (`veltris-logo-32.png`). Below this
  the ring and stripes lose definition.
- **Print:** no smaller than **10 mm** wide.
- Favicons/app icons at 16 px should use a simplified single-color rendering if
  ever required; do not shrink the full mark below 32 px.

---

## 6. Backgrounds

**Dark backgrounds (preferred).** Use the gold emblem directly:
`veltris-logo-dark.png` (transparent) or `veltris-logo.png` (Ink Black tile).
The brand's preferred appearance is **gold on black**.

**Light backgrounds.** Use `veltris-logo-light.png` — the gold emblem sits on a
filled black disc, preserving the required gold-on-black contrast as a badge. Do
**not** place the bare gold emblem directly on white or pale surfaces (gold on
white lacks contrast).

**Photographic / busy backgrounds.** Place the black-disc badge
(`veltris-logo-light.png`) or the Ink Black tile so the mark keeps a solid,
uncluttered field.

---

## 7. Usage rules — do NOT

- **Do not stretch or distort.** Scale proportionally only (lock aspect ratio).
- **Do not rotate** or skew the mark.
- **Do not recolor.** The emblem is Veltris Gold; the field is Ink Black. No
  other emblem colors, gradients, or palettes.
- **Do not add effects** — no drop shadows, glows, bevels, outlines, or
  textures beyond the built-in metallic gradient.
- **Do not crop** the mark or clip the circle, "V", or any stripe.
- **Do not rearrange** — do not remove or add stripes, alter the "V" geometry,
  change the ring thickness, or reposition elements.
- **Do not place** the bare gold emblem on low-contrast backgrounds.
- **Do not re-typeset or redraw** the mark; use the provided files.

---

## 8. Application references (not wired into any UI yet)

These are references for future adoption. **No UI, code, or product surface is
changed in this phase.**

| Surface | Recommended asset | Notes |
|---|---|---|
| Wallet (desktop/mobile) | `veltris-logo-256.png` / `-dark` | App header, splash |
| Explorer | `veltris-logo-256.png` | Site header on dark theme |
| Launcher | `veltris-logo-512.png` | Start/splash screen |
| Website | `veltris-logo.svg` | Scalable; hero on Ink Black |
| Documentation | `veltris-logo-128.png` | Doc header / README |
| GitHub repository | `veltris-logo-256.png` / social preview | Repo avatar, social card |
| Mobile app icon | `veltris-logo-1024.png` | Store icon source (gold-on-black) |
| Desktop app icon | `veltris-logo-256/128/64/32.png` | Multi-resolution icon set |
| Favicon | `veltris-logo-64/32.png` | 32 px minimum |

Adoption into any of these surfaces is a later, separate phase.

---

## 9. Coin branding

| Field | Value |
|---|---|
| **Official name** | **Veltris** |
| **Ticker** | **VLTR** |
| **Logo** | The official mark in `assets/branding/logo/` |
| **Preferred appearance** | Black background with a metallic gold emblem |

Always write the name as **Veltris** (not "veltris" or "VELTRIS" except where a
surrounding style demands casing) and the ticker as **VLTR** in uppercase.

---

## 10. Reconstruction geometry (reference)

For reproducibility, the mark is defined in normalized coordinates (0–1, origin
top-left) in `render-logo.mjs` and mirrored in `veltris-logo.svg`:

- **Circle:** center `(0.5, 0.5)`, centreline radius `0.320`, stroke width
  `0.017` (thin ring).
- **"V":** polygon
  `(0.300,0.350) (0.430,0.350) (0.512,0.620) (0.585,0.350) (0.650,0.350) (0.545,0.800)`.
- **Stripe 2:** `(0.675,0.350) (0.725,0.350) (0.6515,0.665) (0.6015,0.665)`.
- **Stripe 3:** `(0.740,0.350) (0.778,0.350) (0.7197,0.600) (0.6817,0.600)`.

Changing any of these values changes the mark and is not permitted without a new
branding revision.
