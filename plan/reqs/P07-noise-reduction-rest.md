# P07 — Noise reduction, the rest: MMT, MultiscaleTGVDenoise, MureDenoise (+detector settings), LDD/LPS, B3Estimator

> ROADMAP items: #15 rest, #34, #47 (moves here from P23), #45 B3Estimator (**handed to P18, which owns `src/b3e.rs`**; RECONCILE row 39: M5 and `pub mod b3e` are deleted from P07) · Wave: 2 · Effort: L (recommend split, §10) · Depends on: none for M1–M3, M5; M4 (MureDenoise on registered stacks) needs P02's `src/interp.rs` (+`Lanczos5` from P08) for `variance_scaling`; split into P07a (MMT, TGV) and P07b (MURE, detector, LDD/LPS), see §10 and reads the `REGINTRP` / `NCOMBINE` keywords that P09's batch writes · Parallel-safe with: P08, P09 (touches only `src/denoise.rs` and new files)

## 1. Goal and user value
Noise reduction is the single most-used processing step: it appears in 22–25 of 30 videos (ROADMAP "Findings"). DarkField has MultiscaleLinearTransform. Users also reach for:
- **MultiscaleTGVDenoise**: PixInsight 1.9.6's new flagship classic denoiser. It has an automatic noise model, so the strength means the same thing on every image, and it handles the blotchy large-scale noise of DSLR/OSC data like the user's Rosette.
- **MultiscaleMedianTransform**: ringing-free sharpening, and denoising of star-rich data.
- **MureDenoise**: the statistically optimal linear-stage denoiser for mono stacks, using camera gain and read noise such as M101's `EGAIN`.
- **LinearDefectDetection / LinearPatternSubtraction**: removes column and row patterns that CosmeticCorrection misses.

The denoisers belong on the Finish step's "Reduce noise" card (TGV for linear data on Stretch/Background is §8). LDD/LPS belongs on the Prepare/Stack step.

## 2. PixInsight reference (clean-room sources only)

### 2.1 Docs and their relevance
| Tool | Doc | Installed (`research/installed-inventory.md`) | Verdict |
|---|---|---|---|
| MultiscaleMedianTransform | `/Applications/PixInsight/doc/tools/MultiscaleMedianTransform/MultiscaleMedianTransform.html` | yes | **In** |
| MultiscaleTGVDenoise | `/Applications/PixInsight/doc/tools/MultiscaleTGVDenoise/MultiscaleTGVDenoise.html` | yes (TGVDenoise is in Obsolete) | **In** |
| MureDenoise + MureDenoiseDetectorSettings | `/Applications/PixInsight/doc/scripts/MureDenoise/…`, `…/MureDenoiseDetectorSettings/…` | yes (scripts) | **In** |
| LinearDefectDetection / LinearPatternSubtraction | no local doc; official tutorial https://pixinsight.com/tutorials/LDD-LPS/ (summarised in `research/official-tutorials-and-releases.md` §2, re-read 2026-11-29) | yes (scripts, "Pattern Correction") | **In** |
| B3Estimator | `/Applications/PixInsight/doc/tools/B3Estimator/B3Estimator.html` | yes | **In** (small), or hand to P18 |
| ACDNR | no doc | yes (process) | **Out**: legacy. The official noise-reduction comparison found that "ACDNR failed on smooth, edge-free data" (`official-tutorials-and-releases.md` §7), and it does not appear in the 30 videos |
| SGBNR | no doc | **not installed in 1.9.6** (absent from the process and script menus) | **Out**: not in the current product |

**Script sources are forbidden.** MureDenoise, MureDenoiseDetectorSettings, LDD and LPS are PJSR scripts. Implementers read only the docs, the tutorial and the cited papers.

### 2.2 Parameters (verbatim, `research/oracle/process-parameters.md`)
```
## MultiscaleMedianTransform
layers = [[true,true,0,false,1,1,0],[true,true,0,false,1,1,0],[true,true,0,false,1,1,0],[true,true,0,false,1,1,0],[true,true,0,false,1,1,0]]
transform = 0
medianWaveletThreshold = 5
scaleDelta = 0
linearMask = false
linearMaskAmpFactor = 100
linearMaskSmoothness = 1
linearMaskInverted = true
linearMaskPreview = false
lowRange = 0
highRange = 0
previewMode = 0
previewLayer = 0
toLuminance = true
toChrominance = true
linear = false
MultiscaleMedianTransform = 0
MedianWaveletTransform = 1
## MultiscaleTGVDenoise
strength = 0.5
chrominance = 0.5
smoothness = 0.5
amount = 1
deepSky = true
pointSources = false
pointSourceThreshold = 4
scales = 2
pitFill = true
mask = false
maskPreview = false
maskClipLow = 0
maskBackground = 0.25
maskSmoothness = 2
maskMode = 1
maskThreshold = 0.25
maskRange = 0.5
maskScale = 2
maskBackgroundLayers = 8
tolerance = 0.000019999999494757503
maxIterations = 1000
MaskMode_Brightness = 0
MaskMode_Significance = 1
## B3Estimator
inputViewId1 = ""  inputViewId2 = ""  inputCenter1 = 0  inputCenter2 = 0  outputCenter = 0
intensityUnits = 2  syntheticImage = true  thermalMap = false  outOfRangeMask = false
substractBackground1 = false  backgroundLow1 = 0  backgroundHigh1 = 0.10000000149011612  backgroundUseROI1 = false (…same for 2)
IntensityUnits_PhotonsFrequency = 0  IntensityUnits_EnergyFrequency = 1  IntensityUnits_PhotonsWavelength = 2  IntensityUnits_EnergyWavelength = 3
```
MMT layer rows are `[enabled, ?, bias, nr, threshold, amount, adaptive]` (doc §2.2: "B S(T, S, A)"). The second field is the same unexplained flag as MLT (`research/oracle/denoise.md`: no observed effect). Default 4 detail layers plus residual.

