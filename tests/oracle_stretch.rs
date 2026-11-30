//! Black-box parity: DarkField stretches vs PixInsight 1.9.6 MultiscaleAdaptiveStretch / MaskedStretch /
//! AdaptiveStretch on synthetic flat-noise fields with a noiseless ramp in the last rows. Asserted: MAS mono with
//! DRC 0 and recovery off (M1/M2, oracle-identified clip law) and MaskedStretch N = 100 (S1). The rest is printed
//! (laws are design choices; see research/oracle/stretch.md). LFHH is a script: no oracle.
//! Ignored by default: `cargo test --release -- --ignored oracle_stretch --nocapture`.
use darkfield::{io, stretch::*, synth::Rng, Image};
use darkfield::progress::Progress;
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

fn field(bg: f32, sigma: f32, seed: u64) -> Image {
    let (w, h) = (128, 96);
    let mut r = Rng::new(seed);
    let mut im = Image::new(w, h, 1);
    for y in 0..h { for x in 0..w {
        im.data[y * w + x] = if y >= h - 4 { x as f32 / (w - 1) as f32 } else { (bg + sigma * r.normal() as f32).clamp(0.0, 1.0) };
    } }
    im
}

#[test]
#[ignore]
fn oracle_stretch_parity() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-stretch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inputs = [("f1", field(0.02, 0.002, 1)), ("f2", field(0.04, 0.002, 2)), ("f3", field(0.02, 0.004, 3))];
    for (n, im) in &inputs { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }
    let mas_off = r#""contrastRecovery":false,"saturationEnabled":false,"dynamicRangeCompression":0"#;
    // (name, input, process, PJSR params, ours, tolerance; None = print only)
    type Ours = Box<dyn Fn(&Image) -> Image>;
    let mut cases: Vec<(String, &str, &str, String, Ours, Option<f32>)> = vec![];
    for inp in ["f1", "f2", "f3"] {
        for a in [0.0f32, 0.35, 0.7, 1.0] {
            let p = MasParams { aggressiveness: a, drc: 0.0, contrast_recovery: false, saturation: None, ..MasParams::default() };
            cases.push((format!("m_{inp}_a{a}"), inp, "MultiscaleAdaptiveStretch", format!("{{{mas_off},\"aggressiveness\":{a}}}"),
                Box::new(move |im| mas(im, &p, Progress::none()).unwrap()), Some(1e-4)));
        }
    }
    for t in [0.1f32, 0.25] {
        let p = MasParams { target_bg: t, drc: 0.0, contrast_recovery: false, saturation: None, ..MasParams::default() };
        cases.push((format!("m_t{t}"), "f1", "MultiscaleAdaptiveStretch", format!("{{{mas_off},\"targetBackground\":{t}}}"),
            Box::new(move |im| mas(im, &p, Progress::none()).unwrap()), Some(1e-4)));
    }
    for d in [0.4f32, 0.8] {
        let p = MasParams { drc: d, contrast_recovery: false, saturation: None, ..MasParams::default() };
        cases.push((format!("m_d{d}"), "f1", "MultiscaleAdaptiveStretch", format!("{{\"contrastRecovery\":false,\"saturationEnabled\":false,\"dynamicRangeCompression\":{d}}}"),
            Box::new(move |im| mas(im, &p, Progress::none()).unwrap()), None));
    }
    for n in [10usize, 100] {
        let p = MsParams { iterations: n, clip_fraction: 0.0, ..MsParams::default() };
        cases.push((format!("s_n{n}"), "f1", "MaskedStretch", format!("{{\"numberOfIterations\":{n},\"clippingFraction\":0}}"),
            Box::new(move |im| masked_stretch(im, &p, Progress::none()).unwrap()), if n == 100 { Some(1e-3) } else { None }));
    }
    for t in [1e-3f64, 1e-2] {
        let p = AsParams { noise_threshold: t, ..AsParams::default() };
        cases.push((format!("a_t{t}"), "f1", "AdaptiveStretch", format!("{{\"noiseThreshold\":{t}}}"),
            Box::new(move |im| adaptive_stretch(im, &p, Progress::none()).unwrap().0), None));
    }
    let json: Vec<String> = cases.iter().map(|(n, i, pr, p, _, _)| format!("{{\"name\":\"{n}\",\"input\":\"{i}.xisf\",\"proc\":\"{pr}\",\"params\":{p}}}")).collect();
    std::fs::write(dir.join("cases.json"), format!("[{}]", json.join(","))).unwrap();
    let js = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      var w = ImageWindow.open(D + "/" + c.input)[0];
      var P = eval("new " + c.proc);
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
    for (n, i, _, _, ours, tol) in &cases {
        let src = &inputs.iter().find(|(k, _)| k == i).unwrap().1;
        let pi = io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();
        let o = ours(src);
        let d = o.data.iter().zip(&pi.data).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        let ramp = (o.width * (o.height - 1)..o.width * o.height).map(|k| (o.data[k] - pi.data[k]).abs()).fold(0.0f32, f32::max);
        eprintln!("{n:14} max |DarkField − PixInsight| = {d:.2e} (ramp row {ramp:.2e}) tol {}", tol.map_or("print".into(), |t| format!("{t:.0e}")));
        if let Some(t) = tol { if d > *t { fails.push(format!("{n}: {d:.2e}")); } }
    }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
