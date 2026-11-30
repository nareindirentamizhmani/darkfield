# P01 — Local contrast and finishing tools

> ROADMAP items: #19 (HDRMultiscaleTransform, LocalHistogramEqualization, UnsharpMask, ColorSaturation; ExponentialTransformation and Convolution as cheap extras) · Wave: 1 · Effort: M · Depends on: **pre-wave shared Touch W1-T** (§7; controller merges it once before wave 1) · Parallel-safe with: P01–P05 once W1-T is merged (Part A then creates new files only)

## 1. Goal and user value
These are the Finish-step tools that turn a stretched image into a final one:
- **HDRMultiscaleTransform (HDRMT):** compresses bright cores, such as M42 or the core of a galaxy, so their structure shows.
- **LocalHistogramEqualization (LHE):** brings out faint nebula structure.
- **UnsharpMask (USM):** gives a gentle final sharpen.
- **ColorSaturation (hue curve):** boosts some hues more than others, for example Hα reds more than star blues.
- **ExponentialTransformation and Convolution:** small utilities. Convolution is a plain blur, also used to soften masks.

`research/videos.md` counts "HDR/LHE/local contrast" in 4 of the 30 videos and saturation in 17 of 30 (ROADMAP "Findings"). The official NGC 7023 tutorial (`research/official-tutorials-and-releases.md` §8) chains HDRMT, then LHE through an inverted star mask with contrast limit ≈ 1.7, then a saturation curve, then final sharpening through a lightness mask. That chain is the acceptance workflow here. Step: **Finish** (step 6).

## 2. PixInsight reference (clean-room sources only)
| Tool | Local doc | Status |
|---|---|---|
| LocalHistogramEqualization | `/Applications/PixInsight/doc/tools/LocalHistogramEqualization/LocalHistogramEqualization.html` | doc (CLAHE) |
| HDRMultiscaleTransform | **no local doc**; official example https://pixinsight.com/examples/HDRWT/M101/ (describes HDRWaveletTransform, its predecessor) | oracle-defined |
| UnsharpMask | **no local doc** | oracle-defined |
| ColorSaturation | **no local doc** | oracle-defined |
| ExponentialTransformation | **no local doc** | oracle-defined |
| Convolution | **no local doc** | oracle-defined |

Parameter defaults from (abridged: HDRMT `scalingFunctionData` array and enum-constant lines elided; all property lines kept) `research/oracle/process-parameters.md`:
```
## HDRMultiscaleTransform
numberOfLayers = 6
numberOfIterations = 1
invertedIterations = true
overdrive = 0
medianTransform = false
scalingFunctionData = [B3 spline 5×5 …]
scalingFunctionRowFilter = [0.0625,0.25,0.375,0.25,0.0625]
scalingFunctionColFilter = [0.0625,0.25,0.375,0.25,0.0625]
scalingFunctionName = "B3 Spline (5)"
deringing = false
smallScaleDeringing = 0
largeScaleDeringing = 0.25
outputDeringingMaps = false
midtonesBalanceMode = 1          (NoMidtonesBalance = 0, Automatic = 1, Manual = 2)
midtonesBalance = 0.5
toIntensity = false
toLightness = false
toLuminanceOnly = false
preserveHue = false
lightnessMask = false
luminanceMask = false
intensity = 1
## LocalHistogramEqualization
radius = 64
histogramBins = 0                (Bit8 = 0, Bit10 = 1, Bit12 = 2)
slopeLimit = 2
amount = 1
circularKernel = true
## UnsharpMask
sigma = 2
amount = 0.8
useLuminance = true
linear = false
deringing = false
deringingDark = 0.1
deringingBright = 0
outputDeringingMaps = false
rangeLow = 0
rangeHigh = 0
## ColorSaturation
HS = [[0,0],[1,0]]               (hue x ∈ [0,1], saturation-change y; flat zero curve = identity)
HSt = 2                          (CubicSpline = 0, Linear = 1, AkimaSubsplines = 2)
hueShift = 0
## ExponentialTransformation
functionType = 0                 (PIP = 0, SMI = 1)
order = 1
sigma = 0
useLightnessMask = true
luminanceMask = true
## Convolution
mode = 0                         (Parametric = 0, Library = 1, Image = 2)
sigma = 2
shape = 2
aspectRatio = 1
rotationAngle = 0
rescaleHighPass = false
filterSource = ""
viewId = ""
```

