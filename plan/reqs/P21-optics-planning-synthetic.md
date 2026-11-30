# P21 — Synthetic star fields (shared test support), optics analysis, planning charts

> ROADMAP items: #31, #38, #39 · Wave: **21a (synthetic generator) should move to wave 1**; 21b-d stay in wave 6 · Effort: 21a S, 21b M, 21c M, 21d M (split into four sub-packages P21a-P21d, one agent each; 21a first) · Depends on: 21a none; 21c/21d need P10/P11 (WCS, catalogues); 21b none · Parallel-safe with: everything for 21a and 21b; 21c/21d after wave 3

## 0. Split and scheduling (read first)
| Sub-package | What | Wave | Why |
|---|---|---|---|
| **P21a** | `synth` module: star-field, noise, comet, trail, defect and HDR-pair generator with **known truth** | **1 (move now)** | P17, P18, P19, P06, P08, P09, P10, P12 all need images with known truth; today each oracle test hand-rolls its own (see `tests/oracle_registration.rs`, `oracle_deconv.rs`). One shared module removes duplication and unlocks tests everywhere. |
| P21b | WavefrontEstimator (Roddier) + FilterGenerator curve digitiser | 6 | independent maths and a small tool |
| P21c | CatalogStarGenerator (catalogue star renders with WCS) | after P10+P11 | needs catalogue and WCS |
| P21d | MosaicPlanner + SkyChartGenerator | after P10+P11 (+P13 chart drawing) | needs WCS, catalogue, vector drawing |
Everything below is written so each sub-package can be dispatched alone. P21a is fully specified in section 4a so it can start today.

## 1. Goal and user value
(a) Every package can generate test inputs whose true positions, fluxes, shifts and noise are known, deterministic by seed, in one shared module, so reviews check real numbers. (b) The user can test the sharpness and collimation of their optics from defocused star images and build filter curves for colour calibration. (c) Render a synthetic field from a catalogue to verify plate solving and photometry. (d) Plan mosaic tiles and print/export sky charts before a session. Workflow step: (a) none (test support, also a hidden "Sandbox: make test image" menu item); (b)-(d) "other" planning drawer, not in the six steps. Frequency in sources: none (specialist); (a) is infrastructure.

