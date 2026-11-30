# Reconciliation of P01–P25 (2026-11-29)

**Inputs:** README, RULES, DECISIONS, TEMPLATE, the final reqs P01–P25 (P10/P11 re-read after the 13:21 update) and the controller ledger.

**Where this applies:**
- Where a package and this file disagree, this file wins until §7 has been applied.
- Ledger rulings are taken as given.
- Coordinator rulings (a)–(e) are folded in, marked **[R-a]** … **[R-e]**.

**Status words:**
- **MATCH:** the consumer's assumption equals the producer's §4.
- **MISMATCH:** they differ; the resolution is the one signature both must use.
- **NONE-STATED:** the consumer depends on the producer but writes no signature; §7 tells it what to cite.

**Count:** 45 contracts. 12 MATCH, 24 MISMATCH, 9 NONE-STATED.

---

## 1. Interface contracts

### 1a. `src/astrometry/` (P10) and `src/catalog/` (P11)
Paths:
- P11 lives at `src/catalog/`, so the module is `crate::catalog`. It is **not** `astrometry::catalog`, as the brief, P12 and P13 assumed.
- `ConeFn` is defined in P10: `pub type ConeFn<'a> = dyn FnMut(f64, f64, f64, f32) -> Result<Vec<crate::catalog::Star>, String> + 'a`.

| # | Producer → consumer | Producer promises (§4) | Consumer assumed | Status | Resolution (the single signature) |
|---|---|---|---|---|---|
| 1 | P10 → P12 | `Wcs{proj, crval:[f64;2], crpix:[f64;2], cd, …}`; `center(&self,w,h)->Option<(f64,f64)>`; `solve(img,&Hints,&SolveParams,Option<&blind::Index>,&mut ConeFn,progress)->Result<(Wcs,Report),String>` | `center()->(f64,f64)`; `SolveHints{ra,dec,scale_arcsec,radius_deg}`; `solve(img,&SolveHints)->Result<Wcs,String>` | MISMATCH | Use P10's signatures exactly (`Hints`, `SolveParams`, six-argument `solve` returning `(Wcs, Report)`, `center() -> Option`). When P12 solves an unsolved image, it calls `solve` as in P10's §4.1 note, with the cone closure built from `store.cone(…, consent, progress)`. |
| 2 | P10 → P13 | `Wcs::linear(proj, crval:[f64;2], crpix:[f64;2], cd:[[f64;2];2])`; `flipped()` | `Wcs::linear(proj, center, scale_arcsec, rotation_deg, w, h, flip)`; `is_flipped()` | MISMATCH | P10 adds `pub fn from_center(proj: Projection, center: (f64, f64), scale_arcsec: f64, rotation_deg: f64, w: usize, h: usize, flipped: bool) -> Wcs`, using the same rotation and parity convention as `rotation_deg()`/`flipped()`. `linear` keeps P10's form. The name is `flipped()`. |
| 3 | P10 → P14 | as row 2; `to_keywords(&self, height: usize)`; tuples are arrays; no `without_distortion` | `linear(…7 args)`, `without_distortion()`, `to_keywords()` with no height, `crval: (f64,f64)`, `is_flipped`, `solve(img,&SolveHints)` | MISMATCH | `from_center` (row 2). P10 adds `pub fn without_distortion(&self) -> Wcs` (clone with `distortion = None`). `to_keywords(height)`. `[f64;2]` fields. `flipped()`. `solve` as in row 1. |
| 4 | P10 → P15 | `wcs_of`, `Wcs::scale_arcsec`, `Wcs::radius_deg(w,h)` | same | MATCH | — |
| 5 | P10 → P17 | — | nothing stated (pixel-only comet track) | NONE-STATED | Ephemeris-to-pixel overlay, if wanted: `wcs_of(img)?.sky_to_pix(ra, dec)`. Otherwise P17 has no P10 dependency; drop it from the brief's list. |
| 6 | P10 → P18 | — | "optional P10/P11/P12"; own `Catalog` trait | NONE-STATED | v1 has none. Catalogue zero points later use `wcs_of` + `ConeFn` (row 13). |
| 7 | P10 → P21c/d | `Wcs`, `Projection` | `StarGen{wcs: Wcs}`, `Chart{projection: Projection}` | MATCH | — |
| 8 | P10 & P14 → P15 (`reproject`) | P10: `astrometry::reproject(img,&from,&to,w,h,stack::Interp)->Result<Image,String>`. P14: `mosaic::reproject(img,&src,&dst,w,h,stack::Interp)` | P15: `mosaic::reproject` | MISMATCH (two owners) | **P10 owns `astrometry::reproject`** (wave 3, NaN no-data). P14 keeps `reproject_bbox` and its 16 px grid-mapping speed-up in `mosaic.rs`, on top of `interp::Plane`. P15 calls `astrometry::reproject`. |
| 9 | P11 → P10 | `catalog::{Star, BrightStar, propagate, cone_from, Store::bright_sky}` | same, final text | MATCH | — |
| 10 | P11 → P12 | `Store::{cone, xp_spectra(&[u64]), synth_phot(&[u64])->Vec<Option<[f32;8]>>}` with `&mut dyn Consent` and progress | free functions `astrometry::catalog::{cone, xp_spectrum(id), synth_phot(id)->[f32;3]}`, `CatStar` | MISMATCH | **[R-b]** P12 calls the `Store` methods directly, passing the consent argument (signatures below). Tests use a `Store` filled with synthetic tiles ([R-e]). `CatStar` → `catalog::Star`. GSPC indices: B = 1, V = 2, r = 6. |
| 11 | P11 → P13 | `Store::cone`; no bright-star API (P11 §3 defers BSC: "P13 adds it as a `Store` layer") | `astrometry::catalog::cone(...)->Vec<CatStar>`; `bright_stars(...)->Vec<NamedStar>` | MISMATCH | Faint stars: `store.cone(…, consent, progress)`. Named bright stars follow the ledger ruling (**P11 owns star data**). P11 adds the struct and method below, with the BSC licence check done in P11. P13 owns only non-stellar objects and constellations. |
| 12 | P11 → P21c/d | `catalog::Star` | undefined `CatalogStar`, `cat: &dyn Catalog` | MISMATCH | `render(g: &StarGen, stars: &[catalog::Star])`; `guide_stars_in(tile, g, cone: &mut astrometry::ConeFn, mag_limit)`. |
| 13 | P11 → P18 | — | own `Catalog` trait + `ManualCatalog` | NONE-STATED | Keep `ManualCatalog`. The Gaia implementation, when added, wraps `&mut astrometry::ConeFn`. No new trait in P11. |
| 14 | P11 → P15 (D-2 hips2fits) | nothing (neither P11 nor P15 mentions HiPS) | DECISIONS D-2: "P11 data manager: HiPS/hips2fits client, cache, licence metadata" | MISMATCH (missing producer) | P11 adds `Scope::Surveys` and the method below. It returns the cutout with its WCS in `Image.keywords`, read by `astrometry::wcs_of`. |