**What the docs say (doc):**
- **LHE** (local doc):
  - It is CLAHE.
  - Kernel radius: 32–128 typical.
  - Contrast limit is the "maximum allowed slope of the transfer curve"; 1.0 means no change, 1.5–3 is suggested.
  - Amount is a linear blend: 0.75 gives ¼ original + ¾ processed.
  - Histogram resolution: 8, 10 or 12 bit, with 8 bit recommended.
  - Circular kernel evaluates a disc; otherwise a square.
  - Meant for non-linear images.
- **HDRWT/HDRMT** (official example page and forum, see §10):
  - à trous starlet with the B3 spline.
  - `numberOfLayers` n covers scales 1…2^(n−1) px.
  - Iterating converges toward an image that is flat above those scales.
  - The lightness mask applies it more strongly to bright areas and prevents ringing.
  - Inverted iterations alternate between bright and dark structures, so shadows don't darken.

**Algorithm hypotheses (design choice, to be confirmed by the oracle):**
- **HDRMT H1:**
  1. Starlet-decompose the luminance-like channel into n layers plus a residual R (B3 kernel [1,4,6,4,1]/16, holes 2^j).
  2. Divide the reconstruction by a normalised smooth residual: `x' = Σ w_j + R / (k·R̂)`, i.e. compress the large-scale component toward a constant.
  3. Repeat for `iterations`.
  4. With inverted on, apply the next iteration to 1−x.
  5. Finally rescale; midtones balance "Automatic" restores the original median via the MTF.

  The oracle must pin down the residual compression law. H1a: R ← R / (R + c). H1b: R ← mean(R), i.e. flatten fully, with `overdrive` as a gain on the detail layers.
- **USM H:** `out = x + amount·(x − G_σ ⊛ x)/(1 − amount)`, the classic form with `amount ∈ [0.1, 0.99]` (the parameter range is the oracle's first question), or `out = (x − a·G⊛x)/(1 − a)`. These two are algebraically the same, so the rung only checks the scale. With `useLuminance` on it is applied to CIE L* in the working space, chroma kept. `deringing` is deferred (§3).
- **ColorSaturation H:**
  1. Convert to HSV-like hue h ∈ [0,1) (h shifted by `hueShift`).
  2. Saturation change `s' = s·(1 + HS(h))` or `s + HS(h)` (oracle decides).
  3. Luminance preserved.

  The existing `color::saturation` (L*a*b* chroma, L* and hue preserved) already takes a `hue_weight` closure, so the DarkField tool is a **hue-curve wrapper around it**. Exact PixInsight parity is a non-goal; see §10, decision 1.
- **ExponentialTransformation H:**
  - PIP ("power of inverted pixels"): `x' = x^((1−x)^order)`.
  - SMI ("screen mask invert"): `x' = 1 − (1−x)·(1 − (x·(1−x))^…)` — unknown.
  - `sigma` blurs the inverted-pixel term with a Gaussian first.
  - `useLightnessMask` blends by L*.

  All four forms are unknown and need the oracle.
- **Convolution (Parametric):** a VarShape PSF kernel `exp(−ρ^shape/shape)`, ρ in σ units, aspect and angle. It is identical to `deconv::Psf::VarShape`, which was [oracle]-verified for Deconvolution, so reuse `deconv::psf_kernel`. The oracle checks normalisation (unit sum) and borders.

**Unknowns the oracle must answer:**
- U1: HDRMT residual compression law, and how `overdrive` enters.
- U2: Meaning of HDRMT inverted iterations when `numberOfIterations` = 1 (is it a no-op?).
- U3: HDRMT midtones-balance Automatic rule.
- U4: HDRMT `lightnessMask` formula: L* as a mask on the change?
- U5: LHE interpolation between tiles, or a true per-pixel sliding window? The doc says "works on individual pixels", which implies a sliding window.
- U6: LHE histogram clipping redistribution: uniform, iterative or none?
- U7: Is LHE applied to L* for RGB, or per channel?
- U8: USM amount semantics and the `linear` flag.
- U9: ColorSaturation curve semantics (multiplicative or additive; HSV or L*c*h* saturation).
- U10: ExponentialTransformation PIP and SMI formulas.
- U11: Convolution border rule (mirror, as for the morphology engine?).

## 3. Scope
**In:**
1. `local_hist_eq(img, &LheParams)`: CLAHE with a sliding circular or square window, contrast limit, amount, 8/10/12-bit bins. Applied to L* for RGB (design choice unless U7 says otherwise); per plane for mono.
2. `hdrmt(img, &HdrmtParams)`: B3 starlet; layers, iterations, inverted, overdrive, lightness mask, midtones balance (none/auto/manual), to-lightness for RGB.
3. `unsharp_mask(img, &UsmParams)`: σ, amount, luminance-only for RGB, range clip.
4. `color_saturation_curve(img, &[(f32, f32)], hue_shift)`: hue-curve saturation via `color::saturation`'s `hue_weight`, Akima or linear interpolation of the curve (Akima design choice: use `process::Curve` monotone cubic if Akima isn't worth it).
5. `exponential_transform(img, ExpFn, order, sigma, lightness_mask)`: only once the oracle (U10) resolves the formulas; otherwise ship PIP only.
6. `convolve(img, &Psf)`: parametric convolution reusing `deconv::psf_kernel`, with separable fast paths for aspect = 1, shape = 2.

