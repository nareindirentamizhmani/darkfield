# P02 — Geometry: rotation, resampling, rotated crop, auto-crop, shared interpolation layer

> ROADMAP items: #8 rest (Rotation, FastRotation, Resample, IntegerResample, DynamicCrop rotation/scale, auto-crop of stack edges), #42 interpolation layer (API + geometry use; registration migration stays with P08) · Wave: 1 · Effort: M · Depends on: **pre-wave shared Touch W1-T** (§7; controller merges it once before wave 1) · Parallel-safe with: P01–P05 once W1-T is merged (Part A then creates new files only). **Coordinate with P08:** P02 owns the new `src/interp.rs` API; P08 migrates `stack::warp` onto it.

## 1. Goal and user value
Lets the user:
- turn an image to the right way up: lossless 90°/180°/mirror, or any angle
- straighten and frame it with a rotated crop rectangle
- resize it for sharing (Resample) or bin it for analysis (IntegerResample)
- trim the ragged stacking edges automatically

Crop shows up in 14–15 of 30 videos (ROADMAP "Findings"). Auto-crop of stack edges is an explicit ROADMAP note on #8, and the stack's no-data border currently breaks gradient removal and stretching statistics. Step: **Prepare** (step 2), where the existing "Crop the edges" card is extended. Resample sits on **Finish** for export sizing.

## 2. PixInsight reference (clean-room sources only)
- Rotation: `/Applications/PixInsight/doc/tools/Rotation/Rotation.html`
- FastRotation: `/Applications/PixInsight/doc/tools/FastRotation/FastRotation.html`
- Resample: `/Applications/PixInsight/doc/tools/Resample/Resample.html`
- IntegerResample: `/Applications/PixInsight/doc/tools/IntegerResample/IntegerResample.html`
- DynamicCrop: `/Applications/PixInsight/doc/tools/DynamicCrop/DynamicCrop.html`
- Crop: `/Applications/PixInsight/doc/tools/Crop/Crop.html`
- Interpolation: `/Applications/PixInsight/doc/docs/InterpolationAlgorithms/InterpolationAlgorithms.html`. Its equations are SVG images in `images/eqn_*.svg`; they were rendered and read for this package.

Parameters from (enum-constant lines condensed onto the property line; Resample/DynamicCrop resolution fields kept; Crop abridged) `research/oracle/process-parameters.md`:
```
## Rotation
angle = 0
optimizeFast = true
interpolation = 9        (NearestNeighbor 0, Bilinear 1, BicubicSpline 2, BicubicBSpline 3, Lanczos3 4, Lanczos4 5,
                          MitchellNetravaliFilter 6, CatmullRomSplineFilter 7, CubicBSplineFilter 8, Auto 9, CardinalQuinticBSpline 10)
clampingThreshold = 0.3
smoothness = 1.5
gammaCorrection = false
red = 0 green = 0 blue = 0 alpha = 1
## FastRotation
mode = 0                 (Rotate180 0, Rotate90CW 1, Rotate90CCW 2, HorizontalMirror 3, VerticalMirror 4)
## Resample
xSize = 1 ySize = 1
mode = 0                 (RelativeDimensions 0, AbsolutePixels 1, AbsoluteCentimeters 2, AbsoluteInches 3, ForceArea 4)
absoluteMode = 0         (ForceWidthAndHeight 0, ForceWidth 1, ForceHeight 2)
xResolution = 72 yResolution = 72 metric = false forceResolution = false
interpolation = 9 clampingThreshold = 0.3 smoothness = 1.5 gammaCorrection = false
## IntegerResample
zoomFactor = -2          (negative = downsample)
downsamplingMode = 0     (Average 0, Median 1, Maximum 2, Minimum 3)
subsampleMode = 0        (meaning unknown, U8)
xResolution = 72 yResolution = 72 metric = false forceResolution = false
gammaCorrection = false
noGUIMessages = false
## DynamicCrop
refWidth = 1 refHeight = 1 outWidth = 1 outHeight = 1
centerX = 0.5 centerY = 0.5 width = 1 height = 1     (all relative to image size)
angle = 0 scaleX = 1 scaleY = 1 optimizeFast = true
interpolation = 9 clampingThreshold = 0.3 smoothness = 1.5 gammaCorrection = false
red = 0 green = 0 blue = 0 alpha = 1
## Crop
leftMargin = 0 topMargin = 0 rightMargin = 0 bottomMargin = 0 mode = 1 …
```