Row 10 resolution (P12):
```rust
pub fn calibrate(img: &Image, wcs: &astrometry::Wcs, p: &Params, store: &mut catalog::Store,
                 consent: &mut dyn catalog::Consent, progress: &progress::Progress) -> Result<(Image, Report), String>;
pub fn pcc(img: &Image, wcs: &astrometry::Wcs, p: &Params, store: &mut catalog::Store,
           consent: &mut dyn catalog::Consent, progress: &progress::Progress) -> Result<(Image, Report), String>;
```

Row 11 resolution (P11):
```rust
#[derive(Clone, Debug)] pub struct NamedStar { pub name: String, pub ra: f64, pub dec: f64, pub v: f32, pub b_v: f32 }
impl Store { pub fn bright_stars(&mut self, ra: f64, dec: f64, radius_deg: f64, v_max: f32,
                                 consent: &mut dyn Consent, progress: &progress::Progress) -> Result<Vec<NamedStar>, String>; }
```

Row 14 method (P11):
```rust
pub fn hips_cutout(&mut self, survey: &str /* e.g. "CDS/P/DSS2/color" */, ra: f64, dec: f64, fov_deg: f64,
                   w: usize, h: usize, rotation_deg: f64, consent: &mut dyn Consent,
                   progress: &progress::Progress) -> Result<(Image, String /* licence + attribution */), String>
```

### 1b. Interpolation, registration and integration (P02, P08, P09)

| # | Producer → consumer | Producer promises | Consumer assumed | Status | Resolution |
|---|---|---|---|---|---|
| 15 | P02 `interp` → P08 | `interp::{Algo, InterpOpts, Plane, transform, resolve_auto}` | the same, plus an additive `Algo::Lanczos5` and `resolve_auto_registration` | MATCH | P08 edits P02's file, so P08 Part A starts after P02 Part A merges. Fix P08's "Depends on: none". |
| 16 | P02 `interp` → P14 | as row 15 | extract `pub(crate) fn sample(plane,w,h,sx,sy,interp)` out of `stack::warp` (it edits `stack.rs`) | MISMATCH | P14 uses `interp::Plane::new(p, w, h, interp.algo(), &opts, radii).sample(x, y)`. **No `stack.rs` edit.** P08 deletes `kernel`/`sinc` anyway. |
| 17 | P02 `interp` → P06 | — | drizzle uses `Transform::map`, debayer has no interpolation | NONE-STATED | Not a real dependency. Drop P06 from the brief's interp list. |
| 18 | P02/P08 `interp` → P07 (MURE) | `interp::Algo` (incl. `Lanczos5` from P08) | its own `enum RegInterp {…}`; header says "P08's src/interp.rs" | MISMATCH | Delete `RegInterp`. Use `pub fn variance_scaling(algo: interp::Algo, max_scale: usize) -> Vec<f32>`, with the `REGINTRP` value parsed into `interp::Algo` (row 25). |
| 19 | P08 `stack.rs` → P06 | `Transform`/`register` unchanged; `warp_with`; `Distortion::invert(&self, &Transform) -> Distortion` | `Transform::map` made `pub` by P06/the controller | MISMATCH (who edits `stack.rs`) | **P08 Part A** makes it `pub fn map(&self, x: f64, y: f64) -> (f64, f64)`. P06 makes no `stack.rs` edit. The rest matches. |
| 20 | P08 `stack::Interp` → P10, P14, P17, P19 | `enum Interp { Bilinear, Bicubic, Lanczos3, + new }` + `fn algo()` | `stack::Interp` with the three old names | MATCH | — |
| 21 | P08 → P09 M5 | `warp_with(img, &t, d, out_w, out_h, &opts, algo)` | same | MATCH | — |
| 22 | P08 → P10 | `stack::{Star, Transform, register, detect_stars, RegParams}` unchanged | same | MATCH | — |
| 23 | P09 → P06 | `Output { image, reject_low, reject_high, stats: IntegrationStats{out_min, out_max, pedestal_added, …} }` | `Output.rescale: Option<(f32, f32)>` | MISMATCH | P09 adds `IntegrationStats.rescale: Option<(f32, f32)>`: the (lo, hi) mapped to [0,1], `None` when no rescale. P06 reads `out.stats.rescale` and `out.stats.pedestal_added`. |
| 24 | P09 → P06 | `normalization()` reworked ("estimator switch; returns stats"), private | `fn normalization(frames, n)` made `pub(crate)` with no logic change | MISMATCH | P09 exposes `pub(crate) fn normalization(frames: &[Image], p: &Params) -> Vec<Vec<(f32, f32, f32)>>` (per frame, per channel: off, fac, add). **P06 makes no `integrate.rs` edit.** |
| 25 | P09 → P07 | `REGINTRP` = `stack::Interp` Debug name, upper case, ≤ 8 chars; `NCOMBINE` | reads `REGINTRP`/`NCOMBINE` | MATCH | P07b holds the name → `interp::Algo` table. |
| 26 | P09 `runlog` ↔ P23 `diagnostics` | P09: `runlog::{RunLog, Event, analyze, to_markdown, frames_csv}` + JSONL emission in `batch.rs` | P23: `diagnostics::{RunRecord, parse_log, abnormal, …}` + its own `batch.rs` hook (`log_record` / `record_path`) | MISMATCH (both own the analysis and the hook) | **P09 owns** `runlog::{RunLog, Event}` and the only `batch.rs` emission, to `<out>/logs/<UTC>.jsonl`. **P23 owns** the analysis: `pub fn read_runlog(path: &Path) -> Result<RunRecord, String>`, with `parse_log` as the fallback. P09 M6b (`analyze`, `to_markdown`, `frames_csv`) is dropped. P23's `batch.rs` edit shrinks to `RunOptions.name_template`. |

### 1c. File export and colour management (P05a, P20)

