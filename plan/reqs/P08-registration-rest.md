# P08 — Registration, the rest: interpolation set, surface-spline distortion, FFT registration (+ FeatureRegistration as split candidate)

> ROADMAP items: #12 rest, #42 · Wave: 2 · **Interpolation layer `src/interp.rs` is owned by P02 (wave 1); P08 consumes it and adds only Lanczos-5 + the registration Auto rule** · Effort: L · Depends on: P02 (`src/interp.rs`; P08 Part A starts after P02 Part A merges; RECONCILE row 15), builds on `src/stack.rs` `register`/`warp` · Parallel-safe with: P07. **Must land before P06 (drizzle reads `warp`/`Transform`) and before P09 milestone M5 (mixed-size lights need `warp_with`).** Depends on P02's `src/interp.rs` (frozen API in P02 §4).

## 1. Goal and user value
Three things the stacker still lacks against StarAlignment and the FFT/Feature registration scripts:
1. **Selectable interpolation** with PixInsight's documented kernels and clamping, so registration, rotation and resampling (P02) all use one tested sampler. Lanczos-3 stays the registration default; Cardinal quintic B-spline is the most accurate option for well-sampled data.
2. **Surface-spline distortion correction.** M101 at 1325 mm has corner residuals that a single homography can't remove (ROADMAP #12 "Deferred"). Wide fields and mosaics (P14) need it too.
3. **FFT / Fourier–Mellin registration** for frames where star registration fails: planetary, lunar, solar, star-poor, defocused and heavily nebular frames.

This is the Stack step: the batch wizard's registration options, plus a "Register frames" fallback that the batch uses automatically when star matching fails. Videos: stacking appears in 16/30 videos and StarAlignment with plate solving in 10 (ROADMAP "Findings"). Distortion correction and FFT registration are what the official 1.9.6 release notes added (FFTRegistration 2.1.0 adds distortion correction; `research/official-tutorials-and-releases.md` §1.9.6).

## 2. PixInsight reference (clean-room sources only)

### 2.1 Docs used
- `/Applications/PixInsight/doc/docs/InterpolationAlgorithms/InterpolationAlgorithms.html`: kernels, clamping and Auto selection. The equations are SVG glyphs; rendered with `qlmanage` (see `research-access` memory). The numbers below are read from the rendered equations.
- `/Applications/PixInsight/doc/scripts/FFTRegistration/FFTRegistration.html`: full algorithm, §1.1–1.7, plus parameters (§2.3).
- `/Applications/PixInsight/doc/scripts/FeatureRegistration/FeatureRegistration.html`: KAZE/SIFT features, PROSAC, patch refinement, distortion growth.
- `/Applications/PixInsight/doc/scripts/DistortionEvaluator/DistortionEvaluator.html`: the lattice, and the StarAlignment distortion-model file (a 46×46 displacement grid).
- `/Applications/PixInsight/doc/tools/FastIntegration/FastIntegration.html` §2.11: the Auto rule for registration.
- StarAlignment: **no local doc** (it is in the obsolete folder of the GitLab Reference-Documentation project, summarised in `research/official-docs.md` "StarAlignment (obsolete)"). Its parameters come from `research/oracle/process-parameters.md`.
- **Script sources are forbidden.** FFTRegistration, FeatureRegistration and DistortionEvaluator are PJSR scripts under `/Applications/PixInsight/src/scripts`. Implementers must not open them (RULES.md). Only the HTML docs above and black-box runs are allowed.