## 2. PixInsight reference (clean-room sources only)
- **CatalogStarGenerator**: `/Applications/PixInsight/doc/scripts/CatalogStarGenerator/CatalogStarGenerator.html` (doc). Method: query catalogue, project stars through the WCS, paint each with an analytic PSF (Moffat default, Gaussian option; parameterised by FWHM, Moffat beta, Moffat A. F. J. 1969 A&A 3, 455) scaled by magnitude, integrated over each pixel, optional uniform noise at background level, astrometric solution written. Three magnitudes define the rendition: maximum magnitude (faintest queried), saturation magnitude (brightest rendered faithfully, default 9 mag brighter than maximum), background magnitude (faintest thing in the image, default 1 mag fainter than maximum); Moffat beta default depends on resolution (doc: one value for coarser than 15 arcsec/px, another otherwise; the numbers are in the doc text near the Stars section: implementer copies them). Pixel integration, WCS and colour stars (section 1.7) as documented. No parameter block exists in process-parameters.md (it is a script).
- **WavefrontEstimator**: `/Applications/PixInsight/doc/scripts/WavefrontEstimator/WavefrontEstimator.html` (doc), method Roddier and Roddier: C. Roddier and F. Roddier 1993 JOSA A 10(11), 2277; F. Roddier and C. Roddier 1991 Appl. Opt. 30(11), 1325 (iterative Fourier transform solution of the transport-of-intensity equation); Noll 1976 JOSA 66, 207 (Zernike indexing); Mahajan 1981 JOSA 71, 75 and errata (annular Zernikes); Malacara et al. 2005 *Interferogram Analysis for Optical Testing*. Documented behaviour: intra-focal image minus the 180-degree-rotated extra-focal image, normalised difference gives local wavefront curvature; reconstruct wavefront by Fourier iterations; outputs: RMS error in nm and in waves, Strehl ratio (peak ratio vs ideal), Strehl diameter, corrugation resolution `a / sqrt(d / (2 lambda f (f - d)))` cycles per aperture, Zernike coefficients Z5..Z22 (Noll, n,m labels), PSF, encircled energy, MTF; requirements: combined exposure >= 100 s and >= 100,000 e-, thermal equilibrium, defocus about 50% of full well. Frame registration and average combination of intra/extra frames.
- **FilterGenerator**: `/Applications/PixInsight/doc/scripts/FilterGenerator/FilterGenerator.html` (doc). Digitise a published filter graph image: two-point axis calibration per axis (linear or log; nm, Angstrom, micrometre; percent or fraction), colour-distance curve extraction (RGB distance tolerance; follow nearest vertical run column by column; centroid of run; grid-line suppression: rows/columns spanning almost the full extent, at least three horizontal lines to count as a grid), clean-up of the points, resample to 1 nm, temporary filters, combined filters, writing FilterManager-format files for SPCC. The filter database file format belongs to P12/P11; this package writes a neutral CSV (wavelength nm, transmission 0..1) plus the same in whatever format P12 defines.
- **MosaicPlanner**: `/Applications/PixInsight/doc/scripts/MosaicPlanner/MosaicPlanner.html` (doc). Scale `s = 206.265 * p / f` arcsec/px (p micrometres, f mm); tile grid about a reference tile (n left/right/up/down); step = field minus overlap, measured through each tile's own gnomonic projection; each tile has its own WCS (gnomonic, tile centre, scale, position angle); "keep tiles parallel"; guide-sensor field with offset in mm; guide stars from Gaia with a magnitude limit; outputs tile centre coordinates, position angle; works on any solved reference image.
- **SkyChartGenerator**: `/Applications/PixInsight/doc/scripts/SkyChartGenerator/SkyChartGenerator.html` (doc): SVG/PDF charts with stars (size by magnitude), DSOs with type symbols, constellation lines and borders, Milky Way, grid, labels, legend; centre, field, projection, paper size, background colour; also as an image with WCS. Needs P11 data for stars/DSOs and constellation data (public: IAU constellation boundaries, Davenhall & Leggett 2012 VizieR VI/49; constellation stick figures: Stellarium data is GPL, **do not use**; use a self-made list from public IAU/HYG, see risks).
- Unknowns for the oracle: none for planning/optics (no headless script oracle; scripts are interactive). The substitute is analytic truth (section 5).

## 3. Scope
- **In:**
  - **P21a** `synth`: Gaussian, Moffat and VarShape-style PSFs, pixel-integrated; star list with truth; Poisson + read noise (seeded); hot/cold pixels; gradient; vignetting; dithered sequences with known translations/rotations/scale; moving comet (coma + tail) with known track; satellite trail; HDR pair with clipped long exposure; Bayer mosaic of the same scene (for debayer tests); two-band black-body field (for B3E). Deterministic PRNG, no `rand` dependency.
  - **P21b** Roddier wavefront estimate from an intra/extra pair, Zernike fit (Noll Z5-Z22, circular and annular), Strehl, RMS, PSF/EE/MTF; FilterGenerator digitiser engine (axis calibration, colour-run following, resample) producing a curve; synthetic defocused star pair generator (in `synth`) for the oracle-free accuracy test.
  - **P21c** `catalogstars`: render a catalogue region through a WCS using `synth` PSF code; magnitude-to-pixel mapping with the three magnitudes; duplicates removal between two catalogues.
  - **P21d** `mosaic_plan`: tile grid, WCS per tile, tile centres and PA, guide-field footprints; `skychart`: projection + SVG writer (simple, no PDF in the first cut).
- **Out / deferred:**
  - Interactive drag UX of MosaicPlanner and chart preview zoom (large GUI work; the card has numeric inputs plus a static preview).
  - PDF output (SVG only; print from a browser).
  - Exposure estimation/measurement tabs of WavefrontEstimator (a calculator, defer).
  - Off-axis or field-dependent aberrations (the doc itself limits to on-axis).
  - Constellation figure art beyond lines and boundaries.
  - VizieR online queries: use local catalogues (P11) only.