**Out / deferred:**
- HDRMT median-transform mode (`medianTransform = true`). It needs MMT, which is in P07. Add it once P07 lands.
- HDRMT and USM deringing. The LHE + HDRMT chain is already run through masks, which DarkField has. Revisit if a click-through shows rings.
- Convolution Library and Image modes: YAGNI.
- `outputDeringingMaps`.
- Exact HSV parity for ColorSaturation (decision 1).
- GradientHDRCompression (P19).

## 4. Design
**Module:** a new `src/contrast.rs` (Part A). Engine only; returns `Result<Image, String>`; never mutates its input.

```rust
pub struct LheParams { pub radius: usize /*64*/, pub slope_limit: f32 /*2.0*/, pub amount: f32 /*1.0*/, pub bins_bits: u8 /*8*/, pub circular: bool /*true*/ }
pub fn local_hist_eq(img: &Image, p: &LheParams) -> Result<Image, String>;

#[derive(Clone, Copy, PartialEq)] pub enum Midtones { None, Auto, Manual(f32) }
pub struct HdrmtParams { pub layers: usize /*6*/, pub iterations: usize /*1*/, pub inverted: bool /*true*/, pub overdrive: f32 /*0*/,
    pub lightness_mask: bool /*false*/, pub midtones: Midtones /*Auto*/, pub to_lightness: bool /*true for RGB, design choice*/ }
pub fn hdrmt(img: &Image, p: &HdrmtParams) -> Result<Image, String>;

pub struct UsmParams { pub sigma: f32 /*2.0*/, pub amount: f32 /*0.8*/, pub luminance: bool /*true*/ }
pub fn unsharp_mask(img: &Image, p: &UsmParams) -> Result<Image, String>;

/// `curve`: (hue ∈ [0,1], change ∈ [-1, +3]) knots; wraps at hue 1 → 0.
pub fn color_saturation_curve(img: &Image, curve: &[(f32, f32)], hue_shift: f32) -> Result<Image, String>;

pub enum ExpFn { Pip, Smi }
pub fn exponential_transform(img: &Image, f: ExpFn, order: f32, sigma: f32, lightness_mask: bool) -> Result<Image, String>;

pub fn convolve(img: &Image, psf: &crate::deconv::Psf) -> Result<Image, String>;
```

**Shared helpers.** Reuse; don't copy:
- `denoise::starlet` is the [1/4,1/2,1/4] linear kernel. HDRMT needs the **B3** kernel, so add a private `b3_starlet` in `contrast.rs` with the same half-sample-symmetric border that `denoise` measured ([oracle] in `research/oracle/denoise.md`).
  - `ponytail:` duplicate à trous loop with a different kernel. Generalise `denoise::starlet(kernel)` in Part B if a third user appears.
- `mask::gaussian_blur` for USM and the ExponentialTransformation σ.
- `color::saturation` for the hue curve.
- RGB ↔ L*a*b*: `color::rgb_to_lab` / `lab_to_rgb` from W1-T (§7). Never duplicate the matrix.

**LHE algorithm** (doc + design choices):
1. Work plane = L*/100 for RGB, else the plane; NaN pixels are excluded from histograms and kept.
2. Bins B = 2^bits (256 / 1024 / 4096). Quantise v → ⌊v·(B−1)+0.5⌋.
3. Sliding histogram (Huang running update), row-wise:
   - Disc mask of radius r if circular, else a square.
   - Rows are processed in parallel by rayon, each with its own running histogram started at the row's left edge. Cost O(W·H·r).
   - `ponytail:` O(r) per pixel; switch to tiled CLAHE with bilinear tile interpolation if > budget.
