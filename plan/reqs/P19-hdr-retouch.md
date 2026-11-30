# P19 — HDR composition, gradient HDR compression, clone stamp and trail painting

> ROADMAP items: #19b, #19c · Wave: 6 · Effort: M-L (three engines sharing one Poisson solver, plus a canvas brush UX) · Depends on: `synth::{hdr_pair, with_trail, render}` from P21a for tests (no P05 dependency; RECONCILE row 30) · Parallel-safe with: P17, P18, P20, P21. **Part B moves to wave 7, after P25b** (RECONCILE §3): it touches `src/gui/` canvas code shared with P25 (previews, before/after, input handler); Part A is unchanged.

## 1. Goal and user value
Three things the user hits on bright objects and cluttered frames:
1. **HDR composition** of a short and a long exposure (M101 core burns out in 300 s, outer arms vanish in 60 s) by two methods: PixInsight's HDRComposition (mask-based replacement) and GradientHDRComposition (gradient domain).
2. **Gradient HDR compression** to lift faint structure under bright cores and stars.
3. **Retouching**: a clone-stamp brush with a soft edge, and one-click satellite-trail painting, both undoable through the existing `edit::History`.
Workflow step: HDR composition sits in **Stack** (after masters are made, before background); compression in **Stretch**; retouching in **Prepare** (on linear data, before gradient work). Frequency: "HDR" tags 4 of 30 videos (research/videos.md); retouching not tallied; both are common in real workflows.

## 2. PixInsight reference (clean-room sources only)
- **GradientHDRComposition** (doc): `/Applications/PixInsight/doc/tools/GradientHDRComposition/GradientHDRComposition.html`. Method after Wang, Raskar et al. *Gradient domain HDR compositing* (cited in the doc as [3]; read the paper, not the module). Behaviour (doc):
  - Inputs registered, linear, any order; constant pedestal allowed; **pixels equal to 0 on all channels are transparent**; exposure times not needed.
  - Per pixel the gradient is taken from the image that carries the most information; result never uses over- or under-exposed regions of contributors.
  - `dLogBias` (log10 bias, -7 disables, -3 = 0.001): constant pedestal correction; too large loses faint detail ("fine until -4, faint detail gone at -3" on the doc example with true bias 1e-4).
  - `bKeepLog = true`: result stays in log scale; false: converted back to linear (doc: "sometimes unreliable and experimental"). Result rescaled to [0,1].
  - `generateMask`: two images (x- and y-gradient source maps), pixel value = image index (1-based, 0 = none), rescaled for display (2 images: 0.5 = image 1, 1.0 = image 2).
  - `bNegativeBias`: apply negative bias; "usually not necessary; more contrast".
  - Non-linear gradients (vignetting, gradients between frames) cause seams; crop as workaround.
- **GradientHDRCompression** (doc): `/Applications/PixInsight/doc/tools/GradientHDRCompression/GradientHDRCompression.html`. Operates on gradients `g` (range [-1,1]):
  1. `g' = sign(g) * min(10^logMax, |g|)` (max clamp, `logMaxGradient` in [-7,0], 0 neutral).
  2. `|g'| < 10^logMin -> 0` (`logMinGradient` in [-7,0], -7 neutral; "handle with care, posterisation").
  3. `g'' = sign(g') * |g'|^expGradient`, exp in [0.001, 1.1], 1 neutral.
  Then reconstruct from gradients; multichannel: changes **luminance only**; `bRescale01 = true` rescales to [0,1] else to original range; `bPreserveColor = true` keeps original R:G:B ratios. Works linear or not; breaks linearity. Recommends combining result with another image (Peris tutorial) and DBE/ABE for large gradients.
