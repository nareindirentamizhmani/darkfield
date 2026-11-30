# P20 — ICC colour management

> ROADMAP items: #28 · Wave: 6 · Effort: M · Depends on: P05a (export writers: P05a embeds `ExportOptions.icc`; this package fills `icc` from `Image.icc`; RECONCILE row 29) and controller W6-pre (`Image.icc` field + stub `src/icc.rs`, row 31) · Parallel-safe with: P17, P18, P19, P21

## 1. Goal and user value
Make colours mean what they say: read and keep the ICC profile of an opened file, let the user assign or convert a profile, embed sRGB (default) or Display P3 in exported JPEG/PNG/TIFF so the picture looks the same in browsers and phones, and soft-proof for a target space. Also settle whether the egui preview needs a colour-managed display path. Workflow step: **Finish** (export and proof). Frequency: not in the 30 videos; the user's target render `RosetteNebulaPost.jpg` probably carries an embedded profile, so matching it matters for any export comparison. Primary value is correct export and no surprises on wide-gamut Macs (the user is on an M5 Pro, whose built-in display is Display P3).

## 2. PixInsight reference (clean-room sources only)
- Processes, no local doc pages (not in `/Applications/PixInsight/doc/tools`): **AssignICCProfile**, **ICCProfileTransformation**, **ColorManagementSetup**. Parameter dumps in research/oracle/process-parameters.md (verbatim):
```
## AssignICCProfile
targetProfile = ""   mode = 1   (AssignNewProfile 0, AssignDefaultProfile 1, LeaveUntagged 2)
## ICCProfileTransformation
targetProfile = ""   toDefaultProfile = true   renderingIntent = 2
useBlackPointCompensation = false   useFloatingPointTransformation = true
(Perceptual 0, Saturation 1, RelativeColorimetric 2, AbsoluteColorimetric 3)
## ColorManagementSetup
enabled = true   detectMonitorProfile = true   updateMonitorProfile = ""
defaultRGBProfile = "sRGB IEC61966-2.1"   defaultGrayscaleProfile = "sRGB IEC61966-2.1"
defaultRenderingIntent = 0   onProfileMismatch = 1   onMissingProfile = 2
defaultEmbedProfilesInRGBImages = true   defaultEmbedProfilesInGrayscaleImages = false
useLowResolutionCLUTs = false
proofingProfile = "sRGB IEC61966-2.1"   proofingIntent = 2   useProofingBPC = true
defaultProofingEnabled = false   defaultGamutCheckEnabled = false   gamutWarningColor = 4289309097
(onProfileMismatch: AskUser 0, KeepEmbedded 1, ConvertToDefault 2, DiscardEmbedded 3, DisableCM 4;
 onMissingProfile: AssignDefault 1, LeaveUntagged 2, DisableCM 3)
```
- Standards (public): ICC.1:2022 (v4.4) and ICC.1:2001-04 (v2.4) profile format spec, https://www.color.org/specification/ICC.1-2022-05.pdf ; sRGB IEC 61966-2-1; Display P3 = DCI-P3 primaries with D65 white and the sRGB transfer function (Apple, public colour-space definition; also in CSS Color 4, https://www.w3.org/TR/css-color-4/). Embedding rules: PNG `iCCP` chunk (PNG spec 1.2/ISO 15948, deflate-compressed profile with a name), JPEG APP2 "ICC_PROFILE" segments chunked to 65519 bytes (ICC spec Annex B.4), TIFF tag 34675 (TIFF 6.0 + ICC spec).
- PixInsight's default `onMissingProfile = 2` means untagged files stay untagged and are assumed to be the default RGB profile (sRGB); `onProfileMismatch = 1` keeps the embedded profile. **Do not copy defaults blindly**; mirror them as the DarkField "match PixInsight" policy and label them doc-by-dump.
- Unknowns for the oracle: which profile PixInsight embeds when exporting with the default setup (sRGB IEC61966-2.1 v2 bytes; confirm the exact profile size and description); whether `ICCProfileTransformation` rounds in 8-bit when `useFloatingPointTransformation=false`; the pixel result of a Perceptual vs RelativeColorimetric conversion between matrix profiles (should be identical for matrix/TRC profiles); how linear (unstretched) images are treated (PixInsight tags nothing on linear data until stretched? unknown); how XISF stores the profile (`ICCProfile` core element, XISF 1.0 spec in `/Applications/PixInsight/doc/docs/XISF-1.0-spec`).