4. Clip limit = slope_limit × (N/B) counts per bin (CLAHE standard, Zuiderveld 1994, *Graphics Gems IV* pp. 474–485). The excess is redistributed uniformly over all bins (U6 may change this).
5. Output = clipped CDF(v)/N, and the result = (1−amount)·v + amount·out.
6. RGB: rebuild from the new L* with a*, b* kept.
7. Borders: the window is truncated (only in-image pixels are counted). Design choice, pending U5/U11.

**HDRMT algorithm (H1, to be resolved by the oracle):**
1. Plane = L* (RGB, `to_lightness`), else the plane.
2. For each iteration it:
   - decomposes into layers + R
   - compresses R per U1
   - reconstructs
   - rescales to [0,1]
   - if `inverted` and the iteration index is odd, operates on 1−x for that iteration (U2)
3. Lightness mask: `x_out = x + (x' − x)·x` (U4 confirms).
4. Midtones Auto: an MTF that maps the result's median back to the input median (U3).

**USM:** `out = (x − a·G_σ⊛x)/(1 − a)`, clamp to [0,1], `a ∈ [0, 0.99]`.

**Constants:** B3 kernel (doc: scaling-function dump); CLAHE clip rule (paper); every other constant comes from the parameter dump.

**Data dependencies:** none. **New dependencies:** none.

**Performance budget (16 MP RGB, release, M5 Pro):**
- LHE r = 64, 8 bit: ≤ 4 s.
- HDRMT 6 layers × 1 iteration: ≤ 1.5 s.
- USM σ = 2: ≤ 0.4 s.
- Hue-curve saturation: ≤ 0.6 s (same as the current saturation).
- Convolution σ = 2: ≤ 0.5 s.

Anything over 0.5 s runs through the GUI's existing background-apply path or logs progress (RULES UX).

## 5. Oracle plan
Harness: copy the pattern of `research/oracle/tools/mlt.py` and `ox.py`, with a new `tools/contrast.py`.
- Synthetic inputs, 128×96 mono and RGB:
  - `ramp`: a horizontal gradient 0.1–0.9
  - `blobs`: 4 Gaussians on 0.2 + σ = 0.01 noise
  - `core`: one bright Gaussian, σ = 15 px, peak 0.95, on 0.1
  - `hue`: 6 patches of known hue, s = 0.5, v = 0.6
- Tolerance target: ≤ 1e-4 max abs. Fall back to ≤ 1e-2 with a documented divergence.

| Rung | Tool | Isolates | Input | Accept |
|---|---|---|---|---|
| L1 | LHE | slope 1.0, amount 1 = identity? | blobs | ≤ 1e-6 |
| L2 | LHE | radius 8, slope 100, square: plain local HE; window shape, border rule (U5, U11) | ramp, blobs | ≤ 1e-3 |
| L3 | LHE | slope 2 vs 3: clip redistribution (U6) | blobs | ≤ 1e-3 |
| L4 | LHE | amount 0.5 = linear blend (doc) | blobs | ≤ 1e-5 vs ½(L1+L3) |
| L5 | LHE | RGB: L* vs per channel (U7) | hue | ≤ 1e-3 |
| L6 | LHE | bins 10/12 bit | blobs | ≤ 1e-3 |
| H1 | HDRMT | layers 1, iterations 1, not inverted, midtones None: residual law (U1) | core | fit H1a/H1b |
| H2 | HDRMT | layers 3 vs 6 | core | ≤ 1e-3 |
| H3 | HDRMT | iterations 2 ± inverted (U2) | core + dark hole | ≤ 1e-3 |
| H4 | HDRMT | midtones Auto vs None (U3) | core | median match ≤ 1e-4 |
| H5 | HDRMT | lightnessMask (U4); overdrive 0.5 | core | ≤ 1e-3 |
| H6 | HDRMT | RGB toLightness | blobs RGB | ≤ 1e-3 |
| U1 | USM | σ 2, amount 0.5, mono: semantics (U8) | blobs | ≤ 1e-4 |
| U2 | USM | useLuminance on RGB | blobs RGB | ≤ 1e-3 |
| C1 | ColorSaturation | HS flat +0.5, then a single bump at red: curve semantics (U9) | hue | report the law; match ≤ 1e-2 is not required (decision 1) |
| E1 | ExpTransform | PIP order 1, σ 0, mask off (U10) | ramp | fit the formula ≤ 1e-5 |
| E2 | ExpTransform | SMI; σ 2; mask on | ramp, blobs | ≤ 1e-4 |
| V1 | Convolution | Parametric σ 2 shape 2: kernel sum, border (U11) | blobs | ≤ 1e-5 |

