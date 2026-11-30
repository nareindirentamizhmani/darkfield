# DarkField brand assets

The mark is a star with diffraction spikes inside a tapering spiral-arm "sight" ring. The long spike exits through the ring's gap. It reads as "a star in your sights": a galaxy arm, an aperture and a reticle in one shape.

## Files

| File | Use |
|---|---|
| `logo-mark.svg` | Full-colour mark, transparent. **Dark backgrounds only** (the star is near-white). |
| `logo-mono.svg` | Single-colour mark. Use on light backgrounds, for print and for favicons. To recolour, change the `fill` on the root `<g>`. |
| `logo-horizontal.svg` | Mark plus "DarkField" wordmark, dark backgrounds only. The text uses a system font stack (Avenir Next, Segoe UI, Helvetica Neue, Arial), so outline it before using it in print. |
| `icon-1024.png` | Master app icon. macOS template: 824 px rounded square (r 185) centred on a 1024 canvas. |
| `icon.icns` | macOS bundle icon (16 to 512 px, each with @2x). Uses the macOS template margins. |
| `icon.ico` | Windows icon, PNG-in-ICO, frames 16/24/32/48/64/128/256. Uses the tight tile (976/1024). |
| `icon-{16,32,48,64,128,256,512}.png` | Tight tile, for the eframe window or taskbar icon, Linux and the web. |
| `splash.png` / `splash-small.png` | 1600x900 (@2x) and 800x450 splash screens. |

The 16 and 32 px icons use a heavier version of the mark (thicker ring and tail, fatter spikes) so they stay legible. From 64 px up they use the standard geometry.

## Colour tokens

| Token | Hex | Source |
|---|---|---|
| Accent (copper) | `#C8553D` | `theme::ACCENT`; also the mono logo colour |
| Link / "Field" | `#E07A5F` | `theme::LINK` |
| Wordmark "Dark" | `#E4E6EA` | `theme::STRONG` |
| Tagline | `#A3A8B1` | `theme::TEXT2` |
| Window | `#0D0E11` | `theme::WINDOW` |
| Copper gradient | `#F08A5D` → `#B8472F` | brand only (ring in the full-colour mark) |
| Star white | `#FBEDE3` | brand only (warm white) |
| Icon tile | `#22262E` → `#0B0C0F` | brand only (vertical gradient) |

## Clear space and minimum size

- Clear space around the mark: at least 25% of the mark's width on every side. Around the horizontal logo, use the height of the mark's ring gap.
- Minimum size: 16 px for the mark (use the icon PNGs, which carry the heavy small-size geometry). The horizontal logo needs at least 24 px of height.
- Do not rotate, recolour the full-colour mark, add effects, put the full-colour mark on light backgrounds, or stretch it.

## Splash layout (800x450 units; double for splash.png)

- Mark: x 64 to 160, y 150 to 246.
- Wordmark: left edge x 180, set on y 160 to 236. Tagline: x 182, y about 242 to 262. Accent rule: x 182 to 222, y 274.
- **Version-line area, left clean:** x 91 to 391, y 384 to 408. Peak luminance there is 13/255, so text in `#8F95A0` (`theme::WEAK`), 12 to 13 px, left-aligned at x 182, baseline about y 400, matches the layout. The area from x 75 to 410, y 370 to 420 has no stars or nebula.
- The background is procedural (fixed seed): Gaussian-blurred noise clouds in H-alpha red with a faint OIII teal, a power-law star field with Gaussian PSFs, and four bright stars with diffraction spikes. No stock imagery.

## Licence

The brand assets use the same licence as the code, which is still to be set. The name and logo identify the official project: forks should use their own name and mark.

## Splash photograph
`splash.png` / `splash-small.png` use the Rosette Nebula (NGC 2237), © Narein (captured 13 Feb 2025, Redcat 51, ASI 533MM Pro, Ha/OIII).
All rights reserved by the photographer: the photo is not under the DarkField code licence. Forks must replace it.
Crop: a 16:9 window of the original (title block and the photographer's own watermark excluded), left side darkened
behind the logo; the credit "Rosette Nebula, NGC 2237 / © Narein" is set bottom-right. The app draws the version bottom-left.
The previous procedural splash is superseded.