**Documented behaviour (doc):**
- **Rotation:**
  - Rotates about the image centre. The canvas is enlarged so that no pixel is lost.
  - Uncovered areas take the fill colour.
  - Angle range 0–180° with a Clockwise flag; counter-clockwise is positive.
  - `optimizeFast`: exactly 90° and 180° go through the lossless FastRotation path.
- **FastRotation:** five exact pixel permutations. Rotate 90° CW: "the left side of the original image becomes the top of the result". 90° rotations swap width and height.
- **Resample:**
  - Relative or absolute dimensions; "Force area" keeps aspect.
  - Auto = Mitchell-Netravali scaled filter for reductions where the radius exceeds 2.
  - The doc recommends IntegerResample average binning for integer reductions of linear data.
- **IntegerResample:**
  - Factor 2–256.
  - Downsampling: ⌊W/n⌋×⌊H/n⌋, incomplete edge blocks discarded; average, median, max or min of each n×n block.
  - Upsampling: pixel replication. It is lossless: downsampling by the same factor recovers the original exactly.
- **DynamicCrop:**
  - Centre, size and scale are stored relative to the image dimensions.
  - "The rotation applied to the image is the inverse of the rotation of the rectangle, so that the sides of the rectangle become the sides of the result."
  - An unrotated, unscaled crop is lossless.
  - Exact 90°/180° without scaling is lossless.
  - Auto picks bicubic spline when the crop is neither rotated nor scaled but has a fractional position.
- **Gamma correction:** linearise with the RGB working space transfer function (sRGB) before interpolating, and re-encode afterwards. Off by default.
- **Astrometric solutions:** linear solutions are transformed and spline solutions are removed. DarkField has no WCS yet, so this goes to P10: keep FITS WCS keywords out of the result, or drop them (see §4).

**Interpolation (doc, InterpolationAlgorithms §3–§8, equations read from the SVGs):**
- **Nearest:** box kernel; replicate borders.
- **Bilinear:** triangle kernel, 2×2; replicate borders.
- **Bicubic spline:** Keys kernel with **a = −1/2** (eqn_0029), 4×4.
  - Borders: replicate vertically, mirror *with* edge repetition horizontally (§5.1).
  - **Clamping** (eqn_0087), per 1-D pass:
    - f12 = C1·p1 + C2·p2 and f03 = C0·p0 + C3·p3.
    - f = f12 + f03 if −f03 < c·f12, otherwise f12/(C1+C2), i.e. linear between the central two.
- **Bicubic B-spline:** the cubic B-spline basis on raw samples (smoothing), 4×4, no prefilter.
- **Lanczos-3/4 (5 for registration):**
  - sinc(x)·sinc(x/n), 2n×2n taps. Mirror *without* edge repetition.
  - Weights are corrected for their first two moments (eqn_0021): w′(k) = w(k) + a + b(k − d), with a and b solving Σw′ = 1 and centroid = d.
  - **Clamping** (eqn_0093):
    - r = s⁻/s⁺, where s± are the positive and negative contributions and w± their weight sums.
    - f = s⁺/w⁺ if r ≥ 1.
    - f = (s⁺ − k·s⁻)/(w⁺ − k·w⁻) if c < r < 1, with k = 1 − ((r − c)/(1 − c))².
    - f = (s⁺ − s⁻)/(w⁺ − w⁻) if r ≤ c.
- **Cubic filters** (Mitchell–Netravali 1988):
  - (B, C) = (1, 0) cubic B-spline; (1/3, 1/3) Mitchell-Netravali; (0, 1/2) Catmull-Rom.
  - Scaled-filter algorithm (eqn_0068): reads (2r+1)² pixels around the nearest pixel, with s = W/(r + ½), **W = 2** (eqn_0069).
  - f(x,y) = ΣΣ f(x0+i, y0+j)·φ(s(i−dx))·φ(s(j−dy)) / (Σφ(s(i−dx)))·(Σφ(s(j−dy))).
  - r ≥ 2. Borders: mirror with repetition.
