# P09 — Integration, the rest: parity rejection, scaling normalisation, biweight, large-scale rejection, resume, mixed sizes, diagnostics

> ROADMAP items: #11 rest, #43 (WBPPLogAnalysis-style diagnostics: **P09 emits the structured run log from `batch.rs`; the analysis/report UI is P23's `diagnostics.rs`** — P23 already claims #43; M6b is DROPPED: P23 analyses, RECONCILE row 26), #10 additions (WBPP 3.1 crash resume, mixed-size lights) · Wave: 2 · Effort: L · Depends on: P08 M1/§7 batch block (for M5 mixed sizes only; M1–M4 independent) · Parallel-safe with: P07. **Run before P06** (both edit `src/batch.rs`; README conflict matrix).

## 1. Goal and user value
The stacker works but diverges from PixInsight exactly where users notice: Winsorized, linear-fit and ESD rejection, "with scaling" normalisation, and a master whose background level can be set by a single bad pixel. On M101 the master's black level moved with the lowest pixel of the stack.

This package does the following:
- Closes the rejection and normalisation gaps.
- Adds biweight combination and large-scale rejection (satellite trails, plane wakes).
- Fixes the out-of-range rescale so one pixel can't move the whole master.
- Makes a long batch resumable after a crash.
- Lets lights of different sizes stack into one master.
- Explains a batch run the way WBPPLogAnalysis does: problems, per-frame table, abnormal values.