## 3. Scope
- **In:**
  1. `icc` module: read/keep an ICC profile on `Image` (new field or keyword-like side channel), parse description and class, built-in sRGB, Display P3, Adobe RGB (1998) and linear-sRGB profiles (generated from primaries and TRC, no embedded third-party binary).
  2. Convert between profiles (float, matrix/TRC and LUT profiles), four rendering intents, optional black point compensation.
  3. Assign (tag without changing pixels) and Convert (change pixels).
  4. Embed in exports by filling `ExportOptions.icc` (P05a writes it: PNG iCCP, JPEG APP2, TIFF 34675), and in XISF.
  5. Read profiles from PNG/JPEG/TIFF/XISF inputs and keep them (so an opened Display P3 JPEG round-trips untouched).
  6. Soft-proofing: preview-only transform source -> proof profile -> display, intent, BPC, optional out-of-gamut highlight in the preview.
  7. Decision and implementation of the display path (section 4).
- **Out / deferred:**
  - CMYK profiles and printing workflow: no CMYK output; keep proofing to RGB device profiles.
  - Monitor profile auto-detection on Windows/macOS: API calls differ; macOS handled through the OS (see display path); Windows follows later.
  - HDR/wide-gamut display output (extended-range swapchain, BT.2020 PQ): a future GPU/GUI package.
  - ICC v4 advanced features (spectral, multi-process elements): rejected with a clear error.
  - Calibration-grade colorimetry (monitor measurement): out of scope.

## 4. Design
### Library decision (licence-checked)
| Option | Licence | Language | Notes |
|---|---|---|---|
| **moxcms 0.8.1** (`cargo info`: BSD-3-Clause OR Apache-2.0, MSRV 1.85) | permissive | pure Rust | README: ICC-to-ICC transforms, RGB/Gray/Lab/CMYK, 8/16-bit (and f32/f64 executors per docs.rs), JPEG profile example. Recommended. |
| qcms 0.3.0 (Mozilla/Firefox; `cargo info`: MIT) | permissive | pure Rust | Browser-oriented: v2/v4 matrix and LUT, 8-bit RGB(A) focus; weaker for float and proofing. Fallback. |
| lcms2 6.3.0 (`cargo info`: MIT crate over Little CMS 2, MIT C library) | permissive | C dependency (lcms2-sys builds C) | Most complete (proofing, gamut check, BPC, all intents) but violates RULES.md (no C dependency without a Decision). |
**Decision (recommended, user to confirm): moxcms.** Reasons: pure Rust, BSD/Apache, builds on Windows MSVC with no toolchain extras, supports f32. If a spike (rung 0 below) shows missing intents/BPC/gamut check, implement those thin layers ourselves on top of its transforms (BPC is a 3x3 scale-offset in XYZ; gamut check = convert with and without clipping and compare), else fall back to lcms2 only with user approval. The first task of Part A is that 1-hour spike with a written verdict in `research/oracle/icc.md`; everything below assumes moxcms and a wrapper API that hides the choice.
- The implementer must read moxcms's public API docs (docs.rs) and not copy code; it is a dependency, not a re-implementation.

