# P15 — MultiscaleGradientCorrection (reference-image mode) and GradientCorrection gap review

> ROADMAP items: #1 rest (MGC; MARS) · Wave: 4 (propose: late wave 4, after P14 Part A and P12's `psf.rs`) · Effort: M (reference mode) / infeasible (MARS mode) · Depends on: P10 (`astrometry::reproject`, owned by P10 per RECONCILE row 8; P14 Part A for `reproject_bbox` only), P11 (`Store::hips_cutout`, DECISIONS D-2), P10 (WCS on both images; **API in §4**: `astrometry::{wcs_of, Wcs::{scale_arcsec, radius_deg}}`), optional P12 (`spcc` factors / `psf` fluxes for automatic scale factors) · Parallel-safe with: P13; sequential after P14 Part A

## 1. Goal and user value
Gradient removal today guesses where the sky is (`src/gradient.rs`: a polynomial through sky samples). That fails when nebulosity fills the frame, as in the user's Rosette.

MGC uses a **gradient-free wide-field reference image of the same sky**. Gradients are large-scale, so where the narrow image and the reference differ at large scales, the difference is gradient. No sample placement is needed and faint nebulosity is preserved.
- PixInsight's MGC can synthesise that reference from its MARS survey, or use an image the user supplies. MARS mode is out of reach (§10); reference-image mode is in reach.
- **Workflow step:** Background, as an alternative card to "Remove gradient".
- **Frequency:** gradient removal is in 22 of the 30 videos. MGC has two official tutorials (research/videos.md lines 67–68) and appears in a 2026 four-tool comparison video. It appears in 3 videos in total, with 1 MGC workflow in the earlier ROADMAP count.

## 2. PixInsight reference (clean-room sources only)

**Docs and sources**
- **MARS doc:** `/Applications/PixInsight/doc/docs/MARS/MARS.html` (read in full).
- **MultiscaleGradientCorrection:** no local tool doc. Sources:
  - parameter dump (below)
  - 1.9.0 and 1.9.6 release-note summaries (research/official-tutorials-and-releases.md)
  - the official MGC tutorial videos (titles and chapters only, research/videos.md)
  - Vicent Peris's original manual method tutorial, https://pixinsight.com/tutorials/multiscale-gradient-correction/ (fetched 2026-11-29; also summarised in research/official-tutorials-and-releases.md §1)
  - a third-party guide, https://stirlingastrophoto.com/posts/multiscale-gradient-correction/
- **GradientCorrection doc:** `/Applications/PixInsight/doc/tools/GradientCorrection/GradientCorrection.html` (read in full). It gives **parameters, behaviour and examples, but no algorithm**: "multiscale image analysis … robust statistical evaluation".

**MARS (doc)**
- **Principle:** "provided that the gradients are large-scale structures, they become insignificant at a local level". A wide-field image registered to the narrow one corrects it by "simple comparison". The correction can be chained: 35 mm → 400 mm → 3400 mm.
- **Product:** "an all-sky grid of samples with the additive light contribution", meaning light from extended objects per direction rather than a sky-background mask. Gaia handles multiplicative normalisation and MARS handles additive.
- **Coverage:**
  - MARS-pi: 35 mm (50° FOV, 56 pointings, 1 h each) and 135 mm (15°, 198 pointings, 2 h); RGB + SHO; AstroCamp, Spain.
  - MARS-u: user contributions, Bortle 1–4, drizzled masters.
  - First release targets corrections up to about 1500 mm focal length.

**Manual MGC method (Peris tutorial, the documented algorithm we implement)**
1. T1 = narrow target. T2 = wide reference, about 6× the FOV. Reduce T2's own gradients with DBE (residuals matter little). Colour-calibrate **both** (PCC, same white reference).
2. Register T2 onto T1 (T1 is the reference).
3. Clone T1 as `model`.
   - IntegerResample both `model` and T2 ×2 (downsample, median), so 9 layers can be removed.
   - MultiscaleMedianTransform with the **first 8 layers disabled**, which leaves only large scales. The tutorial tested 6–10 layers and chose 9.