Time-box (memory "research-access" lesson): if HDRMT H1 isn't resolved after 2 harness rounds, ship H1a as a documented design choice with the measured divergence.

## 6. Tests
**Unit tests** (`src/contrast.rs`, `#[cfg(test)]`):
- `lhe_identity_at_slope_one`: slope 1 leaves a noisy image within 1/B.
- `lhe_amount_blends_linearly`.
- `lhe_flat_image_unchanged`: constant 0.3 → 0.3 ± 1/B, so the clip limit stops a flat region going to 0.5.
- `lhe_increases_local_contrast`: the std of a low-contrast patch inside a bright frame grows by ≥ 1.5×.
- `lhe_rgb_keeps_hue`: hue angle within 1°.
- `hdrmt_compresses_core`: the core peak/surround ratio drops ≥ 30 % at layers 6; a small blob's contrast is kept within 10 %.
- `hdrmt_auto_midtones_keeps_median`: ± 0.005.
- `usm_zero_amount_identity`; `usm_overshoot_on_edge`: a step edge gains overshoot; mean preserved ± 1e-4.
- `saturation_curve_flat_zero_identity`; `saturation_curve_red_only`: the red patch's chroma rises, the blue patch's is unchanged ± 1e-3.
- `convolve_unit_sum_preserves_mean`.
- `exp_pip_order_zero_identity` (if shipped).
- `bad_input_errors_not_panics`: radius 0, 1×1, NaN pixels, mono vs RGB, negative σ.

**Oracle:** `tests/oracle_contrast.rs`, `#[ignore]`, one test per rung group (`oracle_contrast_lhe`, `oracle_contrast_hdrmt`, `oracle_contrast_usm`, `oracle_contrast_conv`), reading fixtures generated by `tools/contrast.py`.

**Real data** (`#[ignore]`, read-only):
- `realdata_p01_rosette_finish`:
  1. Load `$DARKFIELD_DATA/RosetteNebula/result.fit`.
  2. Run the GUI default chain: gradient, star white balance, auto stretch (target 0.25, linked), then HDRMT default, then LHE r 64 slope 1.7 amount 0.7.
  3. Accept:
     - (a) The RMS local contrast in 5 fixed 128 px nebula windows rises ≥ 15 % against the stretched input.
     - (b) The sky median (100 px corner patches) moves ≤ 0.02.
     - (c) No NaN.
     - (d) Within the 16 MP time budget (2× slack in a debug run is not checked; release only).
  4. Write `realdata_p01_rosette.png` to temp for the reviewer to compare with `RosetteNebulaPost.jpg`.
- `realdata_p01_m101_core`:
  1. M101 combine (regenerate masters via batch into a temp dir if not cached), then gradient, auto stretch, then HDRMT.
  2. Accept: the galaxy-core 95th percentile within a 60 px radius falls ≥ 0.05 while the arm-region median changes ≤ 0.03.
- `realdata_p01_usm_rosette`: USM σ 2 amount 0.5 on the stretched Rosette. Median star FWHM (`grade::grade`) is unchanged or smaller; background noise (`grade::pixel_noise`) rises ≤ 25 %.

## 7. Part A: engine deliverables
- Create `src/contrast.rs` with the API above and its unit tests.
- Add `pub mod contrast;` to `src/lib.rs` (merged by the controller).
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
- `tests/oracle_contrast.rs`, `research/oracle/tools/contrast.py`, and `research/oracle/contrast.md` (rung results, resolved unknowns, divergences).

## 8. Part B: GUI, SPEC, ROADMAP
Step **Finish (6)**. Cards go after "Reduce noise", before "Shrink stars". All are non-linear tools: when `!self.stretched()`, show the hint "Stretch first: these tools work on the stretched image" and disable the primary button, except Convolution.