MureDenoise (script; doc §2.1):
- combination count η (1)
- interpolation ∈ {Nearest, Bilinear, Bicubic spline, Lanczos-3, -4, -5}
- flatfield view (optional)
- gain α (e⁻/DN)
- Gaussian noise σ (DN)
- offset δ (DN, 0 for calibrated data)
- variance scale (1)
- cycle-spin count (8)
- use image metadata
- gradient classifier (off)
- method noise image (off)
- the image must be at least 256×256

LDD/LPS (tutorial): columns or rows, partial lines (off), shift 50–100 px, layers to remove 9, rejection limit (σ), entire-line threshold (σ), partial-line threshold (3–7 σ), global rejection limit (optional), background reference area. No defaults are given for the σ values.

### 2.3 Algorithms as documented
**MMT** (doc §1, §2.1):
- The median transform follows Starck's multiscale median transform (doc ref. [1], J.-L. Starck, *Nonlinear Multiscale Transforms*). c₀ = image; c_{j+1} = med_{S_j}(c_j); w_j = c_j − c_{j+1}.
- **Modification (doc):** "multiple circular elements and multiway structuring elements … applied at the same image locations and their results ranked to generate a unique scalar". **Unknown:** the shapes and sizes of these elements, and the ranking.
- **Median-wavelet:** wavelets represent non-significant structure and medians represent significant structure; `medianWaveletThreshold` = 5. **Unknown:** the exact rule. Hypothesis: at each scale, where |c_j − med(c_j)| > T·σ_j the median detail is used, otherwise the starlet detail.
- Dyadic sizes 1, 2, 4, 8; the linear sequence uses `scaleDelta`.
- **NR threshold is in MAD units** (doc §2.4). It multiplies coefficients below the threshold by (1 − amount), i.e. hard attenuation. This differs from MLT's soft threshold; confirm with the oracle.
- **Adaptive (LANR):** a local adaptive NR in MAD units applied before thresholding. **Unknown:** the definition.
- Linear mask, bias and dynamic range extension are the same as MLT (doc §2.5–2.6); reuse `denoise::linear_mask` and the bias weight.

