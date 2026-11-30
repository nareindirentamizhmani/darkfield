# P10 — Plate solving (WCS, hinted solve, blind solve, verification)

> ROADMAP items: #21 (with P11) · Wave: 3 · Effort: L (recommended split: **P10a** WCS core + keywords + XISF + hints, S–M, ships first and unblocks P12/P13/P14; **P10b** solver + blind + verifier, L) · Depends on: P11 (catalogue `Store`, bright-sky layer); reuses `stack::detect_stars`, `stack::register`, `stack::Transform`, `median_sigma` · Parallel-safe with: P11 (Part A, new files only); P12/P13/P14 may start against the frozen API in §4.1

## 1. Goal and user value
After stacking, the user clicks **Solve**. DarkField then knows where every pixel of the image is on the sky: the centre, the pixel scale, the rotation and (optionally) the optical distortion. This single step unlocks spectrophotometric colour (P12), annotation and finding charts (P13), mosaics and align-by-coordinates (P14), and MGC (P15).
- **Step:** Prepare, right after Stack, on linear data. Solving also works on stretched data; the blind solver just has a harder time with bloated stars.
- **Frequency:** astrometry appears in the most-watched workflow videos (`research/videos.md`: lukomatico 2025 "Astrometry and color calibration", Zelinka part 3 "Astrometric Solution" in WBPP). It is a precondition for SPCC, which every modern PixInsight tutorial uses. ROADMAP Findings list #21 in the dependency chain "Plate solving, then SPCC, annotation and mosaics (#21–#24)".
- **The user's two datasets are the two cases:**
  - **M101 (hinted):** N.I.N.A. headers carry the pointing and the scale. `RA = 210.824593`, `DEC = 54.375478` (deg, telescope pointing), `OBJCTRA = '14 03 09'`, `OBJCTDEC = '+54 21 35'`, `FOCALLEN = 1325.0`, `XPIXSZ = 3.8`, `DATE-OBS = '2023-06-18T05:14:03.670'`, `EQUINOX = 2000.0`, `ROWORDER = 'TOP-DOWN'`. Checked with `head -c 8640 | fold -w 80` on a `M101_short_exposure` light.
  - **Rosette (blind):**
    - The CR2s have no coordinates and EXIF focal length 0.
    - The Siril stack `result.fit` carries `XPIXSZ = 5.71`, `DATE-OBS = '2022-03-04T21:02:38'` and `ROWORDER = 'BOTTOM-UP'`, but no FOCALLEN and no coordinates.
    - `Rosette.fit` (the same stack after Siril processing) carries a **Siril plate solution**, which is our ground truth: `CTYPE = RA---TAN/DEC--TAN`, `CRPIX = (1954, 1301)`, `CRVAL = (97.9865724405371, 4.83171105340831)`, `CD1_1 = 1.84133422120027E-05`, `CD1_2 = CD2_1 = 0.000756408588003515`, `CD2_2 = -1.84133422120027E-05`, `FOCALLEN = 432.388`.
    - That CD gives 2.7238″/px, which agrees with 206.265·5.71/432.388 = 2.7239″/px. Field 3908×2602 px = 2.96°×1.97°.

## 2. PixInsight reference (clean-room sources only)

**Docs read (all local, public):**
- `/Applications/PixInsight/doc/scripts/ImageSolver/ImageSolver.html`: procedure, defaults, equations. The equation images `images/eqn_0011/0013/0015/0020/0021.svg` were rendered with `qlmanage` and read.
- `/Applications/PixInsight/doc/scripts/BlindSolver/BlindSolver.html`: blind method, log-odds threshold, retries, linear solution.
- `/Applications/PixInsight/doc/scripts/AstrometricSolutionVerifier/AstrometricSolutionVerifier.html`: unique correspondences, statistics, grid.
- `/Applications/PixInsight/doc/scripts/AstrometricRegistration/AstrometricRegistration.html` and `/Applications/PixInsight/doc/scripts/AlignByCoordinates/AlignByCoordinates.html`: reprojection by solutions. These are **consumers**, built in P14; see §3 Out.
- `/Applications/PixInsight/doc/docs/Projections/Projections.html`: the 7 projections, FITS keywords read, XISF layers.
- `/Applications/PixInsight/doc/docs/XISF-1.0-spec/XISF-1.0-spec.html` §11.5.3.7 "AstrometricSolution Namespace": property definitions, 10⁻⁶ px tolerance, layer fallback, geometry-change rule.
- There is no process-parameter block: ImageSolver, BlindSolver and AstrometricSolutionVerifier are scripts. The Gaia process block from `research/oracle/process-parameters.md` is in P11.

