# DarkField roadmap: gap analysis against PixInsight

Research date: 2026-11-27, public sources only.

**Detailed research files** (this roadmap summarises them):
- `research/official-docs.md`: behaviour notes for all 85 official reference docs (tools, scripts, general docs), paraphrased from the documentation source in PixInsight's public GitLab project. Documentation only; no code was read.
- `research/official-tutorials-and-releases.md`: 11 of the 13 official tutorials, and release notes for 1.9.0–1.9.6 plus WBPP 3.1.0.
- `research/videos.md`: 30 YouTube workflow videos (chapters and full transcripts) from Peter Zelinka, lukomatico, AstroBackyard, Adam Block, Hidden Light, Lochaber Astro, View into Space, Cosmic Curiosity, The Space Koala, Adventures in Astronomy, and 9 from PixInsight's official channel.

## How this was researched

There were two passes.

**1. Official PixInsight pages.**
- The tool index at pixinsight.com/doc/ returned 403 to automated fetches.
- Per-tool pages returned 404 (about 70 names tried).

The rows marked "confirmed" come from pages that did load:
- release notes for version 1.8.9
- the docs for SPCC, MARS, ImageWeighting, ImageSolver, AnnotateImage, MosaicByCoordinates, AperturePhotometry and PJSR
- the MultiscaleGradientCorrection (MGC) tutorial
- the legacy "LE 1.0" manual

Everything else is marked "known". It exists in PixInsight, but no page for it was fetched in this session.

**2. Tutorials and community workflows.** About 16 sources. Only two were read in full: Deep Space Place SHO and the Adam Block curriculum. The rest come from search-result summaries:
- Cloudy Nights, Stargazers Lounge, NRStellar, Deep Space Place, Sweetman, Brettjo, kvsankar, Cosgrove, AstroGeek and Reflected Space
- the Adam Block curriculum

Gaps in this pass:
- YouTube channels, Light Vortex (SSL error) and the "open letter" complaint threads (403) were not read.
- Source counts are rough rankings, not measurements.

**3. Videos.** About 20 PixInsight video titles across AstroBackyard, Cuiv the Lazy Geek, Night Sky Pics, Adam Block, Visible Dark and Mike Cranfield (GHS).
- YouTube pages gave no chapters or descriptions to automated fetches, so most of the evidence is titles only.
- Only two videos had their step order checked, both through written companion pages: AstroBackyard and the 12-part Night Sky Pics series.
- Nico Carver (Nebula Photos) had no matching result.
- Counted separately from the written sources:
  - BlurXTerminator, SPCC: 4 each
  - StarXTerminator, noise reduction, stretch, gradient removal, star reduction: 3 each
  - star recombination, crop, GHS: 2 each
  - WBPP, MGC, PixelMath narrowband: 1 each