| # | Producer → consumer | Producer promises | Consumer assumed | Status | Resolution |
|---|---|---|---|---|---|
| 27 | P05a → P16 | `fits_write::write_fits(img, &Path, FitsBitpix::F32)`; `raster::write_tiff(img, &Path, &ExportOptions)` | `io::write_fits`, "a TIFF writer" | MISMATCH (path) | Use the producer's paths. |
| 28 | P05a → P13 | `raster::write_png(img, &Path, &ExportOptions)` | `io::write_png` "if it exists", else its own 20-line writer and a direct `png` dependency | MISMATCH | Call `raster::write_png`. P05a lands in wave 1, so P13 has no own writer and no `png` dependency. |
| 29 | P05a ↔ P20 | `ExportOptions` has no ICC slot; "ICC profiles go to P20" | P20 supplies `jpeg_app2_segments`, `png_iccp_chunk_data` and `tiff_icc_tag`; "P05 calls them" | MISMATCH | P05a adds `pub icc: Option<std::sync::Arc<Vec<u8>>>` (default `None`) to `ExportOptions`. P05a writes it through the encoders it already uses (`png` iCCP, `image` JPEG `set_icc_profile`, `tiff` tag 34675). P20 drops the three container helpers, keeps `extract_from_{jpeg,png,tiff}`, and fills `icc` from `Image.icc`. |
| 30 | P05a → P17, P19 | — | "P05 for write-out/file helpers" | NONE-STATED | No P05 call is needed. Remove it from both headers. |
| 31 | P20 `Image.icc` → every `Image{…}` site, `io.rs` | §7: the controller adds the field. §10: "keyword fallback recommended" | — | MISMATCH (P20 contradicts itself) | Controller **W6-pre**, before P20 Part A: add a stub `src/icc.rs` holding P20's frozen `Profile` struct and `pub mod icc;`, then the field `pub icc: Option<crate::icc::Profile>` (`None` in `Image::new` and at every `Image { … }` literal; 24 today, re-count at W6-pre). P20 Part A fills in the stub. No keyword fallback, because base64 in keywords would leak into FITS/XISF output. |

### 1d. Platform: progress, ops registry, workflows (P25a, P22)

| # | Producer → consumer | Producer promises | Consumer assumed | Status | Resolution |
|---|---|---|---|---|---|
| 32 | P25a `progress` → every engine function that can exceed 0.5 s | `progress::Progress { new, none, cancel, cancelled, check()->Result<(),String>, set(frac,&str), set_text, get }` | P07: `&mut dyn FnMut(f32)` + `&AtomicBool`. P09: `&AtomicBool`. P10: `&mut dyn FnMut(String)->bool`. P11: own `catalog::Progress` struct. P12, P14: `&mut dyn FnMut(String)`. P16: own `ml::Progress` + `&AtomicBool`. P05b `ser::extract_frames`: `&AtomicBool` | MISMATCH | One convention: the last argument is `progress: &crate::progress::Progress`. Loops call `progress.check()?` at least every 100 ms and report with `progress.set(frac, text)`. Delete `catalog::Progress` and `ml::Progress`; P11 puts bytes and rows in the text. `ConeFn` stays a closure. Add this rule to RULES.md (P25 §10 wording). |
| 33 | P22-A0 `ops` + P25a `apply_async` → Part B of every package with an image-editing card | `ops::Op` + `run/label/stretches/maskable/linear_only`; "every later package adds its own variant in its Part B" | P01–P21 §8 never mention `ops.rs` or `apply_async` | MISMATCH (unstated) | Each Part B adds `Op::<Tool>(<Params>)` with all five arms, text (de)serialisation and a round-trip test line, and calls `self.apply_async(Op::…)`. Exempt: batch/stack-only packages (P06 drizzle, P08, P09) and non-edit tools (P11 data manager, P10 solve, which only writes keywords; P13 export/chart, P21b–d, P23). Their long work still uses `apply_async`-style jobs with `Progress`. |
| 34 | P25a → P22, P23, P24 | `progress::Progress` | `&Progress` | MATCH | — |
| 35 | P22-A0 → P25a Part B | `op.run(&src, &p) -> Result<OpOutput, String>` | same | MATCH | — |
| 36 | P22 A1 → P23 | `workflow::run_files(w, inputs, out_dir, suffix, p, log)` | same (`run` subcommand) | MATCH | — |

### 1e. Test support and shared science helpers

