# P03 — Narrowband and channel tools: LinearFit, palettes, NarrowbandNormalization, LRGBCombination, CorrectMagentaStars, ChannelExtraction

> ROADMAP items: #17 (LinearFit, palette PixelMath, NarrowbandNormalization), #35 (CorrectMagentaStars), #4 rest (LRGBCombination, ChannelExtraction) · Wave: 1 · Effort: M · Depends on: **pre-wave shared Touch W1-T** (§7; controller merges it once before wave 1) · Parallel-safe with: P01–P05 once W1-T is merged (Part A then creates new files only)

## 1. Goal and user value
Mono-camera users can now:
- match channel levels (LinearFit)
- build SHO, HOO and dynamic "Foraxx" palettes in one click
- balance a narrowband palette (NarrowbandNormalization-style)
- put a sharp luminance into RGB with chroma noise reduction (LRGBCombination)
- fix the magenta star halos SHO leaves (CorrectMagentaStars)
- pull channels or L*/a*/b* out of an image (ChannelExtraction)

Narrowband palettes appear in 10/30 videos, LinearFit in 7/30, and channel/LRGB combination in 11–12/30 (ROADMAP "Findings"). Steps:
- **Colour (4):** combine, palette, LinearFit, LRGB.
- **Finish (6):** magenta stars, and extraction (as a utility).

