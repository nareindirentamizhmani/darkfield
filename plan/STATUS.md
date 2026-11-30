# Package status

Status values: `planned` (requirements written) → `ready` (reconciled, no open user decision) → `in progress` → `review` → `done`.
Waves, edit order and API contracts: `plan/RECONCILE.md`. `ready` = reconciled and not waiting on a user decision. Decision numbers refer to RECONCILE §6.

| Package | Scope | Wave | Effort | Status | Blocked on |
|---|---|---|---|---|---|
| P00 | Canon CR2 reader + batch grouping fixes (#18 part 1) | 0 | M | **done** (bit-exact vs rawpy; 120-light Rosette stack; review fixes in) | — |
| W1-T | shared pre-wave edit (color.rs/deconv.rs visibility + extraction) | 0.5 | S | ready | — |
| P21a | synthetic star-field generator (test truth for all) | 0.5 | S | Part A done (oracle + cookbook parked; Part B pending) | — |
| P25a | background worker, progress, cancel | 0.5 | M | Part A done (Part B pending) | — |
| P22-A0 | operation registry (`src/ops.rs`) | 0.5 | M | Part A done (Part B pending) | P25a `Progress` (frozen API) |
| P01 | local contrast: LHE, HDRMT, UnsharpMask, hue saturation, Convolution | 1 | M | ready | W1-T |
| P02 | geometry + shared interpolation (`src/interp.rs`, #42 API) | 1 | M | ready | W1-T |
| P03 | narrowband: LinearFit, palettes, LRGB, CorrectMagentaStars, ChannelExtraction | 1 | M | planned | user: #14 SHO test data (default synthetic) |
| P04 | stretches: MAS, AdaptiveStretch, MaskedStretch, LFHH, GHS UI | 1 | M | ready | W1-T |
| P05a | TIFF/PNG/JPEG import+export, EXIF/XMP, BigTIFF, FITS write | 1 | S–M | planned | user: #1 image crates |
| P05b | SER, tile-compressed FITS, compressed XISF | 1 | M | planned | user: #2 ruzstd |
| P05c | DNG, ARW, RAF, NEF | 1 | M | ready | P00 merged ✓ |
| P05d | CR3, compressed RAF | deferred | L | deferred | — |
| P13-T | text/leader annotation (#44), `text.rs` | 1 | S | ready | — |
| P06 | VNG/superpixel debayer, X-Trans, drizzle, CFA drizzle | 2 | M | ready | P08, P09 merged |
| P07a | MultiscaleMedianTransform, MultiscaleTGVDenoise | 2 | M | ready | — |
| P07b | MureDenoise, LinearDefectDetection/PatternSubtraction (#47) | 2 | M | ready | P08, P09 merged |
| P08 | registration: spline distortion, FFT registration, Lanczos-5 | 2 | L | ready | P02 Part A merged |
| P08F | FeatureRegistration (split out) | 6 | M | ready | P08 |
| P09 | integration: ESD, linear fit, biweight, scaling norm, FastIntegration, resume, run log | 2 | L | planned | user: #11 out-of-range default |
| P10a | WCS core, projections, keywords, hints | 3 | S–M | ready | — |
| P10b | plate solver, blind solve, verifier | 3 | L | ready | P10a, P11 |
| P11 | catalogue data manager (Gaia tiles, HiPS cutouts, cache) | 3 | M | ready | — |
| P12 | SPCC, PCC, AssistedColorCalibration, filter curves | 4 | L | ready | P10, P11; Gaia XPSD download (user) for oracle |
| P13 | AnnotateImage, FindingChart, ExtendedSources | 4 | M | ready | P10, P11 |
| P14 | mosaics: reprojection, frame, gradient merge | 4 | L | ready | P10, P08 |
| P15 | MGC with public-survey reference | 4 (late) | M | ready | P14 Part A, P11 `hips_cutout` |
| P16 | ML engine, external StarNet2/GraXpert, bring-your-own ONNX | 5 | M | planned | user: #6 ONNX Runtime |
| P16T | train own denoise/star-removal models | 5+ | L | planned | user: #8/#9 training + hosting |
| P17 | comet alignment, ephemerides | 6 | M | ready | P08 |
| P18 | photometry, flux calibration, B3Estimator | 6 | L | ready | — |
| P19 | HDR composition/compression, CloneStamp, trail painting | 6 (Part B 7) | M–L | ready | P25b canvas |
| P20 | colour management / ICC (moxcms) | 6 | M | planned | W6-pre; user: #4 moxcms |
| P21b | WavefrontEstimator, FilterGenerator | 6 | M | ready | — |
| P21c | CatalogStarGenerator | 6 | M | ready | P10, P11 |
| P21d | MosaicPlanner, SkyChartGenerator | 6 | M | ready | P10, P11, P13 |
| P22 | saved workflows, history export | 7 | M | ready | P22-A0 |
| P23 | CLI, file manager, naming templates, run diagnostics (#43) | 7 | M | ready | P22 |
| P24 | GPU (wgpu), gated by CPU benchmark | 7 | L | planned | user: #26 conditional on rung 0 |
| P25b | previews, before/after, recent files, drag-drop, thumbnails | 7 | M | ready | P25a |
| P26 | classic leftovers: DBE samples, dark-flats, StarMask/Morphology, DefectMap | 6 | M | proposed | user: #27 approve |
| — | #40 equipment control (INDI) | out of scope | — | — | — |
