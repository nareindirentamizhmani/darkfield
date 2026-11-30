//! Black-box parity: DarkField MultiscaleMedianTransform vs PixInsight 1.9.6 (research/oracle/mmt.md).
//! Exact (≤ 1e-6): median decomposition at scales 1–4 (dyadic and linear), median-wavelet layers 1–3, hard-threshold
//! NR in 1.4826·MAD units, amount, bias, range extension, linear mask, RGB. Measured (looser): scale ≥ 5 (PixInsight's
//! large structuring elements are not plain discs; 5–8 diverge by ~1e-2) and LANR (design choice, reported only).
//! Ignored by default: `cargo test --release --test oracle_mmt -- --ignored --nocapture`.
use darkfield::{denoise::{self, LinearMask, MedianTransform, MmtLayer, MmtParams}, io, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

fn lcg(seed: u32) -> impl FnMut() -> f32 {
    let mut s = seed;
    move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 }
}
fn mono(w: usize, h: usize, data: Vec<f32>) -> Image { let mut m = Image::new(w, h, 1); m.data = data; m }

fn pjsr(p: &MmtParams) -> String {
    let mut rows: Vec<String> = p.layers.iter().map(|l| format!("[{},true,{},{},{},{},{}]", l.enabled, l.bias, l.nr, l.threshold, l.amount, l.adaptive)).collect();
    rows.push(format!("[{},true,{},false,1,1,0]", p.residual, p.residual_bias));
    let mut s = format!("{{\"layers\":[{}],\"transform\":{},\"medianWaveletThreshold\":{},\"scaleDelta\":{},\"lowRange\":{},\"highRange\":{}",
        rows.join(","), (p.transform == MedianTransform::MedianWavelet) as u8, p.median_wavelet_threshold, p.scale_delta, p.low_range, p.high_range);
    if let Some(m) = p.linear_mask {
        s += &format!(",\"linearMask\":true,\"linearMaskAmpFactor\":{},\"linearMaskSmoothness\":{},\"linearMaskInverted\":{}", m.amplification, m.smoothness, m.inverted);
    }
    s + "}"
}

