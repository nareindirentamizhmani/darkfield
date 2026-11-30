# P18 — Photometry, flux calibration, temperature maps

> ROADMAP items: #27, #36, #45 (B3Estimator part of #34 handed over from P07) · Wave: 6 · Effort: L (split into A: aperture photometry + CSV/AAVSO, B: FluxCalibration + B3E + extended-source measurement; one agent, B first if time-boxed) · Depends on: P21 synthetic fields (test truth); optional P10/P11/P12 for catalogue calibration and SPFC · Parallel-safe with: P17, P19, P20, P21

## 1. Goal and user value
Measure star fluxes and magnitudes, build a light curve of one variable star against comparison stars, and export CSV and an AAVSO Extended File; convert counts to physical flux (FluxCalibration), make black-body temperature maps from two filters (B3Estimator), and measure flux of extended sources (regions, galaxies) in physical units. Workflow step: new "Measure" tool group (not in the six-step rail; a side panel opened from Finish). Frequency: not in the 30 videos; science users only. Scope is deliberately the useful 20%: manual or detected comparison stars, no catalogue dependency in the first cut.

## 2. PixInsight reference (clean-room sources only)
- **AperturePhotometry** (script): `/Applications/PixInsight/doc/scripts/AperturePhotometry/AperturePhotometry.html`. Documented (doc):
  - Flux = sum of pixels over the star's region minus local sky, **sum of pixels not the integral of the fitted function**; border pixels weighted by the fraction of area inside; negative pixels kept (dropping them biases faint stars bright by 2.6%).
  - Region methods: fitted-PSF ellipse (semi-axes = growth x half-width-at-tenth-maximum + 1 px, growth default 0.8) for single images; circular aperture (default, for series): automatic radius = 3.5 x robust mean FWHM as a **diameter** (doc: "3.5 FWHM in diameter"), same for every star of a frame; or fixed radius.
  - Sampling region by adaptive median stabilisation: start at 2x detected structure size, grow 1 px per side while the median keeps dropping more than 1%.
  - Local background: square twice the sampling region, excluding an ellipse 1.5x the growth-1 region, with sigma rejection; alternatives annulus or adaptive median. Fitted-function background not used.
  - Bad-PSF flag when fitted width is > 2x or < 0.5x the frame median.
  - Zero point per image = median of (catalogue mag - instrumental mag) over reference stars; report the count. Instrumental mag = -2.5 log10(flux) (with optional normalisation by exposure).
  - Warns when data look non-linear (stretched data give 0.35 mag dispersion vs 0.19).
  - Gain: estimated from sky background for series or given; uncertainty needs it (photon noise).
  - CSV output = header + table of images + data table (single file or separate files); header items listed in doc section 3.2; flags listed in 3.5.
  - Dates: JD, HJD (adds Sun-light-time), BJD_TDB (Eastman, Siverd, Gaudi 2010 PASP 122, 935); EXCEL UTC date format for AAVSO.
- **PhotometricAnalysis** (script): `/Applications/PixInsight/doc/scripts/PhotometricAnalysis/PhotometricAnalysis.html`. Documented formulas (doc):
  - offset per comparison star on image j: `z_ij = m_i,cat - m_ij,inst`; zero point `Z_j = mean_i z_ij` (equal weights, no weighting by SNR); target `m_j = m_inst,j + Z_j`; check star uses the same Z.
  - `MERR = sqrt( (1.0857/SNR)^2 + (sd(z_ij)/sqrt(N))^2 )` (the factor 1.0857 = 2.5/ln10 converts relative flux error to mag; the doc states "the factor converts a relative error of the flux into magnitudes"; the number is our reading, label design choice).
  - Comparison star must be measured on all images (default) or >= 90%; at least 2 comparison stars (doc: no single-star photometry); exclude known variables; check star required by AAVSO.
  - Gradient and colour-term corrections, non-linear zero point, comparison-star check: **deferred** (need Gaia SP catalogue).
