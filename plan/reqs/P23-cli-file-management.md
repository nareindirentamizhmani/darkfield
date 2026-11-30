# P23 — Headless CLI, naming templates, batch rename, file browser, run diagnostics

> ROADMAP items: #41, #43 (P23 owns #43; #47 goes to P07) · Wave: 7 · Effort: M · Depends on: P22 A1 (`workflow::run_files`) for `darkfield-cli run`; nothing else · Parallel-safe with: everything except P09/P06 on `src/batch.rs` (P23 reads batch's log lines and does not edit `batch.rs`; see §10)

## 1. Goal and user value
- **Run DarkField without the GUI.** A headless `darkfield-cli` binary can stack a folder of raw frames, run a saved workflow (P22) on files, print image info and statistics, and rename files by template. It is useful on a laptop at the telescope, in shell scripts, and in tests.
- **Name things the way imagers think.** PixInsight's identifier templates, such as `(object)_(filter)_(exptime)s`, are used for output and master names and for an ImageFileManager-style batch copy, rename and convert, with a regex rename like ViewIdReplace.
- **Run diagnostics,** like WBPPLogAnalysis. After a batch run, the Stack step shows what went wrong (problems), one row per frame, and values that deviate strongly from their group ("abnormal results").
- **File browser.** A lightweight file list with thumbnails is added to the Stack step's file pickers. This is the minimal slice of FileExplorer.

The work spans the Stack step (diagnostics, thumbnails, naming) and a new binary. Demand is ROADMAP #41 ("A command-line mode fits DarkField's Rust core well") and #43 ("Explains batch-run results; pairs with #10"). Batch setup pain is listed in ROADMAP "Opportunities".

## 2. PixInsight reference (clean-room sources only)
All of these are local public docs. Plain-text extracts were made with a tag strip into the <scratch>.

- **CommandLineInterface** (`/Applications/PixInsight/doc/docs/CommandLineInterface/CommandLineInterface.html`):
  - §8.2 `imginfo`/`imgstat`/`imgcmp` give image info, statistics and comparison.
  - §8.4.1 `instance --icon=<id> -f <files>` executes a stored instance on files, with `-validate-execution`.
  - §9.2 automation: `-r=<script>,args --force-exit --automation-mode`, which runs unattended with no modal dialogs and default answers assumed.
  - §7 is the command-script language. It is deliberately not cloned (§3 Out).
  - Design takeaway: a non-interactive mode, explicit file targets, validate-then-execute, and an exit code on failure.
- **IdentifierTemplates** (`doc/docs/IdentifierTemplates/IdentifierTemplates.html`):
  - Syntax: `(macro)` where macro names are case-insensitive aliases. An unknown macro becomes empty. An unmatched `(` is literal.
  - Macros used here: Object, Type/ImageType, Filter, Telescope, Camera, Rotation (rounded), Binning (XBinning), ExpTime (rounded to integer seconds), Date (`YYYYMMDD`, UTC), Time (`HHMMSS`), FileDate, FileTime, OriginalId, Integration, Drizzle, `xisf_<property>`.
  - Valid-identifier conversion, §3:
    1. Trim.
    2. Every non-`[A-Za-z0-9]` character becomes `_`.
    3. Collapse runs of `_`.
    4. Strip a leading or trailing `_`.
    5. Prepend `_` if the result starts with a digit.
    6. If nothing alphanumeric is left, there is no identifier.
  - Test vectors are in Table 2 (object "M 31", filter Ha, telescope `RC 12"`, exptime 299.7, 2024-06-26 01:24:35): `(object)`→`M_31`, `(telescope)`→`RC_12`, `(exptime)`→`_300`, `(date)`→`_20240626`, `(object)-(filter) (exptime)s`→`M_31_Ha_300s`, `__(filter)__`→`Ha`, `123_(filter)`→`_123_Ha`, `(nonexistent)`→none.
  - Table 3 (same image plus camera QHY600M, bin 2, ImageIntegration output): `(object)_(filter)_(exptime)s`→`M_31_Ha_300s`, `(camera)_bin(binning)_(exptime)s`→`QHY600M_bin2_300s`, `(type)_(filter)_(drizzle)`→`MasterLight_Ha`, `(filter)_(integration)`→`Ha_integration`.
  - Uniqueness: append a number on collision (`MasterLight_Ha`, `MasterLight_Ha1`).
  - Note: PixInsight's macros read **XISF properties only, not FITS keywords** (§2 of the doc).