#[test]
#[ignore]
fn oracle_mmt_parity() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-mmt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h) = (64, 64);
    let mut u = lcg(7);
    let rnd: Vec<f32> = (0..w * h).map(|_| 0.4 + 0.2 * u()).collect();
    let mut u = lcg(11);
    let mut g = move || (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos();
    let noise: Vec<f32> = (0..w * h).map(|_| 0.5 + 0.02 * g()).collect();
    let stars: Vec<f32> = (0..w * h).map(|i| {
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let mut v = 0.3 + 0.01 * g();
        for (sx, sy, a, s) in [(16.0, 16.0, 0.4, 1.2), (45.0, 20.0, 0.2, 2.0), (30.0, 45.0, 0.1, 1.0), (50.0, 50.0, 0.05, 1.5)] {
            v += a * (-((x - sx).powi(2) + (y - sy).powi(2)) / (2.0 * s * s)).exp();
        }
        v
    }).collect();
    let mut rgb = Image::new(w, h, 3);
    rgb.data = [stars.clone(), noise.iter().map(|v| v - 0.2).collect(), rnd.iter().map(|v| v - 0.3).collect()].concat();
    let inputs = [("rnd", mono(w, h, rnd)), ("noise", mono(w, h, noise)), ("stars", mono(w, h, stars)), ("rgb", rgb)];
    for (n, im) in &inputs { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }

    let off = |j: usize| { let mut p = MmtParams::default(); p.layers[j].enabled = false; p };
    let nr = |j: usize, t: f32, a: f32| { let mut p = MmtParams::default(); p.layers[j] = MmtLayer { nr: true, threshold: t, amount: a, ..MmtLayer::default() }; p };
    // (name, input, params, tolerance; None = report only)
    let mut cases: Vec<(String, &str, MmtParams, Option<f32>)> = vec![];
    for j in 0..4 { cases.push((format!("off{j}"), "rnd", off(j), Some(if j < 3 { 1e-6 } else { 1e-2 }))); }
    for mw in [1.0, 5.0] {
        for j in 0..3 {
            let mut p = off(j); p.transform = MedianTransform::MedianWavelet; p.median_wavelet_threshold = mw;
            cases.push((format!("mw{mw}_off{j}"), "stars", p, Some(if j < 2 { 1e-6 } else { 5e-3 })));
        }
    }
    for sd in [1, 2, 3] {
        for j in 0..2 {
            let mut p = off(j); p.scale_delta = sd;
            cases.push((format!("sd{sd}_off{j}"), "rnd", p, Some(if (j + 1) * sd <= 4 { 1e-6 } else { 1e-2 })));
        }
    }
    for inp in ["noise", "stars"] {
        for t in [0.5, 1.0, 3.0] { cases.push((format!("{inp}_nr{t}"), inp, nr(0, t, 1.0), Some(1e-6))); }
        cases.push((format!("{inp}_nr_a05"), inp, nr(0, 1.0, 0.5), Some(1e-6)));
        cases.push((format!("{inp}_nr_l1"), inp, nr(1, 1.0, 1.0), Some(1e-6)));
        cases.push((format!("{inp}_nr_l2"), inp, nr(2, 1.0, 1.0), Some(1e-6)));
        for b in [0.1, -0.05] { let mut p = MmtParams::default(); p.layers[0].bias = b; cases.push((format!("{inp}_bias{b}"), inp, p, Some(1e-6))); }
        let mut p = nr(0, 1.0, 1.0); p.layers[0].adaptive = 1.0; cases.push((format!("{inp}_lanr1"), inp, p, None));
    }
    let mut p = MmtParams::default(); p.layers[0].bias = 1.0; p.low_range = 0.2; p.high_range = 0.3; cases.push(("range".into(), "stars", p, Some(1e-6)));
    let mut p = MmtParams::default(); p.layers[0].bias = 1.0; cases.push(("bias1_clip".into(), "stars", p, Some(1e-6)));
    let mut p = nr(0, 2.0, 1.0); p.linear_mask = Some(LinearMask { amplification: 2.0, smoothness: 1.0, inverted: true }); cases.push(("mask".into(), "stars", p, Some(1e-6)));
    let mut p = MmtParams::default(); p.residual_bias = -0.05; cases.push(("resbias".into(), "stars", p, Some(5e-3)));
    cases.push(("preset".into(), "stars", MmtParams::preset(0.5), Some(5e-3))); // layer 4 = scale 8: measured
    for j in 0..3 { cases.push((format!("noise_nr_l{j}_mw"), "noise", { let mut p = nr(j, 1.0, 1.0); p.transform = MedianTransform::MedianWavelet; p }, Some(1e-6))); }
    let mut p = off(0); p.scale_delta = 5; cases.push(("sd5_off0".into(), "rnd", p, None)); // scale 5: report
    cases.push(("rgb_nr".into(), "rgb", nr(0, 1.0, 1.0), Some(1e-6)));
    let mut p = MmtParams::default(); p.layers[0].bias = 1.0; p.low_range = 0.2; p.high_range = 0.3; cases.push(("rgb_range".into(), "rgb", p, None));

    let json: Vec<String> = cases.iter().map(|(n, i, p, _)| format!("{{\"name\":\"{n}\",\"input\":\"{i}.xisf\",\"params\":{}}}", pjsr(p))).collect();
    std::fs::write(dir.join("cases.json"), format!("[{}]", json.join(","))).unwrap();
    let js = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      var w = ImageWindow.open(D + "/" + c.input)[0];
      var P = new MultiscaleMedianTransform;
      for (var k in c.params) P[k] = c.params[k];
      P.executeOn(w.mainView);
      w.saveAs(D + "/o_" + c.name + ".xisf", false, false, false, false); w.forceClose();
      log += c.name + " ok\n";
    } catch (e) { log += c.name + " ERR " + e + "\n"; var ws = ImageWindow.windows; for (var j = 0; j < ws.length; ++j) ws[j].forceClose(); }
  }
  var M = new MultiscaleMedianTransform; var probe = [[4,40],[4,60],[4,99],[6,20],[6,50],[6,99]];
  for (var q = 0; q < probe.length; ++q) { var L = []; for (var z = 0; z < 5; ++z) L.push([true,true,0,true,1,1,0]); L[0][probe[q][0]] = probe[q][1];
    try { M.layers = L; log += "range field " + probe[q][0] + "=" + probe[q][1] + " accepted\n"; } catch (e) { log += "range field " + probe[q][0] + "=" + probe[q][1] + " rejected\n"; } }
} catch (e) { log += "TOP " + e + "\n"; }
File.writeTextFile(D + "/runlog.txt", log);
"#;
    std::fs::write(dir.join("run.js"), js).unwrap();
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run the script (headless unavailable)");
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");
    for l in log.lines().filter(|l| l.starts_with("range")) { eprintln!("{l}"); }

    let mut fails = vec![];
    for (n, i, p, tol) in &cases {
        let src = &inputs.iter().find(|(k, _)| k == i).unwrap().1;
        let pi = io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();
        let ours = denoise::apply_mmt(src, p).unwrap();
        let d = ours.data.iter().zip(&pi.data).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("{n:16} max |DarkField − PixInsight| = {d:.2e} ({})", tol.map_or("report only".into(), |t| format!("tol {t:.0e}")));
        if tol.is_some_and(|t| d > t) { fails.push(format!("{n}: {d:.2e}")); }
    }
    assert!(fails.is_empty(), "{fails:?}");
}