4. PixelMath on model: `model – k*(T2 – med(T2))`, with k ≈ 0.2 tuned in [0.1, 0.3], optionally per channel. (The naïve `model – T2 + med(T2)` over-subtracts the nebula.)
5. `T1 = T1 – model + med(model)`.
6. Caveats: too many layers erase real gradient; too few leave stars and noise in the model; too high a k gives an "inverted nebula".
   - The tutorial does not say how the half-size model is restored to full size. That is a design gap, filled in §4.

**The 1.9.x MGC process (release notes)**
- "Models gradients by comparing large-scale structure against a gradient-free reference: your own image, or one synthesised from MARS data."
- 1.9.6 adds automatic scale factors, edge correction, zero pixels as no data, and batch/server mode.
- The third-party guide says the process requires plate solve → SpectrophotometricFluxCalibration → MGC → SPCC. Whether that applies in reference-image mode is unknown (U1).

**Parameters (`research/oracle/process-parameters.md`, verbatim)**
```
## MultiscaleGradientCorrection
useMARSDatabase = false  marsDatabaseFiles = []  grayMARSFilter = "L"  redMARSFilter = "R"  greenMARSFilter = "G"  blueMARSFilter = "B"
referenceImageId = ""  gradientScale = 1024  structureSeparation = 3  modelSmoothness = 1
edgeCorrection = false  edgeAggressiveness = 2  minFieldRatio = 0.016667  maxFieldRatio = 0.166667  enforceFieldLimits = true
scaleFactorRK = 1  scaleFactorG = 1  scaleFactorB = 1  showGradientModel = true
autoScaleFactors = false  autoScaleSmallScale = 256  autoScaleLargeScale = 1024
inputFilePath = ""  inputViewId = ""  referenceFilePath = ""  outputFilePath = ""  verbosity = 2  isValid = false
targetResolution = 0  referenceResolution = 0  channelData = []  command = ""  allowMARSMosaics = false
targetFrames = []  inputHints = ""  outputHints = ""  outputDirectory = ""  outputPrefix = ""  outputPostfix = "_mgc"
overwriteExistingFiles = false  onError = 0 (Continue=0 Abort=1 AskUser=2)
## GradientCorrection
reference = 0.5  lowThreshold = 0.2  lowTolerance = 0.5  highThreshold = 0.05  highTolerance = 0  iterations = 15
scale = 5  smoothness = 0.4  downsamplingFactor = 16  protection = true  protectionThreshold = 0.1  protectionAmount = 0.5
protectionSmoothingFactor = 16  lowClippingLevel = 0.0000763  automaticConvergence = false  convergenceLimit = 0.00001
maxIterations = 10  useSimplification = false  simplificationDegree = 1  simplificationScale = 1024
generateSimpleModel = false  generateGradientModel = false  generateProtectionMasks = false  gridSamplingDelta = 16
```

**Parameter readings**
- **Field ratios:** `minFieldRatio = 1/60` and `maxFieldRatio = 1/6`. "6×" matches the tutorial's reference ≈ 6× FOV, so the target/reference FOV ratio must lie in [1/60, 1/6]. This is an [oracle] interpretation, to be confirmed.
- **gradientScale:** 1024 px. The guide uses 256 for corner correction.
- **structureSeparation:** 3. The guide lowers it to 2 or 1 for edges.
- **modelSmoothness:** 1. The guide raises it to 3–5 for wavy residuals.