- **ImageFileManager** (`doc/scripts/ImageFileManager/ImageFileManager.html`):
  - Copy, move or load-and-save (convert) by target template with `&var;` variables. Forms: `&name:present?missing;`.
  - Synthetic variables: `&binning;` (`2x2`), `&exposure;` (integer), `&extension;`, `&filename;`, `&filter;` (lowercase, normalised), `&temp;` (SET-TEMP, integer), `&type;` (flat/bias/dark/light), `&0;..&n;` (source-filename regex groups), `&count;` (per group from a group template), `&rank;` (global).
  - The target may contain `/` to make subdirectories.
  - Load/Save adds an `ORIGFILE` keyword.
  - Date format `%Y %m %d %H %M %S %y %j %L %%`.
- **ViewIdReplace** (`doc/scripts/ViewIdReplace/ViewIdReplace.html`):
  - The pattern is `/regex/flags` (`g`, `i`) or a literal string, where a literal replaces only the first occurrence.
  - Replacement supports `$&`, `` $` ``, `$'` and `$n`. Characters outside `[A-Za-z0-9_]` in the replacement become `_`, and a number is appended when the result isn't unique.
  - Examples 1.1–1.6 (`integration_clone`→`integration_work`, append, prepend, replace any, preserve suffix `light_012`→`light_work_012`) are test vectors.
  - The doc's regex syntax includes **lookahead `(?=…)`/`(?!…)` and backreferences `\n`**.
- **FileExplorer** (`doc/docs/FileExplorer/FileExplorer.html`):
  - Thumbnails are made in the background for visible items only, with an automatic screen stretch for linear data.
  - Preview cache keyed by a **hash of file contents**. Files of 64 KiB or less aren't cached. The cache defaults to 1 GiB with LRU eviction, from 256 MiB to 16 GiB.
  - Safety rules (§8.4):
    - Never overwrite; ask or skip instead.
    - Never follow symlinks recursively.
    - Never delete roots, home or the installation.
    - Move across volumes = copy then delete.
    - Run operations on a worker thread, with progress after 0.5 s and abort.
    - Collect errors and continue.
  - It starts in read-only mode.
- **WBPPLogAnalysis** (`doc/scripts/WBPPLogAnalysis/WBPPLogAnalysis.html`):
  - Pages: Problems (errors, warnings and notes, deduplicated by message with numbers and paths masked), Groups, Frames (per-step status ok/cached/failed/rejected/excluded), Abnormal results.
  - **Abnormal rule (§2.7):**
    - |value − group median| > **threshold (default 5) × 1.4826·MAD**.
    - The difference must also exceed a per-measure **minimum difference**.
    - Only groups of **5 or more frames** are evaluated.
    - The deviation is reported in robust σ, or in (min-diff ÷ threshold) units when that is larger.
    - It is signed, negative when the value is below the median.
  - Table 1 rows that apply to DarkField's measures:

    | Measure | Abnormal side | Minimum difference |
    |---|---|---|
    | FWHM | High | 25% of median |
    | Eccentricity | High | 0.15 |
    | Stars | Low | 10 stars and 50% of median |
    | Background (median) | High | the median |
    | Noise (MAD) | High | 50% of median |
    | Star pair matches | Low | 20 and 70% of median |
    | RMS error | High | 0.1 px and the median |
    | Scale | Both | 0.01 |
    | Local-normalisation scale | Both | 50% of median |
    | Integration weight | High | 4× median |
    | Low/high rejection | High | 2 / 3 percentage points and 2× median |
    | Corrected pixels (cosmetic) | High | 100 px and the median |
    | Dark scaling factor | Both | 25% of median |

  - Extra checks (§3): calibrated values far outside range (max > 10 or min < −10), master dark from mixed exposure times, light calibrated with a dark of another exposure without optimisation, lights without a flat, a cosmetic map above 2% of pixels, frames lost in integration, mirrored registration models, LN with fewer than 100 stars, an incomplete log, and a gap of more than 10 minutes between lines.
  - Reports: HTML/Markdown/PDF plus a frames CSV, and a command-line mode.