- **Cardinal quintic B-spline:**
  - Unser recursive prefilter with two poles and gain 120, mirrored initial conditions; then a 6×6 evaluation.
  - Clamping: floor f = max(f, m − c·(M − m)) (eqn_0098), where m and M are the min and median of the 6×6 window. Ceiling (eqn_0104):
    - f = min(f, f_b + dx(1−dx)/2·q_x + dy(1−dy)/2·q_y + k_p·max(0, −Δmin − k_s·max(0, Δmax)))
    - k_s = 0.35 and k_p = 0.7 (eqn_0110/0111).
    - f_b is the bilinear value; q are the most-negative second differences per axis; Δmin/Δmax are the min/max second differences of the cell.
  - The pole values are not printed in the text. They are the standard quintic B-spline poles from Unser 1993 / Thévenaz–Blu–Unser 2000 (published papers, allowed): z1 = −0.430575347099973, z2 = −0.0430962882032647. **Check (unit test `quintic_poles`):** they must be the two roots inside the unit circle of z⁴ + 26z³ + 66z² + 26z + 1 = 0, which is consistent with the doc's overall gain of 120 = 5!.
- **Range clipping:** every interpolated value is clipped to [0, 1] (§5.3).
- **Clamping threshold:** default 0.3. In StarAlignment, 1 disables it. In the geometry tools, "a threshold of 1 still clamps in the extreme case where the negative contribution exceeds the positive one" (doc §6.3). Implementation: in `interp` the clamp applies at c = 1 too, so Lanczos takes the r ≥ 1 branch and bicubic takes −f03 ≥ f12. Registration callers (P08) pass `clamp: None` to disable it.
- **Auto selection, geometry tools (§8.1, eqn_0165):**
  - r_x = ⌊σ·f_x⌋ and r_y = ⌊σ·f_y⌋, smoothness σ = 1.5, f = reduction ratio.
  - If reducing and either r > 2, use Mitchell-Netravali with those radii; **otherwise bicubic spline**.
- **Auto selection, StarAlignment (eqn_0167):**
  - r = max(2, ⌈1.2·‖H(1,1) − H(0,0)‖/√2⌉).
  - Cubic B-spline filter if r > 4, Mitchell-Netravali if r > 2, else Lanczos-3. This is for P08.

**Doc conflict (oracle rungs G1/R3/D2):** the Rotation page, the Resample page ("for smaller reductions and for enlargements it selects Lanczos-3") and the DynamicCrop page all say Lanczos-3, against §8.1. The Rotation page says "The default Auto option selects the Lanczos-3 algorithm … for a rotation". InterpolationAlgorithms §8.1 says geometry tools use bicubic spline "in every other case, including all enlargements and rotations". The DynamicCrop page also says Lanczos-3 for rotations.

**Unknowns (oracle):**
- U1: Auto for Rotation and DynamicCrop: Lanczos-3 or bicubic spline?
- U2: Rotation canvas size rounding: ⌈|W cos| + |H sin|⌉, or round?
- U3: (resolved by the doc, see above; R5 confirms it.)
- U4: Pixel-centre convention: is the image centre at (W/2, H/2) or ((W−1)/2, (H−1)/2)?
- U5: Resample output size rounding for relative factors.
- U6: IntegerResample median for even n² (which middle value?).
- U8: IntegerResample `subsampleMode` (no doc mention; vary it in I1).
- U7: DynamicCrop's exact mapping of centre/size/angle to the output (sign of the angle, whether the output size is round(width·scale)).

## 3. Scope
**In:**
1. `src/interp.rs`, the shared interpolation layer:
   - every PixInsight algorithm except Lanczos-5 (registration-only, P08 may add it), with the documented clamping, borders, moment-corrected Lanczos weights and Auto rules
   - a single-point `sample` plus a whole-image `transform` with an arbitrary inverse mapping
   - optional gamma correction (sRGB)
