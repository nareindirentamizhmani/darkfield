# P25 — GUI debt: background workers, progress/cancel, previews, before/after, recent files, drag-drop, shortcuts, a11y, window state

> ROADMAP items: #6 rest (previews), GUI-redesign "Not done" list (ROADMAP 2026-11-29 entry: before/after view, recent files, drag-and-drop, frame thumbnails) · Wave: **split: P25a → wave 1 (first), P25b → wave 7** · Effort: P25a M, P25b M · Depends on: P25a Part B needs P22-A0 `ops.rs` (wave-1 Part A); P25b on P23 `thumbs.rs` (frame thumbnails only) · Parallel-safe with: every Part A (P25a's engine file is new); P25a's Part B edits `src/main.rs` + `src/gui/*` and must land **before any other package's Part B**

## 1. Goal and user value
**P25a: the UI never freezes.**
- Today every tool runs on the UI thread inside `App::apply` (`src/main.rs`). Combine (`steps.rs` `combine_card`: loads 3–4 masters, aligns and crops), Sharpen stars (`deconv::apply`, 1.2–1.4 s on a Rosette crop, longer at 16 MP) and Reduce noise (`denoise::apply`) freeze the window. A reviewer flagged this. RULES "UX" says: "never freeze silently for more than a few seconds".
- P25a moves every edit onto a worker thread, with a progress bar and a Cancel button in the status bar.

**P25b: the comfort features PixInsight users expect.**
- Previews: try a tool on a small region first.
- A before/after split view.
- Zoom and pan (needed to judge noise and stars at 1:1).
- Recent files.
- Drag-and-drop open.
- Frame thumbnails in Stack.
- Step and zoom shortcuts.
- Accessibility basics.
- Window size and position remembered.

All steps benefit. The design language is PRODUCT.md (Operate mode, dark observatory, beginner-first with Advanced fold-outs) and `src/gui/theme.rs` tokens.

## 2. PixInsight reference (clean-room sources only)
- **Previews:**
  - PixInsight previews are named rectangular sub-views of an image. A process runs on a preview alone, and the preview keeps its own volatile undo/redo state, which can be stored, cloned or "transported" to another image (positions rescaled), and extracted as a new image. Source: `/Applications/PixInsight/doc/docs/CommandLineInterface/CommandLineInterface.html` §8.2.14 `preview` (`-new -set -select -extract -clone -transport -undo -redo -store`).
  - Tutorials use a zoomed preview over a noisy area to tune noise reduction and compare before and after at zoom (`research/official-tutorials-and-releases.md` line 162). They also restrict registration to previews (line 15).
  - Tools offer a **Real-Time Preview** window. For example, `/Applications/PixInsight/doc/tools/ArcsinhStretch/ArcsinhStretch.html` §3.2 "Using the Real-Time Preview Window"; also AdaptiveStretch and CosmeticCorrection.
  - Since 1.9.5, real-time previews render in 32-bit float for MLDenoise, MLT, MMT and MAS.