- **HDRComposition** (process, no local doc): parameters only. Public knowledge of the technique: replace saturated parts of a long exposure with the short exposure scaled to match, via a mask built from a binarising threshold, smoothed. The binarised mask, smoothness and growth names reveal the structure. Parameter block (verbatim):
```
## HDRComposition
images = []  inputHints = ""
maskBinarizingThreshold = 0.8   maskSmoothness = 7   maskGrowth = 1
replaceLargeScales = 0   autoExposures = true   rejectBlack = true
useFittingRegion = false   fittingRectX0/Y0/X1/Y1 = 0
generate64BitResult = true   outputMasks = true   closePreviousImages = false
## GradientHDRComposition
targetFrames = []  dLogBias = -7  bKeepLog = true  bNegativeBias = false  generateMask = false
## GradientHDRCompression
logMaxGradient = 0  logMinGradient = -7  expGradient = 1  bRescale01 = true  bPreserveColor = true
## CloneStamp
cloner = []  actions = []  width = 0  height = 0  clonerColor = 4292927712  boundsColor = 4292927712
```
- **CloneStamp** (process, no local doc): parameters are a list of cloner brushes and a list of recorded actions; only brush geometry and the action list are knowable. Our design is the UX of any clone tool (Adobe/GIMP-style): source point, offset, soft brush. No oracle for brush maths.
- Unknowns for the oracle: HDRComposition mask construction (which image supplies the mask: the long exposure's luminance > threshold? smoothing = Gaussian sigma or box? growth = dilate px?), fit of the short exposure to the long (linear fit on non-saturated overlap; `autoExposures` = estimate the scale), `replaceLargeScales` semantics (0 = off, else number of wavelet layers replaced?), `rejectBlack`; the gradient selection rule of GradientHDRComposition (max |gradient| among non-saturated images? the doc says "most information"); how its log/bias/linearisation steps are ordered; output rescale.

## 3. Scope
- **In:**
  1. `poisson` solver (shared): reconstruct an image from a gradient field with Neumann boundary, fast on 16 MP.
  2. `hdr::compose_mask` (HDRComposition equivalent): fit short to long, build mask, blend, optional large-scale replacement.
  3. `hdr::compose_gradient` (GradientHDRComposition): log domain, per-gradient source selection, Poisson solve, linearise option, source maps.
  4. `hdr::compress` (GradientHDRCompression) with the three gradient operators, luminance-only, preserve colour, rescale.
  5. `retouch::clone`: soft-brush clone from a source offset, strokes as polylines, applied in one `History` step per stroke group; works on RGB and mono, with optional mask.
  6. `retouch::trail`: satellite/airplane trail detection (Hough or line-fit on a thresholded residual) plus inpaint along a user-drawn line; and a manual "paint over a line" with sky-fill.
- **Out / deferred:**
  - Multi-image (> 2) HDR UX beyond what the engines accept (engines accept N; GUI offers 2 first).
  - Frame-level trail rejection by rejection stacking: already done by integration (P09 sigma/ESD rejection); trail painting is for the single-frame/post-stack case.
  - Exact CloneStamp process action-list import (XPSM): not valuable; defer.
  - Inpainting beyond line-width trails (generic healing brush, PatchMatch): defer.

## 4. Design
### API (frozen)
```rust
// src/poisson.rs
pub fn solve_neumann(div: &[f32], w: usize, h: usize, tol: f32, max_iter: usize) -> Vec<f32>;       // lap(u) = div; zero-mean solution
pub fn reconstruct(gx: &[f32], gy: &[f32], w: usize, h: usize) -> Vec<f32>; // forward-diff gradients -> image (mean-anchored); caller adds the offset
// src/hdr.rs
pub struct MaskParams { pub threshold: f32, pub smoothness: f32, pub growth: usize, pub auto_exposure: bool, pub reject_black: bool, pub fit_region: Option<edit::Rect>, pub replace_large_scales: usize }
pub struct MaskOut { pub image: Image, pub mask: Image, pub scale: f32 }
pub fn compose_mask(frames: &[Image], p: &MaskParams) -> Result<MaskOut, String>;   // frames sorted by exposure internally (longest first)
pub struct GradParams { pub log_bias: f32, pub keep_log: bool, pub negative_bias: bool, pub want_maps: bool }
pub struct GradOut { pub image: Image, pub maps: Option<(Image, Image)> }
pub fn compose_gradient(frames: &[Image], p: &GradParams) -> Result<GradOut, String>;
pub struct CompressParams { pub log_max: f32, pub log_min: f32, pub exponent: f32, pub rescale01: bool, pub preserve_color: bool }
pub fn compress(img: &Image, p: &CompressParams) -> Result<Image, String>;
impl Default for CompressParams { /* 0, -7, 1, true, true */ }
// src/retouch.rs
pub struct Brush { pub radius: f32, pub hardness: f32 /*0 soft .. 1 hard*/, pub opacity: f32 }
pub struct Stroke { pub points: Vec<(f32, f32)>, pub spacing: f32 }
pub fn clone_stroke(img: &mut Image, src_offset: (f32, f32), brush: &Brush, stroke: &Stroke, mask: Option<&Image>) -> Result<usize, String>; // pixels touched
pub struct Trail { pub p0: (f32, f32), pub p1: (f32, f32), pub width: f32 }
pub fn detect_trails(img: &Image, sigma: f32, min_len: f32) -> Vec<Trail>;
pub fn remove_trail(img: &mut Image, t: &Trail, feather: f32) -> Result<(), String>;
```
### Algorithms and constants
- **Poisson solver** (design choice; the problem is standard, Neumann Poisson as in Perez, Gangnet, Blake 2003 *Poisson image editing*, SIGGRAPH): geometric multigrid V-cycle (red-black Gauss-Seidel smoothing, 2 pre/2 post, bilinear transfer) under rayon, or DCT-II diagonalisation via a hand-written FFT. Pick multigrid: no dependency, parallel-friendly, tolerance 1e-5 relative residual. Budget: 16 MP mono < 2 s. ponytail: multigrid; switch to DCT if convergence on the L-shaped transparent regions is poor.
- **compose_gradient**: pedestal subtract `p = 10^log_bias` (negative if `negative_bias`; -7 = off, doc); take log of `max(I - p, eps)` per channel (doc: works in log scale); forward-difference gradients per image; per pixel and per direction pick the image with the largest |gradient| among images where both neighbouring pixels are non-transparent (non-zero) and below a saturation limit 0.95 of the image max (design choice; doc says "most information"; **[oracle]** to confirm: compare the source maps on engineered inputs); maps store index+1; reconstruct with `poisson::reconstruct`; fix the absolute level by matching the median of the least-exposed overlap region (design choice); output rescale to [0,1]; if `!keep_log`, `exp()` then rescale (doc, flagged experimental). Per channel independently, as PixInsight appears to (doc is silent: oracle rung).
- **compress**: luminance L (channel mean, as `Image::luminance`); gradients of L (forward difference); operators from section 2 in the doc order; reconstruct; `rescale01` min-max to [0,1] else match original min/max; `preserve_color`: `out_c = c * L'/L` with guard for L < 1e-6; else every channel set to L' (doc: "pale colours"). Mono: single channel. NaN pixels keep NaN, treated as zero gradient.
- **compose_mask** (design choice built on the parameter names; to be corrected by the oracle):
  1. Sort frames by median brightness, longest exposure = highest median.
  2. Linear-fit each shorter frame to the longest over pixels where the long frame is within (0.05 .. 0.8 x threshold) and the short is finite (fit region optional); `reject_black` skips zero pixels. `auto_exposure` -> scale from the fit slope; else scale from EXPTIME ratio.
  3. Mask = smoothstep of the long frame's luminance between `threshold - w` and `threshold` (binarised at `threshold` 0.8 default), grown by `growth` px (dilate), blurred with Gaussian sigma = `smoothness` (7 default). Both in [0,1].
  4. `out = mask*short_scaled + (1-mask)*long`. Output float; values may exceed 1: the engine does **not** clip (PixInsight writes 64-bit); rescale to [0,1] by the max only in the GUI path when asked.
  5. `replace_large_scales = n`: replace the n largest starlet layers of the result by those of the long exposure to avoid halos (design choice; `denoise::starlet` exists).
- **clone_stroke**: stamp positions along the polyline at `spacing * radius` (default 0.2 x radius); each stamp weight `w(d) = opacity * falloff(d/radius, hardness)` with `falloff = 1` for `t < hardness`, smooth (cosine) to 0 at `t = 1`; target pixel = `lerp(dst, bilinear(src at x + offset), w)`; accumulate with max-coverage per stroke to avoid darkening on overlap (store coverage buffer per stroke, apply once at the end). Mask multiplies w. Source outside the image is skipped (coverage 0). Linear data: offsets between sky patches are fine; add optional "match background" which subtracts the local median difference between source and target rings (design choice, default on; avoids visible patch edges).
- **detect_trails**: residual = image minus median-filtered (radius ~15) background; threshold at `sigma` MAD; Hough accumulation (rho step 1 px, theta step 0.25 deg) on thresholded pixels with star-mask pixels removed (`mask::star_mask`); report lines with votes >= `min_len` px of collinear pixels. **remove_trail**: along the line, replace pixels within `width/2 + feather` by the bilinear interpolation of the two perpendicular side strips' medians (per position along the line), plus noise matched to the local MAD (design choice, avoids smooth scars). Works only where the trail is narrow compared to its surroundings; ponytail: no PatchMatch.
- History: each `clone_stroke` group and trail removal produces one `History::push(label, prev)` entry from the GUI, using the existing full-snapshot history (2 GiB cap).
- Dependencies: none. Performance (16 MP RGB, release): compose_gradient 2 frames < 6 s (3 channels x Poisson); compress < 5 s; compose_mask < 1.5 s; one clone stamp stroke < 5 ms per 100 stamps of radius 40; trail detection < 1.5 s; trail removal < 100 ms.

## 5. Oracle plan
- **GradientHDRCompression** (headless): rung 1 mono ramp plus star on flat background, defaults (expect identity apart from the rescale); rung 2 `logMax` sweep -1, -3, -7 alone; rung 3 `logMin` -4; rung 4 `expGradient` 0.5; rung 5 colour image with preserveColor on/off; rung 6 rescale off. Target: max abs diff < 1e-3 on rungs 1-4 when the reconstruction solver is the only difference (the boundary condition and offset anchoring are the unknowns).
- **GradientHDRComposition**: rung 1 two synthetic exposures of one scene (`synth::hdr_pair`: P21a star field plus bright Gaussian core that clips in the long one, known truth), defaults; compare result, then the maps with `generateMask`. Rung 2 `dLogBias` -4 with a true pedestal 1e-4. Rung 3 `bKeepLog=false`. Rung 4 `bNegativeBias`. Rung 5 transparent (zero) border handling. Target: max abs diff < 5e-3 on the log result; maps identical on > 99% of pixels. Whatever differs goes to `research/oracle/hdr.md` as the observed rule.
- **HDRComposition**: rung 1 same pair, defaults, `outputMasks=true` to read PixInsight's mask; rung 2 vary `maskBinarizingThreshold` 0.5/0.8/0.95; rung 3 `maskSmoothness` 0/7/20; rung 4 `maskGrowth` 0/1/5; rung 5 `autoExposures` false vs true with unequal EXPTIME; rung 6 `replaceLargeScales` 0/3; rung 7 `rejectBlack`. Fit our mask recipe to the observed masks first (target mask diff < 0.02), then the result (< 1e-3).
- **CloneStamp/trails**: **no oracle possible** (interactive brush, no deterministic spec). Substitute invariants: a stroke with offset zero is the identity; opacity 0 is a no-op; a hard 1-px brush copies exact source pixels; trail removal reduces trail contrast on synthetic trails below 10% of the original while preserving background median within 0.5 sigma.
- Poisson: no oracle; analytic checks (section 6).

## 6. Tests
Reconciled (RECONCILE row 37): tests cite `synth::hdr_pair` (HDR pairs), `synth::with_trail` (trail removal) and `synth::render` (star fields), all P21a.
Unit:
- `poisson_recovers_quadratic` (known image, gradient from forward differences, reconstruction error < 1e-4 after mean anchoring); `poisson_residual_converges_16mp_budget` (ignored for time).
- `compress_neutral_is_identity_after_rescale` (defaults, output == input rescaled); `compress_max_gradient_clamps_stars` (peak/background ratio drops; background gradients untouched); `compress_min_gradient_zeroes_flat_noise`; `compress_preserve_color_ratios` (R:G:B within 1e-4 of input); `compress_nan_safe_mono_rgb_1x1`.
- `gradient_hdr_picks_unsaturated_source` (long frame clipped at 1.0 core, short frame has the core: result core within 2% of truth in log domain); `gradient_hdr_zero_is_transparent`; `gradient_hdr_bias_effect_matches_doc_trend` (contrast decreases as bias rises, no collapse at -4 with true 1e-4); `gradient_hdr_linearise_roundtrip` (keep_log=false recovers linear scene within 3% when frames are linear and exact).
- `mask_hdr_replaces_clipped_core` (core error < 1% after fit; no seam: max gradient across the mask edge < 3x local gradient); `mask_hdr_scale_estimated_from_fit` (true ratio 5 within 1%).
- `clone_zero_offset_identity`; `clone_soft_edge_monotone` (falloff non-increasing with radius); `clone_overlap_no_darkening` (two overlapping stamps never exceed single-stamp coverage); `clone_respects_mask`; `clone_source_outside_skipped`.
- `trail_detect_finds_injected_line` (angle within 0.5 deg, offset within 1 px); `trail_remove_restores_background` (residual rms < 1.2 x noise); `trail_ignores_stars`.
Oracle: `tests/oracle_hdr.rs` (`#[ignore]`), rungs above.
Realdata (`#[ignore]`, read-only):
- `realdata_hdr_m101_pair`: R masters of M101 from `M101_short_exposure` (60 s) and `M101_part1`/`part2` (300 s), registered and combined with the existing batch/stack path into scratch, then `compose_mask` and `compose_gradient`. Accept: core pixels (top 0.5% of the 60 s frame) in the result within 3% of the 60 s data scaled by the fitted ratio; the 300 s frame's faint outer arm (below its 60th percentile) unchanged within 1% in the mask method; no NaN; no seam (the largest local jump across the mask boundary < 2x the 99th-percentile gradient elsewhere).
- `realdata_compress_m101`: compress the 300 s luminance with logMax -3; accept: stellar peak/background ratio of the 20 brightest stars drops by >= 5x while the arm region median-to-background ratio rises (contrast of the arms to the sky increases).
- `realdata_trail_rosette`: scan Rosette CR2 lights for satellite trails with `detect_trails`; report frames and count (informational, no hard assertion; `assert` only that the detector runs under 3 s per frame and returns no line in a trail-free frame chosen as the stack master).

## 7. Part A: engine deliverables
`src/poisson.rs`, `src/hdr.rs`, `src/retouch.rs`, `tests/oracle_hdr.rs`, `research/oracle/hdr.md` (observed rules, CloneStamp notes). Controller adds `pub mod poisson; pub mod hdr; pub mod retouch;`. Reuse: `denoise::starlet`, `mask::gaussian_blur`, `mask::star_mask`, `stack::warp` (if frames need alignment: GUI offers "register first"), `edit::Rect`, `median`.

## 8. Part B: GUI, SPEC, ROADMAP
- **HDR combine** card, **Stack** step: shown when two or more masters are loaded (reuse the Stack file list; M101 provides short and long). Beginner control: "Method" two-way switch (Blend bright areas | Gradient domain), default Blend. Primary button: "Combine exposures". Advanced: threshold, smoothness, growth, auto-exposure, fit region (rect from canvas), replace large scales; gradient: log bias, keep log, negative bias, "Show source maps". Hint: "Register the frames first. Works on linear data; the result keeps linear light in Blend mode."
- **Compress dynamic range** card, **Stretch** step (works linear or stretched; hint says it breaks linearity): beginner control = Strength slider mapped to `log_max` (0 -> -4, design choice); primary button "Compress". Advanced: min gradient, exponent, rescale, preserve colour. Hint: "Best blended with the original: use the Blend slider (existing mask/blend helper) at about 50%."
- **Retouch** card, **Prepare** step: beginner control = tool toggle {Clone, Remove trail}. Clone: Alt-click (or "Set source" button) picks the source, then drag to paint; sliders Size and Softness (Opacity, Spacing, Match background in Advanced). Remove trail: "Find trails" lists detections, click one or drag a line on the canvas, primary button "Remove trail". Every stroke release commits one history step ("Clone stroke", "Remove trail"); Undo/Redo and the history panel already exist. Canvas shows a brush ring and a crosshair at the live source. The canvas mouse handling must work with the existing zoom/pan and with P25's before/after view. Long jobs (gradient HDR, compress) run on a worker thread with a log line per channel.
- Click-through on M101: load the short and long R masters, combine both ways, view the core and arms, compress the result, clone out one star pair in a quiet area, draw a fake trail on a copy and remove it.
- SPEC.md: new sections "HDR composition", "Gradient HDR compression", "Retouching" after Local contrast; ROADMAP: #19b, #19c progress.
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] `cargo test --release` and the Windows check pass, no new dependencies.
- [ ] Compression oracle rungs 1-4: max abs diff < 1e-3, or the measured difference is documented with its cause.
- [ ] Gradient composition source maps match on > 99% of pixels; mask-method mask diff < 0.02, result < 1e-3, or the unresolved parameter semantics are listed as open in `research/oracle/hdr.md`.
- [ ] M101 pair: no clipped core in the composite, no visible seam, outer arms preserved (numbers in section 6).
- [ ] Poisson solve of 16 MP mono under 2 s; compose_gradient under 6 s.
- [ ] Clone and trail invariants pass; strokes undo and redo bit-exactly through `History`.
- [ ] No panic on NaN, 1x1, mono and RGB, mismatched frame sizes (Err), single frame (Err).
- [ ] GUI click-through recorded with screenshots including the brush ring.

## 10. Risks and open questions
- **Decision for the user:** GUI default HDR method. Recommended: mask blend (predictable, linear); gradient method offered as the "smooth" alternative, since the doc itself flags its linearisation as experimental.
- HDRComposition has no local doc: the mask recipe is reverse-fitted from observed outputs; if the oracle cannot isolate `replaceLargeScales`, defer that parameter.
- Gradient composition seams from non-linear gradients (doc warning): without flat-fielded, background-matched frames results show seams; the GUI should warn and offer a "match background first" step.
- Multigrid convergence on large transparent regions (zero pixels) needs care; fallback is conjugate gradient with a Jacobi preconditioner.
- Clone tool is the only canvas-interactive tool: Part B lands after P25b (wave 7; RECONCILE §3) on its canvas input routing; no coordination with P24 (GPU) needed.
- Satellite-trail painting is a convenience, not a substitute for rejection at stacking; hint says so.
- No oracle for brush maths: UX acceptance relies on the click-through, so the reviewer must perform it.
