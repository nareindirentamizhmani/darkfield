# Global rules (binding for every package, implementer and reviewer)

## Clean room
- **Never** decompile, disassemble or inspect PixInsight binaries or libraries: no `rea`/`mcp__rea__*`, objdump, otool, strings, nm, frida, gdb or lldb on anything under `/Applications/PixInsight`. (EULA §9.)
- **Never** read `/Applications/PixInsight/src`, `/Applications/PixInsight/include`, PCL, PJSR engine or any PixInsight-module source, anywhere (GitLab, GitHub, web).
- The same applies to third-party code we re-implement (dcraw, LibRaw, Siril, GraXpert, StarNet, astrometry.net, etc.): read their **papers and public format docs**, not their source. Never copy GPL/LGPL code into DarkField.
- **Allowed sources:**
  - `/Applications/PixInsight/doc` (official public docs)
  - `research/*.md`
  - published academic papers and standards (FITS/WCS papers, TIFF 6.0, ITU T.81, IAU/IERS conventions, Gaia documentation)
  - official tutorials and videos (`research/videos.md`)
  - running PixInsight as a **black box** on synthetic inputs through its CLI (`research/oracle/README.md`, `research/oracle/tools/`)
- PixInsight's installed data files (`/Applications/PixInsight/library`, `/rsc`, e.g. filter curves, white references, catalogues) are **not** inputs: don't open or copy them. Use published data with a known licence.
- `plan/DECISIONS.md` is binding: DarkField is free/open source; non-commercial data and models are optional separate downloads, never bundled.
- Every rule implemented is labelled in SPEC.md as **doc** (public doc), **[oracle]** (observed black-box behaviour) or **design choice**.

## Code
- Rust edition 2024. Dependencies today: eframe 0.37, rayon, rfd, roxmltree. **A new dependency needs a written justification** in the package report (licence, size, pure-Rust status, Windows build). Prefer pure-Rust, MIT/Apache/BSD/zlib. No C/C++ build dependencies unless the package's "Decision" section approves one.
- Match the existing dense style. Doc comments say *why*. Mark deliberate shortcuts with `// ponytail: <ceiling and upgrade path>`.
- Engine code goes in `src/<module>.rs` (or `src/<module>/`), is GUI-free, and returns `Result<_, String>`. It never panics on NaN, empty, 1×1, mono vs RGB, or invalid parameters.
- Engine functions that can exceed 0.5 s take `progress: &crate::progress::Progress` as the last argument and call `progress.check()?` at least every 100 ms.
- Every new tool adds an `ops::Op` variant in its Part B and runs through `App::apply_async`.
- Cross-package signatures follow `plan/RECONCILE.md` §1.
- Hot loops use rayon. Each package states a performance budget measured on a 16 MP RGB image (M101 combine: 4627×3479×3), release build, on this M5 Pro.

## Tests
- `cargo test --release` must pass (116 unit tests today, plus each package's new ones).
- `cargo check --release --target x86_64-pc-windows-msvc` must stay warning-free.
- Oracle comparisons are `#[ignore]` integration tests in `tests/oracle_<pkg>.rs`, run with `cargo test --release -- --ignored oracle`.
- Real-data checks are `#[ignore]` tests named `realdata_<pkg>_*` that read the user's datasets (read-only).

## Data (read-only)
- `$DARKFIELD_DATA/RosetteNebula`: Canon 40D CR2 lights/darks/flats/biases, plus Siril stacks (`result.fit`) and the user's target render `RosetteNebulaPost.jpg`.
- `$DARKFIELD_DATA/M101`: mono ZWO LRGB+Ha FITS with pre-made masters. Regenerate DarkField masters with the batch run into a scratch folder when needed.
- **Never write into either folder.** Outputs go to a <scratch> or `std::env::temp_dir()`.

## Process
- No git commits or `git add` (the user hasn't asked).
- Implementers never spawn sub-agents; the controller reviews.
- A PreToolUse hook may ask for facts before a write; answer them (callers, API, schema, the user's instruction) and retry.
- User instruction to cite: "Create a systematic plan for all the remaining features. Do sufficient research and create requirement documents that can be executed by parallel sub-agents", plus the package's own dispatch line.
- Write the full report to the path in the dispatch; return only status (DONE / DONE_WITH_CONCERNS / BLOCKED), files touched, a one-line test summary and concerns.

## UX (Part B)
- The GUI is the guided six-step rail (Stack, Prepare, Background, Colour, Stretch, Finish) in the "dark observatory" theme (`PRODUCT.md`, `src/gui/theme.rs`).
- Each tool is a `t::card(name, pi_name, what)` with **one beginner control and one primary button** up front; every expert parameter sits under `t::advanced`. Defaults must give a good result on the real datasets without touching Advanced.
- Linear-only tools hide or disable once the image is stretched; say why in the hint.
- Long work (> ~0.5 s on 16 MP) should run off the UI thread or at least log progress; never freeze silently for more than a few seconds.
- Click through every new card on the real data with `research/oracle/tools/ui-drive.sh` and screenshots. Report exactly what was clicked.