**Unknowns:**
- U1. Whether PixInsight's ImageFileManager "&filter;" normalisation (RegExpList) has default rules beyond lowercase/trim. The doc doesn't list the defaults, so ours are our own (design choice).
- U2. Whether DarkField should prefer FITS keywords over XISF properties for templates. PixInsight uses properties only, but DarkField's `Image` carries **FITS keywords only** (`io.rs` reads `FITSKeyword` elements; XISF `Property` elements are not read). Decision: macros map to FITS keywords (OBJECT, FILTER, TELESCOP, INSTRUME, XBINNING, EXPTIME/EXPOSURE, DATE-OBS, IMAGETYP). This is a **design choice** that diverges from the doc, which is acceptable for naming. `xisf_<prop>` stays unsupported until P05 reads properties.

## 3. Scope
**In:**
1. `src/naming.rs`: identifier templates (all macros in §2 that map to keywords), valid-identifier conversion, uniqueness suffixes, and ImageFileManager `&var;` target templates with `:present?missing`, `&count;` per group template and `&rank;`.
2. `src/rename.rs`: a ViewIdReplace-style regex rename (with the `regex` crate subset, §4) plus a batch file operation **plan** (copy, move or convert) with the FileExplorer safety rules (never overwrite, no symlink recursion, protected roots, collect errors). Plan first, then execute.
3. `src/diagnostics.rs`: abnormal-results analysis over the frame measurements `batch::run` already logs, plus the problem list and a CSV export. It works **from a structured run record** (§4.3), not by scraping text where avoidable.
4. `src/bin/darkfield-cli.rs`: the headless binary with these subcommands: `stack`, `run`, `info`, `stats`, `rename`, `diagnose`.
5. `src/thumbs.rs`: a thumbnail generator (downsample, then `process::auto_stretch`) with a content-hash disk cache. Engine only: **the Stack-step thumbnail strip GUI is owned by P25b**.
6. The output naming in `batch::run` (master file names) **may** use a template. Part B adds the `RunOptions.name_template: Option<String>` field, serially with P09/P06.

**Out / deferred:**
- The PixInsight command-script language (`.scp`), aliases and a preprocessor. Shell scripts plus the CLI cover it (YAGNI).
- A full file manager inside the app (two panes, places, search inside headers, deleting files). Use the OS file manager. Only the thumbnail list is kept.
- PDF reports. HTML and Markdown are only formatted strings; PDF needs a dependency. Ship Markdown plus CSV.
- Lookahead and backreferences in rename patterns (see §4.4).
- IPC to a running GUI instance (`-x`, `--start-process`).

## 4. Design

