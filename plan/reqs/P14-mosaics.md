# P14 — Mosaics (MosaicByCoordinates, AlignByCoordinates, GradientMergeMosaic, MosaicPlanner hand-off)

> ROADMAP items: #24 (MosaicPlanner = #38, owned by P21; this package provides its geometry helpers) · Wave: 4 · Effort: L · Depends on: P10 (WCS + solve; **final API in §4**, RECONCILE rows 3 and 8: `Wcs::{from_center, pix_to_sky, sky_to_pix, without_distortion, scale_arcsec, rotation_deg, flipped, to_keywords(height)}`, `wcs_of`, `solve`, `astrometry::reproject`); P02 (`interp::Plane`), P08 optional (surface-spline distortion inside solutions is P10's job) · Parallel-safe with: P12, P13; P15 calls `astrometry::reproject` (P10 owns it)

## 1. Goal and user value
A user who shot two or more overlapping panels of a large target gets one seamless image:
1. Solve each panel.
2. Reproject them all onto one common sky frame.
3. Merge them so the seams disappear.

AlignByCoordinates also lets the user register frames that share no stars, for example narrowband against broadband or a different scope. Its "undistort" mode removes a panel's modelled lens distortion.
- **Workflow step:** Stack. It is a "Build a mosaic" card after stacking, because it combines finished per-panel masters.
- **Frequency:** mosaics are rare in the 30 videos. They have no count in research/videos.md, but they are a standing ROADMAP L item, and PixInsight build 1695 (1.9.4 series) fixed MosaicByCoordinates/AlignByCoordinates and build 1718 (1.9.6 series) added "new mosaic features" (research/official-tutorials-and-releases.md).
- **P15:** MGC needs the same reprojection to bring a wide-field reference onto the target.

## 2. PixInsight reference (clean-room sources only)

**Docs**
- `/Applications/PixInsight/doc/scripts/MosaicByCoordinates/MosaicByCoordinates.html`
- `/Applications/PixInsight/doc/scripts/AlignByCoordinates/AlignByCoordinates.html`
- `/Applications/PixInsight/doc/tools/GradientMergeMosaic/GradientMergeMosaic.html`
  - The doc page says "© 2011 Georg Viehoever, published under LGPL 2.1". The **module code is LGPL**, so the implementer works only from the doc text and the papers it cites:
    - Agrawal & Raskar, *Gradient Domain Manipulation Techniques in Vision and Graphics* (ICCV 2007 course)
    - Pérez, Gangnet & Blake, *Poisson Image Editing*, SIGGRAPH 2003
  - Never read the module source.
- `/Applications/PixInsight/doc/scripts/MosaicPlanner/MosaicPlanner.html`

**MosaicByCoordinates (doc)**
- **Registration by reprojection.** For each output pixel: compute sky coordinates via the frame's solution, then the tile pixel via the tile's own *full* solution (distortion included), then interpolate.
- **The common frame has a linear solution.** It has five parameters, each automatic unless fixed. They are computed in this order:
  1. **Resolution:** the finest pixel scale among the inputs (″/px).
  2. **Rotation:** taken from the **first** image in the list.
  3. **Centre and projection, together:**
     - The projection depends on the total angular size, which is the largest input diagonal plus the spread of the centres. The rule is:
       | Total angular size | Projection |
       |---|---|
       | < 10° | gnomonic (TAN) |
       | 10–90° | Mercator |
       | > 90° | stereographic |
       | ≥ 180° | Hammer–Aitoff |
     - The centre is found iteratively. Start from the mean of the input centres. Project every input; the bbox centre becomes the new estimate, *mixed with the previous one*. Stop when the correction is < 0.5 px, at most 20 iterations.
  4. **Dimensions:** twice the largest horizontal (vertical) distance from the centre to the bbox, so the frame is symmetric about its centre.
- **Interpolation.** Auto chooses by scale change:
  - cubic B-spline below about 0.25
  - Mitchell–Netravali for 0.25–0.6
  - Lanczos-3 otherwise
  - Clamping threshold default 0.3.
- **Output.** Each tile is a full-mosaic-size f32 image with the common WCS. Uncovered pixels are **0**. Suffix `_ra`.