All of this is on the Stack step. Stacking appears in 16/30 videos and WBPP in 14 sources (the most-cited feature, ROADMAP Tier 1 #10).

## 2. PixInsight reference (clean-room sources only)

### 2.1 Docs used
- ImageIntegration: **no local doc** (obsolete folder; summarised in `research/official-docs.md` "ImageIntegration (obsolete)").
- `/Applications/PixInsight/doc/tools/FastIntegration/FastIntegration.html` §2.12: **the Winsorized algorithm with the cutoff, as pseudocode** (equations eqn_0016 and eqn_0018, rendered with qlmanage). This answers the open question in `research/oracle/integration.md`; see §2.3.
- `/Applications/PixInsight/doc/docs/ImageWeighting/ImageWeighting.html`: weights, robust Chauvenet, biweight midvariance (BWMV).
- `/Applications/PixInsight/doc/scripts/WeightsOptimizer/WeightsOptimizer.html`: the gradient-descent weights optimiser (doc §2.2).
- `/Applications/PixInsight/doc/scripts/WBPPLogAnalysis/WBPPLogAnalysis.html`: problems, groups, frames, the abnormal-results table (doc Table 1) and the extra checks (doc §3).
- `research/official-tutorials-and-releases.md`:
  - WBPP 3.1.0: "crash recovery that resumes from the last finished step, mixed-size lights merged into one master when registration is on"
  - ImageIntegration 1.8.0: "biweight location combination"
- `research/oracle/integration.md`: what is already exact, and what failed.
- **Script sources are forbidden** (WBPP, WBPPLogAnalysis, WeightsOptimizer are PJSR under `/Applications/PixInsight/src/scripts`).

### 2.2 Parameters (verbatim subset of `ImageIntegration`, `research/oracle/process-parameters.md`)
```
combination = 0
biweightCutoff = 6
biweightEpsilon = 0.5
biweightGuard = 0.10000000149011612
biweightGuardSamples = 2
weightMode = 7
weightScale = 2
weightOvershootProtection = false
weightOvershootThreshold = 0.10000000149011612
weightOvershootLimit = 0.949999988079071
minWeight = 0.004999999888241291
normalization = 3
rejection = 0
rejectionNormalization = 1
sigmaLow = 4
sigmaHigh = 3
winsorizationCutoff = 5
linearFitLow = 5
linearFitHigh = 4
esdOutliersFraction = 0.30000001192092896
esdAlpha = 0.05000000074505806
esdLowRelaxation = 1
rcrLimit = 0.10000000149011612
ccdGain = 1
ccdReadNoise = 10
ccdScaleNoise = 0
clipLow = true
clipHigh = true
rangeClipLow = true
rangeLow = 0
rangeClipHigh = false
rangeHigh = 0.9800000190734863
largeScaleClipLow = false
largeScaleClipLowProtectedLayers = 2
largeScaleClipLowGrowth = 2
largeScaleClipHigh = false
largeScaleClipHighProtectedLayers = 2
largeScaleClipHighGrowth = 2
generateBiweightRejectionMaps = false
subtractPedestals = false
truncateOnOutOfRange = false
outputRangeLow = 0   outputRangeHigh = 0        (read-only results)
finalScaleEstimateRK/G/B, finalLocationEstimateRK/G/B, finalNoiseEstimateRK/G/B   (read-only results)
```
Enum codes (`research/oracle/integration.md`):
- rejection: 0 none, 1 MinMax, 2 Percentile, 3 Sigma, 4 Winsorized, 5 Averaged sigma, 6 LinearFit, 7 CCD, 8 ESD, 9 RCR
- normalization: 0 none, 1 additive, 2 multiplicative, 3 additive with scaling, 4 multiplicative with scaling, 5 local, 6 adaptive
- rejectionNormalization: 0 none, 1 scale, 2 equalize fluxes
- combination: 0 average, 1 median, 2 minimum, 3 maximum. **Biweight's code is unknown: look up `ImageIntegration.prototype.<Name>` by enumerating prototype constants, never guess.**

### 2.3 Algorithms as documented
**Winsorized sigma clipping** (FastIntegration doc eq. 16 and 18; the ImageIntegration doc gives the same loop without the cutoff):
```
C_W ← W_cutoff                         (winsorizationCutoff, default 5)
do
  m ← median(x); σ ← stddev(x); t ← x
  do
    m0 ← m − 1.5σ; m1 ← m + 1.5σ
    Winsorize(t): if C_W > 0: t_i ← m for t_i > m + C_W·σ or t_i < m − C_W·σ   (cutoff: extreme → median, not clamp)
                  then t_i ← m0 if t_i < m0; m1 if t_i > m1; else t_i
    m ← median(t); σ0 ← σ; σ ← 1.134·stddev(t)
  while |σ − σ0|/σ0 > q                (q = 0.0005, doc)
  n ← 0; for each x_i: if (m − x_i)/σ > s_low or (x_i − m)/σ > s_high: reject, n += 1
  N ← N − n; C_W ← 0                   (cutoff applies on the first outer pass only)
while n > 0 and N > 3
```
Our `integrate.rs` lacks the cutoff step and its first-pass-only rule. This is the most likely cause of the "1.27× sample SD, depends on the probe, winsorizationCutoff changes results" finding.

Open detail [oracle]: is `stddev` N or N−1, and is the Winsorize test against the *current* m and σ inside the inner loop? The pseudocode says it is evaluated with the m and σ passed in each iteration.

**Sigma clipping** (FastIntegration eq. 9): reject when (m−x)/σ > s_low or (x−m)/σ > s_high. Already oracle-exact.

**Linear fit** (ImageIntegration doc): sort, fit y = a·i + b minimising mean absolute deviation, s = mean |residual|, reject beyond s_low/s_high, repeat. PixInsight 1.9.6 differs (`integration.md`). The 1.9.6 defaults (low 5 / high 4) also differ from the obsolete doc (5 / 2.5), so the algorithm probably changed. **Unknown:** the scale estimator and the fit.

**ESD**: generalised ESD (Rosner 1983). `esdLowRelaxation = 1` is unimplemented. **Unknown:** how the relaxation enters (hypothesis: the low-side critical value is multiplied by the relaxation).

**Biweight midvariance** (ImageIntegration doc via official-docs.md):
```
Y = (X − M)/(9·MAD); a = [|Y| < 1]; BWMV = N·Σ a(X−M)²(1−Y²)⁴ / [Σ a(1−Y²)(1−5Y²)]²
```
Reference: Beers, Flynn & Gebhardt 1990, AJ 100, 32, doi:10.1086/115487.

**Biweight location combination** (1.9.6, ImageIntegration 1.8.0). Tukey's biweight M-estimator, parameters `biweightCutoff` 6, `biweightEpsilon` 0.5, `biweightGuard` 0.1, `biweightGuardSamples` 2. The FFTRegistration doc §3.4 describes its own biweight: "iterated from the median until the change < ε·smallest normalised noise, ten iterations at most", with weights per frame noise. **Unknown:** the meaning of the epsilon, guard and guard-samples values in ImageIntegration.

**Weights** (ImageWeighting doc): weighted mean `I = Σw_i I_i / Σw_i`. DarkField passes its own grading weights. PixInsight's weight modes are out of scope (see §3).

**WeightsOptimizer** (doc §2.2):
- Gradient descent on positive weights. Finite-difference gradient with step δ (0.001–0.1).
- Clip to w_min, then normalise so the best frame has weight 1.
- Halve the learning rate on no improvement, up to the max number of halvings.
- Stop when |ΔC|/C < threshold.
- Objectives include SNR, FWHM, eccentricity and PSF signal on the integrated image, optionally over a subregion.
- **Defaults: not stated in the text** (shown only in UI screenshots). DarkField's own defaults are labelled as design choices.

**Large-scale rejection** (parameter names only, no doc text):
- The parameters (`largeScaleClipHigh`, `…ProtectedLayers` 2, `…Growth` 2) imply rejecting large connected structures in the rejection maps.
- **Hypothesis to test** [oracle]: the per-frame rejection mask is decomposed and the first `protectedLayers` wavelet layers are removed (so small rejected structures survive and only large ones remain). The remaining mask is then dilated by `growth` px and those pixels are rejected.

**Out-of-range rescale** [oracle, implemented]: with `truncateOnOutOfRange = false` (the default), if any output is < 0 or > 1, the *whole image* is linearly rescaled from [min, max] to [0, 1]. `outputRangeLow`/`High` report min and max.

### 2.4 The M101 "lowest pixel" issue
**Observation** (user's M101 batch, [oracle] rule above): additive normalisation plus a dark-subtracted, flat-fielded frame produces a few negative outputs (a cold or dead pixel, an edge row, a normalisation offset pushing near-zero sky below 0). The rescale then maps the single lowest pixel to 0. The master background then sits at (bg − min)/(max − min), which varies between groups and filters by the value of one pixel. Combine-filter-masters then needs a stronger background neutralisation.

**What is verified:**
1. The rescale rule above (integration oracle, exact).
2. `rangeClipLow = true` with `rangeLow = 0` is PixInsight's **default**. It rejects pixels ≤ 0 *before* normalisation, but cannot stop *normalised* values from going below 0 (`research/oracle/integration.md`: range rejection runs on raw values).
3. ImageCalibration's output pedestal / auto pedestal (SPEC "Automatic output pedestal") keeps calibrated *frames* positive.
4. `subtractPedestals` (default false) and `truncateOnOutOfRange` (default false) exist.

**What PixInsight users do (unverified, from forum search only):** they set an output pedestal in calibration, and WBPP exposes it (PixInsight forum "WBPP output pedestal setting", https://pixinsight.com/forum/index.php?threads/wbpp-output-pedestal-setting.20457/; Cloudy Nights "Pixinsight Output Pedestal (When/Why)?", https://www.cloudynights.com/forums/topic/614418-pixinsight-output-pedestal-whenwhy/). No source addressed the integration rescale directly. Each claim is turned into an oracle rung (§5 L6) rather than assumed.

**Proposed fix (design choice, pending L6):** a new `Params.out_of_range: OutOfRange` with three modes:
- `RescaleMinMax`: today's behaviour, oracle-exact. The default only for the oracle test.
- `Truncate`: equivalent to `truncateOnOutOfRange = true`.
- `RescaleRobust` (the batch default): high side: values > 1 are truncated to 1 when they are fewer than 1e-4 of the pixels (one hot or saturated outlier must not dim the whole master either); otherwise the image is divided by its max (genuine data above 1). Low side: values below 0 are clamped to 0 only if they are fewer than 1e-4 of the pixels; otherwise add a constant pedestal = −(0.01 % quantile), recorded in `PEDESTAL`.

This mirrors DarkField's documented auto-pedestal rule (SPEC "Automatic output pedestal" uses the same 0.01 % / 1e-4 numbers). Acceptance: planting one −0.5 pixel in one frame moves the master median by < 1e-6.

## 3. Scope
**In** (milestones):
1. **M1, rejection parity:**
   - Winsorized with cutoff (doc pseudocode)
   - linear fit and ESD, re-probed with the ladder; time-box 3 rounds each, then ship the doc algorithm labelled "differs"
   - `esd_low_relaxation`
   - averaged sigma clipping (Poisson-aware, doc "averaged sigma") and RCR, only if the oracle ladder pins them in ≤ 2 rounds; otherwise deferred
2. **M2, scaling normalisation:**
   - The new oracle approach in §5 L3: read PixInsight's *reported* per-frame scale and location rather than fitting pixels.
   - `rejectionNormalization` "scale" (1) as a separate key normalisation.
   - Biweight midvariance as an estimator option.
3. **M3, combination and out-of-range:**
   - `Combine::Biweight` (Tukey M-estimator) and Min/Max combination (codes 2 and 3)
   - the `OutOfRange` modes (§2.4)
   - large-scale rejection (hypothesis-tested)
4. **M4, WeightsOptimizer:** `src/weights_opt.rs`, gradient descent over weights using DarkField's own integrate on a subregion, with objective SNR (the ImageWeighting SNR estimator) or FWHM (`grade`).
5. **M5, batch robustness** (`src/batch.rs`):
   - **Crash resume:** a run journal `darkfield_run.json` in the output folder records the plan hash and finished steps (master paths, per-light calibrated temp files, grades, registrations, finished masters). "Resume" skips finished steps when the inputs' (path, size, mtime) and the options hash match. Temp files are kept until the group's master is written, but only when resume is enabled; the existing `TempFiles` drop is kept otherwise.
   - **Mixed-size lights:** frames that differ only in size form one light group when registration is on. The reference is the largest frame (WBPP 3.1 says "merged into one master"; which frame sets the canvas is unknown, design choice), and every frame is warped onto its canvas with P08's `warp_with`.
6. **M6, diagnostics (#43):** `src/runlog.rs`. **M6a (always): the event writer + batch emission** (the one serial `batch.rs` edit P23 §4.3 needs, done here so P23 never edits `batch.rs`; event set agreed with P23's `diagnostics::Event` — P23's parser reads this JSONL). **M6b (`analyze`, `to_markdown`, `frames_csv`) is DROPPED (RECONCILE row 26): P23 owns the analysis via `diagnostics::read_runlog(path) -> Result<RunRecord, String>`. P09 owns `runlog::{RunLog, Event}` and the only `batch.rs` emission, to `<out>/logs/<UTC>.jsonl`.**
   - The batch writes a structured log `logs/<UTC yyyymmddhhmmss>.jsonl`: one JSON object per event (doc: WBPP logs are named by UTC time). Events cover groups, operations, per-frame measurements, warnings and errors.
   - (Dropped with M6b; P23 does this.) `analyze(path) -> Analysis` produced the problems (deduplicated messages with counts), the per-frame table, abnormal values (doc Table 1 thresholds, a 5 robust-σ default, minimum differences, groups of ≥ 5 frames) and the doc §3 checks that apply to DarkField (list in §4.2).
   - Export as Markdown and CSV.
7. **M7, FastIntegration mode:** for groups of more than 150 frames (WBPP 2.8 auto-threshold, `official-tutorials-and-releases.md`), integrate in batches of 50 (`integrationBatchSize`): reject within each batch, accumulate survivors into running sums, final mean. Fast alignment (searching each star near its previous position) is optional. It reuses `stack::register` with a neighbourhood-limited matcher if time permits, otherwise the full matcher (`ponytail:`).

**Out / deferred:**
- PixInsight weight modes (PSFSW, PSF SNR): DarkField's own grading weights stand (SPEC "Frame grading").
- CCD noise model clipping (code 7).
- Adaptive normalisation (6). Local normalisation already exists separately.
- Drizzle data: P06.
- Reading real WBPP log files (text format undocumented). DarkField analyses its own logs only; add a WBPP text parser only if users ask.
- The PDF report.

## 4. Design

### 4.1 Frozen public API
```rust
// src/integrate.rs — changed. Reject enum gains NO variants (gui/steps.rs:780 matches it exhaustively);
// new behaviour lives in new Params fields with Default.
pub enum Combine { Mean, Median, /* new */ Biweight, Minimum, Maximum }   // ⚠ gui/steps.rs:823 uses radio_value, not match → safe
pub struct Params {
    pub combine: Combine, pub normalize: Normalize, pub reject: Reject, pub clip_low: bool, pub clip_high: bool,
    pub range_low: Option<f32>, pub range_high: Option<f32>, pub reject_normalized: bool,
    // new (all have Default; `Params { .. }` literals in tests/oracle_integration.rs:66 must add `..Default::default()`
    //      — that one literal is listed in §7 as a changed file):
    pub winsorization_cutoff: f32,        // 5 (doc/PJSR); 0 = pseudocode loop without the cutoff step
    pub esd_low_relaxation: f32,          // 1 (PJSR)
    pub scale_estimator: ScaleEstimator,  // design default after M2 oracle; today AvgDev
    pub reject_norm: RejectNorm,          // None (=raw, oracle-exact) | Scale | EqualizeFluxes; replaces reject_normalized when not Legacy
    pub large_scale: Option<LargeScale>,  // None (PJSR default off)
    pub biweight: BiweightParams,         // cutoff 6, epsilon 0.5, guard 0.1, guard_samples 2
    pub out_of_range: OutOfRange,         // Default = RescaleMinMax ([oracle] exact); batch sets RescaleRobust
}
pub enum ScaleEstimator { AvgDev, Mad, Bwmv, Iks /* only if M2 finds it */ }
pub enum RejectNorm { Legacy /* use reject_normalized bool */, None, Scale, EqualizeFluxes }
pub struct LargeScale { pub low: Option<(usize, usize)>, pub high: Option<(usize, usize)> } // (protected layers, growth)
pub struct BiweightParams { pub cutoff: f32, pub epsilon: f32, pub guard: f32, pub guard_samples: usize }
pub enum OutOfRange { RescaleMinMax, Truncate, RescaleRobust }
pub struct Output { pub image: Image, pub reject_low: Image, pub reject_high: Image,
    /* new */ pub stats: IntegrationStats }
pub struct IntegrationStats { pub rescale: Option<(f32, f32)> /*(lo, hi) mapped to [0,1]; None = no rescale; P06 reads it (row 23)*/, pub per_frame_location: Vec<Vec<f32>>, pub per_frame_scale: Vec<Vec<f32>>,
    pub out_min: f32, pub out_max: f32, pub pedestal_added: f32, pub rejected_low_pct: Vec<f32>, pub rejected_high_pct: Vec<f32> }
pub fn integrate(frames: &[Image], weights: Option<&[f32]>, p: &Params) -> Result<Output, String>;  // unchanged signature
pub(crate) fn normalization(frames: &[Image], p: &Params) -> Vec<Vec<(f32, f32, f32)>>; // per frame, per channel: (off, fac, add); P06 calls it (row 24)
pub fn biweight_midvariance(v: &[f32]) -> f32;            // pub for P07/P18 reuse
pub fn biweight_location(v: &[(f32, f32)], p: &BiweightParams) -> f32;

// src/weights_opt.rs — new
pub enum Objective { Snr, Fwhm, Custom(fn(&Image) -> f32) }
pub struct OptParams { pub step: f32 /*0.01*/, pub learning_rate: f32 /*0.5*/, pub max_halvings: usize /*8*/,
    pub threshold: f32 /*1e-4*/, pub min_weight: f32 /*0.005 = PJSR minWeight*/, pub roi: Option<(usize, usize, usize, usize)>, pub max_iter: usize /*50*/ }
pub struct OptResult { pub weights: Vec<f32>, pub history: Vec<(Vec<f32>, f32)> }
pub fn optimize(frames: &[Image], start: &[f32], ip: &crate::integrate::Params, obj: Objective, p: &OptParams,
                progress: &crate::progress::Progress) -> Result<OptResult, String>;

// src/runlog.rs — new
pub struct RunLog { /* file handle */ }
impl RunLog { pub fn create(out_dir: &Path) -> Result<RunLog, String>; pub fn event(&mut self, e: &Event); }
pub enum Event { RunStart { version: String, options_hash: u64 }, Group { key: String, kind: String, frames: usize },
    Op { group: String, name: String, status: OpStatus, secs: f32, detail: String },
    Frame { group: String, path: PathBuf, step: String, status: FrameStatus, values: Vec<(String, f64)>, reason: Option<String> },
    Warn { group: Option<String>, msg: String }, Error { group: Option<String>, msg: String }, RunEnd { secs: f32 } }
// Analysis (analyze, to_markdown, frames_csv) dropped: P23 `diagnostics::read_runlog` (RECONCILE row 26).

// src/batch.rs — changed (table §7)
pub struct RunOptions { /* existing fields */ pub resume: bool, pub mixed_sizes: bool, pub fast_integration_above: Option<usize> /*Some(150)*/ }
```

### 4.2 Algorithm steps and constants

| Item | Value | Label |
|---|---|---|
| Winsorized | doc pseudocode §2.3; q = 5e-4; 1.5σ; 1.134; cutoff 5 → median on the first outer pass | doc (FastIntegration eq. 16/18) |
| Inner-loop σ: N or N−1 | sample N−1 to start | [oracle] L1 decides |
| Linear fit, ESD | re-probe with the ladder (`tools/ladder.py`); ship the doc algorithm if not reproduced | doc / [oracle] |
| BWMV | Beers et al. 1990 formula, MAD of the stack, constant 9 | doc |
| Biweight location | Tukey, c = `cutoff`·MAD-scale, iterate from the median ≤ 10 times until the change < ε·σ_noise_min | doc (FFTRegistration §3.4) + PJSR names; guard semantics [oracle] L5 |
| Scale normalisation | x' = (x − m_k)·s_0/s_k + m_0 (additive), x' = x·(m_0/m_k)·… (multiplicative) | doc; estimator [oracle] L3 |
| Large-scale rejection | hypothesis §2.3; starlet from `denoise::starlet`; dilation by `growth` px | hypothesis, [oracle] L4 |
| OutOfRange::RescaleRobust | §2.4; 1e-4 fraction, 0.01 % quantile, PEDESTAL written | design choice (mirrors SPEC auto pedestal) |
| Resume key | FNV-1a 64 over (sorted input paths, sizes, mtimes, serialised RunOptions minus out_dir) | design choice |
| Journal | `darkfield_run.json` rewritten atomically (write `.tmp` then rename) after each finished step | design choice |
| Mixed sizes | group key drops (w, h) when `mixed_sizes` and registration is on; canvas = largest frame; masters/flats still matched per size | design choice (WBPP 3.1 behaviour named, not specified) |
| Abnormal thresholds | doc Table 1 verbatim, applicable subset below | doc |
| FastIntegration batch | 50 per batch; reject per batch (Winsorized default, sigma below 15–20 frames); mean of survivors over all batches | doc |

Abnormal values DarkField can measure today (doc Table 1 rows; the rest are skipped):

| Value | Abnormal side | Minimum difference |
|---|---|---|
| Output pedestal | high | 100 DN and the median |
| Dark scaling factor | both | 25 % of median |
| Corrected pixels (cosmetic) | high | 100 px and the median |
| FWHM | high | 25 % |
| Eccentricity | high | 0.15 |
| Stars | low | 10 stars and 50 % |
| Background median | high | the median |
| Noise | high | 50 % |
| Registration star matches | low | 20 and 70 % |
| RMS error | high | 0.1 px and the median |
| Scale | both | 0.01 |
| Local-normalisation scale | both | 50 % |
| Low/high rejection % | high | 2 / 3 points and 2× the median |
| Integration weight | high | 4× the median |

Doc §3 checks that apply to DarkField:
- calibrated range max > 10 or min < −10
- light calibrated with a dark of another exposure without optimisation
- light without a flat
- cosmetic map > 2 % of pixels
- frames lost by integration
- mirrored registration
- distortion model not converged (P08)
- local-normalisation k from < 100 stars
- incomplete log
- pauses > 10 min between lines

### 4.3 Data
None new.

### 4.4 Dependencies
None. JSON is hand-written (flat objects, numbers and strings). Parsing uses a ~60-line reader for our own flat format. `ponytail:`: own flat-JSON reader; switch to `serde_json` only if the format grows nesting (that would need a dependency justification).

### 4.5 Performance (16 MP RGB × 20 frames, release)

| Operation | Budget |
|---|---|
| Winsorized with cutoff | ≤ 1.3× today's Winsorized time |
| Biweight combination | ≤ 2× mean+Winsorized |
| BWMV per frame | ≤ 0.3 s |
| Large-scale rejection | ≤ +30 % of integration time |
| WeightsOptimizer (ROI 512², 20 frames) | ≤ 60 s |
| `analyze` on a 2000-frame log | ≤ 1 s (moves to P23 `read_runlog`; RECONCILE row 26) |
| Resume skip of a finished group | ≤ 2 s |

## 5. Oracle plan
Harness: `research/oracle/tools/iix.py` and `ladder.py` (existing). New rungs go in `tests/oracle_integration.rs` as additional cases. The existing 6 cases must stay exact.

- **L1 Winsorized + cutoff:**
  - ladder `wi_h{2,3,4}` × `winsorizationCutoff` ∈ {3, 5, 10}
  - our new loop vs PixInsight on the probe flip boundary
  - target: boundary within one probe step (0.0015), and the full 11-frame case ≤ 1e-6
  - sub-questions: N vs N−1; is the cutoff test before or after the clamp (pseudocode: before)
- **L2 Linear fit / ESD:**
  - two more ladder rounds with a monotone ramp base; hypotheses: L2 regression with RMS scale on the sorted values, and the mean-absolute-deviation scale with the 1.9.6 defaults
  - ESD: `esdLowRelaxation` ∈ {1, 2, 4} with low-side probes
  - time-box 3 rounds each, then label "differs" in SPEC
- **L3 Scaling normalisation, new approach** (8 pixel-fit estimators failed before):
  1. Run normalisation 3 on 5 frames with known scale factors (×1, ×1.3, ×0.7, ×2, ×0.5 around different medians, plus noise) and **read the process instance's read-only results** after execution: `finalScaleEstimateRK/G/B` and `finalLocationEstimateRK/G/B` (PJSR block above), plus any per-frame values the console prints. Save the console log with the PJSR `console` text, and the output XISF properties and FITS keywords (e.g. `HISTORY`/`ImageIntegration.*` properties).
  2. If per-frame scales appear, fit only the estimator, not the pipeline.
  3. If only final values appear, use frames with a pure scale relation (y = k·x exactly, no noise): then any consistent estimator gives s_k/s_0 = k. Mismatch at that point means the normalisation *form* differs (e.g. scale applied around 0 rather than around the median), which tells us which formula to fix.
  4. Probe `rejectionNormalization = 1` separately with `normalization = 0`.
- **L4 Large-scale rejection:**
  - a 20×300 px bright trail in 1 of 11 frames plus 3 px hot spots in another
  - `largeScaleClipHigh` on, protected layers ∈ {1, 2, 3}, growth ∈ {0, 2, 4}
  - read the high rejection map: is the trail rejected wider than plain sigma (growth), and are the hot spots left alone (protected layers)?
  - target: map footprint IoU ≥ 0.9
- **L5 Biweight:** `combination = <code from prototype>` on the 11-frame stack. Vary `biweightCutoff` {4, 6, 9} and `biweightGuard` {0, 0.1, 0.5}. Target ≤ 1e-5 if the iteration converges like ours; otherwise document.
- **L6 Out-of-range and the M101 remedy (one rung per candidate):**
  - (a) Plant one pixel at −0.5 (after normalisation) in frame 3, default settings. Read `outputRangeLow`/`High` and the master median shift vs no plant. This confirms the problem in PixInsight itself.
  - (b) The same with `truncateOnOutOfRange = true`.
  - (c) The same with `rangeClipLow = true`, `rangeLow` ∈ {0, 0.0005}: does raw range rejection catch it? (The plant is raw-negative in one variant and normalisation-negative in another.)
  - (d) `subtractPedestals` true/false with a PEDESTAL keyword on the inputs.
  - Record what PixInsight does in each case. Our `RescaleMinMax` must match (a) and (b) exactly; the `RescaleRobust` acceptance is in §6.
- **No oracle possible:** WeightsOptimizer (script; only a known-truth test), resume, mixed sizes, diagnostics. Each of these has an invariant test instead.

## 6. Tests

**Unit tests:**
- `winsor_cutoff_replaces_extremes_with_median`: a stack with one value at +20σ, cutoff 5. The first-pass σ is unaffected by the outlier: σ is within 5 % of the clean-stack σ.
- `winsor_cutoff_zero_follows_pseudocode`: with cutoff 0 the loop Winsorizes `t` cumulatively as the doc pseudocode does (today's code re-clamps the original `x` each pass). Decision: **follow the pseudocode**; today's bits are not preserved. Guard: on outlier-free Gaussian stacks both reject identically, and the existing `integrate.rs` Winsorized unit tests still pass.
- `bwmv_matches_reference_values`: BWMV of N(0,1) samples (n = 10⁵) → 1.0 ± 0.02. Hand-computed small vectors to 1e-6.
- `biweight_rejects_trail`: a satellite value in 1 of 9 frames. The output is within 0.5σ of the clean mean; the Mean output is not.
- `minmax_combination`.
- `scale_norm_recovers_known_scales`: y_k = m + k(x − m) exactly. After normalisation all frames are equal to 1e-6.
- `large_scale_rejects_trail_keeps_hotspots` (once L4 fixes the rule).
- `out_of_range_modes`:
  - RescaleMinMax keeps the [oracle] behaviour.
  - Truncate clamps.
  - RescaleRobust: **one −0.5 pixel planted in 1 of 11 frames moves the master median by < 1e-6**; mirror case: **one +3.0 pixel likewise < 1e-6**; and 2 % negative pixels give a pedestal equal to the 0.01 % quantile, recorded in `IntegrationStats.pedestal_added`.
- `weights_opt_downweights_noisy_frame`: 8 frames, one with 3× noise. The SNR objective drives that weight below 0.2 of the best; the integrated SNR is ≥ the equal-weight SNR.
- `resume_skips_finished_steps`: run a 2-group batch and cancel after group 1. Re-run with `resume`: group 1 is not recomputed (log says "resumed"), output is byte-identical to an uninterrupted run, and temp files are cleaned at the end.
- `resume_invalidates_on_changed_input`: touch one light (mtime). Its group is recomputed.
- `mixed_sizes_one_master`: lights 100×80 and 104×84 of the same field form one master of 104×84. Stars align ≤ 0.1 px.
- `runlog_roundtrip_and_abnormal` (the `analyze` half moves to P23; keep the write/parse round-trip; RECONCILE row 26): a synthetic log with 8 frames, one with FWHM 2.5× the median. `analyze` flags exactly that value at deviation ≥ 5. Repeated messages are deduplicated with counts. A missing RunEnd marks the log incomplete.
- `fast_integration_batches_equal_full_on_clean_data`: 200 small frames, no outliers. The batched result is within 1e-5 of the full integration.
- Edge cases: one frame, two frames, all-NaN pixel stack, zero weights, empty journal, corrupted journal (→ Err, no panic, a fresh run is offered).

**Oracle:** `oracle_integration` gains cases `winsor_cut5`, `winsor_cut3`, `bwmv_scale` (if L3 pins it), `biweight`, `largescale_hi`, `oor_truncate`. All existing cases stay ≤ 1e-6.

**Real data:**
- `realdata_p09_m101_black_level`: integrate 20 M101 R lights (part1) twice, with `RescaleMinMax` and `RescaleRobust`. Report the master median, the 0.01 % quantile and `out_min`. Accept: the Robust master median changes < 1e-6 when one dead pixel (−0.5) is injected into one aligned frame; MinMax changes it by > 1e-4 (demonstrates the issue).
- `realdata_p09_m101_rejection_parity`: Winsorized with cutoff vs without on 20 frames. Report rejection percentages; accept satellite trails visible in the high map (manual screenshot) and rejection ≤ 1 % mean.
- `realdata_p09_rosette_resume`: Rosette batch (CR2) cancelled after masters. Resume finishes, total time ≤ 1.1× an uninterrupted run minus the masters time.
- `realdata_p09_runlog_m101`: the full M101 batch log analysed. Report the abnormal list; accept ≥ 1 known-bad frame (the cloudy/defocused frames that grading already rejects) flagged.

## 7. Part A: engine deliverables

**New files:**
- `src/weights_opt.rs`, `src/runlog.rs`
- `tests/realdata_integration.rs`
- `research/oracle/integration.md`: append L1–L6 results

**`src/lib.rs`:** `pub mod weights_opt; pub mod runlog;`

**Existing functions that change** (coordination with P06 and P08):

| File | Item | Change | Others |
|---|---|---|---|
| `src/integrate.rs` | `Combine` | +Biweight, Minimum, Maximum | GUI uses `radio_value` only (safe) |
| `src/integrate.rs` | `Params` + `Default` | new fields §4.1; `Default` keeps today's values plus `out_of_range: RescaleMinMax`, `winsorization_cutoff: 5.0` | `main.rs:140` uses `Default` (safe) |
| `src/integrate.rs` | `reject()` | Winsorized loop gains the cutoff; ESD relaxation; signature gains `&Params` (private fn) | — |
| `src/integrate.rs` | `normalization()` | estimator switch; returns stats; `pub(crate) fn normalization(frames: &[Image], p: &Params) -> Vec<Vec<(f32,f32,f32)>>` | P06 |
| `src/integrate.rs` | `integrate()` | combination arms; large-scale pass; `OutOfRange` replaces the final rescale block; fills `stats` | P06 (drizzle reuses rejection) |
| `tests/oracle_integration.rs` | line 66 `Params {…}` literal | add `..Default::default()` (none of the 6 cases is Winsorized; `out_of_range` default `RescaleMinMax` keeps them exact) | — |
| `src/batch.rs` | `RunOptions` | +`resume`, `mixed_sizes`, `fast_integration_above` | P06 adds drizzle fields **after** P09 |
| `src/batch.rs` | `plan()` | `mixed_sizes` drops (w, h) from the light key only | — |
| `src/batch.rs` | `run()` | writes master keyword `REGINTRP` (registration interpolation, `Interp` Debug name upper-cased and truncated to 8 chars, e.g. `LANCZOS3`, `CARDINAL`; FITS names are ≤ 8 chars) next to `NCOMBINE`, for P07 MureDenoise; journal read/write around each step; `RunLog` events beside every `log(...)`; mixed-size canvas via P08 `warp_with`; sets `integration.out_of_range = RescaleRobust`; FastIntegration path | **P08 lands its registration block first** |
| `src/batch.rs` | `TempFiles` | gains `keep: bool` (resume) | — |
| `tests/realdata_cr2.rs:59`, `batch.rs` tests | `RunOptions {…}` literals | add the new fields (or `..Default` once `RunOptions: Default`; add `impl Default for RunOptions` with `out_dir` empty). `main.rs:341` `RunOptions` literal → `..Default::default()` (controller merges it, so P06 makes no `main.rs` edit) | — |

## 8. Part B: GUI, SPEC, ROADMAP

**GUI** (Stack step, batch card):
- Beginner: unchanged. One primary "Stack N frames".
- If a journal exists for the plan, the primary becomes "**Resume stacking (k of n groups done)**", with a small "Start over" link.
- **Advanced → Rejection:**
  - "Winsorization cutoff" (shown for Winsorized). Hint: "Values this many σ away are treated as the median while σ is estimated, so one hot pixel can't inflate it."
  - "Large-scale rejection (trails)": checkbox plus protected layers and growth. Hint: "Rejects satellite and plane trails as whole streaks instead of pixel by pixel."
- **Advanced → Combine:** Mean / Median / Biweight. Biweight hint: "Ignores outliers without a separate rejection; slightly noisier."
- **Advanced → Normalisation:** a "Scale estimator" combo (shown for the scaling modes).
- **Advanced → Output:**
  - "If values leave 0–1": Rescale whole image (PixInsight) / Clip / Keep background level (recommended). Hint: "PixInsight rescales the whole master by its single lowest pixel; 'Keep background level' adds a recorded pedestal instead."
  - "Allow frames of different sizes" checkbox.
  - "Fast integration above N frames".
- **After a run:** a "**Run report**" button opens a panel with Problems (counts), the Frames table (sortable, abnormal values in the theme's warning colour) and Abnormal values. "Export Markdown/CSV".
- **"Optimise weights"** (Advanced, after a run, needs the aligned temp frames, i.e. resume mode): objective combo (SNR / sharpness), ROI from the current selection, a progress bar off the UI thread, cancel.
- Linear rule: batch only; no change.

**SPEC.md:**
- Update "Integration" (algorithms, out-of-range modes with the M101 rationale and the L6 findings).
- "Batch wizard": add Resume, Mixed sizes and Fast integration.
- New section "Run diagnostics (`src/runlog.rs`)".
- New section "Weights optimiser (`src/weights_opt.rs`)".

**ROADMAP Progress:** "#11 rest + #43: Winsorized with cutoff (doc pseudocode), …, biweight, large-scale rejection, pedestal-safe output, crash resume, mixed sizes, run diagnostics."

## 9. Acceptance
- [ ] All existing tests green. The 6 existing oracle cases stay ≤ 1e-6. Windows check warning-free.
- [ ] L1 Winsorized with cutoff matches PixInsight ≤ 1e-6 on the 11-frame case, **or** the residual divergence is documented with the ladder boundary data.
- [ ] L2–L5: each rung run, with results in `research/oracle/integration.md`. Every unreproduced item is labelled "differs from PixInsight 1.9.6" in SPEC.
- [ ] L6 (a)–(d) recorded. The SPEC section on out-of-range states PixInsight's behaviour per case.
- [ ] The `RescaleRobust` single-pixel invariant passes (< 1e-6 median shift) on synthetic data and on `realdata_p09_m101_black_level`.
- [ ] Resume: byte-identical output and no recomputation of finished groups (unit test plus the Rosette real-data run).
- [ ] Mixed sizes: one master, alignment ≤ 0.1 px.
- [ ] (Moved to P23, RECONCILE row 26.) `analyze` flags planted anomalies and produces Markdown and CSV.
- [ ] Performance budgets reported.
- [ ] Part B click-through on M101 (kill the app mid-run, relaunch, Resume) and on the Rosette run report, with screenshots.

## 10. Risks and open questions
- **User decision U1:** the default for out-of-range in the batch. Recommended: `RescaleRobust` ("Keep background level"), which breaks bit-parity with PixInsight's default on masters that go out of range. The oracle-exact mode stays selectable.
- **User decision U2:** should "Resume" keep calibrated temp frames on disk after a successful run (enables WeightsOptimizer and re-integration without recalibration; costs the temp-disk estimate in `Plan::temp_disk_bytes`)? Recommended: keep until the user clicks "Clean up", and show the size.
- Scaling-normalisation parity may stay unreachable if PixInsight reports only final aggregates. L3 step 3 still pins the *form*.
- Large-scale rejection has no doc text; it is purely black-box. If L4 is inconclusive in 2 rounds, ship DarkField's hypothesis labelled as a design choice.
- WBPP's own log format is not parsed (Out). If users want to analyse PixInsight logs, that is a separate S package.
- `batch.rs` sequencing: P08 (small registration block) → P09 → P06.