### 4.1 Frozen API
```rust
// src/naming.rs
pub struct Meta<'a> { pub keywords: &'a [(String, String)], pub file: Option<&'a Path>, pub original_id: Option<&'a str> }
pub fn template(tpl: &str, m: &Meta) -> Option<String>;              // IdentifierTemplates; None = no identifier
pub fn to_identifier(raw: &str) -> Option<String>;                    // §3 conversion rules
pub fn unique(id: &str, taken: &dyn Fn(&str) -> bool) -> String;     // MasterLight_Ha → MasterLight_Ha1, 2, …
pub struct TargetTemplate { pub target: String, pub group: String, pub source_regex: Option<String> }
pub fn target_paths(t: &TargetTemplate, files: &[(PathBuf, Vec<(String, String)>)]) -> Vec<Result<PathBuf, String>>; // ImageFileManager; rank/count applied in input order
// src/rename.rs
pub enum Pattern { Literal(String), Regex { re: regex::Regex, global: bool } }
pub fn parse_pattern(s: &str) -> Result<Pattern, String>;             // "/re/gi" or literal; 'i' → (?i)
pub fn replace_id(id: &str, p: &Pattern, replacement: &str) -> String; // $& $` $' $n; non-[A-Za-z0-9_] in replacement → _
pub enum FileOp { Copy, Move, Convert }                               // Convert = load + save (FITS/XISF), adds ORIGFILE
pub struct Planned { pub from: PathBuf, pub to: PathBuf }
pub fn plan_files(op: FileOp, pairs: Vec<Planned>) -> (Vec<Planned>, Vec<String>); // drops conflicts/protected with reasons
pub fn execute(op: FileOp, plan: &[Planned], p: &Progress, log: &mut dyn FnMut(String)) -> Vec<String>; // errors collected
// src/diagnostics.rs
pub struct FrameRecord { pub path: PathBuf, pub group: String, pub status: Vec<(Step, Status)>, pub values: Vec<(Measure, f64)>, pub excluded: Option<String> }
pub enum Status { Ok, Failed, Rejected, Excluded }
pub enum Measure { Fwhm, Eccentricity, Stars, Background, Noise, DarkScale, CosmeticPixels, Matches, RmsError, Scale, Transparency, Weight, LnScale, RejectLowPct, RejectHighPct }
pub struct RunRecord { pub frames: Vec<FrameRecord>, pub problems: Vec<Problem>, pub masters: Vec<PathBuf>, pub complete: bool }
pub struct Problem { pub severity: Severity, pub message: String, pub count: usize, pub occurrences: Vec<String> }
pub struct Abnormal { pub frame: usize, pub measure: Measure, pub value: f64, pub median: f64, pub deviation: f64 }
pub fn abnormal(r: &RunRecord, threshold: f64 /* 5 */) -> Vec<Abnormal>;
pub fn checks(r: &RunRecord) -> Vec<Problem>;                         // §2 extra checks that apply
pub fn dedup_problems(lines: &[String]) -> Vec<Problem>;              // mask digits + paths, group
pub fn to_markdown(r: &RunRecord, ab: &[Abnormal]) -> String;
pub fn frames_csv(r: &RunRecord, ab: &[Abnormal]) -> String;
pub fn read_runlog(path: &Path) -> Result<RunRecord, String>;           // primary: reads P09's `<out>/logs/<UTC>.jsonl` (runlog::{RunLog, Event}); RECONCILE row 26
pub fn parse_log(text: &str) -> RunRecord;                            // fallback: reads DarkField's own batch log lines
// src/thumbs.rs
pub struct Rgba8 { pub w: usize, pub h: usize, pub data: Vec<u8> }  // GUI-free; Part B wraps it in egui::ColorImage
pub fn thumbnail(path: &Path, max_side: usize) -> Result<Rgba8, String>;
pub fn cached_thumbnail(path: &Path, max_side: usize, cache_dir: &Path) -> Result<Rgba8, String>;
```

### 4.2 Algorithms and constants
- **Templates:**
  - Macro to keyword mapping (design choice): Object=OBJECT, Filter=FILTER, Telescope=TELESCOP, Camera=INSTRUME, Rotation=ROTATOR|ROTATANG (round), Binning=XBINNING, ExpTime=EXPTIME|EXPOSURE (round to integer, doc), Date/Time=DATE-OBS → `YYYYMMDD`/`HHMMSS`, Type=IMAGETYP normalised (batch's existing master-detection rules), FileDate/FileTime=mtime in UTC.
  - Integration expands to `integration`, and Type to `MasterLight`, when the image came from DarkField integration: DarkField writes the keyword `IMAGETYP='Master Light'` (existing).
  - Alias names come from doc Table 1. Matching is case-insensitive.
- **Target templates:** `&name;`, `&name:present;`, `&name?missing;` and `&name:present?missing;`. A missing variable with no `?` is an error for that file (doc). `&count;` counts per distinct group-template value in input order; `&rank;` is global, starting at 1 (doc). Format: zero-padded to 3 digits (design choice; doc says the formats are configurable).
  - `&filter;` = lowercase, trimmed, non-filename characters removed. Normalisation table (design choice, U1): `ha|h-alpha|halpha→ha`, `oiii|o3→oiii`, `sii|s2→sii`, `l|lum|luminance→l`, `r|red→r`, `g|green→g`, `b|blue→b`. Reuse the classifier in `steps.rs` `combine_card`, moved into `naming.rs` (Part B removes the copy).
  - `&type;` uses `batch` Kind detection.
- **Rename safety** (doc §8.4):
  - Refuse a target that exists. Refuse a source or target that is `/`, `$HOME`, or inside `/Applications/PixInsight`.
  - `symlink_metadata` is used, and links are never followed.
  - A move across volumes is `fs::rename`, falling back to copy, verify size, then remove.
  - **DarkField additionally refuses any operation under the two read-only dataset roots** when the env var `DARKFIELD_PROTECT` lists them. Tests set it to the dataset paths, enforcing RULES "Never write into either folder".
- **Abnormal (doc §2.7):**
  - Per group with n ≥ 5: `(med, σ) = crate::median_sigma(values)`.
  - `d = value − med`. The value is abnormal if `|d| > 5σ` on the right side **and** `|d| ≥ min_diff(measure, med)`.
  - The deviation is `d / max(σ, min_diff/threshold)`.
  - The `min_diff` table is copied from §2 (doc). "X and the median" means `max(X, med)`; "X and P% of median" means `max(X, P·med)` (interpretation, design choice, R-noted).
- **Problem dedup:** replace path-like tokens with `<path>` and numbers with `#`, then group.

