# P04 — Stretches: MultiscaleAdaptiveStretch, AdaptiveStretch, MaskedStretch, LocalFuzzyHistogramHyperbolization, better GHS UI

> ROADMAP items: #32 (AdaptiveStretch, MultiscaleAdaptiveStretch, LocalFuzzyHistogramHyperbolization), #2 rest (MaskedStretch, GHS UI) · Wave: 1 · Effort: M (L if MAS contrast recovery must match PixInsight) · Depends on: **pre-wave shared Touch W1-T** (§7; controller merges it once before wave 1); MAS contrast recovery would ideally reuse P07's MultiscaleMedianTransform (see §10) · Parallel-safe with: P01–P05 once W1-T is merged

## 1. Goal and user value
The stretch is the step every image goes through. STF/HT stretches appear in 22–25 of 30 videos, GHS in 5, and MAS in 4. MAS is the tool the official PixInsight channel now features for both LRGB and narrowband (ROADMAP "Findings").

**What this package gives:**
- **Beginners:** a one-click stretch that keeps stars small and colourful (MAS).
- **Experts:**
  - MaskedStretch, the classic way to keep star cores from bloating
  - AdaptiveStretch, a noise-aware curve
  - LFHH, local fuzzy contrast
  - a GHS panel with a live curve and histogram, presets, and pick-SP-on-image

Step: **Stretch** (step 5). MAS becomes the recommended default alongside "Auto stretch".

