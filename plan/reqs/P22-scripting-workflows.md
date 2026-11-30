# P22 — Saved workflows, history export, scripting

> ROADMAP items: #29 · Wave: 7, but **Part A0 (operation registry) should move to wave 1** (see §10) · Effort: L (A0: M, rest: M) · Depends on: P25a `src/progress.rs` (owned by P25; P25a Part A lands first in wave 1) · Parallel-safe with: everything in Part A. Part B touches `src/main.rs`, `src/gui/*`, `src/edit.rs` (History), serial.

## 1. Goal and user value
Build a workflow once and replay it. Every edit made in the GUI becomes a typed, serialisable operation (`Op`). That makes four things possible:
- saving one tool's settings as a reusable **preset**, the equivalent of a process icon;
- saving an ordered list of operations as a **workflow file**, the equivalent of ProcessContainer or an `.xpsm` icon set;
- exporting the current **History as a workflow**;
- **replaying** a workflow on the open image, on a file, or on a batch of files (headless through P23's CLI).

This belongs to no single step. It is a platform feature: the "Workflows" menu in the top bar, plus "Save as preset" in each card's Advanced section.

Demand evidence:
- Process icons and reuse are named in **7/30** tutorial videos (`research/videos.md`, table "Process icons/reuse"; ROADMAP "Findings").
- A dedicated 2026 video, "Stop Repeating Your PixInsight Workflow. Build It Once." (View into Space, 15 Nov 2026, https://www.youtube.com/watch?v=CAqrZ44zW_Y), exists, but it has no transcript. `videos.md` has an empty row for it, and an automated fetch returned only the page chrome. A web search surfaced its description (a sponsor blurb) and one viewer comment: they rarely repeat a workflow verbatim, because they inspect and adjust at each step, so saved icons are enough for them. *What the video actually demonstrates is unknown* (§2 unknowns).
- Adjacent evidence: an AstroBin thread on saving icon sets and projects notes (per a search snippet) that crop and DBE can't be saved into projects (https://app.astrobin.com/forum/topic/117224/). Our reading, that this is because they depend on the image, is an inference. A third-party "PixInsight Workflow Manager" (https://github.com/CCDASTRO/PixInsight-Workflow-Manager, README only) offers per-object-type starting settings.
- An embedded scripting language is named in only about **2/30** videos (ROADMAP #29). Saved pipelines are the demand; scripting is not.

## 2. PixInsight reference (clean-room sources only)
- **ProcessContainer:** no local tool doc. Parameters from `research/oracle/process-parameters.md`, verbatim:
  ```
  ## ProcessContainer
  length = 0
  isEmpty = true
  ```
- **Script** process (what a saved script icon stores), verbatim (the path is the oracle's own probe script):
  ```
  ## Script
  filePath = "<scratch>/oracle/params.js"
  md5sum = "6d9ae77fe68433f272ddfef11cd62441"
  parameters = []
  information = ""
  ```
- **Process icons:** `/Applications/PixInsight/doc/docs/PJSR/PJSR.html` §4.2 ("The Script Process and Process Icons") and §8.3 ("Working with Processes").
  - An icon stores a process instance's parameters.
  - Icons can be saved with projects and process icon files and exchanged.
  - Dragging an icon onto a view executes it on that view.
  - Script instances can be put in process containers and executed as part of process sequences.
  - `ProcessInstance.toSource()` gives a source representation of any instance.
- **Command line:** `/Applications/PixInsight/doc/docs/CommandLineInterface/CommandLineInterface.html` §4 and §8.4.1 `instance`. `instance --icon=<id> -f <files>` executes a process icon on image files. `-validate-execution` validates the instance for the given targets.
- **Release notes** (`research/official-tutorials-and-releases.md`):
  - WBPP 2.8.3 saves its process container as **XPSM**.
  - 1.9.4 made script instances a proper instance type with an icon and a name.
  - Processing history is embedded in masters as XISF properties.
- **`/Applications/PixInsight/doc/pjsr/`** (checked): 268 HTML **object reference pages**, such as `ProcessInstance`, `ImageWindow`, `Image`, `Parameters`, `StarDetector` and GUI classes. These are public API reference docs: signatures and descriptions, no engine source. `doc/docs/PJSR/PJSR.html` is the runtime overview, porting guide and object catalogue. The `ProcessInstance` page lists the 114 process classes that inherit from it.

**Unknowns** (oracle or user):
- U1. The `.xpsm` file format. There is no local doc. It is only needed if import of PixInsight icons is ever wanted, which is out of scope. Whether inspecting PixInsight-written icon files is acceptable is a user decision (§10).
- U2. Whether PixInsight replays an instance that has a geometry-dependent parameter (a DBE sample set, a DynamicCrop rectangle) on a differently sized image: does it scale, error or clip? Answer with oracle rung R3.
- U3. What the "Stop Repeating…" video demonstrates. Retry the scrape with the browse tool used for `videos.md`. If it shows a container of icons applied per image, our design covers it.

## 3. Scope
**In:**
1. **A0 — operation registry.** A `src/ops.rs` `Op` enum with one variant per GUI edit that exists today (table in §4.2). Each variant has `run(&Image, &Progress) -> Result<OpOutput, String>`, `label()`, `stretches()` and `maskable()`. `App::apply` closures in `steps.rs` are replaced by `Op` values.
2. A text **workflow format** (`.asw`) with a writer and a strict parser. It is versioned, human-readable and diff-friendly.
3. **Presets**: save or load one `Op` with a name to `<config>/presets/<tool>/<name>.asw`, the equivalent of a process icon.
4. **History export**: History stores the `Op` of each entry, and "Save history as workflow…" writes the entries that can be replayed.
5. **Replay**: apply a workflow to the open image (one undoable entry per op), or run it on files headlessly with `workflow::run_files`, the engine for P23's `darkfield-cli run`.
6. **Validation before execution**: `Workflow::validate(&Image)` reports ops that can't run: a stretched-only op on linear data, a crop rectangle outside the image, a missing PixelMath operand file. This is the equivalent of `-validate-execution`.
7. Geometry-dependent parameters (rectangles) are stored as **fractions of width and height**, so a workflow replays on images of other sizes (design choice; U2).

**Out / deferred:**
- An embedded scripting language. **Decision: none now** (§4.5 matrix). It is revisited only if users ask for logic (loops, conditions) that a linear workflow can't express.
- PJSR compatibility. See §4.5: it is not a clean-room-safe goal.
- Import or export of PixInsight `.xpsm` icons (U1). Projects and workspaces.
- Nested containers. A workflow is a flat list; YAGNI.
- Interactive tools (curve points are fine, they are data; manual sample placement is fine, rectangles become fractions).

## 4. Design

### 4.1 Modules and frozen API
`src/ops.rs` (A0):
```rust
use crate::{Image, progress::Progress};
pub struct OpOutput { pub image: Image, pub log: Vec<String>, pub extra: Option<Image> } // extra = gradient model
#[derive(Clone, Debug, PartialEq)]
pub enum Op { /* §4.2 */ }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct FRect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 } // fractions 0..1
#[derive(Clone, Debug, PartialEq)] pub enum MaskSpec { Star(mask::StarParams), Range(mask::RangeParams) }
#[derive(Clone, Debug, PartialEq)] pub struct Masked { pub mask: Option<MaskSpec>, pub invert: bool }
impl Op {
    pub fn run(&self, img: &Image, p: &Progress) -> Result<OpOutput, String>;
    pub fn label(&self) -> String;          // == today's History label, so gui::step_of keeps working
    pub fn stretches(&self) -> bool;        // today's `stretched` arg
    pub fn maskable(&self) -> bool;         // today's `maskable` arg
    pub fn linear_only(&self) -> bool;      // for validate()
}
impl FRect { pub fn from_rect(r: edit::Rect, w: usize, h: usize) -> Self; pub fn to_rect(&self, w: usize, h: usize) -> Option<edit::Rect>; }
```
`src/workflow.rs`:
```rust
pub struct Step { pub op: Op, pub masked: Masked }
pub struct Workflow { pub name: String, pub steps: Vec<Step> }
impl Workflow {
    pub fn to_text(&self) -> String;
    pub fn parse(text: &str) -> Result<Workflow, String>;          // errors name the line number
    pub fn validate(&self, img: &Image) -> Vec<String>;            // empty = ok
    pub fn run(&self, img: Image, p: &Progress, log: &mut dyn FnMut(String)) -> Result<Image, String>;
}
pub fn run_files(w: &Workflow, inputs: &[PathBuf], out_dir: &Path, suffix: &str, p: &Progress, log: &mut dyn FnMut(String)) -> Result<Vec<PathBuf>, String>;
pub fn preset_dir() -> Option<PathBuf>;   // macOS ~/Library/Application Support/DarkField/presets, Windows %APPDATA%\DarkField\presets (std::env only)
```
Masks are re-derived at replay time from the image at that step, using the stored `MaskSpec`, and blended with `mask::blend`. `App` must therefore remember how the active mask was made. Part B adds `App.mask_spec: Option<MaskSpec>`, set by the Star and Range buttons. A mask from PixelMath "Result → mask" (`steps.rs:727`) has no spec. A step run under such a mask is exported without its mask, with a `# mask not replayable` comment, and `validate` warns about it. That differs from the GUI, where the mask may have been made from an earlier image; the difference is a design choice, documented in SPEC.

### 4.2 Op variants (one per edit call in `src/gui/steps.rs` today: 18 `self.apply` + 2 `self.apply_with` = 20 call sites; 19 replayable variants (view background model is not an op); label text unchanged)
| Op | Label | Engine call (existing) | Notes |
|---|---|---|---|
| `Cosmetic(cosmetic::Params)` | cosmetic correction | `cosmetic::correct` | defects list serialised as text |
| `Debayer { pattern: Option<String> }` | debayer | `process::debayer` | None = header |
| `Crop(FRect)` | crop | `edit::crop` | fractions |
| `Gradient { p: GradientParams, protect: Vec<FRect> }` | gradient removal | `gradient::remove_gradient` | model → `extra` |
| `BackgroundNeutralization { r: FRect, hi: f32 }` | background neutralization | `edit::background_neutralization` | |
| `StarWhiteBalance` | star white balance | `edit::star_white_balance` | factors → log |
| `ColorCalibration { white: FRect, w_hi, bg: FRect, b_hi }` | colour calibration | `edit::color_calibration` | |
| `Scnr { method, amount }` | SCNR | `edit::scnr` | |
| `Saturation { amount, reds_only, protect }` | saturation | `color::saturation` | the hue-weight closure in steps.rs:408 moves into ops.rs |
| `Deconvolution(deconv::Params)` | deconvolution | `deconv::apply` | |
| `AutoHistogram { target, lo, hi }` | auto histogram | `edit::auto_histogram` | |
| `AutoStretch { target, linked }` | auto stretch | `process::auto_stretch_*` | |
| `Arcsinh { stretch, black }` | arcsinh stretch | `edit::arcsinh_stretch` | |
| `Ghs(edit::Ghs)` | GHS | `edit::ghs` | |
| `HistogramTransform(process::Stretch)` | histogram transform | `process::histogram_transform` | |
| `Curves { points: Vec<(f32,f32)> }` | curves | `process::Curve::new` | store points (Curve fields are private) |
| `NoiseReduction(denoise::Params)` | noise reduction | `denoise::apply` | |
| `StarReduction { star: StarParams, iterations, amount }` | star reduction | `mask::star_mask` + `reduce_stars` | not maskable (today) |
| `PixelMath { exprs: Vec<String>, operands: Vec<(String, PathBuf)> }` | `PixelMath e1 \| e2…` | `pixelmath::run` | operands loaded from paths at run time. Today `App.pm_ops` holds `(String, Image)` and drops the path, so Part B changes it to `(String, PathBuf, Image)`. |

Not replayable:
- `view background model` (`steps.rs:294`, `apply_with` that swaps in the stored gradient model). It stays a History entry with `op: None`.
- Channel combination, stack and open, which replace the image without History through `load_image`.

Export writes each of these as a `# not replayable: …` comment. The rule for later packages (each Part B adds an `Op::<Tool>` variant with all five arms, text form and a round-trip test, and calls `App::apply_async`; exempt packages listed) is stated in RULES.md (RECONCILE row 33). `ops.rs` stays the serial edit point.

### 4.3 Serialisation: hand format, no serde (decision)
- **Why not serde:** `serde` is not in the dependency tree today (`cargo tree`). Deriving `Serialize` means editing every engine file (`denoise.rs`, `deconv.rs`, `gradient.rs`…) that other packages are editing in parallel, which breaks Part A's "new files only" rule. Some types also have private fields (`process::Curve`). A converter written by hand in one new file touches nothing else.
- **Cost:** about 20 lines per variant. A round-trip test (§6) catches any field that is forgotten.
- **If P25 enables eframe's `persistence` feature** (which pulls in serde and ron for window state), serde becomes available. Still keep the hand format, for the same "touch no engine file" reason.

Format (design choice), one op per line, `#` comments:
```
darkfield-workflow 1
name "Rosette finish"
op gradient_removal degree=2 grid=12 k_high=2 k_low=3 correction=subtract protect=[0.40,0.30,0.20,0.25]
op auto_stretch target=0.12 linked=true
op saturation amount=1.2 reds_only=true protect=25 mask=range(lo=0.1,hi=1,fuzziness=0,smoothness=0,screening=false,invert=false) invert=false
op pixelmath exprs=["$T*0.5+stars*0.5"] operands=[stars:"/abs/path/stars.xisf"]
```
- Value grammar: number, `true`/`false`, a double-quoted string with `\"` and `\\` escapes, `[a,b,…]` lists, and `name(k=v,…)` for nested structs.
- The parser is **strict**. An unknown op, an unknown key, a missing key with no default, or a version greater than 1 gives `Err("line N: …")`.
- Missing keys take the **engine `Default`**, so files stay short and survive new optional parameters (design choice).

### 4.4 History export
- `edit::History` becomes `History<M = ()>`, storing `(String, Image, M)`. `push` is unchanged for `M: Default`. Add `push_with(label, prev, meta)` and `metas()`.
- `App` uses `History<Entry>` with `Entry { op: Option<Step>, stf: bool }`. This also removes the separate `stf_undo` and `stf_redo` vectors and their eviction-alignment hack (`main.rs:214`).
- Export = `metas().filter_map(|e| e.op.clone())`. This change to `edit.rs` is Part B, serial.

### 4.5 Scripting language decision matrix
| Option | Licence | Pure Rust / C toolchain | Added size (approx., verify) | JS (PJSR-like) | Sandboxing | Fit |
|---|---|---|---|---|---|---|
| **None: workflows + CLI + PixelMath** | — | — | 0 | — | n/a | Covers 7/30 demand (pipelines). PixelMath already gives expressions. **Chosen now.** |
| `rhai` | MIT OR Apache-2.0 | pure Rust | ~1–2 MB | no (Rust-like syntax) | good: no I/O by default, op limits | Best if scripting is ever needed. |
| `mlua` (Lua 5.4/LuaJIT) | MIT | **C** via `cc` (vendored) | ~0.5 MB | no | moderate | Breaks RULES "no C build deps" unless approved. |
| `boa_engine` | MIT/Unlicense | pure Rust | ~5–10 MB, slower | yes (ES2020+, partial) | good | Only if JS syntax matters. |
| `rquickjs` (QuickJS) | MIT | **C** | ~1 MB | yes | good | C dep. |
| `deno_core` (V8) | MIT | prebuilt V8 static lib | ~30–40 MB | yes, full | weak | Too heavy; Windows build friction. |

**Unverified:** licences and sizes are from memory, not fetched. Re-verify on crates.io before adopting any crate. None of these crates are in the local registry today.

**PJSR compatibility is NOT a clean-room-safe goal:**
- The object *reference* pages under `doc/pjsr/objects/` are public documentation, so an API with the same names could in principle be built from them.
- Real PJSR scripts (WBPP, ImageSolver…) live under `/Applications/PixInsight/src/scripts`, which **RULES forbids reading**. Compatibility therefore cannot be tested clean-room.
- A useful subset would mean emulating hundreds of objects plus the exact semantics of 114 processes.
- If scripting is added later, it gets DarkField's own small API: `load`, `save`, `apply(op)` and `stats`. It is never a PJSR emulation.

### 4.6 Constants and performance
- Fractional rectangles are rounded to pixels with `floor(x·w)`, `ceil((x+w)·W)`, clamped to the image (design choice).
- Budget on 16 MP RGB, release: workflow parse/write under 1 ms. Replay costs the sum of the engine ops; overhead is one image move per step, with no extra clone (`run` takes `Image` by value). `run_files` processes files sequentially (each op is already rayon-parallel). Memory stays at or below two images plus the mask.

## 5. Oracle plan
- **R1 (no oracle needed):** Op parity. For every variant, `Op::run` output must be bit-identical (`==`) to the current closure path on a 64×48 synthetic RGB image. This guards the A0 refactor.
- **R2 (black box, optional):** semantics of a PixInsight ProcessContainer. Put HistogramTransformation and then PixelMath `$T*0.5` in a container, apply it to a synthetic image, and compare with applying the two separately. Expect them to be identical, which confirms that a container is just a sequence. Tolerance 1e-6.
- **R3 (U2):** a DynamicCrop icon saved on a 400×300 image and replayed on 800×600. Record whether PixInsight scales, clips or errors. This informs, but does not override, our fractional choice.
- No oracle exists for the file format; it is our own.

## 6. Tests
Unit tests in `ops.rs` and `workflow.rs`:
- `op_parity_all_variants`: R1 for every variant. Each must equal its direct engine call.
- `workflow_roundtrip_every_variant`: `parse(to_text(w)) == w`, with non-default values in every field.
- `parse_rejects_unknown_op_key_version`: each error message contains `line N`.
- `parse_defaults_missing_keys`: `op noise_reduction` alone gives `denoise::Params::default()`.
- `frect_roundtrip_and_scaling`: a rect made at 400×300 maps to the same relative area at 800×600, and to a valid rect at 1×1.
- `validate_flags_linear_only_after_stretch`, `validate_flags_missing_operand`.
- `history_meta_eviction_keeps_alignment`: with a small `max_bytes`, `labels()` and `metas()` keep the same length (fixes the old `stf_undo` hack).
- `run_files_writes_outputs_to_temp`, using `std::env::temp_dir()`.

Real data (`#[ignore]`):
- `realdata_p22_rosette_replay`:
  - Load the Siril `result.fit` (Rosette).
  - Run the GUI-equivalent sequence (gradient, star white balance, auto stretch, saturation) through the GUI path (closures/ops), export it, then replay the exported workflow on a fresh load.
  - The final images must be **bit-identical**.
- `realdata_p22_m101_batch`: run one workflow on the three M101 filter masters through `run_files` into temp. Three outputs, no errors.

## 7. Part A: engine deliverables
- **A0:** `src/ops.rs` (+ `pub mod ops;`), and the test `op_parity_all_variants`. It imports `crate::progress::Progress`, which is owned by P25a. P25a Part A lands first; it is a single small file.
- **A1:** `src/workflow.rs` (+ `pub mod workflow;`), the parser and writer, `run_files` and the tests above.
- Research note `research/oracle/workflows.md`: R2/R3 results, the U3 video findings and the format grammar.

## 8. Part B: GUI, SPEC, ROADMAP
- `steps.rs` call sites are converted **once**, by P25a Part B, directly to `self.apply_async(Op::…)` (see §10 ordering). P22 Part B adds only the History metadata and the menus. `edit.rs`: make History generic (§4.4).
- Top bar: a **"Workflow ▾"** menu button, left of Undo, with these items:
  - "Save history as workflow…": rfd save of `.asw`. The hint lists any steps that can't be replayed.
  - "Run workflow…": pick a `.asw`, show `validate()` warnings in a confirm dialog, then apply it as **one undo entry per op**.
  - "Run workflow on files…": a modal that picks the workflow, the files and the output folder, then runs on a worker with progress and Cancel (P25).
- In each card's `t::advanced` section, add a footer row: **"Save preset…"** and **"Load preset ▾"**, listing `preset_dir()/<tool>/`. Loading sets the card's fields and doesn't run anything. Beginners never see presets; they are expert-only, under Advanced.
- Hint copy: "A workflow replays your edits on another image. Areas you selected are stored as a fraction of the image, so they land in the same place on any size."
- SPEC.md: a new top-level section **"Operations and workflows"** after "Batch wizard". It covers the Op table, the format grammar, the fractional-rect rule, the replay mask rule and validate rules, each labelled design choice / doc.
- ROADMAP progress line: "#29 saved workflows: typed ops, `.asw` workflows, presets, history export, replay on files (`src/ops.rs`, `src/workflow.rs`). Scripting language deliberately not added (decision matrix in plan/reqs/P22)."

## 9. Acceptance
- [ ] `op_parity_all_variants` passes for every variant listed in §4.2: 19 replayable variants for the 20 call sites (minus view background model), as built in P22-A0. Recount at merge.
- [ ] Round-trip passes for every variant. The parser rejects unknown op, key and version, with a line number.
- [ ] `realdata_p22_rosette_replay` is bit-identical.
- [ ] Undo and redo still work. Rail done-marks and the "Stretched" chip are unchanged (labels identical).
- [ ] No `stf_undo`/`stf_redo` vectors remain. History eviction test passes.
- [ ] Click-through on Rosette: export history, Undo all, run workflow, and get the same image. Run on 3 M101 masters from the GUI with Cancel mid-way: no crash, partial outputs are listed.
- [ ] `cargo test --release` passes and the Windows check is warning-free. No new dependency.

## 10. Risks and open questions
- **Re-wave A0 to wave 1 (strong recommendation).** Every wave 1–6 Part B adds a card. If `Op` exists first, each package adds one variant. If not, each card is written as a closure and later retrofitted (around 20+ call sites, twice). A0 is about 1 day of work and depends only on existing engines. Wave-1 order:
  1. P25a Part A (`progress.rs`) and P22 A0 (`ops.rs`), both new files.
  2. P25a Part B converts the `steps.rs` call sites **once**, straight to `apply_async(Op)`. No closure-then-Op double retrofit.
- Masks re-derived at replay can differ from GUI-time masks (design choice). The GUI can't easily store mask pixels in a text workflow.
- PixelMath operands referenced by absolute path aren't portable; `validate` warns.
- **User decision:** may we save icons from PixInsight and inspect the `.xpsm` files as black-box output data (U1)? Not needed unless icon import is wanted.
- **User decision:** confirm "no scripting language now". If yes, the ROADMAP #29 text "An embedded scripting language" is reworded to "saved workflows; scripting deferred".