### 2.2 Parameters (verbatim from `research/oracle/process-parameters.md`)
StarAlignment (relevant subset):
```
distortionModel = ""
undistortedReference = false
rigidTransformations = false
distortionCorrection = false
distortionMaxIterations = 20
distortionMatcherExpansion = 1
recursiveSplines = false
rbfType = 0
maxSplinePoints = 4000
splineOrder = 2
splineSmoothness = 0.004999999888241291
splineOutlierDetectionRadius = 160
splineOutlierDetectionMinThreshold = 4
splineOutlierDetectionSigma = 5
matcherTolerance = 0.05000000074505806
ransacTolerance = 1.899999976158142
ransacMaxIterations = 2000
maxStars = 0
pixelInterpolation = 10
clampingThreshold = 0.30000001192092896
linearClampingThreshold = 0.30000001192092896
generateDistortionMaps = false
DDMThinPlateSpline = 0
DDMVariableOrder = 1
DDMMultiquadric = 2
ThinPlateSpline = 3
VariableOrder = 4
NearestNeighbor = 0  Bilinear = 1  BicubicSpline = 2  BicubicBSpline = 3  Lanczos3 = 4  Lanczos4 = 5  Lanczos5 = 6
MitchellNetravaliFilter = 7  CatmullRomSplineFilter = 8  CubicBSplineFilter = 9  Auto = 10  CardinalQuinticBSpline = 11
```
Rotation / Resample / DynamicCrop (P02 uses these). **Their enum numbering differs from StarAlignment** (no Lanczos-5):
```
interpolation = 9   clampingThreshold = 0.3   smoothness = 1.5
NearestNeighbor = 0 Bilinear = 1 BicubicSpline = 2 BicubicBSpline = 3 Lanczos3 = 4 Lanczos4 = 5
MitchellNetravaliFilter = 6 CatmullRomSplineFilter = 7 CubicBSplineFilter = 8 Auto = 9 CardinalQuinticBSpline = 10
```
FFTRegistration parameters (doc §2.3; it is a script, so there's no PJSR process block):

| Parameter | Default | Range |
|---|---|---|
| Transformation | Translation, rotation and scale | translation / +rotation / similarity / affine / projective |
| Reduction | 1:4 | 1:1–1:4; never below 1024 px largest side |
| Small scale σ_S | 1 px | 0.5–4 |
| Large scale σ_L | 8 px | ≥ 2σ_S, ≤ 64 |
| Maximum scale ratio | 2 | 1.05–4 |
| Minimum quality | 10 | — |
| Dynamic range compression | on | — |
| Clip single-pixel defects | on | — |
| Full resolution refinement | on (forced for affine/projective) | — |
| Tile size | 256 | 128 / 256 / 512 |
| Distortion correction | off | — |
| Spline smoothness | 0.01 | 0–1 |
| Interpolation | Lanczos-3 | — |

### 2.3 Interpolation as documented (doc §3–§8; constants read from the rendered equations)
- **Kernels** (doc Table 3):
  - Nearest (box)
  - Bilinear (triangle, 2×2)
  - Bicubic spline: Keys with a = −1/2, 4×4, clamped. The current `Interp::Bicubic` already uses this kernel (Catmull-Rom = Keys a = −1/2).
  - Bicubic B-spline: cubic B-spline used directly on the samples, 4×4, no prefilter, so it smooths.
  - Lanczos-3/4/5: 6×6, 8×8, 10×10, normalised and clamped.
  - Mitchell–Netravali, Catmull-Rom and cubic B-spline *filters*: the (B, C) family. Mitchell–Netravali is B = C = 1/3, Catmull-Rom is (0, 1/2), cubic B-spline is (1, 0). The kernel is evaluated on a scaled abscissa `s = W/(r+½)` with W = 2 and r ≥ 2, and the weights are normalised by their sum.
  - Cardinal quintic B-spline: recursive prefilter with poles z₁ = −0.43057 and z₂ = −0.04310, gain 120, forward `c⁺ₖ = fₖ + z c⁺ₖ₋₁` and backward `c⁻ₖ = z(c⁻ₖ₊₁ − c⁺ₖ)`, mirrored extension. Then a 6×6 quintic B-spline basis. Poles: Unser, Aldroubi & Eden 1993 (cited by the doc).
- **Lanczos moment correction** (doc eq. 4): `w′(k) = w(k) + a + b(k − d)`, where a and b solve the 2×2 system that forces Σw′ = 1 and centroid = d. Our current code only normalises the sum, which leaves a centroid bias of up to 0.020 px (doc Table 1).
- **Clamping**: threshold c ∈ [0,1], default 0.3.
  - *Bicubic* (per 1-D pass): `f12 = C1p1 + C2p2`, `f03 = C0p0 + C3p3`. If `−f03 < c·f12`, then f = f12 + f03. Otherwise f = f12/(C1 + C2), which is linear interpolation between the two central samples.
  - *Lanczos*: separate positive and negative sums s⁺, s⁻ and weights w⁺, w⁻; r = s⁻/s⁺.
    - r ≥ 1: f = s⁺/w⁺
    - c < r < 1: f = (s⁺ − k s⁻)/(w⁺ − k w⁻), with k = 1 − ((r − c)/(1 − c))²
    - r ≤ c: f = (s⁺ − s⁻)/(w⁺ − w⁻)
  - *Cardinal quintic*:
    - Floor: `f = max(f, m − c(M − m))`, where m and M are the minimum and median of the 6×6 window.
    - Ceiling: `f = min(f, f_b + d_x(1−d_x)/2·q_x + d_y(1−d_y)/2·q_y + k_p·max(0, −Δmin − k_s·max(0, Δmax)))`, with k_s = 0.35 and k_p = 0.7.
    - f_b is the bilinear value of the cell. q_x and q_y are the largest negative second differences of the cell pixels per axis (0 if none). Δmin and Δmax are the smallest and largest second differences over both axes.
  - **Threshold exactly 1 disables clamping in StarAlignment** (all algorithms, doc §6.3). In the geometry tools (Rotation/Resample) a threshold of 1 still clamps in the extreme case (negative contribution ≥ positive), and for bicubic and quintic 1 does not disable it (doc Fig. 8 note). DarkField: `clamp: None` = off.
- **Range clipping** (doc §5.3): every value is constrained to the sample range ([0,1] for float images).
- **Boundary rules** (doc §5.1): replicate for nearest and bilinear (and bicubic vertically); mirror-with-repeat for the cubic filters (and bicubic horizontally); mirror-without-repeat for Lanczos and quintic. Registration instead fills outside the image with a constant (0).
- **Auto**:
  - Geometry tools: radii `r_x = ⌊σ f_x⌋`, `r_y = ⌊σ f_y⌋` with smoothness σ = 1.5 (range 1–5). For a reduction with a radius > 2, use Mitchell–Netravali with those radii; otherwise use bicubic spline.
  - StarAlignment and FastIntegration: `r = max(2, ⌈1.2·‖H(1,1) − H(0,0)‖/√2⌉)`. Use the cubic B-spline filter if r > 4, Mitchell–Netravali if r > 2, otherwise Lanczos-3.
- **Doc reference numbers to reproduce** (Table 5: rotation by 1.5°, Gaussian PSF FWHM 3 px, 512², 150 stars, clamping 0.3). RMS error (eqn_0127–0137, rendered): nearest 4.9e-3, bilinear 1.6e-3, bicubic 4.5e-4, bicubic B-spline 2.7e-3, Lanczos-3 1.4e-4, Lanczos-4 3.9e-4, Lanczos-5 6.5e-4, Mitchell–Netravali r=2 1.7e-3, Catmull-Rom r=2 6.7e-4, cubic B-spline filter r=2 3.9e-3, quintic 2.6e-5 (unclamped Lanczos-4/5: 7.6e-5 / 4.9e-5). Max error: nearest 0.259, bilinear 0.110, bicubic 0.031, Lanczos-3 0.005, quintic 0.002. Centroid error: bilinear 0.0018, bicubic 0.0012, Lanczos-3 0.0026 px. FWHM ratio: bilinear 1.045, cubic B-spline filter 1.141, Lanczos-3 1.002, quintic 1.000. Clamping cost (Table 4, FWHM 1.8 px): rms bicubic 1.35e-3 → 1.42e-3 with c = 0.3; Lanczos-3 8.07e-4 → 7.66e-4; quintic 6.44e-4 → 6.29e-4. Noise preserved (Table 7): Lanczos-3 88.6 %, quintic 92.0 %, bicubic 81.8 %, bilinear 67.1 %. These are **DarkField's acceptance numbers** (§6), not oracle runs.

### 2.4 FFT registration as documented (FFTRegistration doc §1, constants from the rendered equations)
1. **Feature image.**
   - Take the mean of the channels. Fill artificial zero regions by normalised convolution `f̃ = (g_{σf} * (m f))/(g_{σf} * m)` with σ_f = 2σ_L (Knutsson & Westin 1993).
     - Regions count as artificial when the 0.1 % quantile of the valid pixels exceeds 5·max(σ_n, Δ). Δ is the smallest difference between distinct values.
   - Clip single-pixel defects: replace with the max or min of the 8 neighbours when a pixel is more than kσ_n beyond them, k = 5.
   - Band-pass: `d = g_{σS} * f − g_{σL} * f`. σ_n = 1.4826·MAD.
2. **Working images.** Average-bin by the reduction factor b (default 4), decreasing b toward 1 while `max(w,h)/b < 1024` (images are never reduced below 1024 px). When binned, compress: `d̂ = asinh((d − μ_d)/(3σ_d))`. Apodise T = ⌊min(w,h)/10⌋ edge rows and columns with `a(t) = ½ − ½cos(π(t+½)/T)`.
3. **Phase correlation** (Kuglin & Hines 1975): `r = F⁻¹{ G F* / (|G F*| + ε) · e^{−|ω|²/2σ_ω²} }` with σ_ω = 0.2 (0.25 in the log-polar step).
   - Sub-pixel peak by a 3-point Gaussian fit `δ = ½(ln r₋ − ln r₊)/(ln r₋ − 2ln r₀ + ln r₊)`, or a parabola if any value is ≤ 0 (Foroosh et al. 2002).
   - Quality `q = (r_max − r̄)/σ_r`, excluding an 11×11 box around the peak.
4. **Fourier–Mellin** (Reddy & Chatterji 1996).
   - Embed in a square of 2× the largest side. Log amplitude `A = ln(1 + |F|/med|F|)`, resampled bilinearly onto a log-polar grid: angles φ_j = πj/n_φ over [0, π) with n_φ ≥ the largest working dimension; radial frequencies 0.025–0.45 cycles/px, n_ρ ≈ n_φ/2.
   - Subtract each radius's mean over angle and divide by its standard deviation. Hann window on the radial axis.
   - Phase correlate and take 3 peaks more than 3 samples apart: θ = πy/n_φ, s = e^{−xΔρ}, θ ∈ [−π/2, π/2), |ln s| ≤ ln(max ratio).
5. **Hypotheses.** Identity plus each candidate and its 180° twin, at most 7. Each is resampled bicubically and its translation phase-correlated. Score = quality, ×1.1 for identity.
   - Stop early when best ≥ 50 and ≥ 4× the best rival that differs by > 0.02 rad or 1 % in scale.
   - Re-measure the residual rotation and scale. Apply them if the angle is < 0.05 rad, then measure the translation again.
6. **Full-resolution refinement.**
   - Tiles of the tile size (≤ ¼ of the smallest side; at least 3×3, at most 100 tiles), with a margin, Hann-windowed. Discard tiles that are > ¼ artificial.
   - Per tile: resample with the current transform and phase-correlate. Fit a quadratic surface to ln r over 3×3; the information matrix is the normalised negated Hessian.
   - Drop tiles that are < 75 % covered or have quality < 8.
   - Weighted least squares. Rigid and projective transforms use Gauss–Newton. Outliers are rejected with robust Chauvenet (Maples et al. 2018), in the information metric.
   - At most 3 iterations, until the change is < 0.02 px.
   - Distortion: a recursive point surface spline of the tile displacements, with smoothness 0.01.
7. **Convention.** The FFT doc's matrix maps reference → target pixels. DarkField's `Transform` maps target → reference (`stack.rs` doc comment). The fft module must return DarkField's convention: invert at the boundary.

### 2.5 Surface-spline distortion (StarAlignment parameter names + DistortionEvaluator doc + literature)
- The model is the global transform plus a thin-plate spline of the residual displacements (`rbfType = 0` DDMThinPlateSpline; `splineOrder = 2`). TPS: Bookstein 1989, *Principal Warps*, IEEE TPAMI 11(6), doi:10.1109/34.24792. Smoothing (regularised) TPS: λ = `splineSmoothness` 0.005.
- It is grown iteratively: predict all stars → match within the tolerance (× `distortionMatcherExpansion`) → reject outliers → refit, up to `distortionMaxIterations` = 20 (FeatureRegistration doc §2.6 describes the same growth loop and "local sparsity outlier rejection").
- **Unknown, to be found by the oracle** (§5):
  - U1: the TPS energy scaling, i.e. what λ = 0.005 means in pixel units.
  - U2: how `splineOutlierDetectionRadius` 160, `…MinThreshold` 4 and `…Sigma` 5 combine.
  - U3: what `maxSplinePoints` 4000 does: subsample or cap.
  - U4: whether `recursiveSplines` changes results on smooth distortions.

### 2.6 FeatureRegistration (doc only; see §3 Out)
KAZE (Alcantarilla et al. 2012) and/or SIFT (Lowe 2004) features, ratio test 0.8, mutual nearest neighbour, rotation/scale histogram vote, PROSAC (Chum & Matas 2005), 32 px patch phase-correlation refinement, 8000 max features, tolerance 2 px, model fallback at 80 % inliers. The doc itself says "Not for deep-sky images".

## 3. Scope
**In** (milestones, in order):
1. **M1 — registration on P02's interpolation layer** (`src/interp.rs` is created by P02 in wave 1; API `Algo`, `InterpOpts`, `Plane`, `transform`, `resolve_auto`, see P02 §4 Module 1):
   - add `Algo::Lanczos5` (registration/FastIntegration only, doc §4.7) and `pub fn resolve_auto_registration(opts, h: &Transform-like Jacobian) -> Algo` (StarAlignment rule, §2.3). These are the only edits P08 makes to `interp.rs`; additive.
   - re-implement `stack::warp` on `interp::transform` (signature kept), add `stack::warp_with` (explicit output size, optional distortion, full `InterpOpts`)
   - keep today's NaN/no-data semantics (`fill: None`); final range clip to the source plane's [min, max] (decision recorded here, P02 §4 leaves it to P08)
   - verify P02's kernels against the doc tables (Table 5/7 tests live here, §6) — if P02 already ships them, these tests move to P02 and P08 only runs them
2. **M2 — distortion** (`src/distortion.rs`):
   - smoothing TPS fit to matched star residuals, with the iterative grow/reject loop
   - evaluation through a coarse displacement grid
   - `stack::register_distorted` returns a `Distortion`; `stack::warp_with` accepts one
   - export and import of the 46×46 displacement-grid model (DistortionEvaluator doc §2.4)
3. **M3 — `src/fftreg.rs`**:
   - translation, rigid and similarity by phase correlation and Fourier–Mellin
   - full-resolution tile refinement for affine and projective
   - tile-based distortion through M2's spline
4. **M4 — batch fallback**: when `stack::register` fails for a light, try `fftreg::register`, log which method was used, and drop the frame only if both fail. A one-line change in `batch.rs` (§7 table).
5. **M5 — RegParams plumbing**: `clamp`, `distortion` and `fft_fallback` options for the GUI (Part B).

6. **M6 — FeatureRegistration (split candidate; build here only if D2 = "keep")**, `src/featreg.rs`:
   - Doc steps (FeatureRegistration doc §2): mean of channels; fill artificial zeros (reuse `fftreg`'s normalised convolution); clip single-pixel defects (k = 5); working image reduced (default 1:2, never < 1024 px), noise-normalised and asinh-compressed.
   - Detector: **SIFT only** first (DoG extrema, Lowe 2004, IJCV 60:91–110, as cited by the doc); KAZE (Alcantarilla et al. 2012, ECCV, nonlinear diffusion) deferred.
   - Descriptor: 4×4×8 gradient-orientation histogram, rotation-normalised (Lowe 2004). Spatial quota: max features 8000 spread over a 8×8 cell grid (design choice for the doc's "quota").
   - Matching: exact nearest neighbour, ratio test 0.8, mutual best (doc); rotation/scale-difference histogram vote keeps the dominant peak (doc; bins 10°, 0.1 in log2 scale, design choice).
   - Estimation: PROSAC (Chum & Matas 2005) ordered by ratio score, tolerance 2 px (working image), models similarity / affine / projective (default projective) with the doc's fallback to the next simpler model when it explains ≥ 80 % of the inliers.
   - Refinement: 32 px patches at inliers, phase correlation (reuse `fftreg` tile code), weighted LSQ with robust Chauvenet, iterate until steady (≤ 3).
   - Mirror images: retry with the horizontally flipped target (doc).
   - API: `pub struct FeatParams { model, reduction: usize /*2*/, max_features: usize /*8000*/, ratio: f32 /*0.8*/, tolerance: f32 /*2*/, refine: bool, patch: usize /*32*/, mirror: bool, distortion: Option<f32> }` and `pub fn register(reference: &Image, target: &Image, p: &FeatParams) -> Result<FftResult, String>` (same result type as fftreg).
   - Tests: `feat_similarity_large_rotation_scale` (lunar-like texture, 120°, scale 1.6: corner error ≤ 0.2 px), `feat_partial_overlap_30pct` (similarity found), `feat_mirror` (flipped target registered), `feat_rejects_featureless` (flat noise → Err). Oracle: FeatureRegistration headless on the same pairs if script execution works (same time-box as FFT); else known truth.
   - Out even in M6: mosaic frames mode, layer detection, KAZE, multiscale blending.

**Out / deferred:**
- **FeatureRegistration as a full tool (KAZE/SIFT + PROSAC + mosaic frames)** unless D2 = "keep"; M6 above is the executable core spec either way. It is its own large engine (nonlinear diffusion scale space, descriptors, matching, layer detection, mosaic frames), and its doc says it is not for deep-sky. **Recommend splitting it into its own package in wave 6 (with P17 comets/planetary)**, reusing M3's tile refinement and M2's spline.
- Mosaic frame adaptation and union canvas: P14.
- Drizzle data (`.xdrz`): P06 consumes `Transform` and `Distortion` directly.
- Recursive splines and the variable-order and multiquadric RBFs (`rbfType` 1, 2): add when the oracle shows a difference (U4).
- 8/16-bit tabulated filter tables: DarkField is f32-only. Kernels are evaluated directly, or from a 4096-node f64 table if profiling demands it (`ponytail:` note).
- FFTRegistration's "integrated image" and project/cache features: the batch already integrates.

## 4. Design

### 4.1 Frozen public API (stubs on day 1 so P06/P09/P14 can compile against them)
```rust
// src/interp.rs — OWNED BY P02 (see P02 §4 Module 1). P08's additive edits only:
//   enum Algo { …, Lanczos5 }            // registration-only order (doc §4.7)
pub fn resolve_auto_registration(opts: &InterpOpts, jac: [f64; 4] /* local Jacobian of reference→target at the image centre */) -> (Algo, usize, usize);
//   r = max(2, ⌈1.2·‖H(1,1) − H(0,0)‖/√2⌉): r > 4 → CubicBSplineFilter, r > 2 → MitchellNetravali, else Lanczos3 (doc §8.1)

// src/stack.rs — changed (see table §7)
pub use crate::interp::{Algo as InterpAlgo, InterpOpts};
/// Kept for source compatibility (gui/steps.rs:167, RegParams.interp). Maps 1:1 onto interp::Algo.
pub enum Interp { Bilinear, Bicubic, #[default] Lanczos3, /* new */ Nearest, BicubicBSpline, Lanczos4, Lanczos5,
                  MitchellNetravali, CatmullRomFilter, CubicBSplineFilter, CardinalQuintic, Auto }
impl Interp { pub fn algo(self) -> crate::interp::Algo; }
pub struct RegParams { pub model: Model, pub max_stars: usize, pub tolerance: f32, pub iterations: usize, pub interp: Interp,
    /* new, all with Default: */ pub clamp: Option<f32> /*Some(0.3)*/, pub distortion: Option<crate::distortion::SplineParams>, pub fft_fallback: bool /*true*/ }
/// Unchanged signature. Now: interp::transform with the transform's inverse, same size as `img`, clamp 0.3, fill None.
pub fn warp(img: &Image, t: &Transform, interp: Interp) -> Image;
/// New: full control, optional distortion, explicit output geometry (mixed-size lights P09 M5; drizzle P06; P14).
pub fn warp_with(img: &Image, t: &Transform, d: Option<&crate::distortion::Distortion>, out_w: usize, out_h: usize, opts: &InterpOpts, algo: Interp) -> Image;
/// New: global registration then distortion growth (M2). `Registration` struct is NOT changed.
pub fn register_distorted(refs: &[Star], tgt: &[Star], p: &RegParams) -> R<(Registration, Option<crate::distortion::Distortion>)>;

// src/distortion.rs — new
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineParams { pub smoothness: f32 /*0.005*/, pub max_points: usize /*4000*/, pub max_iterations: usize /*20*/,
    pub outlier_radius: f32 /*160*/, pub outlier_min: f32 /*4*/, pub outlier_sigma: f32 /*5*/, pub matcher_expansion: f32 /*1*/ }
/// Displacement field on the **reference** pixel grid: for a reference pixel p, the source (target) coordinate is
/// T⁻¹(p) + D(p) (target pixels). This is the inverse-mapping form `warp_with` needs, and matches the FFT/Feature
/// docs ("global transformation plus the displacement of the distortion model", reference → source).
/// P06 (drizzle, forward mapping target → reference) obtains the forward field by `Distortion::invert(&self, t)`
/// (fixed-point iteration on the grid, 5 iterations, design choice).
#[derive(Clone, Debug, PartialEq)]
pub struct Distortion { pub grid_step: usize, pub gw: usize, pub gh: usize, pub dx: Vec<f32>, pub dy: Vec<f32> }
impl Distortion {
    pub fn at(&self, x: f64, y: f64) -> (f64, f64);           // bicubic on the grid
    pub fn rms(&self) -> f32; pub fn max(&self) -> f32;          // for logs / diagnostics (P09 #43)
    pub fn invert(&self, t: &crate::stack::Transform) -> Distortion;  // forward field for P06
    /// DistortionEvaluator/StarAlignment "distortion model" text: 46×46 grid (doc §2.4). Format: DarkField's own CSV.
    pub fn to_csv(&self, w: usize, h: usize) -> String; pub fn from_csv(s: &str) -> Result<Distortion, String>;
}
pub fn fit_tps(ctrl: &[((f64, f64), (f64, f64))], smoothness: f32, w: usize, h: usize) -> Result<Distortion, String>;

// src/fftreg.rs — new
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FftModel { Translation, Rigid, Similarity, Affine, Projective }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FftParams { pub model: FftModel, pub reduction: usize /*4*/, pub small_scale: f32 /*1*/, pub large_scale: f32 /*8*/,
    pub max_scale_ratio: f32 /*2*/, pub min_quality: f32 /*10*/, pub compress: bool, pub clip_defects: bool,
    pub refine: bool, pub tile: usize /*256*/, pub distortion: Option<f32> /*smoothness 0.01*/ }
pub struct FftResult { pub transform: crate::stack::Transform /* target→reference, DarkField convention */,
    pub quality: f32, pub tiles_used: usize, pub rms: f32, pub distortion: Option<crate::distortion::Distortion> }
pub struct FftReference { /* prepared feature images + spectrum of the reference (doc: prepared once) */ }
pub fn prepare(reference: &Image, p: &FftParams) -> Result<FftReference, String>;
pub fn register(r: &FftReference, target: &Image, p: &FftParams) -> Result<FftResult, String>;
/// Minimal complex FFT (radix-2 on zero-padded power-of-two sizes), 2-D via rows+columns, rayon over rows.
pub(crate) fn fft2(re: &mut [f32], im: &mut [f32], w: usize, h: usize, inverse: bool);
```

### 4.2 Algorithm notes and constants

| Item | Value | Label |
|---|---|---|
| Kernels, clamps, poles, k_s, k_p, Auto thresholds | §2.3 | doc |
| Lanczos weights | sinc·sinc(x/n), moment-corrected | doc eq. 4 |
| Kernel evaluation | direct (f32 sinc); optional 4096-node f64 table | design choice (doc tabulates; values agree to < 1e-6) |
| Registration out-of-image | NaN (today's semantics, integration skips NaN) | design choice (doc fills 0; NaN is DarkField's no-data) |
| Footprint test | a footprint that leaves the image gives NaN for registration; `sample_extended` uses the doc's boundary rules | design choice / doc |
| Final range clip | to the source plane's [min, max], not [0,1], so Siril float data > 1 survives | design choice (doc clips to the sample range) |
| Existing 2×2 neighbour clamp in `warp` | **removed**; replaced by the doc clamping + range clip | doc. Must keep `oracle_registration` within 10 % (§9). Changes test `warp_lanczos_accurate_clamped_and_nan_outside` (see §7) |
| TPS | smoothing TPS, `(K + λ·n·I)c + P a = v`, solved densely with f64 LU per axis | Bookstein 1989 + Wahba-style smoothing; λ scaling = [oracle] U1 |
| TPS points | ≤ `max_points`, thinned to at most 1 per 32×32 px cell (brightest kept) then capped at 1500 | design choice, `ponytail:` dense O(n³) solve; upgrade to a compactly supported RBF or tiled TPS if > 1500 points are needed |
| Grid evaluation | spline evaluated every 8 px, bicubic between nodes | design choice. Test: < 0.01 px error vs direct evaluation on a 5 px barrel field |
| Outlier rule | reject a pair if its residual > max(`outlier_min`·median local residual, `outlier_sigma`·σ_local) within `outlier_radius` | design choice placeholder until [oracle] U2 |
| Growth loop | predict all detected stars (up to 2000) → mutual nearest within tolerance·expansion → reject → refit; stop when the inlier set is unchanged or after 20 iterations | doc (FeatureRegistration §2.6) + StarAlignment param |
| FFT | own radix-2, zero-padded to a power of 2 | design choice (no new dependency; see §10 D1) |
| FFT constants | σ_ω 0.2/0.25, k = 5, quality box 11, early stop 50/×4, 0.02 rad, 1 %, tile quality 8, coverage 75 %, 3 iterations, 0.02 px | doc |
| Robust Chauvenet | Maples et al. 2018, ApJS 238, 2 (cited by the doc) | doc reference |

### 4.3 Data dependencies
None. Test fixtures are synthetic. The real-data tests read M101 and Rosette read-only.

### 4.4 New dependencies
None. An FFT crate (`rustfft`, MIT/Apache, pure Rust) is the fallback only if the own FFT misses the performance budget. That would need a written justification per RULES.md.

### 4.5 Performance budget (16 MP RGB, M5 Pro, release)

| Operation | Budget |
|---|---|
| `warp` Lanczos-3 | ≤ 1.2 s (today about 1 s, so moment correction must not regress it by more than 20 %) |
| Quintic | ≤ 1.0 s including prefilter |
| Bicubic | ≤ 0.5 s |
| Distortion fit (≤ 1500 points) | ≤ 1.5 s |
| Grid-based distortion warp | ≤ 10 % over the plain warp |
| `fftreg::register`, similarity, reduction 4 | ≤ 2 s per frame after `prepare`; `prepare` ≤ 2 s |
| Refinement with 100 tiles of 256 px | ≤ 3 s |

## 5. Oracle plan
Harness: `research/oracle/tools/` pattern, one PixInsight launch per ladder. Inputs are synthetic XISF; outputs are compared in Rust (`tests/oracle_interp.rs`, `tests/oracle_distortion.rs`, `tests/oracle_fftreg.rs`, all `#[ignore]`). Process enum codes come from `StarAlignment.prototype.<Name>` (memory lesson) and are not guessed.

**Interpolation (`oracle_interp`).** Tool: `Rotation` (angle 1.5°, `optimizeFast = false`) and `Resample` on a 256² image: an isolated bright pixel plus a 3 px FWHM Gaussian field plus pure noise.
- R1: each kernel with clamping effectively off. The geometry tools can't fully disable it, so R1 uses (a) StarAlignment with `clampingThreshold = 1` on a pure-shift target (reference = shifted copy; read the `_r` output), and (b) Rotation on a smooth band-limited image (sinusoid sum, no isolated peaks) where no clamp triggers. Compare interior pixels. Target max |Δ| ≤ 1e-5 for nearest, bilinear, bicubic, B-spline and Lanczos-3/4. Questions: do the Rotation centre and pixel-centre conventions match ours?
- R2: clamping 0.3 on the isolated-pixel image. Bicubic and Lanczos ≤ 1e-5. Quintic floor and ceiling ≤ 1e-4.
- R3: cubic filters under `Resample` 1:4. Mitchell–Netravali and Catmull-Rom ≤ 1e-4 (radius rule ⌊σf⌋).
- R4: Auto on Resample 0.5× and 0.2×: the selected algorithm is identified by matching outputs.
- R5: the border band (3 px), checking the doc boundary rules with `sample_extended`. ≤ 1e-5.
- **Question for P02:** Rotation's output canvas size and fill. Owned by P02, not this package.

**Distortion (`oracle_distortion`).** StarAlignment with `distortionCorrection = true`, defaults otherwise, on 1024² synthetic frames with a known barrel field (k₁ giving 4 px at the corners) plus rotation 0.7°.
- DL1: compare corner ground-truth error: ours vs PixInsight's registered output (star centroid residuals per 128 px cell).
- DL2: smoothness 0.005 vs 0.05 vs 0.5, to infer λ scaling (U1) from residual flattening.
- DL3: plant 5 % false matches clustered in one corner and see which survive (U2).
- DL4: `maxSplinePoints` 100 vs 4000 (U3).
- DL5: `recursiveSplines` on/off (U4).
- Targets: median cell residual within 20 % of PixInsight's; corner ground-truth error ≤ 0.15 px (no-distortion projective today: about 4 px on this field).

**FFT (`oracle_fftreg`).** The FFTRegistration script is runnable headless via `-r=` with its parameters (doc §2.5 "Execution modes": instance without dialog). If headless runs fail, there is no oracle, and we fall back to known-truth synthetics (below) with the doc's accuracy figures as targets.
- F1: lunar-like texture (fractal noise plus craters), shift + 37° + scale 1.15.
- F2: 180° meridian flip, deep-sky.
- F3: defocused star field (donuts) where `stack::register` fails.
- F4: projective with refinement.
- Compare the recovered transform at the four corners vs truth and vs PixInsight. Target: ours ≤ max(1.2 × PixInsight's error, 0.05 px).

**No oracle possible:** the doc measurement tables (Table 5, Table 7) are reproduced as **known-truth tests** (§6), because exact truth is analytic.

## 6. Tests

**Unit tests** (in each module, `cargo test --release`):
- Kernel-level tests (partition of unity, interpolating samples, quintic prefilter, clamp formulas) are **P02's**; P08 adds only the registration-level ones below and the doc-table reproductions (if P02 doesn't already ship them).
- `lanczos5_partition_of_unity`: Lanczos-5 (moment-corrected) reproduces a constant to 1e-6 and a linear ramp to 1e-5 at 51 phases (doc §3.2).
- `lanczos_clamp_isolated_pixel`: unclamped undershoot ≥ 10 % of the peak (doc: 13 %); with c = 0.3, undershoot ≤ 1e-6 (doc Fig. 8).
- `quintic_clamp_floor_ceiling_isolated_pixel`: clamped profile flat beyond ±1 px (doc Fig. 8).
- `table5_rotation_accuracy`: 512², 150 Gaussian stars at FWHM 3, rotated 1.5° analytically. RMS error within ±30 % of the doc's values (Lanczos-3 1.4e-4, bicubic 4.5e-4, bilinear 1.6e-3, Mitchell–Netravali 1.7e-3, quintic 2.6e-5, nearest 4.9e-3; image peak normalisation as in the doc: 150 stars, background constant, values in [0,1]) and the same ordering; FWHM ratio within ±0.01 of the doc (bilinear 1.045, quintic 1.000). If absolute values disagree only by a common factor (unknown star amplitudes), accept matching ratios to Lanczos-3 within ±30 % and record the factor.
- `table7_noise_preserved`: pure Gaussian noise 1024² rotated 1.5°. Noise kept within ±1.5 points of the doc: Lanczos-3 (no clamp) 89.2, quintic 92.0, bicubic 81.8, bilinear 67.1, Mitchell–Netravali r = 2 54.6.
- `auto_registration_rule`: `resolve_auto_registration` picks Lanczos-3 at scale 1.0, Mitchell–Netravali at 0.4, cubic B-spline filter at 0.2.
- `warp_compat`: the existing `stack.rs` tests `warp_lanczos_accurate_clamped_and_nan_outside` and `warp_nan_and_horizon_stay_local` (lines ~833–905) keep their assertions: smooth-field accuracy < 1e-3, hot pixel on black stays in [0,1] for Bilinear/Bicubic/Lanczos3 (now guaranteed by the range clip to the plane's [min,max] instead of the 2×2 clamp), 30 px shift leaves columns 0–29 NaN, NaN footprint stays within ±4 px, horizon ghost NaN. The only permitted edit: if the doc's footprint/boundary rule changes the NaN border width, update the `border` margin in `warp_nan_and_horizon_stay_local` and say so in the report. The test name is renamed `warp_lanczos_accurate_range_clipped_and_nan_outside`.
- `warp_with_bigger_canvas`: a 100×80 image warped into 120×90 with a shift. Uncovered pixels are NaN; covered pixels match.
- `tps_exact_interp_and_smoothing`: λ = 0 reproduces control points ≤ 1e-6 px; λ large tends to affine.
- `distortion_recovers_barrel`: 600 stars, barrel field of 4 px at the corners. After `register_distorted`, corner ground-truth error ≤ 0.1 px (projective alone ≥ 1 px).
- `distortion_rejects_false_matches`: 5 % planted outliers change corner error by ≤ 0.05 px.
- `distortion_csv_roundtrip`.
- `fft_roundtrip`: `fft2` forward plus inverse equals the identity to 1e-5. Delta impulse gives a flat spectrum.
- `fft_translation_subpixel`: shift (13.37, −7.81) on a texture. Error ≤ 0.02 px.
- `fft_similarity_any_angle`: angles −170…170 in 20° steps, scale 0.6…1.8. Angle ≤ 0.1°, scale ≤ 0.3 % (doc: 0.5° / 1 %).
- `fft_meridian_flip_star_field`: picks the correct 180° twin.
- `fft_artificial_borders_ignored`: target with 15 % zero border. No zero-displacement lock.
- `fft_rejects_noise`: two pure-noise frames give Err ("quality below minimum").
- Edge cases for every public function: 1×1, empty, NaN plane, mono and RGB, invalid params (clamp outside [0,1], smoothness outside [1,5], tile not in {128, 256, 512}) return Err, never panic.

**Oracle tests:** `oracle_interp`, `oracle_distortion`, `oracle_fftreg` (§5).

**Real-data tests** (`#[ignore]`, `tests/realdata_registration.rs`):
- `realdata_p08_m101_corner_distortion`: 6 M101 R lights (part1 plus part2, two sessions) calibrated with the pre-made masters, registered to one reference.
  - Per-cell median star residual on a 4×4 lattice.
  - Accept: with distortion, the worst-cell residual ≤ 0.25 px and ≤ 50 % of the no-distortion worst cell.
  - Log both tables to the report.
- `realdata_p08_m101_fft_vs_star`: the same pairs registered by `fftreg` (similarity, refine on). Transform agrees with the star solution to ≤ 0.1 px RMS over the frame (doc: 0.044 px median for the same filter).
- `realdata_p08_rosette_interp_noise`: one debayered Rosette light warped by 0.7° with each kernel. Background noise ratio ordering matches Table 7 (quintic > Lanczos-3 > bicubic > bilinear) and no new pixels go below 0.
- `realdata_p08_batch_fft_fallback`: a planted defocused copy of an M101 frame (Gaussian blur σ = 6 px) fails star registration. The batch log says "registered by FFT" and the frame is integrated.

## 7. Part A: engine deliverables

**New files:**
- `src/distortion.rs`, `src/fftreg.rs` (+ `src/featreg.rs` only if D2 = keep); `src/interp.rs` additive edits only (P02 owns it)
- `tests/oracle_interp.rs`, `tests/oracle_distortion.rs`, `tests/oracle_fftreg.rs`, `tests/realdata_registration.rs`
- `research/oracle/interp.md`, `research/oracle/distortion.md`, `research/oracle/fftreg.md` (ladder results)
- `research/oracle/tools/interp.py` (harness, same style as `iix.py`)

**`src/lib.rs`:** `pub mod distortion; pub mod fftreg;` (`interp` comes from P02) (the controller merges these).

**Existing functions that change** (this is the coordination table for P02, P06 and P09):

| File | Item | Change | Who else touches it |
|---|---|---|---|
| `src/stack.rs` | `enum Interp` | Stays in `stack.rs`; gains variants and `fn algo()` mapping onto P02's `interp::Algo`. `Bilinear`, `Bicubic`, `Lanczos3` keep their names, so `gui/steps.rs:167` compiles unchanged. | P06 (reads) |
| `src/interp.rs` (P02's) | `enum Algo`, new fn | +`Lanczos5`, +`resolve_auto_registration` (additive only) | P02 owner, P14 |
| `src/stack.rs` | `fn kernel`, `fn sinc` | Deleted (moved into `interp.rs`) | — |
| `src/stack.rs` tests | `warp_lanczos_accurate_clamped_and_nan_outside`, `warp_nan_and_horizon_stay_local` | renamed / border margin only, see §6 `warp_compat` | — |
| `src/stack.rs` | `fn warp` | Same signature; body calls `interp::transform` with the transform's inverse, `InterpOpts { clamp: Some(0.3), smoothness: 1.5, .. }`, `fill: None` | P06 reads |
| `src/stack.rs` | `struct RegParams` | Three new fields with `Default`. Every existing literal already uses `..Default::default()` or constructs through `Default`; check `src/color.rs:89`, `main.rs`, `batch.rs` tests and `tests/realdata_cr2.rs`, which pass `registration: Default::default()` | P09 (batch), Part B |
| `src/stack.rs` | new `warp_with`, `register_distorted` | Added | P06, P09 M5, P14 |
| `src/stack.rs` | `Registration`, `Transform`, `register` | **Unchanged** | P06, P10 |
| `src/stack.rs` | `Transform::map` | `fn` → `pub fn map(&self, x: f64, y: f64) -> (f64, f64)` (P06 makes no `stack.rs` edit; RECONCILE row 19) | P06 |
| `src/batch.rs` | `run`, the registration `match` (around line 331) | When `rp.distortion.is_some()`, use `register_distorted` + `warp_with`. On Err with `rp.fft_fallback`, use `fftreg::register` + `warp_with`. That is about 15 lines in one block. **Sequencing: P09 edits other parts of `run`. Land P08's block first (it is small); P09 rebases.** | P09, P06 |

## 8. Part B: GUI, SPEC, ROADMAP

**GUI** (Stack step, batch wizard registration fold, `src/gui/steps.rs` `registration_ui`):
- The beginner control stays as it is (none). No new primary button; the batch "Stack N frames" button is the primary.
- Advanced additions:
  - **Interpolation** combo: Auto (recommended), Lanczos-3, Lanczos-4, Lanczos-5, Cardinal quintic B-spline (best for well-sampled stars), Bicubic, Bilinear, Mitchell–Netravali, Catmull-Rom, Cubic B-spline filter, Bicubic B-spline, Nearest (keeps noise statistics).
  - **Clamping** slider 0–1 with an "off" tick. Hint: "Stops dark rings around stars on undersampled data. Turn it off for photometry on well-sampled stars."
  - **Correct lens distortion** checkbox. Hint: "Fits a smooth surface to star residuals so corners line up too. Recommended for wide fields and mosaics; adds about a second per frame."
  - **If star matching fails, try FFT registration** checkbox, on by default. Hint: "Registers frames by their structure instead of stars: planets, Moon, defocused or star-poor frames."
- The per-frame log line gains "method: stars / stars+distortion (rms X px, max Y px) / FFT (quality Q)".
- Linear rule: registration runs only in the batch (linear data). No change needed.

**SPEC.md:**
- Extend "Registration (`src/stack.rs`)" with sub-sections "Interpolation (`src/interp.rs`)", "Distortion correction (`src/distortion.rs`)" and "FFT registration (`src/fftreg.rs`)", each rule labelled doc / [oracle] / design choice.
- Update the "Deferred" bullet.

**ROADMAP Progress line:** "2026-xx: #12 rest + #42: 11 interpolation kernels with the documented clamping (shared with geometry), surface-spline distortion correction, FFT/Fourier–Mellin registration with automatic fallback. Not done: FeatureRegistration (split to its own package), recursive splines, mosaic frame adaptation."

## 9. Acceptance
- [ ] `cargo test --release` green, including all §6 unit tests. `cargo check --release --target x86_64-pc-windows-msvc` warning-free.
- [ ] Table 5 and Table 7 reproductions within the tolerances in §6.
- [ ] `oracle_registration` (existing) still passes: median residual within 10 % of PixInsight's on all 4 cases with the new warp.
- [ ] `oracle_interp` R1–R3 within the stated tolerances, or each failing rung documented in `research/oracle/interp.md` with the closest variant tried (time-box: 3 rounds per rung).
- [ ] `oracle_distortion` DL1 within 20 % of PixInsight's, and U1–U4 answered or documented as unanswered.
- [ ] FFT: all `fft_*` unit tests pass. `oracle_fftreg` run, or documented why headless script execution was impossible.
- [ ] `realdata_p08_m101_corner_distortion` and `realdata_p08_m101_fft_vs_star` meet their numbers; the report shows the 4×4 tables.
- [ ] Performance budgets (§4.5) measured and reported.
- [ ] No new dependency, or a written justification (D1).
- [ ] P08's edits to `src/interp.rs` are additive only; P02's tests still pass.
- [ ] Part B: click-through on M101 (6 R + 6 G lights with distortion on, then "Combine filter masters") and on Rosette (FFT fallback forced by a blurred frame), reported with screenshots.

## 10. Risks and open questions
- **D1 (RULED: own radix-2 FFT, RECONCILE §6 exclusions; no `rustfft`).** Original text: FFT implementation. Own radix-2 with zero padding (recommended: about 120 lines, no dependency, power-of-two padding wastes up to 4× memory on 4656×3520, but FFT registration works on ≤ 1024 px working images and ≤ 512 px tiles) vs adding `rustfft` (MIT/Apache, pure Rust, any size). Default if no answer: own FFT.
- **D2 (RULED: P08F, a wave-6 package, RECONCILE §3).** Original text: split FeatureRegistration into its own wave-6 package (recommended) or keep it here as M6 (adds about 2–3 weeks).
- **Ownership with P02 (resolved):** P02 (wave 1) creates `src/interp.rs` with all geometry kernels; P08 (wave 2) adds Lanczos-5 and the registration Auto rule, and migrates `stack::warp`. If P02 slips, P08 M1 blocks; M2/M3 do not.
- Removing today's 2×2 clamp changes every registered frame slightly. The guard is the `oracle_registration` acceptance item. If Lanczos with the doc clamp lets ringing push values below 0, integration's whole-image rescale triggers (see P09 §2). The range clip to the source plane's [min, max] prevents that.
- TPS λ semantics (U1) may not be recoverable. If so, expose smoothness as DarkField's own scale (fraction of the control-point variance), document it as a design choice, and keep the PixInsight default only as a name.
- MureDenoise (P07) needs the registration interpolation method on the master. P09's batch writes keyword `REGINTRP` (upper-cased variant name, ≤ 8 chars); this package exposes `Interp`'s `Debug` name for it.
- Headless execution of PJSR *scripts* (FFTRegistration) with parameters is unverified; `-r=` runs a script file, but passing script parameters without the dialog may need the `non_interactive` mechanism the DistortionEvaluator doc describes. Time-box: 1 round.