### API (frozen)
```rust
// src/icc.rs
#[derive(Clone, Debug, PartialEq)]
pub struct Profile { pub name: String, pub bytes: std::sync::Arc<Vec<u8>>, pub gray: bool }
impl Profile {
    pub fn srgb() -> Profile; pub fn display_p3() -> Profile; pub fn adobe_rgb() -> Profile; pub fn linear_srgb() -> Profile;
    pub fn from_bytes(b: &[u8]) -> Result<Profile, String>;     // validates header/class/space; Err for CMYK/abstract
    pub fn description(&self) -> String;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Intent { Perceptual, Saturation, RelativeColorimetric, AbsoluteColorimetric }
pub struct Convert { pub intent: Intent, pub bpc: bool }
pub fn convert(img: &Image, from: &Profile, to: &Profile, c: &Convert) -> Result<Image, String>;  // f32 in [0,1]; values outside [0,1] clipped only in the final 8-bit export
pub fn assign(img: &mut Image, p: Option<Profile>);                                               // tag only
pub fn display_transform(rgba_in: &[u8], from: &Profile, to: &Profile, c: &Convert) -> Result<Vec<u8>, String>; // fast 8-bit path for the preview
pub struct Proof { pub proof: Profile, pub display: Profile, pub intent: Intent, pub bpc: bool, pub gamut_warning: Option<[u8; 3]> }
pub fn soft_proof(rgba_in: &[u8], working: &Profile, p: &Proof) -> Result<Vec<u8>, String>;       // working -> proof -> display, warning colour where proof clips
// jpeg_app2_segments, png_iccp_chunk_data and tiff_icc_tag are DELETED (RECONCILE row 29): P05a embeds via `ExportOptions.icc`. P20 keeps the extract_from_* readers below.
pub fn extract_from_jpeg(b: &[u8]) -> Option<Profile>; pub fn extract_from_png(b: &[u8]) -> Option<Profile>; pub fn extract_from_tiff(b: &[u8]) -> Option<Profile>;
```
`Image` gains `pub icc: Option<icc::Profile>` via controller **W6-pre** (before Part A: a stub `src/icc.rs` holding P20's frozen `Profile` struct and `pub mod icc;`, then the field with `None` at every `Image { … }` literal; P20 Part A fills in the stub; RECONCILE row 31). XISF writer/reader store it in the XISF `ICCProfile` element (spec in `/Applications/PixInsight/doc/docs/XISF-1.0-spec`).

### Policy (design choice, mirrors the PixInsight default dump)
- Missing profile on load: leave untagged, treat as sRGB for display (matches `onMissingProfile=2` Assign/untagged semantics).
- Embedded profile on load: keep (`onProfileMismatch=1`).
- Export: embed sRGB when the working image is untagged and "Embed profile" is on (default on for RGB, off for grayscale, as `defaultEmbedProfilesInRGBImages/Grayscale`); embed the image's own profile when tagged; offer "Convert to sRGB / Display P3 on export".
- Processing is done in the numbers as they are; DarkField does not silently convert on load (astro pipelines assume the working space is whatever the image says). Linear images are *not* tagged with sRGB (a linear dataset is not sRGB-encoded); tag only after stretch or at export (design choice, hint explains).

### Display path decision (egui)
Question: does the window need a colour-managed swapchain? Findings to verify in the spike:
- eframe 0.37 renders sRGB-encoded values to a `Bgra8Unorm`/sRGB surface. On **macOS**, the compositor treats the layer's colour space as sRGB unless the layer declares otherwise; the OS then converts to the display profile (Display P3 on the M5 Pro). So untagged-sRGB output is already correct on macOS with no work, and pixel values do not need converting for display. A tagged Display P3 image shown as-is would look **desaturated** (P3 numbers read as sRGB); so for correctness the preview must convert `image profile -> sRGB` before upload.
- On **Windows**, the window surface is sRGB-assumed; the OS does not colour-manage non-aware apps on wide-gamut monitors unless an sRGB clamp mode is on. Converting to sRGB is right for standard monitors; wide-gamut users get the usual saturated look (acceptable, documented).
- **Decision (recommended):** no colour-managed swapchain. Keep the sRGB surface; add one transform `image profile (or sRGB if untagged) -> sRGB` in the preview upload path (`display_transform`, 8-bit, parallel LUT-based) only when the image has a non-sRGB profile. Soft-proof inserts the proof stage. Query of the actual monitor profile is deferred. Rationale: egui and wgpu offer no stable cross-platform colour-space API, the macOS compositor already handles the final stage, and this is the least code (ponytail: add a surface colour space when wgpu exposes it).
- Performance: preview transform on a 4627x3479 image at preview scale (<= 2400 px side) < 30 ms.

### Algorithms
- `convert`: moxcms f32 transform row-parallel with rayon, in-gamut values pass through; out-of-gamut handling: no clipping in float (design choice) to keep HDR-ish linear data intact; export step clips.
- BPC: if the wrapped library lacks it, `L' = (L - Lb_src)*(Wd-Bd)/(Ws-Bs) + Bd` style scaling in XYZ (ICC spec Annex / Adobe BPC note, public). Only when `bpc && intent != Absolute`.
- Gamut warning: out-of-gamut test = round-trip proof -> working differs by > 1/255 (design choice), painted with the warning colour (default dump `gamutWarningColor = 4289309097` = 0xFFA8A8A9? implementer decodes ARGB; design choice to keep the default grey).
- Built-in profile generation: matrix/TRC v2 profiles written by us (header 128 bytes, tags `desc, wtpt, rXYZ, gXYZ, bXYZ, rTRC, gTRC, bTRC, cprt`, chromatic-adapted primaries to D50 via Bradford). TRC for sRGB as a 1024-point `curv` table (v2) or parametric curve (v4); Display P3 same with P3 primaries; Adobe RGB gamma 2.19921875. Reference values: sRGB D50-adapted colorants from the ICC sRGB v4 profile spec (https://www.color.org/srgbprofiles.xalter, free use). Test against moxcms built-ins if present.
- Dependencies: `moxcms` 0.8.x (justification above; pure Rust; pulls no C). No deflate encoder needed here (P05a embeds the profile with `flate2`).
- Performance (16 MP RGB, release): `convert` f32 < 1.2 s; assign O(1); embed O(profile size).

## 5. Oracle plan
1. **Spike rung 0 (library):** convert a 17^3 grid of RGB via our `convert` sRGB -> Display P3 and back; round-trip error < 1e-4 (f32). Compare to a closed-form matrix calculation (primaries from CSS Color 4; D65 white): max error < 1e-3. This replaces an oracle for the maths because both sides are standard colour science.
2. **PixInsight ICCProfileTransformation** (headless): rung 1 sRGB -> Display P3 (or whichever P3/AdobeRGB profile files are on the machine, e.g. `/System/Library/ColorSync/Profiles/Display P3.icc`; copy for the oracle only) on a 17^3 colour grid image, intent RelativeColorimetric, float on; compare to ours: tolerance 2e-3 per channel. Rung 2: all four intents between matrix profiles (expect equal except Absolute); rung 3: BPC on/off; rung 4: `useFloatingPointTransformation=false` (8-bit rounding?) to see quantisation; rung 5: grayscale.
3. **AssignICCProfile**: assign sRGB, save as XISF/JPEG/PNG; inspect the output container's embedded profile bytes (description, size) to learn the default embedded profile and tag placement. That is reading *our own* output files and the oracle's output files, not PixInsight binaries.
4. **ColorManagementSetup**: no pixel oracle; behaviours of `onMissingProfile` and `onProfileMismatch` observed by opening tagged/untagged JPEGs through the CLI and reading result properties.
5. Soft-proofing: no pixel oracle (display-only feature in PixInsight, not scriptable headless); substitute checks in section 6.

## 6. Tests
Unit:
- `srgb_profile_parses_and_roundtrips_bytes`; `p3_primaries_match_css_color4` (colorant XYZ within 1e-4 after D50 adaptation).
- `convert_srgb_to_p3_matches_closed_form` (17^3 grid < 1e-3); `convert_roundtrip_identity` (< 1e-4); `convert_same_profile_is_bit_exact`.
- `intent_perceptual_equals_relative_for_matrix_profiles`; `absolute_differs_when_whitepoints_differ`.
- `bpc_maps_source_black_to_dest_black`.
- `assign_does_not_change_pixels`; `untagged_default_policy_is_srgb`.
- `export_icc_roundtrip` via `ExportOptions.icc` (JPEG APP2 chunking/sequence, PNG iCCP, TIFF 34675; the writer tests live in P05a, P20 checks `extract_from_{jpeg,png,tiff}` on them); `extract_from_jpeg_real_file` (the user's `RosetteNebulaPost.jpg`, read-only: report what is found).
- `soft_proof_marks_out_of_gamut` (saturated P3 red against an sRGB proof is flagged; sRGB mid-grey is not).
- `display_transform_8bit_matches_float_within_1_level`.
- `invalid_profile_rejected` (CMYK, truncated, wrong signature) with clear Err; no panic on empty or random bytes.
Oracle: `tests/oracle_icc.rs` (`#[ignore]`), rungs 2-3.
Realdata:
- `realdata_icc_rosette_target`: open `RosetteNebulaPost.jpg`; accept: profile found or none reported explicitly; round trip load -> export JPEG keeps the same profile bytes (hash equal) and pixel RMS vs original < 2 levels (JPEG re-encode excluded: test PNG export for exactness: PNG pixel equality when profile unchanged).
- `realdata_icc_m101_export_srgb_vs_p3`: stretch the M101 combine, export once as sRGB and once as Display P3; accept: re-opened P3 file converted back to sRGB matches the sRGB export within 2 levels (8-bit) for 99.9% of pixels, and the P3 file contains a profile whose description includes "P3".

## 7. Part A: engine deliverables
`src/icc.rs`, `tests/oracle_icc.rs`, `research/oracle/icc.md` (library spike verdict, oracle findings). The controller's W6-pre adds `pub mod icc;` and the `Image.icc` field plus the constructor updates (`src/lib.rs`, `src/io.rs`); P05a owns the writers and embeds `ExportOptions.icc`. Cargo: add `moxcms` (already in the lock via `image`; RECONCILE §5).

## 8. Part B: GUI, SPEC, ROADMAP
- Card **Colour profile** in **Finish**, near Export. Beginner control: a single dropdown "Export colour space" {sRGB (default), Display P3} with the note "sRGB looks right everywhere; Display P3 is richer on Apple and recent phones." Primary button: none of its own; the choice applies in the existing Export/Save as step (P05) which gains "Embed profile" (on). If P05 has not landed, the card has "Convert image profile" as primary.
- Advanced: Assign profile (file picker + built-ins), Convert profile (intent, black point compensation), Soft-proof toggle (proof profile picker, intent, BPC, "Show out-of-gamut colours"), "Show image's profile" label (name, from the loaded file).
- Linear rule: assign/convert are hidden while the image is linear (hint: "Profiles apply to the finished, stretched picture").
- Preview: transparent conversion to sRGB when the image carries another profile, a chip "Display P3 > sRGB preview" next to the existing Stretched/Linear chip.
- SPEC.md: section "Colour management" after Export; states the policy table and display-path decision. ROADMAP: #28 progress.
- Click-through on both datasets: open Rosette JPEG target (profile chip), stretch M101, export sRGB and P3, reopen both, soft-proof against a narrow proof profile, screenshot the gamut warning.
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] Spike verdict recorded; wrapper compiles on macOS and the Windows MSVC check, warning-free; no C dependency.
- [ ] Grid round-trip and closed-form tests pass at the stated tolerances.
- [ ] Oracle rung 1 within 2e-3 (or the cause documented; library gap list if any).
- [ ] sRGB and P3 embedded correctly in PNG, JPEG, TIFF and XISF; third-party viewers (macOS Preview, a browser) show identical colours for the sRGB and P3 exports of the same image (human check with screenshots).
- [ ] Opening a tagged JPEG preserves the profile and the preview colours match Preview.app within a visual check.
- [ ] 16 MP convert < 1.2 s; preview transform < 30 ms at preview size.
- [ ] No panic on NaN, 1x1, mono, RGB, bad profile bytes.

## 10. Risks and open questions
- **Decision for the user:** moxcms (recommended) vs lcms2. lcms2 is the reference engine but adds a C build step on Windows.
- **Decision for the user:** tag linear images? Recommended not to (linear data is not sRGB-encoded).
- Adding `Image.icc` touches every `Image { .. }` literal (loaders, tests): resolved (RECONCILE row 31): the controller lands the field in W6-pre before Part A. The keyword fallback is deleted (base64 in keywords would leak into FITS/XISF output).
- moxcms feature gaps (BPC, gamut check, f32 accuracy for LUT profiles) are unverified from docs alone: the spike decides. Worst case is an extra half day of thin layers.
- macOS and Windows display behaviour was reasoned from platform conventions, not measured; the click-through screenshots against Preview.app are the check. If Display P3 previews look wrong on the M5 Pro, revisit with an explicit surface colour space.
- PNG iCCP deflate is P05a's job (`flate2`, the single deflate dependency); P20 has no deflate need.