- **Undo/redo:** `edit::History` exists (#6 done, SPEC "Editing tools"). Previews were deferred (ROADMAP "Deferred within these items").
- **File operations and progress:** FileExplorer doc §8.4: operations run in a worker thread with a progress dialog that **appears after half a second** and can abort them. That is the threshold we adopt (doc).
- **Process abort:** PJSR doc §8.3 says "process execution can be aborted by the user from the console". CLI doc §2.2: Ctrl+C asks to abort the running process, after confirmation.
- **Drag-and-drop:** FileExplorer doc §8.3. Items dragged to the workspace are opened.
- No oracle parameters apply. Video evidence: STF/HT preview stretch in 22–25/30 videos (ROADMAP Findings), with zoomed before/after comparisons throughout the tutorials.

**Unknowns:** none that need the oracle. This is UI behaviour, and our own design.

## 3. Scope
### P25a (wave 1)
1. `src/progress.rs`: a GUI-free `Progress` handle carrying a cancel flag, a fraction and a status text. This is the convention that every engine function taking more than about 0.5 s adopts (§4.2).
2. `App::apply_async`: runs an edit on a worker thread. The UI stays live. History, mask blend and stf bookkeeping happen when the result arrives.
   - **One edit job at a time, in its own slot** (`App.edit_job` with its own receiver), separate from the stack/batch receiver `rx`. Editing during a long batch keeps working, as it does today.
   - While an edit job runs:
     - tool primary buttons, Undo, Redo and Open are disabled, with the tooltip "Busy: <label>";
     - Save works on the pre-job image;
     - the canvas, zoom, rail and log keep working.
3. Status-bar progress: a spinner, the label, elapsed seconds, a determinate bar when the engine reports a fraction, and **Cancel**. The bar appears after **0.5 s** (doc rule); faster jobs show nothing.
4. Move to the worker: every `self.apply*` call site in `steps.rs` (about 20), the `combine_card` load-and-combine, and the open-file path (`io::load` of a 100 MB file blocks today).
5. Cancel semantics. Phase 1: the result is discarded and the UI is released at once, while the thread finishes in the background and its result is dropped. Phase 2 (each package's Part B): engines poll `p.cancelled()` between iterations or rows and return `Err("cancelled")`. `deconv` and `denoise` are retrofitted in P25a's Part B as the template.
6. `poll_worker` also polls `edit_job`'s receiver. The batch `rx` and `Msg` are unchanged.

### P25b (wave 7)
7. **Zoom and pan:** fit (default), 1:1, mouse wheel zoom toward the cursor, space+drag or middle-drag to pan. The texture is the full image; zoom changes UV and rect only (cheap). Selections keep working in image pixels (`edit::screen_to_pixel` stays the single mapping, extended with zoom and offset).
8. **Before/after split:** a draggable vertical divider. The left side shows the previous History snapshot (`History::peek_undo() -> Option<&Image>`, new), the right side the current image. Toggle with **B** or "Compare" in the top bar. The before texture is uploaded lazily and cached until History changes.
9. **Previews** (minimal PixInsight equivalent):
   - "Try on region": drag a region (new `SelTarget::Preview`), and the next tool click runs the op **on the crop only**. The result shows in place over that rectangle, in an accent outline, without touching History.
   - "Apply to whole image" runs it for real. Esc discards.
   - One preview at a time (YAGNI: no named, cloned or transported previews).
   - Linear-only rules are the same as for the full image.
   - The result is stored in `App.preview: Option<(Rect, Image)>`.
10. **Recent files:** the last 10 paths, shown on the welcome screen and in an "Open ▾" dropdown. Missing files are greyed out and removed when clicked.
11. **Drag-and-drop:** `ctx.input(|i| i.raw.dropped_files)`. On the Stack step, image or raw files dropped are sorted into lights, darks, flats and bias by `batch::read_frame` keywords (IMAGETYP), falling back to lights. Anywhere else, the first file is opened. A hover overlay says "Drop to open" or "Drop to add frames".
12. **Frame thumbnails** (Stack step): a strip per `file_row` using P23's `thumbs::cached_thumbnail` on the worker, 96 px, generated lazily for visible items only (FileExplorer doc §4.2 rule). Click to exclude, shown dimmed with ✕ (the Blink-style culling users do by eye).
13. **Shortcuts** (beyond the existing Cmd+O/S/Z/Shift+Z/Y):

    | Keys | Action |
    |---|---|
    | 1–6 | go to step |
    | F | fit |
    | Cmd+1 | 1:1 |
    | Cmd + / Cmd − | image zoom |
    | B | before/after |
    | M | show mask |
    | Esc | cancel the running job (with confirm if it has run longer than 5 s) or discard the preview |
    | Cmd+Enter | primary button of the focused card (deferred unless cheap) |

    All are disabled while a text field has focus (existing `typing` rule). They are listed in a "?" popover in the top bar.
14. **Accessibility basics:**
    - Painter-drawn widgets (rail marks, mini histogram, canvas, `choice`, `big_action`) get `widget_info` and labels so AccessKit (already enabled through eframe's default `accesskit` feature) exposes them.
    - Every icon-only button gets text.
    - Contrast: check all theme pairs used for text at ≥ 4.5:1 (11–14 px), with a unit test over the token pairs (WCAG 2.x formula).
    - Visible focus ring on keyboard focus. Tab order follows the visual order in step panels.
    - UI scale: honour the OS scale. Add a **UI** zoom on Cmd+Shift+= / Cmd+Shift+- (egui `zoom_factor`), distinct from image zoom on Cmd+ / Cmd−.
15. **Window state and settings persistence:** window size, position and maximised state, recent files, last step, the "Use GPU" switch (P24) and the last folders. Stored in `<config>/DarkField/settings.txt`.

**Out / deferred:**
- Multiple open images, tabs and a workspace.
- Named, stored or transported previews and preview extraction.
- Real-time preview while dragging a slider (needs about 30 ms ops on a downsampled proxy; revisit after P24).
- A full keyboard-only workflow.
- Screen-reader testing beyond AccessKit exposure.

## 4. Design

### 4.1 Persistence: hand format, no new dependency (decision)
- eframe's `persistence` feature would add `serde` and `ron`, which are not in the tree today (`cargo tree` shows neither). It also persists via eframe's own storage. A hand key=value file avoids both and is shared with P22's `preset_dir()` root.
- Window state is applied through `ViewportBuilder::with_inner_size/with_position/with_maximized` at startup. It is saved in `eframe::App::on_exit` (or on change, throttled to once a second) from `ctx.input(|i| i.viewport().outer_rect / inner_rect / maximized)`.
- Config dir: `std::env` only. macOS `$HOME/Library/Application Support/DarkField`, Windows `%APPDATA%\DarkField`, else `$XDG_CONFIG_HOME` or `~/.config/darkfield`.
- Format: `key = value` per line, with `recent = <path>` repeated. Unknown keys are ignored; a corrupt file means defaults plus a log line.

### 4.2 Frozen API
```rust
// src/progress.rs (P25a Part A; P22/P23/P24 import it)
#[derive(Clone, Default)]
pub struct Progress(std::sync::Arc<Inner>);    // Inner { cancel: AtomicBool, frac: AtomicU32 (f32 bits, NaN = indeterminate), text: Mutex<String> }
impl Progress {
    pub fn new() -> Self;
    pub fn none() -> &'static Progress;        // shared never-cancelled instance for callers that don't care
    pub fn cancel(&self);
    pub fn cancelled(&self) -> bool;
    pub fn check(&self) -> Result<(), String>; // Err("cancelled") if cancelled — use with `?` in loops
    pub fn set(&self, frac: f32, text: &str);  // frac clamped 0..1
    pub fn set_text(&self, text: &str);
    pub fn get(&self) -> (Option<f32>, String);
}
// src/settings.rs (P25b Part A)
pub fn config_dir() -> Option<PathBuf>;
pub struct Settings { pub window: Option<[f32; 4]>, pub maximized: bool, pub recent: Vec<PathBuf>, pub last_step: usize, pub use_gpu: bool, pub last_dirs: Vec<(String, PathBuf)> }
impl Settings { pub fn load() -> Self; pub fn save(&self) -> Result<(), String>; pub fn push_recent(&mut self, p: PathBuf); } // recent: dedup, newest first, cap 10
// edit.rs (P25b Part B): History::peek_undo(&self) -> Option<&Image>
```
**Engine convention (proposed for RULES, see §10):** an engine function that may take longer than 0.5 s on 16 MP adds a sibling `fn x_with(…, p: &Progress)`. The old `fn x(…)` delegates with `Progress::none()`, so existing callers and tests don't change. Loops call `p.check()?` at least every 100 ms of work and `p.set(i/n, "iteration i/n")`. The existing `batch::run(…, cancel: &AtomicBool, log)` is left as is. P23 and P22 wrap it, and a later cleanup may move it to `Progress`.

### 4.3 Worker design (P25a, `main.rs`)
```rust
// own slot (App.edit_job: Option<EditJob>), not the batch rx:
enum JobKind { Edit(ops::Op), Load }                   // Load = combine / open: result replaces the image via load_image
struct EditJob { id: u64, label: String, kind: JobKind, started: Instant, image_gen: u64, progress: Progress,
                 rx: mpsc::Receiver<Result<ops::OpOutput, String>> }
fn apply_async(&mut self, op: ops::Op);               // label/stretches/maskable come from op (P22 §4.1)
fn load_async(&mut self, label: &str, f: impl FnOnce(&Progress) -> Result<(Image, Vec<String>), String> + Send + 'static);
```
1. If a job is running, return (buttons are already disabled).
2. Snapshot the inputs:
   - `let src = self.image.clone()`, about 40 ms for 193 MB; `// ponytail: clone per job; Arc<Image> in App if this shows up in profiles`.
   - The mask (`Option<Image>` clone) and the invert flag.
3. Spawn a thread that runs `op.run(&src, &p)`. On success, `mask::blend` is applied **on the worker** too. It sends `EditDone`.
4. `poll_worker`: if `job.id` still matches (not cancelled) and the image wasn't replaced meanwhile (guard: an `image_gen` counter bumped by `load_image`/`set_image`), run today's success branch of `apply_with`: the History push, stf flag, selection reset on size change and log lines. That code moves into `fn commit(&mut self, job, next)`.
5. Cancel: `job.progress.cancel()`, then drop the job at once and log "<label> cancelled". The late result is ignored by the id check.
6. `ctx.request_repaint_after(100 ms)` while a job runs, so progress updates.
- **Convert once.** P22-A0's `src/ops.rs` (a new file) lands in wave 1 Part A, before P25a Part B, so `apply_async` takes the `Op` directly and the worker runs `op.run(&src, &p)`. Today's captured `&mut` locals (`info`, `model`, `n`) become `OpOutput.log` and `extra`.
- `view background model` (`steps.rs:294`) is instant and not an Op. It keeps a synchronous `apply_with`.
- Combine: `load_async("combine", …)`, which calls `load_image` on completion.
- Open: `load_async(move |_| io::load(&p))` for files over 20 MB (design choice). Smaller files stay synchronous.

### 4.4 Previews, compare, zoom (P25b)
- `App.view: View { zoom: f32 /* 0 = fit */, center: (f32, f32) /* image px */ }`. The canvas computes the displayed rect from `view`, and `screen_to_pixel` gains zoom and offset parameters (keep its unit test, add zoomed cases).
- Before/after: `refresh_texture` also builds `tex_before` from `history.peek_undo()` with the **same stf as the current display** (else compare is misleading; design choice). Two `ui.painter().image` calls are clipped at the divider x.
- Preview run: `apply_async` with a crop closure, `f = |i, p| op(&edit::crop(i, r)?, p)`. The result goes to `App.preview` instead of commit. Draw: upload the preview texture and paint it over rect `r` in screen space, with an accent 1.5 px outline and the label "Preview: <tool> · Apply to whole image · Discard".
- Each tool's primary button, while `SelTarget::Preview` has a rect, reads "Try on region". "Apply to whole image" appears in the overlay. Beginners never meet this unless they choose "Try on region" (shown as a pill next to "Select on image" on the Background, Stretch and Finish steps).

### 4.5 Performance budget (16 MP RGB, release)
- UI frame time while a job runs: under 16 ms (no work on the UI thread except the commit).
- Commit: History push (a move, no copy), histogram and texture refresh. Texture refresh today loops over 16 M pixels on the UI thread; P25a moves the `rgba` build to rayon (`par_chunks_mut`) with a target under 60 ms. `// ponytail: downsample to screen size if still slow.`
- Job start (image clone): under 60 ms.
- Before texture: built once per History change, under 60 ms.
- Thumbnails: see P23 (under 250 ms each, on the worker).
- Settings load and save: under 1 ms.

## 5. Oracle plan
No oracle possible: this is UI and threading. Substitute checks:
- determinism: `apply_async` gives the bit-identical image as today's synchronous `apply`;
- cancellation timing;
- contrast ratios computed from the theme tokens;
- a GUI click-through with screenshots (`research/oracle/tools/ui-drive.sh`).

## 6. Tests
Unit tests:
- `progress.rs`: `progress_cancel_check`, `progress_frac_roundtrip_nan_indeterminate`, `progress_none_never_cancels`.
- `settings.rs`: `settings_roundtrip`, `settings_corrupt_file_defaults`, `recent_dedup_cap_10`, `config_dir_env_only`.
- main.rs logic tests (`App` is in the bin crate, so tests live in `main.rs #[cfg(test)]`, run headless without a window):
  - `apply_async_matches_apply` (same output as the synchronous path, polled until done);
  - `apply_async_cancel_discards_result`;
  - `apply_async_ignores_result_after_load_image`;
  - `history_peek_undo`.
- Engine cancellation (P25a Part B template): `deconv_with_cancels_within_200ms` and `denoise_with_cancels_within_200ms` (cancel from another thread after 50 ms on a 2000×2000 image; must return `Err("cancelled")` within 200 ms).
- Theme: `theme_text_contrast_at_least_4_5` over every (fg, bg) pair used for text: TEXT, TEXT2, WEAK, STRONG on PANEL, RAIL, WIDGET, CANVAS; ON_ACCENT on ACCENT.
- `screen_to_pixel_zoomed`: round-trip at zoom 1, 2 and 0.25 with an offset.

Real data (`#[ignore]`):
- `realdata_p25_rosette_no_freeze`:
  - Drive `App` headless.
  - Start deconvolution on the Siril `result.fit`, and measure that `poll_worker` returns in under 5 ms each frame while it runs.
  - Cancel at 300 ms; the job is gone within one poll.
- `realdata_p25_m101_combine_async`: combine the M101 R/G/B masters through `load_async`. Total UI-thread time under 100 ms; the result equals the synchronous `color::combine`.

## 7. Part A: engine deliverables
- **P25a:** `src/progress.rs` (+ `pub mod progress;`) and its tests. No other engine file.
- **P25b:** `src/settings.rs` (+ `pub mod settings;`) and its tests. P25b also owns the top-bar **Settings popover** (gear icon). It holds UI zoom reset and "Clear recent files"; P24 Part B adds its "Use GPU when available" row there. The contrast test lives in `src/gui/theme.rs` tests (Part B, as it's a GUI file).
- No research note needed beyond the click-through report (`research/oracle/gui-debt.md`: what was clicked, timings).

## 8. Part B: GUI, SPEC, ROADMAP
### P25a Part B (first Part B in the whole plan)
- `main.rs`: Job, `apply_async`, `commit`, `load_async`, `image_gen`, and `refresh_texture` on rayon.
- `steps.rs`: convert all call sites. `deconv.rs`/`denoise.rs`: add `apply_with(…, &Progress)` (cancel plus fraction per iteration or layer).
- Status bar, left side: when a job is older than 0.5 s, show a spinner, "Sharpening stars… 12 s", a determinate bar (120 px) if a fraction is known, and a **Cancel** button (secondary style). The rail and canvas stay interactive. Primary buttons are disabled with the hover text "Busy: <label>. Cancel it in the status bar."
- Hint copy (Combine): "Combining runs in the background. You can keep looking around."

### P25b Part B
- Canvas zoom and pan, compare divider, preview overlay. Top bar gets "Compare" (toggle, B), a zoom readout ("Fit" / "100%"), and a "?" shortcuts popover. "Open…" becomes a split button "Open ▾" with the recent list.
- Welcome screen: a "Recent" list under the two big actions, up to 5, showing name, folder and date.
- Stack step: a thumbnails strip per frame kind (needs P23 `thumbs.rs`; until then, file names only).
- `pill` "Try on region" on Background, Stretch and Finish.
- Drop overlay on the canvas or Stack panel.
- AccessKit labels, focus ring and tab order.
- SPEC.md: extend "Editing tools", or add a new section **"Workspace: background jobs, compare, previews, settings"** after "Editing tools". It covers the job and cancel rules (0.5 s doc threshold), the engine Progress convention, preview semantics (crop-only, no History), compare-uses-current-stf (design choice), settings file location and format, and the shortcut table.
- ROADMAP progress lines:
  - P25a: "Edits run on a worker with progress and Cancel; the UI no longer freezes (Combine, Sharpen stars, Reduce noise)."
  - P25b: "Zoom/pan, before/after compare, try-on-region previews, recent files, drag-and-drop, frame thumbnails, step shortcuts, AccessKit labels and contrast check, window state remembered (#6 previews done in minimal form)."

## 9. Acceptance
- [ ] P25a: the only synchronous `apply_with` left in `steps.rs` is `view background model` (grep). `combine_card` and large-file open are async.
- [ ] P25a: `realdata_p25_rosette_no_freeze` passes. Click-through: start Sharpen stars on Rosette at full size and drag the rail and canvas during it. Responsive. Cancel works, and the History is unchanged after a cancel.
- [ ] P25a: outputs are bit-identical to the pre-change synchronous path for every tool (`apply_async_matches_apply` over the tool list).
- [ ] P25b: every shortcut in the table works and is blocked while typing in PixelMath.
- [ ] P25b: drop 10 Rosette CR2 lights, 5 darks and 5 flats on the Stack step; they are sorted into the right rows (CR2 IMAGETYP fallback = lights is acceptable if CR2 has no type; then check that darks dropped on the Darks row land there).
- [ ] P25b: preview on a 400×300 region of M101 runs Reduce noise in under 0.3 s, History is unchanged, and Apply gives the same pixels in that region as a full run.
- [ ] P25b: window size and position survive a restart. The recent list survives a restart. Corrupt settings don't crash.
- [ ] Contrast test passes. If a token fails, adjust the token, not the test.
- [ ] `cargo test --release` passes. The Windows check is warning-free. No new dependency.

## 10. Risks and open questions
- **Re-wave (strong recommendation): P25a to wave 1, before anything else's Part B.**
  - Every later card would otherwise be written synchronously and retrofitted.
  - Long tools land in every wave: P07 MMT/TGV, P08 distortion, P10 solving, P12 SPCC and P16 ML would each freeze the UI for longer than today's offenders.
  - Ordering inside wave 1: **P25a Part B → P22-A0 Part B (Op registry) → the wave-1 packages' Part B**. P25b stays in wave 7, because it depends on P23 thumbnails and gains from a stable tool set.
- **RULES addition ADOPTED (RECONCILE §7; the controller adds it to RULES.md). Order is P25a-B → P22-A0-B → P21a-B, all in wave 0.5.** The RULES wording is: engine functions that can exceed 0.5 s take `progress: &crate::progress::Progress` last and poll `progress.check()?` (RECONCILE row 32). Original proposal: "Engine functions that can exceed 0.5 s on 16 MP RGB expose `fn x_with(..., p: &progress::Progress)` and poll `p.check()?` at least every 100 ms; GUI calls them through `App::apply_async`."
- Memory: a job clones the image (193 MB at 16 MP RGB) while History keeps snapshots (2 GiB cap). A peak of 3 images plus the engine's temporaries is acceptable on the M5 Pro. Note it in the batch memory estimate.
- Thread-unsafe state: `rfd` dialogs stay on the UI thread. Workers never touch `App`.
- **User decisions:**
  1. Approve the P25a re-wave.
  2. Preview scope stays minimal (one region, not saved). Confirm.
  3. Shortcut keys 1–6 and B/M/F. Confirm there are no conflicts with your habits from PixInsight.
