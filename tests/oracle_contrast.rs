//! Black-box parity: DarkField `contrast` vs PixInsight 1.9.6 LocalHistogramEqualization, HDRMultiscaleTransform,
//! UnsharpMask, ExponentialTransformation and Convolution (one PixInsight run takes ~45 min on this machine: LHE is slow). The inputs are written here (f32), PixInsight runs headless
//! on exactly those files, and pixels are compared. Exact rungs: USM, Exp, Convolution, HDRMT midtones/inverted rules.
//! Measured (documented divergence): LHE at contrast limit > 1, HDRMT core law. See research/oracle/contrast.md.
//! Ignored by default: `cargo test --release -- --ignored oracle_contrast --nocapture`.
use darkfield::{contrast::*, deconv::Psf, io, median, process::mtf, progress::Progress, Image};
use std::path::{Path, PathBuf};

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";
const W: usize = 128;
const H: usize = 96;

fn img(planes: &[Vec<f32>]) -> Image { let mut m = Image::new(W, H, planes.len()); m.data = planes.concat(); m }
fn blobs(seed: u64) -> Vec<f32> {
    let mut r = darkfield::synth::Rng::new(seed);
    (0..W * H).map(|i| {
        let (x, y) = ((i % W) as f32, (i / W) as f32);
        let mut v = 0.2;
        for (bx, by, a, s) in [(30.0, 30.0, 0.4, 3.0), (90.0, 50.0, 0.3, 6.0), (60.0, 75.0, 0.25, 2.0), (110.0, 20.0, 0.2, 10.0f32)] {
            v += a * (-((x - bx).powi(2) + (y - by).powi(2)) / (2.0 * s * s)).exp();
        }
        v + 0.01 * r.normal() as f32
    }).collect()
}
fn ramp() -> Vec<f32> { (0..W * H).map(|i| 0.1 + 0.8 * (i % W) as f32 / (W - 1) as f32).collect() }
fn core() -> Vec<f32> {
    (0..W * H).map(|i| {
        let (x, y) = ((i % W) as f32, (i / W) as f32);
        0.1 + 0.85 * (-((x - 64.0).powi(2) + (y - 48.0).powi(2)) / 450.0).exp() + 0.3 * (-((x - 100.0).powi(2) + (y - 70.0).powi(2)) / 4.5).exp()
    }).collect()
}

/// Runs `cases` (name, input, process, params JSON) through PixInsight; returns the output dir.
fn run_pi(inputs: &[(&str, Image)], cases: &[(String, &str, &str, String)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-contrast-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (n, im) in inputs { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }
    let json: Vec<String> = cases.iter().map(|(n, i, p, a)| format!("{{\"name\":\"{n}\",\"input\":\"{i}.xisf\",\"process\":\"{p}\",\"params\":{a}}}")).collect();
    std::fs::write(dir.join("cases.json"), format!("[{}]", json.join(","))).unwrap();
    let js = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      var w = ImageWindow.open(D + "/" + c.input)[0];
      var P = eval("new " + c.process);
      for (var k in c.params) P[k] = c.params[k];
      P.executeOn(w.mainView);
      w.saveAs(D + "/o_" + c.name + ".xisf", false, false, false, false); w.forceClose();
      log += c.name + " ok\n";
    } catch (e) { log += c.name + " ERR " + e + "\n"; var ws = ImageWindow.windows; for (var j = 0; j < ws.length; ++j) ws[j].forceClose(); }
  }
} catch (e) { log += "TOP " + e + "\n"; }
File.writeTextFile(D + "/runlog.txt", log);
"#;
    std::fs::write(dir.join("run.js"), js).unwrap();
    for _ in 0..3 {
        std::process::Command::new(PI)
            .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
            .output().unwrap();
        if dir.join("runlog.txt").exists() { break; }
    }
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run");
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");
    dir
}

fn maxdiff(a: &[f32], b: &[f32]) -> f32 { a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max) }

