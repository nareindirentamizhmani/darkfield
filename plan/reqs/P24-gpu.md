# P24 — Optional GPU acceleration (wgpu compute)

> ROADMAP items: #30 · Wave: 7 · Effort: L (gated: rung 0 may end the package) · Depends on: P25 `Progress` (for cancel between iterations); existing engines `deconv`, `denoise`, `stack`, `integrate` · Parallel-safe with: all Part A packages (new files only); Part B edits the four engine files' dispatch points, so it runs serially after P07/P08/P09 have landed their changes to those files

## 1. Goal and user value
Make the slow tools faster on machines with a GPU while giving the **same result as the CPU path within a stated tolerance**. If no GPU is available, nothing changes. The user sees one switch, "Use GPU when available" in the Settings popover (owned by P25b) (default **on** if rung 0 passes, else the package ships nothing). There is no step of its own; it speeds up Stack (warp, integration) and Stretch and Finish (Sharpen stars, Reduce noise). Demand is low and indirect: ROADMAP #30 calls it an "Optional advantage". The real user pain is the UI freezing on Combine, Sharpen stars and Reduce noise, and **P25's worker threads fix that, not this package**.

## 2. PixInsight reference (clean-room sources only)
- No local doc. In `research/official-tutorials-and-releases.md`, the 1.9.6 build 1719 (2026-11-20) entry reads: "performance, optional GPU acceleration with identical results to CPU" (from the developer-site board listing).
- The official announcement (https://pixinsight.net/dev/index.php?articles/pixinsight-1-9-6-lockhart-build-1719-released.31/) is paraphrased in a search-engine summary as an optional layer with the same results as the CPU implementations. **This is not a verbatim quote.** The page body could not be fetched (an index page came back), so **the list of accelerated processes, the API (CUDA, Metal or Vulkan) and the platforms are unknown**.
- Second-hand reports, all unverified and from truncated snippets:
  - A Cloudy Nights post says "about half of the processes" run 1–5× faster on an RTX 4080 than a 16-core CPU, per the Thread Performance Analysis run after install (https://www.cloudynights.com/forums/topic/1015822-latest-update-to-pixinsight/).
  - One post says it is NVIDIA-only on PC.
  - A Mac benchmark blog says 1.9.6 is about 2–3× faster overall (https://www.astroworldcreations.com/blog/pixinsight-on-the-mac-full-speed-test-results).
  - Related: https://www.frosth.se/2026/11/21/gpu-acceleration/ (excerpt only).
- CommandLineInterface doc §8.8 `sysinfo` reports "NVIDIA GPUs (on Linux)", which hints at CUDA.
- MLDenoise (1.9.5) runs on CPU, CUDA or CoreML through ONNX Runtime. That is P16's concern, not this package's.

**Unknowns:**
- U1: Which PixInsight processes are accelerated.
- U2: Whether "identical" means bit-identical.
- U3: Whether Apple GPUs are used.

None of these block us: our target is our own CPU path, not PixInsight's GPU. The oracle has no value here (§5).

## 3. Scope
**In:**
0. **Rung 0, a go/no-go gate.** First benchmark the CPU kernels on 16 MP RGB (§4.4). Kernels whose CPU time is already under 0.5 s are never ported.
1. `src/gpu/mod.rs`: a lazy, process-wide `wgpu` device (headless, no surface), a capability check, an `enabled()` flag, and a fallback to CPU on any error.
2. Kernels, in order of expected payoff (see the §4.3 table): (a) the 2-D direct convolution used by RL deconvolution, (b) the separable convolution used by starlet and the deconvolution Gaussian, (c) warp (bilinear, bicubic, Lanczos-3), (d) integration combine plus sigma rejection, only if rung 0 shows it is compute-bound.
3. A **dispatch rule** in each engine function: `if gpu::enabled() && size ≥ threshold { gpu path, on Err fall back to CPU and log once } else { CPU }`.
4. Determinism and tolerance tests that compare GPU with CPU on every kernel, skipped when no adapter exists.

**Out / deferred:**
- CUDA, Metal or OpenCL directly. `wgpu` covers Metal on macOS and DX12/Vulkan on Windows.
- Per-pixel cheap ops such as curves, MTF, PixelMath and saturation. They are memory-bound, so upload plus download costs more than the work. YAGNI.
- FFT convolution (the CPU doesn't have it either; see the `deconv.rs:39` ponytail note).
- ML inference (P16).
- Sharing eframe's own wgpu device. The engine must stay GUI-free, so it creates its own device. Two devices on one GPU are fine.

## 4. Design

### 4.1 Dependency
- `wgpu` is **already in the tree** at v30.0.2, through `eframe → egui-wgpu` (`cargo tree -i wgpu`). `pollster` v1.0.3 is in the tree too. A direct `wgpu = "30"` and `pollster = "1"` therefore add **no new crates and no compile time**. Licence MIT/Apache-2.0, pure Rust, with Metal on macOS and DX12/Vulkan on Windows.
- The version must track eframe's. Pin `wgpu = "=30.0.2"` and bump it together with eframe (note this in Cargo.toml as a comment).
- WGSL shaders are embedded with `include_str!` from `src/gpu/*.wgsl`.
- Feature-gate: `[features] gpu = []`, on by default (merged `default = ["ml-tract", "gpu"]` with P16). Building with `--no-default-features` gives a CPU-only binary. That keeps the Windows check and CI on machines without a GPU trivial.

### 4.2 Frozen API
```rust
// src/gpu/mod.rs
pub fn available() -> bool;                       // adapter found and limits OK (cached after first call)
pub fn enabled() -> bool;                         // available() && user switch (AtomicBool)
pub fn set_enabled(on: bool);
pub fn info() -> Option<String>;                  // "Apple M5 Pro (Metal)" for Preferences/log
pub fn conv2d(plane: &[f32], w: usize, h: usize, k: &[f32], kw: usize, kh: usize) -> Result<Vec<f32>, String>;   // same border rule as deconv's CPU conv
pub fn conv_sep(plane: &[f32], w: usize, h: usize, kx: &[f32], ky: &[f32], dilation: usize) -> Result<Vec<f32>, String>; // starlet à trous + gaussian
pub fn warp(src: &[f32], w: usize, h: usize, out_w: usize, out_h: usize, m: &[f64; 9], interp: stack::Interp) -> Result<Vec<f32>, String>;
pub fn rl_iterations(obs: &[f32], w: usize, h: usize, psf: &[f32], kw: usize, iters: usize, p: &Progress) -> Result<Vec<f32>, String>; // keeps buffers on GPU across iterations
```
- All functions take **one plane** (one channel), so a buffer is at most 4·w·h bytes: 64 MB for 16 MP. The 3-channel image (193 MB for 4627×3479×3) is never bound at once.
- `available()` requires `max_storage_buffer_binding_size ≥ 4·w·h` at call time. The wgpu default is 128 MiB, which fits 33 MP per plane. Larger images take the CPU path, or tile by rows with a halo of the kernel radius (ponytail: CPU fallback first, tile if a user hits it).
- NaN handling must match the CPU code exactly: NaN means no data, and deconv masks it. Each shader ports the CPU rule line by line, and the parity tests cover NaN.
- Border rule: copy whatever `deconv.rs` and `denoise.rs` do now (mirror or clamp). Read it from the code at implementation time; don't invent one.

### 4.3 Which kernels benefit (estimates to be replaced by rung 0 measurements)
| Kernel | CPU today | Character | Expected GPU gain | Port? |
|---|---|---|---|---|
| RL deconv, direct 2-D conv (non-Gaussian PSF, up to 129² taps) | **unmeasured on 16 MP**; Rosette GUI crop with separable Gaussian: 1.2–1.4 s (SPEC Deconvolution) | compute-bound, O(N·k²) per iteration × 2 per iteration | 10–50× on k ≥ 31 | **yes, first** |
| Separable conv / starlet (denoise, 4–8 layers) | unmeasured | memory-bound-ish, 2 passes per layer | 2–5× including transfer; more if the whole MLT stays on GPU | if rung 0 > 0.5 s |
| Warp, Lanczos-3 (registration, per frame) | unmeasured | 36 taps per pixel, gather | 5–15× | yes, if batch warp > 0.5 s per frame |
| Integration (N frames, per-pixel sort + sigma clip) | unmeasured | memory-bound: N×64 MB uploads | ≤ 2×, often slower (upload) | **probably no**; measure |
| Curves, MTF, PixelMath | ms | memory-bound | < 1 | no |

The upload/download estimate is about 64 MB per plane each way. On Apple unified memory that is cheap, roughly 5–10 ms. On discrete PCIe 4 it is about 5 ms per direction (estimate). Iterative algorithms must keep buffers on the device, which is why `rl_iterations` exists rather than calling `conv2d` per iteration.

### 4.4 Rung 0: CPU benchmark gate
- Add `benches`-free timing tests `#[ignore] perf_p24_cpu_*`, run in release, on a synthetic 4627×3479×3 image (the M101 combine size, per RULES):
  - deconv: Gaussian, VarShape and Moffat PSFs, 5 iterations;
  - denoise preset 0.5;
  - warp: Lanczos, projective;
  - integration: 20 frames, Winsorized sigma.
- Record median-of-3 wall times in `research/oracle/gpu.md`.
- **Gate:** port only the kernels where the CPU takes > 0.5 s and the projected GPU time saves ≥ 50%.
- If none qualify, close #30 as "not needed on this hardware" with the numbers. That is a legitimate DONE.

### 4.5 Determinism and tolerance (design choice)
- GPU float rules differ from the CPU's: FMA contraction, `exp`/`pow` precision in WGSL, and summation order. **Bit-identity is not a goal.**
- Per-pixel tolerance against the CPU path, on [0,1] data:
  - `conv2d`/`conv_sep`/`warp`: max |Δ| ≤ **2e-6**.
  - `rl_iterations` after 5 iterations: max |Δ| ≤ **1e-4** and mean |Δ| ≤ **1e-6**. RL amplifies small differences; this matches the ~4e-4 drift already accepted against PixInsight in SPEC Deconvolution.
- Run-to-run determinism on the GPU: two runs on the same device must be **bit-identical**. No atomics or float reductions with nondeterministic order. Where a reduction is needed, use a fixed-tree reduction.
- Sums of kernel taps are accumulated in the same tap order as the CPU loop.

### 4.6 Performance budget (16 MP RGB, release, M5 Pro)
- First-use device init: under 300 ms, lazy, and logged.
- Shader compile: under 200 ms each, cached for the session.
- Targets (replace with rung 0 × 0.5 at most): deconv with a 31×31 Moffat, 5 iterations, 3 channels, at most 50% of CPU time; warp Lanczos at most 50% of CPU time.
- Fallback overhead when no GPU is present: one cached bool check.

## 5. Oracle plan
**No oracle possible or useful.** We compare against our own CPU path, not against PixInsight's GPU, whose kernel list is unknown (U1).

Substitute checks:
- R1: per-kernel parity with the CPU path on synthetic planes: noise, a delta, edges, NaN holes, and 1×1, 3×2 and 4627×3479 sizes.
- R2: whole-tool parity: `deconv::apply` and `denoise::apply` with the GPU on vs off on real data, within the tolerances in §4.5.
- R3: run-to-run bit-identity.

## 6. Tests
Unit tests (each returns early with `eprintln!("no GPU adapter, skipped")` if `!gpu::available()`):
- `gpu_conv2d_matches_cpu` (kernel sizes 3, 31, 129; NaN holes)
- `gpu_conv_sep_matches_cpu` (dilations 1, 2, 4, 8)
- `gpu_warp_matches_cpu_all_interps`
- `gpu_rl_matches_cpu_5_iter`
- `gpu_deterministic_two_runs`
- `gpu_tiny_images` (1×1, 2×1)
- `gpu_oversize_falls_back` (simulate a limit below 4·w·h, expect the CPU result and no error)
- `gpu_disabled_uses_cpu` (`set_enabled(false)`, result `==` CPU)

Fallback test with no GPU required: `dispatch_falls_back_on_error`, injecting an error through a test-only hook.

Performance (`#[ignore]`): `perf_p24_cpu_*` (rung 0) and `perf_p24_gpu_*` (same cases), printing speedups.

Real data (`#[ignore]`):
- `realdata_p24_rosette_deconv`: Siril `result.fit` (Rosette), 5 RL iterations, measured PSF, GPU vs CPU. Max |Δ| ≤ 1e-4, median star FWHM differs by ≤ 0.01 px.
- `realdata_p24_m101_warp`: warp the M101 R master onto L, GPU vs CPU. Max |Δ| ≤ 2e-6.

## 7. Part A: engine deliverables
- `src/gpu/mod.rs`, `src/gpu/conv.wgsl`, `src/gpu/warp.wgsl`, `src/gpu/rl.wgsl` (+ `pub mod gpu;` behind `#[cfg(feature = "gpu")]`, with a stub module returning `available() == false` otherwise).
- Rung 0 benchmark tests and `research/oracle/gpu.md` with the numbers and the go/no-go table.
- Cargo.toml lines (merged by the controller): `wgpu = "=30.0.2"`, `pollster = "1"`, `[features] default = ["ml-tract", "gpu"]; gpu = []` (one merged `[features]` with P16's `ml-tract`/`ml-ort`; RECONCILE §2).
- Part A does **not** touch `deconv.rs`, `denoise.rs` or `stack.rs`. It only provides kernels with identical signatures, tested against the existing CPU functions called directly.

## 8. Part B: GUI, SPEC, ROADMAP
- Engine dispatch: the 1–3 call sites in `deconv.rs` (conv and RL loop), `denoise.rs` (starlet) and `stack.rs` (warp) get the §3 item 3 rule. Serial, after P07a/P08/P09 (RECONCILE §2 schedule: `deconv.rs`, `denoise.rs`, `stack.rs`, `integrate.rs` are edited by P25a/P07a/P08/P09 first).
- GUI: no card. The status bar's right side shows a small "GPU" chip when enabled, with tooltip `gpu::info()`. P25b's top-bar Settings popover (owned by P25b) gets the checkbox "Use GPU when available", hint: "Faster Sharpen stars, Reduce noise and stacking. Results match the CPU to within 0.0001." The first time the GPU is used, the log says which device.
- SPEC.md: new section **"GPU acceleration"** at the end of "Processes". It covers the kernels ported, the tolerances (design choice), the fallback rule and the feature flag.
- ROADMAP progress line: "#30 optional GPU (wgpu compute): RL deconvolution, starlet, warp; matches CPU within 1e-4 (RL) / 2e-6 (others); CPU fallback. Rung-0 numbers in research/oracle/gpu.md." Or, if gated out: "#30 evaluated: CPU already within budget; not ported."

## 9. Acceptance
- [ ] Rung 0 numbers recorded, and the go/no-go decision is written for each kernel.
- [ ] For every ported kernel: parity tests pass on the M5 Pro, and run-to-run results are bit-identical.
- [ ] Each ported tool's speedup is ≥ 2× its CPU time on 16 MP RGB (otherwise revert that kernel).
- [ ] `cargo test --release --no-default-features` passes. The Windows check is warning-free with and without the feature.
- [ ] With the GPU switch off, all existing oracle tests give identical numbers.
- [ ] Click-through: Rosette, Sharpen stars with the GPU on and off. Visually identical, and the log shows the device and timings.

## 10. Risks and open questions
- **Low value versus effort.** UI responsiveness comes from P25 workers. The GPU only shortens waits. Consider dropping P24 if rung 0 shows the CPU under 2 s for everything at 16 MP.
- `wgpu` version is coupled to eframe. An eframe bump forces a shader and API check.
- Integrated or old GPUs may have limits below 64 MB per binding. The fallback covers this.
- Windows CI machines usually have no GPU, so tests skip. Parity is only proven on developer hardware (the M5 Pro). Ask the user if a Windows GPU box is available.
- **User decision:** keep P24 in the plan, or make it conditional on rung 0 (recommended).