## 2. PixInsight reference (clean-room sources only)
| Tool | Local doc | Kind |
|---|---|---|
| MultiscaleAdaptiveStretch | `/Applications/PixInsight/doc/tools/MultiscaleAdaptiveStretch/MultiscaleAdaptiveStretch.html` | process (1.9.x) |
| AdaptiveStretch | `/Applications/PixInsight/doc/tools/AdaptiveStretch/AdaptiveStretch.html` | process |
| LocalFuzzyHistogramHyperbolization | `/Applications/PixInsight/doc/scripts/LocalFuzzyHistogramHyperbolization/LocalFuzzyHistogramHyperbolization.html` (equations are SVGs in `images/eqn_*.svg`, rendered and read) | script |
| MaskedStretch | **no local doc**; official tutorial step: https://pixinsight.com/tutorials/NGC7023-HDR/ (target median 0.43, 40 iterations, mask blur off) | process |
| GHS | third-party script; existing engine in `src/edit.rs` (`Ghs`, per https://ghsastro.co.uk docs) | done (engine) |

Parameters from (MAS, AdaptiveStretch and MaskedStretch property lines complete; ROI lines condensed) `research/oracle/process-parameters.md`:
```
## MultiscaleAdaptiveStretch
aggressiveness = 0.7
targetBackground = 0.15
dynamicRangeCompression = 0.4
contrastRecovery = true
scaleSeparation = 1024
contrastRecoveryIntensity = 1
previewLargeScale = false
saturationEnabled = true
saturationAmount = 0.75
saturationBoost = 0.5
saturationLightnessMask = true
backgroundROIEnabled = false
backgroundROIX0 = 0  backgroundROIY0 = 0  backgroundROIWidth = 0  backgroundROIHeight = 0
## AdaptiveStretch
noiseThreshold = 0.001
protection = 0.01
useProtection = false
maxCurvePoints = 1000000
useROI = false  roiX0 = 0 roiY0 = 0 roiX1 = 0 roiY1 = 0
## MaskedStretch
targetBackground = 0.125
numberOfIterations = 100
clippingFraction = 0.0005
backgroundReferenceViewId = ""
backgroundLow = 0
backgroundHigh = 0.05
useROI = false
maskType = 0            (MaskType_Intensity = 0, MaskType_Value = 1)
```

**MAS (doc):**
- **Target background:** [0, 0.5], default 0.15. This sets the MTF so the background lands there.
- **Aggressiveness:** [0, 1], default 0.7. It sets the shadows clipping point: higher moves the clip closer to the main histogram peak. It uses "a robust estimate of the standard deviation".
- **Dynamic range compression:** [0, 1], default 0.4. "A value of 0.0 disables compression entirely. The stretching will be identical to a regular delinearization performed with a midtone transfer function." Higher protects highlights and preserves the "Gaussian profile of stars".
- **Contrast recovery:** on by default. It uses a "variant of the MultiscaleMedianTransform algorithm": "removes all scales up to Scale separation to isolate the large-scale image component". Scale separation is in pixels, range [8, 1024]; see the default conflict below. Intensity is in [0, 1], default 1.
- **Colour saturation:** a curve on the HSV S channel with background chroma-noise protection (lightness mask). Amount 0.75, Boost 0.5: higher boost shifts the gain toward low-saturation pixels.
- **Background ROI:** optional.
- **Input:** linear and colour calibrated.

**AdaptiveStretch (doc):**
- Based on Petrou & Petrou, *Image Processing: The Fundamentals*, 2nd ed., Wiley 2010, pp. 377–382.
- Differences between adjacent pixel pairs are classified as positive forces (above the noise threshold, which enhance contrast) or negative forces (below it, which protect). The forces build a monotone curve that is applied by interpolation.
- No clipping: black stays black and white stays white.
- Optional contrast protection.
- Max curve points 10⁶ (doc text says 10⁶; the dump says 1000000).
- ROI ignored if smaller than 16×16.

**LFHH (doc; all 11 equations read from `images/eqn_0001…0011.svg`):**
- Eqs. 1–4: g′ = f(g) generalises to g′ = λ·f(μ(g)), with λ = 1/(e⁻¹ − 1) and f(μ) = e^(−μ^β) − 1.
- Eq. 5 (FHH): g′ = (1/(e⁻¹ − 1))·(e^(−μ(g)^β) − 1).
- Eq. 6 (linear membership, from the original paper): μ = (g − gmin)/(gmax − gmin).
- Membership functions:
  - linear: μ = (g − gmin)/(gmax − gmin)
  - sigmoid: μ = 1/(1 + e^(γ·(x0 − (g − gmin)/(gmax − gmin))))
  - Gaussian: μ = exp(−½·(gmax − g)²/(σ²·(gmax − gmin)²))
  - normalised Gaussian: f = e^(−μ^β) − 1 − y0, λ = 1/(e⁻¹ − 1 − y0), y0 = e^(−(e^(−1/(2σ²)))^β) − 1
- Local version: the image is cut into an n×n grid (5…25). Each segment has its own gmin/gmax, bounded by a greatest lower bound (glb) and least upper bound (lub). β is global, or local from the segment mean brightness.
- Optional clustering harmonises neighbouring segments: threshold 0.05–0.15.
- Final interpolation removes the segment borders, then a final HT to a target median.
- Typical values: glb 0.2–0.4, lub 0.7–0.9, β 1.1–1.5.
- Greyscale and non-linear input only; a star mask is "strongly recommended".

**MaskedStretch:** no local doc. Community and official-tutorial description: "successive masked histogram transformations until it reaches a prescribed background value"; each pass uses the current image as a mask protecting the bright areas. See https://pixinsight.com/tutorials/NGC7023-HDR/ and the search summary in §10.

**Doc conflict:** the MAS scale-separation default is "Default: 1024" (parameter table and dump) but also "The default value of 7 (128 pixels)" (prose). The prose suggests a dyadic-index UI with an internal pixel value, so it goes to the oracle (U1).

**Unknowns (oracle):**
- MAS:
  - U1: scale-separation units and default.
  - U2: the shadows-clip rule, as f(aggressiveness, robust σ, peak).
  - U3: the dynamic-range-compression formula.
  - U4: the contrast-recovery recombination.
  - U5: the saturation curve shape.
  - U6: whether RGB is stretched linked.
- AdaptiveStretch:
  - U7: curve construction from the forces (Petrou), and the role of protection.
- MaskedStretch:
  - U8: per-iteration midtones solve.
  - U9: mask type intensity vs value.
  - U10: clippingFraction usage.
  - U11: the background reference statistic: mean or median within [low, high]?
- LFHH (a script, run as a black box only, never reading its .js):
  - U12: its defaults.
  - U13: segment interpolation.
  - U14: the local-β rule.
  - U15: the clustering rule.

## 3. Scope
**In:**
1. `mas(img, &MasParams)`: full parameter set, contrast recovery, saturation, background ROI.
2. `adaptive_stretch(img, &AsParams) -> (Image, Curve)`: the curve is returned so the GUI can draw it and offer "Edit in Curves". It is converted to the existing `process::Curve` with ≤ 64 points.
3. `masked_stretch(img, &MsParams)`: iterations, target, clipping fraction, background range, ROI, mask type.
4. `lfhh(img, &LfhhParams, star_mask: Option<&Image>)`: 4 membership functions, n×n grid, glb/lub, global or local β, clustering, final HT median. Mono, or the L* of RGB (design choice: the doc says greyscale; DarkField applies it to L* and keeps a*b*).
5. A better GHS UI. The engine stays in `edit.rs`; Part A adds only pure helpers in the new module:
   - `ghs_curve_points(&Ghs, n) -> Vec<(f32, f32)>` for plotting
   - `ghs_luminance(img, &Ghs)`: a colour-preserving mode, GHS applied to luminance with RGB scaled by the ratio, the same pattern as ArcsinhStretch; design choice following the GHS docs' "colour" mode
   - `ghs_preset(Preset, &Image) -> Ghs`: "Initial stretch", "Gentle", "Boost faint"; design choice; SP from the background median
6. A shared helper `robust_bg(img, roi) -> (median, sigma)` (MAD × 1.4826, the same as `process::auto_stretch`).

**Out / deferred:**
- Byte-exact MAS contrast recovery. That needs MMT (P07); see §10 for the split option.
- AdaptiveStretch's real-time curve graph window. The curve is drawn in the card instead.
- LFHH's console "local contrast / SNR" report.
- GHS inverse and "integral" modes; GHS's own colour-space options beyond luminance-ratio.

## 4. Design
**Module:** a new `src/stretch.rs` (Part A).
```rust
pub struct MasParams { pub target_bg: f32 /*0.15*/, pub aggressiveness: f32 /*0.7*/, pub drc: f32 /*0.4*/,
    pub contrast_recovery: bool /*true*/, pub scale_px: usize /*1024 (dump + doc parameter table, parity); U1 confirms units*/, pub recovery_intensity: f32 /*1.0*/,
    pub saturation: Option<(f32 /*amount 0.75*/, f32 /*boost 0.5*/, bool /*lightness mask*/)> /*Some for RGB*/,
    pub bg_roi: Option<crate::edit::Rect> }
pub fn mas(img: &Image, p: &MasParams) -> Result<Image, String>;
/// MAS large-scale component only (doc "Preview large-scale component").
pub fn mas_large_scale(img: &Image, p: &MasParams) -> Result<Image, String>;

pub struct AsParams { pub noise_threshold: f64 /*1e-3*/, pub protection: Option<f64> /*None; 0.01 when on*/, pub max_points: usize /*1_000_000*/, pub roi: Option<crate::edit::Rect> }
pub fn adaptive_stretch(img: &Image, p: &AsParams) -> Result<(Image, Vec<(f32, f32)>), String>;

#[derive(Clone, Copy, Debug, PartialEq, Default)] pub enum MaskType { #[default] Intensity, Value }
pub struct MsParams { pub target_bg: f32 /*0.125*/, pub iterations: usize /*100*/, pub clip_fraction: f32 /*0.0005*/,
    pub bg_low: f32 /*0*/, pub bg_high: f32 /*0.05*/, pub roi: Option<crate::edit::Rect>, pub mask_type: MaskType }
pub fn masked_stretch(img: &Image, p: &MsParams) -> Result<Image, String>;

#[derive(Clone, Copy, Debug, PartialEq)] pub enum Membership { Linear, Sigmoid { x0: f32, gamma: f32 }, Gauss { sigma: f32 }, NormGauss { sigma: f32 } }
pub struct LfhhParams { pub grid: usize /*15*/, pub cluster: Option<f32> /*Some(0.05)*/, pub glb: f32 /*0.3*/, pub lub: f32 /*0.8*/,
    pub beta: f32 /*1.1*/, pub local_beta: bool /*true*/, pub membership: Membership /*Linear*/, pub target_median: Option<f32> /*Some(0.23)*/ }
pub fn lfhh(img: &Image, p: &LfhhParams, star_mask: Option<&Image>) -> Result<Image, String>;

#[derive(Clone, Copy, Debug, PartialEq)] pub enum GhsPreset { Initial, Gentle, BoostFaint }
pub fn ghs_preset(pr: GhsPreset, img: &Image) -> crate::edit::Ghs;
pub fn ghs_curve_points(g: &crate::edit::Ghs, n: usize) -> Vec<(f32, f32)>;
pub fn ghs_luminance(img: &Image, g: &crate::edit::Ghs) -> Result<Image, String>;
```
The LFHH defaults are design choices taken from the doc's "typical values" and its M16 example (15×15, cluster 0.05, HT median 0.23), until the oracle reads the script defaults (U12).

**Reuse:**
- MTF and the HT: `process::mtf` and `process::histogram_transform`.
- The robust σ: `crate::median_sigma`.
- `edit::Ghs` and `edit::ghs`.
- Saturation: MAS's HSV curve is approximated by `color::saturation` with a hue-independent, saturation-dependent gain (design choice, §10). This needs per-pixel gain by current chroma, so add a `chroma_weight` closure. Compute it locally with `color::rgb_to_lab` / `lab_to_rgb` (W1-T); there is no `color.rs` API change.
- Starlet: `denoise::starlet`, for a fallback large-scale split if the median variant isn't available.
- Gaussian blur: `mask::gaussian_blur`.

**MAS algorithm (H, design choices to be checked by the oracle):**
1. **Background statistics.** Per channel, or on the luminance for linked RGB (U6), take the median b and σ (MAD × 1.4826) over the ROI or the whole image.
2. **Shadows clip.** c0 = b − k(a)·σ, with k(a) = 3.5·(1 − a) + 0.5 (provisional: a = 0.7 → 1.55σ, close to STF's 1.25σ). Clamp to ≥ min.
3. **MTF to the target.** m solved so that MTF(m, (b − c0)/(1 − c0)) = target_bg (the same solve as `auto_histogram`).
4. **Dynamic range compression** (drc = d): the stretched value y = MTF(m, x′) is blended toward a compressive arcsinh-like curve in the highlights:
   - y′ = y·(1 − d·w(x′)) + d·w(x′)·h(x′)
   - h is a log-type curve matched in value and slope at the background
   - w(x′) = smoothstep(target_bg, 1, y)

   The condition d = 0 → pure MTF is guaranteed by construction (doc). The exact law is U3.
5. **Contrast recovery** (intensity r):
   - L = the large-scale component of the *linear* image: a median-pyramid smooth keeping scales > scale_px. The ponytail version is a separable median of radius scale_px/2 on a 4×-binned copy, upsampled bilinearly.
   - Detail D = x − L.
   - Stretch the large scale with the full MAS curve and the detail with the curve's local slope: out = S(L) + r·S′(L)·D.
   - Clamp to [0,1].

   `ponytail:` binned-median large scale; replace with P07's MMT when it lands.
6. **Saturation** (RGB, when enabled):
   - c′ = c·(1 + amount·g(s)), with s the chroma normalised by L*.
   - g(s) = (1 − s)^(1 + 3·boost) shape, so higher boost targets low-saturation pixels (doc).
   - Lightness mask: gain × clamp((L* − 10)/30, 0, 1). Design choice.

**AdaptiveStretch algorithm (Petrou-based hypothesis, U7):**
1. Quantise to N = min(max_points, 2^20) levels.
2. For every horizontal and vertical adjacent pair (v1 < v2) with Δ = v2 − v1:
   - if Δ > threshold, add +1 to the positive force P over the bins (v1, v2]
   - otherwise add +1 to the negative force Q over (v1, v2]
   - Use difference arrays, O(pixels + N).
3. The slope per bin is s_k = max(0, P_k − λ·Q_k), with λ = 1, or λ = protection-scaled when protection is on.
4. The curve is the cumulative sum, normalised to [0,1], so black and white are fixed (doc: no clipping).
5. Apply by linear interpolation; RGB uses one curve built from the luminance pairs (design choice).

**MaskedStretch algorithm (H, U8–U11):**
1. b0 = the mean of the pixels within [bg_low, bg_high] in the ROI or reference.
2. Choose a per-iteration midtones m such that N successive applications of MTF(m) take b0 to the target: solve 1-D by bisection on the composition f^N(b0) = target.
3. Each iteration:
   - y = MTF(m, x)
   - mask M = x (Intensity: the channel mean; Value: the channel max)
   - x ← x·M + y·(1 − M), so bright pixels are protected
4. Finally clip the shadows at the clip_fraction quantile and rescale.

Because the mask makes each step weaker than f, step 2's m is re-solved after a dry run on the background statistic only. That is cheap: it iterates on scalars until the actual bg after N masked steps matches the target within 1e-4 (design choice).

**LFHH algorithm (doc equations + design choices):**
1. The plane is mono, or L*/100.
2. An n×n grid of segments. Per segment: gmin = max(glb, p0.1) and gmax = min(lub, p99.9) (design choice: robust extremes, then the doc's bounds), and the mean μ_s.
3. Local β = β·(0.5 + μ_s)^−1? That rule is unknown (U14). The provisional choice is β_s = β·(1 + (0.5 − μ_s)), clamped to [0.5, 3].
4. Clustering: merge neighbouring segments whose (gmin, gmax) differ by < threshold, by averaging their parameters (U15).
5. The transfer per segment is the FHH equation with the chosen membership.
6. Per pixel, bilinearly interpolate the transfer outputs of the 4 nearest segment centres. This is the doc's "final interpolation procedure", the same idea as tiled CLAHE.
7. Star mask: out = x + (1 − mask)·(out − x).
8. A final HT to the target median: MTF solve.

**GHS UI helpers:**
- `ghs_preset`:
  - Initial: stretch 3.0, b 6, SP = background median, LP 0, HP 0.95.
  - Gentle: stretch 1.0, b 2, SP = bg median.
  - BoostFaint: stretch 1.5, b 10, SP = bg median + 1σ.

  All are design choices to tune on the Rosette.
- `ghs_luminance`: Y = luminance (`Image::luminance` channel-mean weights, matching `arcsinh_stretch`); k = GHS(Y)/Y; RGB × k; if any value > 1, rescale by the max (the same highlight protection as arcsinh).

**Constants:** all MAS and MS defaults come from the dump. The LFHH equations come from the doc. Everything else is a labelled design choice above.

**Data and dependencies:** none.

**Performance budget (16 MP RGB):**
- MAS full: ≤ 3 s (contrast recovery dominates).
- MAS without recovery: ≤ 0.6 s.
- AdaptiveStretch: ≤ 1.0 s.
- MaskedStretch 100 iterations: ≤ 4 s. Each iteration is one fused pass of 48 M values; rayon; ≈ 25 ms.
- LFHH 15×15: ≤ 1.0 s.
- GHS curve points: ≤ 1 ms, for redrawing every frame.

## 5. Oracle plan
Harness `research/oracle/tools/stretch.py`. Synthetic linear inputs, 128×96:
- `sky`: 0.02 + N(0, 0.002), plus a nebula Gaussian (σ 25 px, peak +0.05) and 40 stars (σ 1.2–3 px, peaks 0.05–0.9)
- RGB variant: channel backgrounds 0.020/0.022/0.025 and coloured stars
- `ramp` for curve read-out: each column a constant level, so the transfer curve is read directly
- `ramp+noise` for AdaptiveStretch

| Rung | Process | Isolates | Accept |
|---|---|---|---|
| M1 | MAS drc 0, recovery off, saturation off, mono | shadows clip (U2) and MTF target: should equal the HT (doc) | ≤ 1e-5 |
| M2 | M1 with aggressiveness 0, 0.35, 0.7, 1 | k(a) law | fit ≤ 1e-4 |
| M3 | drc 0.2/0.4/0.8, recovery off on ramp | compression law (U3) | fit ≤ 1e-3 |
| M4 | recovery on, scale 64/128/1024, intensity 0.5/1 on sky | U1 units, U4 | ≤ 1e-2, or a documented structural match (star FWHM, nebula contrast within 5 %) |
| M5 | RGB, saturation off | linked vs per-channel (U6) | ≤ 1e-4 |
| M6 | RGB, saturation amount/boost grid on the hue chart | U5 | gain curve ≤ 0.02 |
| A1 | AdaptiveStretch threshold 1e-3, 1e-2 on ramp+noise | curve vs the P/Q hypothesis (U7) | curve ≤ 1e-3 |
| A2 | protection on 0.01/0.08 | protection role | ≤ 1e-3 |
| A3 | ROI | ROI stats only | ≤ 1e-3 |
| S1 | MaskedStretch iterations 1, target 0.125, mask Intensity | single-step law (U8) | ≤ 1e-4 |
| S2 | iterations 10/100; mask Value; clip fraction 0/0.0005 | U9, U10 | ≤ 1e-3 |
| S3 | bg range 0–0.05 vs 0–0.03 | U11 | ≤ 1e-4 |
| F1 | LFHH script run headless (`-r=` with PJSR parameters, if the script accepts them; otherwise **no oracle**, record why) at grid 5, no cluster, global β, linear membership | per-segment FHH and interpolation | ≤ 1e-3 |
| F2 | local β; clustering 0.05; each membership | U13–U15 | ≤ 1e-2 |

Time-box: MAS M3/M4 two rounds each. Then ship the design-choice law if the real-data acceptance holds, and document the divergence.

GHS: no oracle (a third-party script whose equations are already implemented from its docs). Substitute: the existing `edit.rs` tests, plus new curve-point tests.

## 6. Tests
**Unit tests** (`src/stretch.rs`):
- `mas_drc_zero_equals_mtf`: with recovery off, ≤ 1e-6 vs `histogram_transform` with the same c0/m.
- `mas_background_hits_target`: the output sky median is within 0.005 of target_bg.
- `mas_keeps_star_profile`: the FWHM of a σ = 2 star after MAS (drc 0.4) is ≤ the FWHM after a plain MTF to the same background, by ≥ 10 %.
- `mas_recovery_increases_local_contrast`.
- `mas_saturation_boost_targets_low_chroma`.
- `adaptive_no_clipping_endpoints`: 0 → 0, 1 → 1, monotone.
- `adaptive_threshold_monotone_aggressiveness`: a lower threshold gives a higher median.
- `masked_stretch_reaches_target` (±0.003).
- `masked_stretch_star_core_not_saturated`: a peak of 0.9 maps to < 0.999 while a plain MTF to the same bg saturates it.
- `lfhh_linear_membership_matches_equation` (scalar check of doc eq. 5 at 5 points).
- `lfhh_normgauss_endpoints` (μ(gmin) → 0).
- `lfhh_no_segment_seams`: the max gradient across segment borders on a smooth ramp is ≤ 1.5× the interior.
- `lfhh_star_mask_protects`.
- `ghs_curve_points_monotone_and_endpoints`; `ghs_luminance_keeps_ratios` (R/G within 1e-4 where unclipped).
- `ghs_preset_sp_from_background`.
- `bad_input_errors_not_panics` (all NaN, 1×1, constant image, target 0, iterations 0).

**Oracle:** `tests/oracle_stretch.rs` (`#[ignore]`): `oracle_stretch_mas`, `_adaptive`, `_masked`, `_lfhh`.

**Real data** (`#[ignore]`):
- `realdata_p04_rosette_mas`: `result.fit`, then gradient removal, then star white balance, then MAS defaults. Accept:
  - Sky median 0.15 ± 0.01.
  - Median FWHM of the top-100 stars in the stretched result ≤ 0.9× that of the existing linked auto stretch at the same sky level.
  - Sky neutral: |R − G|, |B − G| medians ≤ 0.01.
  - Time ≤ 3 s.
  - Saves a PNG for a visual check against `RosetteNebulaPost.jpg`.
- `realdata_p04_m101_mas`: the M101 combine (batch masters into temp), then gradient, then MAS. Accept:
  - Galaxy core 99th percentile < 0.98 (not blown out).
  - Arm/sky contrast ≥ the auto stretch's.
  - Sky 0.15 ± 0.01.
- `realdata_p04_rosette_masked_stretch`: target 0.125 with 100 iterations. Sky within ±0.005; < 0.1 % of star pixels at ≥ 0.999. Time ≤ 4 s.
- `realdata_p04_adaptive_rosette`: threshold 1e-3. Monotone curve; sky median in [0.05, 0.3].
- `realdata_p04_lfhh_m101_l`: on the stretched M101 luminance with a star mask (`mask::star_mask`). The local contrast in 5 arm windows rises ≥ 15 %; no seams (as in the unit test, on real data).

## 7. Part A: engine deliverables
- New: `src/stretch.rs` with unit tests; `pub mod stretch;` in `src/lib.rs`.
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
- `tests/oracle_stretch.rs`, `research/oracle/tools/stretch.py`, `research/oracle/stretch.md`.

## 8. Part B: GUI, SPEC, ROADMAP
**Stretch step.** Gating per tool (design choice; today only "Sharpen stars" is gated on `!stretched()`, and all stretch cards stay visible):
- **Linear-only** (disabled once stretched, with the hint "Needs linear data: undo the stretch first"): Smart stretch (MAS, whose doc requires linear input), Masked stretch (designed as the first stretch), Adaptive stretch (its doc allows use on non-linear data too, but DarkField gates it for simplicity; `ponytail:` ungate if users ask).
- **Any state:** GHS (iterative passes are the normal workflow), Arcsinh, Levels, Curves, Auto stretch (unchanged from today).
- **Non-linear only:** LFHH (Finish step).

Cards:
1. **New top card "Smart stretch"** (`MultiscaleAdaptiveStretch`), placed above "Auto stretch" and marked *Recommended*.
   - Beginner: *Background brightness* (target 0.05–0.4, default 0.15).
   - Primary: "Stretch".
   - Advanced: aggressiveness, highlight compression (DRC), contrast recovery on/off + scale (px, logarithmic slider 8–1024) + intensity, colour boost on/off + amount + boost, and "Use blue box as background reference" via the existing `SelTarget::Background`.
   - Hint: "Stretches and keeps stars small and colourful. Needs colour-balanced linear data: do Background and Colour first."
2. **"Or choose a method" pills** (exist): add **Masked** and **Adaptive**, and keep Arcsinh / GHS / Levels / Curves.
   - **Masked stretch:**
     - Beginner: *Background brightness* (default 0.125).
     - Primary "Apply masked stretch". Advanced: iterations, clipping fraction, background range, mask type.
     - Hint: "Many small stretches that protect bright stars. Slower; best for star-rich fields."
   - **Adaptive stretch:**
     - Beginner: *Noise threshold* as a ×10ⁿ exponent spinner plus a 1–9.99 coefficient slider (the doc's control; the default renders as 1.00 × 10⁻³).
     - Primary "Apply adaptive stretch". Advanced: contrast protection toggle + value, ROI from the blue box, max curve points.
     - After applying, the curve is drawn in the card and a button "Open in Curves" copies it into the Curves tool.
3. **GHS card rework** (it exists):
   - **Live plot:** a 160 px tall painter showing the GHS curve (from `ghs_curve_points`, 256 pts) over the image histogram, from the existing `mini_histogram` data. SP, LP and HP are drawn as vertical markers, draggable on the plot.
   - **Preset pills:** Initial / Gentle / Boost faint (`ghs_preset`).
   - **Pick SP on image:** a click on the preview sets SP to the 5×5 median there (a new `SelTarget::Point`, or reuse Background with a 1-click small box).
   - **Colour mode:** Per channel (current) / Luminance (keeps colour).
   - **"Apply and continue":** the stretch is applied and the controls reset to stretch 0, so iterative GHS (the usual workflow) is one button per pass. The log lists every pass's parameters.
4. **Finish step, new card "Fuzzy local contrast"** (`LocalFuzzyHistogramHyperbolization`), non-linear only.
   - Beginner: *Strength* (β 1.0–1.6, default 1.1).
   - Primary "Enhance". Advanced: grid, clustering, glb/lub, local β, membership + its params, target median, and "Protect stars (use star mask)", default on.
   - Hint: "Strong local contrast for nebula structure. Reduce noise first; protect stars."

**`src/gui/mod.rs`:** add "MAS", "masked stretch" and "adaptive stretch" to `STRETCHING` and to the step-4 label list, so the Linear/Stretched state flips. This `gui/mod.rs` edit (and any GHS pick-SP input) lands after P25a Part B (RECONCILE §2). After P07a merges, swap the MAS large-scale step from the binned median to `denoise::median_transform` (RECONCILE row 40).

**SPEC.md:**
- New section "## Adaptive and multiscale stretches (`src/stretch.rs`)" after "Auto stretch", with MAS, AdaptiveStretch, MaskedStretch and LFHH (doc equations verbatim). Labelled.
- Extend the existing GHS text with the UI helpers, presets and luminance mode (design choice).

**ROADMAP:** Progress: "#32 + #2 rest: MAS, AdaptiveStretch, MaskedStretch, LFHH, GHS live curve/presets; MAS contrast recovery uses a binned-median large scale until P07 MMT". Remove "MaskedStretch, AdaptiveStretch and MAS" from "Deferred".

## 9. Acceptance
- [ ] ≥ 18 new unit tests green; the Windows check is clean.
- [ ] Oracle: M1, M5, S1 and S3 ≤ 1e-4; M2 ≤ 1e-4; A1–A3 and S2 ≤ 1e-3. M3, M4, M6 and F1–F2 matched or documented after the time-box. Unknowns answered in `research/oracle/stretch.md` (including the MAS scale-separation default conflict).
- [ ] Real-data numbers in §6 met on Rosette and M101; PNGs saved and referenced in the report.
- [ ] Beginner path: on both datasets, "Smart stretch" at defaults right after the Colour step gives a sky of 0.15 ± 0.01 and visibly smaller stars than "Auto stretch" (screenshots side by side).
- [ ] GHS card: the curve redraws ≤ 16 ms on a parameter drag (measured); presets and pick-SP work; Luminance mode keeps star colour.
- [ ] The stretch state label flips to Stretched after each new stretch.
- [ ] Click-through recorded (which pills and buttons, in order) on both datasets.

## 10. Risks and open questions
1. **Split candidate (controller decision).** MAS contrast recovery is a "variant of MultiscaleMedianTransform", and MMT is in P07 (wave 2). The options:
   - (a) Ship MAS now with the binned-median large-scale approximation (planned here), then swap in MMT when P07 lands.
   - (b) Split MAS into P04a (stretch + DRC + saturation) and P04b (contrast recovery, after P07).

   Recommendation: (a). It keeps the one-click beginner stretch in wave 1.
2. MAS, AdaptiveStretch and MaskedStretch internals are not documented, so their laws are hypotheses. The MAS doc text contradicts itself on the scale default (1024 vs 7 = 128 px). Risk: visual differences from PixInsight. Mitigation: the real-data acceptance is outcome-based (sky level, star size, no clipping), not pixel parity.
3. AdaptiveStretch cites a textbook section (Petrou & Petrou 2010, pp. 377–382) not available locally. Part A should consult the book if accessible (a published text is allowed), else rely on the oracle.
4. LFHH is a third-party script: run it only as a black box. Its PJSR parameter interface may not be scriptable headless, in which case F1/F2 become "no oracle possible" and the doc equations are the spec.
5. MaskedStretch community description sources:
   - https://pixinsight.com/tutorials/NGC7023-HDR/
   - https://www.lightvortexastronomy.com/tutorial-stretching-linear-images-to-non-linear.html
   - https://dokumen.pub/rbas-pixinsight-processes-reference-guide-pre-releasenbsped.html

   These are tutorials, not specs. The algorithm is labelled a hypothesis.
6. The GHS UI's pick-SP-on-image and draggable markers touch `src/gui/mod.rs` input handling. Coordinate with P25 (previews/before-after), which edits the same preview code later.
