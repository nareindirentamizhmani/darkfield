# P16 — ML runtime, AI denoise, AI sharpen, star removal

> ROADMAP items: #20 (plus the "GraXpert-style ML" leftover of #1 and the starless route of #19d) · Wave: 5 · Effort: L overall. Split: **P16** (engine, external tools, BYO models) is M. **P16T** (training our own models) is L and starts only after decision D4. · Depends on: P05 (FITS/TIFF writer, for exchanging files with external tools); otherwise only existing modules · Parallel-safe with: everything in waves 5–7 (Part A adds only new files under `src/ml/`, `tests/`, `research/ml/`)

## 1. Goal and user value
Modern workflows lean on three paid PixInsight add-ons: BlurXTerminator (AI deconvolution and sharpening), NoiseXTerminator (AI denoise) and StarXTerminator (star removal). Usage across sources: BXT 10, NXT 10, star removal 8 (ROADMAP #20). They are among the most-used tools in the 30 tutorial videos (ROADMAP "Findings": BXT 4, SXT 3, StarNet 4 in research/videos.md). PixInsight 1.9.5 added its own MLDenoise, which runs ONNX Runtime on CPU, CUDA or CoreML (research/official-tutorials-and-releases.md:224).

This package gives DarkField users four things:
- **Star removal** with a star layer to put back later, which unlocks the "starless route" (process the nebula, then recombine reduced stars, #19d).
- **AI noise reduction.**
- **AI sharpening.**
- **One ML engine** that every future model plugs into: tiling, a model registry, checksummed download, progress and cancel.

Workflow steps:
- Finish: Remove stars, AI noise reduction.
- Colour (linear section, next to "Sharpen stars"): AI sharpen.

The ROADMAP "Price" opportunity: a free core plus open ML is a clear differentiator, but only if the models are ones DarkField may actually use and ship. That is the crux of this package, so the **Decision** subsection (§4.0) comes first in the design.

## 2. PixInsight reference (clean-room sources only)

**Tools covered and local docs**
- **MLDenoise** (PixInsight 1.9.5, MachineLearning module): no local doc under `/Applications/PixInsight/doc/tools`. Sources:
  - Release notes (research/official-tutorials-and-releases.md:224): "Neural-network denoise via ONNX Runtime, on CPU, NVIDIA CUDA or Apple CoreML. Amount default 0.90, brightness-based built-in mask, separately updatable downloadable models, preview cache. Models are versioned (v42 dated 2026-10-06, same weights as v41)."
  - Third-party guides: https://chaoticnebula.com/deep-sky-denoising-a-practical-guide-to-pixinsights-mldenoise/ and https://astroguide.starlust.de/html/MLDenoise.html. These say the model downloads from pixinsight.com/dist.
- **BlurXTerminator, NoiseXTerminator, StarXTerminator** (RC Astro, paid third party): not installed and no local doc. DarkField does not imitate their parameters. We reproduce the *function* only.
- **StarNet** (PixInsight module from the StarNet author): not installed here (research/installed-inventory.md lists no StarNet), so there is no oracle.

**Parameters, verbatim from research/oracle/process-parameters.md:2080**
```
## MLDenoise
modelPath = ""
overlapPercent = 25
backend = 0
precision = 0
amount = 0.8999999761581421
noisePreview = false
useCache = true
mask = false
maskPreview = false
maskClipLow = 0
maskBackground = 0.25
maskSmoothness = 2
Backend_Auto = 0
Backend_ONNX = 1
Precision_Fast = 0
Precision_High = 1
```

**Documented behaviour we adopt**
- **Amount:** default 0.90 (release notes). The linear blend `out = amount·model(x) + (1−amount)·x` is an **assumption**: the "blends the processed image with the original" wording comes from a third-party summary, not the release notes. Rung O1b confirms or refutes it.
- **Tile overlap (parameter default):** 25 %.
- **Precision Fast/High:** read as fp16/fp32 inference. This is an interpretation, labelled design choice; see unknown U3.
- **Linear star removal, pre-stretch (Siril doc, https://siril.readthedocs.io/en/stable/processing/stars/starnet.html):** "Pre-stretch linear image" applies an MTF stretch before StarNet and reverses it afterward. Siril calls this "necessary for using StarNet at the linear stage". The star mask is "calculated as the difference between the original image and the starless image". Default stride 256. `-upscale` gives ×2 processing for very tight stars, at about 4× the time.

**Unknowns, kept out of scope or settled by oracle and test**
- **U1:** MLDenoise's built-in mask. How do `maskClipLow`, `maskBackground` and `maskSmoothness` map to a mask? There is no doc. We do not copy it, because DarkField's existing mask system (`mask::range_mask` + `mask::blend`) already covers "denoise the background more than the nebula". Oracle rung O1c observes it, report-only.
- **U2:** How MLDenoise pre-processes linear data internally (stretch or not). We only compare its outputs (O1).
- **U3:** Whether `precision` is fp16 vs fp32. This is not observable without reading the binary, so the answer stays unknown. We define our own Fast = fp16 where the backend supports it.
- **U4:** StarNet2 CLI flags and I/O formats. Secondary sources:
  - Flags `-i/-o/-s` (https://github.com/bscholer/astrolab/pull/225).
  - "Linear FITS handling" (https://www.starnetastro.com/, release notes for CLI 2.6.2).

  The implementer confirms them by running `starnet2 --help` (black-box use of an installed tool; never read its code). The legacy `starnet++` v2 took TIFF input (Siril doc above).
- **U5:** GraXpert CLI output file format. The flags are documented in its README (https://github.com/Steffenhir/GraXpert, README "command line"): `-cli`, `-cmd background-extraction|denoising`, `-output`, `-gpu`, `-ai_version`, `-smoothing`, `-correction`, `-bg`, `-strength`. The README covers usage text only, not code, so reading it is allowed. Whether the output keeps the input's format is confirmed by black-box runs.

## 3. Scope
**In (P16):**
1. `src/ml/` engine: a backend-neutral `Session`; tiled inference with overlap and raised-cosine blending; NaN-safe; mono/RGB; progress and cancel.
2. Model registry: built-in entries (none ship until D2/D4 are resolved) plus user models dropped into the models folder with a `key = value` sidecar ("bring your own ONNX", like MLDenoise's `modelPath`).
3. Download on first use: HTTPS, SHA-256 verify, atomic rename, cancel, licence-acceptance gate for any non-MIT/Apache model.
4. Operations: `denoise` (amount blend), `sharpen` (amount blend, linear only), `remove_stars` → (starless, stars), `recombine` (screen or add, with star strength). Pre-stretch and exact inverse for linear star removal.
5. External tools: StarNet2 CLI (star removal) and GraXpert CLI (denoise, background extraction). The user installs them and sets their paths. Exchange through temporary files, with cancel (kill the child process) and timeout.
6. Runtime benchmark rung R0, which picks the backend (§4.0).
7. GUI cards (Part B) and SPEC section.

**Out / deferred:**
- **P16T, training DarkField's own models** (denoise, sharpen, star removal). Its spec is §4.7, but it is a separate package that starts after D4, because it needs days of compute, data curation and a model-hosting decision.
- **Loading GraXpert's ONNX files directly in our runtime.** Their pre- and post-processing (normalisation, stretch, tiling) is defined only in GPL-3 source we may not read (RULES clean room). Their weights are CC BY-NC-SA 4.0 (§4.0). Use the GraXpert CLI instead.
- **MLDenoise's built-in mask (U1).** Use DarkField masks.
- **BXT-style split controls** ("sharpen stars / nonstellar / halos"). Our own model would need separate heads; revisit in P16T.
- **GPU work outside the inference runtime:** that is P24.
- **Cosmic Clarity models:** excluded unless D6 (§10).

## 4. Design

### 4.0 Decision (README and RULES refer to this section by name)

The findings below have their primary sources linked. Licence conclusions are *readings*, not legal advice; each one marked **(user)** needs the user's ruling.

**a) Inference runtimes**

| | `ort` 2.0.0-rc.15 (ONNX Runtime) | `tract` | `candle` | `burn` 0.22 |
|---|---|---|---|---|
| Crate licence | MIT OR Apache-2.0 (https://github.com/pykeio/ort Cargo.toml) | MIT OR Apache-2.0 (https://github.com/sonos/tract) | MIT OR Apache-2.0 (https://github.com/huggingface/candle) | MIT OR Apache-2.0 (https://github.com/tracel-ai/burn) |
| Native code | **Yes**: ONNX Runtime is C++. It is believed MIT-licensed, but this is **unverified this session**: github.com/microsoft/onnxruntime and its API both returned 404 (the repo may have moved). Verify it at implementation from the release archive's LICENSE file. Default feature `download-binaries` links pyke's prebuilt static library at build time. **`load-dynamic`** loads `libonnxruntime.{dylib,dll}` at runtime via `ort::init_from(path)` (https://github.com/pykeio/ort/blob/main/docs/content/setup/linking.mdx), so the build has no C++ step. | none (pure Rust) | none on CPU; Metal/CUDA kernels | none on CPU; CubeCL GPU |
| Windows/macOS build | load-dynamic: plain `cargo build` on both; the DLL/dylib ships or downloads separately. download-binaries: works, but adds a link-time native library | plain `cargo` | plain `cargo` | plain `cargo`; MSRV 1.95 (we have rustc 1.99.1) |
| Acceleration | CoreML (macOS), DirectML (Windows), CUDA, TensorRT and more as `ort` features. A provider needs a matching ORT binary: pyke ships no combined CUDA+TensorRT+CoreML build (https://ort.pyke.io/setup/cargo-features) | CPU SIMD; `tract-metal` and `tract-cuda` crates exist (README) | Metal and CUDA backends; CPU with Accelerate on macOS | Metal, CUDA, ROCm, Vulkan, WebGPU via CubeCL |
| Model format | any ONNX, full operator set | ONNX load; NNEF; TFLite (README). Operator coverage not published; conv nets usually fine | `candle-onnx` is a partial evaluator; native: safetensors, PyTorch, npz, gguf | `burn-onnx` **generates Rust code** from ONNX at build time, for a limited operator set; no runtime loading of arbitrary ONNX |
| BYO / downloadable models | yes | yes | partly (ONNX coverage) | **no** (models are compiled in) |
| 16 MP tile pipeline perf | Reference. PixInsight uses it (MLDenoise). One self-reported benchmark puts ORT 3.6–6.8× faster than tract on ResNet-18 CPU (https://github.com/Gilfeather/furnace/pull/39). **Unmeasured here.** | CPU only in practice; unmeasured | unmeasured | unmeasured |
| Training | no (inference) | no | yes, limited | **yes** (Learner API) |
| Fit with RULES "no C/C++ build deps" | load-dynamic: yes at build time; a C++ binary ships at runtime → **user decision D1** | yes | yes | yes, but cannot do BYO or download-on-first-use |

Also noted: `ort` ≥ rc.12 has "alternative backends" (`ort-tract`, `ort-candle`), which implement the ONNX Runtime C API over pure-Rust engines via `ort::set_api` (https://github.com/pykeio/ort/blob/main/docs/content/backends/index.mdx). Upstream marks them experimental. We code against **our own thin `Session`**, not against `ort`, so swapping backends stays a one-file change. No trait is needed: one backend is compiled in, chosen by cargo feature.

**Runtime recommendation:** first run benchmark R0 (§5). Then:
- If `tract` CPU does a 16 MP RGB pass of the fixture U-Net in ≤ 60 s on the M5 Pro → ship **tract** (pure Rust, no decision needed).
- Otherwise → ship **`ort` with `load-dynamic` + CoreML/DirectML**, subject to **D1**. The ONNX Runtime binary is fetched on first ML use exactly like a model: pinned URL from Microsoft's GitHub releases, pinned SHA-256, size shown before download.

`candle` is rejected for partial ONNX coverage. `burn` is rejected for runtime because it compiles models in; it stays an option for P16T training.

**b) Models and their licences**

| Source | Code licence | Weights licence (primary source) | Commercial use | Redistribute in DarkField? | Usable how |
|---|---|---|---|---|---|
| StarNet v1 (nekitmm/starnet) | MIT (https://github.com/nekitmm/starnet/blob/master/LICENSE.md) | **CC BY-NC-SA 4.0** (repo README: "Weights are available under Attribution-NonCommercial-ShareAlike 4.0 … You can NOT use them for commercial purposes") | no | only under NC-SA, and only if DarkField's distribution is non-commercial (user) | TF1 format, 2019 quality. Not recommended |
| StarNet2 2.6.2 / StarNet++ v2 (starnetastro.com) | closed, free download | proprietary. The site shows only "© 2026 Mikita Misiura. All rights reserved". A forum summary of the v2 terms: use limited to astrophotography processing, and outputs may not be used for derivative works "including … training of any kind of neural networks" (https://www.cloudynights.com/forums/topic/808556-starnet-v2/, secondary; full text ships in the download, **unverified**) | per its terms | **no** | **external CLI only**, user-installed (§4.6) |
| GraXpert background / denoise / deconvolution models | app GPL-3.0 (https://github.com/Steffenhir/GraXpert/blob/main/License.md); do not read the source | **CC BY-NC-SA 4.0**, primary: `licenses/Denoise-Model-LICENSE.html`, `BGE-Model-LICENSE.html`, `Deconvolution-Model-LICENSE.html` in that repo ("The provided GraXpert Denoising Models by GraXpert Development Team are licensed under CC BY-NC-SA 4.0"). ONNX; 218–478 MB each (https://huggingface.co/jromanghf/graxpert-models, third-party mirror). Official copies sit in S3 and need the GraXpert app to fetch them (Siril doc https://siril.readthedocs.io/en/stable/processing/graxpert.html) | no | no (NC-SA and no official URL) | **external CLI** (§4.6). Direct loading is deferred (§3) |
| Cosmic Clarity (Seti Astro) | standalone repo MIT (https://github.com/setiastro/cosmicclarity/blob/main/LICENSE), archived | **ambiguous.** Older `.pth`/`.onnx` files sit next to an MIT LICENSE. The current SASpro README says: "The Cosmic Clarity neural network models are proprietary … licensed exclusively for use within SASpro. Redistribution, reverse engineering, and use outside of SASpro are prohibited without written consent from the author" (https://github.com/setiastro/setiastrosuitepro/) | unclear | **no** unless the author consents in writing (D6) | excluded |
| PixInsight MLDenoise models | n/a | PixInsight EULA §4: "may not rent, lease, lend, redistribute, transfer or sublicense the Software"; §6: no sharing copies (`/Applications/PixInsight/EULA`). Models come from pixinsight.com/dist. The CC-licence files in `etc/legal/licenses` cover star-cluster and OpenNGC catalogue data, not the models, so the EULA governs them. `PCL-License-2.0` there also forbids "Training machine learning systems" on PCL material | n/a | **no** (EULA; also clean-room RULES) | oracle reference only (O1) |
| NAFNet (Chen et al. 2022, arXiv:2204.04676) | MIT (https://github.com/megvii-research/NAFNet/blob/main/LICENSE) | not stated separately; trained on SIDD/GoPro phone and camera photos | weights unclear | no | **architecture** for P16T (we write our own implementation from the paper) |
| Restormer (Zamir et al. 2022, arXiv:2111.09881) | MIT (https://github.com/swz30/Restormer/blob/main/LICENSE.md) | not stated separately | weights unclear | no | architecture reference only (heavier than NAFNet) |
| Noise2Noise (Lehtinen et al. 2018, arXiv:1803.04189), Noise2Void (Krull et al. 2019, arXiv:1811.10980), Noise2Astro (arXiv:2209.07071), AstroSURE (arXiv:2604.16793) | papers | — | — | — | **training methods** for P16T. AstroSURE reports N2N as best when several noisy frames of the same field exist, which is our case. The PAU Survey paper (arXiv:2611.05447) warns that N2V under-estimates faint-galaxy flux → the flux test in §6 |

**Finding:** no off-the-shelf astro model has weights DarkField may both redistribute and use commercially. Every free model is NC-SA, proprietary or ambiguous. Shippable AI therefore comes from (i) external tools the user installs, or (ii) models we train ourselves.

**c) Integration options (decision matrix)**

Scores: ++ best … −− worst.

| Option | Licence risk | Result quality (expected) | DarkField effort | User friction | Offline | Ships |
|---|---|---|---|---|---|---|
| A. External tools (StarNet2 CLI, GraXpert CLI), user-installed | ++ (no redistribution; separate processes over files. The FSF's GPL FAQ treats arms-length programs as separate, https://www.gnu.org/licenses/gpl-faq.html#MereAggregation; **(user)** to accept) | ++ (state-of-the-art free tools) | + (S–M) | − (two extra installs, path setup) | ++ | P16 |
| B. Our runtime + GraXpert ONNX loaded directly | −− (NC-SA; pre/post-processing only in GPL source → cannot do clean-room) | + if guessed right | − | + | ++ | never (rejected) |
| C. Our runtime + our own trained models (MIT/Apache, ours) | ++ | ? (risk: star removal on synthetic training data; denoise/sharpen likely good) | −− (L, P16T) | ++ (one click, download on first use) | + after download | P16T |
| D. Our runtime + bring-your-own ONNX (sidecar) | + (the user brings the model and its licence) | depends on the model | + (falls out of the registry) | −− (experts only) | ++ | P16 |
| E. Classical only (current MLT denoise, RL deconv, star-mask reduction) | ++ | − | 0 | ++ | ++ | done |

**Recommendation:**
- Build **A + D on the engine now (P16)**. This needs no licence ruling beyond D3, and A gives users star removal and AI denoise immediately.
- Start **C (P16T)** once D2, D4 and D5 are answered. Its denoise model ships first (lowest risk), then sharpen, then star removal.
- **B** is rejected.
- **E** stays as the always-available fallback, and each ML card says so when no model or tool is set up.

**Decisions only the user can make** (defaults apply if no answer arrives):
- **D1. Native ONNX Runtime binary:** may DarkField download and load Microsoft's ONNX Runtime library (believed MIT; verify) (C++; an estimated tens of MB per platform, measured at implementation) for CoreML/DirectML acceleration? *Default:* no. Use tract on CPU, and re-ask only if R0 shows tract over budget.
- **D2. SETTLED by D-2026-11-29-1 (RECONCILE §7): DarkField is free/OSS; NC-SA GraXpert models may be an optional download shown with their licence.** The "commercial-capable" default is removed. Bundled models still need a redistributable licence; external tools stay the user's own install. Original question: free/non-commercial, or sold/commercial?
- **D3. External-tool integration:** OK to detect and launch StarNet2 and GraXpert that the user installs, showing their licence notice on first use? *Default:* yes. This is the core of P16.
- **D4. Train our own models (P16T):** yes or no.
  - Tooling: Python + PyTorch (MPS) as a dev-only tool under `research/ml/train/`, never shipped; or burn (pure Rust, slower to build).
  - Data: the user's M101 and Rosette subs, plus ESA/Hubble images under CC BY 4.0, which allows commercial use with credit (https://open.esa.int/hubble/; check the current esahubble.org conditions at implementation).
  - *Default:* no, until asked.
- **D5. Model hosting and size:** where our own models are downloaded from (e.g. GitHub Releases of the DarkField repo), and the per-model size cap. *Proposal:* ≤ 50 MB per model in fp16, cache under the app data folder.
- **D6. Cosmic Clarity:** ask the author for written consent, or exclude. *Default:* exclude.

### 4.1 Module layout and public API (frozen at the start of Part A)

```rust
// src/ml/mod.rs: GUI-free, Result<_, String>, never panics on NaN/empty/1×1/mono/RGB.
pub mod fetch;    // download + SHA-256 + licence gate
pub mod external; // StarNet2 / GraXpert CLI
mod runtime;      // the one compiled-in backend (cargo feature "ml-tract" default, or "ml-ort")

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task { Denoise, Sharpen, StarRemoval }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device { Auto, Cpu, Gpu }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision { Fast, High } // MLDenoise names. Only meaningful when a model ships both an fp16 and an fp32 file
                                  // (sidecar keys file / file_fp16); otherwise ignored and logged. tract: always the model's own precision.
// Device: tract builds treat Gpu as Cpu with a one-line log ("GPU needs the ONNX Runtime engine"); Auto = best available.

/// How the model wants its pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Norm {
    /// Linear [0,1] in, linear out.
    Linear,
    /// MTF pre-stretch so the median lands at `target`, exact inverse after (Siril's StarNet "pre-stretch" idea).
    Stretched { target: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Planes { Mono /* run each channel separately */, Rgb /* needs 3 channels; mono input is replicated, output averaged */ }

#[derive(Clone, Debug, PartialEq)]
pub struct ModelSpec {
    pub id: String,            // "darkfield-denoise"
    pub version: String,       // "1"
    pub task: Task,
    pub file: String,          // file name in models_dir()
    pub url: Option<String>,   // built-in entries only; https only; sidecar models are local
    pub sha256: String,        // 64 hex chars; mandatory, also for sidecar models
    pub bytes: u64,
    pub licence: String,       // SPDX id or "CC-BY-NC-SA-4.0" etc.
    pub licence_text: String,  // shown before first download/use when not MIT/Apache/BSD
    pub tile: usize,           // model input side, e.g. 256/512
    pub multiple: usize,       // input side must be a multiple of this (U-Net depth), e.g. 16
    pub planes: Planes,
    pub norm: Norm,
    pub input: String,         // ONNX input tensor name
    pub output: String,        // ONNX output tensor name
}

// `ml::Progress` deleted (RECONCILE row 32): every long call takes `progress: &crate::progress::Progress` last (stage and tile counts go in progress.set(frac, text); cancel is progress.check()?).

/// Built-in table (empty until P16T) plus every `*.model` sidecar in models_dir().
pub fn registry() -> Vec<ModelSpec>;
/// `key = value` sidecar parser (same keys as ModelSpec fields); unknown or missing keys → Err.
pub fn parse_sidecar(text: &str) -> Result<ModelSpec, String>;
/// macOS: $HOME/Library/Application Support/DarkField/models; Windows: %APPDATA%\DarkField\models.
pub fn models_dir() -> Result<std::path::PathBuf, String>;

pub struct Session { /* backend handle + spec */ }
impl Session {
    pub fn open(spec: &ModelSpec, device: Device, precision: Precision) -> Result<Session, String>;
    /// One tile: NCHW f32, n=1, c=1 or 3, h=w=spec.tile. Exposed for the benchmark and the fixture test.
    pub fn run_tile(&mut self, chw: &[f32], c: usize, h: usize, w: usize) -> Result<Vec<f32>, String>;
}

/// Tiled whole-image inference. `f` maps one CHW tile to one CHW tile of the same shape (a Session, or a closure in tests).
pub fn run_tiled(img: &Image, tile: usize, multiple: usize, overlap_pct: f32, planes: Planes,
                 f: &mut dyn FnMut(&[f32], usize, usize, usize) -> Result<Vec<f32>, String>,
                 progress: &progress::Progress) -> Result<Image, String>;

pub struct Params { pub amount: f32 /* 0.9 */, pub overlap_pct: f32 /* 25 */, pub device: Device, pub precision: Precision }
pub fn denoise(img: &Image, spec: &ModelSpec, p: &Params, progress: &progress::Progress) -> Result<Image, String>;
pub fn sharpen(img: &Image, spec: &ModelSpec, p: &Params, progress: &progress::Progress) -> Result<Image, String>;
/// Returns (starless, stars). The star layer follows `layer`.
pub fn remove_stars(img: &Image, spec: &ModelSpec, p: &Params, layer: StarLayer, progress: &progress::Progress) -> Result<(Image, Image), String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StarLayer { Difference /* stars = orig − starless */, Unscreen /* stars = 1 − (1−orig)/(1−starless) */ }
/// Inverse of StarLayer at strength k: Difference → starless + k·stars; Unscreen → 1 − (1−starless)(1−k·stars).
pub fn recombine(starless: &Image, stars: &Image, layer: StarLayer, strength: f32) -> Result<Image, String>;

/// MTF pre-stretch shared with process.rs's midtones function; returns the midtones value for the exact inverse.
pub fn prestretch(img: &Image, target: f32) -> (Image, f32);
pub fn unstretch(img: &Image, m: f32) -> Image;
```

```rust
// src/ml/fetch.rs
pub fn sha256_file(path: &Path) -> Result<String, String>;
/// Ensures models_dir()/spec.file exists with the right hash.
/// Downloads to `<file>.part` with `curl -fL --proto =https` (present on macOS and Windows 10 1803+), polls cancel
/// (kills the child), verifies SHA-256, then renames. A wrong hash deletes the part file → Err.
/// `accepted` must be true when the licence is not MIT/Apache/BSD; the GUI asks first.
pub fn ensure(spec: &ModelSpec, accepted: bool, progress: &progress::Progress) -> Result<PathBuf, String>;
```

```rust
// src/ml/external.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { StarNet2, GraXpert }
pub struct ToolConfig { pub tool: Tool, pub exe: PathBuf, pub timeout_s: u64 /* 1800 */ }
/// Runs `<exe> --help` (StarNet2) or `-h` (GraXpert) with a 10 s timeout; Ok(version/first line) or Err.
pub fn probe(cfg: &ToolConfig) -> Result<String, String>;
pub fn starnet_remove(img: &Image, cfg: &ToolConfig, prestretch: bool, upscale: bool,
                      progress: &progress::Progress) -> Result<(Image, Image), String>;
pub fn graxpert_denoise(img: &Image, cfg: &ToolConfig, strength: f32 /* 0.5 README default */, progress: &progress::Progress) -> Result<Image, String>;
pub fn graxpert_background(img: &Image, cfg: &ToolConfig, smoothing: f32, divide: bool, progress: &progress::Progress) -> Result<(Image, Image), String>;
```

### 4.2 Tiling algorithm
1. **Pad.** Reflect-pad the image by `o = round(tile·overlap_pct/100)`, rounded up to a multiple of 2 (design choice). If the image is smaller than `tile`, reflect-pad it up to `tile` (`multiple`-aligned).
2. **Grid.** Stride `s = tile − o`. Tiles start at `0, s, 2s, …`, and the last tile is clamped to end at the padded edge. Every pixel is covered by at least one tile; this is a unit test.
3. **NaN.** Before inference, replace NaN by the channel median and remember the NaN positions; restore NaN afterwards (RULES: never panic on NaN).
4. **Blend.**
   - **Margin crop first.** Discard a fixed margin `m = min(8, o/4)` px of every tile output on sides that border another tile; on image-edge sides, the reflect padding already covers it. Conv nets are wrong near their own zero-padded edge, so these pixels never contribute (weight exactly 0) (design choice).
   - Weight per tile, over the kept region = separable raised cosine `w(x) = 0.5 − 0.5·cos(π·(x+0.5)/(o−2m))` across the remaining overlap, and 1 inside (design choice; it removes seams). Requires `o ≥ 2m + 2`. Overlap 0 → m = 0 and no blending.
   - Accumulate `Σ w·out` and `Σ w`, then divide; the denominator is > 0 everywhere by construction.
5. **Run.** Tiles run serially through the session (backend threads internally). Pre/post-processing per tile uses rayon. Progress is reported per tile; cancel is checked between tiles and returns `Err("cancelled")`.
6. **Planes.**
   - `Mono`: each channel is an independent pass, so the total tile count is ×channels.
   - `Rgb`: one pass; a mono image is replicated to 3 channels and the output averaged back.
7. **Amount.** `out = a·model + (1−a)·in`, then the existing global mask blend (`mask::blend`) when a mask is active. That happens in the GUI layer, as for every other edit.

### 4.3 Star removal pipeline (own model or BYO)
1. If `spec.norm = Stretched{target}` and the image is linear (the GUI's linear flag), call `prestretch(img, target)` (MTF midtones from `process::auto_stretch_linked`'s math, linked across channels so colour ratios survive).
2. Run `run_tiled` → starless′. Clamp starless′ ≤ input′ per pixel (design choice: a star remover never adds light).
3. `unstretch` both images, then build the star layer per `StarLayer`.
   - `Difference` is exact under addition.
   - `Unscreen` is exact under screen. Guard `1−starless ≥ 1e-6` before dividing.
4. Return (starless, stars). In the GUI, the starless image becomes the current image and the star layer goes into a new `App.star_layer: Option<StarStore>`, which the "Put stars back" button consumes.
5. **The star layer follows the image** (design choice). `StarStore { layer: Image, kind: StarLayer, linear: bool }`. Rules for edits made between removal and "Put stars back":
   - **Stretches** (Auto stretch, HistogramTransformation, Arcsinh, GHS, Curves) are replayed on the star layer with the same parameters, so stars and nebula stay in the same space:
     - First convert the layer to an *absolute stars image*: `starless_at_removal + stars` for Difference, or its screen equivalent for Unscreen.
     - Apply the stretch to both that image and the current starless image.
     - Re-derive the layer as `Unscreen` from the two stretched images.
     - To do this, the store also keeps `starless_at_removal` (one more image in memory).
   - **Geometry** (crop, rotate, resample: P02) is applied to the layer with the same transform.
   - **Any other edit** (denoise, colour, saturation, PixelMath, masks) leaves the layer untouched. Those are meant for the nebula only.
   - **Undo past the removal** clears the store.
   - **Unsupported edits:** an edit with no replay rule that changes size, or one P02 adds later without a rule, clears the store with the message "Stars were set aside before <edit>; remove stars again to put them back."
   - API addition: `pub fn replay_stretch(store: &mut StarStore, starless_before: &Image, f: &dyn Fn(&mut Image)) -> Result<(), String>` in `src/ml/mod.rs`.

### 4.4 Data dependencies

| Item | Size | Licence | Where it lives | Fetch |
|---|---|---|---|---|
| ONNX Runtime library (only if D1 = yes) | est. 20–60 MB per platform (measure) | MIT (Microsoft) | `models_dir()/../runtime/` | `fetch::ensure`, pinned URL + SHA-256 from https://github.com/microsoft/onnxruntime/releases, matching the version `ort` rc.15 targets (API 1.31, Cargo.toml feature `api-31`) |
| Fixture model `blur3.onnx` (one Conv 3×3, constant 1/9 weights, input `x` [1,1,H,W]) | < 1 KB | ours (MIT/Apache) | `tests/fixtures/ml/blur3.onnx`, committed | generated by `research/ml/make_fixtures.py` (python `onnx` + `numpy`, dev-only) |
| Bench model `bench_unet.onnx` (4-level U-Net, 32 base channels, ~8 M params, random weights, seed 0, input [1,3,512,512]) | ~30 MB | ours | scratch / `std::env::temp_dir()`, **not committed** | same script |
| StarNet2 CLI | vendor | proprietary (see §4.0b) | user's install | user installs from https://www.starnetastro.com/cli-tools/starnet/ |
| GraXpert app (CLI) and its models | app + 218–478 MB per model | GPL-3 app; CC BY-NC-SA 4.0 models | user's install; GraXpert downloads its own models | user installs from https://github.com/Steffenhir/GraXpert/releases |
| Own models (P16T) | ≤ 50 MB each (D5) | ours, MIT OR Apache-2.0; credits for ESA/Hubble training images (CC BY 4.0) | D5 hosting → `models_dir()` | `fetch::ensure` |

### 4.5 New dependencies (justify in the Part A report)
- **`tract-onnx`** (MIT/Apache, pure Rust, Windows OK), behind cargo feature `ml-tract` (default). Cost: one large crate tree (~100 transitive crates; measure build time and binary growth and report both).
- **`ort` = "=2.0.0-rc.15"** with `default-features = false, features = ["std", "load-dynamic", "coreml", "directml"]`. It goes behind feature `ml-ort`, and only if R0 selects it **and** D1 = yes. It has no build-time native step. Pin the exact version because the crate is a release candidate.
- **`sha2`** (MIT/Apache, pure Rust, tiny) for SHA-256. No HTTP crate: downloads shell out to `curl`. ponytail: no resume or mirrors; add `ureq` if `curl` proves missing on a supported Windows.
- No JSON crate: the sidecar format is `key = value` lines.
- `cargo check --release --target x86_64-pc-windows-msvc` must stay warning-free with the default feature set.

### 4.6 External tools (option A)
- **Exchange.**
  - Write the input to a fresh temporary directory: FITS 32-bit float via `fits_write::write_fits(img, path, FitsBitpix::F32)` (or TIFF via `raster::write_tiff` for legacy `starnet++`; both P05a).
  - GraXpert probably reads XISF: its repo ships `licenses/XISF_LICENSE.rst`, which is an inference, not documented usage. O3 confirms it. If it does, `io::write_xisf` works today and the GraXpert path does not wait on P05a.
  - Run the child process with `std::process::Command`, stdout/stderr piped. Each line goes to `log`; a `NN%` pattern updates progress when present.
  - Poll `cancel` every 100 ms and kill the child on cancel or timeout.
  - Read the output back, delete the temp directory, and copy keywords from the input image.
- **StarNet2.**
  - Flags from U4, to be confirmed with `--help`.
  - When the image is linear and `prestretch` is on, do our own `prestretch`/`unstretch` around the call. Never rely on the tool's own option, so behaviour is the same across versions.
  - Stride is left at the tool default (Siril doc: the developer recommends 256).
  - The star layer is computed by us (`StarLayer`), not taken from the tool.
- **GraXpert.**
  - Denoise: `<exe> <in> -cli -cmd denoising -strength s -output <out> [-gpu false]`.
  - Background: `-cmd background-extraction -smoothing s -correction Subtraction|Division -bg`. The README flags are allowed usage text.
  - The background result is offered as an *alternative engine* inside the existing "Remove light pollution" card. It is not a new card.
- **Licence notice.** On first use per tool, show a one-time dialog: "<Tool> is a separate program by <author> under its own licence. DarkField only launches it; you accept its terms by installing it." Store the acceptance in settings.
- **Rule.** DarkField never stores or uses external-tool outputs for training (StarNet2 terms; clean room).

### 4.7 P16T: training our own models (spec for the follow-up package; starts after D4)
- **Architecture.** A NAFNet-style U-Net (paper: arXiv:2204.04676, implemented by us). Width 32, 4 levels, 2–8 M params (design choice). fp16 ONNX export, ≤ 50 MB. Tile 256 for training, 512 for inference, multiple 16.
- **Denoise (`darkfield-denoise` v1), Noise2Noise.**
  - Data: the user's M101 subs.
    - Register each filter's subs (300 s R 61, G 74, B 69, Ha 12) with `batch`.
    - Draw K random disjoint half-splits → pairs of half-stacks (A, B). Their noise is independent because the sub sets are disjoint.
    - Add the Rosette's 120 CR2 lights the same way once P00 is done.
  - Train `D(A) → B` with L2 loss on pre-stretched data (`Norm::Stretched{target: 0.25}`) plus linear-space augmentations: gain, pedestal, flips, 90° rotations.
  - Hold out one M101 filter (Ha) and one Rosette split for validation.
  - Estimate: 1–2 days on the M5 Pro GPU.
- **Sharpen (`darkfield-sharpen` v1), synthetic degradation.**
  - Ground truth: ESA/Hubble images (CC BY 4.0, ≥ 2009, credited in the model card).
  - Degrade with Moffat PSFs: β 2.5–4.5, FWHM 1.5–6 px, ellipticity ≤ 0.2 (design choices). Add Poisson + Gaussian noise matched to the M101/Rosette σ measured with `grade::pixel_noise`.
  - Train degraded → sharp in linear space.
  - Estimate: 2–3 days.
- **Star removal (`darkfield-starless` v1), synthetic stars.**
  - Backgrounds: ESA/Hubble nebula crops plus procedural fractal nebulae. Real stars already present in the crops must be suppressed in the target first:
    - Use `mask::star_mask` plus inpainting by iterative Gaussian fill, and down-weight the loss inside that mask (design choice).
    - Without this, the net learns to keep real-looking stars.
  - Stars added to the input: Moffat cores plus a wide Gaussian halo, blackbody colours, saturation clipping at 1.0, optional diffraction spikes, and flux log-uniform over 4 decades.
  - Estimate: 3–5 days plus iteration.
  - **Highest risk:** synthetic-to-real gap. The Rosette acceptance test in §6 is the gate.
- **Forbidden training sources.** StarNet/StarNet2 outputs, GraXpert models or outputs, Cosmic Clarity, MLDenoise, BXT/NXT/SXT outputs (licences, EULA, clean room).
- **Tooling** (D4): `research/ml/train/` holds the training code and a `MODEL_CARD.md` per model (data, licence, credits, metrics). The exported ONNX plus a sidecar is published to D5 hosting, and the built-in registry entry gains `url` and `sha256`.

### 4.8 Performance budget (16 MP RGB, release, M5 Pro; estimates until R0 measures)
- **Tile count.** At tile 512 with 25 % overlap: ⌈4627/384⌉·⌈3479/384⌉ = 13·10 = 130 tiles.
  - `Rgb` model: 130 tiles.
  - `Mono` model: 390 tiles.
- **Targets.**

  | Run | Target |
  |---|---|
  | Denoise or sharpen, GPU EP (ort + CoreML) | ≤ 30 s |
  | Denoise or sharpen, CPU | ≤ 120 s |
  | Star removal | ≤ 60 s GPU / ≤ 180 s CPU |

- **Overhead outside inference** (tiling, blending, stretch): ≤ 1.5 s, measured with an identity closure.
- **Memory.** Peak ≤ input + output + 2 tile buffers + model, so ≤ 1 GB beyond the image for ≤ 50 MB models.
- **External tools.** Not budgeted (vendor speed). Exchange overhead (write + read 16 MP float) ≤ 2 s.

## 5. Oracle plan
- **R0, runtime benchmark (decides §4.0a; not a PixInsight oracle).**
  - Test: `bench_ml_runtime` (`#[ignore]`). Runs `bench_unet.onnx` through `run_tiled` on a 4627×3479×3 random image with each compiled backend.
  - Records: s/tile, total, peak RSS → `research/oracle/ml.md`.
  - Decision rule as in §4.0a: tract ≤ 60 s → tract; else ort if D1 = yes. Also record ort CPU vs CoreML.
- **O1, MLDenoise black box on synthetic inputs (report-only; RULES: synthetic only).**
  - Precondition: MLDenoise's model is already downloaded in the user's PixInsight. If it is not, the rung is skipped with a note; never download it on the user's behalf.
  - Inputs:
    - 1024² mono and RGB synthetic frames: smooth nebula as a sum of 20 Gaussians, 300 Moffat stars (β = 3, FWHM 2–5 px, flux log-uniform), and Poisson + Gaussian noise at σ = 0.002, 0.005 and 0.01.
    - The noise-free truth is saved alongside.
  - Rungs:
    - O1a: amount 0.9, default everything. O1b: amount 0.5 and 1.0, to check the documented linear blend `out = a·D + (1−a)·x` (tolerance 1e-4 on the blend identity).
    - O1c: `mask = true` with defaults, to observe U1 only.
  - Metrics for both MLDenoise and DarkField (own model, BYO or GraXpert): RMSE vs truth, noise ratio, star-flux error, large-scale bias (definitions in §6).
  - Target, report-only until P16T: DarkField's best engine reaches RMSE vs truth ≤ 1.25× MLDenoise's.
- **O2, star removal: no oracle possible.** No StarNet or StarXTerminator is installed, and PixInsight has no native star remover. Substitute checks:
  - Synthetic truth: the same synthetic frames, where the truth is the frame without stars. Check starless RMSE vs truth and star residual.
  - Exact recombination invariants (unit tests).
  - Rosette real-data metrics (§6).
- **O3, GraXpert and StarNet2 CLIs as black boxes** (allowed: running installed tools, not reading their code).
  - Settle U4/U5 (flags, output format) and record the exact command lines in `research/oracle/ml.md`.
  - Check that our temp-file round trip is lossless: tool "identity" isn't available, so instead compare the float pixels written vs read back by our own io, within 1e-7.

## 6. Tests
**Unit tests** (in `src/ml/*.rs`, run in normal `cargo test --release`; no network and no external tools):
- `ml_tile_grid_covers`: for sizes {1×1, 7×5, 511×513, 1000×300} × tile {64, 512} × overlap {0, 25, 50} %, every pixel's weight sum > 0.
- `ml_tile_identity_exact`: an identity closure through `run_tiled` reproduces the input within 1e-6 for mono and RGB, odd sizes, and images smaller than the tile.
- `ml_tile_nan_restored`: NaN pixels stay NaN, and neighbours are finite.
- `ml_tile_cancel`: with cancel set after tile 2, the result is `Err("cancelled")` and the closure was called ≤ 3 times.
- `ml_planes_mono_rgb`: a `Rgb` spec on a mono image gives a mono output; a `Mono` spec on RGB calls the closure 3× per tile position.
- `ml_amount_blend`: amount 0 → input exactly; 1 → model output; 0.9 → the linear mix within 1e-6.
- `ml_prestretch_roundtrip`: `unstretch(prestretch(x))` ≈ x within 1e-5 on [0,1] ramps, including 0 and 1.
- `ml_recombine_exact`: for both `StarLayer`s, `recombine(starless, layer(orig, starless), ·, 1.0)` ≈ orig within 1e-6; strength 0 → starless.
- `ml_star_layer_follows_stretch`:
  - Remove stars with a fake remover (closure = 5×5 median) from a synthetic linear image.
  - Auto-stretch via `replay_stretch`, then recombine at 1.0.
  - The result must equal auto-stretching the original within 1e-4.
- `ml_sha256_vectors`: "" and "abc" match the FIPS 180-2 test vectors.
- `ml_sidecar_parse`: good sidecar → spec; a missing `sha256`, a bad hex, `tile = 0`, `url = http://…` (not https) → each gives Err.
- `ml_ensure_rejects_bad_hash`: a pre-placed file with a wrong hash → Err, and the file is removed. No network.
- `ml_ensure_requires_acceptance`: an NC licence with `accepted = false` → Err before any I/O.
- `ml_fixture_blur3` (needs the default runtime feature):
  - `Session::open` on `tests/fixtures/ml/blur3.onnx`, run through `run_tiled` (tile 128, overlap 25 %) on a 300×200 random image.
  - Equals a direct 3×3 box blur at every pixel ≥ 2 px from the image border, within 1e-5. This needs the §4.2 margin crop: without it, each tile's outer pixel (wrong by the conv's zero padding) leaks in at about 1e-4 per seam.
  - This proves runtime + tiling + blending end to end.
- `ml_external_missing_exe`: a non-existent path → Err containing the path and "not found".
- `ml_external_stub` (`#[cfg(unix)]`):
  - A shell-script stub that copies its input to its output: the round trip through `external` is pixel-exact.
  - A `sleep 60` stub with cancel set after 0.5 s: returns `Err("cancelled")` within 1 s and leaves no child process.

**Benchmark and oracle** (`tests/oracle_ml.rs`, `#[ignore]`):
- `bench_ml_runtime` (R0).
- `oracle_ml_mldenoise_synthetic` (O1; skipped if PixInsight or its model is absent).
- `oracle_ml_external_formats` (O3; skipped if the tools are absent).

**Real data** (`tests/realdata_ml.rs`, `#[ignore]`, read-only on the datasets, outputs to `std::env::temp_dir()/darkfield_ml/`).

Each test names its engine. A test **skips with a printed reason** when its engine is absent:
- StarNet2: env `DARKFIELD_STARNET` = exe path.
- GraXpert: env `DARKFIELD_GRAXPERT`.
- Own models: present in `models_dir()`.
- BYO: env `DARKFIELD_MODEL_<TASK>` = sidecar path.

Metric definitions (shared helpers in the test file, built on existing functions):
- **Noise σ:** `grade::pixel_noise(lum, w, 1)` on the luminance.
- **Star list:** `stack::detect_stars(original, 500)` (brightest first).
- **Aperture flux:** at each star, sum over r = 6 px minus the median of a 10–14 px annulus × area (design choice: Rosette FWHM ≈ 3 px per tests/oracle_deconv.rs, so r = 6 ≈ 2·FWHM).
- **Large-scale bias:** `mask::gaussian_blur(after − before, σ = 8)`; take its RMS over pixels outside a dilated `mask::star_mask`.

The tests:
- `realdata_ml_starless_rosette` (engines: StarNet2, or own `darkfield-starless`). Input: `$DARKFIELD_DATA/RosetteNebula/result.fit`, linear, with pre-stretch on. Assertions:
  - **Star residual.** Σ aperture flux on starless at the 500 star positions ≤ 5 % of Σ on the original. Median per-star ratio ≤ 10 %.
  - **No new stars.** Run `stack::detect_stars` on `starless − gaussian_blur(starless, σ = 8)` (local background removed), with the threshold taken from the *original's* σ_noise × 5. The count must be ≤ 10 % of the same count on the original. A global bg + 5σ criterion would count the whole Rosette nebula.
  - **Nebula kept.** Outside the dilated star mask, the median |starless − original| ≤ 0.5·σ_noise(original). Large-scale bias RMS ≤ 0.25·σ_noise.
  - **Recombine invariant** (an identity, not evidence of quality): `recombine(starless, stars, layer, 1.0)` vs original, max |Δ| ≤ 1e-5.
  - All numeric thresholds in the real-data tests are **provisional** until the first measured run on the best available engine. They are then frozen in `research/oracle/ml.md`, and loosening one needs a written reason.
  - **Reduced-stars render.** Strength 0.5, then auto stretch, written as PNG/XISF to the temp dir for the visual comparison with `RosetteNebulaPost.jpg`. No pass/fail; attach it to the report.
  - Report all numbers for every available engine side by side (StarNet2 vs own), to compare engines.
- `realdata_ml_denoise_m101` (engines: GraXpert denoise at strength 0.5, own `darkfield-denoise`, or BYO).
  - **Input.** The M101 dataset has no stack, so the test builds one, cached in the temp dir across runs.
    - `batch::plan` + `batch::run` on `M101_part1` R subs (300 s) with `Calibration_Masters_G90`, split into odd-indexed and even-indexed subs → two independent half-stacks A and B.
    - `batch::run` picks its own reference per run (best-graded frame, src/batch.rs:336), so A and B may differ by a sub-pixel transform. Register B onto A afterwards: `stack::detect_stars` on both, then `stack::register` and `stack::warp` with the default `Interp`. Crop 50 px off each edge so warp borders and NaNs fall outside the metrics.
    - Warping slightly smooths B's noise. That makes the 0.7 fidelity threshold more lenient, never stricter, which is acceptable.
    - Expect several minutes on first build.
  - **Noise drop.** σ_noise(D(A)) ≤ 0.5·σ_noise(A).
  - **Fidelity (N2N-style, unbiased).** B's noise is independent of A's, so:
    - E[MSE(D(A),B)] = MSE(D(A),S) + σ_B², where S is the true signal.
    - E[MSE(A,B)] = σ_A² + σ_B².

    With equal halves, σ_B² ≈ MSE(A,B)/2.
    - Assert MSE(D(A),B) < MSE(A,B).
    - Assert the error vs truth, `MSE(D(A),B) − MSE(A,B)/2`, is ≤ 0.7·`MSE(A,B)/2` (a ≥ 30 % drop).
    - Report both raw MSEs. The 0.7 threshold is final after the first measured run (see §9).
  - **Stars kept.** Median |Δflux|/flux over the 200 brightest stars ≤ 3 %, the guard against blur and N2V-style flux loss (arXiv:2611.05447).
  - **No bias.** Large-scale bias RMS ≤ 0.2·σ_noise(A).
- `realdata_ml_denoise_rosette` (same engines): on `result.fit`, the noise drop, stars-kept and no-bias assertions as above. There is no B stack, so there is no MSE fidelity check.
- `realdata_ml_sharpen_rosette` (own `darkfield-sharpen` or BYO; P16T):
  - Median FWHM of the 200 brightest stars (via `grade`'s FWHM measure) drops ≥ 15 %.
  - Star flux is kept within 5 %.
  - No ringing: the minimum in a 4–8 px annulus around the 50 brightest stars ≥ local background − 3σ.

## 7. Part A: engine deliverables
- **Engine sources.**
  - `src/ml/mod.rs`: registry, sidecar, tiling, ops, stretch, recombine.
  - `src/ml/runtime.rs`: `Session` over tract, or over ort when built with `ml-ort`.
  - `src/ml/fetch.rs`
  - `src/ml/external.rs`
- **`src/lib.rs`:** `pub mod ml;` (controller merges).
- **`Cargo.toml`:**
  - Features `ml-tract` and `ml-ort` (optional, gated on D1); merged `[features] default = ["ml-tract", "gpu"]` with P24 (RECONCILE §2).
  - Deps `tract-onnx` (optional), `ort` (optional, exact pin), `sha2`.
  - This is a shared file, so the controller merges it, like the lib.rs line.
- **Fixtures.** `research/ml/make_fixtures.py` (dev-only; writes `blur3.onnx` and `bench_unet.onnx`); `tests/fixtures/ml/blur3.onnx` (committed, < 1 KB).
- **Tests.** `tests/oracle_ml.rs`, `tests/realdata_ml.rs`.
- **Research note** `research/oracle/ml.md`: R0 numbers and the backend chosen; O1 table; confirmed external-tool flags and formats (U4/U5); measured runtime download sizes; licence table from §4.0b with access dates.
- **Not in Part A:** training (P16T); any built-in model entry with a URL (empty until D5).

## 8. Part B: GUI, SPEC, ROADMAP
- **Shared ML plumbing (main.rs).**
  - A worker via `App::apply_async` / `progress::Progress` (P25a); no own `Msg::Progress`.
  - A progress bar with a **Cancel** button reusing the `Progress` cancel (P25a status-bar Cancel).
  - `App.star_layer: Option<ml::StarStore>` (lifecycle rules in §4.3 step 5; every stretch and geometry edit calls the replay hook).
  - Settings: StarNet2 and GraXpert exe paths (file pickers via `rfd`), per-tool licence acceptance, per-model acceptance.
  - Results go through `history.push` (undo) and the active mask blend, like every edit.
- **Engine picker (every ML card, Advanced).**
  - Offers "Built-in model", "StarNet2" or "GraXpert" (where applicable), and "Custom model (.model file)".
  - Each entry shows status: *Ready* / *Download 42 MB* / *Set path…* / *Not installed — see Help*.
  - When nothing is available, the primary button is disabled and the hint names the classical fallback (e.g. "Use Shrink stars with a star mask, or install StarNet2 (free)").
- **Finish step → card "Remove stars"**
  - Card: `t::card(ui, "Remove stars", "StarNet / StarXTerminator", "Separates the stars from the nebula. Process the nebula on its own, then put the stars back smaller.", …)`.
  - Placed above "Shrink stars".
  - **Beginner control:** none.
  - **Primary button:** "Remove stars".
  - After a run: a second row "Put stars back" with a **Star strength** slider (0–1.5, default 1.0) and a button. It recombines with the stored layer and clears it.
  - **Advanced:**
    - Engine.
    - Star layer: Difference/Unscreen (default Unscreen for stretched images, Difference for linear).
    - Pre-stretch linear data (auto, on when linear).
    - Upsample ×2 (StarNet only).
    - Tile overlap % (25).
    - Device (Auto/CPU/GPU).
  - **Linear rule:** works on both; pre-stretch is automatic on linear data.
  - **Hint:** "Stars are kept aside, not deleted: after noise reduction or stretching the nebula, use Put stars back."
- **Finish step → card "AI noise reduction"**
  - Card: `t::card(ui, "AI noise reduction", "MLDenoise / NoiseXTerminator", "A trained network removes grain while keeping fine detail. Works on linear or stretched images.", …)`.
  - Placed next to "Reduce noise".
  - **Beginner control:** "Amount" slider 0–1, default 0.90 (MLDenoise default).
  - **Primary button:** "Reduce noise (AI)".
  - **Advanced:**
    - Engine.
    - Overlap % (25).
    - Device.
    - Precision Fast/High (Fast).
    - GraXpert strength (0.5), shown only when the GraXpert engine is selected.
  - **Hint:** "For a smoother sky but untouched nebula, make a range mask first (Protect parts of the image)."
- **Colour step, linear section → card "AI sharpen"**
  - Card: `t::card(ui, "AI sharpen", "BlurXTerminator", "A trained network tightens stars and sharpens detail. Linear data only, before stretching.", …)`.
  - Placed next to "Sharpen stars".
  - **Beginner control:** "Amount" slider (0–1, default 1.0).
  - **Primary button:** "Sharpen (AI)".
  - **Advanced:** engine, overlap, device, precision.
  - **Linear rule:** disabled once stretched, with "Sharpening needs linear data; undo the stretch or sharpen before it."
  - The card is hidden entirely until a sharpen model exists (P16T or BYO).
- **Background step:** add a "GraXpert (AI)" engine choice inside the existing "Remove light pollution" Advanced fold, plus its smoothing (0.1, README example), Subtraction/Division (reuse the card's existing choice) and keep-background options.
- **First-use dialogs.**
  - Model download: size, licence name, an "I accept" checkbox for non-permissive licences, Download / Cancel.
  - External tool: the one-time notice from §4.6.
- **Click-through.**
  - Rosette `result.fit`: Remove stars → Auto stretch → AI noise reduction → Put stars back at 0.6. Screenshot each step and compare with `RosetteNebulaPost.jpg`.
  - M101 R half-stack: AI noise reduction.
  - Cancel mid-run on both.
  - Report exactly what was clicked (`research/oracle/tools/ui-drive.sh`).
- **SPEC.md:**
  - New section **"Machine learning tools"** after "Editing tools" (or after the deconvolution section).
  - Contents: runtime and feature flags, the tiling algorithm with constants and labels, sidecar format, download and verify rules, external-tool command lines, recombination formulas, licence policy (§4.0 decisions as ruled).
- **ROADMAP.md progress line:** "#20 part 1: ML engine (tiling, registry, checksummed download, cancel), star removal and AI denoise via StarNet2/GraXpert or custom ONNX; own models pending P16T. Not done: built-in models, AI sharpen model, MLDenoise-style mask."
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] §4.0 decisions D1–D6 recorded in `research/oracle/ml.md` with the user's ruling or the stated default; no NC-SA, proprietary or ambiguous weights are bundled, downloaded by DarkField or used for training.
- [ ] Only the dependencies listed in §4.5 were added, and each is justified in the report (licence, size, build-time delta, Windows).
- [ ] `cargo test --release` passes, with all §6 unit tests present.
- [ ] `cargo check --release --target x86_64-pc-windows-msvc` is warning-free with default features.
- [ ] `ml_fixture_blur3` passes: runtime + tiling are exact within 1e-5.
- [ ] R0 run, numbers in `research/oracle/ml.md`, and the backend choice follows the stated rule.
- [ ] Tiling overhead with an identity closure on 16 MP RGB ≤ 1.5 s.
- [ ] External: probe, cancel and exchange work with the installed StarNet2/GraXpert when present. When absent, the tests skip with a clear message. U4/U5 answered in the note.
- [ ] Rosette star removal: numeric thresholds of `realdata_ml_starless_rosette` met by at least one engine. Numbers reported for every engine present.
- [ ] M101 denoise: noise drop ≥ 2×, star flux ≤ 3 %, bias ≤ 0.2σ, MSE(D(A),B) < MSE(A,B) for at least one engine.
  - The 30 % excess-MSE threshold is fixed after the first measured run and recorded. It may only be relaxed with a written reason.
- [ ] O1 table recorded (or a documented skip if MLDenoise's model is absent).
- [ ] GUI click-through on both datasets, with screenshots, including Cancel and Undo. Cards show the right engine status when nothing is installed.
- [ ] SPEC "Machine learning tools" section with doc / [oracle] / design-choice labels; ROADMAP line added.

## 10. Risks and open questions
- **User decisions D1–D6 (§4.0).** D2 is settled (free/OSS, D-2026-11-29-1; RECONCILE §7); the "commercial-capable" default no longer applies. Bundling a third-party model still needs a redistributable licence, so built-in one-click AI otherwise depends on P16T or an optional download.
- **No built-in model at the end of P16.** Without StarNet2/GraXpert installed, a user gets no AI. That is by design; the cards say so and point to the classical tools. If the user wants one-click AI sooner, P16T denoise is the quickest model to train (N2N on their own data).
- **Licence facts not fully verified.**
  - StarNet2's full terms ship in its download (unread). The training ban comes from a forum summary.
  - The GraXpert model licence is verified from its repo's `licenses/` files.
  - The ONNX Runtime LICENSE fetch 404'd this session; re-verify.
  - The Cosmic Clarity model status is contradictory between repos.
- **Runtime performance unmeasured.** tract may be several times slower than ORT on CPU and lacks a mature GPU path. R0 settles it. If tract is too slow and D1 = no, ML tools work but are slow (budget becomes CPU ≤ 180 s).
- **ONNX Runtime download (D1 = yes).** Official release assets are archives (tgz or zip), not bare libraries, so `fetch` would need an extraction step. It is also unconfirmed which official Windows build carries DirectML. At implementation, check the release page and decide between an archive-extract step (system `tar`, present on macOS and Windows 10+) and hosting just the extracted library under D5.
- **P05 names (reconciled, RECONCILE row 27):** `fits_write::write_fits(img, &Path, FitsBitpix::F32)` and `raster::write_tiff` from P05a replace the assumed `io::write_fits`/TIFF names; P05a provides a 32-bit float FITS writer (and TIFF if legacy `starnet++` is supported). Until then, StarNet2 waits on P05 and GraXpert uses XISF if O3 confirms it reads XISF.
- **Third-party CLIs change flags.** Probe at startup, record versions, and keep all command lines in one place (`external.rs`). StarNet2's CLI is closed and documented mostly by third parties.
- **P16T synthetic-to-real gap for star removal.** This is the largest quality risk. It is gated by the Rosette metrics; StarNet2 stays the recommended engine until our model beats it on them.
- **Flux bias of self-supervised denoisers** (arXiv:2611.05447): guarded by the star-flux and large-scale-bias tests; never ship a model that fails them.
- **Split recommendation.** Keep P16 (engine + external + BYO, M) in wave 5. Make **P16T** (training, L) its own package after D4. It doesn't conflict with any Part A files, because it adds only `research/ml/train/` and a registry entry.