- **AAVSO Extended File Format**: https://www.aavso.org/aavso-extended-file-format (the page returned HTTP 403 to our fetch; the format is reproduced in PhotometricAnalysis doc section 3, Tables 9-10, and the worked example). Header: `#TYPE=EXTENDED`, `#OBSCODE=`, `#SOFTWARE=`, `#DELIM=,`, `#DATE=` (EXCEL|JD|HJD|BJD), `#OBSTYPE=` (CCD), `#`-comment lines for the ensemble and check star; field line `#NAME,DATE,MAG,MERR,FILT,TRANS,MTYPE,CNAME,CMAG,KNAME,KMAG,AMASS,GROUP,CHART,NOTES`. Example row from the doc: `TOI-3844,2461008.48930,13.252,0.0044,SI,NO,STD,ENSEMBLE,na,J084529.5+353858,14.232,1.7760,...`. NAME <= 30 chars; DATE 5 decimals; MAG 3; MERR 4. Open item: confirm GROUP/CHART defaults (`na`) and the full FILT code list against the AAVSO page via browser by the implementer.
- **FluxCalibration** (process): `/Applications/PixInsight/doc/tools/FluxCalibration/FluxCalibration.html`. Doc formula:
  `FLX2DN = T * (pi*(D^2 - d^2)/4) * Delta * r * G * Q * (1 - e) * (lambda/c/h)`; `I_flux[erg cm^-2 s^-1 nm^-1] = I_DN / FLX2DN`. Then rescale to [0,1], store `FLXMIN`, `FLXRANGE`: `flux = FLXRANGE*pixel + FLXMIN`, `DN = (FLXRANGE*pixel + FLXMIN)*FLX2DN`; keyword `FLX2DN` written. Image must be calibrated mono; error if already flux-calibrated (keywords present). Unit note: D, d in mm in the doc; area must be converted to cm^2 so erg cm^-2 comes out right ([oracle] to confirm). Lambda in nm, c and h SI/cgs consistent ([oracle]).