### 4.3 Run record: one owner
- **P23 owns #43.** P09 and P06 own `src/batch.rs` and must not add a diagnostics UI.
- The structured `RunRecord` comes from P09's JSONL run log: P09 owns `runlog::{RunLog, Event}` and the only `batch.rs` emission, to `<out>/logs/<UTC>.jsonl`. P23 analyses it with `diagnostics::read_runlog(path) -> Result<RunRecord, String>`. The `log_record`/`record_path` batch hook is **deleted** (RECONCILE row 26); P23 makes no emission edit to `batch.rs`.
- Until then, `parse_log` reads today's log lines (`batch.rs:294` `"  {file}: stars N, FWHM x, ecc x, noise x, dark k x"`, `:340` registration line with matches/rms/transparency/weight, `:302` reject, `:360` rejection %). Those formats are frozen by a unit test in `diagnostics.rs` that builds sample lines exactly as `batch.rs` formats them.
- **Log file:** `batch::run` already streams its log. Part B writes it to `<out>/logs/<UTC yyyymmddHHMMSS>.log` (doc §2.1 convention) so `diagnose` can run later.

### 4.4 Regex crate
- `regex` (MIT/Apache-2.0, pure Rust, about 1 MB compiled, Windows fine) is **not** a direct dependency today. Justification: rename patterns and ImageFileManager's source-filename regex.
- `regex` doesn't support lookaround or backreferences (by design, for linear time). The doc lists both. Decision: **scope them out** and return a parse error naming the feature. `fancy-regex` (MIT) would add them, but it isn't justified for renaming.
- A hand-written matcher was considered and rejected, because it would be more code than the dependency.

### 4.5 CLI binary
- `src/bin/darkfield-cli.rs`. A second binary makes bare `cargo run` ambiguous, so Cargo.toml needs `default-run = "darkfield"` under `[package]` (one line, merged by the controller). `ui-drive.sh` doesn't invoke cargo, so it is unaffected. Needed because `src/main.rs` sets `windows_subsystem = "windows"` in release builds (no console on Windows) and owns the `darkfield` bin name. Cargo auto-discovers `src/bin/*.rs`, so **no Cargo.toml edit**.
- It depends only on the library crate: no eframe and no window.
- Hand-rolled argument parsing with `std::env::args`. No `clap`: about 6 subcommands don't justify a dependency (ponytail).
```
darkfield-cli stack   --lights <glob|dir>... [--darks ..] [--flats ..] [--bias ..] --out <dir> [--reject 3] [--mem-gb 16] [--name "(type)_(filter)_(exptime)s"]
darkfield-cli run     <workflow.asw> <files...> --out <dir> [--suffix _wf] [--validate-only]
darkfield-cli info    <files...>                       # size, channels, CFA, keywords (imginfo)
darkfield-cli stats   <files...>                       # per channel: min max mean median MAD noise (imgstat)
darkfield-cli rename  <files...> (--template T | --pattern P --replace R) [--copy|--move|--convert] --out <dir> [--dry-run]
darkfield-cli diagnose <logfile> [--md out.md] [--csv out.csv] [--threshold 5]
```
- Exit codes: 0 ok, 1 runtime error, 2 usage error, 3 validation failed.
- Ctrl-C: there is no signal handler (no `ctrlc` dependency), so the OS kills the process. Outputs are written as `<name>.partial` and renamed on success, so an interrupted run never leaves a file that looks complete. `// ponytail: add a SIGINT handler setting the cancel flag if graceful cancel is ever needed.`
- Progress goes to stderr as single lines; results go to stdout. `--dry-run` is the default for `rename` when neither `--copy`, `--move` nor `--convert` is given (safety).
- Globs: `std::fs::read_dir` plus a simple `*`/`?` matcher (about 15 lines), no `glob` crate.