## 4a. Design: P21a `synth` (shared test support; start here)
Module `src/synth.rs` (a normal `pub mod` so both unit tests in `src/` and integration tests in `tests/` can use it; no cfg(test) gating). Engine rules apply (no panics, Result for invalid input). **Not** shipped in any GUI path except a hidden developer item.
```rust
pub struct Rng(u64);                                  // SplitMix64 + xoshiro-style; deterministic
impl Rng { pub fn new(seed: u64) -> Rng; pub fn uniform(&mut self) -> f64; pub fn normal(&mut self) -> f64; pub fn poisson(&mut self, lambda: f64) -> f64 /* normal approx above 30 */; }
#[derive(Clone, Copy, Debug)] pub enum Profile { Gaussian { fwhm: f32 }, Moffat { fwhm: f32, beta: f32 }, Elliptical { fwhm: f32, beta: f32, axis_ratio: f32, angle_deg: f32 } }
#[derive(Clone, Debug)] pub struct TrueStar { pub x: f32, pub y: f32, pub flux: f32 /*total counts, e- if gain 1*/, pub mag: f32 }
pub struct Field {
    pub width: usize, pub height: usize, pub channels: usize,
    pub profile: Profile, pub n_stars: usize, pub mag_range: (f32, f32), pub zero_point_mag: f32, // flux = 10^(-0.4 (mag - zp))
    pub sky: f32, pub gradient: Option<(f32 /*amp*/, f32 /*angle deg*/)>, pub vignette: f32,
    pub read_noise: f32, pub gain: f32, pub seed: u64, pub saturation: Option<f32>, pub colour: Option<[f32; 3]> }
pub struct Rendered { pub image: Image, pub stars: Vec<TrueStar>, pub noise_free: Image }
pub fn render(f: &Field) -> Result<Rendered, String>;                 // image normalised to [0,1] by a documented full scale (field.full_scale)
pub fn render_stars(w: usize, h: usize, stars: &[TrueStar], p: Profile) -> Image;  // noise-free, pixel-integrated (erf for Gaussian; 4x4 supersample for Moffat core, analytic wings)
pub fn add_noise(img: &mut Image, gain: f32, read: f32, full_scale: f32, rng: &mut Rng);
pub struct Shift { pub dx: f64, pub dy: f64, pub rot_deg: f64, pub scale: f64 }
pub fn dithered_sequence(base: &Field, n: usize, max_shift: f32, rot: bool, seed: u64) -> (Vec<Image>, Vec<Shift>);   // each frame independently noised; Shift maps frame -> frame 0 (truth for registration)
pub fn with_defects(img: &Image, hot: usize, cold: usize, hot_rows: &[usize], seed: u64) -> (Image, Vec<(usize, usize)>);
pub struct Comet { pub path: ((f32, f32), (f32, f32)), pub coma_fwhm: f32, pub tail_len: f32, pub tail_angle: f32, pub peak: f32 }
pub fn comet_sequence(base: &Field, c: &Comet, n: usize, t0_jd: f64, dt_s: f64) -> (Vec<Image>, Vec<(f32, f32)>, Vec<f64>); // images, true nucleus per frame, times; sets DATE-OBS keywords
pub fn with_trail(img: &Image, p0: (f32, f32), p1: (f32, f32), width: f32, peak: f32) -> Image;
pub fn hdr_pair(scene_peak: f32, ratio: f32, base: &Field) -> (Image /*short*/, Image /*long, clipped at 1.0*/, Image /*truth, linear*/);
pub fn bayer_mosaic(rgb: &Image, pattern: &str) -> Image;           // sets cfa
pub fn blackbody_pair(w: usize, h: usize, temp_k: &[f32], l1_nm: f32, l2_nm: f32) -> (Image, Image);  // energy per wavelength, equalised
pub fn defocused_pair(aperture_mm: f32, obstruction_mm: f32, focal_mm: f32, defocus_mm: f32, lambda_nm: f32, zernike_nm: &[(usize, f32)], npix: usize) -> (Image, Image); // for P21b truth tests
```
Rules and constants:
- PRNG: SplitMix64 for seeding and xoshiro256** core (public-domain algorithms by Vigna); Box-Muller normal. No dependency.
- Star flux distribution: magnitudes drawn with a power-law luminosity function (slope 0.4 per mag, design choice) so brighter stars are rarer; positions uniform with a minimum separation option (default none; `min_sep` field optional) so isolated-star tests are possible.
- PSF integration over pixels: Gaussian by erf difference per axis; Moffat by 5x5 supersampling inside 2 FWHM, analytic point sampling beyond; truncated at 8 FWHM (Moffat wings) or 5 sigma (Gaussian). Normalisation: integral over the plane equals `flux` (test below).
- Noise: signal electrons Poisson (normal approx when above 30), plus read noise Gaussian, divided by gain; background `sky` in electrons.
- `full_scale` (default 65535) so `image = counts / full_scale`.
- Colour: `colour` multiplies flux per channel per star (stars get random B-V in the future; keep constant now).
- All outputs include FITS-like keywords `EXPTIME`, `GAIN`, `DATE-OBS` (comet and dither sequences) so photometry, comet and calibration code can read them.
- Speed: 4096x4096, 3000 stars < 1.0 s (rayon over tiles; only touch a star's footprint).
- Documentation: each function states what the truth is. A `synth::selftest()` is not needed; unit tests below are the self-check.

## 4b. Design: P21b optics (sketch, API frozen at its start)
```rust
// src/wavefront.rs
pub struct Optics { pub aperture_mm: f64, pub obstruction_mm: f64, pub focal_mm: f64, pub lambda_nm: f64, pub pixel_um: f64, pub defocus_mm: f64 }
pub struct Wavefront { pub w: usize, pub map_nm: Vec<f32>, pub mask: Vec<bool> }
pub struct Report { pub rms_nm: f64, pub rms_waves: f64, pub strehl: f64, pub strehl_diameter_arcsec: f64, pub corrugation_resolution: f64, pub zernike: Vec<(u32 /*Noll j*/, i32 /*n*/, i32 /*m*/, f64 /*nm rms*/, f64 /*FVE*/)> }
pub fn estimate(intra: &Image, extra: &Image, o: &Optics) -> Result<(Wavefront, Report), String>;
pub fn psf_from_wavefront(w: &Wavefront, o: &Optics, oversample: usize) -> Image;  // |FFT(pupil*exp(i k W))|^2
pub fn encircled_energy(psf: &Image, radii_px: &[f32]) -> Vec<f32>;
pub fn mtf(psf: &Image) -> Vec<f32>;
// src/filtergen.rs
pub struct Axis { pub p0: (f32 /*px*/, f64 /*value*/), pub p1: (f32, f64), pub log: bool }
pub struct Extract { pub colour: [u8; 3], pub tolerance: f32, pub region: Option<(usize, usize, usize, usize)> }
pub fn extract_curve(graph: &Image, ax: &Axis, ay: &Axis, e: &Extract) -> Result<Vec<(f64, f64)>, String>; // (nm, 0..1)
pub fn resample_1nm(points: &[(f64, f64)]) -> Vec<(f64, f64)>;
pub fn combine(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)>;  // product
```
Algorithm outline (doc + papers): Roddier: I1 intra, I2 = 180-degree rotated extra, `s = (I1 - I2)/(I1 + I2)` inside the pupil (the images are reimaged on the pupil via the defocus geometry: pupil coordinate scale from `f, d`); solve `nabla^2 W = (f(f-d)/d) * s` with boundary term on the pupil edge by iterative Fourier (Gerchberg-type) per Roddier 1991: iterate (1) FFT-based Poisson solve with Neumann boundary extrapolated, (2) clip estimate outside pupil, (3) enforce edge condition; 20-50 iterations (design choice; convergence criterion on RMS change < 1e-3). Zernike fit by least squares on the pupil (annular for obstruction) using Noll ordering; piston, tilt (Z1-Z3) and defocus (Z4) removed from the report because the doc reports Z5-Z22. Strehl from RMS: Marechal approximation `exp(-(2 pi sigma/lambda)^2)` shown next to the PSF-peak Strehl. FFT: hand-written radix-2 plus Bluestein not needed; require power-of-two pupil grids (64..256), ponytail comment.
FilterGenerator: axes are affine (or log-affine) maps; extraction per doc section 1.2 (colour distance, vertical runs, nearest run, centroid, grid suppression: rows with candidates spanning > 90% of width counted only if >= 3 such rows; columns likewise), then median-smooth and resample linearly to 1 nm.
Performance: Roddier at 128x128 pupil < 1 s; extraction of a 1600x900 graph < 100 ms.

## 4c. Design: P21c `catalogstars` (after P10/P11)
```rust
pub struct StarGen { pub wcs: Wcs /* P10 */, pub width: usize, pub height: usize, pub profile: synth::Profile, pub mag_max: f32, pub mag_sat: f32 /*default mag_max-9*/, pub mag_bg: f32 /*default mag_max+1*/, pub noise: bool }
pub fn render(g: &StarGen, stars: &[catalog::Star]) -> Result<(Image, Vec<synth::TrueStar>), String>; // RECONCILE row 12: CatalogStar -> catalog::Star
```
Magnitude mapping (doc concept; exact formula is [oracle-free, design choice]): flux scales as `10^(-0.4 (m - mag_sat))` normalised so a star at `mag_sat` has peak 1.0 and the sky (when requested) equals the flux of `mag_bg` per pixel; clip at 1. The image must read back, through P10 plate solving and the photometry of P18, to the catalogue positions within 0.1 px and magnitudes within 0.1 mag (the doc's stated use: test solvers and photometry). Reuse `synth::render_stars`.

## 4d. Design: P21d planning (after P10/P11)
```rust
pub struct Train { pub focal_mm: f64, pub pixel_um: f64, pub sensor_px: (usize, usize), pub guide: Option<GuideSensor> }
pub fn scale_arcsec_px(t: &Train) -> f64;   // 206.265 * p / f  (doc)
pub struct Plan { pub centre: (f64, f64), pub pa_deg: f64, pub overlap: f64, pub nx: usize, pub ny: usize, pub parallel: bool }
pub struct Tile { pub centre_ra: f64, pub centre_dec: f64, pub pa_deg: f64, pub corners: [(f64, f64); 4] }
// mosaic_plan::plan(t: &Train, p: &Plan) -> Result<Vec<Tile>, String>: turns Train into a field of view and calls P14's `mosaic::plan_tiles(center, pa_deg, fov_deg, overlap, left, right, up, down) -> Vec<(f64, f64, f64)>` (P14 owns the geometry; RECONCILE row 43), then builds each Tile's corners from a per-tile `Wcs::from_center`. No own `plan_tiles` here.
pub fn plan(t: &Train, p: &Plan) -> Result<Vec<Tile>, String>;
pub fn guide_stars_in(tile: &Tile, g: &GuideSensor, cone: &mut astrometry::ConeFn, mag_limit: f32) -> Vec<catalog::Star>; // RECONCILE row 12: ConeFn replaces the undefined Catalog trait
// src/skychart.rs
pub struct Chart { pub centre: (f64, f64), pub fov_deg: f64, pub projection: Projection, pub mag_limit: f32, pub layers: Layers, pub paper_mm: (f64, f64), pub dark: bool }
pub fn render_svg(c: &Chart, data: &ChartData) -> Result<String, String>;
```
Chart drawing and data are reused from P13 (RECONCILE row 44): SVG via `annotate::to_svg`; constellation lines/borders via `skydata::{constellation_lines, constellation_borders}`; the constellation-figure decision is shared with P13 (§6 #18). Chart data (P11-owned catalogues plus): constellation boundaries: IAU/Delporte (public domain, via VizieR VI/49 Davenhall and Leggett 2012 CDS, check the CDS terms); stick figures: author a small table from public naming conventions or use HYG-based lines (HYG is CC BY-SA 4.0: licence-check and attribute) — decision in section 10; Milky Way outline: Schaaf/Milky Way outline public datasets; check each licence when fetching. Mosaic corner formula: gnomonic projection `xi = cos(dec) sin(dra) / D`, `eta = (cos(dec0) sin(dec) - sin(dec0) cos(dec) cos(dra)) / D` with `D = sin(dec0) sin(dec) + cos(dec0) cos(dec) cos(dra)` (standard, Calabretta and Greisen 2002 FITS WCS paper II).

## 5. Oracle plan
- **P21a**: no oracle needed (it generates truth). One consistency rung with PixInsight: render a Gaussian field and run PixInsight StarDetector/ImageAnalysis headless to confirm detection counts and positions agree with truth (cross-validates our generator against an independent reader; target: > 95% of stars with SNR > 10 detected, centroid error < 0.15 px).
- **P21b**: **no oracle possible** (interactive script). Substitute: forward model truth. `defocused_pair` builds intra/extra images from a known Zernike wavefront (physical optics: FFT of aperture with phase and defocus), then `estimate` must recover Zernike amplitudes: for a pure Z11 (primary spherical) of 50 nm RMS error < 10% and Strehl error < 0.03; for no aberration RMS < 8 nm. Paper's reference values: the doc's example (Takahashi FSQ-106EDX: RMS 23.3 nm gives Strehl 0.925) used as Marechal check (exp(-(2 pi 23.3/lambda)^2) with the doc's wavelength; lambda must be read from the doc example parameters).
- **P21c**: truth by construction; round trip with P10 solver.
- **P21d**: analytic: tile footprints at the equator vs small-angle formula; near the pole vs gnomonic expectations; overlap measured by projecting corners back (target: actual overlap within 0.5% of requested). Chart SVG validated by an XML parser (`roxmltree` already a dependency) and by element counts (stars drawn <= requested limit).

## 6. Tests
P21a (src/synth.rs unit tests; these are the shared foundation):
- `rng_deterministic_and_seed_sensitive`; `rng_normal_mean_var`.
- `gaussian_integral_equals_flux` (sum of pixels = flux within 1e-4 for a star away from edges); `moffat_integral_within_0.5pct_with_truncation`.
- `centroid_matches_truth` (moment centroid of an isolated noise-free star within 0.02 px for sub-pixel positions).
- `noise_matches_model` (flat sky 1000 e-, read 5, gain 1: variance 1005 within 5% over 1e5 px).
- `sequence_truth_roundtrip`: apply `Shift` truth with `stack::warp`, residual to frame 0 < 0.05 px centroid.
- `comet_sequence_has_dateobs_and_truth_track`; `hdr_pair_long_clips_at_one_and_short_does_not`; `bayer_mosaic_roundtrips_through_debayer_within_noise`; `defects_listed_match_image`; `same_seed_same_pixels`; `1x1_and_zero_size_return_Err_or_empty`.
- perf: `render_4k_3000_stars_under_1s` (`#[ignore]`).
P21b: `zernike_orthonormal_on_annulus` (inner products < 1e-3), `recover_known_wavefront_z11`, `no_aberration_gives_flat`, `strehl_marechal_consistency`, `axis_calibration_linear_and_log`, `extract_curve_follows_steep_edge`, `grid_lines_suppressed`, `resample_1nm_endpoints`.
P21c: `render_positions_match_wcs_roundtrip`, `magnitude_mapping_monotone`, `saturation_clips`.
P21d: `scale_formula_matches_doc` (5.0 um, 400 mm gives 2.578 arcsec/px), `tiles_overlap_as_requested`, `tile_count_nx_ny`, `parallel_option_keeps_pa_at_low_dec`, `svg_wellformed_and_contains_n_stars`.
Oracle: `tests/oracle_synth.rs` (the one cross-check above, `#[ignore]`).
Realdata: `realdata_synth_vs_m101`: measure FWHM, sky and noise of an M101 L frame (`$DARKFIELD_DATA/M101`, read-only), generate a field with the measured parameters, and assert star count and background noise statistics agree with the real frame within 20% (shows the generator is realistic enough for algorithm tests). `realdata_wavefront`: none (no defocused frames available; ask the user if they have them).

## 7. Part A: engine deliverables
P21a: `src/synth.rs`, unit tests, `tests/oracle_synth.rs`, `research/oracle/synth.md` (usage cookbook for other packages: copy-paste snippets for registration, comet, HDR, photometry tests). `pub mod synth;` in `src/lib.rs`. P21b: `src/wavefront.rs`, `src/filtergen.rs`, `research/oracle/optics.md`. P21c: `src/catalogstars.rs`. P21d: `src/mosaic_plan.rs`, `src/skychart.rs`, `research/oracle/planning.md` (data licences). No new dependencies in any.

## 8. Part B: GUI, SPEC, ROADMAP
- P21a: no card; a hidden developer item "Create test image" (Help menu, behind `--dev` or Shift-click) opens a small dialog (size, stars, noise) producing an image, to make click-throughs possible without real data. SPEC: "Synthetic test images (developer)".
- Planning drawer (shared by P21b/c/d, reachable from the app menu, not the six-step rail): tabs **Optics**, **Filters**, **Mosaic**, **Chart**.
  - Optics card: two image pickers (intra, extra), telescope fields, primary "Estimate wavefront", results panel (RMS, Strehl, Zernike table), plots of wavefront map, PSF, EE, MTF. Hint: "Needs combined defocused frames of at least 100 s."
  - Filters card: load graph image, click two points per axis, click curve colour, primary "Extract curve", "Save curve" (CSV, and into the P12 filter list when available).
  - Mosaic card: reference solved image + train fields, tiles Nx x Ny, overlap, PA; primary "Plan tiles"; outputs a table of tile centres (copy to clipboard/CSV) and drawn outlines on the canvas.
  - Chart card: centre (from image WCS or typed), field, mag limit, paper; primary "Make chart" writes SVG.
  - All hide nothing based on linear/stretched state except Optics (needs linear frames; hint).
- SPEC.md: "Optics analysis", "Mosaic planning", "Sky charts" sections after Astrometry. ROADMAP: #31, #38, #39.
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] P21a: all unit tests pass; other packages can import `darkfield::synth` (verify by compiling a trivial use from `tests/`); 4k render under 1 s; deterministic by seed; cookbook written.
- [ ] P21a oracle cross-check meets the 95% / 0.15 px targets (or documented difference).
- [ ] P21b: recovers Z11 within 10% and flat case < 8 nm RMS; digitiser extracts the synthetic graph curve to < 1 nm and < 0.01 transmission error.
- [ ] P21c: round trip through P10 and P18 within 0.1 px and 0.1 mag.
- [ ] P21d: overlap within 0.5%, SVG well-formed, licences of every shipped data file recorded.
- [ ] Windows check warning-free; no new dependencies; no panics on empty/NaN/1x1.
- [ ] GUI click-through of the planning drawer on the M101 solved frame (after P10) or on synthetic data.

## 10. Risks and open questions
- **Schedule decision for the user (flagged for the summary): move P21a to wave 1.** Without it, P05-P10 and wave 6 packages each re-invent fake data; with it, each package's tests cite one module.
- **Decision (shared with P13, RECONCILE §6 #18; P21d reuses P13's `skydata` rather than its own data):** constellation figures and Milky Way outline data: Stellarium's are GPL (forbidden by RULES.md for reuse). Options: author our own simple stick-figure table from public star-name/HIP lists (a day of work), or use HYG (CC BY-SA, needs attribution and share-alike of derived data, not of code). Recommended: own table; defer constellation lines to a later pass if skipped.
- P21b/c/d have value only for a narrow audience; P21b is the cheapest and most self-contained, P21d needs P13's drawing helpers; if effort is tight, ship P21a and P21b only and drop P21d's chart (keep MosaicPlanner).
- WavefrontEstimator numerics (Fourier iterations with edge conditions) are subtle: convergence and boundary handling may take two attempts; forward-model truth tests are the guard.
- No defocused real frames exist in the user's data; real-world validation of P21b requires the user to shoot a pair.
- P21c exactness of magnitude mapping is a design choice (doc gives concept, not formula).