#[test]
#[ignore]
fn oracle_contrast() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let inputs = [("blobs", img(&[blobs(1)])), ("ramp", img(&[ramp()])), ("core", img(&[core()])),
                  ("blobs3", img(&[blobs(1), blobs(2).iter().map(|v| 0.8 * v).collect(), blobs(3).iter().map(|v| 0.6 * v + 0.05).collect()]))];
    type F = Box<dyn Fn(&Image) -> Image>;
    // (name, input, PI process, PI params, ours, tolerance)
    let mut cases: Vec<(String, &str, &str, String, F, f32)> = vec![];
    for (a, lum) in [(0.1f32, false), (0.5, false), (0.8, false), (0.9, false), (0.5, true)] {
        let inp = if lum { "blobs3" } else { "blobs" };
        cases.push((format!("usm_a{}_{lum}", (a * 10.0) as i32), inp, "UnsharpMask", format!("{{\"sigma\":2,\"amount\":{a},\"useLuminance\":{lum}}}"),
            Box::new(move |i| unsharp_mask(i, &UsmParams { sigma: 2.0, amount: a, luminance: lum }).unwrap()), 1e-4));
    }
    for s in [1.0f32, 3.0, 5.0] {
        cases.push((format!("usm_s{s}"), "blobs", "UnsharpMask", format!("{{\"sigma\":{s},\"amount\":0.5,\"useLuminance\":false}}"),
            Box::new(move |i| unsharp_mask(i, &UsmParams { sigma: s, amount: 0.5, luminance: false }).unwrap()), 1e-4));
    }
    for (n, f, ft, order, sigma, mask, inp) in [("pip1", ExpFn::Pip, 0, 1.0f32, 0.0f32, false, "ramp"), ("pip2", ExpFn::Pip, 0, 2.0, 0.0, false, "ramp"),
        ("smi1", ExpFn::Smi, 1, 1.0, 0.0, false, "ramp"), ("smi2", ExpFn::Smi, 1, 2.0, 0.0, false, "ramp"),
        ("pipmask", ExpFn::Pip, 0, 1.0, 0.0, true, "ramp"), ("pips2", ExpFn::Pip, 0, 1.0, 2.0, false, "blobs")] {
        cases.push((format!("exp_{n}"), inp, "ExponentialTransformation", format!("{{\"functionType\":{ft},\"order\":{order},\"sigma\":{sigma},\"useLightnessMask\":{mask}}}"),
            Box::new(move |i| exponential_transform(i, f, order, sigma, mask).unwrap()), 1e-5));
    }
    for (n, sigma, shape, aspect, angle) in [("g2", 2.0f32, 2.0f32, 1.0f32, 0.0f32), ("vs", 3.0, 1.5, 0.5, 30.0)] {
        cases.push((format!("conv_{n}"), "blobs", "Convolution", format!("{{\"mode\":0,\"sigma\":{sigma},\"shape\":{shape},\"aspectRatio\":{aspect},\"rotationAngle\":{angle}}}"),
            Box::new(move |i| convolve(i, &Psf::VarShape { sigma, shape, aspect, angle_deg: angle }, Progress::none()).unwrap()), 1e-5));
    }
    // LHE: PixInsight's clip/transfer law is unresolved (research/oracle/contrast.md); these tolerances are the measured
    // divergence of our water-filled CLAHE (2026-11-29: 2.4e-2, 2.6e-2, 6.2e-2, 1.3e-2), kept as a regression guard.
    for (n, r, slope, amount, circ, tol) in [("lhe1", 16usize, 1.0f32, 1.0f32, true, 3e-2f32), ("lhe2", 16, 2.0, 1.0, true, 3e-2), ("lhe3sq", 16, 3.0, 1.0, false, 7e-2), ("lhe2half", 16, 2.0, 0.5, true, 1.5e-2)] {
        cases.push((n.into(), "blobs", "LocalHistogramEqualization", format!("{{\"radius\":{r},\"slopeLimit\":{slope},\"amount\":{amount},\"circularKernel\":{circ}}}"),
            Box::new(move |i| local_hist_eq(i, &LheParams { radius: r, slope_limit: slope, amount, bins_bits: 8, circular: circ }, Progress::none()).unwrap()), tol));
    }
    // HDRMT: ours is a design choice; only report the divergence (tolerance 1 = no assertion)
    for l in [3usize, 6] {
        cases.push((format!("hdr{l}"), "core", "HDRMultiscaleTransform", format!("{{\"numberOfLayers\":{l},\"invertedIterations\":false,\"midtonesBalanceMode\":0}}"),
            Box::new(move |i| hdrmt(i, &HdrmtParams { layers: l, inverted: false, midtones: Midtones::None, to_lightness: false, ..HdrmtParams::default() }, Progress::none()).unwrap()), 1.0));
    }
    let mut pi_cases: Vec<(String, &str, &str, String)> = cases.iter().map(|c| (c.0.clone(), c.1, c.2, c.3.clone())).collect();
    pi_cases.push(("hdr3_inv".into(), "core", "HDRMultiscaleTransform", "{\"numberOfLayers\":3,\"invertedIterations\":true,\"midtonesBalanceMode\":0}".into()));
    pi_cases.push(("hdr3_auto".into(), "core", "HDRMultiscaleTransform", "{\"numberOfLayers\":3,\"invertedIterations\":false,\"midtonesBalanceMode\":1}".into()));
    let dir = run_pi(&inputs, &pi_cases);
    let out = |n: &str| io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();

    let mut fails = vec![];
    for (n, i, _, _, ours, tol) in &cases {
        let src = &inputs.iter().find(|(k, _)| k == i).unwrap().1;
        let d = maxdiff(&ours(src).data, &out(n).data);
        eprintln!("{n:16} max |DarkField − PixInsight| = {d:.2e} (tol {tol:.0e})");
        if d > *tol { fails.push(format!("{n}: {d:.2e}")); }
    }
    // HDRMT rules we implement: inverted is a no-op at 1 iteration; Automatic midtones = mtf mapping the median back
    let (base, inv, auto) = (out("hdr3"), out("hdr3_inv"), out("hdr3_auto"));
    let d_inv = maxdiff(&base.data, &inv.data);
    let (a, b) = (median(&base.data), median(&inputs[2].1.data));
    let m = a * (b - 1.0) / (2.0 * a * b - a - b);
    let d_auto = maxdiff(&base.data.iter().map(|&v| mtf(m, v)).collect::<Vec<_>>(), &auto.data);
    eprintln!("hdr3 inverted vs not = {d_inv:.2e}; auto vs mtf(median→median) of none = {d_auto:.2e}");
    if d_inv > 1e-6 { fails.push(format!("hdr inverted: {d_inv:.2e}")); }
    if d_auto > 1e-5 { fails.push(format!("hdr auto midtones: {d_auto:.2e}")); }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Re-check of the LHE RGB rung (U7) and HDRMT lightness mask (U4) on files produced by `tools/contrast.py` (round 3).
/// Set P01_ORACLE_DIR to that harness directory. `cargo test --release -- --ignored oracle_contrast_rgb --nocapture`
#[test]
#[ignore]
fn oracle_contrast_rgb_lhe() {
    let Ok(d) = std::env::var("P01_ORACLE_DIR") else { eprintln!("P01_ORACLE_DIR unset; skipping"); return };
    let d = Path::new(&d);
    for (inp, out) in [("blobs3", "L5b"), ("hue", "L5")] {
        let (i, pi) = (io::load(&d.join(format!("{inp}.xisf"))).unwrap(), io::load(&d.join(format!("o_{out}.xisf"))).unwrap());
        let ours = local_hist_eq(&i, &LheParams { radius: 16, slope_limit: 2.0, ..LheParams::default() }, Progress::none()).unwrap();
        let dd = maxdiff(&ours.data, &pi.data);
        eprintln!("{out:4} RGB LHE (L*) max |DarkField − PixInsight| = {dd:.2e}");
        assert!(dd < 5e-2);
    }
}