**Unknowns → oracle**
- U1. Does reference-image mode need flux-calibration or astrometric metadata on the target and/or reference, or only registered pixels? (rung 0)
- U2. The meaning and units of `gradientScale`: target px, or reference px after resampling? Is it a dyadic layer count = log2(gradientScale)?
- U3. `structureSeparation`: the number of small-scale layers removed from the reference before comparison, or a sigma for rejecting structure?
- U4. `modelSmoothness`: post-smoothing σ of the model in units of the gradient scale?
- U5. How the scale factors k_c relate to the tutorial's k, and what `autoScaleFactors` computes between 256 and 1024 px. A likely candidate is a robust regression of target versus reference large-scale structure between those scales.
- U6. Zero pixels = no data (1.9.6): masking rule at edges; `edgeCorrection`/`edgeAggressiveness` behaviour.

## 3. Scope
**Verdict per mode**
| Mode | Feasible clean-room? | Why |
|---|---|---|
| **MARS database** | **No** | Distributed only to licensed PixInsight users via their Software Distribution System. It is a single `.xmars` file of about 1.35 GB (v1.1.1, mid-2025, third-party guide). Its format is proprietary and its data encrypted (PixInsight staff, via AstroBin/Cloudy Nights threads in the search results). Its licence is not public. DR2 was announced later. Nothing open covers the same sky at calibrated surface brightness. |
| **Reference image (user-supplied wide field)** | **Yes** | Algorithm from Peris's public tutorial. Oracle-testable, since `useMARSDatabase` defaults to false and `referenceImageId` takes a view. |
| **Open-survey substitute** (DSS2/Mellinger as reference) | Reconciled (RECONCILE.md, DECISIONS D-2): the default reference is now `Store::hips_cutout` DSS2 (hips2fits); the user file is the alternative. Original note: Deferred, risky | DSS2 photographic plates are non-linear with plate-to-plate gradients. The Mellinger panorama (36″/px, photometrically calibrated, Pioneer-10/11 background) has unstated reuse terms (https://www.milkywaysky.com/; NASA SkyView hosts it "with the author's permission"). It could be a later research item. |

**In (reference mode)**
1. `mgc::correct(target, reference, params)`:
   - both images linear, same channel count
   - the reference is registered to the target via WCS reprojection (`astrometry::reproject`) when both are solved, or via `stack::register` star matching as a fallback for small FOV ratios
2. Large-scale extraction via the starlet transform (`denoise::starlet`, already in-tree; B3-spline à trous). It replaces MMT with a design choice: starlet + median prefilter (see §4).
3. Per-channel scale factor k_c: manual (default 1) or automatic via a robust fit between `autoScaleSmallScale` and `autoScaleLargeScale`.
4. The gradient model as an output image (`showGradientModel = true`).
5. A no-data mask (NaN or 0 in the target or the reprojected reference) and field-ratio checks with warnings (minFieldRatio and maxFieldRatio).
6. **GradientCorrection gap review** (table below). No new GradientCorrection engine in this package.

**Out / deferred**
- MARS (infeasible).
- Edge correction (U6), batch/server mode, mosaic MARS.
- A GradientCorrection clone. It has no algorithm doc, and the existing ABE-style tool plus MGC cover the use cases. Candidate later item: "#1c multiscale automatic gradient" via oracle-driven design.

**`src/gradient.rs` vs GradientCorrection (doc)**
| Aspect | GradientCorrection (doc) | `gradient.rs` today | Gap |
|---|---|---|---|
| Model | multiscale analysis plus robust statistics; "no interpolation tools" | box-median grid samples → robust rejection → 2-D polynomial (degree 0–6) | different family; no doc algorithm to copy |
| Scale control | `scale` 5, `smoothness` 0.4, `downsamplingFactor` 16 | `grid` 24, `degree` 2 | polynomial degree is the only scale knob |
| Dark structures | `lowThreshold` 0.2 / `lowTolerance` 0.5 | `k_low` 4σ rejection | similar intent |
| Bright structures | `highThreshold` 0.05 / `highTolerance` 0 | `k_high` 2σ rejection | similar intent |
| Structure protection | threshold 0.1, amount 0.5, smoothing 16, masks output | manual Protect rectangles | no automatic protection mask |
| Simplified pre-model | polynomial, degree 1 default, scale 1024 | the whole tool *is* a polynomial | covered |
| Automatic convergence | iterate until Δmodel < 1e-5, max 10 | single pass | missing (cheap to add: iterate fit on residual) |
| Gradient model output | optional | yes (`Model::render`) | covered |
| Divide mode | not offered (additive only) | Subtract/Divide | DarkField extra |
| Edge preconditions | crop dim edges; zero edges OK | NaN-safe | covered |

- **Recommendation:** two cheap additions belong in a P07/P09-style small follow-up, not here: automatic convergence and an automatic protection mask (a range mask on large-scale starlet layers).

## 4. Design

**Assumed API (P10, P14; reconcile)**
```rust
// P10
pub fn astrometry::wcs_of(img: &Image) -> Option<Wcs>;
impl Wcs { pub fn scale_arcsec(&self) -> f64; pub fn radius_deg(&self, w: usize, h: usize) -> f64; }
// P14
pub fn astrometry::reproject(img: &Image, src: &Wcs, dst: &Wcs, w: usize, h: usize, interp: stack::Interp) -> Result<Image, String>; // NaN no-data
// existing
pub fn denoise::starlet(p: &[f32], w: usize, h: usize, n: usize) -> (Vec<Vec<f32>>, Vec<f32>);
pub fn stack::{detect_stars, register, warp};  pub fn mask::gaussian_blur(...);
```

**Module:** `src/mgc.rs`
```rust
pub struct Params {
    pub gradient_scale: usize,        // 1024 (params) — px in target; model keeps scales ≥ this
    pub structure_separation: usize,  // 3 (params) — stored, no effect until oracle rung 3 (U3)
    pub model_smoothness: f32,        // 1.0 (params) — design reading U4: Gaussian σ = smoothness × gradient_scale/8 on the model
    pub scale_factors: [f32; 3],      // 1,1,1 (params)
    pub auto_scale: Option<(usize, usize)>, // None (params autoScaleFactors=false); Some((256,1024)) when on
    pub field_ratio: (f32, f32),      // (1/60, 1/6) (params), enforced = warn+Err if outside
    pub interp: stack::Interp,
}
pub struct Output { pub corrected: Image, pub model: Image, pub k: [f32; 3], pub field_ratio: f32, pub warnings: Vec<String> }
pub fn register_reference(target: &Image, reference: &Image) -> Result<Image, String>; // WCS reprojection, else star registration
pub fn correct(target: &Image, reference_registered: &Image, p: &Params) -> Result<Output, String>;
pub fn auto_scale(target_ls: &[f32], ref_ls: &[f32], valid: &[bool]) -> Option<f32>;
```

**Algorithm.** This is Peris's tutorial generalised; every constant is a design choice unless labelled.
1. **Checks.**
   - Both images must be linear: warn if `max > 1` or the stretched flag is set.
   - Same channels (else Err).
   - FOV ratio = target FOV / reference FOV from the WCS radii, or the user's focal lengths. Outside [1/60, 1/6] → Err when enforced (params).
2. **Register.** If both have a WCS, reproject the reference into the target frame (P14) with Lanczos3. Otherwise use `stack::register` on bright stars with a similarity model plus `warp`.
   - No-data = NaN where the reference doesn't cover. Coverage < 95 % of the target → Err "reference must cover the whole target".
3. **Downsample.** Both images go to a working resolution with a factor `d = 2^floor(log2(gradient_scale/64))` (min 1), using a median of d×d blocks. That gives 16× for the 1024 default (the tutorial used ×2 median before MMT).
   - Large-scale analysis then runs on images of about 64 px per gradient scale, which keeps the starlet cheap.
   - **Size guard:** if `gradient_scale > min(w, h)/2`, reduce it to the largest power of two ≤ min(w, h)/2 and warn. Otherwise the residual is a constant and nothing is corrected.
4. **Large-scale components.**
   - Median-prefilter both images (3×3 at working resolution) to suppress residual stars. This stands in for the tutorial's *median* transform, which is robust to stars.
   - Starlet decompose **both images with the same layer count** (the tutorial removes the same MMT layers from T1 and T2): n = log2(gradient_scale/(4d)), which is 4 at the 1024 default. Keep the residual only: `T_ls`, `R_ls`.
     - The residual then holds structures larger than about gradient_scale/4 full-res px, so a 1024 setting models gradients varying over ≳ 1000 px. Mapping is design; rung 2 settles it.
     - Check at the 16 MP default: working image ≈ 289×217 px; residual after 4 layers keeps scales ≥ ~16 working px, ~14× smaller than the image. That is not degenerate.
   - `structure_separation` (default 3) is **not interpreted until oracle rung 3**. Until then it is stored and reported but has no effect, behind `// ponytail: structureSeparation unused until rung 3 fixes its meaning`. Removing extra layers from only the reference would make the model equal the target's own large scales and subtract the nebula, so that reading is rejected.
5. **Scale factor k_c.**
   - Manual value, or auto.
   - Auto: take the bands between scales [256, 1024] px of both images (difference of starlet residuals at those levels) and run a repeated-median slope of target versus reference over valid pixels (reuses `spcc::repeated_median` if P12 has landed, else a local copy).
   - A mean difference only scales gradients, so k is a slope (U5).
6. **Model.** `M_c = T_ls,c − k_c·(R_ls,c − median(R_ls,c))` (tutorial step 4).
   - Smooth with a Gaussian σ = `model_smoothness·gradient_scale/(8d)` working px (design).
   - Upsample to full size with bicubic interpolation (fills the tutorial's gap; design).
7. **Correct.** `out_c = T_c − M_c + median(M_c)` (tutorial step 5). NaN stays NaN. Values are not clamped (linear data can go slightly negative; BackgroundNeutralization follows). Warn if > 0.1 % of pixels are < 0.
8. **Output.** Corrected image, model image, k, and warnings. Add keyword `MGCSCALE`.

**Constants**
| Item | Value | Label |
|---|---|---|
| gradientScale | 1024 | params |
| structureSeparation | 3 | params |
| modelSmoothness | 1 | params |
| Scale factors | 1 | params |
| Auto-scale band | 256/1024 | params |
| Field ratios | 1/60, 1/6 | params |
| Same layers removed from target and reference | — | tutorial |
| Model formula, median add-back | — | tutorial |
| Downsample rule, layer count log2(gs/4d), size guard, median prefilter, smoothing σ mapping, bicubic upsample, coverage 95 %, negative warning | — | design |

**Data:** none bundled. The user supplies the reference, for example a 35–135 mm camera-lens shot of the same region. Document this clearly.

**New dependencies:** none.

**Performance (16 MP RGB target, 16 MP reference, release)**
| Step | Budget |
|---|---|
| Reprojection | ≤ 0.6 s (P14 budget) |
| Downsample | ≤ 0.1 s |
| Starlet at working size (~0.06 MP) | ≤ 0.05 s |
| Auto-scale (subsample to ≤ 3000 points) | ≤ 0.1 s |
| Upsample + correct | ≤ 0.3 s |
| **Total** | **≤ 1.2 s** |

## 5. Oracle plan
- **Rung 0 (U1, gate).** Run PixInsight MGC headless on synthetic linear RGB 2048² data (gradientScale 512 and 1024):
  - target = a flat sky of 0.1, a 2-D quadratic gradient of up to 0.03, and a large nebula blob (Gaussian σ = 300 px, amplitude 0.05)
  - reference = the same sky with **no** gradient, scaled ×0.5, Gaussian-blurred (simulating a wide field) and resampled to 1/6 the field (i.e. the target region covers 1/6 of the reference width)
  - with `referenceImageId` set, `useMARSDatabase = false`, no WCS and no flux keywords

  Record whether it runs or errors and what metadata it demands. Repeat with FITS WCS keywords on both. **If it demands SPFC metadata** (an SpectrophotometricFluxCalibration result), MGC parity depends on P18's SPFC follow-up. Rungs 1–5 then run only with Gaia XPSD installed (see P12 rung 0); otherwise there is no oracle, and the substitute is the synthetic-truth tests in §6.
- **Rung 1, gradient removal.** On rung 0 data, compare the residual gradient (corrected − truth) RMS. Ours ≤ 1.5× PixInsight's. Nebula flux preserved within 5 % in both.
- **Rung 2, gradientScale (U2).** 256/512/1024/2048 on a gradient made of a sum of sinusoids with periods 300 and 1500 px. Find which periods each setting removes and infer the units.
- **Rung 3, structureSeparation (U3).** 1/2/3/4 with a reference containing compact structure (σ = 20 px blobs). Find which blobs leak into the model.
- **Rung 4, modelSmoothness (U4).** 1/3/5. Measure the model's power spectrum.
- **Rung 5, scale factors (U5).**
  - Manual k = 0.5 versus truth 0.5, which should be exact removal.
  - Auto mode: compare PixInsight's reported factors with `auto_scale` on the same data. ≤ 5 %.
- **Rung 6, zero/no-data (U6).** A target with a zero border of 50 px; compare edges.
- Tolerances are as above. Notes go in `research/oracle/mgc.md`.

## 6. Tests
**Unit tests (`src/mgc.rs`)**
- `synthetic_truth_removes_gradient`: rung-0-style data built in Rust, **2048² target with gradient_scale 512** so the scale is well below the image size (target = truth + gradient; reference = truth·0.5, blurred, wider and reprojected with an identity WCS). After `correct` with k = 0.5:
  - residual gradient peak-to-valley ≤ 10 % of the original
  - nebula integrated flux within 5 % of truth
  - this is the core invariant
- `naive_k1_oversubtracts`: k = 1 on the same data makes nebula flux drop by > 30 % ("inverted nebula" warning, tutorial). Guards the formula sign.
- `auto_scale_recovers_k`: auto k within 5 % of 0.5 with stars and noise added.
- `gradient_scale_guard`: a 512² image with the default 1024 reduces the scale to 256 and warns; the model is not constant.
- `field_ratio_enforced`: ratios of 1/100 and 1/2 → Err when enforced, warning when not.
- `coverage_check`: a reference covering 80 % → Err.
- `nan_mono_1x1`: NaN regions stay NaN; mono works; 1×1 or mismatched channels → Err, no panic.
- `model_output_is_smooth`: model gradient energy at scales < gradient_scale/4 is ≤ 1 % of the total.

**Real data (`#[ignore]`)**
- The user has **no wide-field reference** of M101 or the Rosette. Options:
  - (a) The user shoots one with the 40D and a 50–135 mm lens.
  - (b) A **self-reference smoke test**: derive a "reference" from the Rosette stack itself by downsampling ×6, then DBE-like `gradient::remove_gradient` degree 1. Its gradients are then only approximately absent, so the test checks the plumbing, not quality:
    - `realdata_mgc_rosette_selfref`: runs with no Err; the corrected background (sky boxes from `gradient`'s sampler) has spread ≤ that of the input; the runtime budget holds.
  - (c) `realdata_mgc_m101_injected`:
    1. M101 combine with the existing gradient removed (truth-ish).
    2. Inject a known quadratic + colour gradient (0.02 peak).
    3. Reference = the truth-ish image blurred and downsampled ×6, then embedded in a 6× larger canvas filled with blurred noise sky, with an analytic WCS.
    4. Acceptance: the injected gradient removed to ≤ 15 % peak-to-valley; galaxy outer-arm flux (annulus 4–8′) within 5 % of truth-ish.

## 7. Part A: engine deliverables
- `src/mgc.rs`, `tests/oracle_mgc.rs`, `research/oracle/mgc.md`. The research note includes the MARS feasibility findings and the GradientCorrection diff table above.
- **`pub mod`:** `pub mod mgc;`.
- **Reuse:** `denoise::starlet`, `mask::gaussian_blur`, `median`, `stack::{register, warp, detect_stars}`, `astrometry::reproject` (P14), `spcc::repeated_median` (P12, or a private copy until merged).

## 8. Part B: GUI, SPEC, ROADMAP
**Card: "Remove gradient with a wide-field reference"** (`t::card(.., "MultiscaleGradientCorrection", ..)`). It sits on the Background step, below "Remove gradient".
- **Beginner control:** a **"Fetch reference (DSS2)"** button (calls `Store::hips_cutout`, default reference per D-2; shows the survey licence and attribution string it returns) plus a "Reference image…" file picker (the alternative), with a status line ("solved / will match by stars; FOV ratio 1:7 ✓").
- **Primary button:** **Correct gradient** (off-thread). Then "Show model" toggles the model into the viewer.
- **Advanced:** gradient scale (256–4096, default 1024), structure separation (1–5), model smoothness (0.5–5), per-channel scale factors + "Auto", enforce field limits, interpolation.
- **Linear only.** Hidden with a hint once stretched: "Needs linear data; undo the stretch."
- **Hint copy:** "Uses a wider, gradient-free photo of the same sky (e.g. a 50–135 mm lens shot) to tell real nebulosity from light pollution. Shoot the reference from a dark site. MARS survey data is PixInsight-only and not supported."

**SPEC.md:** "Gradient removal with a reference (MGC)" under the existing "Gradient removal" section. It covers the formula (tutorial), the design constants, and the MARS non-support statement.

**ROADMAP:** "#1 MGC reference-image mode (Peris method); MARS infeasible (proprietary, encrypted, licensed-user distribution); GradientCorrection diff recorded; not done: edge correction, MARS".
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] Unit tests pass. `synthetic_truth_removes_gradient` meets its bounds; `naive_k1_oversubtracts` fails as expected.
- [ ] Rung 0 outcome documented. If it runs, rungs 1 and 5 are within tolerance, or the divergence is explained.
- [ ] `realdata_mgc_m101_injected` meets its bounds. The self-reference smoke test passes. Runtime ≤ 1.2 s excluding P14's reprojection budget.
- [ ] `research/oracle/mgc.md` contains the MARS verdict with sources (size, distribution, encryption, licence status) and the GradientCorrection diff table.
- [ ] No panic paths (NaN, 1×1, mismatched channels, missing coverage). Windows check is warning-free.
- [ ] Click-through on the M101 injected case with a reference picker, plus screenshots of before, after and the model.

## 10. Risks and open questions
- **User decision.** Accept "MGC = reference-image mode only", with MARS permanently out unless Pleiades publishes the format and a licence? Recommended: yes.
- **User decision.** Will the user shoot a wide-field reference (40D + lens) of the Rosette region? Without one, real-data validation is only synthetic or self-referenced.
- **Parameter semantics** (U2–U5) are interpretations until rung 0 passes. If PixInsight insists on SPFC/Gaia metadata, parity is blocked on P18 + Gaia data, and our MGC stands on the published tutorial alone.
- **Re-wave.** P15 needs P14 `reproject` (hard; or `stack::register` fallback) and optionally P12 `repeated_median`. Proposal: run P15 last in wave 4, or early in wave 5. It is small (M) once P14 has landed.
- **Open-survey reference** (Mellinger, DSS2) is a possible future "MARS-lite"; licence and linearity are unverified. Kept out.