**AlignByCoordinates (doc)**
- **Align mode:** the output takes the reference's geometry, including the reference's distortion.
- **Undistort mode:** the solution is reduced to its linear part (CD matrix). The output is sized to the reprojected bbox, so it is slightly larger and its centre shifts.
- Output is f32. Keywords are copied and the WCS is overwritten. Uncovered pixels are 0.

**GradientMergeMosaic (doc)**
- **Model.** Seams are hidden by solving in the gradient domain, like a "membrane". Texture and noise differences are not hidden.
- **Data mask.** A pixel is data if any channel is > black point (default 0). Otherwise it is transparent background.
- **Combination types:**
  - Overlay: the last image wins; order matters.
  - Average: the mean of the non-background pixels; order is irrelevant. This is the default (`type = 1`).
- **Shrink radius** (default 1): removes pixels within *radius + 1* px of the true border. The doc: "If shrink radius is 1, pixels are removed if they have a maximum distance of 2 pixels".
- **Feather radius** (default 10): smooths the transition near seams, so stars on a seam don't create artefacts.
- **Generate mask:** a bitwise mask where image k of n contributes `2^(n−k)`, rescaled for display.
- **Use hints:**
  - Run linear fit / frame adaptation first.
  - Stretched data behaves better.
  - Raise the shrink radius if seams persist.
  - Raise the feather radius for stars on seams.

**MosaicPlanner (doc; P21 owns the GUI)**
- Field formula: s = 206.265·p/f ″/px.
- Tiles are spaced by (field − overlap) measured in the tile's own TAN projection. Each tile gets its own gnomonic solution at the camera position angle.
- "Keep tiles parallel" turns each tile so it keeps the reference tile's orientation on the image.
- Output: a table of tile, RA, Dec and rotation; CSV also includes degrees.

**Parameters (`research/oracle/process-parameters.md`, verbatim)**
```
## GradientMergeMosaic
targetFrames = []  type = 1  nShrinkCount = 1  nFeatherRadius = 10  blackPoint = 0  generateMask = false
Overlay = 0  Average = 1
```
- MosaicByCoordinates and AlignByCoordinates are scripts, so their parameters come from the doc text: suffix `_ra`, clamping 0.3, and on-error Continue/Abort/Ask.

**Unknowns (oracle questions)**
- U1. The GMM solver details: Dirichlet versus Neumann boundary at the mosaic edge, and how Average-mode gradients are formed (mean of gradients versus gradient of the mean).
- U2. The feather shape: linear ramp versus Gaussian, applied to the gradient field or to the result.
- U3. The exact mixing weight in the MosaicByCoordinates centre iteration ("mixed with the previous one").
- U4. The rotation sign convention ("Rotation (deg)") relative to the CD matrix.
- U5. Whether "black point" counts `≤` or `<`. The doc says both: "less than or equal" in the description and "less than" in the parameter section.

## 3. Scope
**In**
1. `reproject(img, src_wcs, dst_wcs, w, h, interp) -> Image`: owned by P10 as `astrometry::reproject` (RECONCILE row 8); P14 calls it and keeps `reproject_bbox` plus the 16 px grid speed-up in `mosaic.rs`. Used by AlignByCoordinates, MosaicByCoordinates and P15.
2. `mosaic_frame(inputs) -> Frame`: the five-parameter automatic geometry, each parameter overridable.
3. `undistort(img, wcs)`, the AlignByCoordinates undistort mode.
4. `gradient_merge(tiles, params)`: an Average/Overlay Poisson merge with shrink, feather, black point and an optional mask.
5. Photometric pre-match before merging: a per-tile linear fit (scale + offset) against the overlap with already-merged tiles, using robust least squares on overlap pixels. The doc's "frame adaptation / LinearFit" hint is built in as a design choice, default on.
6. Planner geometry helper `plan_tiles(center, pa, fov, overlap, nx, ny) -> Vec<(ra, dec, pa)>`. P21 builds the GUI on it.
7. Batch: a list of solved masters in, one merged mosaic out, written as XISF with the common WCS keywords.