**Papers and standards:**
- [GC02] Greisen & Calabretta 2002, A&A 395, 1061 (Paper I: CRPIX, CD, PC, CDELT, CROTA).
- [CG02] Calabretta & Greisen 2002, A&A 395, 1077 (Paper II: projections and spherical rotation; eq. 2 native→celestial, eq. 5 celestial→native, §2.4 LONPOLE/LATPOLE defaults, §5 projections).
- [SIP] Shupe et al. 2005, ASP Conf. Ser. 347, 491 (citation from memory; verify), "The SIP Convention for Representing Distortion in FITS Image Headers" (https://fits.gsfc.nasa.gov/registry/sip/SIP_distortion_v1_0.pdf).
- [L10] Lang, Hogg, Mierle, Blanton & Roweis 2010, AJ 139, 1782, arXiv:0910.2233. Read as a paper only; the astrometry.net code is GPL and was not opened.
- [FB81] Fischler & Bolles 1981 (RANSAC; already used by `stack::register`).
- [RC93] Rousseeuw & Croux 1993 (Sn and MAD).

**ImageSolver, as documented (doc):**
- **Model.** Image → projection plane by a homography H (8 parameters, 4 pairs minimum), optionally plus surface-spline residuals; projection plane → native sphere → celestial by the WCS rotation [CG02]. The inverse direction is modelled separately, "so that the solution can be evaluated in both directions without iterating".
- **Scale.** `s = 206.265 · p / f` (″/px, p in µm, f in mm) (doc eq. 3). The solved scale is the *effective* focal length.
- **Seed tolerance.** The initial centre "fall[s] inside the image", and the scale is "within a factor of two".
- **Star detection.**
  - Wavelet-scale detection, then an elliptical-Gaussian PSF fit per star.
  - Conflicting sources are removed: a star is dropped when another fitted star lies "within one pixel of its centroid, in either coordinate".
  - Matching tolerance = ¾ × the smallest detection region, with a lower bound of 2 px.
- **Limit magnitude** (doc eq. 4): `m₀ = 14.5 · F^−0.179`, F = field of view in degrees along the largest image dimension, clipped to [7, 20]. "Gives about one thousand stars at a galactic latitude of 20 degrees."
  - With a local DB, the limit is refined by bisection on counts until N_cat ≈ **1.25 ×** N_detected.
  - AstrometricSolutionVerifier uses **1.5 ×**, stopping within 5 % or at a 0.05 mag interval.
- **Catalogue positions** are computed for the observation time, with proper motion and parallax propagated from the catalogue epoch. Astrometric places are used for ICRS. A valid observation time is mandatory for Gaia.
- **Initial alignment.**
  - Catalogue stars are projected on a template at the seed centre and scale.
  - That list and the detected list are matched by StarAlignment (polygon descriptors plus RANSAC).
  - Fallbacks: (1) mirrored reference field ("polygonal descriptors are not invariant under reflection"); (2) seed treated as apparent coordinates; (3) exhaustive star subsets. Large sets are limited to the **2000 brightest**.
  - After alignment, the projection origin moves to the image centre.
- **Refinement loop.**
  - Project every catalogue star and take the nearest detected star within tolerance. Refit (homography alone, or homography + splines).
  - Score `σ = n / (1 + rms)`, with `rms = sqrt(Σ dᵢ² / n)` in px (doc eq. 5). Keep the best-scoring iteration, not the last.
  - Convergence: the largest displacement between iterations over the centre plus 8 border points is < **0.005 px**, and the RMS is stable within **0.01 px**.
  - Stop after **4** iterations without improvement, and in any case after **250**.
- **Distortion.**
  - Surface splines (default "DDM thin plate spline"), smoothing **0.005 px**, max **4000** spline points (DDM), simplifier rejection **0.10**.
  - Sparsity outlier rejection: `sᵢ = N_cat/N_match` within radius **160 px**. A pair is rejected when `sᵢ > max(s_min, median(s) + k·σ_s)`, with `σ_s = 1.1926·Sn(s)`, `s_min = 4`, `k = 5` (doc eq. 6).
  - The CSV distortion model is a 46×46 grid.
- **Blind fallback.**
  - Used when no centre or scale is available, or when the initial alignment fails.
  - First attempt on a copy rescaled to [0,1] when the data range < 0.95. The upper end is the maximum of a 3×3 median.
  - Retries add one detection scale and permissive parameters. A binned copy uses `k = median FWHM(200 brightest)/3`, clamped to [2, 8], keeping ≥ 400 px on the short side.
  - Each attempt searches the whole image, then the central ½, then the central ¼ region.
- **Output.**
  - The XISF `AstrometricSolution:*` properties: layer 1 projection + linear, layer 2 homographies, layer 3 splines, layer 4 provenance.
  - **No FITS WCS keywords are written, and existing ones are removed.**
  - Also written: RA/DEC (deg), OBJCTRA/OBJCTDEC (sexagesimal), FOCALLEN, XPIXSZ, YPIXSZ.
- **Console summary fields** (doc §3.1): Image center, Resolution, RMS error (px, n stars), Score, Matched stars (%), Linear transformation matrix, Projection origin, Rotation (deg), Field of view, Focal distance, Pixel size, Reference system.
  - Healthy run: matching-error median a few hundredths of a px, RMS well below 1 px, 50–80 % matched.

**BlindSolver (doc):**
- It "follows the geometric hashing approach of Astrometry.net" [L10]: an index of four-star asterisms with codes invariant to translation, rotation and scale, over a hierarchy of angular scales and uniform star subsets.
- Each hit proposes a transform, and the proposal is verified with a Bayesian score. **Accept when log-odds > 20.7** ("odds of a billion to one").
- At least **6 stars** are required.
- The linear solution is TAN at the image centre, fitted by least squares to the similarity evaluated on a **9×9** grid. It is ICRS at the catalogue epoch, with no proper-motion corrections.
- Standard index (Gaia G ≤ 17) solves fields from about **0.25°**; deep index (G ≤ 19) from **0.07°**; both up to about a **90°** diagonal.
- Time limit default **120 s** per search. Typical 8–20 matched stars. Accuracy is at the pixel level: center offsets of 0.09–0.57 px against the full solution.

**[L10] method details used here (paper §2.2–2.4):**
- **Quad code.** A and B are the most widely separated pair; they define a frame with A = (0,0) and B = (1,1). The code is `(x_C, y_C, x_D, y_D)`. C and D must lie inside the circle with AB as diameter.
  - Symmetry breaking: `x_C ≤ x_D` and `x_C + x_D ≤ 1`.
- **Index.**
  - Sub-indices span a small range of quad diameters ("a factor of two"; the figure example uses 1 to √2 × the cell side).
  - Stars are uniformised on equal-area cells about ⅓ of the query image, keeping the **10** brightest per cell.
  - Quads whose centre lies in each cell; **16** passes, each star used in at most **8** quads.
  - Codes are stored in a kd-tree.
- **Verification.**
  - Foreground: a mixture of a uniform "distractor" density and a blob around each index star (variance = combined positional variance). Background: uniform.
  - The Bayes factor is accumulated over query stars in brightness order.
  - Accept when `K > 10⁹`, from prior 10⁻⁶ and utilities u(FP) = −1999 (eq. 12–13). So **ln K > 20.72**, the same as the PixInsight doc.

**AstrometricSolutionVerifier (doc):**
- **Unique correspondence within T px** (default **3**): exactly one detected star inside T of the predicted catalogue position, and no other catalogue star within T of that detected star. Ambiguous and blended pairs are excluded and counted.
- **Deviations:**
  - In pixels: inverse-solution path.
  - In arcseconds: direct path, `Δα* = (α_sol − α_cat)·cos δ` and Δδ. This is solution minus catalogue.
- **Statistics:** median, NMAD (1.4826·MAD), RMS, p90, p99 (linear interpolation), max with its star, and bias (per-component median).
  - One clip pass: reject when `d > median + k·σ`, with **k = 5**, in arcsec.
  - Grid: **n = 8** cells along the largest dimension, square cells of `ceil(max(W,H)/n)` px.
- **Catalogue:**
  - Load a cone covering the four corners, excluding sources without a 5-parameter solution.
  - Epoch J2016.0 for DR3. Observation time = midpoint of start/end, else start. Without a date, use J2000.0 with a warning.
- Default limit magnitude when not automatic: **16**.

**FITS keywords PixInsight reads (Projections doc Table 2):** CTYPE1/2, CRPIX1/2, CRVAL1/2, PV1_1/PV1_2, LONPOLE/LATPOLE, CD1_1…CD2_2 (or CDELT + CROTA2), RADESYS, EQUINOX. A WCS read this way "is necessarily linear". ImageSolver uses it as a starting point.

**Unknowns (each becomes an oracle rung in §5):**
- U1 (the doc has it in XISF spec eq. 22–24 and Annex A, as SVGs; the implementer renders them with `qlmanage` before coding, and the oracle R2 confirms). The exact sign and pixel-origin convention of `AstrometricSolution:LinearTransformationMatrix` and `ReferenceImageCoordinates`: XISF pixel centre at +0.5, y down, but the equation images 22–24 were not rendered.
- U2. PixInsight's "Rotation" and "(flipped)" conventions in the summary. We need them to report the same numbers.
- U3. Whether PixInsight accepts FITS WCS for STG/ZEA/SIN/CAR/MER/AIT with default PV and LONPOLE, and evaluates them identically to [CG02].
- U4. The PJSR call names for coordinate transforms on an `ImageWindow`, found by introspecting `ImageWindow.prototype` in the oracle script. Never by reading source.
- U5. Whether PixInsight reads a TAN-SIP header (`A_ORDER`…) or ignores the SIP terms. The doc lists only the linear keys, so we expect them ignored.
- U6. Whether a layer-3 Global term with zero nodes and only a polynomial part (an exact encoding of a SIP-style polynomial) is accepted by PixInsight 1.9.6.

## 3. Scope

**In:**
1. **WCS core** (`Wcs`): all 7 projections (TAN, STG, ZEA, SIN, CAR, MER, AIT) with [CG02] spherical rotation, both directions, f64.
2. **FITS WCS keywords, read and write:**
   - CTYPE, CRPIX, CRVAL, CD (or PC+CDELT, or CDELT+CROTA2 on read), LONPOLE, LATPOLE, PV1_1/PV1_2, RADESYS, EQUINOX.
   - **TAN-SIP** A/B (and AP/BP if present, else inverted numerically on write).
   - The WCS travels in `Image.keywords` (P12 assumption (b)), so it survives XISF round trips through the existing `FITSKeyword` path.
3. **XISF `AstrometricSolution:*` properties:**
   - Write layer 1 (linear) and layer 2 (homographies from the linear part) plus layer 4 provenance (Catalog, CreatorApplication, CreationTime).
   - Read layers 1–2. Read layer 3 *only* when it is a single Global term with 0 nodes (polynomial), else step down to layer 2 as the spec allows.
   - Part A provides the XML fragment builder and parser; Part B wires them into `io.rs`.
4. **Hints from headers:**
   - RA/DEC (deg), OBJCTRA/OBJCTDEC (sexagesimal), an existing WCS, FOCALLEN+XPIXSZ(+XBINNING), and SCALE/PIXSCALE (″/px).
   - DATE-OBS (+DATE-END or EXPTIME → midpoint) for the epoch.
   - The user can override any of them, or give an object name resolved by P11 `Store::resolve_name` (CDS Sesame).
5. **Hinted solve:**
   - Detect stars, remove conflicting sources, fetch a catalogue cone (P11) at the doc limit magnitude, and propagate proper motion to the epoch.
   - Initial alignment by **reusing `stack::register`** on the projected catalogue vs. the detected stars, with a mirrored-catalogue fallback.
   - Linear fit, then the doc refinement loop with the doc score and convergence.
   - Optional **SIP polynomial distortion** (orders 2–5, default 3) with forward + inverse fits.
6. **Blind solve (wide fields):**
   - [L10]-style quad hashing against a locally built **wide index** for fields from **≈1.5° to 30°** (smallest image side). The Rosette field qualifies.
   - Bayesian verification at ln K > 20.7.
   - Retries per doc: rescaled copy, permissive detection on a binned copy (k from FWHM), central ½ and ¼ regions.
   - The result seeds the hinted solve.
7. **Linear "BlindSolver" output:** TAN at the image centre from a 9×9-grid LS fit, used when the catalogue cone is unavailable (offline). It is flagged `linear_only` in the report.
8. **Verifier:**
   - AstrometricSolutionVerifier statistics: unique correspondences, px and ″ deviations, global stats before and after one 5σ clip, an 8-cell grid table, ambiguous/blended/unmatched counts.
   - Returns a struct. P13 draws the map.
9. **Geometry hooks:**
   - `Wcs::cropped` (CRPIX shift).
   - `Wcs::transformed` for linear geometry ops (P02 rotate/flip/resample), which drops the distortion, as PixInsight does for spline solutions.
   - `set_wcs(img, None)` to strip.
10. **Master keywords:** carry the hint keys from the first light to the master in `batch.rs` (Part B). Today `MasterLight_*` keeps only IMAGETYP/FILTER/EXPTIME/TOTALEXP/NCOMBINE/OBJECT, so an M101 master loses RA/DEC/FOCALLEN/DATE-OBS (`src/batch.rs:399`).

**Out / deferred:**
- Radial-basis surface splines (DDM TPS, recursive splines, simplifiers, sparsity rejection). SIP covers ordinary telescope fields (both datasets).
  - **Upgrade path:** a `Distortion::Spline` variant plus the XISF layer-3 encoder, sharing the thin-plate-spline code that P08 may add for registration distortion.
  - Ceiling: very wide lenses (> 20–30°) and fisheyes.
- A deep blind index for fields < 1.5° (needs G ≈ 13–14 all-sky: 6–14 M stars, 240–560 MB; P11 §4.3). Narrow fields need a hint: header, object name or typed coordinates. M101's headers always have one.
- Sky-region and nightscape tiling and the fisheye lens model (doc §1.2.3 last paragraphs).
- GCRS / proper places (annual aberration), apparent-coordinate retry, topocentric corrections. ICRS astrometric places only (the doc default).
- PSF-fitted centroids: the 7×7 weighted centroid from `detect_stars` is used. **Upgrade:** P12's `psf.rs` elliptical Gaussian when it lands; the refinement loop takes any `&[Star]`.
- Control images (residual map, distortion map, detected-stars map), the 46×46 CSV distortion model, batch file-list mode. Map drawing goes to P13.
- AstrometricRegistration mosaic-frames mode, normalisation and composition → **P14**. **Image-matching reprojection (AlignByCoordinates) is IN** as one function, `reproject` (§4.1), because it is ~40 lines on top of `Wcs` plus `stack::warp`'s interpolators. P14 builds mosaics on it.
- Reading PixInsight XPSD databases: no public format doc, so they are not interoperable.

## 4. Design

### 4.1 Frozen public API (`src/astrometry/`, P10a delivers this first, with `solve/blind/verify` stubbed to `Err("not yet")`)

```rust
// src/astrometry/mod.rs — pub mod proj; mod fits; mod xisf; mod hints; pub mod solve; pub mod blind; pub mod verify;
use crate::{Image, stack::{Star, Transform}};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Projection { #[default] Tan, Stg, Zea, Sin, Car, Mer, Ait }
impl Projection {
    pub fn fits_code(self) -> &'static str;          // "TAN".."AIT"
    pub fn xisf_id(self) -> &'static str;            // "Gnomonic","Stereographic","ZenithalEqualArea","Orthographic","PlateCarree","Mercator","HammerAitoff"
    pub fn from_fits(code: &str) -> Option<Self>;
    pub fn from_xisf(id: &str) -> Option<Self>;
}

/// SIP polynomial distortion in DarkField pixel offsets (u = x − crpix.x, v = y − crpix.y, y down).
/// Coefficient k of `a`/`b` is term u^p v^q in the order (p+q ascending, then p descending), p+q in 2..=order.
#[derive(Clone, Debug, PartialEq)]
pub struct Sip { pub order: usize, pub a: Vec<f64>, pub b: Vec<f64>, pub ap: Vec<f64>, pub bp: Vec<f64> /* inverse, order+1 */ }

#[derive(Clone, Debug, PartialEq)]
pub enum Distortion { Sip(Sip) }   // ponytail: SIP only; Spline variant when wide lenses are needed (see §3 Out)

/// Pixel convention (internal, everywhere in DarkField): 0-based, (0,0) = centre of the top-left STORED pixel,
/// x right, y down (stored order; FITS files are flipped on load, src/io.rs:359).
#[derive(Clone, Debug, PartialEq)]
pub struct Wcs {
    pub proj: Projection,
    pub crval: [f64; 2],            // deg ICRS (RA, Dec) of the reference point
    pub crpix: [f64; 2],            // internal pixel coords of the reference point
    pub cd: [[f64; 2]; 2],          // deg/px: intermediate (x,y) = cd · (u + f(u,v), v + g(u,v)), internal axes
    pub ref_native: Option<[f64; 2]>,  // (φ0, θ0) deg; None = [CG02] defaults (PV1_1/PV1_2)
    pub lonpole: Option<f64>,       // φ_p deg; None = [CG02] default
    pub latpole: Option<f64>,
    pub distortion: Option<Distortion>,
    pub epoch: Option<f64>,         // Julian year the solution's coordinates refer to (observation time)
}
impl Wcs {
    pub fn linear(proj: Projection, crval: [f64; 2], crpix: [f64; 2], cd: [[f64; 2]; 2]) -> Wcs;
    pub fn from_center(proj: Projection, center: (f64, f64), scale_arcsec: f64, rotation_deg: f64, w: usize, h: usize, flipped: bool) -> Wcs; // same rotation/parity convention as rotation_deg()/flipped() (RECONCILE row 2; used by P13, P14, P21d)
    pub fn without_distortion(&self) -> Wcs;                           // clone with distortion = None (row 3; used by P14)
    pub fn pix_to_sky(&self, x: f64, y: f64) -> Option<(f64, f64)>;   // (RA 0..360, Dec) deg; None outside domain
    pub fn sky_to_pix(&self, ra: f64, dec: f64) -> Option<(f64, f64)>; // None behind projection / outside domain
    pub fn scale_arcsec(&self) -> f64;                                 // 3600·sqrt(|det cd|) at crpix
    pub fn rotation_deg(&self) -> f64;                                 // PixInsight summary convention (U2)
    pub fn flipped(&self) -> bool;                                     // parity per PixInsight "(flipped)" (U2)
    pub fn center(&self, w: usize, h: usize) -> Option<(f64, f64)>;    // sky at ((w-1)/2, (h-1)/2)
    pub fn radius_deg(&self, w: usize, h: usize) -> f64;               // centre → farthest corner
    pub fn cropped(&self, x0: usize, y0: usize) -> Wcs;                // crpix −= (x0,y0); distortion kept
    pub fn transformed(&self, t: &Transform) -> Option<Wcs>;           // t maps OLD pixel → NEW pixel; linear part exact for affine t, distortion dropped; None if t projective
    pub fn from_keywords(kw: &[(String, String)], height: usize) -> Option<Wcs>;
    pub fn to_keywords(&self, height: usize) -> Vec<(String, String)>;
}
/// AlignByCoordinates (image matching): output pixel (x,y) of size w×h takes the target image at
/// from.sky_to_pix(to.pix_to_sky(x,y)); NaN where undefined or outside. Interpolators shared with stack::warp.
pub fn reproject(img: &Image, from: &Wcs, to: &Wcs, w: usize, h: usize, interp: crate::stack::Interp) -> Result<Image, String>;
pub fn wcs_of(img: &Image) -> Option<Wcs>;            // from Image.keywords (XISF properties are converted to keywords on load, §4.4)
pub fn set_wcs(img: &mut Image, wcs: Option<&Wcs>);   // strips every WCS/SIP key (list WCS_KEYS), then writes wcs + RA/DEC/OBJCTRA/OBJCTDEC
pub const WCS_KEYS: &[&str];                          // exact names + prefixes: CTYPE*,CUNIT*,CRPIX*,CRVAL*,CD?_?,PC?_?,CDELT*,CROTA*,PV?_*,LONPOLE,LATPOLE,RADESYS,WCSAXES,A_*,B_*,AP_*,BP_*,A_ORDER,B_ORDER,AP_ORDER,BP_ORDER
pub fn xisf_properties(wcs: &Wcs, w: usize, h: usize) -> String;   // <Property …/> elements, layers 1, 2, 4
pub fn from_xisf_header(xml: &str) -> Option<Wcs>;                   // layers 1–2 (+ polynomial-only layer 3)

#[derive(Clone, Debug, Default)]
pub struct Hints {
    pub ra: Option<f64>, pub dec: Option<f64>,       // deg
    pub scale_arcsec: Option<f64>,
    pub epoch: Option<f64>,                           // Julian year
    pub object: Option<String>,                       // OBJECT, for name resolution
    pub blind: BlindMode,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)] pub enum BlindMode { #[default] Auto, Always, Never }
pub fn hints_from_keywords(kw: &[(String, String)], height: usize) -> Hints;

#[derive(Clone, Debug)]
pub struct SolveParams {
    pub distortion: bool,        // true (doc default: distortion correction enabled)
    pub sip_order: usize,        // 3 (design choice)
    pub projection: Projection,  // Tan (doc default)
    pub max_stars: usize,        // 2000 (doc: initial matching limited to 2000 brightest)
    pub tolerance_px: f32,       // 0 = auto (max(2, 1.5·median FWHM)) (design choice; doc: ¾ smallest detection region, ≥ 2)
    pub limit_mag: Option<f32>,  // None = automatic (doc eq. 4 + 1.25× rule)
    pub time_limit_s: f32,       // 120 (doc BlindSolver default)
}
pub type ConeFn<'a> = dyn FnMut(f64, f64, f64, f32) -> Result<Vec<crate::catalog::Star>, String> + 'a; // (ra, dec, radius°, g_max)
#[derive(Clone, Debug)]
pub struct Report {
    pub detected: usize, pub catalog: usize, pub matched: usize, pub matched_pct: f32,
    pub rms_px: f64, pub rms_arcsec: f64, pub score: f64, pub iterations: usize, pub limit_mag: f32,
    pub center: (f64, f64), pub scale_arcsec: f64, pub rotation_deg: f64, pub flipped: bool,
    pub fov_deg: (f64, f64), pub focal_mm: Option<f64>,      // from scale + XPIXSZ when known
    pub blind: Option<BlindReport>, pub linear_only: bool, pub log: Vec<String>,
}
#[derive(Clone, Debug)] pub struct BlindReport { pub log_odds: f64, pub matched: usize, pub level: usize, pub attempt: u8, pub region: u8 /*1, 2, 4*/, pub millis: u64 }
pub fn solve(img: &Image, hints: &Hints, p: &SolveParams, index: Option<&blind::Index>, cone: &mut ConeFn,
             progress: &crate::progress::Progress) -> Result<(Wcs, Report), String>;

// src/astrometry/blind.rs
pub struct Index { /* levels: Vec<Level{ d_min, d_max, stars: Vec<[f32;2]> as unit vectors? see 4.3, codes: HashMap<[i16;4], Vec<u32>>, quads: Vec<[u32;4]> }> */ }
impl Index {
    pub fn build(stars: &[crate::catalog::BrightStar], progress: &crate::progress::Progress) -> Result<Index, String>;
    pub fn save(&self, path: &std::path::Path) -> Result<(), String>;
    pub fn load(path: &std::path::Path) -> Result<Index, String>;
    pub fn min_field_deg(&self) -> f64;
}
pub fn solve_blind(img: &Image, hints: &Hints, idx: &Index, time_limit_s: f32) -> Result<(Wcs, BlindReport), String>;

// src/astrometry/verify.rs
#[derive(Clone, Debug)] pub struct VerifyParams { pub tolerance_px: f64 /*3*/, pub reject_sigma: f64 /*5*/, pub grid_cells: usize /*8*/ }
#[derive(Clone, Debug)] pub struct Stats { pub n: usize, pub median: f64, pub nmad: f64, pub rms: f64, pub p90: f64, pub p99: f64, pub max: f64, pub bias: (f64, f64) }
#[derive(Clone, Debug)] pub struct VerifyReport {
    pub detected: usize, pub catalog: usize, pub matched: usize, pub unmatched: usize, pub ambiguous: usize, pub blended: usize, pub rejected: usize,
    pub px_before: Stats, pub px_after: Stats, pub arcsec_before: Stats, pub arcsec_after: Stats,
    pub cell_px: usize, pub cells: Vec<(usize, usize, Stats)>,   // (col, row, arcsec stats), retained stars only
}
pub fn verify(img: &Image, wcs: &Wcs, cat: &[crate::catalog::Star], p: &VerifyParams) -> Result<VerifyReport, String>;
```
- **Reconciliation with P12's assumed API (P12 §4):** same names. `solve` takes `hints` plus params plus an explicit catalogue closure instead of the global `cone(…)`, so that tests run on synthetic catalogues and the network stays behind P11's consent gate. P12 calls it as `astrometry::solve(img, &hints, &p, idx.as_ref(), &mut |ra, dec, r, g| store.cone(ra, dec, r, g, &mut consent, &progress), &progress)`.
- `Wcs` has the distortion slot now, so P14 needs no API break.
- Reconciled (RECONCILE.md rows 1, 8, 32): `solve` and `Index::build` take `progress: &crate::progress::Progress` last (loops call `progress.check()?`); `ConeFn` stays a closure. `astrometry::reproject` has **one owner: P10** (wave 3, NaN no-data); P14 keeps `reproject_bbox` and its grid speed-up in `mosaic.rs` on top of it, and P15 calls `astrometry::reproject`. When P12 solves an unsolved image it calls `solve` as in the line above.

### 4.2 Conventions (design choice, unless marked)
- **Internal pixel ↔ FITS** (FITS is 1-based with the pixel centre on the integer [GC02]; DarkField flips FITS rows on load, `src/io.rs:359`):
  - `X_fits = x + 1`, `Y_fits = H − y`.
  - So `CRPIX1 = crpix.x + 1`, `CRPIX2 = H − crpix.y`.
  - `CD_fits = cd · diag(1, −1)` (the second column changes sign).
  - SIP: `a_pq(fits) = a_pq(int)·(−1)^q` and `b_pq(fits) = b_pq(int)·(−1)^(q+1)`. The same rule applies to AP/BP with the roles swapped. Derivation: `v_fits = −v_int`.
  - Check against Rosette: CRPIX (1954, 1301), H = 2602 → internal (1953, 1301).
- **Internal ↔ XISF:** `x_xisf = x + 0.5`, `y_xisf = y + 0.5`, y down (the XISF spec defines the pixel centre at +0.5 and y growing with row index). `LinearTransformationMatrix = cd` in the same y-down axes. **Sign conventions to be confirmed by oracle rung R2 (U1).**
- **ROWORDER:** never used for pixel order (SPEC "ROWORDER must not be used to unflip pixel data"). Consequence:
  - N.I.N.A. `TOP-DOWN` frames (M101) load mirrored relative to the camera's intended orientation.
  - The solver therefore **always tries both parities**, and tests never assert a parity sign except against a WCS read from the same file family (the Rosette Siril pair).
- **Sexagesimal:** `"14 03 09"`, `"14:03:09.5"`, `"+54 21 35"`, `"-05 17 01.6"`. A sign on `-00` must be kept; parse the sign separately.
- **Epoch:**
  - `DATE-OBS` (ISO, UTC) → Julian year `2000.0 + (JD − 2451545.0)/365.25`.
  - Midpoint: use DATE-END when present, else `DATE-OBS + EXPTIME/2` for a single frame. For a master, use DATE-OBS of the first frame (design choice; ≤ hours error is negligible for proper motion).
  - Check: M101 `2023-06-18T05:14:03.67` → 2023.4599.

### 4.3 Algorithms (constants labelled)

**Projections** ([CG02] native↔celestial rotation equations and §5 projection forms, cited from memory; the authority is the local Projections doc §3–4, whose equation SVGs the implementer renders with `qlmanage -t` as was done for ImageSolver):
- **Zenithal** (φ₀, θ₀) = (0, 90°): `x = R_θ sin φ`, `y = −R_θ cos φ`, with:

  | Projection | R_θ |
  |---|---|
  | TAN | `(180/π)·cot θ` |
  | STG | `(180/π)·2cos θ/(1+sin θ)` |
  | ZEA | `(180/π)·√(2(1−sin θ))` |
  | SIN | `(180/π)·cos θ` (no PV terms) |

- **Cylindrical / pseudo-cylindrical** (φ₀, θ₀) = (0, 0):
  - CAR: `x = φ`, `y = θ`.
  - MER: `x = φ`, `y = (180/π)·ln tan((90°+θ)/2)`.
  - AIT: `γ = (180/π)·√(2/(1+cos θ cos(φ/2)))`, `x = 2γ cos θ sin(φ/2)`, `y = γ sin θ`.
- Inverses per [CG02] (AIT inverse via Z = √(1 − (x/4)² − (y/2)²) in radians form).
- **Defaults:**
  - LONPOLE = 0° if δ₀ ≥ θ₀, else 180° [CG02], same caveat.
  - For θ₀ ≠ 90° projections, δ_p is solved by [CG02] eq. 8–10 with LATPOLE default +90°.
- **Domain rejection:** TAN rejects points ≥ 89.9994° from the reference point (doc value), SIN rejects the far hemisphere, MER rejects |θ| ≥ 89.99°.
- **TAN fast path** (Projections doc §4.1): use the closed form `ξ, η` from (α₀, δ₀) directly. Unit test: it equals the general path to 1e-12.

**Hinted solve (`solve`):**
1. **Validate.** w,h ≥ 16, a finite-pixel share ≥ 50 %, else `Err`. Mono or RGB: `detect_stars` uses luminance.
2. **Seed.**
   - Use `hints` with explicit user values overriding the header.
   - If centre or scale is missing and `blind != Never`, run `solve_blind`. Without an index, return `Err("No position for this image. Enter the target name or coordinates, or download the blind-solve index (Settings › Star catalogue)")`.
3. **Stars.**
   - `stack::detect_stars(img, 4·max_stars)` (reuse).
   - Drop conflicting sources: any pair with |Δx| < 1 **and** |Δy| < 1 px is dropped (doc rule "within one pixel … in either coordinate", read as both coordinates within 1 px, U-free).
   - Estimate FWHM per star from second moments in a 7×7 window (design choice). The median FWHM drives the tolerance and the binning.
4. **Catalogue.**
   - F = largest side × scale (deg).
   - `m₀ = clamp(14.5·F^−0.179, 7, 20)` (doc eq. 4). Fetch the cone at `g_max = min(m₀ + 2, 21)`; radius = half-diagonal × 1.1 (design).
   - Propagate to the epoch (P11 `propagate`).
   - Keep the brightest `ceil(1.25 · min(n_det, max_stars))` inside the field (doc 1.25× rule, implemented as "take the N brightest" rather than bisection; same result, design choice).
   - If the cone returns fewer than that, keep all and log it.
5. **Initial alignment.** This **reuses the doc's own reduction to registration**:
   - Project the catalogue with TAN at the seed (centre at the image centre, CD = scale·[[−1,0],[0,−1]]/3600 for RA increasing left, north up in y-down axes). Template pixels = sky_to_pix.
   - Call `stack::register(&template, &detected, &RegParams{ model: Similarity, max_stars: min(500, n), tolerance: max(3, 2·tol), iterations: 2000, .. })`. This returns the transform detected → template.
   - On `Err`, retry with the template mirrored (`x → W−1−x`), then with Affine.
   - Each attempt is cheap: `register` caps its star count.
6. **Linear fit.**
   - Pairs = (detected px, catalogue sky) from the register inliers.
   - Re-centre: crval = sky at the image centre via the current model, crpix = image centre.
   - Fit `cd` by linear least squares on standard coordinates (ξ, η) (TAN; for other projections use the projection's intermediate coordinates).
   - Iterate crval twice (Gauss-Newton on the tangent point) (design).
7. **Refinement loop** (doc, all constants doc unless noted):
   - Project all catalogue stars, take the nearest detected star within `tol` (spatial grid hash, design), and keep only unique correspondences (verifier rule).
   - Refit linear, then SIP if `distortion && n ≥ 6·n_coeffs` (design). The SIP forward fit is LS on residuals in u,v. The inverse AP/BP is LS on a 20×20 grid over the image (design).
   - `score = n/(1+rms)`; keep the best.
   - Converge when max |Δ| over the centre + 8 border points < 0.005 px and |Δrms| < 0.01 px.
   - Stop after 4 non-improving iterations or 250 total.
   - **Clip:** drop pairs with residual > max(3·NMAD, 0.5 px) before each refit (design choice, standing in for the spline sparsity rejection).
8. **Accept.** `matched ≥ 10` and `rms_px < tol/2`, else `Err` with the doc-style cause list (seed wrong, scale off by > 2×, too few stars, wrong date) (design).
9. **Write.** `set_wcs` with `epoch`, plus a report. When XPIXSZ is known, `focal_mm = 206.265·XPIXSZ/scale` (doc eq. 3).

**Blind solve (`blind`), wide index:**
- **Index build** (from P11 `Store::bright_sky(12.0)`: Tycho-2, 2.54 M stars, V_T ≲ 11.5 by default, or Gaia G < 12 when available; ≈ 25–200 stars/deg², median ≈ 45; P11 §2/§3.4):
  - **Levels:** quad diameters `[D, √2·D]` (L10 example), D = 0.75°·√2^k for k = 0..9 (0.75°–17°; design). The finest level serves fields whose smallest side ≥ 2·D_min = 1.5°.
  - **Uniformise per level:** a cos(δ)-scaled RA/Dec grid owned by P10 (simple, not HEALPix) with cell side D/2 (cell/quad ratio tunable; L10 uses quads of 1–√2 × cell side). Keep the **8** brightest per cell (L10 uses 10 per cell at ⅓ of the image; design: 8 at D/2). The finest cell, (0.375°)² = 0.14 deg², holds only ≥ 3.5 G < 12 stars in the sparsest sky, so the finest level is under-filled at high galactic latitude. Accepted: those fields fall back to the next level, so the blind minimum is ≈ 1.5° there and ≈ 1° in the plane.
  - **Quads per cell:** try the brightest 4-subsets whose AB diameter ∈ [D, √2D], whose C,D lie inside the AB circle, and whose AB midpoint lies in the cell. Up to **4** quads per cell; each star used ≤ **8** times in the first passes, then unrestricted (L10: 16 passes, 8 uses; design: 4 passes).
  - **Code:** `(x_C, y_C, x_D, y_D)` in the AB frame with A = (0,0), B = (1,1), canonicalised by swapping A/B and C/D so that `x_C ≤ x_D` and `x_C + x_D ≤ 1` (L10). Store it quantised into a 4-D grid hash of bin 0.02 (design) → `HashMap<[i16;4], Vec<u32>>`. No kd-tree crate.
  - **Store:** star unit vectors as `[f32; 3]`, quads as `[u32; 4]`. File `index/wide-v1.bin` under P11's store root, with a header holding the magic, version, G limit and build date (ponytail: one flat little-endian file, no compression).
  - **Size budget:** ≤ 60 MB on disk, built in ≤ 30 s (8 threads).
- **Query:**
  - Take the brightest 30–60 detected stars (doc: the blind solver relies on the brightest).
  - Form quads in brightness order, i.e. all 4-subsets of the first n stars as n grows: 4, 5, …
  - **Scale filter:** the pixel diameter × the hint scale range (if any) must fall into the level's [D, √2D], ×[0.5, 2] tolerance. Without a scale, try every level.
  - Look up the code and its 81 neighbouring bins. **Also look up the mirrored code `(x, −y)` re-canonicalised**, so both parities are covered in one pass.
  - Each hit is a similarity from the A,B pairs to a TAN at the quad centre. Reject it if C,D land > 3·tol from their index stars (design).
- **Verify** ([L10] §2.4; threshold doc and paper):
  - Index stars of that level inside the proposed field, brightest first.
  - For each detected star in brightness order (up to 50), multiply in `(1−d)·N(r; σ²)/… + d/A` vs `1/A`.
  - d = 0.25 distractor fraction, σ = 1.5·tol in px (design).
  - **Accept the first ln K > 20.7** (doc/L10).
  - Then the linear solution from the 9×9-grid fit (doc).
- **Retries** (doc): attempt 1 on a [0,1]-rescaled copy (upper end = max of a 3×3 median) when the data range < 0.95; attempt 2 on a binned copy (k = clamp(median FWHM of 200 brightest / 3, 2, 8), short side ≥ 400 px) when the stars are large, else on the image itself; attempt 3 the other one. Each attempt searches the full image, the central ½ and the central ¼ (doc).
- **Limits:** time limit 120 s per search (doc), and need ≥ 6 stars (doc).

**Verifier (`verify`):** all doc constants, as listed in §2: T = 3 px, k = 5, n = 8 cells. The stats use `median_sigma`-style helpers; the percentiles interpolate linearly (doc).

### 4.4 Where the solution lives
- **Primary:** FITS WCS keywords in `Image.keywords`. This keeps Part A free of shared-file edits; it round-trips through XISF `FITSKeyword` today and through FITS when P05 adds a FITS writer.
- **XISF properties:** Part B makes `io::xisf_bytes` emit `astrometry::xisf_properties(..)` when `wcs_of(img)` is `Some`. `xisf_meta`/`read_xisf` then call `from_xisf_header(xml)` and, when that finds a solution and the keywords have none, `set_wcs(img, Some(&w))`.
  - Precedence: properties first, as the Projections doc does.
  - **Design choice, unlike PixInsight:** we keep the WCS keywords. Our solutions are linear + SIP, which the keywords represent exactly, so no "second, less accurate copy" exists. The SIP-only distortion is written only as keywords (unless rung R6 shows that the polynomial-only layer 3 is accepted).
- **Rule:** every geometry op goes `wcs_of → cropped/transformed → set_wcs`. **Never edit WCS keys directly**: CRPIX2 and the SIP signs depend on the image height under the row flip, so a naive CRPIX shift (as P02 §3 currently says for crop) is wrong. P02's Part B must call these functions.
- **Geometry ops** (Part B wiring): `edit::crop` → `cropped`. P02's rotate/flip/resample/integer-resample → `transformed`; distortion dropped.
  - FastRotation 90/180/flip is an exact affine map, so its linear part is exact.
  - Any op without a mapping strips the solution, per the XISF spec rule "shall remove all properties … when the image undergoes any other geometric transformation".
  - Registration and integration outputs carry no WCS (design).

### 4.5 Data dependencies
- All catalogue access goes through P11 (`catalog::Store::cone`, `bright_sky`, `resolve_name`).
- **Licence (see P11):** Gaia DR3 is CC BY-NC 3.0 IGO. Attribution is shown in the solve report and the About box.
- **Index:** built locally from the P11 bright layer. Nothing is redistributed.

### 4.6 New dependencies
None. Hashing uses std `HashMap`, linear algebra is hand-rolled LS (normal equations in f64 with Cholesky, ≤ 2·21 unknowns for SIP order 5), and threads use rayon.

### 4.7 Performance budget (release, M5 Pro, 16 MP RGB = M101 combine 4627×3479×3)

| Step | Budget |
|---|---|
| Detection + conflict removal | ≤ 0.4 s (existing `detect_stars` ≈ dominated by luminance + scan) |
| Hinted solve excluding network | ≤ 3 s (register ≤ 0.5 s; ≤ 20 refinement iterations at ≤ 0.1 s) |
| Blind (wide index, Rosette) | ≤ 10 s typical, hard limit 120 s |
| Index load | ≤ 1 s |
| Index build | ≤ 30 s |
| Verify | ≤ 1.5 s |
| `pix_to_sky` / `sky_to_pix` | ≥ 5 M calls/s per core (TAN + SIP 3) |

All long work runs off the UI thread with progress and cancel.

## 5. Oracle plan
**Runner:** `research/oracle/README.md` (headless `-n --automation-mode -r=script.js`). Synthetic inputs go in a scratch dir. Never write into the datasets.

| Rung | Isolates | Input | Tolerance |
|---|---|---|---|
| R0 (no PI) | projection maths | round trip on a 15×15 grid inside each projection's domain, 3 reference points (0,0), (45,30), (300,−60); TAN fast path vs. general path | 1e-10° round trip; 1e-12 fast vs. general |
| R1 | U3, U4: FITS WCS evaluation | 7 synthetic 1000×800 FITS, one per projection, CD with 37° rotation, plus one flipped (det > 0) TAN, plus one CDELT/CROTA2 TAN, plus one with LONPOLE = 150. The PJSR script loads each and dumps image↔celestial for 25 grid points. First step: dump `Object.getOwnPropertyNames(ImageWindow.prototype)` to find the transform calls. | ≤ 1e-6 px and ≤ 1e-8° (XISF spec agreement tolerance) |
| R2 | U1: XISF properties, our encoder | the same geometries, written by `xisf_properties`. PI opens them, dumps the same 25 points and also re-saves. Re-read PI's file with our decoder. | ≤ 1e-6 px |
| R3 | U2: summary conventions | for each R1 file, capture PI's solution summary (Rotation, "(flipped)", Resolution, FOV) as text through whatever PJSR exposes; else a console log file | rotation ≤ 0.001°, flip identical |
| R4 | U5: SIP read | the TAN file of R1 plus A/B order-3 terms. Does PI's output change? | expect "ignored". Record it. |
| R5 | end-to-end hinted solve | **ImageSolver** script, `non_interactive=true`, online VizieR Gaia DR3 (no XPSD installed: `mdfind -name .xpsd` is empty), distortion off, on (a) the DarkField M101 L master in scratch, hints from the header; (b) Rosette `result.fit` copied to scratch with hints RA 97.99, Dec 4.83, 2.72″/px | centre ≤ 0.5″, scale ≤ 0.05 %, rotation ≤ 0.01°, both against our linear solve (distortion off). Time-box 10 min; on failure record why and fall back to the substitute. |
| R6 | U6: polynomial-only layer 3 | our XISF with a Global term, 0 nodes, ThinPlateSpline order 4, polynomial = SIP. PI opens it; compare the corner coordinates vs. our SIP evaluation | ≤ 1e-6 px if accepted. Else keep SIP as keywords only. |

- **No oracle possible:**
  - **BlindSolver:** needs a Gaia XPSD astrometric index, which is not installed and not freely redistributable. Substitute: the `Rosette.fit` Siril WCS (independent solver) + R5.
  - **AstrometricSolutionVerifier:** needs XPSD. Substitute: synthetic catalogues with injected known offsets; statistics must match closed-form values exactly.
- Results go to `research/oracle/astrometry.md`.

## 6. Tests

**Unit** (`src/astrometry/*`, synthetic only, no network, no catalogue files):
- `proj_roundtrip_all`: R0 for 7 projections.
- `tan_fast_path_matches_general`: the TAN fast path equals the general path to 1e-12.
- `lonpole_defaults_cg02`: zenithal → 180°; cylindrical with δ₀ ≥ 0 → 0°.
- `fits_keywords_roundtrip_flip`: Wcs → keywords(H) → Wcs is identity. CRPIX2 = H − y. The CD column-2 sign flips. Also reads CDELT+CROTA2 and PC+CDELT.
- `rosette_siril_header_parses`: the literal Rosette.fit keys (numbers in §1) give scale 2.7238 ± 0.0005″/px, centre within 1″ of (97.98657, 4.83171) at internal (1953, 1301), TAN, and no distortion.
- `sip_sign_convention_roundtrip`: internal SIP → FITS → internal is identical. FITS-side evaluation (1-based, y-up) of a point equals the internal evaluation to 1e-9°.
- `xisf_properties_roundtrip`: `from_xisf_header(xisf_properties(w))` == w on layers 1–2.
- `crop_and_transform_keep_sky`: the sky of a feature is unchanged within 1e-9° after `cropped`, and after `transformed` for a 90° rotation and a flip.
- `set_wcs_strips_all`: removes CTYPE/CD/PC/CDELT/CROTA/PV/A_*/B_* and leaves other keys untouched and in order.
- `hints_nina_m101`: the M101 key set → ra 210.8246, dec 54.3755, scale 206.265·3.8/1325 = 0.5915 ± 0.0001, epoch 2023.4599 ± 0.0001. The OBJCTRA/DEC-only variant → 210.7875, 54.3597.
- `hints_sexagesimal_negative_zero`: "-00 30 00" → −0.5.
- `limit_mag_doc_eq4`: F = 1 → 14.5; F = 0.766 → 15.21 ± 0.01; F = 2.96 → 11.94 ± 0.01; F = 1000 → 7; F = 0.0001 → 20.
- `solve_synthetic_hinted`:
  - Render 3000 synthetic catalogue stars (uniform sky, G 8–18) through a known WCS: 2000×1500, 1.2″/px, rotation 37°, SIP order 3 with 2 px corner distortion. Gaussian PSF FWHM 3 px, noise σ = 0.002.
  - Hints: centre off by 0.3 field width, scale × 1.6.
  - Pass if: centre ≤ 0.05 px equivalent; `rms_px ≤ 0.15`; corner error ≤ 0.2 px; matched ≥ 60 %.
- `solve_synthetic_mirrored`: the same with a flipped CD; it solves, and `flipped()` is true.
- `solve_wrong_field_errs`: the catalogue cone of another sky region → `Err` and never `Ok` (100 seeds).
- `solve_no_seed_no_index_errs_with_hint`: the error text names "target name or coordinates".
- `quad_code_invariant_and_canonical`: random 4-star sets under rotation, scale and translation give the same code to 1e-12. Every permutation of input order gives the same canonical code. The mirror code lookup finds a reflected quad.
- `blind_synthetic_patch`:
  - Build the `Index` from a synthetic 30°×30° sky (G-like magnitudes, 40 stars/deg²) restricted to the patch.
  - 20 random fields (2°–8°, random rotation and parity) solve with ln K > 20.7. Centre ≤ 2 px, scale ≤ 0.5 %.
  - 50 fields from a *different* random sky never solve (false-positive guard).
- `blind_needs_six_stars`: 5 stars → `Err`.
- `verify_known_offsets`: injecting a 0.1 px offset into all matched stars gives median px = 0.1 ± 1e-9, bias = (0.1, 0). 5 % gross outliers are removed by the 5σ clip. The grid cell size is `ceil(max(W,H)/8)`.
- `reproject_identity_and_shift`: reprojecting with from == to gives the input exactly (away from the edges). With `to` shifted by 10.5 px in crpix, it equals `stack::warp` with a translation, to 1e-5.
- `no_panic_edge_cases`: 1×1, all-NaN, 16×16 empty, mono and RGB, a zero-scale hint, and a NaN hint each give an `Err` or `None` without panicking.

**Oracle** (`tests/oracle_astrometry.rs`, `#[ignore]`, run with `cargo test --release -- --ignored oracle`): R1–R6 as above.

**Real data** (`#[ignore]`, read-only datasets, outputs in `std::env::temp_dir()`; network through P11 on first run, then cache):
- `realdata_p10_m101_hinted`:
  - Batch-stack the M101 L lights (or, if time-boxed, the first L light calibrated with the provided masters) into scratch, with hints from that light's header.
  - Pass if: centre within **3′** of M101 (14ʰ03ᵐ12.6ˢ, +54°20′57″ = 210.8025°, 54.3492°) and within 2′ of the header RA/DEC pointing; scale **0.592″/px ± 1 %**; `rms_px < 0.5`; matched ≥ 100; solve ≤ 3 s excluding network.
- `realdata_p10_m101_verify`: run `verify` on that solution. Pass if median ≤ 0.35″ and the clipped RMS ≤ 0.6″ (about 1 px at 0.592″/px).
- `realdata_p10_rosette_blind`:
  - Load `result.fit` (the Siril linear stack, no coordinates; drop XPIXSZ to make it a true blind case). It needs the wide index (built from P11 `bright_sky(12)`).
  - First confirm that `result.fit` and `Rosette.fit` share geometry: `stack::register` of their star lists gives the identity within 0.5 px. Else compare via the registration transform.
  - Pass if:
    - Blind ln K > 20.7.
    - After the hinted refinement, sky at internal (1953, 1301) is within **5″** of (97.98657°, 4.83171°).
    - Scale 2.7238″ ± 0.2 %; |rotation − Siril| ≤ 0.05° (after mapping Siril's CD to our convention); same parity as Siril's CD (same file family).
    - rms ≤ 0.5 px.
    - Blind ≤ 10 s (excludes the one-time catalogue fetch; a cold-cache Rosette Gaia cone takes ≈ 5–9 min on the CfA mirror, measured in P11 §2).
- `realdata_p10_rosette_darkfield_stack`: the same on DarkField's own Rosette CR2 stack (wave 0/1 output). Pass on centre and scale only (geometry differs from Siril's).

**CI fixture strategy:**
- Unit tests use synthetic catalogues only (no licence question, deterministic seeds). Real-data tests are `#[ignore]` and fill the P11 cache on first run.
- Optional tiny real cuts (`tests/fixtures/gaia_m101_r0.6_g20.tsv` ≈ 2 k rows ≈ 150 KB, `gaia_rosette_r2_g13.tsv`) are committed only if the user approves Gaia NC redistribution in the repo (§10). Their tests then run offline in CI through a `ConeFn` that reads the file.

## 7. Part A: engine deliverables
- **New files:**
  - `src/astrometry/mod.rs`: Wcs, Projection, Sip, keywords, hints, set_wcs.
  - `src/astrometry/proj.rs`: projections and rotation.
  - `src/astrometry/xisf.rs`: property XML build and parse via roxmltree.
  - `src/astrometry/solve.rs`, `src/astrometry/blind.rs`, `src/astrometry/verify.rs`.
- **Controller merges:** `pub mod astrometry;` in `src/lib.rs`.
- **Order:**
  1. **P10a**: mod.rs + proj.rs + xisf.rs + hints, with `solve`/`solve_blind`/`verify` returning `Err("not yet implemented")`. Announce the frozen API.
  2. **P10b**: solve → verify → blind.
- **Tests:** §6 unit; `tests/oracle_astrometry.rs`; `tests/realdata_astrometry.rs` (all real-data tests `#[ignore]`).
- **Research note:** `research/oracle/astrometry.md`. It holds the R1–R6 answers (U1–U6), the measured real-data numbers and timing.

## 8. Part B: GUI, SPEC, ROADMAP
- **Card:** Prepare step, card `t::card("Plate solve", "ImageSolver", "Finds where the image is on the sky so colour calibration, labels and mosaics can use real star data.")`.
  - **Beginner control:** "Target". A text field prefilled from the header: "M 101 (from file: RA 14h03m, Dec +54°22′, 0.59″/px)". It accepts an object name, "RA Dec" text, or blank = "work it out from the stars".
  - **Primary button:** **Solve**. It runs off the UI thread, logs progress and has Cancel.
  - **First use of the network:** P11's consent dialog (see P11 §8).
  - **Result line:** "Solved: RA 14h 03m 11s, Dec +54° 20′ 49″ · 0.592″/px · rotated 96.2° · accuracy 0.21 px (1 234 stars) · Gaia DR3". After a blind solve: "found blind in 2.1 s".
  - **Advanced:**
    - Focal length (mm) and pixel size (µm), which update the scale.
    - Scale (″/px), RA, Dec, observation date.
    - Blind mode (Auto/Always/Never).
    - Distortion on/off and SIP order (2–5).
    - Projection (7), limit magnitude (auto / value), max stars, matching tolerance, time limit.
    - Button **Check against Gaia**, which runs `verify` and logs the doc-style tables.
    - Button **Remove solution**.
- **Linear/non-linear:** allowed on both. On stretched images the hint reads: "Works on stretched images too, but blind solving is more reliable before stretching."
- **Hint copy (failure):** "Couldn't match stars. Check the target and focal length (with any reducer), or download the blind-solve index in Settings › Star catalogue."
- **Status chip:** a small "solved" badge with the centre in the image info bar.
- **Wiring:**
  - `io.rs` XISF properties write and read (§4.4).
  - `edit::crop` → `Wcs::cropped`; P02 ops → `transformed` or strip. **[R-a]** confirmed: P02 Part A strips WCS keys on every geometry op and exposes the OLD→NEW `*_transform` fns (RECONCILE row 45); this Part B replaces the stripping with `wcs_of → cropped/transformed → set_wcs`.
  - `batch.rs` master **[R-c]** (schedule position per RECONCILE §2: after P07b Part B, before P23 Part B; confirmed): carry RA, DEC, OBJCTRA, OBJCTDEC, FOCALLEN, XPIXSZ, YPIXSZ, XBINNING, YBINNING, DATE-OBS from the first light of the group, plus DATE-END from the last light (design choice).
- **SPEC.md:** a new section **"## Astrometry (plate solving)"** after "## Frame grading". Sub-sections: Conventions (pixel, FITS, XISF), Projections, Keywords and properties, Hints, Hinted solve, Blind solve, Verification, Geometry ops. Every constant is labelled doc / [oracle] / design choice as in §4.3. Add one line under "## FITS keywords" saying that WCS/SIP keys are owned by `astrometry::set_wcs`.
- **ROADMAP:** in the #21 row, "Plate solving (**done 2026-…**: hinted + wide blind + SIP + verifier; deep blind index and spline distortion deferred)"; update "What DarkField has today".

## 9. Acceptance
- [ ] The §4.1 API exists exactly; P10a landed first with stubs; `cargo doc` builds.
- [ ] All §6 unit tests pass in `cargo test --release`; the Windows `cargo check` is warning-free.
- [ ] R0 passes. R1/R2 ≤ 1e-6 px for all 7 projections, or deviations are explained in `research/oracle/astrometry.md`. U1–U6 are answered there.
- [ ] R5: centre ≤ 0.5″, scale ≤ 0.05 %, rotation ≤ 0.01° vs. ImageSolver (linear) on M101 and Rosette, or a documented reason why R5 could not run.
- [ ] `realdata_p10_m101_hinted`: centre ≤ 3′ from M101, scale 0.586–0.598″/px, rms < 0.5 px, ≥ 100 matched, ≤ 3 s solve excluding network.
- [ ] `realdata_p10_rosette_blind`: ≤ 5″ from Siril CRVAL at CRPIX, scale ± 0.2 %, rotation ± 0.05°, same parity, blind ≤ 10 s.
- [ ] `realdata_p10_m101_verify`: median ≤ 0.35″.
- [ ] Blind false-positive guard: 0 / 50.
- [ ] The performance budget in §4.7 is met (log the timings in the research note).
- [ ] Part B: the card was clicked through on both datasets (screenshots of before and after, the result line and the consent dialog). A crop after solving keeps the coordinates of a named star within 0.1 px. Save as XISF → reopen → the solution is still there. The solution also opens in PixInsight (R2).

## 10. Risks and open questions
1. **User decision: blind coverage.**
   - v1 blind solves fields ≥ 1.5° (Rosette yes, M101 no) from a locally built index. Building it needs a one-time ≈ 86 MB download (P11 Tycho-2 bright layer, ≈ 8 min measured, 30 MB on disk).
   - Narrow fields rely on header coordinates or a typed target name. PixInsight's standard index reaches 0.25°.
   - A deeper index (down to ≈ 0.5°) needs G ≈ 13–14 all-sky: 6–14 M stars and 240–560 MB of transfer (P11 §4.3). It is impractical through VizieR today (rich-field requests take 50–60 s).
   - Recommended: accept this for v1, since M101-like files always carry RA/DEC.
2. **Parity and ROWORDER.** DarkField never unflips TOP-DOWN files, so N.I.N.A. images are solved as mirror images. That is correct in our own coordinates, but "flipped" may confuse users. Report the parity, don't "fix" it. Revisit if SPEC's row-order rule changes.
3. **No ImageSolver oracle without XPSD.** R5 relies on PixInsight's online VizieR path. If VizieR is slow or down (Strasbourg returned 404 and TAPVizieR timed out on 2026-11-29; only the CfA mirror answered), R5 may be skipped. The Siril WCS remains as an independent check.
4. **SIP vs. splines.** SIP order 3 may leave > 0.5 px at the corners of fast short-focal-length optics. Measure it on Rosette (432 mm, APS-C) with `verify` per cell. If the corners exceed 0.5 px, promote `Distortion::Spline` (thin plate, sharing P08's code) to P10b scope.
5. **Centroid accuracy.** A 7×7 weighted centroid is ~0.1–0.2 px worse than a PSF fit on undersampled stars. Upgrade when P12's `psf.rs` lands. The API already takes stars generically inside `solve`.
6. **Scope moved.** Mosaic-frames AstrometricRegistration goes to P14 (only `reproject` stays here). The controller should confirm that P14 owns it.
7. **P12 API drift.** P12 assumed free functions `cone()` and `solve(img, hints)`. This package passes the catalogue as a closure and requires `Store` for network consent. P12 must adapt; flag it at the P12 kickoff.
8. **Header ambiguity.**
   - Whether XPIXSZ already includes binning varies by capture program. Assume it does, and on failure retry with ×XBINNING.
   - Telescope `RA`/`DEC` can be off by arcminutes. The seed only needs to fall inside the image (doc).