2. `fast_rotate(img, FastRot)`: lossless; re-anchors the CFA pattern like `edit::crop` does; swaps dimensions.
3. `rotate(img, angle_deg, clockwise, &InterpOpts, fill)`: canvas enlarged; the 90/180 fast path when `optimize_fast`.
4. `resample(img, ResampleSize, &InterpOpts)`: relative, absolute px, force-area; aspect handling.
5. `integer_resample(img, factor: i32 /*neg = down*/, BinMode)`.
6. `dynamic_crop(img, &CropBox, &InterpOpts, fill)`: rotated and scaled rectangle. Lossless paths when unrotated and unscaled at integer position (delegates to `edit::crop`) or at exact 90/180.
7. `auto_crop_bounds(img) -> Option<Rect>` and `auto_crop(img) -> Result<(Image, Rect), String>`: the largest axis-aligned rectangle with no no-data pixels in any channel.

**Out / deferred:**
- Physical units (cm/inch) and the resolution fields. These are print-layout metadata that DarkField doesn't store; px and relative cover the use. Add them when a print/export package needs DPI.
- Alpha-channel fill opacity: DarkField has no alpha.
- Lanczos-5 and the StarAlignment Auto rule: P08.
- The WCS transform: P10. Until then, every geometry op (incl. DynamicCrop, Crop and FastRotation) strips the `CTYPE*/CRPIX*/CRVAL*/CD*_*/PC*_*/CDELT*/CROTA*` keywords; never edit CRPIX. P10 Part B rewires through `wcs_of → cropped/transformed → set_wcs` (RECONCILE.md row 45, [R-a]). To support that, P02 exposes the four OLD→NEW maps: `rotate_transform(w, h, angle_deg, clockwise) -> (stack::Transform, usize, usize)`, `fast_rotate_transform(w, h, m: FastRot) -> stack::Transform`, `resample_transform(w, h, out_w, out_h) -> stack::Transform`, `crop_box_transform(b: &CropBox) -> stack::Transform`.
- Migrating `stack::warp` to `interp`: P08, see §10.
- Interactive drag-to-rotate on the preview: Part B gives a numeric angle plus a live outline; mouse-rotate handles are deferred to P25.

## 4. Design
**Module 1: `src/interp.rs` (new). Frozen API**, which P08 and P14 consume:
```rust
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Algo { Nearest, Bilinear, BicubicSpline, BicubicBSpline, Lanczos3, Lanczos4,
                MitchellNetravali, CatmullRom, CubicBSplineFilter, #[default] Auto, CardinalQuinticBSpline }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterpOpts { pub algo: Algo /*Auto*/, pub clamp: Option<f32> /*Some(0.3); None = no clamping (registration only)*/, pub smoothness: f32 /*1.5*/, pub gamma: bool /*false*/ }
impl Default for InterpOpts { … }
/// Resolve Auto for a geometry op with reduction ratios fx, fy ≥ 1 for downsampling (doc §8.1); rotated → U1 answer.
pub fn resolve_auto(opts: &InterpOpts, fx: f64, fy: f64, rotated: bool) -> (Algo, usize /*rx*/, usize /*ry*/);
/// One plane, prefiltered once if the algo needs it (quintic). Thread-safe, shared across rows.
pub struct Plane<'a> { … }
impl<'a> Plane<'a> {
    pub fn new(p: &'a [f32], w: usize, h: usize, algo: Algo, opts: &InterpOpts, radii: (usize, usize)) -> Self;
    /// Value at continuous source coords (pixel centres at integers). None = outside / footprint hits NaN.
    pub fn sample(&self, x: f64, y: f64) -> Option<f32>;
}
/// Whole-image inverse-mapped transform: out(u,v) = src(map(u,v)); `fill` per channel for None; rayon over rows.
pub fn transform(img: &Image, out_w: usize, out_h: usize, map: &(dyn Fn(f64, f64) -> (f64, f64) + Sync),
                 algo: Algo, opts: &InterpOpts, radii: (usize, usize), fill: Option<[f32; 3]>) -> Image;
```
- `fill: None` gives NaN outside, which is the registration semantics `stack::warp` uses today. `Some(c)` is the geometry-tool fill colour.
- A NaN in the footprint gives NaN, matching `stack::warp` (design choice; PixInsight has no NaN).
- Final clip to [0,1] (doc §5.3) happens in the geometry wrappers, not in `transform`. `stack::warp` relies on its own min/max clamp and P08 will choose.
- Constants: Keys a = −0.5, W = 2, k_s = 0.35, k_p = 0.7, clamp 0.3, smoothness 1.5 and the auto thresholds (all doc, §2); the quintic poles (Unser 1993 paper).
- Gamma: sRGB via `color::srgb_to_linear` / `linear_to_srgb` (W1-T). Design choice: the DarkField working space is sRGB-gamma, the same as in `color.rs`.

