# P17 — Comet alignment, Larson-Sekanina, ephemerides

> ROADMAP items: #26, #37 · Wave: 6 · Effort: M (L if the N-body integrator were in scope; it is not) · Depends on: P08 (registration) for star-aligned input; P11 (`catalog::net::get`, pub(crate)) for Horizons fetch; `synth::comet_sequence` from P21a (RECONCILE rows 5, 30, 37) · Parallel-safe with: P18, P19, P20, P21

## 1. Goal and user value
Stack comet frames on the nucleus instead of the stars, produce a starless comet and a cometless star field, and enhance coma/tail structure. Also give the user the comet's position and motion without leaving the app, so the two nucleus clicks on first and last frame can be pre-filled and checked. Workflow step: Stack (comet-aligned stack) and Finish (Larson-Sekanina enhancement). Frequency: not in the 30 videos (ROADMAP "Findings"); a specialist feature, but CometAlignment is the one PixInsight tool with no free-tool equivalent in a guided app, so it is a differentiator for a narrow audience.

## 2. PixInsight reference (clean-room sources only)
- **CometAlignment** (process): `/Applications/PixInsight/doc/tools/CometAlignment/CometAlignment.html`. Documented algorithm (doc):
  - Pure translation per frame on the nucleus. Frames should already be star-aligned (StarAlignment). No rotation or scale.
  - Needs per-frame acquisition time: XISF `Observation:Time:Start`, else FITS `DATE-OBS` (ISO 8601). Frames without it are an error.
  - Frame list is sorted by time ascending; duplicates dropped. First and last frame are always "fixed": the user gives the nucleus position there. Extra fixed frames are optional.
  - Position of a non-fixed frame = linear interpolation in time between the nearest fixed neighbours: `p(t) = p_a + (p_b - p_a) * (t - t_a) / (t_b - t_a)`. Disabled frames still take part in interpolation but are not written.
  - "Compute PSF fits": refine each interpolated position by fitting a PSF centroid to pixels near it. Off = pure interpolation.
  - Reference frame (default first): all frames are shifted so their nucleus lands where it is in the reference frame.
  - Subtract: operand image removed from each frame. Operand type "Stars aligned" (subtract as-is, then comet-align) or "Comet aligned" (shift operand to each frame's comet position, subtract). Options: linear fit (pixel-wise, ignoring pixels <= rejectLow or >= rejectHigh; default 0 / 0.92), normalize (equalise medians after subtraction).
  - Outputs: `<prefix><name><postfix>.xisf`, postfix default `_ca`; optional comet-path mask image.
  - Interpolation: nearest .. Lanczos3/4/5, bicubic spline, cardinal quintic B-spline etc., default `Auto`(10)/Lanczos4 (5) in dump; clamping threshold 0.3.
  - Drizzle (.xdrz) interplay: out of scope.
- **LarsonSekanina** (process): no local doc. Parameters only (research/oracle/process-parameters.md). Algorithm from the literature: Larson & Sekanina 1984, *Coma morphology and dust-emission pattern of periodic comet Halley I*, AJ 89, 571: rotate the image about the nucleus by +/- angleIncrement, shift radially by radiusIncrement, and divide the original by the average of the two (or subtract). Published as the "rotational gradient" filter.
- **EphemerisGenerator** (process): `/Applications/PixInsight/doc/tools/EphemerisGenerator/EphemerisGenerator.html`. Numerical integration (IAS15 / Bulirsch-Stoer) with DE440 perturbers, writes XEPH files. This is a research-grade integrator; we cover only its *outputs that serve imaging* (see Scope). Database formats it reads (doc): MPC Comets, MPCORB, Lowell astorb, JPL SBDB CSV, JPL numbered/unnumbered/comets.
- Parameter blocks (verbatim from research/oracle/process-parameters.md):

```
## CometAlignment
targetFrames = []   referenceIndex = 0   reference = 0   fitPSF = true
operandImageFilePath = ""   subtractFile = ""   operandSubtractAligned = true   subtractMode = true
operandLinearFit = true  enableLinearFit = true  operandLinearFitLow = 0  rejectLow = 0
operandLinearFitHigh = 0.92  rejectHigh = 0.92  operandNormalize = true  normalize = true
pixelInterpolation = 5  linearClampingThreshold = 0.3
outputExtension = ".xisf"  outputPostfix = "_ca"  postfix = "_ca"  generateCometPathMap = false
onError = 0   (Lanczos3 = 4, Lanczos4 = 5, Lanczos5 = 6, Auto = 10, CardinalQuinticBSpline = 11 ...)
## LarsonSekanina
interpolation = 1 (Bilinear 0, Bicubic 1, BicubicSpline 2, BicubicBSpline 3, CardinalQuinticBSpline 4)
radiusIncrement = 1   angleIncrement = 1   centerX = 0   centerY = 0   amount = 0.1
threshold = 0   deringing = 0   rangeLow = 0   rangeHigh = 0   useLuminance = true
highPass = false   disableExtension = false
## EphemerisGenerator (initial-condition subset)
workingMode = 1 (0 state vectors, 1 orbital elements, 2 database)   a q e M T i O w epochJD
objectId objectName H G (+ comet M1 K1 M2 K2 PC)   startTimeJD endTimeJD   databaseFormatName = "Lowell astorbDB"
```
- Unknowns for the oracle (section 5): meaning of `amount`, `threshold`, `deringing`, `highPass` in LarsonSekanina; whether `radiusIncrement`/`angleIncrement` are pixels/degrees; what `disableExtension` does (probably border extension); Auto interpolation choice; exact PSF fit window used by CometAlignment.

## 3. Scope
- **In:**
  1. `comet` engine: frame timeline from `DATE-OBS`, fixed-frame list, linear interpolation, optional centroid refinement, translation warp, reference selection, comet-path mask.
  2. Subtract mode (stars-aligned and comet-aligned operands, linear fit, normalize).
  3. Larson-Sekanina filter (rotational gradient) with the documented parameters.
  4. `ephem` module: (a) offline two-body Kepler propagation from MPC comet / MPCORB / JPL SBDB-CSV elements to geocentric RA/Dec, distance, apparent rate in arcsec/hour; (b) JPL Horizons client and Horizons text parser; (c) Earth position from a compact planetary ephemeris (DE440 subset). Used to pre-fill nucleus positions and to sanity-check the user's two clicks against the apparent motion.
- **Out / deferred:**
  - N-body/IAS15 integration and XEPH writing: research-grade, huge model (343 asteroid perturbers, relativity), no imaging user value over Horizons. Defer; Horizons covers the user need online, Kepler covers offline within arcminutes for a few weeks of a comet arc.
  - Drizzle `.xdrz` association: needs P06 drizzle; defer.
  - Non-translation motion (rotating fields uncorrected frames): require star-aligned input; say so in the hint.
  - Auto-detecting the nucleus on first/last frame: the doc requires a manual position; we do a click plus centroid snap only.

## 4. Design
### Modules and frozen API
```rust
// src/comet.rs
pub struct CometFrame { pub time_jd: f64, pub fixed: Option<(f32, f32)>, pub enabled: bool }
pub fn frame_time_jd(img: &Image) -> Result<f64, String>;           // DATE-OBS (+ EXPTIME/2 if DATE-OBS is start); ISO 8601; Err if absent
pub struct Track { pub pos: Vec<(f32, f32)> }                        // nucleus (x,y) per frame
pub fn interpolate(frames: &[CometFrame]) -> Result<Track, String>; // needs fixed first and last; time-linear between fixed neighbours
pub fn refine_centroid(img: &Image, guess: (f32, f32), radius: f32) -> Option<(f32, f32)>;
pub struct AlignParams { pub reference: usize, pub fit_psf: bool, pub interp: stack::Interp, pub clamp: f32 }
pub fn align(frames: &[Image], times: &[CometFrame], p: &AlignParams) -> Result<(Vec<Image>, Track), String>;
pub struct SubtractParams { pub comet_aligned_operand: bool, pub linear_fit: bool, pub reject_low: f32, pub reject_high: f32, pub normalize: bool }
pub fn subtract(frame: &Image, operand: &Image, shift: (f32, f32), p: &SubtractParams) -> Result<Image, String>;
pub fn path_mask(w: usize, h: usize, track: &Track, radius: f32) -> Image;
// src/larson.rs
pub struct LsParams { pub radius_inc: f32, pub angle_deg: f32, pub center: Option<(f32, f32)>, pub amount: f32, pub threshold: f32, pub deringing: f32, pub use_luminance: bool, pub high_pass: bool }
pub fn larson_sekanina(img: &Image, p: &LsParams) -> Result<Image, String>;
// src/ephem/mod.rs, ephem/elements.rs, ephem/horizons.rs, ephem/planets.rs
pub struct Elements { pub name: String, pub epoch_jd: f64, pub q_au: f64, pub e: f64, pub i_deg: f64, pub node_deg: f64, pub peri_deg: f64, pub tp_jd: f64, pub h: Option<f64>, pub g: Option<f64>, pub m1: Option<f64>, pub k1: Option<f64> }
pub fn parse_mpc_comets(text: &str) -> Result<Vec<Elements>, String>;   // fixed-width, https://minorplanetcenter.net/iau/info/CometOrbitFormat.html
pub fn parse_mpcorb(text: &str) -> Result<Vec<Elements>, String>;       // https://minorplanetcenter.net/iau/info/MPOrbitFormat.html
pub fn parse_sbdb_csv(text: &str) -> Result<Vec<Elements>, String>;
pub struct Obs { pub jd: f64, pub ra_deg: f64, pub dec_deg: f64, pub delta_au: f64, pub r_au: f64, pub mag: Option<f64> }
pub fn observe(el: &Elements, jd: f64, site: Site) -> Result<Obs, String>;  // two-body, light-time iterated, astrometric ICRS
pub fn sky_rate_arcsec_per_hour(el: &Elements, jd: f64, site: Site) -> Result<(f64, f64), String>; // dRA*cosDec, dDec
pub fn horizons_url(command: &str, start: &str, stop: &str, step: &str, site: &str) -> String;
pub fn parse_horizons_text(text: &str) -> Result<Vec<Obs>, String>;      // rows between $$SOE and $$EOE
pub fn fetch_horizons(url: &str) -> Result<String, String>;              // feature "net"; Err("offline") when disabled
pub struct Planets { /* Chebyshev segments */ } impl Planets { pub fn load(path: &std::path::Path) -> Result<Self, String>; pub fn earth_helio(&self, jd: f64) -> [f64; 3]; }
```
### Algorithm and constants
- Time: JD from ISO 8601 UTC (design choice: UTC is fine for interpolation; no TT conversion needed within a night). If `DATE-OBS` is the exposure start and `EXPTIME` is present, use mid-exposure (design choice; for interpolation only differences matter, so a common offset cancels).
- Interpolation: formula in section 2 (doc). Extrapolation is never needed because first and last are fixed.
- Centroid refinement (design choice, the doc only says "fit a PSF"): iterate 5 times an intensity-weighted centroid of background-subtracted pixels in a circular window of radius 6 px around the guess (radius scales: `max(6, 2.5*fwhm)` when `grade` gives FWHM), weights `max(I - bg, 0)`; reject move > 4 px from the interpolated guess and fall back to the guess. Comets have a diffuse coma, so a moment centroid is more robust than a Gaussian fit; flag as ponytail with upgrade to PSF fit via `deconv::estimate_psf` machinery if the oracle shows >0.3 px disagreement.
- Warp: `stack::warp(img, &Transform{h: translation}, interp)`; translation = `ref_pos - pos[i]`. Clamping: reuse `warp` behaviour; add clamp threshold 0.3 only if `warp` does not already deringing-clamp (check, else implement the pixel-clamp in comet.rs: result clipped to the min/max of the 4x4 source neighbourhood once the interpolation ratio exceeds the threshold).
- Subtract: if `linear_fit`, fit `frame = a*operand + b` by least squares over pixels with `reject_low < operand < reject_high` and finite frame (doc: low/high rejection); `out = frame - (a*operand + b)` plus `normalize`: add back `median(frame)` so medians match (design choice: doc says "equalize median pixel values after subtracting").
- Larson-Sekanina (literature): `out(x,y) = I(x,y) - 0.5*(Rot(+d)I + Rot(-d)I)`-style rotational gradient generalised with radial shift: `out = I / (0.5*(I_{+d,+dr} + I_{-d,+dr}))`. Which of divide/subtract, and how `amount` blends original and enhanced, is **unknown**; start with `out = (1 - amount) * I + amount * K * (I - avg)` normalised, and fix against the oracle. Centre default: image centre `(0,0 means centre)` [oracle to confirm].
- Kepler: universal-variable or standard elliptic/parabolic/hyperbolic solver from `(q, e, tp)`; mean motion k = 0.01720209895 (Gaussian constant, IAU, standard). Light time iterate 3 times. Ecliptic-to-equatorial with J2000 obliquity 84381.406". Earth from `Planets` (DE440 subset).
- Magnitude: comet `m = M1 + 5 log10(delta) + K1 log10(r)` (MPC total-magnitude convention); asteroid H,G (Bowell 1989, IAU). Both public conventions.

### Data dependencies
| Data | Source | Size | Licence/terms | Offline |
|---|---|---|---|---|
| DE440 planets SPK `de440.bsp` | NAIF https://naif.jpl.nasa.gov/pub/naif/generic_kernels/spk/planets/ ; also https://ssd.jpl.nasa.gov/ftp/eph/planets/bsp/ ; reference Park et al. 2021 AJ 161, 105 | ~115 MB full (1550-2650) | NASA/JPL products are US-government works, normally free to redistribute with attribution; **verify the JPL copyright page before bundling** (the SSD page states no licence) | Convert once offline to our own `planets.bin` (design choice) |
| Subset `planets.bin` | built by a dev tool `tests/tools/make_planets_subset.rs` (reads SPK type 2 Chebyshev records; format is public NAIF "SPK Required Reading") | Earth-Moon barycentre, Sun, EMB->Earth offset; 1950-2100 only: a few MB | derived work, same terms | ships in `assets/` or downloaded on first use |
| Comet elements | MPC `CometEls.txt` https://minorplanetcenter.net/iau/MPCORB.html ; JPL SBDB API https://ssd-api.jpl.nasa.gov/doc/sbdb.html | < 1 MB | MPC and JPL data are freely available; cite sources, check MPC terms | user downloads a file; we parse |
| Horizons | https://ssd.jpl.nasa.gov/api/horizons.api (v1.3) | tiny | no rate limit or licence stated on the API page; send `EMAIL_ADDR` only if the user opts in (privacy); be polite: one request per click | needs network; never required |
- Horizons request used (doc: https://ssd.jpl.nasa.gov/doc/horizons.html API page): `format=text&COMMAND='<id>;'&OBJ_DATA='NO'&MAKE_EPHEM='YES'&EPHEM_TYPE='OBSERVER'&CENTER='500@399'&START_TIME=..&STOP_TIME=..&STEP_SIZE='10 min'&QUANTITIES='1,9,20'` (1 astrometric RA/Dec, 9 visual magnitude, 20 range and range rate). Small bodies need the `;` suffix (`%3B`). Table rows sit between `$$SOE` and `$$EOE`. Check `API VERSION` against 1.x before parsing; on mismatch return an Err naming the version.
- New dependencies: none. `ureq` is dropped (RECONCILE §5): Horizons is fetched through P11's curl helper `catalog::net::get` (`pub(crate)`), or the engine accepts a pasted/saved Horizons text file and the GUI offers "Open Horizons file". Own Kepler, own SPK-type-2 reader.
- Performance (16 MP RGB, release): align 20 frames, Lanczos3 translation <= 0.6 s/frame; Larson-Sekanina <= 1 s (two rotations, rayon); Kepler observe < 1 ms.

## 5. Oracle plan
CometAlignment/LarsonSekanina can run headless (research/oracle/README.md; follow the process-instance route used for the other tools).
1. Synthetic star-aligned sequence from `synth::comet_sequence` (P21a) (stars fixed, a Gaussian+tail "comet" moving at a known sub-pixel rate, 9 frames, DATE-OBS 2 min apart), fixed frames first/last only, fitPSF=false. Compare PixInsight's output frames to ours per pixel. Expect max abs diff < 1e-3 with Lanczos3 (set interpolation explicitly to avoid the Auto unknown), isolating interpolation and clamping.
2. Same, fitPSF=true, 0.3-px noise on the true comet path: compare positions (read back via path mask centroid) to isolate the centroid method. Target <= 0.15 px rms difference.
3. Add a middle fixed frame on a curved path: confirms piecewise-linear time interpolation.
4. Subtract mode: operand = star-only integration, both operand types, with and without linear fit/normalize. Target max abs diff < 1e-3.
5. Reference frame != 0: confirm the shift sign convention and output frame size (no crop? [oracle]).
6. LarsonSekanina sweep on a synthetic coma (radial Gaussian plus one jet): vary angleIncrement 1, 5, 20; radiusIncrement 0, 1, 3; amount 0.1, 1; threshold, deringing, highPass toggles, one at a time. Fit our formula, aim < 1e-2 relative. Ask: does `amount` mix original and filtered? Does threshold act on the denominator?
7. Ephemeris: no PixInsight oracle needed. Substitute: Horizons reference rows stored as fixtures (fetch once, commit as text), for 1P/Halley, a bright comet and one asteroid. Compare `observe`; accept <= 30 arcsec for two-body over +/-30 days from epoch for a comet with non-gravitational terms ignored, <= 5 arcsec for an asteroid near epoch. Cross-check against the numbers in the EphemerisGenerator doc where it quotes Horizons agreement (doc figures only).

## 6. Tests
Unit (in `src/comet.rs`, `src/larson.rs`, `src/ephem/*.rs`):
- `interp_two_fixed_linear`: positions linear in time; non-uniform cadence handled.
- `interp_needs_first_last_fixed`: Err otherwise.
- `time_from_dateobs_iso8601` (fractional seconds, `Z`, missing -> Err).
- `align_recovers_known_motion`: synthetic comet moving (3.2, -1.7) px per frame; aligned frames match within 0.05 px centroid.
- `centroid_refine_snaps_within_radius_and_falls_back`.
- `subtract_removes_star_field`: starfield + comet minus starfield leaves comet; residual < 1e-3 on star pixels.
- `linear_fit_ignores_saturated`.
- `larson_symmetric_object_is_flat`: a radially symmetric coma gives ~0 after rotational gradient.
- `larson_nan_and_1x1_safe`.
- `kepler_circular_orbit_period`, `kepler_parabolic_and_hyperbolic_converge`.
- `parse_mpc_comet_line_halley` and `parse_mpcorb_line_ceres` against hand-copied public example lines.
- `parse_horizons_text_rows_between_soe_eoe`.
- `planets_subset_earth_distance_in_range` (0.983..1.017 au over a year).
Oracle: `tests/oracle_comet.rs` (`#[ignore]`), rungs 1-6 above.
Realdata: none from the user (no comet frames). `realdata_comet_synthetic_on_m101`: inject the `synth::comet_sequence` comet into 6 registered M101 R frames (read-only), align, check the comet's integrated peak is >= 5x the unaligned stack's peak and star trails appear in the stack.

## 7. Part A: engine deliverables
`src/comet.rs`, `src/larson.rs`, `src/ephem/{mod,elements,horizons,planets}.rs`, `tests/oracle_comet.rs`, `tests/fixtures/horizons_*.txt`, `tests/tools/make_planets_subset.rs`, `research/oracle/comet.md`. Lines for the controller in `src/lib.rs`: `pub mod comet; pub mod larson; pub mod ephem;`. Optional Cargo feature `net`.

## 8. Part B: GUI, SPEC, ROADMAP
- Cards: "Align on comet" in **Stack** after the star-aligned stack (needs a frame list: reuse the Stack step file list, require DATE-OBS), "Enhance coma (Larson-Sekanina)" in **Finish**.
- Align card: beginner control = "Click the nucleus on the first frame, then on the last frame" (two click captures on the canvas, snap with `refine_centroid`); primary button "Align on comet". Advanced: extra fixed frames, reference frame, PSF centroid toggle, interpolation, clamp, subtract operand file with type/linear fit/normalize, path mask output, prefix/postfix. Hint: "Frames must already be star-aligned. Needs DATE-OBS on every frame."
- Ephemeris helper (inside Advanced): "Predict motion" with comet name or pasted elements, shows apparent rate (arcsec/hour, px/hour given plate scale) and, online, a "Check with Horizons" button. Hint explains it is a sanity check only.
- Larson-Sekanina: beginner control = Strength (maps to `amount`), primary button "Enhance coma". Linear or non-linear: works on either; hint recommends a stretched, comet-aligned stack.
- SPEC.md: new section "Comet alignment and Larson-Sekanina" after Integration; "Ephemerides" subsection stating the two-body limit.
- ROADMAP: #26 done with the oracle result; #37 "Kepler + Horizons, N-body deferred".
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] `cargo test --release` passes with the new tests; Windows check warning-free (feature `net` off by default and also compiles on).
- [ ] Rung 1 max abs diff < 1e-3 vs PixInsight (or documented measured deviation).
- [ ] Rung 2 centroid disagreement <= 0.15 px rms.
- [ ] Larson-Sekanina oracle residual < 1e-2 relative after parameter semantics are resolved; unresolved ones listed in `research/oracle/comet.md`.
- [ ] Ephemeris tolerances in section 5 rung 7 met on stored Horizons fixtures.
- [ ] No panic on NaN, 1x1, mono and RGB, missing times.
- [ ] GUI click-through recorded: two clicks, align, view stack, Larson-Sekanina on stack.
- [ ] Performance budget met.

## 10. Risks and open questions
- **User decision:** is the offline/online ephemeris scope (Kepler + Horizons) acceptable versus a full N-body integrator? Recommended: yes.
- **User decision:** bundle a DE440 subset (licence check) or require the user to download it. Recommended: bundle only after the JPL terms are confirmed; otherwise first-use download with a clear message.
- **User decision (resolved, RECONCILE §5):** `ureq` rejected; curl via `catalog::net::get` or paste/open files only.
- No comet frames in the user's datasets; testing relies on `synth::comet_sequence` synthetic comets, so real-world robustness (twilight sky, saturated nucleus) is untested until the user supplies data.
- Larson-Sekanina semantics have no local doc; risk of a second iteration after the oracle.
- Two-body error for comets with large non-gravitational terms or planetary encounters can reach arcminutes; the GUI must show "approximate" and never auto-apply positions without the user's clicks.