**Out / deferred**
- Interpolation modes other than the existing `stack::Interp` (Bilinear, Bicubic, Lanczos3). Mitchell–Netravali and B-spline come with P02 (Resample); map Auto onto them once they exist.
- MARS-referenced tile adaptation (P15/MARS, infeasible).
- Per-filter project mode (AstrometricRegistration).
- **[R-d] In (moved from P10 §3):** mosaic-frames AstrometricRegistration (registering the frames of a mosaic project against each other through their WCS). It is built on `mosaic_frame` + `astrometry::reproject`.
- Full-mosaic-size tile files on disk. Keep tiles in memory as cropped bbox + offset instead (design choice, §4).

## 4. Design

**API from P10 (final; RECONCILE.md rows 1-3)**
```rust
// src/astrometry/mod.rs
pub enum Projection { Tan, Stg, Zea, Sin, Car, Mer, Ait }
pub struct Wcs { pub proj: Projection, pub crval: [f64; 2], pub crpix: [f64; 2], pub cd: [[f64; 2]; 2], /* + optional distortion */ }
impl Wcs {
    pub fn from_center(proj: Projection, center: (f64, f64), scale_arcsec: f64, rotation_deg: f64, w: usize, h: usize, flipped: bool) -> Wcs; // P10 adds it (row 2)
    pub fn pix_to_sky(&self, x: f64, y: f64) -> Option<(f64, f64)>;
    pub fn sky_to_pix(&self, ra: f64, dec: f64) -> Option<(f64, f64)>;
    pub fn without_distortion(&self) -> Wcs;     // P10 adds it (row 3); used by undistort
    pub fn scale_arcsec(&self) -> f64;           // geometric mean of CD singular values
    pub fn rotation_deg(&self) -> f64;  pub fn flipped(&self) -> bool;
    pub fn to_keywords(&self, height: usize) -> Vec<(String, String)>;   // CTYPE/CRVAL/CRPIX/CD (+ distortion)
}
pub fn wcs_of(img: &Image) -> Option<Wcs>;
pub fn solve(img: &Image, hints: &Hints, p: &SolveParams, index: Option<&blind::Index>, cone: &mut ConeFn, progress: &progress::Progress) -> Result<(Wcs, Report), String>; // P10 §4.1
pub fn reproject(img: &Image, from: &Wcs, to: &Wcs, w: usize, h: usize, interp: stack::Interp) -> Result<Image, String>;               // P10 owns it
```
- **Ask P10:** the pixel convention must be stated and tested: 0-based centres, as `stack::warp` uses, versus FITS 1-based CRPIX. P14 tests a round-trip `sky_to_pix(pix_to_sky(p)) == p` to 1e-6 px.

**Module:** `src/mosaic.rs`
```rust
pub struct Frame { pub wcs: astrometry::Wcs, pub width: usize, pub height: usize, pub iterations: usize }
pub struct FrameOverrides { pub proj: Option<Projection>, pub center: Option<(f64, f64)>, pub scale_arcsec: Option<f64>, pub rotation_deg: Option<f64>, pub size: Option<(usize, usize)> }
pub fn mosaic_frame(tiles: &[(usize, usize, &astrometry::Wcs)], o: &FrameOverrides) -> Result<Frame, String>;
// `reproject` itself is `astrometry::reproject` (P10, NaN where the source has no data); P14 builds `reproject_bbox` on it.
pub fn reproject_bbox(img: &Image, src: &astrometry::Wcs, dst: &astrometry::Wcs, w: usize, h: usize, interp: stack::Interp) -> Result<(Image, usize, usize), String>; // crop + offset
pub fn undistort(img: &Image, wcs: &astrometry::Wcs, interp: stack::Interp) -> Result<(Image, astrometry::Wcs), String>;
pub enum MergeKind { Overlay, Average }
pub struct MergeParams { pub kind: MergeKind, pub shrink: usize, pub feather: usize, pub black_point: f32, pub adapt: bool, pub mask: bool }
impl Default for MergeParams { /* Average, 1, 10, 0.0, true, false — doc defaults + adapt (design) */ }
pub struct Placed { pub img: Image, pub x0: usize, pub y0: usize }
pub fn gradient_merge(tiles: &[Placed], w: usize, h: usize, p: &MergeParams, progress: &progress::Progress) -> Result<(Image, Option<Image>), String>;
pub fn plan_tiles(center: (f64, f64), pa_deg: f64, fov_deg: (f64, f64), overlap: f64, left: usize, right: usize, up: usize, down: usize) -> Vec<(f64, f64, f64)>;
```