**MultiscaleTGVDenoise** (doc §1–§2; equation eqn_0003 rendered):
- Energy (in noise units, f = image/σ): `min_{u,w} α₁‖∇u − w‖₁ + α₀‖ℰ(w)‖₁ + ½‖u − f‖²₂`.
  - Second-order TGV: Bredies, Kunisch & Pock 2010, *Total Generalized Variation*, SIAM J. Imaging Sci. 3(3):492–526, doi:10.1137/090769521.
  - Solved by a primal-dual algorithm: Chambolle & Pock 2011, J. Math. Imaging Vis. 40:120–145, doi:10.1007/s10851-010-0251-1 (the doc says "primal-dual algorithm"; it doesn't name the paper).
- `strength` ∈ [0,1] maps geometrically to α₁: "each 0.1 multiplies by about 1.3, from ¼ of the default at 0 to 4× at 1". So α₁ = α₁* · 4^{(2·strength − 1)}, with α₁* the default weight [**unknown**, oracle T1].
- `smoothness` maps to the ratio α₀/α₁ geometrically, from 0.5 at 0 to 8 at 1: ratio = 0.5·16^{smoothness}, giving 2 at the default 0.5.
- Stop when the change per iteration < tolerance (2e-5 noise units) or after 1000 iterations.
- **Noise model:**
  - Blocks give a robust variance and mean; fit a monotone variance function.
  - A correlation factor from the high-pass excess on flat regions, bounded at 4 in general mode.
  - Dead-pixel repair: far below both the 3×3 and 11×11 medians in a flat neighbourhood → replace with the 11×11 median.
  - **Unknown:** block size, the robust estimator, the monotone fit and the correlation estimator. DarkField uses design choices (§4.2).
- **Colour:** a coupled opponent space (one luminance, two chrominance). Chrominance is scaled by `chrominance` before solving. **Unknown:** which opponent transform. Design: YCbCr-like orthonormal L = (R+G+B)/√3, C1 = (R−G)/√2, C2 = (R+G−2B)/√6, with vectorial TV coupling (sum of squares over channels inside ‖·‖₁).
- **Multiscale:** scale factors 1, 2, 3, 4, 6, 8, 10, 12 (scales 1–8).
  - Each coarse pass bins the current solution, solves with its own noise model, and subtracts the interpolated removed component.
  - "Lift cancellation": centre each correction on its local mean over star-free pixels.
  - No corrections on stars.
  - Minimum 96 px at a reduction.
  - Each scale costs about ¼ of the previous.
- **Sub-PSF pit fill:** a pixel more than 0.3σ below the trimmed mean of a PSF-sized neighbourhood is raised toward it fully on flat sky, by at most 0.5σ elsewhere.
- **Point sources:** matched-filter detection at a threshold (default 4σ), PSF components solved jointly. Off by default.
- **Local support:**
  - *Significance mode (default when enabled):* Gaussian σ = structure scale; background = the MMT residual after `background layers` (8) layers; significance in σ of the smoothed luminance. Threshold maps logarithmically: 0 → 1σ, 0.25 → ≈ 3σ, 0.5 → 10σ, 1 → 100σ, i.e. σ_t = 10^{2·threshold}. Range ramp: 0 → 2× threshold, 0.5 → 100×, 1 → 5000×.
  - *Brightness mode:* MLDenoise-compatible (clip low, background 0.25, median smoothness 2).
- **Tiles:** 128×128 with a 16 px margin, smooth blending windows. The preview is identical to the final result.
- **General mode** (deep-sky off): no stars, pits or mask; noise normalised by the energy-weighted median of the variance map; block variance floored at the quantisation variance; correlation ≤ 4.
- `amount`: mix with the original in the original domain.

**MureDenoise** (doc §1). **Not a VST:** the task brief says "Poisson–Gaussian VST", but the doc describes something else, and the doc wins.
- Hypothesis `y ~ νP(αηx/ν)/(αη) + N(δ, νσ²/η)`; E{y} = x + δ, Var{y} = (ν/η)(x/α + σ²).
- Haar-wavelet MURE: the mixed-noise unbiased risk estimate of the MSE. Each scale's denoiser is a linear combination of thresholding functions (LET), with weights from a linear system. Thresholds adapt to the local signal-dependent variance estimated from the coarse coefficients at the same scale; there is an interscale (parent) term; an optional gradient classifier.
  - Paper: Luisier, Blu & Unser 2011, *Image Denoising in Mixed Poisson–Gaussian Noise*, IEEE TIP 20(3):696–708, doi:10.1109/TIP.2010.2073477, PDF https://bigwww.epfl.ch/publications/luisier1101.pdf; thesis Luisier 2010 (doc ref. [3]).
- Cycle spinning, averaging over shifts (Coifman & Donoho 1995; Kamilov et al. 2014, doc refs. [1], [2]).
- Registration-correlation approximation: C(κ, ι, η) = (1 + (η − 1)·S(κ, ι))/η. **S(κ, ι) is only given as a plot (doc Fig. 1)**, so DarkField must estimate it itself by the doc's described method ("numerical integration over the unit pixel domain on Gaussian variates"; §4.2).
- Flatfield compensation: multiply by the smoothed flat, denoise, divide.
- Integration-metadata approximations: invert the combination and range transforms.
- Applicability (doc warnings): linear **mono** only, not OSC or debayered, not resampled other than by projective registration, not median or drizzle combinations, not saturated.

**MureDenoiseDetectorSettings** (doc §1.1):
- Gain = normalised ratio of the median local mean of (flat₁ + flat₂) to the square of the median local SD of (flat₁ − flat₂), over the central 50 % crop, bias- or dark-subtracted. Photon-transfer: α = 2·mean/var(diff) for the sum/difference pair. **Unknown:** the local window size and the "normalised" constants; standard PTC algebra is used (design choice).
- Gaussian noise = normalised median local SD of (bias₁ − bias₂), i.e. /√2.
- Offset = 0, or the median of the bias.
- Flat medians must agree within 10 %; the flat level should be 30–70 % of full well.

**LDD/LPS** (tutorial):
- Remove large scales (`layers to remove` 9: the tutorial says structures up to 2⁹⁻¹ = 256 px are removed, leaving 1–128 px).
- Per-column median after rejecting bright pixels above the rejection limit, giving the line model.
- MAD of the model; columns beyond the "entire lines" σ are defective.
- Partial lines: vertical-line median filter, shift-subtract, binarise at median + kσ, morphological close, keep segments longer than shift/2.
- LPS subtracts the per-column median (after global plus small-scale rejection) on defective columns, and the global median elsewhere.

**B3Estimator** (doc + Ballesteros 2012, EPL 97, 34008, doi:10.1209/0295-5075/97/34008):
- Analytic blackbody temperature from two equalised fluxes at effective wavelengths λ₁, λ₂ (or frequencies), in 4 unit systems. Synthetic flux at λ₃. Optional background subtraction (range 0–0.1 or ROI). 16-bit thermal map in K. Out-of-range mask.
- **Unknown:** the exact analytic formula of the paper (not yet read in full; it is freely available at https://www.uv.es/ferbaro/papers/new.pdf and the implementer must take it from there). The secondary B−V form `T = 4600(1/(0.92(B−V)+1.7) + 1/(0.92(B−V)+0.62))` is *not* the general two-wavelength formula.

### 2.4 What the oracle must answer
- MMT: the structuring elements; the NR rule (MAD units, hard attenuation?); LANR; the median-wavelet rule; borders.
- TGV: α₁* (the default absolute weight in noise units); the block noise model; the tile blend; the colour transform. Parity is not expected (§5): it is a quality comparison.
- B3E: our formula vs PixInsight's thermal map on synthetic blackbody pairs.
- MureDenoise and LDD/LPS: scripts. Run headless if possible; otherwise known-truth only.

## 3. Scope
**In** (milestones; each independently shippable):
1. **M1, MMT** in `src/denoise.rs` (extends the module):
   - median transform with circular structuring elements (design choice until the oracle)
   - median-wavelet hybrid
   - per-layer bias/NR (MAD threshold, amount, adaptive LANR as a design choice)
   - linear mask (reuse), linear scale sequence, dynamic range extension low/high
   - residual bias
2. **M2, TGV denoise** (`src/tgv.rs`):
   - Chambolle–Pock TGV² for mono and coupled colour; noise model; strength/smoothness mapping; amount; tolerance stopping
   - multiscale passes 1–8 with lift cancellation and star exclusion via `stack::detect_stars`
   - pit fill; tiles 128 + 16 margin with cosine blending
   - significance-mode local support
   - general mode
   - point sources **deferred** (see Out)
3. **M3, LDD/LPS** (`src/pattern.rs`):
   - entire-line detection (rows or columns), partial-line detection, defect table compatible with `cosmetic::parse_defects`
   - subtraction on frames (with a table) or whole image; batch option before registration
4. **M4, MureDenoise** (`src/mure.rs`):
   - Haar unnormalised transform, PURE-LET/MURE per scale with interscale term, cycle spinning
   - variance-scale, flatfield compensation, registration-correlation table
   - `detector_settings(flat1, flat2, bias1, bias2)`
   - mono only, ≥ 256 px
5. **M5, B3Estimator — owned by P18 (do not build here).** Notes kept for P18 (`src/b3e.rs`): temperature map and synthetic flux; 4 unit systems; background subtraction; out-of-range mask. *If P18 is staffed in wave 6, move M5 there unchanged (flux tools belong together: FluxCalibration writes FLXMIN/FLXRANGE, which B3E reads).*

**Out / deferred:**
- ACDNR and SGBNR (reasons in §2.1).
- TGV point-source joint modelling (off by default; doc: "the diffuse model alone preserves most stars"). Add when users report faint-star loss.
- TGV brightness-mode mask (MLDenoise-compatible; MLDenoise itself is P16).
- MMT/MLT layer preview modes (GUI debt, P25).
- MureDenoise "use image metadata" (inverting PixInsight ImageIntegration metadata). DarkField masters are unnormalised-equivalent when built with additive normalisation and equal weights. Instead, DarkField's batch records `NCOMBINE` and `REGINTRP` (P09).

## 4. Design

### 4.1 Frozen public API
```rust
// src/denoise.rs — extended (existing items unchanged)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MedianTransform { Median, MedianWavelet }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MmtLayer { pub enabled: bool, pub bias: f32, pub nr: bool, pub threshold: f32 /*MAD units, 1*/, pub amount: f32 /*1*/, pub adaptive: f32 /*0*/ }
#[derive(Clone, Debug, PartialEq)]
pub struct MmtParams { pub transform: MedianTransform, pub layers: Vec<MmtLayer> /*4*/, pub residual: bool, pub residual_bias: f32,
    pub median_wavelet_threshold: f32 /*5*/, pub scale_delta: usize /*0 = dyadic*/, pub linear_mask: Option<LinearMask>,
    pub low_range: f32 /*0*/, pub high_range: f32 /*0*/ }
impl Default for MmtParams { /* PJSR defaults: identity */ }
impl MmtParams { pub fn preset(strength: f32) -> Self; /* beginner, design choice, like MLT */ }
/// Layers + residual (sum = input). `sizes[j]` structuring-element radius per layer.
pub fn median_transform(p: &[f32], w: usize, h: usize, n: usize, t: MedianTransform, mw_threshold: f32, scale_delta: usize) -> (Vec<Vec<f32>>, Vec<f32>);
pub fn apply_mmt(img: &Image, p: &MmtParams) -> Result<Image, String>;
pub(crate) fn mad_sigma(v: &[f32]) -> f32;   // 1.4826·MAD, shared

// src/tgv.rs — new
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TgvParams { pub strength: f32 /*0.5*/, pub chrominance: f32 /*0.5*/, pub smoothness: f32 /*0.5*/, pub amount: f32 /*1*/,
    pub deep_sky: bool /*true*/, pub scales: usize /*2*/, pub pit_fill: bool /*true*/, pub support: Option<Significance>,
    pub tolerance: f32 /*2e-5*/, pub max_iterations: usize /*1000*/ }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Significance { pub threshold: f32 /*0.25*/, pub range: f32 /*0.5*/, pub scale: f32 /*2*/, pub background_layers: usize /*8*/ }
pub struct NoiseModel { pub sigma: Vec<f32> /*per channel, median of variance map, sqrt*/, pub correlation: Vec<f32>, pub var_fn: Vec<Vec<(f32, f32)>> /*monotone (level, variance) knots*/ }
pub fn noise_model(img: &Image, deep_sky: bool) -> Result<NoiseModel, String>;
pub fn support_mask(img: &Image, s: &Significance, nm: &NoiseModel) -> Result<Image, String>;   // preview
pub fn apply(img: &Image, p: &TgvParams, progress: &crate::progress::Progress) -> Result<Image, String>;
/// Core solver, exposed for tests: TGV² denoise of `f` (noise units), weights α1, α0; returns (u, iterations).
pub fn solve_tgv2(f: &[f32], w: usize, h: usize, ch: usize, a1: f32, a0: f32, tol: f32, max_it: usize) -> (Vec<f32>, usize);

// src/pattern.rs — new
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LddParams { pub columns: bool, pub layers_to_remove: usize /*9*/, pub rejection: f32 /*3 design*/, pub entire_threshold: f32 /*3 design*/,
    pub partial: Option<Partial> }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Partial { pub threshold: f32 /*4*/, pub shift: usize /*50*/ }
pub struct LddResult { pub defects: Vec<crate::cosmetic::Defect>, pub line_model: Image, pub detection: Image }
pub fn detect(reference: &Image, p: &LddParams) -> Result<LddResult, String>;
#[derive(Clone, Debug, PartialEq)]
pub struct LpsParams { pub columns: bool, pub layers_to_remove: usize, pub rejection: f32, pub global_rejection: Option<f32>,
    pub whole_image: bool, pub defects: Vec<crate::cosmetic::Defect>, pub background: Option<(usize, usize, usize, usize)> }
pub fn subtract(img: &Image, p: &LpsParams) -> Result<(Image, Image /*pattern*/), String>;
/// Defect table text in CosmeticCorrection format (round-trips through cosmetic::parse_defects).
pub fn defects_to_text(d: &[crate::cosmetic::Defect]) -> String;

// src/mure.rs — new
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detector { pub gain: f32 /*e-/DN*/, pub sigma: f32 /*DN*/, pub offset: f32 /*DN*/ }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MureParams { pub detector: Detector, pub combination: usize /*1*/, pub interp: crate::interp::Algo, pub variance_scale: f32 /*1*/,
    pub cycle_spins: usize /*8*/, pub gradient_classifier: bool }
/// `dn_scale`: DN per unit of the [0,1] image (65535 for 16-bit data) — DarkField stores normalised floats.
pub fn denoise(img: &Image, flat: Option<&Image>, dn_scale: f32, p: &MureParams) -> Result<(Image, f32 /*method noise σ, DN*/), String>;
pub fn detector_settings(flat1: &Image, flat2: &Image, dark1: &Image, dark2: &Image, dn_scale: f32, calibrated: bool) -> Result<(Detector, f32 /*flat exposure fraction*/), String>;
/// S(κ, ι): variance scaling per Haar scale for each interpolation (doc Fig. 1), computed once by Monte Carlo.
pub fn variance_scaling(algo: crate::interp::Algo, max_scale: usize) -> Vec<f32>; // REGINTRP keyword parsed into interp::Algo (P07b holds the name table)

// B3Estimator: P18 owns src/b3e.rs (RECONCILE row 39); no b3e API here.
```

### 4.2 Algorithm steps and constants (label each)
**MMT:**
- Structuring element at scale j: a disc of radius r_j = 2^j (dyadic) or 1 + j·Δ (linear).
- "Multiway": the median of 3 discs (radius r, and 2 rotated crosses). *Design choice placeholder* until oracle M-R1 (`ponytail:` circular disc median only; upgrade per oracle).
- Median via a sliding histogram over a 4096-bin quantised value range with exact recheck: O(r) per pixel. `ponytail:` exact sort for r ≤ 4.
- Median-wavelet: hypothesis in §2.3 [oracle M-R3].
- NR: σ_j = 1.4826·MAD(w_j) (doc "MAD units"); |w| < T·σ_j → w·(1 − amount) [oracle M-R2].
- LANR: |w| > T·σ_j but local 3×3 |w| median < adaptive·σ_j → attenuate (design choice).
- Borders: half-sample symmetric (as MLT, [oracle] there) [oracle M-R1].

**TGV:**
- Primal-dual (Chambolle–Pock alg. 1, θ = 1), step sizes with τσ‖K‖² < 1. **Confirm in paper** the ‖K‖² bound for TGV² with forward differences (often quoted as 12) before coding; if not found, estimate ‖K‖ by 20 power iterations at start-up (design choice).
- Forward differences with Neumann boundaries; symmetrised gradient ℰ(w) = ½(∇w + ∇wᵀ).
- Projections onto the α₁ and α₀ balls. Vectorial colour coupling: the projection uses the norm over channels and components (design choice).
- Stop when ‖u^{k+1} − u^k‖_∞ < tol (noise units, doc).
- Noise model (design choice where the doc is silent):
  - blocks 16×16
  - block variance = (1.4826·MAD of the 4-neighbour Laplacian residual)²/20 (Laplacian kernel energy for white noise)
  - block mean
  - isotonic (pool-adjacent-violators) fit of variance vs mean
  - σ_ref = sqrt(median block variance) (doc: median of the variance map)
  - correlation factor = sqrt(var(high-pass at 2× binning)·4 / var(high-pass at 1×)) over the 25 % flattest blocks, clamped [1, 4] (design choice; the doc says "high-pass on flat regions")
  - VST to unit variance: u = f/sqrt(var_fn(f))·…, but the doc solves "in noise units", so we use f/σ(level) with σ(level) per pixel from the fitted function, applied as a weighted fidelity term `½Σ (u − f)²/v(x)` (design choice: a weighted L2 instead of a transform; Chambolle–Pock handles diagonal weights in the prox)
- α₁* default (strength 0.5): **[oracle T1]**. Start with α₁* = 1.0 in noise units × correlation factor (design choice).
- Multiscale factors 1, 2, 3, 4, 6, 8, 10, 12 (doc); area binning; bicubic upsampling of corrections; minimum 96 px (doc).
- Pit fill: 0.3σ, 0.5σ cap (doc); neighbourhood radius = ⌈1.5·FWHM⌉ from `grade::grade` (design choice); trimmed mean 10 %/10 % (design choice).
- Dead-pixel repair: 3×3 and 11×11 medians (doc); "far below" = 5σ (design choice).
- Tiles 128 with a 16 margin (doc); raised-cosine blending over the margin (design choice); rayon over tiles.

**LDD/LPS:**
- Large-scale removal: subtract the starlet residual after `layers_to_remove` layers (reuse `denoise::starlet`; design choice: starlet = PixInsight's usual multiscale; tutorial says only "remove large-scale structures").
- Rejection: values > median + k·σ_bg in the small-scale image are excluded per line (σ_bg from the background reference area or the whole image).
- Defaults rejection 3, entire 3, partial 4 (design choice; the tutorial example uses 4).

**MURE:**
- Unnormalised Haar decomposition: low-pass s = sum of 4, details = differences (Luisier et al. 2011 §II).
- PURE/MURE-LET per subband: a linear expansion of thresholding functions with interscale (parent) classes, weights from a linear system minimising the unbiased risk. **Confirm in paper:** the LET basis, the local-variance estimate from the coarse coefficient and the threshold scaling come from Luisier, Blu & Unser 2011 §III–IV (PDF above), not memory; d·(a₁ + a₂·exp(−d²/(k·σ²(s)))) is a recollection to verify.
- Solve the small linear system for the a's that minimises the MURE risk (paper). The exact LET basis follows the paper, not the script.
- Cycle spins: shifts (i mod 2^J, ⌊i/2^J⌋) for i in 0..count (design choice).
- S(κ, ι): Monte-Carlo 256² white noise, shifted by uniform random sub-pixel offsets with each kernel (from P08's `interp`, Lanczos-3/4/5, bicubic, bilinear, nearest = 1), variance of Haar details per scale / unshifted. Computed once and cached in a `const` table generated by a test (design choice reproducing the doc's method).
- Detector settings: local windows 8×8 (design choice); α = mean(F₁+F₂)/var(F₁−F₂) in DN (photon-transfer: var(F₁ − F₂) = 2·S/α + 2σ²; subtract the dark-difference variance; design choice; standard PTC, e.g. Janesick, *Photon Transfer*, SPIE 2007).

**B3E:** the formula from Ballesteros 2012; background = mean of pixels in [low, high] (doc); out-of-range: thermal values clamped to [0, 65535] K and flagged.

### 4.3 Data
None.

### 4.4 Dependencies
None. The TGV solver is plain loops with rayon over tiles.

### 4.5 Performance (16 MP RGB, release, M5 Pro)
| Operation | Budget | Reference |
|---|---|---|
| MMT, 4 layers, median | ≤ 6 s | median filters dominate |
| MMT median-wavelet | ≤ 8 s | |
| TGV deep-sky, 2 scales, RGB | ≤ 25 s | doc: 26 MP RGB with 8 scales ≈ 1 min on a laptop |
| TGV, 8 scales | ≤ 40 s | |
| TGV GUI preview, 512² region | ≤ 1 s | must run off the UI thread with progress and cancel |
| LDD on 4656×3520 mono | ≤ 3 s | |
| LPS per frame | ≤ 1.5 s | |
| MURE, 4656×3520 mono, 8 cycle spins | ≤ 20 s | doc: "several minutes" single-threaded in PJSR |
| B3E | ≤ 0.5 s | |

## 5. Oracle plan
Harness: `research/oracle/tools/mlt.py` pattern. Tests: `tests/oracle_mmt.rs`, `tests/oracle_tgv.rs`, `tests/oracle_b3e.rs`, all `#[ignore]`.

**MMT (parity goal, as for MLT):**
- M-R1, decomposition: a single bright pixel, a 9×9 square, a disc and a diagonal line, with layers 1–4 disabled one at a time. Read the impulse response, which gives the structuring-element shape and borders. Target ≤ 1e-6. Time-box 3 rounds, then document.
- M-R2, NR: pure noise, threshold ∈ {0.5, 1, 2}, amount ∈ {0.5, 1}. Hard vs soft threshold, and MAD vs k-sigma units.
- M-R3, median-wavelet: impulse plus noise with `medianWaveletThreshold` ∈ {1, 5, 20}.
- M-R4, adaptive ∈ {0, 1, 2} on noise plus isolated bumps.
- M-R5, `scaleDelta`, `lowRange`/`highRange`.

**TGV (quality comparison, not parity):**
- T1, strength calibration: a flat field with σ = 0.01 white noise, strength 0.5. Read PixInsight's console noise sigma and correlation factor (doc §1.2 says they are reported). Measure the output noise reduction factor, then set α₁* so ours gives the same factor ±10 %.
- T2, correlation: bilinear-debayered synthetic OSC noise. Compare the reported correlation factor with ours (target ±20 %; doc: about 2 for OSC, up to 4 for resampled).
- T3, structure: synthetic nebula (smooth gradient plus faint 3σ filaments) and 200 stars. Compare (a) background noise, (b) filament contrast retained, (c) faint-star peak loss, against PixInsight with defaults and with 4 scales. Target: ours within ±15 % on each metric.
- T4, pit fill on/off: count dark specks below −2σ before and after.
- T5, significance mask preview: correlation of our mask with PixInsight's ≥ 0.9.
- T6, colour: RGB with independent per-channel noise. Chroma-noise reduction ratio with chrominance 0.5 vs 0.

**MureDenoise and LDD/LPS:** scripts. Try headless runs with the `non_interactive` parameter pattern (DistortionEvaluator doc §2.5; MureDenoise has no such documented flag, so time-box 1 round). If headless execution fails, there is no oracle, and the substitutes are:
- MURE: known-truth Poisson–Gaussian synthetics (§6) plus the paper's reported PSNR gains as a sanity range.
- LDD/LPS: planted column defects with known offsets.

**B3E:** B-R1: synthetic blackbody pairs (Planck flux at 450/550 nm for T = 3000…20000 K, each unit system). Compare our thermal map with PixInsight's B3Estimator to ≤ 1 K or ≤ 0.1 %.

## 6. Tests

**Unit tests:**
- `mmt_layers_sum_to_input` (≤ 1e-6)
- `mmt_ringing_free_sharpen`: bias 0.5 on layer 2 around a step edge, no undershoot below the original minimum (doc "intrinsic ringing-free")
- `mmt_nr_reduces_noise_keeps_star`: preset 0.5 cuts flat noise σ by ≥ 30 %, star peak within 10 %
- `mmt_median_wavelet_hybrid_switches`: a high-contrast star uses the median detail; noise uses the starlet detail
- `tgv_solver_converges_tv_limit`: smoothness → 1 behaves like ROF TV. Piecewise-constant input is recovered with < 2 % error at noise 0.05.
- `tgv_preserves_ramp`: a linear ramp plus noise (TGV keeps gradients); the output ramp slope is within 2 % and there are no staircase plateaus (max run of equal values < 5 px)
- `tgv_strength_monotone_and_amount_mix`
- `tgv_noise_model_white_vs_correlated`: white noise gives correlation 1 ± 0.15; noise after 2×2 box blur gives about 2 ± 0.3; general mode clamps at 4
- `tgv_noise_model_signal_dependent`: Poisson-like var ∝ level is recovered (monotone fit slope within 15 %)
- `tgv_pit_fill_removes_specks_keeps_stars`
- `tgv_tiles_seamless`: result equals a 1-tile solve on a 256² image within 1e-3σ at tile seams
- `tgv_cancel_and_progress`
- `ldd_finds_planted_columns`: 5 columns at +3σ_bg on a 512² noisy frame with stars. All are found, with no false positives. Partial line (rows 100–300) found with shift 50.
- `lps_removes_pattern`: after subtraction, the column-median RMS is within 1.2× the noise floor. Stars are untouched (flux change < 1 %).
- `ldd_table_roundtrips_cosmetic`
- `mure_hypothesis_known_truth`: a synthetic galaxy x with Poisson α = 1.76 e⁻/DN (M101's EGAIN) and σ = 3 DN. The output MSE is < 0.5× the input MSE, and the MURE risk estimate is within 10 % of the true MSE.
- `mure_variance_scale_monotone`, `mure_rejects_small_and_rgb` (rgb → Err "mono only; run per channel", < 256 px → Err)
- `mure_cycle_spin_reduces_blocking`
- `detector_settings_recovers_gain_and_noise`: synthetic flat pairs at α = 1.76 and σ = 3 recover within 5 %
- `b3e_planck_roundtrip`: T in 3000…30000 K recovered within 0.1 % for all 4 unit systems; the synthetic flux at a third wavelength matches Planck within 0.1 %
- Edge cases for every `apply`: NaN pixels stay NaN (or Err for MURE); 1×1 gives Err or identity; invalid params give Err

**Oracle:** §5.

**Real data:**
- `realdata_p07_rosette_tgv`:
  - Input: Siril `result.fit` (linear RGB).
  - Defaults: report the noise model (σ, correlation; expect correlation ≥ 1.5 for debayered DSLR data) and the time.
  - Accept: background σ (star-free 64² patches) reduced ≥ 40 %; median star FWHM change ≤ 5 %; faint-star count (5σ detections) loss ≤ 10 %.
  - Repeat with 4 scales and report the mottle metric (σ of 8×8-binned background) reduction.
- `realdata_p07_rosette_mmt`: preset 0.5 on stretched data, the same metrics; no ring below a star's local minimum.
- `realdata_p07_m101_mure` (a single frame, where the hypothesis holds exactly; a weighted, normalised batch master needs approximations DarkField does not implement):
  - Input: one M101 R 300 s light, calibrated with the pre-made masterDark 300 s and masterFlat Red via `stack::calibrate`, not registered: η = 1, interpolation Nearest.
  - Detector: α = header `EGAIN` 1.75987 e⁻/DN. `detector_settings` is impossible here (M101 has only master darks, no raw flat/dark pairs). σ = 1.4826·MAD of horizontally adjacent differences / √2 in the 5 darkest 64² patches, with the expected shot term removed (design choice, reported). Offset 0 (dark-subtracted), dn_scale 65535.
  - Accept: method-noise σ in 5 background patches within 15 % of √(x/α + σ²) at the denoised level x; galaxy core (top 1 % pixels) mean change < 2 %; background σ reduced ≥ 40 %.
- `realdata_p07_m101_ldd`: an M101 B 300 s calibrated reference stack (pre-registration). Report detected columns (expect 0–few on a modern CMOS). LPS on 5 frames reduces column-median RMS without star flux change > 1 %.
- `realdata_p07_b3e_m101`: thermal map from M101 B and R masters (centres 450, 640 nm, PhotonsWavelength). Report: arm knots hotter than the core by > 1000 K (qualitative sanity, screenshot).

## 7. Part A: engine deliverables

**New files:**
- `src/tgv.rs`, `src/pattern.rs`, `src/mure.rs` (`src/b3e.rs` is P18's)
- `tests/oracle_mmt.rs`, `tests/oracle_tgv.rs`, `tests/oracle_b3e.rs`, `tests/realdata_denoise2.rs`
- `research/oracle/mmt.md`, `research/oracle/tgv.md`, `research/oracle/b3e.md`
- Reconciled (RECONCILE.md row 39): the `b3e` oracle, tests, algorithm and Temperature-map card above move to P18, which owns `src/b3e.rs`; P07 builds none of them.
- `research/oracle/tools/mmt.py`

**`src/lib.rs`:** `pub mod tgv; pub mod pattern; pub mod mure;`

**Existing items that change:**

| File | Item | Change |
|---|---|---|
| `src/denoise.rs` | — | Adds the MMT items (§4.1). No existing signature changes. `mirror`, `sep_conv`, `starlet` and `linear_mask` are reused. `layer_sigma` is kept. |
| `src/mask.rs` | `rank_filter` | Made `pub(crate)` if not already (it is) and reused for circular medians, or a new `pub(crate) fn disc_median`. |
| `src/batch.rs` | `RunOptions` | **Not touched by P07.** The LPS batch option goes in Part B as a P09-style field *after* P09 and P06 land (`pattern: Option<LpsParams>`, applied after cosmetic correction, before debayer). Listed here so the controller schedules it. |

## 8. Part B: GUI, SPEC, ROADMAP

**GUI:**
- **Finish step, "Reduce noise" card** (existing):
  - A method selector above the Strength slider: **Smooth (TGV, recommended)** | Wavelet (MLT, current) | Median (MMT).
  - The beginner control stays **Strength**: TGV maps to `strength`, MLT/MMT to `preset(s)`.
  - Primary button: "Reduce noise".
  - Advanced per method:
    - TGV: scales (1–8, "add scales if blotches remain"), smoothness, chrominance, amount, pit fill, protect structures (significance mask) with threshold/range/scale and "Show mask"
    - MMT: per-layer table with the adaptive column, median-wavelet toggle and threshold
  - Hint copy (TGV): "Removes grain and blotches while keeping faint nebulosity. Works best on unstretched data — run it before stretching. Takes 10–30 s."
  - Linear rule: TGV deep-sky mode prefers linear data. On a stretched image, show "Image is stretched: switching to general mode (deep-sky features need linear data)" and set deep_sky = false (doc §2.5).
  - Runs off the UI thread with progress and cancel.
- **Background step:** a small "Reduce noise (linear)" entry that opens the same card with TGV preselected, because tutorials denoise linear data.
- **Advanced tools section of Finish: "Statistical denoise (MURE)" card:**
  - Beginner: none beyond a "Camera gain" field auto-filled from `EGAIN`.
  - Primary: "Denoise mono stack".
  - Advanced: read noise, offset, frames combined (auto from `NCOMBINE`), interpolation (auto from `REGINTRP`), variance scale, cycle spins, flat, and an "Estimate from calibration frames…" dialog (detector settings).
  - Disabled for RGB with the hint "MURE needs a single-channel linear stack from a mono camera; run it on each filter master before combining."
- **Prepare step, "Fix column/row patterns" card** (LDD/LPS):
  - Beginner control: Columns / Rows. Primary: "Find and remove lines" (whole image).
  - Advanced: layers to remove, thresholds, partial lines + shift, background area from selection, "Save defect table…", "Use in batch" (Stack step checkbox).
  - Linear only. Hint: "For banding that cosmetic correction misses. Best done on each frame before stacking; on a master it can only remove whole lines."
- **Colour step, "Temperature map" card** (B3E, if not moved to P18): pick two filter images and their wavelengths; outputs open as new images.

**SPEC.md sections:**
- extend "Noise reduction" with "MultiscaleMedianTransform" and "MultiscaleTGVDenoise"
- new "MURE denoise (`src/mure.rs`)"
- new "Line pattern correction (`src/pattern.rs`)"
- each rule labelled

**ROADMAP Progress:** "#15 rest, #34, #47: TGV denoise (noise model, multiscale, pit fill, significance mask), MMT/median-wavelet, MURE + detector settings, LDD/LPS, B3Estimator. Not done: ACDNR/SGBNR (legacy / not in 1.9.6), TGV point sources, MLDenoise-compatible mask."
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] Tests green. Windows warning-free. Every public fn handles NaN, empty, 1×1, mono and RGB, and invalid params without panicking.
- [ ] MMT oracle M-R1 to M-R2 ≤ 1e-6, **or** a documented divergence after 3 rounds with the closest variant.
- [ ] TGV T1 calibration ±10 %. T3 metrics within ±15 % of PixInsight on all three. `realdata_p07_rosette_tgv` passes its numbers.
- [ ] MURE known-truth MSE halves; detector settings within 5 %; the real M101 report is present.
- [ ] LDD/LPS synthetic tests pass; the M101 report is present.
- [ ] B3E acceptance moved to P18 (RECONCILE row 39).
- [ ] Performance budgets measured and reported. The TGV preview is responsive (off thread).
- [ ] Part B click-through: Rosette (TGV defaults, then 4 scales, then MMT) and M101 (MURE on the R master, LDD on a reference), with screenshots and the exact clicks reported.

## 10. Risks and open questions
- **Split recommendation (controller/user):** the package is L. Split into P07a (TGV + MMT, the visible wins), P07b (MURE + detector settings + LDD/LPS, mono/science) and B3E → P18. The milestones are already independent, so the split costs nothing.
- **TGV parity is not a goal.** The doc leaves the noise-model internals, α₁* and the colour transform unspecified. The acceptance is quality-based (T1 and T3). Tell the user this up front.
- **MureDenoise vs the brief:** the brief says "Poisson–Gaussian VST"; the doc describes Haar PURE/MURE-LET with cycle spinning, not a VST. This package follows the doc. If a VST (generalised Anscombe; Mäkitalo & Foi 2013) is wanted as an alternative, that is a design-choice addition the user must request.
- MURE needs registration interpolation and combination count on the master. P09 must write `NCOMBINE` (already done) and `REGINTRP`. Until then the GUI asks the user.
- MMT structuring elements may be unrecoverable (multiway ranking). The fallback is disc medians, labelled design choice.
- MURE's applicability excludes the user's Rosette (OSC, debayered). Only M101 can exercise it.
- TGV runtime on 16 MP with 8 scales is the biggest performance risk. The tile design permits a later GPU port (P24).
