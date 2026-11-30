//! Black-box parity: DarkField starlet noise reduction vs PixInsight 1.9.6 MultiscaleLinearTransform (starlet,
//! linear-interpolation kernel). Each case runs PixInsight headless on a synthetic image and compares pixels.
//! Exact (≤ 1e-5) for decomposition, bias, NR on noise-dominated layers 1–4, iterations, amount, linear mask,
//! mask+bias+NR, RGB and out-of-range input. The noise σ of structure-rich layers differs (measured, looser tolerance).
//! Ignored by default: `cargo test --release -- --ignored oracle_denoise --nocapture`.
use darkfield::{denoise::{self, Layer, LinearMask, Params}, io, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

fn synth(w: usize, h: usize, sigma: f32, seed: u32) -> Vec<f32> {
    let mut s = seed;
    let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 };
    let blobs = [(30.0, 30.0, 0.4, 2.0), (90.0, 50.0, 0.3, 4.0), (60.0, 75.0, 0.25, 1.2), (110.0, 20.0, 0.2, 8.0)];
    (0..w * h).map(|i| {
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let mut v = 0.15 + 0.1 * x / w as f32 + 0.05 * y / h as f32;
        for (bx, by, a, s) in blobs { v += a * (-((x - bx).powi(2) + (y - by).powi(2)) / (2.0 * s * s)).exp(); }
        v + sigma * (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos()
    }).collect()
}

fn img(w: usize, h: usize, planes: &[Vec<f32>]) -> Image {
    let mut m = Image::new(w, h, planes.len());
    m.data = planes.concat();
    m
}

/// PJSR layers table: [enabled, (detail layers | residual)…], fields [enabled, enabled2, bias, nr, threshold, amount, iterations].
fn pjsr(p: &Params) -> String {
    let mut rows: Vec<String> = p.layers.iter().map(|l| format!("[{},true,{},{},{},{},{}]", l.enabled, l.bias, l.nr, l.threshold, l.amount, l.iterations)).collect();
    rows.push(format!("[{},true,0,false,3,1,1]", p.residual));
    let mut s = format!("{{\"layers\":[{}]", rows.join(","));
    if let Some(m) = p.linear_mask {
        s += &format!(",\"linearMask\":true,\"linearMaskAmpFactor\":{},\"linearMaskSmoothness\":{},\"linearMaskInverted\":{}", m.amplification, m.smoothness, m.inverted);
    }
    s + "}"
}

#[test]
#[ignore]
fn oracle_denoise_parity() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-mlt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h) = (128, 96);
    let base = synth(w, h, 0.01, 1);
    let noise: Vec<f32> = synth(w, h, 0.02, 5).iter().zip(synth(w, h, 0.0, 5)).map(|(a, b)| 0.5 + a - b).collect();
    let inputs = [
        ("in", img(w, h, &[base.clone()])),
        ("noise", img(w, h, &[noise])),
        ("rgb", img(w, h, &[synth(w, h, 0.01, 2), synth(w, h, 0.01, 3).iter().map(|v| 0.8 * v).collect(), synth(w, h, 0.01, 4).iter().map(|v| 0.6 * v + 0.05).collect()])),
        ("oor", img(w, h, &[base.iter().map(|v| 2.0 * v - 0.3).collect()])),
    ];
    for (n, im) in &inputs { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }

    let nr = |j: usize, t: f32, a: f32, it: usize| { let mut p = Params::default(); p.layers[j] = Layer { nr: true, threshold: t, amount: a, iterations: it, ..Layer::default() }; p };
    let mut cases: Vec<(&str, &str, Params, f32)> = vec![];
    let mut p = Params::default(); p.layers[0].enabled = false; p.layers[1].enabled = false; cases.push(("off01", "in", p, 1e-5));
    let mut p = Params::default(); p.residual = false; cases.push(("offres", "in", p, 1e-5));
    let mut p = Params::default(); p.layers[0].bias = 0.1; p.layers[2].bias = -0.05; cases.push(("bias", "in", p, 1e-5));
    for t in [0.5, 1.0, 3.0] { cases.push((["nr05", "nr1", "nr3"][(t as usize).min(2)], "noise", nr(0, t, 1.0, 1), 1e-5)); }
    cases.push(("nr_in0", "in", nr(0, 2.0, 1.0, 1), 1e-5));
    cases.push(("nr_a05", "noise", nr(0, 1.0, 0.5, 1), 1e-5));
    cases.push(("nr_i2", "noise", nr(0, 1.0, 1.0, 2), 1e-5));
    cases.push(("nr_l1", "noise", nr(1, 1.0, 1.0, 1), 1e-5));
    cases.push(("nr_in1", "in", nr(1, 1.0, 1.0, 1), 1e-4)); // structure-rich layer: σ differs ~2e-3 relative
    let mut p = nr(0, 1.0, 1.0, 1); p.layers[0].bias = 0.1; cases.push(("bias_nr", "in", p, 1e-5));
    for (n, s, inv) in [("lm_s0", 0.0, true), ("lm_s1", 1.0, true), ("lm_s25_noinv", 2.5, false)] {
        let mut p = nr(0, 1.0, 1.0, 1); p.linear_mask = Some(LinearMask { amplification: 2.0, smoothness: s, inverted: inv }); cases.push((n, "in", p, 1e-5));
    }
    cases.push(("rgb", "rgb", nr(0, 1.0, 1.0, 1), 1e-5));
    cases.push(("oor", "oor", nr(0, 1.0, 1.0, 1), 1e-5));
    cases.push(("preset", "in", Params::preset(0.5), 2e-3));
    for j in [2, 3] {
        cases.push((["nr_l2_noise", "nr_l3_noise"][j - 2], "noise", nr(j, 1.0, 1.0, 1), 1e-5));
        cases.push((["nr_l2_in", "nr_l3_in"][j - 2], "in", nr(j, 1.0, 1.0, 1), 2e-3)); // structure-rich: measured, see SPEC
    }
    let mut p = nr(0, 1.0, 1.0, 1); p.layers[0].bias = 0.1; p.linear_mask = Some(LinearMask { amplification: 2.0, smoothness: 1.0, inverted: true });
    cases.push(("lm_bias_nr", "in", p, 1e-5)); // thresholds on structure-rich layers 2–4: σ divergence

    let json: Vec<String> = cases.iter().map(|(n, i, p, _)| format!("{{\"name\":\"{n}\",\"input\":\"{i}.xisf\",\"params\":{}}}", pjsr(p))).collect();
    std::fs::write(dir.join("cases.json"), format!("[{}]", json.join(","))).unwrap();
    // oor: PixInsight clips on file load, so the out-of-range image is created in memory with PixelMath (no truncate)
    let js = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      var w = ImageWindow.open(D + "/" + (c.input == "oor.xisf" ? "in.xisf" : c.input))[0];
      if (c.input == "oor.xisf") { var PM = new PixelMath; PM.expression = "$T*2-0.3"; PM.truncate = false; PM.rescale = false; PM.executeOn(w.mainView); }
      var P = new MultiscaleLinearTransform;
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
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run");
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");

    let mut fails = vec![];
    for (n, i, p, tol) in &cases {
        let src = &inputs.iter().find(|(k, _)| k == i).unwrap().1;
        let pi = io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();
        let ours = denoise::apply(src, p).unwrap();
        let d = ours.data.iter().zip(&pi.data).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("{n:14} max |DarkField − PixInsight| = {d:.2e} (tol {tol:.0e})");
        if d > *tol { fails.push(format!("{n}: {d:.2e}")); }
    }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