| # | Producer → consumer | Producer promises | Consumer assumed | Status | Resolution |
|---|---|---|---|---|---|
| 37 | P21a `synth` → test suites (P06, P08, P09, P10, P12, P17, P18, P19) | `synth::{render, render_stars, dithered_sequence, with_defects, comet_sequence, with_trail, hdr_pair, bayer_mosaic, blackbody_pair}` | "P21 synthetic fields/fixture" with no names; P10 and P12 render their own catalogue stars | NONE-STATED | Each suite cites the function it uses (§7). Catalogue renders before P21c: project with `Wcs::sky_to_pix`, then call `synth::render_stars(w, h, &[TrueStar], Profile)`. |
| 38 | P07 noise estimators → P16, P18 | `tgv::noise_model(img, deep_sky) -> NoiseModel`; existing `denoise` k-sigma | P16: nothing. P18: its own MAD background | NONE-STATED | No new contract. P18 keeps the MAD σ (`crate::median_sigma`). A shared noise API waits for a real second caller. |
| 39 | P07 ↔ P18 `src/b3e.rs` | P07: `b3e::{B3Params, apply}`. P18: `b3e::{B3eParams, estimate}` | both create `src/b3e.rs` | MISMATCH (double definition) | **P18 owns** `src/b3e.rs` with P18's API. P07 deletes M5 and `pub mod b3e`. |
| 40 | P07a MMT → P04 MAS | `denoise::median_transform(p, w, h, n, t, mw_threshold, scale_delta)` | P04 uses a binned-median approximation now (ledger ruling) | NONE-STATED | P04 swaps to `median_transform` in a follow-up after P07a. |
| 41 | P12 `psf` → P18, P15 | `psf::{fit, flux_fwtm, PsfKind, PsfFit}` ("P18 will reuse") | P18 uses `deconv::estimate_psf`/`grade`. P15 optional | MISMATCH | P18 uses `psf::fit` and `psf::flux_fwtm` for PSF-fit photometry; its aperture path stays its own. P15 stays optional. |
| 42 | P12 → P15 | `spcc::repeated_median(&[(f64, f64)]) -> Option<(f64, f64)>` | same | MATCH | — |
| 43 | P14 ↔ P21d `plan_tiles` | P14: `mosaic::plan_tiles(center, pa_deg, fov_deg, overlap, left, right, up, down) -> Vec<(f64, f64, f64)>` | P21d: its own `plan_tiles(&Train, &Plan) -> Result<Vec<Tile>, String>` | MISMATCH (double) | P14 owns the geometry. P21d's `mosaic_plan::plan` turns `Train` into a field of view and calls `mosaic::plan_tiles`, then builds the `Tile` corners from a per-tile `Wcs::from_center`. |
| 44 | P13 → P21d (chart drawing and data) | `annotate::{Item, to_svg}`, `skydata::{constellation_lines, constellation_borders}` | P21d plans its own SVG and constellation data | NONE-STATED | P21d reuses `annotate::to_svg` and `skydata`. The constellation-figure decision is shared (§6 #17). |
| 45 | P02 geometry ↔ P10 WCS update **[R-a]** | P10: `Wcs::{cropped, transformed}`, `set_wcs`, `WCS_KEYS` | P02 §4: "Crop keeps them, but shifts CRPIX if present"; strips WCS on interpolating ops | MISMATCH | P02 Part A (wave 1, no astrometry yet) **strips** WCS keys on every geometry op and never shifts CRPIX. It also exposes OLD→NEW maps (below). P10 Part B replaces the stripping with `wcs_of → cropped/transformed → set_wcs`. |

Row 45: the OLD→NEW maps P02 exposes.
```rust
pub fn rotate_transform(w: usize, h: usize, angle_deg: f64, clockwise: bool) -> (stack::Transform, usize, usize);
pub fn fast_rotate_transform(w: usize, h: usize, m: FastRot) -> stack::Transform;
pub fn resample_transform(w: usize, h: usize, out_w: usize, out_h: usize) -> stack::Transform;
pub fn crop_box_transform(b: &CropBox) -> stack::Transform;
```

---

## 2. Shared-file edit schedule (in run order; → = strictly after)

| File | Packages, in order |
|---|---|
| `src/io.rs` | W-pre (P05: `fits_cards`, `card`, `carried`, `xml_escape` → `pub(crate)`) → P05a wiring (tif/png/jpg arms) → P05b wiring (ser/fz arms, tile-FITS, XISF decompress) → P05c wiring (dng/arw/raf/nef) → P10 Part B (XISF WCS properties write/read) → W6-pre (`Image.icc`, `icc: None` literals) → P20 Part B (XISF `ICCProfile`; `extract_from_*` on load) |
| `src/stack.rs` | P08 Part A only (interp migration, `Transform::map` pub, `warp_with`, `register_distorted`) → P24 Part B (GPU dispatch). **P06 and P14 make no edit** (rows 16, 19). |
| `src/batch.rs` | P08 (registration block, about 15 lines) → P09 (all of its `batch.rs` work after P08 merges: M5 resume and mixed sizes, M6a runlog, M7 FastIntegration batching, `REGINTRP`, `impl Default for RunOptions`) → P06 (drizzle fields, `Plan::drizzle_*`) → P07b Part B (`pattern: Option<LpsParams>`) → P10 Part B **[R-c]** (master keeps RA, DEC, OBJCTRA, OBJCTDEC, FOCALLEN, XPIXSZ, YPIXSZ, X/YBINNING, DATE-OBS from the first light, DATE-END from the last) → P23 Part B (`RunOptions.name_template` only) |
| `src/integrate.rs` | P09 (incl. `pub(crate) normalization(frames, &Params)`, `stats.rescale`) → P24 Part B. **P06 makes no edit.** |
| `src/color.rs` | W1-T (controller, wave 0.5: `srgb_to_linear`, `linear_to_srgb`, `rgb_to_lab`, `lab_to_rgb`, `align_to`) → P02 Part B (`combine` → `geometry::auto_crop_bounds`; re-baseline `combine_aligns_channels_and_adds_ha`) |
| `src/deconv.rs` | W1-T (`nodata_mask`) → P25a Part B (progress/cancel retrofit, the template) → P24 Part B |
| `src/denoise.rs` | P25a Part B (progress retrofit) → P07a Part A (MMT items) → P24 Part B |
| `src/edit.rs` (extra) | P10 Part B (`crop` → `Wcs::cropped`) → P25b Part B (`History::peek_undo`) → P22 A1 Part B (`History<M>`; keeps `peek_undo`) |
| `src/cr2.rs` (extra) | P00 merge → W-pre (P05c helpers → `pub(crate)`) |
| `src/lib.rs` | Controller only, in wave order: `pub mod` lines per package (wave 0.5 first: `progress`, `ops`, `synth`). W6-pre adds `pub mod icc;` (stub) and the `Image.icc` field. |
| `src/main.rs` | **0.5:** P25a Part B (`edit_job`, `apply_async`, `poll_worker`) → P22-A0 Part B (22 call sites → `Op`). **1:** P05a Part B (Save as… dispatch) first, then the other wave-1 Part Bs. **2:** P09 merge (the controller turns the `RunOptions` literal at `main.rs:341` into `..Default::default()`, so **P06 makes no `main.rs` edit**) → wave-2 Part Bs. **3–6:** Part Bs in the `steps.rs` order. **7:** P25b Part B → P22 A1 Part B (`History<Entry>`, `mask_spec`) → P23 → P24. |
| `src/gui/steps.rs` | Part B, serial: **0.5:** P25a → P22-A0 → P21a (dev item). **1:** P05a → P02 → P01 → P03 → P04 → P13-T → P05b → P05c. **2:** P09 → P08 → P07a → P06 → P07b. **3:** P11 → P10. **4:** P12 → P13 → P14 → P15. **5:** P16. **6:** P18 → P17 → P20 → P21b → P21c → P21d → P08F. **7:** P25b → P19 → P22 A1 → P23 → P24. |
| `src/gui/mod.rs` | P25a Part B (status-bar progress and Cancel) → P21a Part B (Help › Create test image) → P04 Part B (`STRETCHING` list; GHS pick-SP input) → P05a Part B ("Save as…") → P11 Part B (Settings › Star catalogue) → P20 Part B (wave 6: profile chip, preview transform) → P25b Part B (wave 7: zoom/pan, Compare, Settings popover) → P19 Part B (brush canvas) → P24 Part B (GPU row in Settings) |
| `Cargo.toml` | P05a (`image`, `tiff`, `png`, `flate2`) → P13-T (`ab_glyph`) → P05b (`ruzstd` if D2) → P16 (`tract-onnx` optional, `sha2`, features `ml-tract`/`ml-ort`) → P20 (`moxcms`) → P23 (`regex`, `default-run = "darkfield"`) → P24 (`wgpu = "=30.0.2"`, `pollster`, feature `gpu`). One merged `[features] default = ["ml-tract", "gpu"]`. |
| `SPEC.md` | Every Part B, in the `steps.rs` order. Each section is labelled doc / [oracle] / design choice. |
| `ROADMAP.md` | Every Part B, in the `steps.rs` order. Plus controller fixes: XISF SHA-3 note (Rev 1); #29 reworded "saved workflows; scripting deferred" (if §6 #23 = yes); #42 → P02; #43 → P23; orphan list (§4). |

---

## 3. Final wave plan

**Rule:** inside a wave, Part A runs concurrently except where an arrow says otherwise. Part B is serial, in the listed order.

| Wave | Part A (∥ = concurrent) | Part B order | Effort |
|---|---|---|---|
| **0.5 foundation** | Controller first: **W1-T**, **W-pre** (P05 `io.rs` visibility; `cr2.rs` part after P00). Then **P25a** ∥ **P22-A0** (codes against P25a's frozen `Progress`; merged after P25a) ∥ **P21a** | P25a → P22-A0 → P21a | W1-T S, W-pre S, P25a M, P22-A0 M, P21a S |
| **1 finishing tools** | P01 ∥ P02 ∥ P03 ∥ P04 ∥ P05a ∥ P05b ∥ P05c (needs P00 merged) ∥ **P13-T** (text tool). The P05 `io.rs` arms are merged serially by the controller. | P05a → P02 → P01 → P03 → P04 → P13-T → P05b → P05c | P01 M, P02 M, P03 M, P04 M (L if MAS parity), P05a S–M, P05b M, P05c M, P13-T S (estimate) |
| **2 engine upgrades** | P08 ∥ P09 (M1–M4 in `integrate.rs`/new files) ∥ P07a. P09's `batch.rs` milestones (M5, M6a, M7, `REGINTRP`) → after P08 merges. **P06 → after P08 and P09 merge.** P07b → after P08 (`Lanczos5`) and P09 (`REGINTRP`) merge. | P09 → P08 → P07a → P06 → P07b | P08 L, P09 L, P07a M (estimate), P07b M (estimate), P06 M |
| **3 astrometry base** | P11 ∥ P10a. P10b ∥ P11 against P11's frozen API (synthetic catalogues; **[R-e]** no Gaia data in CI). P11 also adds `hips_cutout` (row 14) and `bright_stars` (row 11). | P11 → P10 (incl. the [R-c] `batch.rs` edit and the [R-a] geometry wiring) | P11 M, P10a S–M, P10b L |
| **4 astrometry consumers** | P12 ∥ P13 ∥ P14. P15 → after P14 Part A and P12 `psf.rs`. | P12 → P13 → P14 → P15 | P12 L, P13 M–L, P14 L (incl. **[R-d]** mosaic-mode AstrometricRegistration), P15 M |
| **5 ML** | P16. P16T only after D4. | P16 | P16 M, P16T L (gated) |
| **6 specialist** | Controller **W6-pre** (`Image.icc`) first. Then P17 ∥ P18 ∥ P19 ∥ P20 ∥ P21b ∥ P21c ∥ P21d ∥ P08F. | P18 → P17 → P20 → P21b → P21c → P21d → P08F. **P19 Part B moves to wave 7, after P25b.** | P17 M, P18 L, P19 M–L, P20 M, P21b M, P21c M, P21d M, P08F L (estimate) |
| **7 platform** | P25b ∥ P22 A1 ∥ P23 (its `run` subcommand unblocks when A1 merges) ∥ P24 rung 0 | P25b → P19 → P22 A1 → P23 → P24 (only if rung 0 is a go) | P25b M, P22 A1 M, P23 M, P24 L (gated) |
| deferred | P05d (CR3, compressed RAF); #40 INDI (out of scope); orphans (§4) unless P26 is approved | — | — |

**Split rulings:**

| Split | Ruling | Reason |
|---|---|---|
| P05a/b/c/d | accept a/b/c; **P05d deferred** | The slices share only the controller-merged `io.rs` arms. CR3 needs undocumented crx. |
| P07a/b | accept; B3E → P18 | The milestones are independent. P07b needs P08/P09 outputs; P07a does not. |
| P08F | accept, wave 6 | FeatureRegistration is about 2–3 weeks and blocks nothing (ledger). |
| P10a/b | accept | P10a's API unblocks P12–P14 while P10b's solver is built. |
| P13-T → wave 1 | accept, **only with `text_burn` moved to `text.rs`** | `annotate.rs` imports `astrometry::Wcs`, which doesn't exist in wave 1. |
| P16/P16T | accept; P16T gated on D4 | Training needs days of compute and a hosting decision. |
| P21a/b/c/d | accept; P21a → 0.5 | Shared test truth is needed from wave 1 on. c/d need P10/P11. |
| P22-A0 → 0.5 | accept | Every Part B adds an `Op` (row 33). |
| P25a/b | accept; P25a → 0.5 (first) | No Part B should land on the synchronous `apply`. |
| W1-T → 0.5 | accept | It keeps P01–P04 Part A to new files only. |
| P12 A1/A2, P18 A/B | keep one agent each | These are sequential milestones, not parallel work. |

---

## 4. Ownership table (open ROADMAP items)

| # | Owner | Notes |
|---|---|---|
| #1 rest | P15 owns the ROADMAP line (MGC reference mode + hips2fits); P16 contributes GraXpert-style ML | **Split owner** (resolved as stated). **ORPHAN:** DBE-style user-placed samples |
| #2 rest | P04 | — |
| #3 rest | — | **ORPHAN:** ColorCalibration structure detection, SCNR mask methods |
| #4 rest | P03 | LRGBCombination, ChannelExtraction |
| #5 rest | — | **ORPHAN:** PixelMath variables and multi-statement expressions |
| #6 rest | P25b | previews, before/after, recent files, drag-drop, thumbnails |
| #7 rest | — | **ORPHAN:** StarMask multiscale, MorphologicalTransformation tool, mask painting, multiple masks. Mask blur is partly P01 Convolution. |
| #8 rest | P02 | — |
| #9 rest | — | **ORPHAN:** PSFSW/PSF SNR weights, approval expressions (P09 lists them as Out) |
| #10 rest | P09 (resume, mixed sizes; M7 batched integration covers streaming) | **ORPHAN:** dark-flats |
| #11 rest | P09 | **ORPHAN:** adaptive normalisation (P09 lists it as Out), LN `.xnml`, multiscale scale evaluation, local scale corrections |
| #12 rest | P08; P08F (FeatureRegistration) | — |
| #13 rest | P07b (LinearDefectDetection via #47) | **ORPHAN:** DefectMap, Sigma/Qty dark thresholds |
| #14 | P06 | — |
| #15 rest | P07a (MMT, median-wavelet, TGV, MLT residual bias in the API, k-sigma units per P07 M-R2) | MLT deringing is not claimed (P01 defers HDRMT/USM deringing too): **ORPHAN**, minor |
| #16 rest | — | **ORPHAN:** FFT deconvolution, external/motion PSF |
| #17 | P03 | — |
| #18 rest | P05a/b/c (P00 = CR2) | P05d deferred |
| #19 | P01 | — |
| #19b, #19c | P19 | — |
| #19d rest (starless) | P16 | — |
| #20 | P16 (+P16T) | — |
| #21 | P10 | **Double owner (README: P10, P11).** P10 owns the ROADMAP line; P11 is a contributor. |
| #22 | P12 | — |
| #23 | P13 | — |
| #24 | P14 | incl. mosaic-mode AstrometricRegistration [R-d] |
| #25 | P06 | — |
| #26 | P17 | — |
| #27 | P18 | — |
| #28 | P20 | — |
| #29 | P22 | — |
| #30 | P24 | — |
| #31 | P21a | P21c for CatalogStarGenerator |
| #32 | P04 | — |
| #33 | P12 | — |
| #34 | P07b | **Double owner (P07 + P18).** MureDenoise → P07b; the B3Estimator half is counted under #45. |
| #35 | P03 | — |
| #36 | P18 | — |
| #37 | P17 | — |
| #38 | P21d | P14 provides `plan_tiles` |
| #39 | P21b | — |
| #40 | out of scope | — |
| #41 | P23 | — |
| #42 | P02 | **Double owner (README: P08).** P08 is a consumer that adds `Lanczos5`. |
| #43 | P23 | **Double owner (P09, P23).** P09 only emits the log (row 26). |
| #44 | P13 (P13-T) | — |
| #45 | P18 | incl. B3E |
| #46 | P13 | — |
| #47 | P07b | — |

**Orphans (10 groups):**
- #1 DBE samples
- #3 rest
- #5 rest
- #7 rest
- #9 rest
- #10 dark-flats
- #11 adaptive normalisation and LN extras
- #13 DefectMap/Sigma-Qty
- #15 MLT deringing
- #16 rest

Proposal (§6 #26): one **P26 "classic leftovers"** package, wave 6, M: DBE samples, dark-flats, StarMask multiscale + MorphologicalTransformation, DefectMap. Record the rest as "deferred" in ROADMAP.

**Double or split owners (5), each resolved above:** #1, #21, #34, #42, #43.

---

## 5. Dependency decisions

"In lock" is `grep -c '^name = "X"' Cargo.lock`. Licences from the local registry were read from Cargo.toml; the rest are "per package, unverified".

| Crate | Asked by | Licence | Pure Rust | In lock | Recommendation |
|---|---|---|---|---|---|
| `image` 0.25.10 (`png`, `jpeg`, `tiff` features) | P05a | MIT/Apache-2.0 (per package) | yes | 1 | **Accept** (wave 1). No new crates. |
| `tiff` 0.11.3 | P05a | MIT (per package) | yes | 1 | **Accept** |
| `png` 0.18.1 | P05a (P13) | MIT/Apache-2.0 (per package) | yes | 1 | **Accept for P05a only**; P13 drops it (row 28) |
| `flate2` 1.1.11 | P05a | MIT/Apache-2.0 (per package) | yes (miniz_oxide backend) | 1 | **Accept**. It is the single deflate dependency; P13 and P20 use it. |
| `miniz_oxide` | P13, P20 | MIT/Zlib/Apache (per package) | yes | 2 (two versions) | **Reject as a direct dependency**: use `flate2` |
| `ruzstd` | P05b | MIT (per package, unverified) | yes | 0 | **Accept** (D2) for XISF zstd |
| `sha1` | P05b | MIT/Apache (unverified) | yes | 0 | **Defer** (XISF checksums logged "not verified") |
| `sha2` 0.10.9 | P16 (P05b) | MIT/Apache-2.0 (registry) | yes | 0 | **Accept with P16** (model checksums); P05b may reuse it |
| `ab_glyph` 0.2.32 | P13 | MIT/Apache (per package, unverified) | yes | 1 | **Accept** (wave 1, P13-T) |
| `moxcms` 0.8.1 | P20 | BSD-3-Clause OR Apache-2.0 (registry) | yes | 1 (already via `image`) | **Accept** |
| `lcms2` | P20 (alternative) | MIT + C library | **no** | 0 | Reject (C build) |
| `qcms` | P20 (fallback) | MIT (per package) | yes | 0 | Reject unless the moxcms spike fails |
| `regex` 1.13.1 | P23 | MIT/Apache-2.0 (registry) | yes | 0 | **Accept** |
| `fancy-regex` | P23 (considered) | MIT | yes | 0 | Reject (lookaround is out of scope) |
| `ureq` | P17 (P11/P16 as an upgrade path) | MIT/Apache (per package); rustls → ring has C/asm | partly | 0 | **Reject now.** P17 fetches Horizons through P11's curl helper (`catalog::net::get` → `pub(crate)`) or opens a saved file. |
| `tract-onnx` | P16 | MIT/Apache (per package, unverified) | yes | 0 (~100 crates) | **Accept behind `ml-tract`** (default on). Report the build-time and size delta. |
| `ort` =2.0.0-rc.15 | P16 | MIT/Apache; the runtime is a C++ binary | crate yes, runtime no | 0 | **Defer** (D1 default: no) |
| `wgpu` =30.0.2 | P24 | MIT/Apache (per package) | yes | 1 | **Accept** behind `gpu`; pin with eframe |
| `pollster` 1.0.3 | P24 | MIT/Apache-2.0 (registry) | yes | 1 | **Accept** |
| `rustfft` | P08 (fallback) | MIT/Apache | yes | 0 | Reject (ledger: own radix-2) |
| `serde`/`serde_json`/`ron` | P09, P22, P25 (considered) | MIT/Apache | yes | serde 1, serde_json 0, ron 0 | Reject (hand formats) |
| `cdshealpix` | P11 (considered) | Apache/MIT | yes | 0 | Reject (about 150 lines own) |

Net new crates in the lock: `ruzstd`, `sha2` (+ deps), `regex` (+ `regex-automata`, `regex-syntax`), `tract-onnx` tree. Everything else is already locked.

---

## 6. User decisions still open

Excluded: anything DECISIONS.md settles, and these ledger rulings:
- own FFT
- the P08F/P07 splits
- MAS approximation
- the CI synthetic catalogue
- the P21a/P25a/P22-A0 re-wave
- the Tycho-2 blind layer
- SIP v1

| # | Pkg | Decision | Recommended default |
|---|---|---|---|
| 1 | P05 | D1: `image`/`tiff`/`png`/`flate2` as direct dependencies (**blocks wave 1 P05a**) | yes |
| 2 | P05 | D2: `ruzstd` now; `sha1`/`sha2` for XISF checksums | `ruzstd` yes; checksums later |
| 3 | P20 | moxcms vs lcms2 | moxcms |
| 4 | P20 | tag linear images with sRGB | no |
| 5 | P16 | D1: download Microsoft ONNX Runtime for CoreML/DirectML | no; tract on CPU |
| 6 | P16 | D3: detect and launch the user's StarNet2/GraXpert | yes |
| 7 | P16 | D4: train own models (P16T) | no, until asked |
| 8 | P16 | D5: model hosting and size cap | GitHub Releases, ≤ 50 MB fp16 |
| 9 | P16 | D6: Cosmic Clarity | exclude |
| 10 | P09 | U1: batch out-of-range default | "Keep background level" (`RescaleRobust`) |
| 11 | P09 | U2: keep calibrated temps after a run | keep until "Clean up"; show size |
| 12 | P01 | ColorSaturation parity: L*a*b* vs HSV | keep L*a*b*; match curve shape |
| 13 | P03 | SHO validation data | synthetic |
| 14 | P03 | NarrowbandNormalization naming | own "Balance narrowband palette" |
| 15 | P03 | OSC dual-band extraction | defer |
| 16 | P10/P11 | v1 blind solve only for fields ≥ 1.5°; minutes-long first solve in rich fields | accept; offer "Download region" |
| 17 | P13/P21d | constellation figures, borders, bright-star names data | author own stick figures (shared); VI/49 borders and BSC after the CDS terms check; fetch-at-first-use otherwise |
| 18 | P13 | font | egui's bundled font; no Roboto |
| 19 | P15 | user shoots a wide-field Rosette reference | optional; default reference = hips2fits DSS2 (D-2) |
| 20 | P17 | Kepler + Horizons instead of N-body; DE440 subset | accept; first-use download until JPL terms are confirmed |
| 21 | P18 | catalogue photometry waits for P10–P12; "Measure" drawer outside the rail | yes; yes |
| 22 | P22 | no embedded scripting language now (reword #29); never inspect `.xpsm` | yes; no |
| 23 | P19 | default HDR method | mask blend |
| 24 | P23 | CLI binary name | `darkfield-cli`; GUI stays `darkfield` |
| 25 | P24 | make P24 conditional on rung 0; Windows GPU box available? | conditional; ask |
| 26 | — | orphans: approve a P26 "classic leftovers" package (§4) or defer them all | P26 (M, wave 6): DBE samples, dark-flats, StarMask/Morphology, DefectMap |
| 27 | P25 | minimal previews; shortcuts 1–6/B/M/F | confirm |
| 28 | — | code licence (not blocking) | MIT OR Apache-2.0 |

---

## 7. Package edits required (the controller applies them)

| File | Section | Change |
|---|---|---|
| README.md | Waves, coverage, conflict matrix | Replace with §3/§4 of this file. #42 → P02; #43 → P23; #34 → P07b; #45 → P18. Add the 0.5 wave, P13-T, P08F, P26 (if approved). Conflict matrix: `batch.rs` P08 → P09 → P06 → P07b-B → P10-B → P23-B; `stack.rs` P08 only. |
| RULES.md | Code | Add: "Engine functions that can exceed 0.5 s take `progress: &crate::progress::Progress` last and poll `progress.check()?` ≥ every 100 ms. Every new tool adds an `ops::Op` variant in Part B and runs through `App::apply_async`." |
| P01, P02, P03, P04, P05, P07, P12 (assisted), P14, P15, P16, P17, P18, P19, P20 | §8 | Add: "Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async`" (row 33). |
| P02 | §3 Out (l.81), §4 (l.150, l.221), §9 (l.359) | **[R-a]** Replace "Crop keeps them, but shifts CRPIX" with "every geometry op incl. DynamicCrop strips WCS keys; never edit CRPIX; P10 Part B rewires through `wcs_of → cropped/transformed → set_wcs`". Add the four OLD→NEW `*_transform` fns from row 45. Unit test: `wcs_keywords_dropped` covers crop too. |
| P02 | §10 item 1 | Mark #42 ownership resolved: P02 owns it. |
| P04 | §8 | `gui/mod.rs` GHS input lands after P25a Part B (schedule §2). After P07a: swap MAS to `denoise::median_transform` (row 40). |
| P05 | §4.1 `ExportOptions` | Add `pub icc: Option<std::sync::Arc<Vec<u8>>>`. The writers embed it (PNG iCCP, JPEG APP2 via `image`, TIFF 34675). Remove "ICC profiles go to P20" (l.115) → "P20 fills `icc`". |
| P05 | §4.2 `ser::extract_frames` | `cancel: &AtomicBool` → `progress: &progress::Progress` (row 32). |
| P05 | header | "P13 calls `raster::write_png`; P16 calls `fits_write::write_fits(…, FitsBitpix::F32)`/`raster::write_tiff`". |
| P06 | header, §4 l.181–182, §4.5 l.335, §7, §9 l.523 | Remove the `stack.rs`, `integrate.rs` and `main.rs` edits (done by P08/P09). Read `out.stats.rescale` / `out.stats.pedestal_added`. Call `integrate::normalization(frames, &params)`. The acceptance item becomes "`batch.rs` diff only". |
| P07 | header, §4.1, §7 | Header: "P02's `src/interp.rs` (+`Lanczos5` from P08)"; split into P07a (MMT, TGV) and P07b (MURE, detector, LDD/LPS). Delete `RegInterp`; `variance_scaling(algo: interp::Algo, max_scale)`. Delete `src/b3e.rs`/M5 and `pub mod b3e` (P18 owns). TGV `apply(img, p, progress: &Progress)`. |
| P08 | header, §7 table | "Depends on: P02 (`interp.rs`)" replaces "none". Add the row "`Transform::map` → `pub fn`". Mark D1/D2 as ruled (own FFT; P08F wave 6). |
| P09 | §4.1, §7, §3 M6 | Add `IntegrationStats.rescale: Option<(f32, f32)>`; `pub(crate) fn normalization(frames: &[Image], p: &Params) -> Vec<Vec<(f32,f32,f32)>>`; `impl Default for RunOptions` + `main.rs:341` literal → `..Default::default()`. Drop M6b (P23 analyses). `weights_opt::optimize(..., progress: &Progress)`. |
| P10 | §4.1 | Add `Wcs::from_center(…)` and `Wcs::without_distortion()` (rows 2–3). Progress args → `&progress::Progress` (`solve`, `Index::build`). Note: `reproject` sole owner; P14/P15 build on it. |
| P10 | §8 Part B | Confirm the [R-c] `batch.rs` edit and the [R-a] geometry wiring; schedule position per §2. |
| P11 | §4.1 | `progress: &mut dyn FnMut(Progress) -> bool` → `progress: &crate::progress::Progress`; delete `catalog::Progress`. Add `Scope::Surveys` + `Store::hips_cutout(…)` (row 14, D-2). Make `net::get` `pub(crate)` for P17. |
| P11 | §3 l.176, §4.1, header | Ledger ruling kept: P11 owns star data. "P13 adds BSC as a Store layer" → "P11 adds `NamedStar` + `Store::bright_stars` (BSC V/50, licence check in P11)" (row 11). Header: remove P14 from "feeds" and add P13 for `bright_stars`. |
| P11 | §4.7 | **[R-e]** Delete the "real cut fixtures, only if the user approves" option. CI uses `synthetic_sky` and a byte-faithful synthetic TSV only. |
| P12 | header, §4 "Assumed API" | **[R-b]** Replace with P10/P11 final types; new `calibrate`/`pcc` signatures (row 10); GSPC indices B = 1, V = 2, r = 6; the solve flow is GUI-side. Oracle rung 3: render via `Wcs::sky_to_pix` + `synth::render_stars`. |
| P13 | header, §4 "Assumed API", §7, §10 | Use `Wcs::from_center`, `flipped()`; faint stars via `store.cone(…, consent, progress)`; named stars via P11 `Store::bright_stars` (no bundled stars.tsv). Move `text_burn` → `text::burn(…)` (P13-T, wave 1). Drop the direct `png`/`miniz_oxide` dependencies (use `raster::write_png`, `flate2`); keep `ab_glyph`. |
| P14 | header, §4 "Assumed API", §4 l.153, §7 | Use P10 final signatures (row 3). Delete the `stack.rs` sampler extraction; use `interp::Plane`. `mosaic::reproject` → call `astrometry::reproject`; keep `reproject_bbox`. `gradient_merge(..., progress: &Progress)`. |
| P14 | §3 In | **[R-d]** Add mosaic-frames AstrometricRegistration (moved from P10 §3). |
| P15 | header, §4, §8 | `mosaic::reproject` → `astrometry::reproject`. Default reference = `Store::hips_cutout` DSS2 (D-2); the user file is the alternative. The beginner control is "Fetch reference (DSS2)" plus a file picker; show the attribution. |
| P16 | §4.0 D2, §10 | D2 is settled by D-2026-11-29-1 (free/OSS; NC-SA GraXpert models may be an optional download with their licence). Remove the "commercial-capable" default. |
| P16 | §4.1–4.3 | `io::write_fits` → `fits_write::write_fits(img, path, FitsBitpix::F32)`; TIFF → `raster::write_tiff`. Delete `ml::Progress`; `cancel: &AtomicBool, progress` → `progress: &progress::Progress`. Cargo features merge (§2). |
| P17 | header, §4 deps | Drop `ureq`; Horizons via `catalog::net::get` (curl) or "Open Horizons file". Remove "P05 for write-out helpers". Tests cite `synth::comet_sequence`. |
| P18 | §4, §6 | Owns `src/b3e.rs` (confirmed). PSF photometry via `psf::fit`/`flux_fwtm` (P12). Truth via `synth::render`/`blackbody_pair`. |
| P19 | header, §8 | Part B after P25b (wave 7). Tests cite `synth::hdr_pair`, `with_trail`, `render`. |
| P20 | §4 API, §6, §7, §10 | Delete `jpeg_app2_segments`, `png_iccp_chunk_data`, `tiff_icc_tag` (P05a embeds via `ExportOptions.icc`). Rename tests `jpeg_app2_chunking_…`, `png_iccp_roundtrip_extract`, `tiff_tag_34675_roundtrip` → round-trips through `raster::write_*` + `extract_from_*`. `Image.icc: Option<icc::Profile>` via the controller W6-pre stub; delete the keyword fallback. `moxcms` is already in the lock. |
| P21 | §4c, §4d, §10 | `CatalogStar` → `catalog::Star`; `cat: &dyn Catalog` → `cone: &mut astrometry::ConeFn`. P21d `plan_tiles` wraps `mosaic::plan_tiles`. SVG via `annotate::to_svg`; data via `skydata` (P13). The constellation decision is shared with P13 (§6 #17). |
| P22 | §4.2 | Replace "Every later package adds its own variant" with a pointer to RULES (row 33). |
| P23 | §4.3, §7, §8 | Analysis reads P09 JSONL: `diagnostics::read_runlog(path) -> Result<RunRecord, String>`; `parse_log` stays the fallback. Delete the `log_record`/`record_path` batch hook. Part B `batch.rs` = `name_template` only. |
| P24 | §7 | `[features] default = ["ml-tract", "gpu"]` (merged with P16). Part B after P07a/P08/P09 (schedule §2). |
| P25 | §10 | The RULES addition is adopted (see RULES.md row). The order is P25a-B → P22-A0-B → P21a-B, all in wave 0.5. |
| ledger | — | Add: `reproject` owner = P10; diagnostics split (P09 emits, P23 analyses); B3E → P18; #42 → P02; `bright_stars` → P11 `Store` (ruling kept); `Image.icc` via W6-pre stub. |

**Blocking:**
1. **P05 D1** (§6 #1) blocks P05a only (wave 1). The other wave-1 packages proceed.
2. **P00** must merge before P05c and the `cr2.rs` W-pre.

Everything else is sequencing already in §3:
- `hips_cutout` before P15
- W6-pre before P20
- P16 D1/D4: the defaults apply if no answer arrives