## 2. PixInsight reference (clean-room sources only)
| Tool | Local doc | Kind |
|---|---|---|
| LinearFit | **none** | process (installed, `research/installed-inventory.md`) |
| LRGBCombination | **none** | process |
| ChannelExtraction | `/Applications/PixInsight/doc/tools/ChannelExtraction/ChannelExtraction.html` | process |
| ChannelCombination | `/Applications/PixInsight/doc/tools/ChannelCombination/ChannelCombination.html` | process (done: `color::combine`) |
| CorrectMagentaStars | `/Applications/PixInsight/doc/scripts/CorrectMagentaStars/CorrectMagentaStars.html` | **script** (Script › Utilities) |
| NarrowbandNormalization | **none, and not installed.** It is a third-party *process* by Bill Blanshan and Mike Cranfield, distributed through their own repository and installed under Process › ColorCalibration (https://www.astroworldcreations.com/blog/new-pixinsight-process-narrowbandnormalization). It is absent from `research/installed-inventory.md` and `process-parameters.md`. | third-party process |
| NBRGBCombination | no doc (script installed) | out of scope |

Parameters from (enum-constant lines condensed; all property lines kept except `inheritAstrometricSolution`) `research/oracle/process-parameters.md`:
```
## LinearFit
referenceViewId = ""
rejectLow = 0
rejectHigh = 0.92
## LRGBCombination
channels = [[true,"",1],[true,"",1],[true,"",1],[true,"",1]]   (L, R, G, B: enabled, id, weight)
mL = 0.5                 (lightness transfer-function midtones)
mc = 0.5                 (saturation transfer-function midtones)
clipHighlights = true
noiseReduction = false
layersRemoved = 4
layersProtected = 2
## ChannelExtraction
colorSpace = 0           (RGB 0, CIEXYZ 1, CIELab 2, CIELch 3, HSV 4, HSI 5)
channels = [[true,""],[true,""],[true,""]]
sampleFormat = 0
```

**What the docs say (doc):**
- **ChannelExtraction:**
  - Spaces: RGB, CIE XYZ, L*a*b*, L*c*h*, HSV and HSI, in the image's RGB working space.
  - Output: one mono image per enabled channel, with id suffixes `_R _G _B / _X _Y _Z / _L _a _b / _L _c _h / _H _Sv _V / _H _Si _I`.
- **CorrectMagentaStars:**
  - Neutral target N: Average (R+B)/2 (default), Maximum max(R,B), or Minimum min(R,B).
  - G is raised toward N only where G < N.
  - Amount 0.8.
  - Effective strength a = Amount × m_auto × m_explicit (doc equation).
  - Preserve lightness restores CIE L*.
  - The automask is the green deficit *relative to the pixel intensity* (the mean of the three channels), through a smooth threshold, then a Gaussian blur. Very dark pixels get ≈ 0.
  - On a linear image the automask is computed on an auto-stretched copy; the correction itself is applied to the linear data.
  - "Autodetect linearity" correlates star FWHM with brightness.
- **NarrowbandNormalization:** no algorithm is published. The features (blog above, and https://remoteastrophotography.com/using-narrowbandnormalization-to-enhance-your-narrowband-images) are:
  - a palette choice (HOO, SHO, …)
  - OIII and SII boost
  - SCNR
  - black point
  - highlight recovery and reduction
  - brightness
  - a lightness mode
- **Dynamic palettes.** These are community PixelMath expressions, attributed to Andre B. on https://telescope.live/blog/dynamic-narrowband-combinations-pixelmath, with the approach credited to "thecoldestnights" (Ludo); "Foraxx" is the community name (https://www.cloudynights.com/forums/topic/973726-foraxx-palette/):
  - SHO: R = (O^~O)·S + ~(O^~O)·H; G = ((O·H)^~(O·H))·H + ~((O·H)^~(O·H))·O; B = O
  - HOO: R = H; G = the same blend as SHO's G; B = O
  - `~x` = 1 − x.

  **Design choice:** the dynamic weight that results is a formula DarkField already parses (`^` and `~` exist in `src/pixelmath.rs`), so the presets are expression strings.

**Algorithm hypotheses for the undocumented processes (verify by oracle):**
- **LinearFit H:**
  - For each channel, fit target ≈ a + b·reference by least squares over the pixels with rejectLow < v ≤ rejectHigh in **both** images. Then apply out = (target − a)/b, or the reverse direction (oracle).
  - For RGB on RGB the fit is per channel; for mono reference with an RGB target it is unknown.
  - The fit may be a robust or iterated LS (unknown).
- **LRGBCombination H:**
  1. The RGB image provides chrominance in CIE L*a*b* (or L*c*h*). L is the new lightness.
  2. Lightness transfer: L′ = MTF(mL, L). Saturation transfer: c′ = MTF(mc, c) on chroma.
  3. Channel weights scale R, G, B before the conversion.
  4. `clipHighlights` clips out-of-gamut values.
  5. `noiseReduction` removes the first `layersRemoved` wavelet layers from a* and b*, protecting the first `layersProtected` (MLT-like chroma smoothing).

  Whether mL = 0.5 is the identity, how c′ is applied, and the wavelet algorithm are all unknown.

**Unknowns (oracle):**
- U1: LinearFit fit direction and form (OLS, orthogonal, or iterated with rejection) and the role of rejectHigh.
- U2: LinearFit on RGB with a mono reference.
- U3: LRGB colour space and the mL/mc semantics.
- U4: The LRGB chroma noise-reduction transform (starlet [1,2,1]/4 or B3?) and the meaning of "protected" layers.
- U5: LRGB channel-weight semantics.
- U6: ChannelExtraction HSV/HSI. The ChannelCombination doc (`tools/ChannelCombination/images/HSV_HSI_Components.svg`, rendered and read) defines m = min(R,G,B), M = max, d = M − m, s = M + m; V = M; Sv = 0 if M = 0 else d/M; I = s/2; Si = 0 if s = 0, d/s if s ≤ 1, d/(2 − s) if s > 1. Hue is not given there. Assume the standard hexcone hue mapped linearly from [0°, 360°) to [0, 1) (doc: "angular hue components … mapped linearly … to [0,1["); the oracle confirms it.
- U7: CorrectMagentaStars smooth-threshold constants and blur σ. This is a **script**, so the oracle can only run it as a black box: run it through PJSR with `-r=` on synthetic images. **Never open its .js source** (RULES: no PixInsight-module source).
- NarrowbandNormalization: **no oracle possible.** It isn't installed, and installing third-party code to probe it is out of scope. Everything is a design choice.

## 3. Scope
**In:**
1. `linear_fit(target, reference, reject_lo, reject_hi) -> (Image, Vec<(f32, f32)>)`: per-channel (a, b), logged.
2. Palette presets as data: SHO, HOO, HSO, the Foraxx-dynamic SHO and HOO, and a "SHO with Ha luminance" variant. Each is `[&str; 3]` over operands named `Ha`, `OIII`, `SII`, run through `pixelmath::run`.
3. A one-call `narrowband_combine(ha, oiii, sii, Palette, align: bool)` that:
   - aligns the masters like `color::combine` (same star alignment and crop-to-coverage)
   - optionally LinearFits OIII and SII to Ha first (design choice, on by default for static palettes)
   - runs the preset
4. `nb_normalize(img, &NbNormParams)`: an DarkField design-choice palette balancer **inspired by** NarrowbandNormalization's controls:
   - per-channel background subtract to a common black point
   - OIII and SII boost as gains on each channel's signal above its background
   - optional SCNR through `edit::scnr`
   - highlight reduction as a soft-knee compression above a threshold
   - brightness as an MTF

   It is not a clone and doesn't claim to be (§10, decision 2).
5. `lrgb_combine(l, rgb, &LrgbParams)`: L*a*b* replacement of L*, with mL/mc transfer functions, channel weights, clip, and optional chroma noise reduction via `denoise::starlet` on a* and b* (remove the first k layers, protecting the first p).
6. `correct_magenta_stars(img, &CmsParams, explicit_mask: Option<&Image>) -> (Image, Option<Image /*automask*/>)`.
7. `extract_channels(img, ColorSpace) -> Vec<Image>`: RGB, XYZ, Lab, Lch, HSV, HSI.

**Out / deferred:**
- Byte-exact NarrowbandNormalization. There is no doc or oracle, and it is third-party.
- NBRGBCombination: niche.
- CorrectMagentaStars "autodetect linearity" via the FWHM–brightness correlation. Replaced by DarkField's own linear/stretched state (`self.stretched()`), which is more reliable here.
- Mono reference to an RGB target in LinearFit if U2 shows PixInsight rejects it.
- OSC dual-band channel extraction (Ha from R, OIII from G+B). Useful for Rosette-type OSC data with an L-eXtreme filter, but the user's Rosette is broadband. **Decision 3** asks whether to add it.

## 4. Design
**Module:** a new `src/narrowband.rs` (Part A).
```rust
/// Per-channel y = a + b·x fit of `target` to `reference` over pixels with lo < v ≤ hi in both. Returns fitted image + (a, b) per channel.
pub fn linear_fit(target: &Image, reference: &Image, reject_lo: f32 /*0*/, reject_hi: f32 /*0.92*/) -> Result<(Image, Vec<(f32, f32)>), String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Palette { Sho, Hoo, Hso, ForaxxSho, ForaxxHoo }
impl Palette { pub fn exprs(self) -> [&'static str; 3]; pub fn needs_sii(self) -> bool; pub fn name(self) -> &'static str; }
pub struct NbCombine { pub palette: Palette, pub linear_fit: bool /*true for static, false for Foraxx (expects stretched data)*/ }
pub fn narrowband_combine(ha: &Image, oiii: &Image, sii: Option<&Image>, p: &NbCombine) -> Result<(Image, Vec<String>), String>;

pub struct NbNormParams { pub oiii_boost: f32 /*1.0*/, pub sii_boost: f32 /*1.0*/, pub scnr: f32 /*0*/, pub highlight_reduction: f32 /*0*/, pub brightness: f32 /*0.5 = none*/ }
pub fn nb_normalize(img: &Image, palette: Palette, p: &NbNormParams) -> Result<Image, String>;

pub struct LrgbParams { pub weights: [f32; 4] /*L,R,G,B = 1*/, pub m_l: f32 /*0.5*/, pub m_c: f32 /*0.5*/, pub clip_highlights: bool /*true*/,
                        pub chroma_nr: Option<(usize /*removed 4*/, usize /*protected 2*/)> /*None*/ }
pub fn lrgb_combine(l: &Image, rgb: &Image, p: &LrgbParams) -> Result<Image, String>;

#[derive(Clone, Copy, Debug, PartialEq, Default)] pub enum Neutral { #[default] Average, Maximum, Minimum }
pub struct CmsParams { pub amount: f32 /*0.8*/, pub neutral: Neutral, pub preserve_lightness: bool /*true*/, pub automask: bool /*true*/, pub linear: bool }
pub fn correct_magenta_stars(img: &Image, p: &CmsParams, mask: Option<(&Image, bool /*invert*/)>) -> Result<(Image, Option<Image>), String>;

#[derive(Clone, Copy, Debug, PartialEq)] pub enum ColorSpace { Rgb, Xyz, Lab, Lch, Hsv, Hsi }
pub fn extract_channels(img: &Image, cs: ColorSpace) -> Result<Vec<(String /*suffix*/, Image)>, String>;
```

**Reuse; don't copy:**
- Star alignment: `color::align_to` (W1-T), the same code `combine` uses. Crop-to-coverage uses `geometry::auto_crop_bounds` once P02 lands; until then it is a local copy of `combine`'s edge-peel loop (`ponytail:` remove once P02 merges).
- L*a*b*: `color::rgb_to_lab` / `lab_to_rgb` (W1-T).
- SCNR: `edit::scnr`. Starlet: `denoise::starlet`. Gaussian blur: `mask::gaussian_blur`. MTF: `process::mtf`. Expressions: `pixelmath::run`.

**Algorithms:**
- **LinearFit** (design choice pending U1): per channel c, collect pairs (x = ref, y = target) with lo < x ≤ hi and lo < y ≤ hi, both finite.
  - Fit y = a + b·x by OLS in f64.
  - Output = (y − a)/b, so the target is expressed in the reference's scale. Clamp to [0,1] only if PixInsight does (oracle).
  - Errors: fewer than 16 pairs, b ≤ 0, or a size mismatch.
- **Palettes:**

  | Preset | R | G | B | Label |
  |---|---|---|---|---|
  | SHO | `SII` | `Ha` | `OIII` | doc/convention: CorrectMagentaStars doc gives the Hubble mapping |
  | HOO | `Ha` | `OIII` | `OIII` | the existing preset in `pixelmath.rs` tests |
  | HSO | `Ha` | `SII` | `OIII` | design choice |
  | ForaxxSho | `(OIII^~OIII)*SII + ~(OIII^~OIII)*Ha` | `((OIII*Ha)^~(OIII*Ha))*Ha + ~((OIII*Ha)^~(OIII*Ha))*OIII` | `OIII` | community, design choice |
  | ForaxxHoo | `Ha` | as ForaxxSho G | `OIII` | community, design choice |

  The Foraxx presets assume **stretched** [0,1] inputs (the weights x^(1−x) are only meaningful there, per the source). The GUI auto-stretches each channel with linked `auto_stretch_to(0.25)` before the expression and says so in the log (design choice).
- **nb_normalize** (design choice, documented as "inspired by"):
  1. Per channel, the background b_c = median and the signal s_c = v − b_c.
  2. Set all channels to the common black point min_c(b_c).
  3. Scale the OIII-mapped and SII-mapped channels' signal by their boosts, using the palette's channel map.
  4. Optional SCNR (average neutral) by `scnr`.
  5. Highlight reduction: v > t (t = 0.8) is compressed as t + (v − t)/(1 + k·(v − t)/(1 − t)), with k = highlight_reduction·4.
  6. Brightness: MTF(1 − brightness).
- **LRGB** (design choice pending U3–U5):
  1. Weight-scale R, G, B.
  2. Convert to L*a*b*.
  3. L′ = 100·MTF(m_l, L_new) — whether mL = 0.5 means identity is per the oracle.
  4. Chroma scale = MTF-derived k = MTF(m_c, 0.5)/0.5 (design choice, so mc = 0.5 is the identity).
  5. Chroma NR: starlet-decompose a* and b* with n = removed layers, zero layers p+1…n, keep layers 1…p (U4).
  6. Back to RGB; clip.
  7. Errors: size mismatch, L not mono, RGB not 3-channel.
  8. **Alignment:** L must already be aligned. The GUI aligns with `align_to` before the call.
- **CorrectMagentaStars** (doc + design-choice constants; U7 tunes them):
  1. I = (R + G + B)/3.
  2. N per the neutral mode.
  3. Deficit d = max(0, N − G)/max(I, ε).
  4. Automask:
     - m = smoothstep(t0, t1, d)·smoothstep(i0, i1, I_w), where I_w is I on the auto-stretched copy when `linear`.
     - Constants t0 = 0.05, t1 = 0.25, i0 = 0.02, i1 = 0.08 are design choices.
     - Then Gaussian blur σ = 2 px.
  5. a = amount·m·m_explicit (doc).
  6. G′ = G + a·max(0, N − G).
  7. With preserve_lightness, restore L* (keep the new a*, b*).

  The automask image is returned for "Show automask".
- **ChannelExtraction:**
  - XYZ, Lab and Lch through the working-space matrix in `color.rs`, normalised to [0,1] as PixInsight does for display (L*/100, a* and b* mapped (v + 128)/256?). That scaling is unknown, U8; the oracle resolves it.
  - HSV and HSI per the formulas in U6 (doc). Hue is the standard hexcone (oracle-confirmed). CIE h* is also mapped to [0,1).

**Constants:** rejectHigh 0.92 and mL = mc = 0.5 (dump); the CMS defaults (doc); the rest are labelled design choices above.

**Data and dependencies:** none.

**Performance budget (16 MP):**
- LinearFit ≤ 0.3 s per channel.
- narrowband_combine without alignment ≤ 0.5 s (pixelmath); alignment is as `combine`, ≈ 2–3 s.
- LRGB ≤ 1.0 s; with chroma NR 4 layers ≤ 2.0 s.
- CMS ≤ 1.0 s.
- extract ≤ 0.6 s.

## 5. Oracle plan
Harness `research/oracle/tools/narrowband.py` (pattern: `ox.py`). Synthetic 96×64 inputs: `ref` (gradient + 20 stars + noise σ 0.005) and `tgt = 0.03 + 0.6·ref + noise`, plus RGB "nebula + stars" and a 6-patch hue chart.

| Rung | Process | Isolates | Accept |
|---|---|---|---|
| LF1 | LinearFit, mono→mono, reject 0/0.92 | fit form and direction (U1) | ≤ 1e-5 |
| LF2 | LinearFit with 5 % of pixels > 0.92 saturated | rejectHigh usage | ≤ 1e-5 |
| LF3 | LinearFit RGB→RGB; mono ref→RGB | per-channel; U2 | ≤ 1e-5 or Err |
| LR1 | LRGBCombination, L = luminance of RGB, mL = mc = 0.5, NR off | identity? colour space (U3) | ≤ 1e-3 |
| LR2 | mL 0.3/0.7; mc 0.3/0.7 | transfer semantics | fit ≤ 1e-3 |
| LR3 | weights (1, 0.5, 1, 1) | U5 | ≤ 1e-3 |
| LR4 | noiseReduction 4/2 on a chroma-noise image | U4 | ≤ 5e-3 or documented |
| CE1 | ChannelExtraction, all 6 spaces | U6, U8 scaling | ≤ 1e-5 |
| CM1 | CorrectMagentaStars (script via `-r=`), automask off, amount 1, each neutral mode, preserve L off | core formula | ≤ 1e-4 |
| CM2 | same, preserve L on | L* restore | ≤ 1e-3 |
| CM3 | automask on, Show automask: compare masks on graded magenta patches | U7 threshold and σ | fit; ≤ 0.05 on the mask |

NarrowbandNormalization: **no oracle possible** (not installed; third-party). Substitute checks: invariants (neutral input → neutral output; boost 1 + brightness 0.5 + highlight 0 → only the black-point shift) and the real-data visual check.

Palettes: **no oracle needed.** They are PixelMath expressions. Check with the `pixelmath::run` unit tests on known pixel values.

## 6. Tests
**Unit tests** (`src/narrowband.rs`):
- `linear_fit_recovers_known_line`: a = 0.03, b = 0.6 recovered to 1e-4 and the output equals the reference to 1e-3 rms.
- `linear_fit_rejects_saturated`; `linear_fit_errors` (size mismatch, too few pixels, b ≤ 0).
- `palette_sho_maps_channels`; `foraxx_weights_at_extremes` (hand-computed from the expressions):
  - OIII = 0 → R = Ha and G = OIII = 0 (the weight (O·H)^~(O·H) is 0^1 = 0).
  - OIII = 1, Ha = 1 → R = SII and G = Ha = 1.
  - OIII = 0.5, Ha = 1, SII = 0.2 → R = 0.7071·0.2 + 0.2929·1 = 0.4343 and G = 0.7071·1 + 0.2929·0.5 = 0.8536 (±1e-4).
- `narrowband_combine_aligns_like_combine`: reuses the shifted-star synthetic from `color.rs`; R/G/B are aligned within 0.1 px.
- `nb_normalize_neutral_identity_aside_black`; `nb_normalize_boost_scales_signal_only`.
- `lrgb_identity_when_l_is_own_lightness` (≤ 2e-3); `lrgb_keeps_hue`; `lrgb_chroma_nr_reduces_chroma_noise` (std of a*/b* in a flat patch falls ≥ 50 %, mean hue kept).
- `cms_only_raises_green` (automask **off**, preserve_lightness **off**, no explicit mask): a pixel with G ≥ N is unchanged; magenta R = B = 0.8, G = 0.4 at amount 1 with average neutral gives G = 0.8 exactly (±1e-6); at amount 0.8 it gives G = 0.72.
- `cms_modes_order`: min ≤ avg ≤ max correction.
- `cms_preserve_lightness_keeps_lstar` (≤ 0.2 L*).
- `cms_automask_zero_on_dark_and_neutral`.
- `extract_rgb_roundtrip_with_combine`.
- `extract_lab_matches_saturation_lab` (≤ 1e-4).
- `extract_hsv_known_values`.
- `bad_input_errors_not_panics` (mono to CMS, RGB to extract-mono-only paths, NaN, 1×1).

**Oracle:** `tests/oracle_narrowband.rs` (`#[ignore]`): `oracle_narrowband_linearfit`, `_lrgb`, `_extract`, `_cms`.

**Real data** (`#[ignore]`, read-only). Data reality: M101 holds only **R, G, B, Ha** lights (plus Lum/OIII/SII *flats*, but no such lights), and Rosette is broadband OSC. So:
- `realdata_p03_m101_linearfit`:
  1. Regenerate the R, G, B and Ha masters with `batch::run` into a temp dir.
  2. LinearFit G and B to R.
  3. Accept: the post-fit background medians are equal within 1e-3 and the star flux ratio (top 50 matched stars) has slope 1 ± 0.03.
- `realdata_p03_m101_ha_rgb`: combine with Ha (existing), then CMS on the stretched result.
  - Ha knots keep their pink: mean a* in 10 known HII regions is reduced by ≤ 10 %.
  - Star halos show no green cast: mean a* of the top 30 star annuli ≥ −2.
- `realdata_p03_m101_lrgb_synthetic_l`:
  1. M101 has no Lum lights, so the L is a stand-in: the Ha+R+G+B mean, deconvolved.
  2. `lrgb_combine` with chroma NR.
  3. Accept: the chroma noise std in a sky patch falls ≥ 40 % and the hue of the galaxy arms (mean a*b* angle) changes ≤ 5°.
- `realdata_p03_m101_pseudo_hoo`: the HOO and ForaxxHoo presets with Ha → Ha and B → "OIII" stand-in (documented as a plumbing test only). Accept: it runs, has no NaN, and output channel 0 equals Ha.
- `realdata_p03_rosette_extract`: extract Lab on the stretched `result.fit`, recombine, max diff ≤ 1e-4.

SHO, Foraxx-SHO, NB normalisation and CMS on true SHO data are verified **on synthetic data only** (decision 3).

## 7. Part A: engine deliverables
- New: `src/narrowband.rs` with unit tests; `pub mod narrowband;` in `src/lib.rs`.
- No edits to existing files. Uses W1-T:

### Pre-wave shared Touch W1-T (identical in P01–P04)
Wave-1 Part A agents must not edit existing files. The controller merges these visibility and extraction changes **once, before any wave-1 Part A starts**. None of them changes behaviour, and the existing `color.rs` and `deconv.rs` tests must stay green. Every wave-1 package depends on W1-T and on nothing else in the existing code.
- `src/color.rs`:
  - `pub(crate) fn srgb_to_linear(v: f64) -> f64`: the existing private `lin`.
  - `pub(crate) fn linear_to_srgb(v: f64) -> f64`: the existing private `gam`.
  - `pub(crate) fn rgb_to_lab(r: f32, g: f32, b: f32) -> [f64; 3]`: working-space RGB to CIE L*a*b* (L* 0–100), lifted out of `saturation`.
  - `pub(crate) fn lab_to_rgb(l: f64, a: f64, b: f64) -> [f32; 3]`: the inverse, clipped to [0,1].
  - `pub(crate) fn align_to(reference: &Image, others: &[(&str, &Image)]) -> Result<(Vec<Image>, Vec<String>), String>`: the star alignment taken out of `combine` (Similarity, ≤ 0.05 px moves skipped, NaN kept outside the frame), plus one log line per channel. `combine` calls it.
- `src/deconv.rs`:
  - `pub(crate) fn nodata_mask(f: &[f32], w: usize, h: usize) -> Vec<bool>`: true means no data (NaN, ≤ 0, or a flat fill constant), **not grown**. `data_mask` becomes `nodata_mask` plus the existing 2 px grow and inversion.
- `tests/oracle_narrowband.rs`, `research/oracle/tools/narrowband.py`, `research/oracle/narrowband.md`.

## 8. Part B: GUI, SPEC, ROADMAP
**Colour step:**
1. **Extend "Combine filter masters"** (it exists) with a *Mode* pill row: **RGB(+Ha)** | **Narrowband** | **LRGB**.
   - **Narrowband:** file rows Ha, OIII and SII (optional). The beginner control is a *Palette* pill: SHO / HOO / Foraxx. Primary "Combine". Advanced: HSO; "Match channel levels first (LinearFit)", default on for static palettes; per-palette notes.
     - Hint: "SHO maps sulphur→red, hydrogen→green, oxygen→blue. Foraxx blends them by brightness for golden-blue tones; it stretches the channels first."
   - **LRGB:** an L file row plus the current R/G/B rows (or "use the open RGB image").
     - Beginner: *Reduce colour noise* toggle, default on.
     - Primary "Combine LRGB". Advanced: weights, lightness and saturation midtones, clip highlights, NR layers removed and protected.
     - Hint: "Luminance carries the detail; colour comes from RGB. Both should be stretched to similar brightness first."
2. **New card "Match channel levels"** (`LinearFit`). It is shown only when the image is RGB and linear.
   - Beginner: the reference channel pill R/G/B (default: the brightest median).
   - Primary "Match levels". Advanced: reject low/high.
   - Hint: "Evens out channel brightness before colour work. Linear data only."
   - It disables after stretching, with the hint "Linear data only: undo the stretch or use White balance".
3. **New card "Balance narrowband palette"**, NarrowbandNormalization-style. It is shown when the image came from narrowband combine (a flag set by that path).
   - Beginner: *Oxygen boost* (0.5–3).
   - Primary "Balance". Advanced: sulphur boost, green removal, highlight reduction, brightness.
   - Hint: "DarkField's own balancer, inspired by NarrowbandNormalization."

**Finish step:**
4. **New card "Fix magenta stars"** (`CorrectMagentaStars`), for RGB only.
   - Beginner: *Amount* (0.8).
   - Primary "Fix magenta stars". Advanced: neutral mode, preserve lightness, auto-mask, "Show auto-mask" (pushes it into the mask slot), use the active mask.
   - Hint: "SHO images often leave pink star halos. This lifts green only where it's missing."
5. **"Extract channels"**: a small Advanced item in the PixelMath card that saves each channel as a file (rfd folder picker) or puts it into PixelMath's operand list.

**SPEC.md:** new section "## Narrowband and channel tools (`src/narrowband.rs`)" after "Channel combination", with LinearFit, palettes (expressions verbatim, with sources), narrowband combine, palette balancing (design choice), LRGB, CorrectMagentaStars and ChannelExtraction. Each is labelled.

**ROADMAP:** Progress: "#17, #35, LRGB and ChannelExtraction: …; not done: byte-exact NarrowbandNormalization (third-party, no doc), NBRGBCombination, OSC dual-band extraction".
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] ≥ 20 new unit tests green; the Windows check is clean.
- [ ] Oracle: LF1–LF3 and CE1 ≤ 1e-5; LR1–LR3 ≤ 1e-3; CM1 ≤ 1e-4. LR4 and CM3 match or are documented. Unknowns answered in `research/oracle/narrowband.md`.
- [ ] Real-data tests pass with the §6 numbers; each one's limitation (stand-in channels) is stated in the report.
- [ ] Synthetic SHO scene (Ha nebula, OIII shell, SII knots, 50 stars, stretched): the SHO, ForaxxSho, balance and CMS pipeline gives star halos with mean a* ≥ −1 and |b*| < 5 (not magenta), and the nebula hue spread covers both gold and teal (hue histogram has ≥ 2 peaks 90°+ apart). The image is saved to temp.
- [ ] Timings within budget.
- [ ] Click-through on M101: Combine in RGB+Ha mode, then LinearFit, then the stretch and finish flow, then Fix magenta stars. The Narrowband mode is exercised with Ha/B/G stand-ins. Screenshots, with what was clicked.
- [ ] No source of the CorrectMagentaStars script, NarrowbandNormalization or Foraxx scripts was opened (stated in the report).

## 10. Risks and open questions
1. **Decision (user): real SHO data.** Neither dataset has OIII or SII lights, so SHO, Foraxx, palette balance and CMS can only be validated on synthetic scenes, plus a plumbing test with stand-in channels. Options: (a) accept synthetic validation; (b) the user supplies a public SHO master set (licence to be checked); (c) defer the narrowband GUI until such data exists.
2. **Decision (user): NarrowbandNormalization.** It has no doc and isn't installed, and its maths is unpublished. Recommendation: ship DarkField's own "Balance narrowband palette", labelled "inspired by", and don't name it NarrowbandNormalization in the UI. The alternative is to install the third-party process purely as a black-box oracle (licence check needed; its source must still never be read).
3. **Decision (user): OSC dual-band.** Add Ha/OIII extraction from OSC frames shot through dual-band filters? It is cheap (a CFA-aware split), but there is no test data.
4. The Foraxx expressions are community formulas, transcribed differently across sources (https://telescope.live/blog/dynamic-narrowband-combinations-pixelmath is the one used). They are labelled design choice and shown verbatim, so users can edit them in PixelMath.
5. W1-T is the only shared edit, merged by the controller before wave 1.
6. The LRGB chroma NR algorithm (U4) may not match PixInsight. Acceptable if the real-data chroma noise target holds.