- Parameter block (verbatim):
```
## FluxCalibration
wavelength = 550  wavelengthMode = 0  wavelengthKeyword = ""
transmissivity = 1  transmissivityMode = 0  transmissivityKeyword = ""
filterWidth = 100  filterWidthMode = 0  filterWidthKeyword = ""
aperture = 250  apertureMode = 1  apertureKeyword = ""
centralObstruction = 0  centralObstructionMode = 1  centralObstructionKeyword = ""
exposureTime = 1  (mode 0 = literal, others = FITS / custom keyword; the dump is truncated at exposureTime: implementer re-dumps the full block)
```
- **B3Estimator** (process): `/Applications/PixInsight/doc/tools/B3Estimator/B3Estimator.html`; paper F. J. Ballesteros, *New insights into black bodies*, EPL 97, 34008 (2012) (cite in docs; read the paper's abstract/formulae, no code). Doc: two co-registered, equalised, linear mono images at two effective wavelengths; per pixel the flux ratio gives the black-body temperature independent of distance and size; can emit a thermal map, a synthetic image at a third wavelength, and an out-of-range mask. FLXMIN/FLXRANGE equalise automatically; otherwise inputs must already be equalised. Units: photons or energy, per wavelength or per frequency. Optional background subtraction per image (reference image or ROI, low/high limits, default 0 .. 0.1).
```
## B3Estimator
inputViewId1 inputViewId2  inputCenter1 inputCenter2 outputCenter (nm or THz)
intensityUnits = 2  (PhotonsFrequency 0, EnergyFrequency 1, PhotonsWavelength 2, EnergyWavelength 3)
syntheticImage = true  thermalMap = false  outOfRangeMask = false
substractBackground1/2 = false  backgroundLow = 0  backgroundHigh = 0.1  backgroundUseROI1/2 = false  backgroundROIX0/Y0/X1/Y1  outputBackgroundReferenceMask
```
- **SpectrophotometricFluxCalibration** (process; no local doc page, parameters only): needs filter and QE curves and Gaia DR3 spectra (P11/P12 data); same dependency as SPCC. **Deferred to follow P12**; the parameter dump (psfGrowth 1.75, psfType 6, limitMagnitude 12, saturationThreshold 0.75, outputPostfix "_spfc") goes into `research/oracle/photometry.md` for then.
- **ExtendedSources** (process): `/Applications/PixInsight/doc/tools/ExtendedSources/ExtendedSources.html` is a **catalogue server** (XESD databases of galaxies and nebulae for annotation). P13 owns it. This package owns only the *measurement*: sum of calibrated flux inside a region (ellipse, polygon or mask) minus a background estimate.
- Unknowns for the oracle: FluxCalibration area and unit constants and rescale rule (min/max of image? clipping?), `FLXMIN`/`FLXRANGE` rounding; B3E equalisation arithmetic, out-of-range mask encoding, whether background subtraction is before equalisation; AperturePhotometry numbers that are not in the doc (PSF fit details, rejection constants), so we match it statistically, not pixel-exactly.

## 3. Scope
- **In:**
  1. `photometry`: star detection reuse (`stack::detect_stars`), FWHM/PSF estimate (`grade`/`deconv::estimate_psf`; PSF-fit photometry uses P12's `psf::fit` and `psf::flux_fwtm`, RECONCILE row 41; the aperture path stays its own), circular aperture with area-weighted border pixels, local background with sigma rejection, flux, SNR, uncertainty with gain, instrumental magnitude, per-image zero point from user-supplied comparison stars.
  2. `lightcurve`: ensemble differential photometry (formulas in section 2), check star, per-frame MERR, time from `DATE-OBS`/`EXPTIME`, JD and HJD.
  3. `sciout`: CSV (header, images table, data table, single and separate files) and AAVSO Extended writer.
  4. `fluxcal`: FluxCalibration with FITS keyword inputs and FLX2DN/FLXMIN/FLXRANGE.
  5. `b3e`: thermal map, synthetic image at a third wavelength, out-of-range mask, four unit modes, background subtraction.
  6. `extflux`: region flux for an ellipse, polygon or mask with annulus background.
- **Out / deferred:**
  - Catalogue-driven calibration (Gaia SP zero points, SPFC, colour term, gradients): needs P10/P11/P12. Hooks: `Catalog` trait with a `ManualCatalog` impl now.
  - BJD_TDB (needs P17's planetary ephemeris and target coordinates): provide JD and HJD now; BJD after P17.
  - VSX lookup, finder charts, star-identification charts, TESS/target list files, multi-night XPHOT files: network and chart work; defer.
  - PSF-region measurement mode: circular aperture is the documented default and the method for series; PSF-region mode later.
  - ExtendedSources databases: P13.

## 4. Design
### API (frozen at start of Part A)

Reconciled (RECONCILE.md rows 38, 39, 41): P18 owns `src/b3e.rs` with the API below (confirmed; P07 deletes its B3E milestone). PSF-fit photometry calls `psf::fit`/`psf::flux_fwtm` (P12). Noise sigma stays the MAD (`crate::median_sigma`); no shared noise API.

```rust
// src/photometry.rs
pub struct Star { pub x: f32, pub y: f32 }              // reuse stack::Star for detection output
pub enum Aperture { Auto { fwhm_diameters: f32 /*3.5 doc*/ }, Fixed { radius: f32 } }
pub struct PhotParams { pub aperture: Aperture, pub gain_e_per_adu: Option<f32>, pub bg_inner_scale: f32, pub bg_outer_scale: f32, pub reject_sigma: f32 }
pub struct Measurement { pub flux: f64, pub flux_err: f64, pub snr: f64, pub inst_mag: f64, pub bg_per_px: f64, pub radius: f32, pub fwhm: f32, pub flags: u32 }
pub fn measure(img: &Image, ch: usize, s: &Star, p: &PhotParams, fwhm: f32) -> Result<Measurement, String>;
pub fn frame_fwhm(img: &Image, ch: usize) -> Option<f32>;            // robust mean over detected stars
pub fn looks_linear(img: &Image) -> bool;                            // warns on stretched data
// src/lightcurve.rs
pub struct StarRef { pub name: String, pub x: f32, pub y: f32, pub mag: f64 }
pub struct Series { pub target: StarRef, pub comps: Vec<StarRef>, pub check: Option<StarRef> }
pub struct Point { pub jd: f64, pub hjd: Option<f64>, pub mag: f64, pub merr: f64, pub check_mag: Option<f64>, pub zp: f64, pub zp_err: f64, pub n_comp: usize, pub airmass: Option<f64> }
pub fn analyse(frames: &[Image], s: &Series, p: &PhotParams) -> Result<Vec<Point>, String>;  // Err if < 2 comps
pub fn track_star(img: &Image, guess: (f32, f32), r: f32) -> Option<(f32, f32)>;            // centroid per frame (no WCS needed)
// src/sciout.rs
pub fn write_csv(pts: &[Point], hdr: &[(String, String)], path: &std::path::Path) -> Result<(), String>;
pub struct Aavso { pub obscode: String, pub software: String, pub date_kind: DateKind, pub filter: String /*AAVSO code*/, pub obstype: String }
pub fn aavso_extended(pts: &[Point], s: &Series, a: &Aavso) -> Result<String, String>;  // validates NAME<=30, MERR 4dp, DATE 5dp; Err on missing check star? -> warning list instead
// src/fluxcal.rs
pub struct FluxParams { pub lambda_nm: f64, pub transmissivity: f64, pub width_nm: f64, pub aperture_mm: f64, pub obstruction_mm: f64, pub exposure_s: f64, pub extinction: f64, pub gain_e_adu: f64, pub qe: f64 }
pub fn flx2dn(p: &FluxParams) -> Result<f64, String>;
pub fn calibrate(img: &Image, p: &FluxParams) -> Result<Image, String>;  // mono only; writes FLX2DN/FLXMIN/FLXRANGE keywords; Err if already calibrated
pub fn to_flux(img: &Image) -> Result<Vec<f32>, String>;                 // uses keywords
pub fn params_from_keywords(img: &Image) -> FluxParams; // EXPTIME, GAIN, FOCALLEN, APTDIA, FILTER...
// src/b3e.rs
pub enum Units { PhotonsPerFreq, EnergyPerFreq, PhotonsPerWave, EnergyPerWave }
pub struct B3eParams { pub units: Units, pub lambda1: f64, pub lambda2: f64, pub out_lambda: Option<f64>, pub bg1: Option<BgRef>, pub bg2: Option<BgRef> }
pub struct B3eOut { pub thermal_k: Option<Image>, pub synthetic: Option<Image>, pub range_mask: Option<Image> }
pub fn estimate(a: &Image, b: &Image, p: &B3eParams) -> Result<B3eOut, String>;
// src/extflux.rs
pub enum Region { Ellipse { cx: f32, cy: f32, a: f32, b: f32, angle_deg: f32 }, Polygon(Vec<(f32, f32)>), Mask(Image) }
pub fn region_flux(img: &Image, ch: usize, r: &Region, bg_ring: Option<(f32, f32)>) -> Result<(f64, f64, usize), String>; // flux, err, npix
```
### Algorithm and constants
- Aperture fractional-pixel weights: exact circle/pixel overlap via 4x4 sub-sampling for border pixels only (design choice; the doc requires area weighting, not the method). Hot loop over stars uses rayon.
- Background: square of side 2x sampling region; reject the star ellipse (1.5x growth-1 region, doc) then iterate kappa-sigma (kappa 3, design choice, up to 5 passes) to median; noise = MAD sigma.
- `flux_err = sqrt( flux_e + npix*(1 + npix/n_bg)*sigma_bg^2 ) / gain` style CCD equation (Howell, *Handbook of CCD Astronomy*, textbook equation; no GPL code). If gain unknown: estimate `gain = median(bg)/var(bg)` over star-free blocks (Poisson sky, design choice; doc says the script does the same) and flag `no_gain` if unavailable (MERR lower bound).
- Flags bitset (design choice mirrors doc 3.5 names): saturated (>= 0.98 of max or NaN inside), edge, bad_background, low_snr, nonlinear_data.
- Differential photometry: formulas in section 2. Time = mid-exposure (`DATE-OBS + EXPTIME/2` when DATE-OBS is the start; documented keyword conventions).
- HJD: `JD + (r_earth_sun . n_hat)/c` (doc Eq. 14 form); needs target RA/Dec and Earth position. Until P17 lands, use a low-order Sun longitude series (Meeus, *Astronomical Algorithms*, ch. 25, accuracy ~0.01 deg, error << 1 s in light time); BJD deferred.
- B3E temperature per pixel: for ratio `R = F1/F2` of fluxes in the chosen unit system, with `x_i = hc/(lambda_i k T)` the Planck forms are `B_lambda ~ lambda^-5/(e^x - 1)` (energy/wavelength), `lambda^-4/(e^x-1)` (photons/wavelength), `nu^3/(e^x-1)` (energy/frequency), `nu^2/(e^x-1)` (photons/frequency). `R(T)` is monotonic in T for lambda1 < lambda2 in the Wien-to-Rayleigh-Jeans range; solve by bracketed Newton on `ln R` (design choice; the paper gives an analytic form, we use the numeric solve and compare to the analytic form in a unit test if the paper's formula is read). Clamp T to [100, 1e6] K and mark non-finite. Synthetic image at `out_lambda` = `B(out_lambda, T) * scale` with scale from the flux at lambda1. Out-of-range mask: white where output > 1, black where < 0 (doc). Background subtraction: mean of pixels within [low, high] in the ROI/reference (doc), subtracted before ratio.
- Region flux: `sum(pixel) - npix*bg`; polygon with even-odd rule and exact fractional edge coverage via 4x4 sub-sampling; bg = sigma-clipped median of the ring.
- Dependencies: none new (keep CSV/AAVSO as plain text).
- Performance (16 MP RGB, release): detection reuse ~0.5 s; measuring 500 stars < 0.3 s; B3E on 16 MP mono pair < 1.5 s (rayon, Newton ~6 iterations); FluxCalibration < 0.1 s; light curve of 100 frames x 20 stars (cropped cutouts, not full frames) < 3 s excluding I/O.

## 5. Oracle plan
- **FluxCalibration** (headless process): rung 1 default parameters on a flat 0.5 image: read `FLX2DN`, `FLXMIN`, `FLXRANGE` from the output header, compare to formula (tolerance 1e-6 relative). Rung 2 vary each parameter singly (lambda, width, aperture, obstruction, exposure, gain via keywords) to confirm unit handling. Rung 3 ramp image to check rescale rule (min/max, any clipping). Rung 4 already-calibrated error.
- **B3Estimator**: rung 1 two images that are exact Planck fluxes for a known T map (e.g. 3000..10000 K gradient) at 435 and 555 nm in each unit mode; compare thermal map (tolerance 1% K) and synthetic image at 700 nm (tolerance 1e-3 relative). Rung 2 FLXMIN/FLXRANGE equalisation path. Rung 3 background-subtraction and out-of-range mask on engineered values. The Sombrero example in the doc gives units/wavelengths but no numbers to check; do not rely on it.
- **AperturePhotometry/PhotometricAnalysis**: scripts, not processes; running them headless is not planned in the oracle README. **No oracle possible** by pixel diff; substitute checks: (a) truth from P21 synthetic fields (known flux, sky, noise): bias < 0.5% isolated stars with SNR > 60, dispersion within 1.5x the doc's Table 2 numbers (7.6/3.9/1.4/0.3 percent by SNR band, isolated); (b) doc's worked numbers: zero point as median of catalogue minus instrumental, MERR formula on a hand-computed case. If the user can export an XPHOT/CSV from an interactive PixInsight run on M101, a later rung compares our instrumental magnitudes to theirs (ask the user; optional).

## 6. Tests
Reconciled (RECONCILE row 37): test truth comes from `synth::render` (star fields, known flux/sky/noise) and `synth::blackbody_pair` (B3E), both P21a.
Unit:
- `aperture_weights_sum_to_pi_r2` (area within 0.5%); `aperture_flux_translation_invariant_subpixel` (move star by 0.37 px: flux within 0.3%).
- `negative_pixels_kept_in_flux` (faint star bias < 1% over 200 noise draws).
- `background_rejects_neighbour_star`.
- `no_gain_flagged_and_estimated_gain_close` (known gain 1.5 e/ADU within 10%).
- `zero_point_median_ignores_outlier`; `analyse_requires_two_comps`.
- `differential_recovers_injected_dip` (0.40 mag eclipse, cloud over 3 frames: rms error < 0.01 mag, matches the doc's synthetic test spirit).
- `check_star_flat_within_0.01`.
- `looks_linear_flags_stretched`.
- `flx2dn_matches_formula`, `calibrate_roundtrip_dn` (to_flux * FLX2DN equals original DN within 1e-4), `calibrate_rejects_rgb_and_double`.
- `planck_ratio_inverts_all_units` (T round trip 1e-6), `b3e_out_of_range_mask`, `b3e_equalisation_keywords`.
- `region_flux_ellipse_vs_analytic_gaussian` (< 1%), `polygon_even_odd_hole`.
- `csv_header_and_tables_roundtrip`; `aavso_fields_formatting` (NAME 30 char cap, 5-decimal DATE, 4-decimal MERR, 15 fields per row, `#TYPE=EXTENDED` first); `aavso_warns_without_check_star_or_obscode`.
- `hjd_correction_within_8.3min`.
Oracle: `tests/oracle_photometry.rs` (FluxCalibration, B3E rungs).
Realdata:
- `realdata_photometry_m101_series`: 12 registered R 60 s frames (`$DARKFIELD_DATA/M101/M101_short_exposure`, calibrate with the user's masters from `Calibration_Masters_G90`, or use the pre-made light frames): pick 4 comparison stars by detection, check star = 5th; accept: check-star magnitude scatter < 0.03 mag rms for stars brighter than the 90th percentile SNR; no NaN.
- `realdata_b3e_m101_gb`: M101 G and B masters (registered) give a thermal map whose median over the disc is in 4000..9000 K and whose arms are hotter than the bulge (rank correlation with B-G colour > 0.9); effective wavelengths G 530 nm, B 440 nm are design choices to be corrected against the actual filter used (read FILTER keyword).
- `realdata_extflux_m101_disc`: flux of the galaxy disc ellipse within 5% of a masked sum.

## 7. Part A: engine deliverables
`src/photometry.rs`, `src/lightcurve.rs`, `src/sciout.rs`, `src/fluxcal.rs`, `src/b3e.rs`, `src/extflux.rs`, `tests/oracle_photometry.rs`, `research/oracle/photometry.md` (incl. SPFC parameter dump and the AAVSO format notes). Controller adds `pub mod` lines for all six. Reuse: `stack::detect_stars`, `grade`, `deconv::estimate_psf`, `median`, `mask::gaussian_blur`.

## 8. Part B: GUI, SPEC, ROADMAP
- Placement: a "Measure" drawer reachable from the Finish step (the six-step rail stays unchanged). Four cards.
- **Star photometry** card: beginner control = click the target star (and the tool auto-picks comparison stars: 6 brightest unsaturated isolated stars within 25% of the frame, user can add/remove by click, entering their catalogue magnitudes in a small table); primary button "Measure series" over the open frame list. Advanced: aperture mode and size, gain, background radii, check star, date kind. Output panel: light curve plot (egui plot of points with error bars), "Save CSV", "Save AAVSO report". Hint: "Use linear, calibrated, star-aligned frames. Stretched images give wrong magnitudes." Disabled with a message once the image is stretched.
- **Flux calibration** card: beginner control = "Read from file header" (shows the filled values, editable); button "Calibrate". Mono linear only.
- **Temperature map** card: two image pickers and two wavelengths (prefilled from FILTER keyword table); button "Make temperature map" (Advanced: units, synthetic wavelength, background). Output colourised with a simple blue-to-red ramp for display only.
- **Measure region** card: draw an ellipse, shows flux, mean and area.
- SPEC.md: section "Photometry and flux" after Colour; ROADMAP: #27, #36, #45 progress, #34 B3E done.
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] `cargo test --release` and the Windows check pass, no new dependencies.
- [ ] Synthetic truth: bias < 0.5% and robust dispersion within 1.5x of doc Table 2 at SNR 60-200 and > 200.
- [ ] FluxCalibration keywords and values equal the oracle within 1e-6.
- [ ] B3E thermal map within 1% K and synthetic image within 1e-3 of the oracle on rung 1.
- [ ] AAVSO output validated against the field rules; a human opens it in the AAVSO WebObs/Extended file checker if reachable, otherwise structure compared to the doc example byte for byte in field layout.
- [ ] M101 realdata acceptance numbers met.
- [ ] No panics on NaN, 1x1, mono vs RGB; clear Err on missing DATE-OBS.
- [ ] GUI click-through on M101 recorded.

## 10. Risks and open questions
- **User decision:** accept that catalogue-calibrated photometry, SPFC and BJD wait on P10/P11/P12/P17. Recommended: yes; the manual-comparison workflow is the standard AAVSO practice.
- **User decision:** a "Measure" drawer outside the six steps. Recommended: yes, keep the rail clean.
- AperturePhotometry cannot be oracle-compared pixel-wise; statistical truth from P21 is the check, so synthetic fields are required early (P21's generator should be wave 1).
- AAVSO format details from the AAVSO page were not fetchable (403); the implementer must verify GROUP/CHART defaults and filter codes in a browser before declaring done.
- FluxCalibration unit constants (mm to cm, erg) are inferred; the oracle is the arbiter.
- M101 filters' effective wavelengths and the camera gain keywords must be read from headers; if absent, B3E on M101 uses nominal ZWO LRGB values (design choice, documented).