**Module 2: `src/geometry.rs` (new):**
```rust
#[derive(Clone, Copy, Debug, PartialEq)] pub enum FastRot { R180, R90Cw, R90Ccw, MirrorH, MirrorV }
pub fn fast_rotate(img: &Image, m: FastRot) -> Image;
pub fn rotate(img: &Image, angle_deg: f64, clockwise: bool, opts: &InterpOpts, optimize_fast: bool, fill: [f32; 3]) -> Result<Image, String>;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResampleSize { Relative { x: f64, y: f64 }, Pixels { w: usize, h: usize, keep: KeepAspect }, Area { pixels: usize } }
#[derive(Clone, Copy, Debug, PartialEq)] pub enum KeepAspect { Both, Width, Height }
pub fn resample(img: &Image, size: ResampleSize, opts: &InterpOpts) -> Result<Image, String>;
#[derive(Clone, Copy, Debug, PartialEq, Default)] pub enum BinMode { #[default] Average, Median, Max, Min }
pub fn integer_resample(img: &Image, factor: i32 /* −256..−2 down, 2..256 up */, mode: BinMode, gamma: bool) -> Result<Image, String>;
/// DynamicCrop rectangle in absolute pixel coords of the source (GUI converts from relative).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropBox { pub cx: f64, pub cy: f64, pub w: f64, pub h: f64, pub angle_deg: f64 /* CCW positive */, pub scale_x: f64, pub scale_y: f64 }
pub fn dynamic_crop(img: &Image, b: &CropBox, opts: &InterpOpts, optimize_fast: bool, fill: [f32; 3]) -> Result<Image, String>;
/// Largest axis-aligned rectangle containing only data pixels in every channel. None if the image has no no-data border.
pub fn auto_crop_bounds(img: &Image) -> Option<crate::edit::Rect>;
pub fn auto_crop(img: &Image) -> Result<(Image, crate::edit::Rect), String>;
```

**Algorithm notes:**
- **Rotation geometry:**
  - The output canvas is W′ = ⌈W|cosθ| + H|sinθ|⌉, H′ likewise (U2).
  - Inverse map: (u, v) → rotate by −θ about the output centre, then shift to the input centre. Centre convention per U4; the provisional choice is ((W−1)/2, (H−1)/2).
- **DynamicCrop:**
  - Output size = (round(w·sx), round(h·sy)).
  - Inverse map: u ↦ the rectangle's local coords (u/sx − w/2, v/sy − h/2), rotated by +angle, plus (cx, cy) (U7 fixes the signs).
  - Lossless cases are detected first.
- **IntegerResample:**
  - Rayon over output rows.
  - Average ignores NaN. All-NaN blocks give NaN (design choice; PixInsight has no NaN).
  - Median of an even count = the mean of the two middle values (design choice, U6).
  - CFA images: refuse downsampling with the error "debayer first" (design choice, because binning mixes colours). Upsampling multiplies the CFA tile size: pattern width × n, each cell replicated.