- What videos stress more than written guides:
  - Separate star handling: remove, reduce or de-emphasise, then recombine (Adam Block's ImageBlend "re-screen").
  - Dedicated tutorials for new tools: GHS, MGC, SPCC.
  - Downloadable practice data.
  - Finishing in Photoshop.

**4. Official reference docs (added after you pointed me to the developer page, https://pixinsight.com/developer/).** The developer page links to the PixInsight GitLab group.
- Its `Reference-Documentation` project holds the source of the `/doc/` pages that returned 403.
- I listed only its directory names through the GitLab API, and read no PCL or module source code:
  - 43 tool docs
  - 4 docs in the project's obsolete folder: StarAlignment, ImageIntegration, SubframeSelector, DynamicPSF
  - 26 script docs
  - 13 general docs
- Names on that list are tagged "confirmed" below.
- It is a documentation list, not a full list of processes. PixelMath, Deconvolution, the SPCC process, MGC, StarMask, LRGBCombination and HDRMultiscaleTransform have no tool-doc folder, so they stay "known" unless confirmed elsewhere.
- **Clean-room note:** the group also hosts PCL, the C++ source of PixInsight's modules. DarkField must not use it as a reference.

**Not covered:** the official tool index (https://pixinsight.com/doc/).
- On 2026-11-27 it returned HTTP 403 even to a request with browser-like headers, which you approved.
- The approved REA browser call was rejected by REA because its `capture` options didn't match REA's input format. It was not rerun in a corrected form, because approval covered only that exact call.
- Two linked official pages were fetched instead:
  - AstrometricSolutionVerifier: checks a plate solution against Gaia.
  - Projections: TAN, STG, ZEA, SIN, CAR, MER and AIT projections, stored as XISF properties or FITS WCS keywords.
- Those pages also name a Gaia process, AlignByCoordinates, CatalogStarGenerator and FindingChart.
- That index is now covered through the GitLab doc listing (see 4 above), and the doc contents are summarised in `research/official-docs.md`.

## What DarkField has today (updated 2026-11-28)

- **Files:**
  - Load FITS and XISF, save XISF.
  - Bayer pattern from headers, with a manual override.
  - PEDESTAL keyword read and written.
- **Display:** optional auto stretch, histogram, undo/redo with history.
- **Selections:** drag rectangles on the preview for crop, background and white reference.
- **Stretches:** histogram transform, auto histogram (MTF), arcsinh, GHS, curves (one combined curve).
- **Gradient removal:** automatic sampling plus a polynomial model, with Protect regions.
- **Colour:**
  - background neutralization
  - colour calibration (range mode)
  - SCNR (neutral methods)
  - bilinear debayer
- **Geometry:** crop.
- **PixelMath:** expressions over the image and named operand images, separate R/G/B, presets for screen-stars, HOO and SHO.
- **Masks:** range and star masks, PixelMath result to mask; edits blended through the active mask, with invert and overlay.
- **Star reduction:** minimum filter through a star mask, with no dark rings.
- **Batch wizard:** header-based groups, frame grading and weighting, one master per group.
- **Stacking:**
  - Winsorized master bias, dark and flat (per-colour flat normalisation)
  - dark scaling and automatic pedestal
  - star detection and rigid alignment
  - integration with additive normalisation and sigma clipping

## Gaps, ranked

"Srcs" is roughly how many workflow sources use the feature. "Effort" is my estimate: S (days), M (1–3 weeks) or L (months / needs data or ML). "Confirmed" means seen on a fetched official page. "Known" means not confirmed this session.

### Tier 1: in almost every workflow

| # | Feature | PixInsight equivalent | Srcs | Effort | Notes |
|---|---|---|---|---|---|
| 1 | Gradient removal | GradientCorrection (confirmed), DBE (confirmed), MGC (confirmed), ABE (known), GraXpert | 13 | M | Start with ABE-style automatic sampling and a surface fit, subtractive or divisive. Then add DBE-style samples you click on the image. MGC needs reference all-sky data (MARS), so it is L. |
| 2 | Better stretches | ArcsinhStretch, AutoHistogram, AdaptiveStretch, MultiscaleAdaptiveStretch (confirmed); GHS (third-party script); MaskedStretch (known) | 12 | S | Formula-based, no data dependencies. GHS is what most modern tutorials use. |
| 3 | Colour calibration (basic) | SCNR (confirmed), BackgroundNeutralization (confirmed), ColorCalibration (confirmed) | ~3 (SCNR) | S | Neutralise the background from a sky sample. Set white balance from star colours. SCNR removes the green cast. Most of the 11 colour-calibration sources use SPCC; see #22. |
| 4 | Channel combination | ChannelCombination, ChannelExtraction (confirmed); LRGBCombination (known) | 8 | S | Mono LRGB and narrowband workflows can't be done without it. |
| 5 | PixelMath | PixelMath (confirmed) | 8 | M | An expression engine over images. Also unlocks narrowband palettes, star recombination and masks. |
| 6 | Undo/history and previews | History, ProcessContainer, Previews (confirmed in LE) | platform | S–M | Editing is currently destructive with no undo. |
| 7 | Masks | Masks (LE), StarMask, RangeSelection | platform | M | Mask-weighted processing plus star and range masks. |
| 8 | Geometry (**done 2026-11-29**; DynamicCrop GUI open) | Crop, DynamicCrop, Rotation, FastRotation, Resample, IntegerResample (all confirmed) | 3+ | S | Includes auto-crop of the stack's ragged edges. |
| 9 | Frame grading and weighting | SubframeSelector, WeightsOptimizer, BatchStatistics, ImageAnalysis (confirmed); PSF SNR / PSFSW weights (confirmed); Blink (known) | 5 | M | FWHM, eccentricity, star count and SNR per frame, then weighted integration. |
| 10 | Batch preprocessing wizard | WeightedBatchPreprocessing (confirmed) | 14 | M | Group frames automatically by FITS headers (filter, exposure, gain, temperature). The most-cited feature and the hardest to learn in PixInsight (27 Adam Block lessons). |

### Tier 2: stronger results and more workflows

| # | Feature | PixInsight equivalent | Srcs | Effort | Notes |
|---|---|---|---|---|---|
| 11 | Integration upgrades | ImageIntegration, FastIntegration, LocalNormalization (confirmed) | 2+ | M | Winsorized, linear-fit and ESD rejection, rejection maps, multiplicative and local normalisation. |
| 12 | Better registration (**done 2026-11-29**, distortion/FFT deferred) | StarAlignment, FFTRegistration, FeatureRegistration, AstrometricRegistration, DistortionEvaluator (confirmed) | 8 | M | Affine/homography and distortion correction. Triangle matching for wide rotations and mosaics. Replaces the current rigid-only matching on 25 stars. |
| 13 | Cosmetic correction | CosmeticCorrection, DefectMap (confirmed); OverscanCalibration (confirmed doc) | — | S | Hot and cold pixels, bad columns. |
| 14 | Better debayer | Debayer (confirmed) | — | S–M | VNG or AHD in place of bilinear. Also handle X-Trans. |
| 15 | Noise reduction (classic) (**MLT done 2026-11-29**; MMT/TGV deferred) | MultiscaleMedianTransform (confirmed), SGBNR (confirmed), MultiscaleLinearTransform (confirmed), MultiscaleTGVDenoise (confirmed) | ~2 | M | Wavelet layers (ATrous, confirmed) give both denoise and sharpening. |
| 16 | Deconvolution (**RL done 2026-11-29**; FFT, external/motion PSF deferred) | DynamicPSF (confirmed), Deconvolution (known) | ~1 | M | Richardson–Lucy with a PSF modelled from stars. The ML version (BlurXTerminator) is listed under #20. |
| 17 | Narrowband tools | LinearFit, palette PixelMath, NarrowbandNormalization | 3–4 | S | SHO/HOO presets on top of #4 and #5. |
| 18 | More file formats (**Canon CR2 done 2026-11-29**; rest → P05a/b/c) | FITS/TIFF/JPEG/RAW (confirmed in LE), SER video (confirmed, PJSR), BatchFormatConversion (known) | — | S–M | DSLR raw files, export for sharing, and SER video for planetary imaging. |
| 19 | Local contrast | HDRMultiscaleTransform, LocalHistogramEqualization, ColorSaturation, UnsharpMask (all known) | 4+ | M | Finishing tools. |
| 19a | FITS keyword handling | FITSKeyword (confirmed, XISF spec) | — | S | **DarkField gap:** keywords are dropped on load and save. #10 needs them to group frames. |
| 19b | HDR composition | GradientHDRComposition, GradientHDRCompression (confirmed) | — | M | Merges stacks of different exposure lengths. |
| 19c | Retouching | CloneStamp (known) | — | S | Paints out artefacts and satellite trails. |
| 19d | Star reduction and recombination | ImageBlend script (video title), PixelMath screen blend, MorphologicalTransformation (known) | 3 videos + 4 written | S | Shrink stars; blend stars back onto a starless image. Needs a star-removal step (#20), or a star mask (#7) for classic reduction. |

### Tier 3: large, data-heavy or ML

**Note:** SPCC (#22) and the ML tools (#20) appear in nearly every modern workflow. They are placed late because of effort and data dependencies, not low usage.

| # | Feature | PixInsight equivalent | Srcs | Effort | Notes |
|---|---|---|---|---|---|
| 20 | ML denoise, deconvolution and star removal | Third-party BlurXTerminator / NoiseXTerminator / StarXTerminator (paid); StarNet++, GraXpert, Cosmic Clarity (free) | 10 (BXT), 10 (NXT), 8 (stars) | L | Used in nearly every modern workflow, and the biggest dependency on paid tools. Options: an ONNX runtime with openly licensed models, or launching StarNet/GraXpert as external programs (check their licences; don't copy their code). |
| 21 | Plate solving | ImageSolver, BlindSolver (confirmed: Gaia catalogs, distortion model), Gaia process (confirmed), AstrometricSolutionVerifier (confirmed), WCS projections TAN/STG/ZEA/SIN/CAR/MER/AIT (confirmed) | 8 (with StarAlignment) | L | Needs star catalogs. Unlocks #22–#24. |
| 22 | Spectrophotometric colour | SPCC (confirmed: Gaia DR3 spectra and filter curves), PCC (known) | 11 | L | Depends on #21 and the Gaia data. |
| 23 | Annotation and finding charts | AnnotateImage (confirmed), FindingChart (confirmed, by name) | — | M | Depends on #21. |
| 24 | Mosaics | MosaicByCoordinates (confirmed), AlignByCoordinates (confirmed, by name), GradientMergeMosaic (confirmed) | — | L | Depends on #21 and #12. |
| 25 | Drizzle | DrizzleIntegration (confirmed) | ~2 | M | Depends on #12. |
| 26 | Comet alignment | CometAlignment (confirmed) | — | M | |
| 27 | Photometry | AperturePhotometry (confirmed), FluxCalibration, PhotometricAnalysis (confirmed); SpectrophotometricFluxCalibration (known), variable-star tools (VSO, unconfirmed) | — | M | Niche. |
| 28 | Colour management | ICC profiles (confirmed in LE) | — | M | |
| 29 | Scripting and saved workflows | PJSR, process icons (confirmed) | ~2 | L | An embedded scripting language plus saved process pipelines. |
| 30 | GPU acceleration | Status unconfirmed: an old performance page lists CUDA as planned. | — | L | Optional advantage. |
| 31 | Synthetic star fields | CatalogStarGenerator (confirmed, by name), StarGenerator (known) | — | S | Builds test and simulation images. |


### Additional official features (from the reference-docs listing, not yet ranked)

| # | Feature | PixInsight equivalent (confirmed) | Effort (estimate) | Notes |
|---|---|---|---|---|
| 32 | Adaptive and multiscale stretches | AdaptiveStretch, MultiscaleAdaptiveStretch, LocalFuzzyHistogramHyperbolization | S–M | Alternatives alongside #2. |
| 33 | Assisted colour calibration | AssistedColorCalibration | S | Manual white-balance helper. |
| 34 | Noise estimation and denoise | B3Estimator, MureDenoise (+ detector settings) | M | Noise models and a variance-stabilised denoiser. |
| 35 | Star colour fix | CorrectMagentaStars | S | Fixes magenta star cores after narrowband combination. |
| 36 | Extended-source and flux tools | ExtendedSources, FluxCalibration, PhotometricAnalysis | M | Science-grade photometry. |
| 37 | Ephemerides and solar-system objects | EphemerisGenerator | M | Comets and asteroids; pairs with #26. |
| 38 | Planning and charts | MosaicPlanner, SkyChartGenerator | M | Pre-session planning. |
| 39 | Optics analysis | WavefrontEstimator, FilterGenerator | M | Measures optics; builds filter curves for SPCC (#22). |
| 40 | Equipment control | INDIClient | L | Controls camera and mount via INDI. Probably out of scope for a processing app. |
| 41 | File management and CLI | ImageFileManager, ViewIdReplace, CommandLineInterface, FileExplorer, IdentifierTemplates | S–M | Batch rename and organise, run headless, browse files, naming templates. A command-line mode fits DarkField's Rust core well. |
| 42 | Interpolation choices | InterpolationAlgorithms doc | S | Selectable resampling methods for registration and geometry. |
| 43 | WBPP diagnostics | WBPPLogAnalysis | S | Explains batch-run results; pairs with #10. |

## Findings from the deep research pass

**Video counts.** These are out of 30 transcripts, counting each video once if the tool is named anywhere (see `research/videos.md`):

| Videos | Features |
|---|---|
| 22–25 | noise reduction, gradient removal, STF/HT stretch |
| 17–18 | curves, saturation, masks, SPCC/PCC |
| 16 | stacking |
| 14–15 | BlurXTerminator, NoiseXTerminator, StarXTerminator, crop, explicit "linear vs non-linear" advice |
| 11–12 | channel/LRGB combination, deconvolution/sharpening, star removal, SCNR |
| 10 | plate solving, narrowband palettes |
| 9 | PixelMath |
| 7 | LinearFit, star reduction, process icons |
| 5 | GHS |
| 4 | MultiscaleAdaptiveStretch |

**What this changes in the ranking:**
- **Masks (#7) move up.** They appear in 17/30 videos, while the written-guide pass found none.
- **Linear vs non-linear state is a real user concern.** 15/30 videos call it out explicitly, which strengthens the "track linear state" opportunity below.
- **Process icons and reuse (#29).** A dedicated 2026 video ("Stop Repeating Your PixInsight Workflow") shows demand for saved pipelines.
- **The official channel features MultiscaleAdaptiveStretch (MAS)** for both narrowband and LRGB. Add MAS to #2 alongside GHS.

**Implementation detail now available.** These come from the official docs; full notes are in `research/official-docs.md`.

| Roadmap item | Detail |
|---|---|
| #2 ArcsinhStretch | `k = asinh(b·x) / (x·asinh(b))`, applied equally to R, G and B. |
| #9 Frame weights | SNR weight and PSF Signal Weight formulas, with robust Chauvenet outlier handling. |
| #11 Rejection | Winsorized sigma, linear-fit clipping, percentile and range rejection, all with documented defaults. |
| #11 Local normalisation | `I' = k(x,y)·(I − l_i(x,y)) + l_ref(x,y)` |
| #12 Registration | Triangle matching on bright stars, plus neighbourhood triangles for faint ones, RANSAC, and a surface-spline distortion model. |
| #12 Fallbacks | FFT phase correlation (Fourier–Mellin) for star-poor or planetary data; feature registration. |
| #13 Cosmetic correction | Hot/cold pixel rules (local median plus dispersion). LinearDefectDetection and LinearPatternSubtraction fix row and column defects. |
| #14 Debayer | The docs list Superpixel, Bilinear and VNG only, so build VNG next, not AHD. For final data they recommend CFA drizzle over debayering. |
| #21 Plate solving | Limit-magnitude rule, homography plus spline distortion, and a binned retry for blind solving. |
| #22 SPCC | Full pipeline documented. Note that Gaia DR3/SP is 11–63 GiB of catalogue data. |

**Calibration corrections for the existing stacker (applied 2026-11-27, except gradient-before-colour, which waits for #1/#3):**
- **Flat division.** Use `(light − dark) / flat × mean(flat)`.
- **Dark optimisation.** Scale only the dark-current part, by a factor chosen to minimise noise.
- **Pedestal.** Support the automatic pedestal (`PEDESTAL` keyword).
- **Master rejection.** Masters should use Winsorized sigma rejection, not the current plain median.
- **Calibration order.** Gradient removal comes before colour calibration (official PCC tutorial), so #1 must run before #3 and #22 in any guided workflow.

**From the 1.9.x release notes:**
- **MLDenoise (1.9.5)** is PixInsight's own neural denoiser: ONNX Runtime running on CPU, CUDA or CoreML, with downloadable models. It is a direct precedent for #20 using ONNX Runtime from Rust.
- **Renamed tools.** ImageAnalysis replaces SubframeSelector and MultiscaleTGVDenoise replaces TGVDenoise, so #9 and #15 target the new names.
- **Other 1.9.x additions:** Fast Drizzle, biweight integration, blind solving against a local Gaia index, and optional GPU acceleration (1.9.6).
- **New file formats in 1.9.6:** PNG, WebP, JPEG XL, BigTIFF, tile-compressed FITS and XMP/EXIF. Add these to #18.
- **XISF** now stores processing history and noise estimates as XISF properties, and the spec is at Revision 2. XISF Rev 2 = uncompressed subblocks; the SHA-3 fix was Rev 1. DarkField reads Rev 2 compressed and uncompressed subblocks.
- **WBPP 3.1.0** adds crash recovery (resume from the last finished step) and mixed-size lights. Add both to #10.

**New items:**

| # | Feature | PixInsight equivalent (confirmed) | Effort (estimate) | Notes |
|---|---|---|---|---|
| 44 | Text and leader annotation | Annotation | S | Burns labels into the image. |
| 45 | Temperature maps | B3Estimator | M | Blackbody colour-temperature estimation. |
| 46 | Shaped-object catalogs | ExtendedSources (XESD) | M | Ellipse and polygon outlines; data for #23. |
| 47 | Row and column defect removal | LinearDefectDetection, LinearPatternSubtraction | S | Fixes defects that CosmeticCorrection misses. |

**Already fixed in DarkField from this pass:** the auto-stretch shadows clip changed from −2.8σ (my original guess) to the documented ScreenTransferFunction default of −1.25σ. Tests pass.

## Opportunities from user complaints

These are where DarkField can do better than a straight copy:
- **Learning curve and jargon.** Several 2026 comparisons and forum threads cite it. Group tools in workflow order, not alphabetically.
- **No agreed step order.** Sources disagree on gradient-then-colour vs colour-then-gradient and on when to crop. Track whether each image is still linear (unstretched) or not, and warn when a linear-only tool runs on a stretched image.
- **WBPP setup pain.** Sensible automatic defaults and grouping (#10).
- **Price.** About €300 (from search snippets) plus paid ML add-ons. A free core plus open ML (#20) is a clear differentiator.

## Progress

- **2026-11-27:** #6 undo/redo (no previews), #2 stretches (ArcsinhStretch, GHS, AutoHistogram MTF), #3 colour basics (BackgroundNeutralization, ColorCalibration range mode, SCNR neutral methods), #8 crop to selection. See SPEC.md "Editing tools".
- **2026-11-27:** #1 gradient removal: automatic sampling plus a polynomial surface (subtract or divide), "Protect" regions, and a viewable background model. See SPEC.md "Gradient removal". Not done: DBE-style samples you place yourself, MGC/MARS, GraXpert-style ML.
- **2026-11-28:** #19a FITS keyword carry (load, save, header-only reads); #9 frame grading (stars, FWHM, eccentricity, noise, transparency, weights, outlier rejection); #11 weighted integration; #10 batch wizard (header plan with no-borrow matching, masters, per-light grading and registration, one weighted master per group, memory guard, cancel). See SPEC.md. Not done: PSF fitting and PSFSW, approval expressions, dark-flats, crash resume, streaming integration.
- **2026-11-28:** #5 PixelMath (own expression language: operators, functions, image statistics, named operand images, separate R/G/B, presets for screen-stars, HOO and SHO, result to mask); #7 masks (range mask, star mask, any edit blended through the active mask with invert and a red overlay); #19d star reduction (minimum filter through a star mask with a no-ring floor). See SPEC.md. Not done: star removal (#20) for the starless route; StarMask-style multiscale detection; MorphologicalTransformation as its own tool; mask painting; multiple stored masks; PixelMath variables and multi-statement expressions; a mask blur/convolution tool.
- **2026-11-29:** #13 cosmetic correction: master dark, auto-detect and defect list; CFA-aware; in the GUI and as an optional batch step. It is checked against the installed PixInsight through a black-box oracle harness (`tests/oracle_cosmetic.rs`): pixel-exact on 9 cases, including non-square frames and dark+auto interplay. Also: the XISF reader accepts embedded and inline blocks, and the installed menu and parameter inventory is in `research/installed-inventory.md` and `research/oracle/process-parameters.md`. Not done: DefectMap, LinearDefectDetection, and Sigma/Qty dark thresholds.
- **2026-11-29:** #11 integration upgrades, part 1 (`src/integrate.rs`). It has:
  - range rejection, min/max, percentile, sigma, Winsorized, linear fit and ESD rejection
  - five normalisation modes, mean or median combination, and rejection maps
  - controls in the batch wizard

  Checked against the installed PixInsight: mean, median, sigma, min/max, percentile, range, additive and multiplicative normalisation, raw-value rejection, the all-rejected fallback and the out-of-range rescale are exact on 6 cases. Winsorized, linear fit, ESD and the "with scaling" normalisations use published algorithms that don't match PixInsight 1.9.6. Not done: local normalisation, adaptive normalisation, PixInsight's weight modes.
- **2026-11-29:** #11 part 2: local normalisation (`src/localnorm.rs`), with the doc's formula and parameters and DarkField's own background estimator. It's a batch option with a scale picker. Compared with PixInsight's LocalNormalization on synthetic gradient frames, its residual background is 1.5–8× lower and the flux scales agree within 1 % (`tests/oracle_localnorm.rs`). Not done: .xnml, multiscale scale evaluation, local scale corrections, adaptive normalisation. **#11 is done.**
- **2026-11-29:** #12 registration (`src/stack.rs`):
  - triangle-similarity matching, RANSAC (1.9 px, 2000 iterations, early exit above 98% inliers) and a least-squares refit
  - rigid, similarity, affine or projective models
  - bilinear, bicubic or Lanczos-3 warp, clamped so ringing can't trigger integration's rescale
  - handles meridian flips, ±10% scale, 30% missing or extra stars, and 50% overlap

  Checked against the installed PixInsight's StarAlignment on 4 synthetic cases (`tests/oracle_registration.rs`): median star residual within 10% of PixInsight's on every case, about 0.09–0.13 px. Not done: surface-spline distortion correction, FFT/feature registration, mosaics and frame adaptation, drizzle data.
- **2026-11-29:** GUI redesign for beginners to experts (`src/gui/`, approved hi-fi mockup):
  - a six-step guided workflow (Stack, Prepare, Background, Colour, Stretch, Finish), each tool with one or two key controls and an Advanced fold-out
  - a dark "observatory" theme
  - a welcome screen
  - one-click "Stack N frames" that saves next to the lights by default
  - Linear/Stretched state label
  - status bar with Log and History
  - Cmd/Ctrl+O and S shortcuts

  Every old control is still reachable (checked by review). "Apply auto stretch" now applies the screen-preview stretch. Not done: before/after view, recent files, drag-and-drop, frame thumbnails.
- **2026-11-29:** #15 noise reduction (`src/denoise.rs`): MultiscaleLinearTransform with the starlet algorithm. Per-layer on/off, bias, soft-threshold noise reduction (threshold, amount, iterations) and the linear mask, in a "Reduce noise" card on the Finish step (beginner Strength slider, per-layer table under Advanced).

  Checked against the installed PixInsight with a black-box ladder (`tests/oracle_denoise.rs`, 23 cases): decomposition, borders, bias, shrink, amount, iterations, mask, RGB and range all match to ≤ 2.3e-6. The one divergence is the k-sigma noise estimate on structure-rich layers (up to 1e-3 at the 8 px layer).

  Click-through fixes: the beginner preset now sets amount (thresholds fixed at 3/2/1/0.5 σ), because scaling thresholds looked plastic. The linear mask is off by default, because at PixInsight's default amplification it disables noise reduction on typical stacks.
- **2026-11-29:** #16 deconvolution (`src/deconv.rs`): Richardson–Lucy with a parametric PSF (Gaussian, PixInsight's VarShape, Moffat), star-measured PSF (`estimate_psf`), wavelet-regularised residual, dark-ring protection, luminance or per-channel mode, no-data masking. GUI: "Sharpen stars" card at the top of the Stretch step, linear data only, iterations slider; ring protection and σ override under Advanced.

  Checked against PixInsight (`tests/oracle_deconv.rs`): PSF kernel, truncation, RL update, borders, final clamp and per-channel RGB match to ≤ 9e-7. Regularisation matches at 1–2 layers; at 3 or more layers, and on long runs, it drifts up to 4e-4 (cause not found). Deringing and luminance mode are DarkField's own design. On the Rosette stack, median star FWHM goes from 3.67 to 1.95 px in about 1.3 s.

  Colour additions driven by the user's Rosette data: CIE L*a*b* saturation (`src/color.rs`), one-click star white balance, a colour-safe linked auto stretch, and Siril float FITS (max ≤ 2) no longer opening black.
- **2026-11-29:** mono LRGB(+Ha) path, tested on the user's M101 data (269 FITS frames, ready-made master darks and flats).
  - Batch stacking aligns every filter group to one shared reference. M101 groups were up to 71 px apart; afterwards the masters line up within 0.1 px.
  - Ready-made masters (IMAGETYP "Master …") no longer trigger the "group of 1" warning.
  - New "Combine filter masters" card at the top of the Colour step, ChannelCombination (`color::combine`). It sorts files into R/G/B/Ha by FILTER keyword or file name, aligns the masters to each other, adds Ha into red above its background, and crops to the area all channels cover. It folds away once the image is RGB.
  - Full guided run on M101: combine → remove gradient → balance from stars → sharpen stars → auto stretch → saturation. Result: blue arms, pink Ha knots, neutral sky, no colour fringes.
  - Deconvolution GUI default is now 5 iterations (10 gave bright second lobes around bright stars on the Rosette).

  Not done: MultiscaleMedianTransform, median-wavelet, MultiscaleTGVDenoise, k-sigma thresholding, deringing, residual bias in the API.
- **Deferred within these items:**
  - previews
  - ColorCalibration structure detection
  - SCNR mask methods
  - DynamicCrop rotation and scaling in the GUI (the engine is done)
- **2026-11-29:** #18 Canon CR2 reader (`src/cr2.rs`, pure Rust): bit-exact against LibRaw on the Rosette frames, about 50 ms per frame. Batch grouping now merges exposures per filter, matches flats across gain, and aligns every filter's master to one reference. The full plan for the remaining features is in `plan/` (25 packages, 8 waves; see `plan/RECONCILE.md`).
- **2026-11-29:** P25a + P22-A0: edits run on a worker with progress and Cancel; the UI no longer freezes (Combine, Sharpen stars, Reduce noise, large-file Open). Every tool button is now a typed `ops::Op` (19 variants, text form for later presets and workflows).
- **2026-11-29:** #18 export JPEG/PNG/TIFF (+EXIF/XMP, BigTIFF), FITS write, raster import, SER, tile-compressed FITS, compressed XISF, DNG/ARW/RAF/NEF (uncompressed); not done: CR3, compressed RAF, NEF lossless, WebP, JPEG XL. GUI: "Save as…" (XISF, FITS 32-bit, TIFF 16/32f; Cmd/Ctrl+S), Finish → "Export for sharing" (JPEG q90 default, PNG, TIFF Deflate; screen stretch baked in for linear data), 8-bit rasters open as "Stretched" and 16-bit ones ask, Prepare → "Extract SER frames" for `.ser` files, and an About popover with the font credits. See SPEC.md "File I/O".
- **2026-11-29:** #8 geometry done (`src/geometry.rs`): FastRotation, Rotation, Resample, IntegerResample, DynamicCrop (engine) and auto-crop of stacking edges; #42 shared interpolation layer (`src/interp.rs`, API frozen; registration migration pending in P08). Checked against PixInsight 1.9.6: FastRotation, IntegerResample, Rotation, Resample and DynamicCrop exact on synthetic cases; the quintic B-spline clamp differs by up to 7e-3. GUI on Prepare: "Auto-crop stacking edges" as the primary of the crop card, a Rotate card (angle, clockwise, lossless 90°/180°/mirror buttons) and a Resize card (percent, long edge, integer binning); interpolation, clamp, smoothness and gamma under Advanced. Channel combination now crops with the same auto-crop (larger crops on M101). Not done: a DynamicCrop box editor in the GUI.
- **2026-11-29:** #19 local contrast (`src/contrast.rs`): LHE (CLAHE), HDRMT, UnsharpMask, hue-curve saturation, convolution. GUI on Finish: "Bring out faint structure", "Tame bright cores", "Sharpen" (amount 0.3), disabled until stretched; "By hue" curve in the Saturation card; "Soften mask" in the Masks card. Oracle status: UnsharpMask ≤ 2.2e-5, ExponentialTransformation ≤ 1.2e-7 and Convolution ≤ 5.4e-7 exact; LHE ~2e-2 off (clip law unresolved); HDRMT core law is DarkField's own gentler design (90th-percentile knee). Not done: HDRMT median mode, deringing, ExponentialTransformation in the GUI.
- **2026-11-29:** #17, #35, LRGB and ChannelExtraction (`src/narrowband.rs`): LinearFit (exact, ≤ 6e-8 at the default range), SHO/HOO/HSO/Foraxx palettes with alignment and LinearFit, DarkField's own "Balance narrowband palette", LRGBCombination (≤ 9e-7), CorrectMagentaStars (doc formula, not oracle-tested), ChannelExtraction (≤ 5.4e-7). GUI: Combine card mode pills RGB(+Ha) / Narrowband / LRGB, "Match channel levels" and "Balance narrowband palette" on Colour, "Fix magenta stars" on Finish, "Extract channels" under PixelMath. Not done: byte-exact NarrowbandNormalization (third-party, no doc), NBRGBCombination, OSC dual-band extraction.
- **2026-11-29:** #32 + #2 rest (`src/stretch.rs`): MAS, AdaptiveStretch, MaskedStretch, LFHH, GHS live curve/presets; MAS contrast recovery uses a binned-median large scale until P07 MMT. MAS mono matches PixInsight ≤ 4.2e-7 (clip and midtones); MaskedStretch 2.6e-4 at 100 iterations; AdaptiveStretch's curve and MAS highlight compression, RGB clip and MaskedStretch's clip fraction are DarkField's own (SPEC). GUI: "Smart stretch" (Recommended; GUI defaults aggressiveness 0.95 / scale 128 px, matched to the auto stretch's contrast on Rosette and M101), "Masked" and "Adaptive" pills (noise-derived threshold, curve plot, "Open in Curves"), GHS plot with draggable SP/LP/HP, presets, pick-SP, Luminance mode and "Apply and continue", Finish "Fuzzy local contrast". Defaults changed: "Fix magenta stars" Average/0.8, "Bring out faint structure" strength 0.15. Save as/Export no longer double the extension.
- **2026-11-29:** #44 text/leader done (`src/text.rs`, Finish card "Add text": click to place, optional leader click, size, colour, shadow); AnnotateImage in wave 4.

## Suggested order

1. Undo and history (#6).
2. Stretches, colour basics, channel combination and geometry (#2, #3, #4, #8). All small, and together they make a complete basic workflow.
3. Gradient removal, ABE-style first (#1).
4. Frame grading and the batch wizard (#9, #10).
5. PixelMath, masks and star reduction (#5, #7, #19d).
6. Registration and integration upgrades (#11, #12, #13), plus FITS keywords (#19a) before the wizard in step 4.
7. Classic noise reduction and deconvolution (#15, #16).
8. Plate solving, then SPCC, annotation and mosaics (#21–#24).
9. ML tools (#20).
- **2026-11-29:** #10 rest + #41 registration (P08): distortion correction (thin-plate spline, `src/distortion.rs`; synthetic corners 1.35 → 0.10 px, M101 0.85 → 0.65 px), FFT/Fourier–Mellin registration with batch fallback for frames whose stars don't match (`src/fftreg.rs`), 12 interpolations incl. Lanczos-5 and Auto, clamping threshold. Against PixInsight StarAlignment on 4 synthetic cases our residuals are at or below its own. GUI: Stack → Fine-tune → Alignment gains the full interpolation list, "limit ringing", "correct lens distortion" and "rescue frames without matched stars". Not done: feature-based registration, mosaics.
- **2026-11-29:** #11 rest + #43 integration (P09): BWMV scale normalisation (exact), Winsorized cutoff, large-scale (trail) rejection, minimum/maximum/biweight combine, "Keep background level" out-of-range default (one bad pixel no longer moves the master), streaming integration (120 Rosette lights peak 3.8–4.0 GB instead of ~14.6 GB), FastIntegration above 150 frames, crash resume ("Resume stacking"), mixed frame sizes, JSONL run log, weights optimiser engine. 12 oracle cases exact against PixInsight 1.9.6. Not done: run-report panel and weights optimiser GUI.
- **2026-11-29:** #15 part (P07a): TGV noise reduction (`src/tgv.rs`; Rosette background σ −55 % with star sizes unchanged) and median-transform noise reduction (`denoise::apply_mmt`, exact against PixInsight up to scale 4). Finish → Reduce noise now offers Multiscale, TGV (Strength capped at 0.75: ours is stronger than PixInsight's at the top end) and Median. Not done: MURE, linear defect tools (P07b), TGV speed (31.6 s on M101 vs a 25 s budget).
- **2026-11-29:** #14 + #25 debayer and drizzle (P06): VNG debayer is the new default (`src/debayer.rs`; Rosette stars 3.91 vs 4.14 px, colour noise 0.67×), plus Superpixel and X-Trans; DrizzleIntegration with CFA (Bayer) drizzle, square/circular/Gaussian drops, fast mode and rejection (`src/drizzle.rs`). Rosette 2× drizzle: 7816×5204, stars 3.53 px (scaled) vs 3.81 px. GUI: "Colour reconstruction" on Prepare and in Calibration; Output tab "also make a drizzled master". Stack master vs Siril re-measured: FWHM 3.88 (was 4.06) vs Siril 3.67. Not done: drizzle oracle within 1e-5 (4.8–5.6e-5), X-Trans oracle.
- **2026-11-29:** #15 rest + #47 (P07b): MURE noise reduction for mono stacks (`src/mure.rs`; M101 background σ −88 % with the galaxy core within 0.5 %, noise model matches the camera within 5 %), detector settings from flat/dark pairs, and line pattern correction (`src/pattern.rs`: column/row defect detection and subtraction). GUI: Reduce noise → "MURE" (gain, read noise, frames, read from header) and Prepare → "Remove line patterns". Not done: defect-detection GUI, line-pattern step in the batch, a PixInsight oracle (dialog scripts only).
- **2026-11-30:** Wave 2 click-through on the Rosette and M101 data (not clicked: Rows mode, Bilinear/Superpixel debayer, TGV Advanced, drizzle 2×/3× and drop shape, mixed sizes, Grading/Cosmetic tabs, a successful MURE run on a calibrated master; Windows build compile-only). File dialogs resized without crashing (Add files, Open…, Save as…). Fixed: stripe removal no longer touches stacking borders or vignetted edges; MURE refuses to run when it would add noise (uncalibrated data); resume footer layout. User guide PDF (`docs/guide/`) and rebuilt Mac/Windows beta. **Wave 2 complete.**