**No-data convention (decision).**
- DarkField uses **NaN** for no data (`Image` doc comment and `stack::warp`). PixInsight writes **0**.
- `reproject` returns NaN. `gradient_merge` treats NaN *or* ≤ black point in all channels as background (U5).
- On export, an option "fill no-data with 0 (PixInsight-compatible)" defaults on for XISF/FITS tile files, because downstream tools expect 0.

**Algorithm**
1. **Reproject.** For each output row (rayon), map each pixel through `dst.pix_to_sky` and then `src.sky_to_pix`.
   - Pixels that are `None` or outside the source stay NaN.
   - Interpolation uses `interp::Plane::new(p, w, h, interp.algo(), &opts, radii).sample(x, y)` (P02's layer). **No `stack.rs` edit** (RECONCILE row 16).
   - Speed: evaluate the exact mapping on a 16 px grid and bilinearly interpolate the source coordinates inside each cell. Check the max error on cell corners and centre; if it is > 0.01 px, fall back to exact per pixel for that cell. `// ponytail: grid-interpolated mapping, exact per-pixel if a cell exceeds 0.01 px`.
2. **Frame.** Follow the doc order exactly:
   - scale = min over the tiles
   - rotation = tile[0].rotation, flip = tile[0].flip
   - Centre and projection loop:
     1. Start at the mean of the tile centres, as unit-vector average and normalised (design, to avoid an RA wrap).
     2. Build the frame. Project each tile's 4 corners and 4 edge midpoints. Take the bbox, and new centre = sky at the bbox centre.
     3. Mix: `c ← 0.5·c_prev + 0.5·c_new` (U3; 0.5 is a design choice).
     4. Stop when the move is < 0.5 px or after 20 iterations (doc).
   - Projection by total angular size, with the doc thresholds 10°/90°/180°.
   - size = 2·max|dx|, 2·max|dy| (doc).
   - Guard: Err if w·h > 400 MP, with a message showing the size. The doc warns that mosaics "can come out enormous".
3. **Adapt (design; doc hint).** Process tiles in list order, with tile 0 as the reference.
   - For each next tile, take overlap pixels against the running merge.
   - Fit `y = a·x + b` per channel by an iteratively reweighted fit: 3 passes, rejecting |r| > 3σ.
   - Apply the fit to the tile if ≥ 1000 overlap pixels; otherwise warn and skip.
4. **Gradient merge** (Pérez 2003 / Agrawal–Raskar; constants are design unless marked):
   1. **Data mask** per tile: finite and any channel > black point.
   2. **Shrink.** Erode the mask by `shrink + 1` px (doc semantics) with a square structuring element.
   3. **Guidance gradient field.** Use forward differences per tile: g_x, g_y, valid only where both pixels are in the eroded mask.
      - Overlay: the last valid tile's gradient wins.
      - Average: mean of the valid tiles' gradients.
   4. **Feather.** Near seam pixels (where the contributing set changes), blend the tile gradients over `feather` px with a linear distance ramp. Use a distance transform of each mask, weight = clamp(d/feather, 0, 1) (U2).
   5. **Target.** Solve ∇²u = div g on the union mask.
      - Boundary: Neumann at the union border (design; U1).
      - Pin the mean of u to the mean of the "Average" composite, so absolute levels stay put. A membrane with only gradients has a free constant.
   6. **Solver.** Multigrid V-cycles (Gauss–Seidel red-black smoother, 2 pre + 2 post, coarsest ≤ 32 px) until the residual RMS is < 1e-6 of the data range, at most 30 cycles.
      - Unmasked pixels are excluded with mask-aware stencils.
      - Each channel is solved independently, in parallel across channels and red-black rows.
   7. **Output.** Union-mask pixels are the solution. Others are NaN, or 0 on export.
   8. **Optional mask:** Σ_k 2^(n−k)·[k covers], rescaled to [0,1] (doc).
5. **Undistort.** `dst = wcs.without_distortion()`. Project the 4 edges densely (every 16 px), take the bbox and shift CRPIX so the bbox fits, then reproject (doc).
6. **plan_tiles.**
   - Step = fov·(1 − overlap) in the reference tile's TAN plane, rotated by the PA.
   - Each tile centre comes from the reference TAN `pix_to_sky`.
   - The PA is the same for all tiles. "Keep parallel" belongs to P21.

**Constants**
| Item | Value | Label |
|---|---|---|
| Shrink | 1 | doc |
| Feather | 10 | doc |
| Black point | 0 | doc |
| Merge type | Average | doc |
| Centre iteration stop | 0.5 px | doc |
| Centre iteration cap | 20 | doc |
| Projection thresholds | 10/90/180° | doc |
| Clamp | 0.3 | doc; our warp clamps to the 2×2 neighbourhood, so this maps to "on" |
| Mixing weight | 0.5 | design |
| Grid step | 16 px | design |
| Grid tolerance | 0.01 px | design |
| Size cap | 400 MP | design |
| Adapt | 3σ, 1000 px | design |
| Multigrid parameters | — | design |

**Data:** none beyond the inputs.

**New dependencies:** none.

**Performance (release, M5 Pro)**
- **Reproject:** one 16 MP RGB tile into a 16 MP frame ≤ 0.6 s. Lanczos3 + grid mapping, rayon.
- **Gradient merge:** 4 tiles into a 30 MP RGB mosaic ≤ 6 s. Multigrid ≈ O(N), about 10 V-cycles.
  - It must run off the UI thread with progress ("Merging: channel 2/3, cycle 7, residual …").
- **Memory:** inputs + 2 f32 planes per channel for the solver. Warn above 50 % of RAM using the `batch::Plan::peak_bytes` pattern.

## 5. Oracle plan
Run PixInsight headless on synthetic inputs, per `research/oracle/README.md`.
- Scripts run through `run -x` with the script path and parameters as the doc gives them. Whether script parameters can be passed headless is **rung 0**. If not, only GradientMergeMosaic (a process) is oracle-testable.
- **Rung 0 (feasibility).**
  - Can MosaicByCoordinates or AlignByCoordinates run non-interactively on files carrying FITS WCS keywords only, with no XISF spline solution?
  - Does GradientMergeMosaic accept a file list headless?
- **Rung 1, GMM data mask and black point (U5).** Two 64×64 constant tiles (0.3, 0.5) that overlap 50 %, with black point 0 and then 0.3. Expect output: the seamless region equals the membrane solution; pixels exactly at the black point are classified [oracle].
- **Rung 2, shrink semantics.** One tile with a 1-px soft border (0.5×) and shrink 0/1/2. Measure the width of the excluded band. The doc says r + 1.
- **Rung 3, Average vs Overlay.** Tiles A = 0.2 + ramp and B = 0.4 + the same ramp, overlapping 30 %.
  - Overlay: the result keeps B's level in the overlap and is continuous.
  - Average: the overlap mean equals the mean of the two.
  - Measure the level offset of the whole result (U1 boundary/constant pinning).
  - Tolerance: RMS difference from PixInsight ≤ 2e-3 after removing a global constant, plus the constant itself reported.
- **Rung 4, feather (U2).** A star (Gaussian, peak 0.8) straddling the seam, with feather 0/10/20. Compare profiles.
- **Rung 5, MosaicByCoordinates geometry** (if rung 0 passes). Three tiles with analytic TAN WCS, rotations 0/5/−3°, scales 1.0/1.2/1.0″.
  - Compare the computed centre, scale, rotation and size. Scale and rotation must be exact; centre within 0.5 px; size ±2 px.
  - Repeat with a 15°-wide synthetic set to check the switch to Mercator.
- **Rung 6, AlignByCoordinates pixel parity** (if rung 0 passes). Reproject a synthetic star field between two TAN solutions. Pixel RMS ≤ 1e-3 with Lanczos3 on both.
- **No oracle** for adapt (our design) or `plan_tiles`. Substitute: round-trip checks (§6).

## 6. Tests
**Unit tests (`src/mosaic.rs`)**
- `reproject_identity_is_lossless`: identical WCS gives an exact copy (bilinear) and ≤ 1e-6 (Lanczos).
- `reproject_shift_matches_warp`: a pure-translation WCS pair gives the same result as `stack::warp` with that translation, ≤ 1e-6.
- `reproject_no_data_is_nan`: pixels outside the source are NaN. Nothing outside the image range appears.
- `frame_rules_doc`:
  - three tiles: scale = min; rotation = first tile's
  - projection: TAN < 10°, Mercator for 30°, Stg for 120°
  - size symmetric about the centre
  - iterations ≤ 20
- `frame_ra_wrap`: tiles at RA 359.8° and 0.2° give a centre near 0°, not 180°.
- `merge_constant_offset_tiles_seamless`: two tiles that differ by +0.05 (Average). Max |∂x| across the seam ≤ 1e-4 and no step > 3σ_noise.
- `merge_preserves_interior_gradients`: the merged-result gradient equals the tile gradient within 1e-5, away from seams by more than feather + shrink.
- `merge_shrink_semantics`: shrink 1 removes a 2-px border (doc).
- `merge_mask_bits`: three tiles give mask values 4/2/1 combined as the doc describes.
- `merge_rejects_empty_and_mismatched_channels`: Err rather than a panic for 0 tiles, mono+RGB mix and 1×1 tiles.
- `undistort_linear_is_noop`: a WCS without distortion returns the same image size ±1 px and pixels ≤ 1e-6.
- `plan_tiles_overlap`: 3×1 at 20 % overlap, adjacent centres separated by 0.8·fov (≤ 1e-6 deg) in the TAN plane.

**Synthetic mosaic from M101 (no real mosaic exists)**
- `realdata_mosaic_m101_synthetic`, `#[ignore]`:
  1. **Build the truth.**
     - Start from the DarkField M101 RGB combine (4627×3479×3, after gradient removal).
     - Assign a truth WCS analytically: TAN, centre (210.802°, +54.349°), scale 206.265·3.8/1325 = 0.5916″/px, rotation 0, no flip.
     - If P10 is ready, also store the real solve for the rung below; the truth test doesn't need it.
  2. **Cut 4 tiles** in a 2×2 layout, each 2600×2000 px, about 25 % overlap. Each tile gets a distinct:
     - rotation (0, +3°, −2°, +5°), via `stack::warp` with a similarity transform about the tile centre
     - sub-pixel offset (0.3, 0.7 px)
     - additive plane gradient (up to 0.02 across the tile)
     - multiplicative gain (0.9–1.1)
     - fresh Gaussian noise σ = 0.002
  3. **Derive each tile's WCS analytically** by composing the truth WCS with the tile's inverse warp: CRPIX shifted, CD rotated. This way the test checks the reprojection maths rather than a tautology.
  4. **Run** `mosaic_frame` → `reproject_bbox` ×4 → `gradient_merge` (Average, adapt on).
  5. **Acceptance:**
     - The frame scale equals the truth scale (exact). Rotation = tile 0's (exact).
     - Star positions: 200 brightest stars matched to the truth image after reprojection of the truth into the mosaic frame. Median offset ≤ 0.1 px, 95th percentile ≤ 0.25 px.
     - Seam visibility: along each seam line, |mean(left 20 px) − mean(right 20 px)| on sky pixels ≤ 0.5·σ_noise.
     - Flux: the median ratio mosaic/truth over stars is within 2 % (the gain differences are removed by adapt).
     - Runtime ≤ 8 s total, release.
- `realdata_mosaic_m101_resolve` (`#[ignore]`, risky, separate rung):
  - Re-solve each tile with P10 instead of using the analytic WCS.
  - Same acceptance, but star offsets are relaxed to median ≤ 0.3 px.
  - Flagged risky: 0.59″/px tiles at high galactic latitude are star-poor (~100–300 Gaia stars per tile). If the solve fails, the test reports and skips; it does not fail Part A.
- `realdata_align_rosette_by_coords` (`#[ignore]`, needs P10):
  - Solve the Rosette `result.fit`. Rotate it by 7° via warp and re-solve, then AlignByCoordinates back.
  - The difference against the original, on stars, is ≤ 0.3 px median.

**Oracle test:** `tests/oracle_mosaic.rs` (`#[ignore]`) with rungs 1–6 per §5.

## 7. Part A: engine deliverables
- **New:** `src/mosaic.rs`, `tests/oracle_mosaic.rs`, `research/oracle/mosaic.md`.
- **No `stack.rs` edit** (RECONCILE row 16): the sampler extraction is deleted; use `interp::Plane`.
- **`pub mod`:** `pub mod mosaic;`.
- **Reuse:** `stack::{Interp, warp kernels, detect_stars}`, `median_sigma`, `io::write_xisf`, `batch::Plan::peak_bytes` style memory estimate.

## 8. Part B: GUI, SPEC, ROADMAP
**Card: "Build a mosaic"** (`t::card(.., "MosaicByCoordinates + GradientMergeMosaic", ..)`) on the Stack step, below the batch wizard.
- **Beginner control:** an "Add panels…" file list (solved XISF/FITS masters). Each row shows solved or unsolved, with a "Solve" button calling P10.
- **Primary button:** **Build mosaic** (off-thread, progress in the status bar, cancel). It opens the result as the current image.
- **Advanced:**
  - projection, centre, scale, rotation and size overrides, plus a **Calculate** button that shows the frame and size without processing (doc)
  - interpolation
  - merge type (Average/Overlay)
  - shrink radius, feather radius, black point
  - adapt levels on/off
  - generate mask
  - "Save registered panels too" (with a 0-fill note)
- **Second small card: "Align by coordinates"** (AlignByCoordinates).
  - Beginner control: reference file picker.
  - Primary button: **Align current image to reference**.
  - Advanced: an Undistort mode toggle.
- **Linear/non-linear:** allowed on both. The hint for stretched data: "Stretched panels merge with fewer artefacts (PixInsight doc); linear is fine if levels match."
- **Hint copy:** "Each panel must be plate-solved. Panels are placed by their sky coordinates, then blended so seams disappear. Texture or noise differences between panels can still show."
- **Planner:** P21 shows its UI. P14 only exposes `plan_tiles`.

**SPEC.md:** a new "Mosaics" section after "Registration": reprojection, frame rules (doc), merge algorithm (design), and the no-data convention.

**ROADMAP:** "#24 mosaics: reprojection by WCS, automatic mosaic frame, gradient-domain merge; synthetic 2×2 M101 test; not done: MARS adaptation, per-filter projects".
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] All unit tests pass. `reproject_shift_matches_warp` ≤ 1e-6. `merge_constant_offset_tiles_seamless` meets its bound.
- [ ] `realdata_mosaic_m101_synthetic` meets all §6 numbers within the time budget.
- [ ] The oracle notes record rung 0. GMM rungs 1–4 are run, with RMS ≤ 2e-3 after constant removal, or the deviation is explained.
- [ ] No `stack.rs` edit; existing tests still pass and the Windows target adds no warning.
- [ ] No panic for: an empty list, tiles without a WCS (Err naming the file), a size over the cap (Err with the size), mono/RGB mix, or NaN-only tiles.
- [ ] Memory guard is triggered and a warning is shown above 50 % RAM.
- [ ] GUI click-through on the synthetic tiles (written to scratch): Calculate shows the frame, then Build, with a screenshot of the seamless result and the mask.

## 10. Risks and open questions
- **LGPL boundary.** The GradientMergeMosaic doc is LGPL-licensed documentation of LGPL code. Reading the doc is allowed (public documentation). Reading or porting the code is forbidden. Our Poisson solver follows Pérez et al. 2003.
- **Distortion.** Mosaic quality depends on P10 modelling distortion (the doc stresses spline solutions). If P10 ships linear WCS only, edge mismatch in the overlaps can reach several px on short-focal tiles. Record this as a P10 dependency, not a P14 bug.
- **Memory.** Large mosaics (≥ 100 MP RGB) need about 3 × 4 B × N for the solver. Streaming or tiling the solver is deferred: `// ponytail: whole-frame multigrid; tile with overlapping blocks if mosaics exceed RAM`.
- **Coordination with P21:** P21 must import `mosaic::plan_tiles` and not reimplement it.
- **`stack.rs`:** P14 makes no edit (RECONCILE row 16).
- **User decision:** none blocking.