1. **"Bring out faint structure"**, `LocalHistogramEqualization`.
   - Beginner control: *Strength* (amount 0–1, default 0.7).
   - Primary: "Enhance contrast".
   - Advanced: radius (16–256, default 64), contrast limit (1–4, default 1.7, from the NGC 7023 tutorial; PixInsight's default is 2), histogram 8/10/12 bit, circular kernel.
   - Hint: "Lifts faint nebula detail. Protect stars with a mask (Protect parts of the image → star mask, inverted) to stop halos."
2. **"Tame bright cores"**, `HDRMultiscaleTransform`.
   - Beginner control: *Detail size* (layers 4–8, default 6), with the text "bigger = compress larger structures".
   - Primary: "Compress highlights".
   - Advanced: iterations, inverted, overdrive, lightness mask (default **on**, design choice: the doc says it prevents ringing), midtones none/auto/manual.
   - Hint: "For bright galaxy cores and nebula centres (M42, M101). Run before final saturation."
3. **"Sharpen"**, `UnsharpMask`.
   - Beginner control: *Amount* (0–0.95, default 0.5; PixInsight 0.8 is harsh on 16 MP DSLR data, so the default is a design choice to re-check on click-through).
   - Primary: "Sharpen".
   - Advanced: σ, luminance only.
   - Hint: "Final crispness. Linear sharpening can ring around stars; use a star mask, or Sharpen stars (Deconvolution) on linear data."
4. **Extend the existing "Saturation" card** on the Colour step; there is no new card. Under Advanced, add a "By hue" mini curve editor: 6 draggable knots at R/Y/G/C/B/M, reusing the Curves painter. The existing "Reds and magentas only" box becomes a curve preset. This satisfies ColorSaturation without a second saturation card.
5. **Convolution:** an Advanced item in the Masks card, "Soften mask (blur σ)". ExponentialTransformation is not shown in the GUI unless the oracle resolves it (YAGNI).

**SPEC.md:** a new section "## Local contrast and sharpening (`src/contrast.rs`)" after "Deconvolution". Subsections: LHE (doc), HDRMT ([oracle] or design), USM, Hue-curve saturation (folded into "Colour saturation"), Convolution. Each rule is labelled doc / [oracle] / design choice.

**ROADMAP Progress line:** "#19 local contrast: LHE (CLAHE), HDRMT, UnsharpMask, hue-curve saturation, convolution; oracle status per tool; not done: HDRMT median mode, deringing, ExponentialTransformation (if dropped)."
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] `cargo test --release` green with the new unit tests (≥ 12); the Windows `cargo check` is warning-free.
- [ ] Oracle: LHE L1–L6 ≤ 1e-3; USM U1 ≤ 1e-4; Convolution V1 ≤ 1e-5. HDRMT reaches ≤ 1e-3 on H1–H6 **or** `research/oracle/contrast.md` documents the chosen law with measured divergence after the time-box.
- [ ] `realdata_p01_*` pass with the numbers in §6 and their images are saved.
- [ ] Release timings in the report, each within the §4 budget.
- [ ] Click-through on Rosette and M101 (`ui-drive.sh`) with screenshots: each new card at defaults gives a visibly improved image with no halo or colour shift. The report lists exactly what was clicked.
- [ ] Every new card has 1 beginner control and 1 primary button; non-linear tools are disabled on linear data with the hint.
- [ ] Every SPEC rule is labelled.

## 10. Risks and open questions
1. **Decision (user): ColorSaturation parity.** DarkField saturates in L*a*b* (luminance and hue exact). PixInsight's ColorSaturation is probably HSV-based. Recommendation: keep L*a*b* (better behaved, already tested) and only match the curve *shape*, not pixel values.
2. HDRMT has no local doc and its internals are oracle-only. Sources: https://pixinsight.com/examples/HDRWT/M101/ and https://www.pixinsight.com/forum/index.php?threads/what-is-benefit-of-multiple-iterations-in-hdrwavelets.402/ (forum post by PixInsight staff, describing inverted iterations). Risk: the time-box ends in a design-choice HDRMT that looks different from PixInsight. Acceptable if the real-data numbers pass.
3. A sliding-window LHE at r = 64 on 16 MP is the slowest item. If it exceeds 4 s, switch to tiled CLAHE (Zuiderveld) and record the divergence.
4. W1-T (`color.rs`, `deconv.rs`) is the only shared edit across P01–P04. The controller merges it before any wave-1 Part A.
5. The official tutorial prefers median-based (MMT) sharpening to avoid ringing (`official-tutorials-and-releases.md` §11). If USM rings on the Rosette click-through, steer users to P07's MMT sharpen once it exists.