### 4.6 Performance budget (release, M5 Pro)
- `template` and `replace_id`: under 10 µs each.
- `thumbnail` of a 16 MP RGB XISF: under 250 ms uncached, including file read. Downsample by box-averaging an integer factor before stretching. Cached: under 5 ms. Cache key is a SHA-free 64-bit FNV hash of (size, mtime, first and last 64 KiB) (design choice; the doc hashes the whole file, which is too slow for 100 MB raws).
- Diagnostics on 1000 frames: under 50 ms.
- `darkfield-cli stack` has the same throughput as GUI batch (same engine).

## 5. Oracle plan
- **No pixel oracle.** These are naming and reporting features. The substitutes are the **doc test vectors**, as unit tests:
  - IdentifierTemplates Table 2 (8 rows) and Table 3 (rows 2–7), with the keywords set to the doc's values.
  - ViewIdReplace examples 1.1–1.6.
  - WBPPLogAnalysis Table 1, the min-diff rules with constructed groups.
- **Optional black-box rung R1:** run PixInsight's `rename -s -t="<tpl>"` (IdentifierTemplates §7.2, the evaluate-only flag) on a synthetic XISF with the XISF properties set, to confirm edge cases not in the tables: an unmatched `(`, a bare `()`, `(ExpTime)` for 0.5 s. The tolerance is an exact string match.
- **R2:** feed a real WBPP log? We have none, and that is not needed: we analyse our own logs.

## 6. Tests
- Unit, `naming.rs`: `idtpl_doc_table2` (8 vectors), `idtpl_doc_table3`, `idtpl_case_insensitive_aliases`, `idtpl_unmatched_paren_literal`, `unique_appends_numbers`, `ifm_present_missing_forms`, `ifm_count_per_group_and_rank`, `ifm_subdirs_and_extension`.
- Unit, `rename.rs`: `viewid_doc_examples_1_to_6`, `literal_replaces_first_only`, `replacement_sanitised`, `lookaround_rejected_with_message`, `plan_refuses_overwrite`, `plan_refuses_protected_roots`, `move_cross_volume_fallback` (simulated with an error-injecting closure), `execute_collects_errors_and_continues`.
- Unit, `diagnostics.rs`: `abnormal_threshold_and_min_diff`, `abnormal_needs_five_frames`, `abnormal_sides` (Low-only measure ignores high outliers), `deviation_units`, `dedup_masks_paths_and_numbers`, `parse_log_matches_batch_format` (lines built with the same `format!` strings as `batch.rs`), `csv_header_and_rows`.
- Unit, `thumbs.rs`: `thumb_aspect_and_size`, `thumb_linear_stretched_not_black` (mean byte > 20 on a synthetic linear image), `cache_hit_identical`.
- CLI integration `tests/cli_p23.rs` (not ignored, synthetic data in temp): `cli_info_stats`, `cli_run_workflow`, `cli_rename_dry_run_default`, `cli_exit_codes`.
- Real data (`#[ignore]`):
  - `realdata_p23_rosette_stack_cli`: CLI stack of the Rosette CR2 lights, darks, flats and biases into temp. The master exists, and the median FWHM is within 5% of the GUI batch result on the same inputs.
  - `realdata_p23_m101_names`: the template `(filter)_(exptime)s` over the M101 masters gives distinct names that contain L/R/G/B/Ha.
  - `realdata_p23_rosette_diagnose`: decode one Rosette CR2 light with `cr2`, blur it (Gaussian σ = 3) and write it as XISF to temp with the same keywords. Add it to the light list (the batch accepts mixed CR2 and XISF lights), run the batch into temp, then run `diagnose` on its log. The blurred frame is flagged as abnormal FWHM.
  - `realdata_p23_thumbs_speed`: 20 Rosette CR2 thumbnails in under 5 s uncached.

