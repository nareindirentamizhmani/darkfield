# P12 — Spectrophotometric and photometric colour calibration (SPCC, PCC, AssistedColorCalibration)

> ROADMAP items: #22, #33 · Wave: 4 · Effort: L (split A1: PSF photometry + SPCC maths + curve DB; A2: catalogue glue + PCC + narrowband; one agent, A1 first) · Depends on: P10 (WCS, solve), P11 (Gaia cone search + XP spectra); **final API in §4 "API from P10/P11"** (`astrometry::{Wcs, wcs_of, solve, ConeFn}`, `crate::catalog::{Store, Star, propagate}`; RECONCILE rows 1, 10 [R-b]) · Parallel-safe with: P13, P14 (Part A new files only); P15 reuses `psf.rs` from this package

## 1. Goal and user value
The user gets colour that is calibrated against real star spectra rather than against a box they drew. The image is plate-solved (P10). Matched Gaia DR3 stars give "what colour should this star have through *your* filters". The tool fits that against the measured star colours, sets the white balance for a chosen white reference (an average spiral galaxy by default), and optionally neutralises the background.
- **Workflow step:** Colour, as the first card. It replaces "Balance from stars" as the recommended route when the image is solved.
- **Frequency:** SPCC/PCC appears in 17 of the 30 workflow videos (research/videos.md, table line 23). It is the most-used colour tool after channel combination, and the official channel has 2 SPCC tutorials.
- **AssistedColorCalibration (#33):** the manual fallback. It lets you tune R/G/B factors while previewing a rough finished render. It is useful when there is no solution or catalogue.

## 2. PixInsight reference (clean-room sources only)

**Docs**
- SPCC: `/Applications/PixInsight/doc/docs/SPCC/SPCC.html`, read in full, with equations rendered from `images/eqn_00NN.svg`.
- AssistedColorCalibration: `/Applications/PixInsight/doc/tools/AssistedColorCalibration/AssistedColorCalibration.html`.
- PCC: no local doc. Sources are the official PCC tutorial summary in `research/official-tutorials-and-releases.md` §3 and the parameter dump.

**SPCC pipeline (doc §4), verbatim order**
1. Detect stars per channel.
2. PSF fit per channel.
3. Three fluxes per star.
4. Gaia DR3/SP search over the solved field.
5. Match.
6. Image ratios.
7. Catalogue ratios.
8. White-reference ratios.
9. Robust fits.
10. Factors.
11. Optional background neutralisation.

**Equations (doc, transcribed from the rendered SVGs)**
- [1] Gaussian PSF: `G = B + A·exp(−(x−x0)²/2σx² − (y−y0)²/2σy²)`.
- [2] Moffat PSF: `M = B + A / (1 + (x−x0)²/2σx² + (y−y0)²/2σy²)^β`.
- [3] Rotated PSF: when |σx−σy| > 0.01 px, fit θ ∈ [0°,180°) and substitute `x′ = x·cosθ + y·sinθ`, `y′ = −x·sinθ + y·cosθ` (relative to the centroid).
- [4] PSF flux: `f_c,j = Σ_{i∈P_c,j} (v_i − B_c,j)` over pixels with `v_i > B_c,j`.
  - P is the elliptical region of the fitted PSF at FWTM (the default).
  - The fitted amplitude A is *not* used, so this is hybrid PSF/aperture photometry.
- [5] Image ratios: `I_RG,j = f_R,j / f_G,j` and `I_BG,j = f_B,j / f_G,j`.
- [6] Catalogue samples: `C_R,j = ∫_{λ0}^{λ1} r(λ)·s_j(λ)·Q(λ) dλ`, and likewise for G and B.
  - s_j is the star's spectrum in **photon** flux units.
  - Q is the QE curve, ideal = 1 by default.
- [7] Catalogue ratios: `C_RG,j = C_R,j / C_G,j` and `C_BG,j = C_B,j / C_G,j`.
- [8] White-reference samples: `W_R = ∫ r(λ)·w(λ)·Q(λ) dλ`, and likewise for G and B.
- [9] White-reference ratios: `W_RG = W_R/W_G` and `W_BG = W_B/W_G`.
- [10] Point sets: `P_RG = {(C_RG,j, I_RG,j)}` and `P_BG = {(C_BG,j, I_BG,j)}`.
  - The catalogue ratio is the explanatory variable.
- [11] Fit lines: `L_RG(x) = a_RG + b_RG·x` and `L_BG(x) = a_BG + b_BG·x`.
  - The slope comes from repeated-median regression (Siegel 1982, *Biometrika* 69:242; Rousseeuw et al. 1993). Its breakdown point is 0.5.
- [12] Raw factors: `k_R = 1/L_RG(W_RG)`, `k_G = 1`, `k_B = 1/L_BG(W_BG)`.
- [13] Normalised factors: `K_c = k_c / max(k_R, k_G, k_B)`. The doc calls this "a unit vector", but the formula is max-normalisation. Multiply each channel by K_c.
- [14] Background statistics: `m_c = median(B_c)` and `σ_c = 1.4826·MAD(B_c)`, where B_c is the background ROI samples.
- [15] Sample range: `b0_c = m_c + t0·σ_c` and `b1_c = m_c + t1·σ_c`.
- [16] Defaults: t0 = −2.8 and t1 = +2.0.
- [17] Background level: `N_c = median(v_i)` for v_i ∈ (b0_c, b1_c) in the ROI. Subtract N_c from channel c.

**Other documented facts**
- **Gaia DR3/SP:** spectra cover 336–1020 nm in 2 nm steps (343 samples). There are 219,165,266 sources.
  - Small set: 34,468,373 stars, 11.1 GiB (doc).
  - A third-party guide says the small set is 4 files, about 5.5 GB (https://stirlingastrophoto.com/posts/multiscale-gradient-correction/). This conflicts with the doc; record both.
- **Integration:** Simpson's 1/3 rule. The doc gives a default step of **0.1 nm**, but the parameter dump says `broadbandIntegrationStepSize = 0.5`. The conflict needs an oracle rung.
  - Curves are interpolated with Akima subsplines (Akima 1970, *J.ACM* 17:589).
  - The integration interval is the overlap of filter, spectrum and QE support.
- **Limit magnitude:** the G limit is found by binary search for a target count (`targetSourceCount = 8000`).
- **Star matching:** a bucket point-region quadtree, with `psfSearchTolerance = 4` px.
- **Position reduction:** ICRS astrometric places with proper motion and parallax from epoch 2016.0. Proper/apparent places add aberration, precession and nutation (Explanatory Supplement ch. 7).
- **Auto PSF:** fits Moffat β ∈ {2.5, 4, 6, 10} and keeps the one with the least absolute deviation (doc §4.1.3). The parameter enum instead lists `Moffat15/Moffat4/Moffat6/Moffat8/MoffatA/Auto`. The conflict needs an oracle rung.
- **Sampling region:** adaptive. It grows from the detected structure until the median stops changing.
- **OSC cameras:** set QE to "Ideal". Prefer drizzle over VNG debayering, because debayering shifts star colours (doc §7.2).
- **Narrowband mode:** each filter is a centre wavelength plus a bandwidth. The defaults are Hα 656.3 nm into R and [O III] 500.7 nm into G and B, each 3 nm wide. White reference = "Photon Flux". For SHO the doc recommends ColorCalibration instead (§8).
- **Lines (§6.1):** [S II] 674.2, [N II] 658.4, Hα 656 (656.3 in the params), [O III] 500.7, Hβ 486.1 nm.
- **Default white reference:** "Average Spiral Galaxy" is the mean of the SWIRE templates for S0, Sa, Sb, Sc, Sd and Sdm (Polletta et al. 2007, *ApJ* 663:81). Others include Elliptical, the individual types, stellar spectral types, and "Photon Flux".
- **CSV curve format (doc §6.3.1), exactly:**
  - Lines are `field,"value"`.
  - Required fields: `type`=`filter`, `name`, `wavelength` (at least 5 ascending nm values, comma-separated) and `transmission` (same count, in [0,1]).
  - Optional fields: `channel` (one of R/G/B/Q), `default` (R/G/B/Q) and `reference`.
- **AssistedColorCalibration (doc):** only the R/G/B coefficients touch the image.
  - The preview applies the white balance first.
  - Then it subtracts the background reference, measured as the per-channel **median** of the reference view and scaled by the same coefficients.
  - Then it applies a histogram transform (shadows, highlights, midtones).
  - Then it multiplies saturation by S. The doc suggests 3–4×.
  - Coefficients ≤ 1 avoid clipping; dividing by the max is allowed.
- **PCC (tutorial):** matches APASS stars and fits image colour against catalogue colour. The white reference comes from spectral templates. It is not for narrowband. Run it after gradient removal, on linear data.

**Parameters (`research/oracle/process-parameters.md`, verbatim; long curve strings cut at 160 chars by the dump)**
```
## SpectrophotometricColorCalibration
applyCalibration = true
narrowbandMode = false
narrowbandOptimizeStars = false
whiteReferenceSpectrum = "200.5,0.0715066,201.5,0.0689827,202.5,0.0720216,203.5,0.0685511,204.5,0.0712370,205.5,0.0680646,206.5,0.0683024,207.4,0.0729174,207.8,0.0702124,208.5,0.0727025
whiteReferenceName = "Average Spiral Galaxy"
redFilterTrCurve = "400,0.088,402,0.084,404,0.08,406,0.076,408,0.072,410,0.068,412,0.065,414,0.061,416,0.058,418,0.055,420,0.052,422,0.049,424,0.046,426,0.044,428,0.041,430,0.039,
redFilterName = "Sony Color Sensor R-UVIRcut"
greenFilterTrCurve = "400,0.089,402,0.086,404,0.082,406,0.079,408,0.075,410,0.071,412,0.066,414,0.062,416,0.058,418,0.053,420,0.049,422,0.045,424,0.042,426,0.041,428,0.042,430,0.043
greenFilterName = "Sony Color Sensor G-UVIRcut"
blueFilterTrCurve = "400,0.438,402,0.469,404,0.496,406,0.519,408,0.539,410,0.557,412,0.572,414,0.586,416,0.599,418,0.614,420,0.631,422,0.637,424,0.647,426,0.658,428,0.67,430,0.682,
blueFilterName = "Sony Color Sensor B-UVIRcut"
redFilterWavelength = 656.2999877929688
redFilterBandwidth = 3
greenFilterWavelength = 500.70001220703125
greenFilterBandwidth = 3
blueFilterWavelength = 500.70001220703125
blueFilterBandwidth = 3
deviceQECurve = "1,1,500,1,1000,1,1500,1,2000,1,2500,1"
deviceQECurveName = "Ideal QE curve"
broadbandIntegrationStepSize = 0.5
narrowbandIntegrationSteps = 10
catalogId = "GaiaDR3SP"
limitMagnitude = 12
autoLimitMagnitude = true
targetSourceCount = 8000
psfStructureLayers = 5
saturationThreshold = 0.75
saturationRelative = true
saturationShrinkFactor = 0.10000000149011612
psfNoiseLayers = 1
psfHotPixelFilterRadius = 1
psfNoiseReductionFilterRadius = 0
psfMinStructureSize = 0
psfMinSNR = 40
psfAllowClusteredSources = true
psfType = 6
psfGrowth = 1.25
psfMaxStars = 24576
psfSearchTolerance = 4
psfChannelSearchTolerance = 2
neutralizeBackground = true
backgroundReferenceViewId = ""
backgroundLow = -2.799999952316284
backgroundHigh = 2
backgroundUseROI = false
backgroundROIX0 = 0
backgroundROIY0 = 0
backgroundROIX1 = 0
backgroundROIY1 = 0
generateGraphs = true
generateStarMaps = false
generateTextFiles = false
outputDirectory = ""
PSFType_Gaussian = 0
PSFType_Moffat15 = 1
PSFType_Moffat4 = 2
PSFType_Moffat6 = 3
PSFType_Moffat8 = 4
PSFType_MoffatA = 5
PSFType_Auto = 6
## PhotometricColorCalibration
applyCalibration = true
whiteReferenceId = "S"
whiteReferenceName = "Average Spiral Galaxy"
whiteReferenceSr_JV = -0.3522999882698059
whiteReferenceJB_JV = 0.2859399914741516
zeroPointSr_JV = -0.12403000146150589
zeroPointJB_JV = -0.42291998863220215
autoCatalog = true
catalogId = "APASS"
limitMagnitude = 12
autoLimitMagnitude = true
targetSourceCount = 8000
serverURL = "https://vizier.cds.unistra.fr/"
psfStructureLayers = 5
saturationThreshold = 0.75
saturationRelative = true
saturationShrinkFactor = 0.10000000149011612
psfNoiseLayers = 1
psfHotPixelFilterRadius = 1
psfNoiseReductionFilterRadius = 0
psfMinStructureSize = 0
psfMinSNR = 40
psfAllowClusteredSources = true
psfType = 6
psfGrowth = 1.25
psfMaxStars = 24576
psfSearchTolerance = 4
psfChannelSearchTolerance = 2
neutralizeBackground = true
backgroundReferenceViewId = ""
backgroundLow = -2.799999952316284
backgroundHigh = 2
backgroundUseROI = false
backgroundROIX0 = 0
backgroundROIY0 = 0
backgroundROIX1 = 0
backgroundROIY1 = 0
generateGraphs = true
generateStarMaps = false
generateTextFiles = false
outputDirectory = ""
PSFType_Gaussian = 0
PSFType_Moffat15 = 1
PSFType_Moffat4 = 2
PSFType_Moffat6 = 3
PSFType_Moffat8 = 4
PSFType_MoffatA = 5
PSFType_Auto = 6
## AssistedColorCalibration
redCorrectionFactor = 1
GreenCorrectionFactor = 1
BlueCorrectionFactor = 1
backgroundRef = ""
HistogramShadows = 0
HistogramHighlights = 1
HistogramMidtones = 0.5
SaturationBoost = 1
```

**Unknowns (each becomes an oracle rung in §5)**
- U1. The intercept rule of the repeated-median fit. Candidates are `med_i(y_i − b·x_i)` or Siegel's double-median intercept.
- U2. The effective integration step: 0.1 nm (doc) or 0.5 nm (params). Also the narrowband filter shape: boxcar or Gaussian. "10 steps" over the bandwidth hints at a boxcar.
- U3. The auto-PSF β set.
- U4. Whether background neutralisation runs **after** the white balance in the same units, and what happens to negative values. Options are clamp, a pedestal, or "rescale as needed" like BackgroundNeutralization.
- U5. Whether `backgroundUseROI = false` means "whole image".
- U6. The saturation rejection rule (threshold 0.75 relative to what), and the shrink factor 0.1.
- U7. PCC's fit space. Candidates are colour index vs `−2.5·log10` of the image ratio, or linear ratios. Also how the `Sr_JV` / `JB_JV` white-reference indices and zero points enter.
- U8. Photon-flux conversion of the white-reference CSV. PixInsight stores it pre-converted; we can't read their file (rules), so we rebuild it.

## 3. Scope
**In**
1. `psf.rs`: elliptical Gaussian and Moffat Levenberg–Marquardt fits, with optional rotation, the adaptive sampling box and auto-β. Also FWTM-ellipse flux per channel, eq. [4].
2. `curves.rs`: sampled curves with Akima interpolation and a Simpson integrator.
   - A curve DB loaded from the doc's CSV format, single file or directory.
   - Bundled curves, licence permitting (§4 Data).
   - Narrowband boxcar filters.
   - White references.
3. `spcc.rs`: matching, eqs. [5]–[13], and SPCC background neutralisation [14]–[17].
   - Narrowband mode.
   - Fit diagnostics: points, lines and the white point, for the GUI graph.
4. PCC mode against **Gaia DR3 synthetic photometry** (GSPC: Johnson B, V, SDSS r).
   - This replaces APASS, which has no clean licence (§4).
   - U7 decides the fit space. Until the oracle resolves it, PCC ships as "SPCC with a Johnson B/V + Sloan r filter trio". This is a design choice.
5. `assisted_color(img, factors)`, plus a preview renderer for the AssistedColorCalibration card: white balance → minus scaled background median → `process::Stretch` → `color::saturation`.
6. Writing the factors and fit stats into keywords (`SPCC_KR`, `SPCC_KG`, `SPCC_KB`, `SPCC_N`), so P15/P18 can see the image is colour-calibrated.

**Out / deferred**
- Topocentric and apparent-place reduction. ICRS astrometric with proper motion and parallax is enough for matching at 4 px tolerance.
- Star maps and text-file outputs, until asked for.
- SpectrophotometricFluxCalibration goes to P18 (it reuses `curves.rs`, `psf.rs` and the spectra fetch).
- Spline-solution distortion, which P10 owns.

## 4. Design

**API from P10/P11 (final; RECONCILE.md rows 1 and 10, [R-b])**
- Module path is `crate::catalog` (not `astrometry::catalog`); the star type is `catalog::Star` (not `CatStar`). The `Wcs` and `solve` signatures are P10 §4.1 exactly: `Wcs::center(&self, w, h) -> Option<(f64, f64)>`; `solve(img, &Hints, &SolveParams, Option<&blind::Index>, &mut ConeFn, progress) -> Result<(Wcs, Report), String>`; `wcs_of(img) -> Option<Wcs>`. `Hints`/`SolveHints` is replaced by P10's `Hints`.
- P12 calls the `Store` methods directly, passing the consent argument and a `&Progress`: `Store::cone(ra, dec, radius_deg, g_max, consent, progress)`, `Store::xp_spectra(&[u64], consent, progress) -> Vec<Option<Vec<f32>>>` (batched), `Store::synth_phot(&[u64], consent, progress) -> Vec<Option<[f32; 8]>>` (GSPC bands [U,B,V,R,I,g,r,i]; **PCC uses indices B = 1, V = 2, r = 6**), `catalog::propagate`. Tests use a `Store` filled with synthetic tiles ([R-e]).
- The solve flow is GUI-side: when the image has no WCS the GUI calls `astrometry::solve` (cone closure built from `store.cone(…)`), then calls `calibrate`/`pcc` with the resulting `Wcs`.
- (a) Ownership: P11 owns fetching and caching; P12 never does network I/O. (b) The WCS travels as FITS keywords; P10 Part B rewires geometry ops (`wcs_of → cropped/transformed → set_wcs`); P12 only reads it. (c) Batching: `xp_spectra(&[u64])`.

**Modules and public API (frozen at the start of Part A)**
```rust
// src/psf.rs  (P18 will reuse; GUI-free)
pub enum PsfKind { Gaussian, Moffat(f32 /*beta*/), Auto }
pub struct PsfFit { pub x0: f64, pub y0: f64, pub b: f64, pub a: f64, pub sx: f64, pub sy: f64, pub theta: f64, pub beta: Option<f64>, pub mad: f64 }
pub fn fit(plane: &[f32], w: usize, h: usize, x: f32, y: f32, kind: PsfKind) -> Option<PsfFit>;
pub fn flux_fwtm(plane: &[f32], w: usize, h: usize, f: &PsfFit, growth: f32) -> Option<f64>; // eq. [4]
// src/curves.rs
pub struct Curve { pub name: String, pub channel: Option<char>, pub reference: String, pub wl: Vec<f64>, pub v: Vec<f64> }
impl Curve { pub fn eval(&self, nm: f64) -> f64; /* Akima; 0 outside support */ pub fn boxcar(centre: f64, width: f64) -> Curve; pub fn ideal_qe() -> Curve; }
pub fn parse_csv(text: &str) -> Result<Curve, String>;           // doc §6.3.1 format, validates ≥5 ascending, [0,1]
pub fn load_dir(dir: &std::path::Path) -> Result<Vec<Curve>, String>;
pub fn builtin() -> Vec<Curve>;                                  // only licence-cleared curves (see Data)
pub fn integrate(f: &dyn Fn(f64) -> f64, lo: f64, hi: f64, step: f64) -> f64; // Simpson 1/3
pub fn white_references() -> Vec<Curve>;                          // photon-flux units
// src/spcc.rs
pub struct Filters { pub r: Curve, pub g: Curve, pub b: Curve, pub qe: Curve }
pub struct Params { pub filters: Filters, pub white: Curve, pub step_nm: f64, pub g_limit: Option<f32>, pub target_count: usize,
                    pub psf: PsfKind, pub sat_threshold: f32, pub min_snr: f32, pub tolerance_px: f32,
                    pub background: Option<BgParams>, pub max_stars: usize }
pub struct BgParams { pub roi: Option<edit::Rect>, pub t0: f32, pub t1: f32 }
pub struct Fit { pub a: f64, pub b: f64, pub points: Vec<(f64, f64)>, pub sigma_slope: f64 }
pub struct Report { pub factors: [f32; 3], pub rg: Fit, pub bg: Fit, pub white: (f64, f64), pub matched: usize, pub background: Option<[f32; 3]> }
pub fn catalog_ratios(spectrum_wm2nm: &[f32], f: &Filters, step: f64) -> Option<(f64, f64)>;      // eq. [6]-[7]
pub fn white_ratios(w: &Curve, f: &Filters, step: f64) -> (f64, f64);                            // eq. [8]-[9]
pub fn repeated_median(points: &[(f64, f64)]) -> Option<(f64, f64)>;                              // (a, b)
pub fn factors(rg: (f64, f64), bg: (f64, f64), white: (f64, f64)) -> Result<[f64; 3], String>;   // eq. [12]-[13]
pub fn neutralize_background(img: &mut Image, p: &BgParams) -> Result<[f32; 3], String>;          // eq. [14]-[17]
pub fn calibrate(img: &Image, wcs: &astrometry::Wcs, p: &Params, store: &mut catalog::Store,
                 consent: &mut dyn catalog::Consent, progress: &progress::Progress) -> Result<(Image, Report), String>;
pub fn pcc(img: &Image, wcs: &astrometry::Wcs, p: &Params, store: &mut catalog::Store,
           consent: &mut dyn catalog::Consent, progress: &progress::Progress) -> Result<(Image, Report), String>;
pub fn assisted(img: &Image, k: [f32; 3]) -> Result<Image, String>;
pub fn assisted_preview(img: &Image, k: [f32; 3], bg: edit::Rect, st: process::Stretch, sat: f32) -> Result<Image, String>;
```

**Algorithm**
1. **Preconditions.** Require RGB, linear data and a WCS, else Err with a hint such as "Solve the image first". Warn when the image has a CFA tag or a VNG debayer (doc §7.2).
2. **Detection.** Use `stack::detect_stars` on each channel separately (doc), up to `max_stars` = 24576 per doc default, in brightest-first order.
   - Reject saturation: any pixel in the 5×5 core ≥ `sat_threshold × max(channel)` (`saturationRelative = true`). U6 is a design guess until the oracle resolves it.
   - Merge channels: a star must appear in all three within `psfChannelSearchTolerance = 2` px.
3. **PSF fit.**
   - Use LM on a square box. Start with half-size `ceil(3·fwhm)` from the detection, then grow it by 2 px until the box median changes by < 1 % (doc "median stabilisation"; 1 % is a design choice).
   - Fit rotation only when |σx−σy| > 0.01 px (doc).
   - Auto mode uses β ∈ {2.5, 4, 6, 10} (doc), pending U3.
   - Reject when SNR < `psfMinSNR = 40`. SNR = flux / sqrt(npix·σ_bg²); the formula is a design choice.
4. **Flux.** Sum `v − B` for pixels inside the ellipse where the fitted profile is ≥ A/10 (FWTM). The ellipse semi-axes are scaled by `psfGrowth = 1.25`; how growth applies is [oracle].
5. **Catalogue.**
   - Cone search at the WCS centre with radius `radius_deg`.
   - Auto G limit: binary search over G ∈ [8, 18] until the count is ≥ `target_count` = 8000, or the limit is 18. This follows the doc's rule.
   - Propagate positions to DATE-OBS (or 2016.0 if missing), project with `sky_to_pix`, and drop any outside the image or with `None`.
6. **Match.**
   - Use a uniform-grid spatial hash. The doc uses a quadtree; the result is identical, so this is a ponytail simplification.
   - Take the nearest detected star within `tolerance_px = 4`. Ambiguous pairs, where a second catalogue star is within the tolerance, are dropped (design choice).
7. **Catalogue ratios.**
   - Convert the spectrum to photon flux: `s_phot(λ) = s(λ)·λ/(h·c)`. The constant cancels in the ratios.
   - Integrate eq. [6] with Simpson's rule at `step_nm`. The default is 0.5 per params; switch to 0.1 if U2 says so.
   - The interval is the overlap of the curve supports and [336, 1020].
8. **White ratios.** Integrate eq. [8] and [9] with the same integrator.
9. **Fit.**
   - Slope: `b = med_i med_{j≠i} (y_j−y_i)/(x_j−x_i)`, skipping pairs with |x_j−x_i| < 1e-9.
   - Intercept: `a = med_i(y_i − b·x_i)`. This is a design choice until U1 resolves.
   - O(n²) cost: `// ponytail: O(n²) repeated median, n ≤ 3000 after subsampling brightest; use Matoušek/Stein randomized O(n log n) if needed`.
   - `sigma_slope` is the MAD of the per-i slopes × 1.4826 / √n. It is reported in the graph; the doc uses slope dispersion as its uncertainty measure.
   - Need ≥ 10 matches, else Err.
10. **Factors.** Apply eq. [12] and [13]. Err if `L(W) ≤ 0`. Multiply the channels.
11. **Background.** If enabled, apply eq. [14]–[17] on the ROI, or the whole image if `roi = None` (U5). Subtract N_c.
    - Negative values: clamp to 0, which is the BackgroundNeutralization "truncate" behaviour. This is a design choice; U4 decides.
12. **Narrowband.** Each filter is `Curve::boxcar(centre, width)`. Integrate with `narrowbandIntegrationSteps = 10` uniform samples across the band, using a Simpson step of width/10. The white reference is "Photon Flux".
    - Data caveat: the Gaia sampled spectra are 2 nm, so a 3 nm band spans about 2 samples. Accuracy is limited by the data (doc says the same: SPCC works but SHO is better with ColorCalibration).
13. **PCC.** Same as SPCC, but the catalogue "spectrum" is replaced by GSPC B/V/r magnitudes.
    - Fluxes: `F_x ∝ 10^(−0.4·m_x)` mapped to R←r, G←V, B←B.
    - White reference: Johnson/Sloan synthetic magnitudes of the white template, computed with the same `curves.rs` integration.
    - This is an DarkField design choice for a licence-clean PCC. U7 decides whether PixInsight's PCC can be matched bit-for-bit.

**Constants**
| Constant | Value | Label |
|---|---|---|
| t0, t1 | −2.8, +2.0 | doc |
| MAD scale | 1.4826 | doc |
| Spectrum grid | 336–1020 nm, 2 nm | doc |
| Step | 0.5 nm | params, pending U2 |
| Tolerance | 4 px | params |
| psfGrowth | 1.25 | params |
| Saturation threshold | 0.75 | params |
| min SNR | 40 | params |
| Target count | 8000 | params |
| FWTM region | — | doc |
| Rotation threshold | 0.01 px | doc |
| Auto-β set | {2.5, 4, 6, 10} | doc, pending U3 |
| Box-growth stop | 1 % | design |
| Ambiguity drop | — | design |
| Fit intercept | — | design |
| Negative clamp | — | design |

**Data dependencies (licences need user decisions; see §10)**
| Data | Source | Size | Licence | Use |
|---|---|---|---|---|
| Gaia DR3 XP sampled spectra (34.5 M sources with pre-sampled 336–1020/2 nm in the ESA archive table `gaiadr3.xp_sampled_mean_spectrum`) | ESA Gaia archive / P11 cache | ≈115 GB compressed CSV for the whole table (ESA Datalabs slide); per-field cone ≈ 1–10 MB | **CC BY-NC 3.0 IGO** (https://www.cosmos.esa.int/web/gaia-users/license); commercial use needs ESA terms | SPCC broadband + narrowband |
| GAVO resampled XP (400–800 nm, 10 nm bins, >200 M sources; TAP `gdr3spec.spectra`) | https://blog.g-vo.org/gaia-dr3-xp-spectra-all-sampled.html | per cone, small | Gaia licence applies | **broadband fallback only**; 10 nm bins are unusable for 3 nm narrowband |
| GSPC synthetic photometry (`gaiadr3.synthetic_photometry_gspc`, 218,936,915 rows, Johnson B/V confirmed, SDSS r unverified, G<17.65) | ESA archive | per cone small | CC BY-NC 3.0 IGO | PCC mode |
| Camera curves: Jiang, Liu, Gu, Süsstrunk 2013 camspec DB (28 cameras **incl. Canon 40D**, 400–720 nm / 10 nm) | https://www.gujinwei.org/research/camspec/db.html | ~50 kB text | **CC BY-NC-SA 4.0** | Rosette (40D OSC) |
| ZWO LRGB curves | ZWO publishes images only (https://www.zwoastro.com/product/lrgb-filters/) | — | none | user CSV import; built-in fallback = ideal boxcars B 400–500, G 500–600, R 600–700 nm (design choice, labelled "approximate") |
| Johnson/Sloan passbands | SVO Filter Profile Service (https://svo2.cab.inta-csic.es/theory/fps/; acknowledgement requested) | KB | free with acknowledgement | PCC + white-ref magnitudes |
| White reference: SWIRE templates S0…Sdm (Polletta et al. 2007) | URL from the SPCC doc ref [10] "Mari Polletta's web site: SWIRE Template Library" (exact URL unverified; resolve during Part A) | KB | public research data, terms unstated → verify | rebuild "Average Spiral Galaxy" = mean of 6 templates in photon units, normalised at 550 nm (design) |

- **Forbidden inputs:** `/Applications/PixInsight/library/filters.xspd` and `white-references.xspd` are installed data files, not documentation, so they are not spec inputs. Do not read or copy them.
- **Where data lives:** bundled curves go in `assets/curves/*.csv` (doc CSV format) with a `reference` field each. Spectra are cached by P11.

**New dependencies:** none. LM, Akima and Simpson are written in-crate (about 300 lines).

**Performance (16 MP RGB, release, M5 Pro)**
| Stage | Budget |
|---|---|
| Detection + PSF (≤ 3000 stars × 3 channels, rayon) | ≤ 2.5 s |
| Integration (3000 stars × 3 filters × 1368 steps) | ≤ 0.2 s |
| Fit | ≤ 0.1 s |
| Apply + background | ≤ 0.2 s |

- Catalogue I/O is not counted (P11 budget).
- Total ≤ 3 s, so it runs off the UI thread with progress lines.

## 5. Oracle plan
**Rung 0 (gate).**
- SPCC needs the Gaia DR3/SP XPSD files installed in PixInsight. None are present on this machine (`mdfind -name .xpsd` is empty).
- If the user installs the small set (licensed PixInsight download), rungs 3–6 run. Otherwise only rungs 1–2 and 7 run, and SPCC parity is "no oracle" (substitute: §6 synthetic truth).
- Check headless: `SpectrophotometricColorCalibration.executeOn(view)` on an image carrying FITS WCS keywords and no PixInsight spline solution. Does it accept the keywords?

**Rungs 1–7**
1. **BackgroundNeutralization in isolation.** The SPCC background maths can't be isolated in PixInsight, so this rung only checks eq. [14]–[17] against a hand computation on synthetic RGB noise. **No oracle**; the check is algebraic.
2. **AssistedColorCalibration** on a synthetic RGB ramp with factors (0.8, 1, 1.2). Expect a pixel-exact `v·k`, tolerance 1e-6. Also check whether PixInsight clips above 1.
3. **SPCC on a synthetic solved field** (needs rung 0). Inject Gaussian stars at real Gaia positions of a high-latitude field (M101 centre, r = 0.3°), rendered via `Wcs::sky_to_pix` + `synth::render_stars(w, h, &[TrueStar], Profile)` (P21a).
   - Set fluxes per channel = catalogue integrals × known gains (0.7, 1.0, 1.3), with no noise.
   - Expected: PixInsight factors ≈ inverse gains normalised. Our factors must match PixInsight within 0.5 %. This isolates eq. [6]–[13] end to end.
4. **Step size (U2).** Repeat rung 3 with a narrow synthetic filter set (custom CSV with 20 nm-wide boxcars). Compare against our results at steps 0.1 and 0.5 and pick the one that matches.
5. **Intercept (U1).** Repeat rung 3 with 30 % of stars given random colour outliers and a non-zero intercept (gains plus an additive colour term). Compare the two intercept rules.
6. **Background (U4/U5).** Rung 3 field plus a constant colour pedestal (0.01, 0.02, 0.005) and the ROI on or off. Read back N_c and check for negative clipping.
7. **PSF auto-β (U3).** Use the DynamicPSF process (installed) on Moffat stars with β = 2.5/4/6/10 rendered synthetically. Compare the fitted β set and FWTM area against `psf::fit`. Tolerance: σ ≤ 1 %, flux ≤ 0.5 %.

**Tolerances:** factors ≤ 0.5 % (rungs 3–5); background N_c ≤ 1e-5; flux ≤ 0.5 %. Ladder notes go in `research/oracle/spcc.md`.

## 6. Tests
**Unit tests (in-module)**
- `curves::csv_parses_doc_example`: the doc's two example CSV shapes parse. It rejects fewer than 5 points, non-ascending wavelengths and values > 1.
- `curves::simpson_exact_on_cubic`: ∫ x³ on [0,2] = 4 within 1e-12.
- `curves::akima_reproduces_samples_and_no_overshoot`: on a step function, overshoot < 2 %.
- `spcc::repeated_median_breakdown`: y = 0.5 + 2x on 100 points, with 45 % wild outliers, gives b within 1e-6.
- `spcc::white_photon_flux_ratios_flat`: a flat "Photon Flux" white with identical R/G/B boxcars gives ratios (1, 1).
- `spcc::synthetic_truth_factors`: 300 blackbody stars (3000–12000 K) and SWIRE-like white.
  - Image fluxes = integrals × gains (0.7, 1, 1.3) + 1 % noise.
  - Factors = normalised inverse gains within 0.3 %.
  - This is the core invariant and needs no data files.
- `spcc::factors_reject_nonpositive`: Err when L(W) ≤ 0.
- `spcc::background_eq17`: an ROI with known median and outliers outside the sigma band returns exact N_c and handles NaN pixels.
- `spcc::narrowband_hoo_photon_flux`: a flat-spectrum star with boxcars gives factors (1, 1, 1).
- `psf::gaussian_and_moffat_recovery`: rendered stars with noise give σ within 2 %, centroid within 0.02 px, and FWTM flux within 1 % of truth. Rotated stars give θ within 1°.
- `spcc::mono_and_1x1_and_nan_errors`: mono input, a 1×1 image, all-NaN data and a missing WCS each give a clean Err.
- `spcc::assisted_preview_only_wb_applied`: `assisted` changes only the multiply. The preview is not equal to the applied result.

**Oracle test:** `tests/oracle_spcc.rs` (`#[ignore]`) runs rungs 2–7, skipping gated rungs with a message.

**Real data (`#[ignore]`, read-only)**
- `realdata_spcc_m101`. Pipeline:
  1. batch masters
  2. `color::combine` R, G, B
  3. `gradient::remove_gradient`
  4. P10 solve with hints RA 210.80, Dec 54.36, 206.265·3.8/1325 = 0.592″/px from FOCALLEN/XPIXSZ
  5. SPCC with boxcar LRGB filters + ideal QE

  Acceptance:
  - matched ≥ 60 % of the catalogue stars (with XP spectra) that the cone returns inside the field, and ≥ 30 absolute.
    - Assumes the pre-sampled ESA table (~34.5 M sources, bright-limited). The field may hold well under 150 such stars at 0.59″/px; log the count.
  - sigma_slope / slope < 3 % on both fits.
  - Factors within 10 % of `star_white_balance`'s factors (sanity, not truth).
  - Sky after background neutralisation has |R−G|, |B−G| medians < 0.5σ_bg.
  - Runtime ≤ 3 s plus catalogue time.
- `realdata_spcc_rosette`. Input: `result.fit`, which is already debayered by Siril, so expect larger scatter.
  - It has no WCS, FOCALLEN or RA/Dec, so P10 is called with hints RA 97.98, Dec +4.95 (NGC 2244), scale unknown. Blind solve, or the user enters a focal length.
  - Filters: camspec "Canon 40D" if the licence is accepted, else "Generic DSLR" boxcars.
  - Acceptance:
    - matched ≥ 60 % of catalogue stars returned with spectra inside the field and above the detection SNR, and ≥ 50 absolute (galactic plane, b ≈ −2°).
    - sigma_slope / slope < 8 %.
    - Neutral sky as above.
    - Stars' median (B/G) after calibration within ±10 % of the white reference's predicted ratio for G2V-ish stars. This is a design sanity check.
  - Compare visually against `RosetteNebulaPost.jpg` in the click-through.

## 7. Part A: engine deliverables
- **New files:**
  - `src/psf.rs`, `src/curves.rs`, `src/spcc.rs`
  - `assets/curves/` (licence-cleared CSVs with a `reference` field, plus `README.md` listing sources and licences)
  - `assets/white/` (rebuilt SWIRE average and types, photon units, if the licence is cleared; otherwise "Photon Flux" and a G2V blackbody only)
  - `tests/oracle_spcc.rs`
  - `research/oracle/spcc.md`
- **`pub mod` lines:** `pub mod psf; pub mod curves; pub mod spcc;` (controller merges).
- **Reuse:** `stack::detect_stars`, `median`, `median_sigma`, `edit::Rect`, `process::Stretch`, `color::saturation`, and astrometry/catalog from P10/P11.

## 8. Part B: GUI, SPEC, ROADMAP
**Card 1: "Calibrate colour from star catalogue"** (`t::card(.., "SpectrophotometricColorCalibration", ..)`). It is the first card on the Colour step, after "Combine filter masters".
- **Beginner control:** an "Equipment" combo, with options:
  - Canon EOS 40D (DSLR)
  - Generic DSLR/OSC
  - Mono + RGB filters (approx.)
  - Narrowband HOO
  - Imported…
- **Primary button:** **Calibrate colour**.
- **Disabled states:**
  - Disabled when no WCS. The hint reads "Needs a plate-solved image. Solve it first (Prepare › Solve)", with an inline Solve button calling P10.
  - Disabled when stretched. The hint reads "Works on linear data only. Undo the stretch or use Balance from stars."
- **Advanced:**
  - white reference combo
  - per-channel filter and QE combos
  - narrowband centre/width ×3
  - limit magnitude (auto)
  - PSF type
  - saturation threshold
  - background: on/off, "use selection as background" (existing drag-rectangle), t0/t1
  - PCC (Gaia synthetic photometry) toggle
  - Import CSV curves… button
  - "Show fit graphs" (two scatter plots with fitted line and white-point crosshair, drawn with egui `Painter`; the doc says always check them)
- **Hint copy:** "Matches stars to Gaia spectra through your filters and sets white so an average spiral galaxy is neutral. Run after gradient removal, before stretching."

**Card 2: "Manual colour balance with preview"** (AssistedColorCalibration). It sits under Advanced on the same step, or folded below.
- **Beginner controls:** three linked R/G/B sliders, which share one control row.
- **Primary button:** **Apply balance**.
- **Behaviour:** the preview uses the user's background selection, an MTF slider and a saturation slider (default 3, doc).
- **Hint:** "Only the R/G/B factors are applied; the stretched preview just helps you judge."

**SPEC.md:** new section "Colour calibration from catalogues (SPCC/PCC)" under Processes, after "Star white balance". It lists eqs. [4]–[17] with doc/oracle/design labels, the curve CSV format, and data sources with licences.

**ROADMAP:** progress line "#22 SPCC/PCC (Gaia XP spectra, Gaia synthetic photometry), #33 AssistedColorCalibration; checked against PixInsight on N rungs; not done: topocentric places, star maps".
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] All unit tests pass. `spcc::synthetic_truth_factors` passes within 0.3 % and `repeated_median_breakdown` within 1e-6.
- [ ] `cargo check --release --target x86_64-pc-windows-msvc` is warning-free. No new dependencies.
- [ ] The oracle notes record the rung 0 outcome. If the data is available, rungs 3–6 match factors ≤ 0.5 %. Otherwise this is documented as blocked.
- [ ] `realdata_spcc_m101` and `realdata_spcc_rosette` meet the §6 numbers. Runtime ≤ 3 s excluding catalogue I/O.
- [ ] Every bundled curve or template has a `reference` and a licence line in `assets/curves/README.md`. No data comes from `/Applications/PixInsight/library`.
- [ ] No panic on mono, 1×1, NaN, missing WCS, < 10 matches, or a zero-overlap filter. Each gives an Err with a hint.
- [ ] GUI click-through on M101 and Rosette, with screenshots. The graphs display, and the disabled-state hints appear when unsolved or stretched.

## 10. Risks and open questions
- **User decision, data licence.** Gaia data is **CC BY-NC 3.0 IGO** (ESA licence page). The camspec curves (Canon 40D) are **CC BY-NC-SA 4.0**. If DarkField is ever sold, both need permission. Choose one:
  - (a) Accept NC and keep DarkField non-commercial.
  - (b) Download at runtime and never bundle (still NC use).
  - (c) Ship only user-imported curves.
- **User decision, PixInsight data for the oracle.** Download the PixInsight Gaia DR3/SP small set (11.1 GiB doc / ~5.5 GB third-party) for oracle use only? Without it, SPCC parity is unverifiable.
- **Spectra coverage.** The archive's pre-sampled spectra cover ~34.5 M sources (about G < 15–17). That is fine for wide fields, but thin for 0.6″/px fields like M101 (estimate 100–300 stars). Deeper coverage needs sampling from continuous XP coefficients via the Gaia DR3 documentation's basis functions (public docs; P11 scope). Do not read GaiaXPy source.
- **The Rosette Siril stack is VNG-debayered.** The doc warns that star colours shift with VNG, so expect higher scatter there. P06 drizzle fixes this later.
- **SWIRE template terms** are unstated. If not cleared, the default white becomes "Photon Flux"/G2V, which changes the look against PixInsight.
- **PCC fidelity.** Exact PixInsight PCC parity is unlikely without APASS. GSPC is more accurate per the doc's own argument (§5), but colours will differ slightly.