- **Auto-crop:**
  1. No-data mask: `deconv::nodata_mask` (W1-T). It flags non-finite values, ≤ 0, and the flat fill constant that registration and integration leave (1.56e-4 on Rosette). It is **ungrown**, which is what auto-crop needs (deconv's own 2 px growth stays inside `data_mask`).
  3. Find the largest rectangle with no masked pixel: column heights per row, then max-area histogram (stack method), O(W·H).
     - This replaces the greedy edge-peel in `color::combine`, which can over-crop concave edges.
     - Switching `combine` to call `auto_crop_bounds` is a Part B follow-up (serial; edits `src/color.rs`); its test `combine_aligns_channels_and_adds_ha` asserts the exact crop (5, 6), so re-baseline it.
  4. Add a 2 px safety inset (design choice) so the soft partial-coverage ramp at a stack edge is removed too. It can be turned off with `auto_crop_bounds_inset(img, 0)`; keep it internal unless the GUI needs it.
- **Keywords:** carried as in `edit::crop`, minus the WCS keys on every geometry op including Crop (§3 Out; RECONCILE.md row 45). The four `*_transform` fns (§3 Out) are added to the §4 API. `pedestal` is carried. The CFA is re-anchored for FastRotation (permute the pattern) and Crop; any interpolating op on a CFA image returns Err("debayer first").

**Data and dependencies:** none.

**Performance budget (16 MP RGB, release):**
- `fast_rotate` ≤ 0.15 s.
- `rotate` 3° with bicubic spline ≤ 1.0 s; Lanczos-3 ≤ 1.5 s; quintic ≤ 1.5 s (prefilter ≤ 0.2 s).
- `resample` ×0.5 with Mitchell-Netravali ≤ 1.0 s.
- `integer_resample` 2× average ≤ 0.2 s.
- `auto_crop_bounds` ≤ 0.3 s.

## 5. Oracle plan
New harness `research/oracle/tools/geometry.py`, built on `ox.py`. Synthetic 64×48 (odd/even size variants 63×47) mono + RGB inputs:
- `ramp`: a linear gradient, which exact algorithms reproduce
- `stars`: Gaussians with FWHM 1.4 and 3.0 px plus one hot pixel
- `checker`: 1-px alternating, to show aliasing and the Nyquist gain
- `impulse`: a single pixel, which reads the kernels out directly

| Rung | Process / params | Isolates | Accept |
|---|---|---|---|
| F1 | FastRotation, all 5 modes, odd size | orientation convention | exact |
| I1 | IntegerResample ±2, ±3, all 4 modes, 63×47 | edge discard, median rule (U6) | exact (≤ 1e-7) |
| R1 | Resample ×1 relative, each algo | identity / interpolating property | ≤ 1e-6 (B-spline algos: report smoothing) |
| R2 | Resample ×2 enlarge on impulse, each algo, clamp 1.0 and 0.3 | kernel shapes, Lanczos moment correction, Keys a | ≤ 1e-5 |
| R3 | Resample ×0.5, ×0.25, ×0.125 on checker, Auto + MN + CR + CBF, smoothness 1.5 and 3 | scaled filter W=2, radius eq. 16, Auto switch | ≤ 1e-5 |
| R4 | Resample size rounding: 63×47 × 0.37 | U5 | exact dims |
| R5 | Bicubic spline on stars with clamp 0.3 vs 1.0 | linear-clamp rule, U3 | ≤ 1e-5 |
| R6 | Quintic B-spline ×2 on stars FWHM 1.4, clamp 0.3/1.0 | prefilter poles, floor and ceiling (k_s, k_p) | ≤ 1e-4 |
| G1 | Rotation 3°, and Resample ×1.5 / ×0.8, and DynamicCrop 10°: Auto vs explicit Lanczos-3 vs BicubicSpline | U1 (doc conflict, all three tools) | identify, ≤ 1e-5 |
| G2 | Rotation 3°, 33°, 90°, 180°, CW flag; optimizeFast off at 90° | canvas size (U2), centre (U4), angle sign | dims exact, ≤ 1e-5 |
| G3 | Rotation 3°, gammaCorrection on, RGB | sRGB linearisation | ≤ 1e-5 |
| D1 | DynamicCrop unrotated at an integer position | lossless path | exact |
| D2 | DynamicCrop fractional centre, angle 10°, scale 0.5 and 2 | U7 mapping, Auto choice | ≤ 1e-5 |
| D3 | DynamicCrop rectangle partly outside, fill (0.2, 0.4, 0.6) | fill handling | exact in the fill region |

Auto-crop has **no oracle** (PixInsight has no auto-crop). Substitute: synthetic frames with known NaN or fill borders, including concave and ragged shapes. The rectangle is checked against a brute-force O(n⁴) search on 32×24.

Time-box: if the quintic ceiling (R6) can't be matched in 2 rounds, ship the floor only and document it.

## 6. Tests
**Unit tests:**
- `interp`:
  - `kernels_partition_of_unity` (all phases, every algorithm except Lanczos before correction)
  - `lanczos_moment_correction_exact` (Σw = 1, centroid = d, ≤ 1e-6)
  - `keys_reproduces_quadratic`
  - `bicubic_clamp_linear_on_spike` (a hot pixel next to a background gives no undershoot below the background)
  - `lanczos_clamp_formula_cases` (r ≥ 1, c < r < 1, r ≤ c)
  - `quintic_interpolates_samples` (at integer coords ≤ 1e-5)
  - `quintic_floor_removes_ring`
  - `auto_rule_thresholds` (fx = 1.33 → bicubic, fx = 2 → MN, r = 3)
  - `nan_in_footprint_is_none`
  - `gamma_roundtrip`
- `geometry`:
  - `fast_rotate_four_times_identity`, `mirror_twice_identity`, `r90cw_left_becomes_top`, `fast_rotate_cfa_reanchored`
  - `rotate_canvas_contains_all_pixels` (the sum of the interior is preserved within 1 % for a centred blob)
  - `rotate_90_equals_fast`
  - `integer_resample_up_down_lossless`
  - `bin_average_preserves_mean`
  - `bin_discards_partial_blocks`
  - `resample_half_then_double_close` (smooth image, RMS ≤ 0.01)
  - `dynamic_crop_unrotated_equals_crop`
  - `dynamic_crop_rotated_star_position` (a star at a known position lands at the predicted output pixel ± 0.05 px)
  - `auto_crop_matches_bruteforce` (10 random ragged masks)
  - `auto_crop_none_when_clean`
  - `auto_crop_detects_fill_constant`
  - `cfa_interpolating_op_errors`
  - `bad_inputs_error` (factor 1 or 0, angle NaN, size 0, 1×1 image)

**Oracle:** `tests/oracle_geometry.rs` (`#[ignore]`): `oracle_geometry_fast`, `_integer`, `_resample_kernels`, `_resample_down`, `_rotation`, `_dynamic_crop`.

**Real data** (`#[ignore]`):
- `realdata_p02_rosette_autocrop` on `result.fit`, a Siril stack with registration borders:
  - The bounds leave no NaN, ≤ 0 or fill pixels inside.
  - The area is ≥ 97 % of the brute-force optimum (computed on a 4× downsampled mask).
  - The crop removes ≤ 6 % of the frame (the observed border is a few tens of px; refine the number on first run and record it in the report).
- `realdata_p02_m101_autocrop`:
  1. Batch-stack M101 R into temp (shared alignment).
  2. auto_crop.
  3. Accept: the cropped master has no non-finite pixel; then `gradient::remove_gradient` on it runs without Err.
- `realdata_p02_rosette_rotate`: rotate 7.5° with Auto, then rotate −7.5°, crop the centre 2000×1500 and compare with the original.
  - Star centroid shift ≤ 0.05 px (via `stack::detect_stars` + matching).
  - Background RMS difference ≤ 0.5 σ_noise.
  - Release time ≤ 1.5 s per rotate.
- `realdata_p02_resample_m101`: Resample ×0.5 with Auto (= MN). Check stars: no aliasing moiré. The checker energy check (FFT is not available) is replaced by a no-negative-ring check: the minimum around the 20 brightest stars must be ≥ the local background − 3σ.

## 7. Part A: engine deliverables
- New: `src/interp.rs` and `src/geometry.rs`, with unit tests.
- `pub mod interp; pub mod geometry;` in `src/lib.rs`.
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
- `tests/oracle_geometry.rs`, `research/oracle/tools/geometry.py`, and `research/oracle/geometry.md` (rung table, U1–U7 answers).
- Hand-off note for P08: a short section in `research/oracle/geometry.md` called "Migrating stack::warp". It maps `stack::Interp::{Bilinear, Bicubic, Lanczos3}` to `interp::Algo` and notes the behaviour deltas:
  - The current Bicubic is Catmull-Rom with a = −0.5, the same as Keys, but clamped to the 2×2 min/max rather than the doc's linear clamp.
  - The current Lanczos-3 uses sum-normalised weights, not moment-corrected ones.

## 8. Part B: GUI, SPEC, ROADMAP
**Prepare step: extend the existing "Crop the edges" card** (renamed **"Crop and straighten"**, pi_name "Crop / DynamicCrop / Rotation"):
- **Beginner primary:** "Auto-crop stacking edges", which calls `auto_crop` and logs the rect. It is enabled when `auto_crop_bounds` is Some, with the hint "No ragged edges found" otherwise. The existing "Crop to selection" stays as the second button (a selection is needed).
- **Advanced:**
  - Rotate by angle, with a numeric field and the CW toggle. A live rotated outline is drawn on the preview: the DynamicCrop rectangle is the yellow selection plus an angle.
  - "Rotate selection with angle", which applies `dynamic_crop`.
  - Interpolation picker (Auto default) and clamping (0.3).
  - Gamma-correct toggle, which defaults to on when `stretched()` (doc: "should be enabled to rotate [non-linear images]"; design choice to automate it).
- **Fast buttons row** (always visible, small): ⟲90, ⟳90, 180, ⇋, ⇅, through `fast_rotate`. They are lossless, so they are allowed in any state.
- **Hint:** "Auto-crop removes the ragged border left by stacking. Do it before removing gradients."

**Finish step: new card "Resize for sharing"** (`Resample / IntegerResample`):
- Beginner control: *Long edge (px)* (default 2048).
- Primary: "Resize".
- Advanced: relative %, keep aspect, algorithm, smoothness, gamma, and "Bin instead (integer factor, linear data)" with factor and mode.
- Hint: "Resizes the open image. Undo restores the full size."

**Rules:** interpolating ops on a CFA mosaic are disabled, with the hint "Debayer first". Fast rotations and crops are fine.

**SPEC.md:**
- New section "## Geometry (`src/geometry.rs`, `src/interp.rs`)" after "Editing tools" Crop, with subsections Interpolation (doc + eqs), FastRotation, Rotation, Resample, IntegerResample, DynamicCrop and Auto-crop (design choice).
- Update "Registration → Warp" only to cross-reference; P08 changes it.

**ROADMAP:** the Progress line for #8 done and #42 (API) done, with the registration migration pending in P08. Remove "DynamicCrop rotation and scaling", "Resample" and "auto-crop of stack edges" from "Deferred within these items".

## 9. Acceptance
- [ ] Unit tests (≥ 25 new) green; the Windows check is clean.
- [ ] Oracle: F1, I1 and D1 exact; R1–R5, G1–G3 and D2–D3 ≤ 1e-5; R6 ≤ 1e-4 or documented. U1–U7 answered in `research/oracle/geometry.md`.
- [ ] Auto-crop matches brute force on 10 synthetic masks; the realdata tests pass with the recorded numbers.
- [ ] Round-trip rotate on Rosette: centroid shift ≤ 0.05 px.
- [ ] Release timings within budget, reported.
- [ ] Click-through on Rosette (auto-crop, rotate 5°, crop selection with an angle, 90° buttons, resize to 2048) and M101 (auto-crop after combine). Screenshots, listing each click.
- [ ] `interp` API matches §4 exactly (frozen for P08/P14). Any change needs a controller note.
- [ ] No WCS keyword survives any geometry op, crop included (unit test `wcs_keywords_dropped` covers crop too).

## 10. Risks and open questions
1. **Ownership of #42 (resolved: P02 owns it; RECONCILE.md §4, P08 is a consumer that adds `Lanczos5`).** README maps #42 to P08, and this brief puts the interpolation layer in P02. Proposed split:
   - P02 builds and freezes `src/interp.rs` and uses it in geometry.
   - P08 migrates `stack::warp` onto it and adds Lanczos-5 and the StarAlignment auto rule.
   - The README coverage table should read "#42: P02 (API) + P08 (registration)".
2. **Doc conflict over Auto for rotations** (Lanczos-3 vs bicubic spline). G1 resolves it; until then use bicubic spline per InterpolationAlgorithms §8.1. Note that three tool pages (Rotation, Resample for enlargements and small reductions, DynamicCrop for rotations) say Lanczos-3 instead.
3. The quintic B-spline ceiling has several terms whose second-difference definitions are paraphrased in the doc. Risk: R6 not exact. Mitigation: the time-box; the floor alone already removes the dark rings.
4. W1-T is the only shared edit; the controller merges it before wave 1. The later Part B swap of `color::combine` to `auto_crop_bounds` is serial (Part B).
5. Changing `color::combine` to the optimal-rectangle auto-crop changes its crop on M101 (it may get bigger). Re-baseline and re-run the M101 guided flow in Part B.