## 7. Part A: engine deliverables
- `src/naming.rs`, `src/rename.rs`, `src/diagnostics.rs`, `src/thumbs.rs` (4 `pub mod` lines).
- `src/bin/darkfield-cli.rs`.
- `tests/cli_p23.rs`. The `regex` dependency, with the justification in the report (controller merges the Cargo.toml line).
- `run` depends on P22's `workflow`. If P22 A1 hasn't landed, the `run` subcommand returns exit code 2 with "workflows not available yet" and is unblocked later. No stubbing of P22's types.
- Research note `research/oracle/cli-naming.md`: test-vector provenance and R1 results.

## 8. Part B: GUI, SPEC, ROADMAP
- **Stack step:**
  - Thumbnails: no GUI here. P25b owns the strip and calls `thumbs::cached_thumbnail`.
  - Under **Advanced**: "Master names" (a template text field, default `(type)_(filter)_(exptime)s`, with a live example evaluated on the first light).
- **After a batch run:** a "Run report" card appears at the top of the Stack step. Beginner view: "3 problems, 2 unusual frames" with a **"Show report"** primary button. That opens a panel with tabs Problems / Frames / Unusual. A frame row has "Exclude and re-run" and "Open". Advanced: the threshold slider (default 5), "Save report (Markdown)…" and "Save frames (CSV)…".
- Hint copy: "Unusual frames differ a lot from the rest of their group (blurred, cloudy, trailed). Excluding them usually helps."
- **Rename tool:** a small dialog from the top bar's Workflow menu (P22), "Rename / organise files…". Pick files, choose a template or pattern, and see a live table of old → new names with errors in red. Then Dry run / Copy / Move / Convert buttons. Read-only by default (doc §8.1): Move needs a checkbox "Allow moving originals".
- **`batch.rs` (serial, after P09/P06/P07b-B/P10-B):** add `RunOptions.name_template` only (the log emission to `<out>/logs/` is P09's).
- **SPEC.md:** new section **"Command line, naming and run reports"** after "Batch wizard". It covers the CLI grammar and exit codes, the template macros mapped to keywords (design choice versus doc), the valid-identifier rules (doc), the abnormal rule plus table (doc) and the rename safety rules (doc, plus the DarkField dataset guard).
- **ROADMAP:** "#41 headless `darkfield-cli` (stack/run/info/stats/rename/diagnose), identifier templates, ImageFileManager/ViewIdReplace rename, thumbnails; #43 run report with abnormal-frame detection (WBPPLogAnalysis rules)."

## 9. Acceptance
- [ ] All doc test vectors pass: IdentifierTemplates 8 + 6, ViewIdReplace 6.
- [ ] `darkfield-cli` builds on macOS and in the `x86_64-pc-windows-msvc` check, warning-free, and prints usage plus exit code 2 when run with no arguments.
- [ ] `realdata_p23_rosette_stack_cli` produces a master and is within 5% FWHM of the GUI path.
- [ ] `realdata_p23_rosette_diagnose` flags the injected blurred frame and doesn't flag more than 1 genuine frame as an FWHM outlier.
- [ ] Rename refuses to overwrite and refuses the dataset folders (test with `DARKFIELD_PROTECT`). `--dry-run` is the default.
- [ ] Thumbnails: 16 MP in under 250 ms uncached, cache hit under 5 ms, and the GUI never freezes while thumbnails load (the worker is from P25).
- [ ] Click-through: Rosette batch → run report shows → exclude one frame → re-run. Rename dialog dry run on a temp copy.

## 10. Risks and open questions
- **#43 owner = P23 (stated).** P09 and P06 keep `batch.rs` and must keep log line formats stable or update `parse_log_matches_batch_format`. There is no event hook in P23 (deleted; P09 emits the JSONL, RECONCILE row 26); P23 Part B's only `batch.rs` change is `name_template`.
- **#47 (row and column defects)** is not P23. It goes to **P07** (noise/cosmetic rest; README already lists it as "may move"). It is an image-defect algorithm, not file management.
- The `regex` dependency needs user or controller sign-off (RULES).
- Templates read FITS keywords, not XISF properties: a design-choice divergence (U2). Revisit when P05 adds XISF property reading.
- **User decision:** whether the CLI binary is named `darkfield-cli` (proposed) or the GUI moves to `darkfield-gui` so the CLI can take `darkfield`. Proposed: keep the GUI as `darkfield`.
