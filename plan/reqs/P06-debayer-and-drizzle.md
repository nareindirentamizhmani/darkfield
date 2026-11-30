# P06 — Debayer (VNG, Superpixel, X-Trans) and DrizzleIntegration (incl. CFA drizzle, Fast Drizzle)

> ROADMAP items: #14, #25 · Wave: 2 · Effort: M (debayer S–M, drizzle M) · Depends on: P09 (merged first; makes the `integrate.rs`/`main.rs` edits we need: `normalization`, `stats.rescale`, `impl Default for RunOptions`), P08 (merged first; makes `Transform::map` pub in `stack.rs`), P05c only for X-Trans *real* data (engine works on any `Cfa`, synthetic tests don't need P05) · Parallel-safe with: everything except P08/P09 (conflict matrix: P09 → P06, P08 → P06). **Coordinate with:** P08 (distortion model plugs into drizzle's `map` closure), P12 (CFA-drizzled masters preserve photometry for SPCC).

## 1. Goal and user value
Every one-shot-colour (OSC/DSLR) user, including this user's Rosette Canon 40D data, goes through debayering. DarkField only has **bilinear**, which the Debayer doc says "tends to smooth sharp edges, generating color artifacts and degrading small-scale detail as a result of aliasing".

This package adds:
- **VNG** (PixInsight's default `debayerMethod = 2`).
- **Superpixel**, for oversampled data.
- **X-Trans** support for Fujifilm.
- **DrizzleIntegration**, including **CFA (Bayer) drizzle**. The Debayer doc says this "is the recommended procedure to generate integrated color images from CFA raw data". Debayering "should be intended exclusively for generation of temporary working images".
- **Fast Drizzle** (1.9.0: "on by default in WBPP and FBPP. It makes circular, Gaussian and variable-shape kernels practical"; `research/official-tutorials-and-releases.md`).

Placement:
- **Stack** step (batch wizard): debayer method and drizzle options.
- **Prepare** step: the existing debayer card gets the method choice.

Sources: OSC workflows are 9 of the 30 videos (`research/videos.md`: lukomatico ×4, Zelinka Part 4, Hidden Light, Lochaber, and "SPCC — Working with Color Sensors", whose chapter is "Color calibration and drizzle"). ROADMAP "Findings" for #14: "build VNG next, not AHD. For final data they recommend CFA drizzle over debayering."

## 2. PixInsight reference (clean-room sources only)
- **Debayer:** `/Applications/PixInsight/doc/tools/Debayer/Debayer.html`, read in full.
  - Superpixel: "takes the four CFA pixels (2x2 matrix) and uses them as RGB channel values for one pixel … (averaging the two green values)… half its width and half its height".
  - Bilinear: "3x3 … can't directly recover colors on one-pixel wide image borders. The current implementation copies border pixel values from neighboring pixels".
  - VNG: "5x5 pixel neighborhood … computes intensity gradients in the eight directions … computes a threshold and takes only gradients below this threshold … interpolated … along the directions of the remaining gradients … can't directly recover colors for 2-pixel wide image borders. The current implementation copies border pixel values from neighboring pixels".
  - X-Trans: "It can also handle the X-Trans sensor matrix … This parameter [pattern] is ignored for images acquired with X-Trans sensors: the CFA patterns are always extracted from existing image properties". **The method used for X-Trans is not documented** (U-XT).
  - Output naming: `_RGB_SuperPixel`, `_RGB_Bilinear`, `_RGB_VNG`.
  - Noise and signal evaluation on the raw CFA: out of scope, owned by grading/P09.
- **VNG paper:** E. Chang, S. Cheung, D. Y. Pan, "Color filter array recovery using a threshold-based variable number of gradients", Proc. SPIE 3650, pp. 36–43, 1999. Exact formulas are taken from the Stanford Psych 221 (1999) write-up by Ting Chen, http://acorn.stanford.edu/psych221/projects/1999/tingchen/algodep/vargra.html, raw HTML read this session (no code):
  - 5×5 window numbered 1..25 row-major, centre 13.
  - The eight gradients at a red centre (blue is symmetric) and at a green centre are copied verbatim in §4.2.
  - Threshold `T = k1·Min + k2·(Max − Min)`, with k1 = 1.5 and k2 = 0.5 "determined empirically". Keep gradients **< T**.
  - Directional colour sums give the result `G13 = R13 + (Gsum − Rsum)/n` and `B13 = R13 + (Bsum − Rsum)/n`.
  - The page has one typo, `|B25 − R13|` in Gradient SE at a red centre; it should be `|R25 − R13|`.
  - The page **does not give the region averages for the green-centre case**. Ours are a design choice (§4.2, U-V1).
- **DrizzleIntegration:** `/Applications/PixInsight/doc/tools/DrizzleIntegration/DrizzleIntegration.html`, read in full. The equations were rendered from `images/eqn_0017.svg` … `eqn_0029.svg` this session:
  - eq. 3: `I(xo,yo) = Σ_i Σ_(xi,yi) d(xi,yi) · a(xi,yi,xo,yo) · w(xi,yi) / W(xo,yo)`.
  - eq. 4: `W(xo,yo) = Σ_i Σ a·w`, where a = "area of the intersection between the drop and the output pixel", and `w(xi,yi) = w_i` ("weights are global").
  - eq. 5, variable shape: `V(dx,dy,σ,k) = exp(−(dx²+dy²)^(k/2) / (k·σ^k))`. σ is "computed for a prescribed truncation error, which has been fixed to 0.025". k = 2 is Gaussian; available k = 1, 1.5, 3, 4, 5, 6.
  - Square and circular kernels: the exact intersection area. Gaussian and VarShape: a numerical double integral over an N×N grid (grid size, default 16, "errors smaller than a 2%").
  - Scale is "the reciprocal of the scale factor described in the original drizzle algorithm". Drop shrink defaults to 0.9: "1, the drop remains unchanged … 0 … reduced to a single point".
  - Bayer drizzle: "assigns a color to each pixel … colored drop … contribute exclusively to the signal of the relevant channel". It needs ≥ 3–4× more frames than mono drizzle, and larger dithers.
  - The weight map "is normalized in the [0,1] range: a value of one indicates … maximum coverage, while zero suggests a pixel that has received no data".
  - "Truncate on out-of-range": off means "linear rescaling, preserving all the original data".
  - Fast Drizzle "uses an approximated version of the rigorous algorithm … Turn off this option in cases where rigorous preservation of the light fluxes from stars is needed". "The speed of the fast drizzle algorithm is essentially independent of the kernel shape". **The approximation itself is not documented** (U-D5).
  - Rule for when to drizzle: FWHM < 2.5 px "highly recommended"; 2.5–3 "recommended"; > 3 only for "integration without interpolation". Scale = ⌈FWHM_target/FWHM_source⌉, with a typical target of 3.
  - Inputs: `.xdrz` from StarAlignment and ImageIntegration, holding the transform, weights, normalisation and rejection. "DrizzleIntegration will read the data directly from the initial calibrated files without any data interpolation". DarkField keeps all of this in memory inside the batch, so no file format is needed.
- **Original paper:** A. S. Fruchter and R. N. Hook, "Drizzle: A Method for the Linear Reconstruction of Undersampled Images", PASP 114:144–152, 2002 (arXiv:astro-ph/9808087). It defines drop shrink ("pixfrac") and flux-conserving area overlap.
- **DrizzlePac Handbook** (STScI, https://www.stsci.edu/files/live/sites/www/files/home/scientific-community/software/drizzlepac/_documents/drizzlepac-handbook-v1.pdf, and https://drizzlepac.readthedocs.io/en/deployment/adrizzle.html):
  - the `turbo` kernel: "similar to kernel='square' but the box is always the same shape and size on the output grid, and is always aligned with the X and Y axes … significant speed increase". This is our Fast Drizzle model (design choice).
  - "blot"-and-compare cosmic-ray rejection against a median image. This is our rejection model (design choice).
- **Parameters**, copied from `research/oracle/process-parameters.md`:
```
## Debayer (relevant subset)
cfaPattern = 0  bayerPattern = 0      (Auto 0, RGGB 1, BGGR 2, GBRG 3, GRBG 4, GRGB 5, GBGR 6, RGBG 7, BGRG 8)
debayerMethod = 2                     (SuperPixel 0, Bilinear 1, VNG 2)
fbddNoiseReduction = 0
evaluateNoise = true  noiseEvaluationAlgorithm = 1   (KSigma 0, MRS 1, NStar 2)
evaluateSignal = true
inputHints = "raw cfa"  outputRGBImages = true  outputSeparateChannels = false  outputPostfix = "_d"
## DrizzleIntegration
inputHints = "fits-keywords normalize only-first-image raw cfa signed-is-physical"
scale = 2
dropShrink = 0.8999999761581421
kernelFunction = 0       (Square 0, Circular 1, Gaussian 2, Variable10 3, Variable15 4, Variable30 5, Variable40 6, Variable50 7, Variable60 8)
kernelGridSize = 16
originX = 0.5  originY = 0.5
enableCFA = false  cfaPattern = ""
enableRejection = true  enableImageWeighting = true  enableSurfaceSplines = true
enableLocalDistortion = true  enableLocalNormalization = true  enableAdaptiveNormalization = false
useROI = false  roiX0 = 0 roiY0 = 0 roiX1 = 0 roiY1 = 0
useLUT = true  truncateOnOutOfRange = false
```
  - **Note:** this 1.9.6 parameter dump has **no "fast drizzle" property**, so the toggle's PJSR name is unknown (U-D5). Do not invent one; rung D5 finds it.
  - Kernel `VariableNN` maps to k = NN/10: Variable10 → k = 1, Variable15 → 1.5, Variable30 → 3, …, Variable60 → 6. This matches the doc's list "1, 1.5, 3, 4, 5 and 6".

### Unknowns (answered by the §5 rungs)
- **U-V1:** green-centre region averages in VNG. Also: does PixInsight use k1 = 1.5, k2 = 0.5, the `< T` comparison, and Chang's exact gradient terms? (V1–V4)
- **U-V2:** what happens when every gradient is 0, so T = 0 and no gradient is < T? Design: use all 8 directions.
- **U-V3:** border handling. The doc says "copies border pixel values from neighboring pixels", for 1 px (bilinear) and 2 px (VNG). Which neighbour exactly? (V5)
- **U-B1:** does PixInsight's bilinear match ours in the interior? Ours averages the same-colour 3×3 neighbours (SPEC). (V0)
- **U-XT:** which interpolation PixInsight's Debayer uses for X-Trans. (XT1)
- **U-D1:** the drizzle coordinate convention: the meaning of `originX/Y = 0.5`, where the output grid is anchored for scale 2, and the output size (`round(scale·W)`?). (D1, D3)
- **U-D2:** the value of output pixels with W = 0: NaN, 0 or the integration value? (D3)
- **U-D3:** the σ formula for the Gaussian/VarShape "truncation error 0.025". Our interpretation: V(r_drop) = 0.025 at the drop edge. (D4)
- **U-D4:** the circular drop radius: 0.5·shrink? (D4)
- **U-D5:** the Fast Drizzle PJSR property name and its approximation. (D5)
- **U-D6:** how the weight map is normalised to [0,1]: W/max(W), or W/Σw_i? (D3, D7)
- **U-D7:** whether rejection data from ImageIntegration is applied per input pixel, as we assume. (D8)

## 3. Scope
**In**
1. `debayer::debayer(img, cfa, Method)` with **VNG** (Bayer 2×2), **Superpixel** (Bayer 2×2), **Bilinear** (existing, delegated), and **X-Trans** (any 6×6 pattern; Method is ignored, as the doc says).
2. **VNG** follows Chang/Cheung/Pan, with the green case as in §4.2. A 2 px border copies the nearest interior result. NaN-aware.
3. **Superpixel:** output ⌊W/2⌋×⌊H/2⌋. Green is the mean of the finite greens.
4. The **drizzle engine** (`src/drizzle.rs`):
   - square, circular, Gaussian and VarShape(k) kernels, each in **exact** and **fast** mode
   - scale (float > 0), drop shrink (0, 1], grid size
   - global weights and normalisation
   - optional rejection against the integrated master
   - CFA drizzle for any `Cfa` (Bayer or X-Trans)
   - ROI, a normalised weight map, and truncate or rescale on out-of-range
5. **Streaming accumulator:** one input frame in memory at a time.
6. **Batch integration:**
   - a debayer method option (default **VNG**, matching PixInsight)
   - an optional drizzle pass per light group that writes `MasterLight_<key>_drizzle<scale>x.xisf` and `…_drizzle<scale>x_weights.xisf`
   - CFA drizzle by default when the lights are CFA
7. **Plan support:**
   - the plan reports the median FWHM of the reference
   - it recommends drizzle per the doc's rule: FWHM < 2.5 px → "drizzle 2× recommended"
   - it measures **dither spread** and warns when it is under 1 px ("frames are not dithered; drizzle will show a grid pattern")

**Out / deferred**
- AHD, DCB, AMaZE: the doc lists only Superpixel, Bilinear and VNG.
- `outputSeparateChannels` (doc §2.3, chromatic-aberration workflows): later, low value.
- Debayer's noise and signal evaluation (NOISExxx keywords): grading and P09.
- Surface-spline / local-distortion drizzle: comes with P08. Drizzle takes a `map` closure, so P08 plugs in without changing drizzle.
- Drizzle with local normalisation: the batch uses global normalisation for drizzle and logs that LN was not applied to the drizzled master. Upgrade path: apply `localnorm` per input pixel through the map (ponytail).
- Adaptive normalisation; the `.xdrz` file format: not needed, since everything stays in memory.
- Drizzle in Quick stack (`stack::stack_with`): Quick stack stays bilinear and undrizzled, and `stack.rs` is not touched.
- CometAlignment drizzle: P17.

## 4. Design

### 4.1 Modules and frozen public API
```rust
// src/debayer.rs (new) — GUI-free, Result<_, String>, never panics on NaN/1×1/odd sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Method { Superpixel, Bilinear, #[default] Vng }
/// 2×2 Bayer: Method applies. 6×6 X-Trans (R/G/B only): X-Trans interpolation, Method ignored (doc).
pub fn debayer(img: &crate::Image, cfa: &crate::Cfa, m: Method) -> Result<crate::Image, String>;
pub fn vng(img: &crate::Image, cfa: &crate::Cfa) -> Result<crate::Image, String>;
pub fn superpixel(img: &crate::Image, cfa: &crate::Cfa) -> Result<crate::Image, String>;
pub fn xtrans(img: &crate::Image, cfa: &crate::Cfa) -> Result<crate::Image, String>;
/// True when `debayer` with this method keeps width/height (Bilinear, VNG, X-Trans); false for Superpixel.
pub fn keeps_geometry(cfa: &crate::Cfa, m: Method) -> bool;
```
```rust
// src/drizzle.rs (new)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kernel { #[default] Square, Circular, Gaussian, VarShape(f32 /* k ∈ {1,1.5,3,4,5,6} */) }
#[derive(Clone, Debug)]
pub struct Params {
    pub scale: f64,          // 2.0 (doc default)
    pub drop_shrink: f64,    // 0.9 (doc default)
    pub kernel: Kernel,      // Square (doc default)
    pub grid_size: usize,    // 16 (doc default)
    pub fast: bool,          // true (design: doc says on by default in WBPP/FBPP)
    pub cfa: bool,           // CFA drizzle when the frame carries a Cfa (PixInsight enableCFA default false; batch sets true for OSC, design)
    pub reject: Option<(f32, f32)>, // (k_low, k_high) σ vs master; Some((4.0, 3.0)) (design: mirrors integrate default Winsorized 4/3)
    pub truncate: bool,      // false (doc default: rescale)
    pub roi: Option<[usize; 4]>, // x0,y0,x1,y1 in reference INPUT pixels (doc: ROI refers to input image)
}
impl Default for Params { /* values above */ }
/// One input frame: calibrated data BEFORE any interpolation (mosaic for OSC), its geometric mapping
/// input-pixel → reference-pixel (f64; pixel centres at integer coords, same as stack::warp),
/// global weight, and per-output-channel normalisation x' = (x − off)·fac + add.
pub struct Frame<'a> {
    pub data: &'a crate::Image,
    pub map: &'a (dyn Fn(f64, f64) -> (f64, f64) + Sync),
    pub weight: f32,
    /// Multiplied into the raw sample BEFORE `norm` (batch: 1/transparency scale). 1.0 otherwise.
    pub pre_scale: f32,
    pub norm: Vec<(f32, f32, f32)>,
}
pub struct Accumulator { /* sum[c], wsum[c] as f32 planes at output size, params, out size, channels */ }
impl Accumulator {
    pub fn new(ref_w: usize, ref_h: usize, channels: usize, p: &Params) -> Result<Self, String>;
    pub fn output_size(&self) -> (usize, usize);
    /// Splat one frame. `master` (reference geometry, `channels` planes, normalised space) enables rejection.
    /// Returns (pixels used, pixels rejected).
    pub fn add(&mut self, f: &Frame, master: Option<&crate::Image>) -> Result<(usize, usize), String>;
    pub fn finish(self) -> Result<Output, String>;
}
pub struct Output { pub image: crate::Image, pub weight: crate::Image /* [0,1] per channel */ }
/// Bytes the accumulator needs (for batch memory guard).
pub fn accumulator_bytes(ref_w: usize, ref_h: usize, channels: usize, p: &Params) -> usize;
/// Dither spread of a set of transforms (median |Δ| of reference-centre positions after removing the median), px.
pub fn dither_spread(maps: &[&(dyn Fn(f64, f64) -> (f64, f64) + Sync)], w: usize, h: usize) -> f64;
```
- **`stack.rs`:** P06 makes **no edit** (RECONCILE row 19). P08 Part A makes `Transform::map` `pub fn map(&self, x: f64, y: f64) -> (f64, f64)`. Drizzle needs f64 corner mapping, because f32 at 4000 px is only ≈ 5e-4 px accurate. The batch builds the closure `|x, y| t.map(x, y)`.
- **`integrate.rs`:** P06 makes **no edit** (RECONCILE row 24). P09 exposes `pub(crate) fn normalization(frames: &[Image], p: &Params) -> Vec<Vec<(f32, f32, f32)>>` (per frame, per channel: off, fac, add), so drizzle uses **exactly** the (off, fac, add) that integration used.
- **`process::debayer`** stays as it is (bilinear, 2×2). `debayer::debayer(.., Bilinear)` calls it, and its tests stay as the bilinear contract.

### 4.2 VNG algorithm (Bayer 2×2)
Let p(i) be the sample at 5×5 position i (1..25 row-major, centre 13). Colour letters below are what the CFA places there for the case shown.

**Red centre (blue: swap R↔B).** Gradients, verbatim from the Ting Chen page, with the typo fixed:
```
N  = |G8−G18| + |R3−R13|  + |B7−B17|/2  + |B9−B19|/2  + |G2−G12|/2  + |G4−G14|/2
E  = |G14−G12| + |R15−R13| + |B9−B7|/2  + |B19−B17|/2 + |G10−G8|/2  + |G20−G18|/2
S  = |G18−G8| + |R23−R13| + |B19−B9|/2  + |B17−B7|/2  + |G24−G14|/2 + |G22−G12|/2
W  = |G12−G14| + |R11−R13| + |B17−B19|/2 + |B7−B9|/2  + |G16−G18|/2 + |G6−G8|/2
NE = |B9−B17| + |R5−R13|  + |G8−G12|/2  + |G14−G18|/2 + |G4−G8|/2   + |G10−G14|/2
SE = |B19−B7| + |R25−R13| + |G14−G8|/2  + |G18−G12|/2 + |G20−G14|/2 + |G24−G18|/2
NW = |B7−B19| + |R1−R13|  + |G12−G18|/2 + |G8−G14|/2  + |G6−G12|/2  + |G2−G8|/2
SW = |B17−B9| + |R21−R13| + |G18−G14|/2 + |G12−G8|/2  + |G22−G18|/2 + |G16−G12|/2
```
Region averages (the page's table):

| Dir | G | B | R |
|---|---|---|---|
| N | G8 | (B7+B9)/2 | (R3+R13)/2 |
| E | G14 | (B9+B19)/2 | (R13+R15)/2 |
| S | G18 | (B17+B19)/2 | (R13+R23)/2 |
| W | G12 | (B7+B17)/2 | (R11+R13)/2 |
| NE | (G4+G8+G10+G14)/4 | B9 | (R5+R13)/2 |
| SE | (G14+G18+G20+G24)/4 | B19 | (R13+R25)/2 |
| NW | (G2+G6+G8+G12)/4 | B7 | (R1+R13)/2 |
| SW | (G12+G16+G18+G22)/4 | B17 | (R13+R21)/2 |

The page gives S, W, NE and SE. N, E, NW and SW follow by the same symmetry (design choice, to confirm in V3).

**Green centre**, with R left/right and B above/below (the other green phase swaps R↔B). Gradients, verbatim:
```
N  = |G3−G13| + |B8−B18| + |G7−G17|/2 + |G9−G19|/2 + |R2−R12|/2 + |R4−R14|/2
E  = |R14−R12| + |G15−G13| + |G9−G7|/2 + |G19−G17|/2 + |B10−B8|/2 + |B20−B18|/2
S  = |B18−B8| + |G23−G13| + |G19−G9|/2 + |G17−G7|/2 + |R24−R14|/2 + |R22−R12|/2
W  = |R12−R14| + |G11−G13| + |G17−G19|/2 + |G7−G9|/2 + |B16−B18|/2 + |B6−B8|/2
NE = |G9−G17| + |G5−G13| + |R4−R12| + |B10−B18|
SE = |G19−G7| + |G25−G13| + |B20−B8| + |R24−R12|
NW = |G7−G19| + |G1−G13| + |B6−B18| + |R2−R14|
SW = |G17−G9| + |G21−G13| + |R22−R14| + |B16−B8|
```
Region averages: **design choice** (U-V1; the page is silent), built by the red-case pattern of "nearest same-colour samples in that direction, centre included for the centre colour":

| Dir | G | R | B |
|---|---|---|---|
| N | (G3+G13)/2 | (R2+R4+R12+R14)/4 | B8 |
| E | (G13+G15)/2 | R14 | (B8+B10+B18+B20)/4 |
| S | (G13+G23)/2 | (R12+R14+R22+R24)/4 | B18 |
| W | (G11+G13)/2 | R12 | (B6+B8+B16+B18)/4 |
| NE | G9 | (R4+R14)/2 | (B8+B10)/2 |
| SE | G19 | (R14+R24)/2 | (B18+B20)/2 |
| NW | G7 | (R2+R12)/2 | (B6+B8)/2 |
| SW | G17 | (R12+R22)/2 | (B16+B18)/2 |

Then `R13 = G13 + (Rsum − Gsum)/n` and `B13 = G13 + (Bsum − Gsum)/n`.

**Steps:**
1. Classify each pixel by its CFA colour and phase with `Cfa::at`. A pattern is valid when it is 2×2 R/G/B with two greens on a diagonal. Otherwise `Err`.
2. Compute the 8 gradients. Min, Max, `T = 1.5·Min + 0.5·(Max − Min)` (doc paper constants, [oracle] V4). The kept set is S = {d : g_d < T}. If S is empty, which happens only when all gradients are 0, S = all 8 (design choice, U-V2).
3. Sum the region averages over S and apply the colour-difference formula. The centre colour is copied unchanged.
4. **Borders.** Pixels within 2 px of an edge copy the result of the nearest pixel at distance ≥ 2 **of the same CFA colour and phase**: the pixel 2 rows or columns inward. This keeps the measured channel exact and copies only the missing ones (design choice matching "copies border pixel values from neighboring pixels"; [oracle] V5).
   - Images smaller than 5×5 fall back to bilinear (design).
5. **NaN.** If any sample used by a gradient is NaN, that gradient is +∞ and is never kept. If S is empty because of NaN, fall back to bilinear for that pixel (`process::debayer`'s rule). The measured centre is copied even if it is NaN.
6. Parallel over rows (rayon). Output RGB, pedestal and keywords copied, `cfa = None`.
- **Negative results:** colour-difference interpolation can undershoot near hot pixels. The output is **not** clamped. Linear data may legitimately go below 0 after calibration; integration handles range ([oracle] V2 records whether PixInsight clamps).

### 4.3 Superpixel and X-Trans
- **Superpixel:** for each 2×2 cell (x0 = 2i, y0 = 2j), R is the R sample, B the B sample, and G the mean of the finite greens (NaN if none).
  - Output ⌊W/2⌋×⌊H/2⌋. An odd last row or column is dropped (design).
  - The CFA phase comes from `Cfa::at` at the cell origin, so every 2×2 Bayer pattern works.
- **X-Trans** (6×6, R/G/B only; `Cfa` already supports it). U-XT: the PixInsight method is undocumented. Design choice:
  - Each missing colour c at (x, y) is the inverse-distance-weighted mean (weights 1 for orthogonal and 1/√2 for diagonal neighbours) of the finite c-samples in the 3×3 neighbourhood.
  - If the 3×3 has none, use the 5×5 with weights 1/distance. The measured colour is copied.
  - `ponytail:` a bilinear-class method. Upgrade to an X-Trans VNG/Markesteijn-type method if colour artefacts are reported. CFA drizzle is the recommended path anyway.
  - It is validated by XT1 (PixInsight on a synthetic 6×6 mosaic) and on ramps (exact in the interior for linear ramps when the weights are symmetric). The test asserts the max error on a linear ramp is ≤ 1e-6 of the ramp range in the interior, or records it.

### 4.4 Drizzle algorithm (`src/drizzle.rs`)
**Conventions (design choice; [oracle] D1/D3):**
- Input pixel (i, j) covers [i − ½, i + ½] × [j − ½, j + ½], with its centre at (i, j), the same as `stack::warp`.
- Reference pixel coordinates are mapped to output by `X = s·(u + ½) − ½`, `Y = s·(v + ½) − ½`.
- Output size = (⌈s·W_ref⌉, ⌈s·H_ref⌉). With ROI, only the ROI's output rectangle is allocated.
- `originX/Y = 0.5` is presumed to be this ½ offset (U-D1).

**Per frame `add` (rayon over output bands):**
1. **Valid pixels:** finite d and weight > 0. A CFA frame with `p.cfa` sends each pixel only to channel `cfa.at(i, j)` (R→0, G→1, B→2). Other CFA letters are skipped with a warning. Without CFA, channel c sends to output channel c.
2. **Normalise:** d' = (d − off_c)·fac_c + add_c (doc eq. 3 uses normalised d; the triple is integrate's).
3. **Reject** (if `p.reject` and `master`):
   - m = master_c bilinear-sampled at map(i, j). Per frame and channel, σ_c = 1.4826·MAD(d' − m) over a deterministic 1/16 subsample.
   - **Signal- and slope-aware tolerance**, following the DrizzlePac `driz_cr` idea: the blotted-median comparison allows for a noise term and a derivative term. The implementer **must read the Handbook's driz_cr section** and copy its published `driz_cr_snr`/`driz_cr_scale` form with its citation.
     - Until then, the design form is `tol = k·sqrt(σ_c² + g·max(m, 0)) + scale·|∇m|`.
     - |∇m| is the max absolute difference between m and its 4 neighbours in the master.
     - Defaults are g = σ_c²/median(m) (Poisson-like), and scale = 1.2 (DrizzlePac's documented default, to be confirmed in the Handbook).
   - Reject if d' − m > tol_high or m − d' > tol_low.
   - This is a design choice after the DrizzlePac "blot and compare" (Handbook ch. 4). PixInsight instead uses ImageIntegration's per-pixel rejection flags from `.xdrz` (doc §3.3), which DarkField doesn't export (U-D7).
   - **Guard test:** star aperture flux with rejection on is within 0.5 % of rejection off on clean synthetic stars (`rejection_keeps_star_cores`).
4. **Drop.**
   - Exact mode: the four corners (i ± ½·shrink, j ± ½·shrink) go through `map`, then to output coords, giving the quadrilateral Q.
     - **Square:** a = area(Q ∩ output pixel). Clip Q against each output pixel square (Sutherland–Hodgman), then the shoelace area. Flux-conserving per Fruchter & Hook.
     - **Circular:** the drop is the disc of radius ½·shrink (U-D4) around the input centre, mapped through the local Jacobian, which gives an ellipse in output coordinates. a = numerical area on the `grid_size²` sub-grid of each touched output pixel (design: the doc says circular uses an exact area; ours is a grid estimate within 1/grid² · perimeter. `ponytail:` an exact circle–polygon area if D4 shows a > 0.5 % flux difference).
     - **Gaussian / VarShape(k):** the drop value over output pixel P is ∬_{P∩drop} V(dx, dy, σ, k), with dx and dy measured in input-pixel units via the inverse local Jacobian, evaluated on the `grid_size²` grid (doc).
       - σ comes from the truncation error 0.025 at the drop radius r = ½·shrink: `r^k/(k·σ^k) = ln 40`, so `σ = r/(k·ln 40)^(1/k)` (design interpretation of the doc, U-D3).
       - Kernel weights are normalised so Σ_P a = area of the drop in output pixels (flux conservation, design).
   - Fast mode (`p.fast`, design choice after the DrizzlePac `turbo` kernel; U-D5):
     - Map only the centre (i, j) → (X, Y).
     - The drop becomes an **axis-aligned** square of side `L = shrink·s·√|det J|`, where J is the Jacobian at the frame centre, computed once per frame.
     - Square: a = overlap_x · overlap_y (separable 1-D overlaps).
     - Circular/Gaussian/VarShape: a = L²·V(r_P)/Σ V over the output pixel centres inside the box, with r_P the distance to (X, Y) in input-pixel units. The value is evaluated at pixel centres only, so the cost does not depend on the kernel, as the doc requires.
     - **If the box contains no output pixel centre** (L < 1 output px): the whole L² goes to the output pixel containing (X, Y), which is flux-conserving (design).
5. **Accumulate:** sum_c[P] += d'·a·w_i and wsum_c[P] += a·w_i (eq. 3/4).

**Parallelism:**
- The output is split into horizontal bands of 64 rows. For each input row the min/max output Y of its drops is precomputed, and each band task iterates over only the input rows that touch it.
- No atomics, deterministic summation order (design). This matters because PixInsight 1.9.5 made integration deterministic, and we keep ours reproducible too.

**`finish`:**
1. I = sum/wsum where wsum > 0. Elsewhere NaN (design, U-D2: integration treats NaN as no data).
2. Out of range: if `truncate`, clamp to [0, 1]. Otherwise, if min < 0 or max > 1, rescale all channels linearly to [0, 1] (doc, and the same rule as `integrate::integrate` [oracle]).
3. Weight image = wsum / max(wsum) per channel, in [0, 1] (U-D6; doc: "one indicates … maximum coverage").
4. Keywords on the image:
   - `DRIZSCAL`, `DRIZSHRK`, `DRIZKERN`, `DRIZFAST`, `DRIZCFA`
   - `NCOMBINE`
   - `DRIZCOV` = fraction of output pixels with weight ≥ 0.1, a design-choice coverage metric reported in the log

**Scale and memory:**
- Accumulators are `2·C·⌈sW⌉·⌈sH⌉·4` bytes. At scale 2 on Rosette 3908×2602×3 that is 2·3·7816·5204·4 ≈ 0.98 GB. At scale 3 it is 2.2 GB.
- Guard: `accumulator_bytes` + one input frame + master is added to the batch memory check.

### 4.5 Batch integration (`src/batch.rs`; P09 lands first, so changes are anchored by function name, not line)
- **`RunOptions`:** two new fields:
  - `debayer: crate::debayer::Method` (default `Vng`)
  - `drizzle: Option<crate::drizzle::Params>` (default `None`)
- **`RunOptions { … }` literal sites** found by grep this session; each gets `debayer: Default::default(), drizzle: None`, and P09's added fields may shift them:
  - `src/batch.rs` tests: `fn` near "let opt = RunOptions { out_dir: out.clone() …" and "let opt = RunOptions { out_dir: dir.join(\"out\") …" (the `..opt` site needs nothing)
  - `src/main.rs`: no P06 edit; P09 Part A turns the `RunOptions` literal into `..Default::default()` (RECONCILE §2), so new fields compile (flagged as a shared touch, done by the controller)
  - `tests/realdata_cr2.rs` `realdata_cr2_stack`
- **`pub fn run`.** Changes, in order:
  1. **Validate:** `opt.drizzle.is_some() && !debayer::keeps_geometry(cfa, opt.debayer)` returns `Err("Drizzle needs a full-resolution debayer (VNG or Bilinear), not Superpixel")`.
  2. **Debayer per light:** replace the `crate::process::debayer(&img, &c)` call with `crate::debayer::debayer(&img, &c, opt.debayer)`.
     - Before that call, **if** `opt.drizzle.is_some()`, also write the calibrated, cosmetic-corrected, pedestal-applied **pre-debayer** frame to `tmp_cfa_<k>.xisf`. It goes in the same `TempFiles` guard, so it is removed on error or cancel.
  3. **Registration loop:** record `transforms: Vec<stack::Transform>` aligned with `aligned`.
     - The reference frame gets the transform it was warped to the common reference with, or identity.
     - Also record the index into `lg.frames` / the temp lists.
  4. **Before `integrate::integrate`:** `let norm = crate::integrate::normalization(&aligned, &params)` (P09's `pub(crate)` form). The values are identical to what integration uses.
     - Integration sees `x/s`, where s is the transparency scale, so drizzle applies **`d' = (d/s − off)·fac + add`**: first divide by `s`, then apply the triple. Folding `1/s` into `fac` alone would shift each background by `off·(1 − 1/s)`.
     - `drizzle::Frame` therefore gets a `pre_scale: f32` field (= 1/s), applied before `norm`. This is part of the frozen API.
     - **With `local_norm` on:** `aligned` holds LN-mapped frames, so the triple and the master live in LN space, and neither applies to raw CFA samples.
       - Design choice: drizzle then uses the **global** triple computed by `normalization` on the *un-LN'd* `x/s` frames. The batch keeps a cheap per-frame `(median, avgdev)` summary before LN; normalisation needs only those statistics, so P09 must expose `normalization_from_stats` or equivalent, and if it can't, call `normalization` on reloaded frames.
       - **Rejection is disabled** in this mode, and the log says "drizzle: rejection off (local normalisation active)".
     - `ponytail:` per-pixel LN in drizzle.
  5. **After the master is written,** if `opt.drizzle` is `Some(p)`:
     - Build `drizzle::Accumulator::new(ref_w, ref_h, 3 or C, &p)`, with `p.cfa` forced true when the frames are CFA (design: the doc recommends CFA drizzle for OSC). The master, in normalised space and before the out-of-range rescale, is the rejection reference.
       - **Note:** `integrate` returns the already-rescaled image, and `integrate::Output` does **not** carry the `(lo, hi)` of that rescale. P09 adds `IntegrationStats.rescale: Option<(f32, f32)>` (the (lo, hi) mapped to [0,1], `None` = no rescale); read `out.stats.rescale` and `out.stats.pedestal_added` (RECONCILE row 23).
       - The batch inverts it with `m = v·(hi − lo) + lo`. Until P09 provides it, rejection is off and logged.
    - **Temp lifetime:** the CFA temps go in a **separate** `TempFiles` guard (`cfa_tmp`), declared before the per-light loop. It is dropped after the drizzle pass, not at the existing `drop(tmp)`, which precedes integration. Both guards still clean up on error or cancel.
     - Stream the kept frames: load `tmp_cfa_k` (or the debayer temp when not CFA), build the `map` closure from `transforms[k]`, add.
     - Log per frame: used, rejected, and the time.
     - Write `MasterLight_<key>_drizzle<s>x.xisf` (keywords as the master plus `DRIZ*`) and `…_weights.xisf` via `unique_path`, and append both to `outputs`.
     - With `local_norm` set, log "drizzle uses global normalisation (local normalisation not applied to drizzle)".
- **`impl Plan`:** add a **new** `pub fn drizzle_bytes(&self, p: &drizzle::Params) -> usize` (the largest light group's accumulator plus one mosaic frame) and `pub fn drizzle_temp_bytes(&self) -> usize` (+ W·H·4 per light for the CFA temps). `peak_bytes` and `temp_disk_bytes` are **unchanged**. `run`'s guard becomes `need = peak_bytes(..) + opt.drizzle.map_or(0, |p| plan.drizzle_bytes(&p))`.
- **`Plan::describe`:** unchanged. The FWHM-based drizzle recommendation and dither spread go to the run log after registration, using `drizzle::dither_spread` on the transforms and the reference `grade.fwhm`.
  - "FWHM 2.1 px: drizzle 2× recommended (PixInsight doc)".
  - "dither spread 0.4 px: frames barely dithered; drizzle will show a grid pattern".
- **Functions changed:** `RunOptions` (struct), `run`, plus two new methods on `Plan`. **Not changed:** `plan`, `read_frame`, `load_one`, `load_all`, `unique_path`, `Plan::peak_bytes`, `Plan::temp_disk_bytes`, `describe`.

### 4.6 Data dependencies and new crates
None. Real data is the Rosette CR2s (P00) and M101 (mono drizzle, non-CFA path).

### 4.7 Performance budget (release, M5 Pro)
| Operation | Budget |
|---|---|
| VNG, 16 MP mosaic → RGB (4627×3479) | ≤ 0.8 s |
| Superpixel | ≤ 0.1 s |
| X-Trans | ≤ 0.8 s |
| Bilinear | unchanged |
| Drizzle fast square, 16 MP CFA input, scale 1 | ≤ 0.35 s/frame |
| Drizzle fast square, scale 2 | ≤ 0.5 s/frame |
| Drizzle fast, any kernel | ≤ 1.2× fast square |
| Drizzle exact square, scale 2 | ≤ 2.5 s/frame |
| Drizzle exact Gaussian, grid 16, scale 2 | ≤ 10 s/frame (`ponytail:` LUT of kernel integrals per sub-pixel offset if users run it) |
| Rosette batch: 120 lights, CFA drizzle scale 1, fast | ≤ +60 s over the non-drizzle run (incl. CFA temp writes) |

## 5. Oracle plan
PixInsight is a headless black box (`research/oracle/README.md`). Enum codes come from `Debayer.prototype.VNG`, `DrizzleIntegration.prototype.Kernel_Gaussian`, etc. A new harness, `research/oracle/tools/drizzle.py`, reuses `ox.py` for XISF I/O. Use a fresh output directory per experiment.

**Debayer** (view context: `P.executeOn(view)` makes `<id>_RGB_<method>`; save with `saveAs`, then `forceClose`). Inputs are 1-channel XISF with a `<ColorFilterArray>` element, or `bayerPattern` set explicitly.

| Rung | Input | Isolates | Target |
|---|---|---|---|
| V0 | Linear ramps per channel, all 4 Bayer phases, Bilinear | U-B1, our existing bilinear | interior exact (≤ 1e-6) |
| V1 | Constant mosaic (each colour a different constant), VNG | sanity, borders | exact |
| V2 | Linear ramps, VNG | colour-difference exactness; clamping of negatives | interior ≤ 1e-6 |
| V3 | Single impulse at each of the 4 CFA sites in a constant field, VNG | which neighbours feed each output (support map); green-case region averages (U-V1) | support maps identical; values ≤ 1e-6 |
| V4 | Step edges at 0°, 45°, 90°, 135°, and edge contrast sweeps | k1 and k2 (flip points in the gradient selection), `<` vs `≤` | flip points identical |
| V5 | Random noise mosaic 64×48 (odd/even sizes, all phases) | borders (U-V3), overall | interior RMS diff ≤ 1e-6, border exact or documented |
| V6 | Superpixel on V0/V5 inputs, odd sizes | geometry, green mean | exact |
| XT1 | 36×36 synthetic X-Trans mosaic (Fujifilm 6×6 pattern written as a `ColorFilterArray` 6×6 element), ramps and noise | U-XT | report RMS; adopt PixInsight's rule if it is simple (≤ 2 rounds) |

If V3/V4 do not converge in 2–3 rounds, ship the paper's algorithm with the §4.2 green design and label it "differs from PixInsight 1.9.6" in SPEC (time-box lesson, `research-access` memory).

**Drizzle** chain:
1. StarAlignment (`generateDrizzleData = true`).
2. ImageIntegration (generate drizzle data; rejection none, weights none or set, normalisation none).
3. DrizzleIntegration (`enableRejection`, `enableImageWeighting`, `enableSurfaceSplines`, `enableLocalDistortion` and `enableLocalNormalization` all **false** unless the rung says otherwise).

**Isolation trick:** parse PixInsight's `.xdrz` XML (an output file of the black box, not source) for the transform it used, and feed **that** transform into our accumulator. Rungs D1–D7 then compare the kernel alone, with no registration noise.

Synthetic inputs: star fields of 60 Gaussian stars (σ 1.2 px) plus a smooth background, 256×192, shifted by known sub-pixel offsets.

| Rung | Setup | Isolates | Target |
|---|---|---|---|
| D1 | 1 frame + identity, scale 1, shrink 1, Square | coordinate convention, originX/Y, output size (U-D1) | max diff ≤ 1e-5 |
| D2 | 2 frames, shift (0.3, 0.7), scale 1, shrink 1, Square | exact overlap areas | ≤ 1e-5 |
| D3 | 4 frames, scale 2, shrink 0.5 (dry pixels) | W = 0 output value (U-D2), weight-map normalisation (U-D6) | NaN/0 rule matched; weights ≤ 1e-5 |
| D4 | 1 frame, isolated delta pixel, Circular/Gaussian/Variable10…60, grid 16 | drop radius (U-D4), σ rule (U-D3) | kernel profile ≤ 2 % (doc's own grid error) |
| D5 | List `DrizzleIntegration.prototype` keys and diff against the dump; toggle candidates | Fast Drizzle property name and effect (U-D5) | name recorded; fast-vs-exact deltas characterised |
| D6 | 4 frames RGGB mosaic with (0,0), (1,0), (0,1), (1,1) shifts, enableCFA | Bayer drizzle channel assignment | each channel equals ground truth ≤ 1e-5 |
| D7 | D2 with weights 1 and 3 (`enableImageWeighting`) | global weights in eq. 3 | ≤ 1e-5 |
| D8 | 8 frames, one hot pixel in frame 3, enableRejection with ImageIntegration Winsorized | U-D7 | report; ours rejects the same pixel |
| D9 | Out-of-range (one saturated frame), truncate on/off | rescale rule | ≤ 1e-5 |

No oracle for the rejection *thresholds*, because they are a different model by design. The substitute check: on a hot-pixel/satellite-trail synthetic, ours removes ≥ 99 % of trail flux and changes ≤ 0.1 % of clean pixels.

## 6. Tests
**Unit tests** (`src/debayer.rs`)
- `vng_flat_field_exact`
- `vng_linear_ramp_exact_interior_all_phases`
- `vng_threshold_selects_expected_subset`: reproduces the page's example, gradients {12, 13, 7, 8, 4, 7, 12, 14} → T = 11 → {S, W, NE, SE}
- `vng_edge_less_fringing_than_bilinear`: a vertical step edge; the colour error RMS in a 3 px band is ≤ 0.5× bilinear's
- `vng_border_copies_inward_same_phase`
- `vng_nan_gradient_excluded`
- `vng_tiny_image_falls_back`
- `vng_rejects_non_bayer`
- `superpixel_geometry_and_green_mean`
- `superpixel_odd_size_drops_last`
- `superpixel_all_phases`
- `xtrans_ramp_interior`
- `xtrans_measured_colour_copied`
- `debayer_dispatch_bilinear_equals_process_debayer`
- `keeps_geometry_table`

**Unit tests** (`src/drizzle.rs`)
- `identity_scale1_shrink1_reproduces_input`: exact and fast
- `flux_conserved_square_exact`: Σ(I·W) over the output equals Σ d·w over the input within 1e-5, for random sub-pixel shifts and rotation 7°
- `polygon_clip_area_unit_cases`: fully inside, half, corner, rotated 45°
- `scale2_output_size_and_centre_mapping`
- `dry_pixels_are_nan_and_weight_zero`
- `weight_map_in_unit_range`
- `cfa_drizzle_four_shifts_recovers_rgb`: the D6 scenario, exact
- `cfa_drizzle_xtrans_pattern_channels`
- `fast_vs_exact_square_close`: RMS ≤ 2 % of signal on a smooth field
- `gaussian_sigma_truncation_0025`: V at the drop edge equals 0.025
- `varshape_k2_equals_gaussian`
- `rejection_removes_hot_pixel_keeps_clean`
- `rejection_keeps_star_cores`: aperture flux ±0.5 % with rejection on vs off
- `pre_scale_applied_before_norm`: d/s then the triple, which keeps the background level
- `fast_tiny_drop_goes_to_containing_pixel`
- `roi_limits_output`
- `truncate_vs_rescale`
- `deterministic_across_thread_counts`: bitwise equal with `RAYON_NUM_THREADS = 1` vs default
- `nan_input_ignored`
- `accumulator_bytes_matches_allocation`
- `dither_spread_zero_for_identical_transforms`

**Unit tests** (`src/batch.rs` tests module)
- `batch_vng_default_debayer`: the existing OSC test still passes, with the hard-session numbers unchanged within tolerance
- `batch_drizzle_cfa_writes_master_and_weights`: an 8-frame synthetic OSC session with 1-px dithers. The drizzle master exists, is RGB, its size is s×, coverage ≥ 0.99 at scale 1 shrink 0.9, and temps are cleaned
- `batch_drizzle_rejects_superpixel`
- `batch_drizzle_memory_guard`

**Oracle tests:** `tests/oracle_debayer.rs` (V0–V6, XT1) and `tests/oracle_drizzle.rs` (D1–D9). Both are `#[ignore]`, run with `cargo test --release -- --ignored oracle`. Findings go in `research/oracle/debayer.md` and `research/oracle/drizzle.md`.

**Real-data tests** (`#[ignore]`, read-only input, outputs in `std::env::temp_dir()/darkfield-p06`)
- `realdata_debayer_rosette_vng_vs_bilinear`
  - One calibrated Rosette light (IMG_7568.CR2 via `io::load`; bias from 5 biases).
  - VNG and bilinear. Star FWHM via `grade::grade`: VNG FWHM ≤ bilinear FWHM × 1.0.
  - Chroma noise, the robust σ of (R − G) and (B − G) on background: VNG ≤ bilinear × 1.0.
  - Colour fringing around the 50 brightest unsaturated stars, the mean |R − B| asymmetry in a 3–6 px annulus: VNG ≤ 0.8× bilinear.
  - Time ≤ 0.6 s (10 MP).
- `realdata_drizzle_rosette_dither`
  - Registration of all 120 lights done **directly in the test**, not via a batch flag: `io::load`, then `debayer::debayer(VNG)` (uncalibrated is fine for geometry), then `stack::detect_stars` and `stack::register` against frame 0. Then `drizzle::dither_spread` on the transforms.
  - Reports the dither spread and the reference FWHM. Asserts only that the numbers are finite. **The acceptance numbers in the next two tests depend on this result.**
- `realdata_drizzle_rosette_cfa1x`
  - 40 lights (every 3rd, deterministic), CFA drizzle at scale 1, shrink 0.9, Square, fast.
  - **If the dither spread ≥ 1 px:**
    - DRIZCOV ≥ 0.98, the interior weight-map median ≥ 0.5
    - the drizzled master's FWHM ≤ the VNG master's FWHM × 1.02
    - background noise σ ≤ VNG master σ × 1.15. Drizzle trades a little SNR for no interpolation; the doc says SNR is "not significatively" affected.
  - **If the spread is < 1 px:** the test asserts the plan log contains the "barely dithered" warning, and reports the numbers without asserting quality.
- `realdata_drizzle_rosette_2x`: the same subset at scale 2, shrink 0.7, fast.
  - FWHM_out / 2 ≤ FWHM_VNG × 1.05 (no resolution loss).
  - Accumulator RAM is reported (≈ 1 GB).
  - The per-frame time is within budget.
- `realdata_drizzle_m101_mono`: one M101 filter group (R, 300 s, part1, 20 frames, pre-made masters), mono drizzle at scale 1. Coverage ≥ 0.98 if the dither spread ≥ 1 px. Exercises the non-CFA path.

## 7. Part A: engine deliverables
- **New files:**
  - `src/debayer.rs`, `src/drizzle.rs`
  - `tests/oracle_debayer.rs`, `tests/oracle_drizzle.rs`, `tests/realdata_p06.rs`
  - `research/oracle/tools/{debayer.js, drizzle.js, drizzle.py}`
  - `research/oracle/debayer.md`, `research/oracle/drizzle.md`
- **`src/lib.rs`** (controller merges): `pub mod debayer; pub mod drizzle;`.
- **Edits to existing files**, after P09 and P08 are merged; anchored by name:
  - `src/batch.rs`: `RunOptions`, `run`, and the new `Plan::drizzle_bytes` / `Plan::drizzle_temp_bytes`, as in §4.5. Update the test literals.
  - `src/stack.rs`, `src/integrate.rs`, `src/main.rs`: **no P06 edit** (done by P08/P09; RECONCILE rows 19, 23, 24).
  - `tests/realdata_cr2.rs`: the same literal fix.
- **Gates:** `cargo test --release` green (existing tests unchanged except where §6 says so), and `cargo check --release --target x86_64-pc-windows-msvc` warning-free.

## 8. Part B: GUI, SPEC, ROADMAP
- **Prepare step, existing debayer card** (`src/gui/steps.rs`, the card that calls `process::debayer`):
  - Rename it **"Debayer (colour camera)"**, pi_name "Debayer".
  - **Beginner control:** method combo **VNG (best detail)** (default), Bilinear (fast), Superpixel (half size, cleanest).
  - **Primary button:** "Debayer", which calls `debayer::debayer`.
  - The existing pattern override stays. X-Trans shows the method combo disabled, with the tooltip "X-Trans uses its own interpolation".
  - **Hint:** "For stacking colour-camera frames, the Stack step uses VNG automatically; drizzle gives the best final colour."
  - Linear only? No. Debayering applies only to mosaics, so the card hides when `cfa` is None.
- **Stack step, batch card, Advanced:**
  - "Debayer method" combo (VNG default).
  - New **"Drizzle"** group:
    - checkbox "Drizzle the masters" (off)
    - scale (1×, 2×, 3×; default 2× when enabled, as in the doc)
    - drop shrink (0.9)
    - kernel (Square, Circular, Gaussian, VarShape k…)
    - "Fast drizzle" (on)
    - "Colour (CFA) drizzle" (auto on for OSC, read-only info)
  - **Hint:** "Drizzle rebuilds the image without interpolation. Needs dithered frames (≥ 15–20 for colour cameras). 2× when stars are under 2.5 px FWHM. Outputs an extra master and a coverage map."
  - The plan's memory/disk line includes the drizzle bytes.
  - After a run, the log shows the dither spread and FWHM recommendation. When finished, the drizzled master is opened (instead of the plain one) only if no image is open (existing rule).
- **SPEC.md:**
  - Replace `**Debayer**` under "Colour filter arrays" with `### Debayer (Debayer doc + Chang/Cheung/Pan 1999 + [oracle], src/debayer.rs)`: VNG formulas, the green design, borders, Superpixel, X-Trans.
  - New `## Drizzle integration (DrizzleIntegration doc + Fruchter & Hook 2002 + [oracle], src/drizzle.rs)` after "Weighted integration".
  - Update `## Batch wizard`: run step 2 debayers with the chosen method; new step 7, drizzle; remove "drizzle" from "Not implemented".
- **ROADMAP:**
  - #14: "VNG (default), Superpixel, X-Trans; oracle-checked vs Debayer"
  - #25: "DrizzleIntegration: square/circular/Gaussian/VarShape kernels, exact + fast, CFA drizzle (Bayer + X-Trans), weight map, rejection vs master; in the batch wizard. Not done: spline distortion in drizzle (P08), LN in drizzle."
  - Update the "Feature parity" list ("bilinear debayer" → "VNG/Superpixel/bilinear debayer, CFA drizzle").
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] Public API exactly as in §4.1. `batch.rs` diff only: it touches only `RunOptions`, `run`, the two new `Plan` methods and tests.
- [ ] All §6 unit tests pass. Existing tests pass, including `process::debayer_exact_on_linear_ramps_all_patterns` and the batch hard-session test.
- [ ] Oracle V0–V2 and V6 exact. V3–V5 exact, **or** the diff is documented and SPEC is labelled "differs from PixInsight 1.9.6" (time-boxed to 3 rounds). XT1 reported.
- [ ] Oracle D1, D2, D6 and D7 within 1e-5 using PixInsight's own transforms from `.xdrz`. D3/D4 rules recorded and implemented. D5 records the fast-drizzle property name, or "not exposed".
- [ ] Flux conservation (exact square) ≤ 1e-5 relative. Fast vs exact star aperture flux differs ≤ 1 % on synthetic stars.
- [ ] Deterministic output across thread counts.
- [ ] `realdata_debayer_rosette_vng_vs_bilinear` passes its thresholds.
- [ ] The Rosette drizzle tests pass under the dither-conditional rules. The dither spread and FWHM are reported in `research/oracle/drizzle.md`.
- [ ] Performance budgets in §4.7 met, with measured numbers in the report.
- [ ] No temp files left after a drizzle run, a cancelled run or an error (test).
- [ ] Part B click-through on Rosette:
  - the Prepare debayer card with VNG on one CR2
  - the batch with drizzle 1× CFA on a 20-light subset
  - opening the drizzled master and the weight map

  Screenshots and the exact clicks are reported.

## 10. Risks and open questions
- **Rosette dithering is unknown.** If the 40D frames were not dithered (the test measures this first), CFA drizzle will show a Bayer grid, and the realdata acceptance falls back to the documented warning path. **The user may want to know** that dithering is needed for drizzle to pay off on future sessions.
- **The VNG green-case formula is our design** (the source is silent). Rung V3 decides. If PixInsight differs, adopt its rule when found in ≤ 3 rounds; otherwise ship ours, labelled.
- **Rejection model differs from PixInsight**, by design: comparison to the master, not ImageIntegration's per-pixel flags. Exporting per-frame rejection masks from `integrate.rs` would cost one bool plane per frame (≈ 120 × 10 MP = 1.2 GB of bits as bytes), and P09 owns that file. Upgrade path: P09 exposes `integrate_with_masks`, and drizzle consumes it.
- **Memory at scale 3** (≈ 2.2 GB accumulators on Rosette, more on 16 MP): the guard refuses instead of swapping. `ponytail:` tile the output with ROI passes if users need 3× on big sensors.
- **Disk:** CFA temps add W·H·4 per light (Rosette: 40 MB × 120 = 4.9 GB) on top of the debayered temps. This is shown in the plan. A user with a small disk can lower the frame count.
- **Default debayer changes from bilinear to VNG.** The batch output changes slightly. `realdata_cr2_stack` numbers must be re-baselined and reported, not silently accepted.
- **Fast Drizzle semantics are our design** (turbo-like). If D5 shows PixInsight's fast mode is something else (e.g. LUT-based exact), keep ours and label it.
- **Superpixel and drizzle are mutually exclusive.** This is enforced in `run` with a clear error and greyed out in the GUI.
- **Order dependency:** P09 must land first (`batch.rs`, `integrate.rs`), then P08 (`stack.rs`). If P09 renames `normalization` or changes the rescale, adapt §4.5 step 4/5 to P09's exposed API. Do not re-implement normalisation.
