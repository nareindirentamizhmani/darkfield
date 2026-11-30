//! Black-box parity: DarkField integrate vs PixInsight 1.9.6 ImageIntegration, through the documented CLI and PJSR API.
//! Covers only the parts SPEC marks [oracle]. Ignored by default: `cargo test --release -- --ignored oracle`.
use darkfield::integrate::{integrate, Combine, LargeScale, Normalize, OutOfRange, Params, Reject, RejectNorm, ScaleEstimator};
use darkfield::{io, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

const JS: &str = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      var P = new ImageIntegration;
      P.evaluateSNR = false; P.useCache = false; P.generateFITSKeywords = false; P.weightMode = 0; P.rejectionNormalization = 0;
      for (var k in c.params) P[k] = c.params[k];
      P.images = c.files.map(function (f) { return [true, D + "/" + f, "", ""]; });
      P.executeGlobal();
      var ws = ImageWindow.windows;
      for (var j = 0; j < ws.length; ++j) { ws[j].saveAs(D + "/o_" + c.name + "_" + ws[j].mainView.id + ".xisf", false, false, false, false); ws[j].forceClose(); }
      log += c.name + " ok\n";
    } catch (e) { log += c.name + " ERR " + e + "\n"; }
  }
} catch (e) { log += "TOP " + e + "\n"; }
File.writeTextFile(D + "/runlog.txt", log);
"#;

struct Rng(u32);
impl Rng {
    fn u(&mut self) -> f32 { self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223); (self.0 >> 8) as f32 / (1 << 24) as f32 }
    fn g(&mut self) -> f32 { (-2.0 * self.u().max(1e-12).ln()).sqrt() * (std::f32::consts::TAU * self.u()).cos() }
}

fn json_list(f: &[String]) -> String { format!("[{}]", f.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(",")) }

#[test]
#[ignore]
fn oracle_integration_parity() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-ii-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h, n) = (40, 30, 11);
    let mut r = Rng(20261129);
    let mut files = vec![];
    for k in 0..n {
        let mut im = Image::new(w, h, 3);
        let (off, sc) = (0.08 + 0.02 * k as f32, 1.0 + 0.1 * k as f32);
        for c in 0..3 {
            for i in 0..w * h {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let sky = 0.05 * (-((x - 20.0).powi(2) + (y - 15.0).powi(2)) / 50.0).exp() + 0.02 * c as f32;
                im.data[c * w * h + i] = off + sc * (sky + 0.006 * r.g());
            }
            for _ in 0..30 { let i = (r.u() * (w * h) as f32) as usize; im.data[c * w * h + i] = 0.5 + 0.45 * r.u(); }
            for _ in 0..10 { let i = (r.u() * (w * h) as f32) as usize; im.data[c * w * h + i] = 0.01 * r.u(); }
        }
        // pixel 0 ≤ rangeLow-free floor in every frame: all range-rejected → raw mean
        for c in 0..3 { im.data[c * w * h] = 0.004; }
        let f = format!("f{k}.xisf");
        io::write_xisf(&im, &dir.join(&f)).unwrap();
        files.push(f);
    }
    let none = Params { combine: Combine::Mean, normalize: Normalize::None, reject: Reject::None, clip_low: true, clip_high: true, range_low: None, range_high: None, reject_normalized: false, out_of_range: OutOfRange::RescaleMinMax, ..Default::default() };
    // (name, PJSR params, ours, exact) — non-exact cases are printed, not asserted (SPEC "differs from PixInsight 1.9.6")
    let cases: Vec<(&str, &str, Params, bool)> = vec![
        ("mean", r#"{"normalization":0,"rejection":0,"rangeClipLow":false}"#, none.clone(), true),
        ("median_add", r#"{"normalization":1,"rejection":0,"combination":1,"rangeClipLow":false}"#, Params { combine: Combine::Median, normalize: Normalize::Additive, ..none.clone() }, true),
        ("sigma_add", r#"{"normalization":1,"rejection":3,"sigmaLow":3,"sigmaHigh":2.5,"rangeClipLow":false}"#, Params { normalize: Normalize::Additive, reject: Reject::Sigma { low: 3.0, high: 2.5 }, ..none.clone() }, true),
        ("sigma_mul_range", r#"{"normalization":2,"rejection":3,"rangeClipLow":true,"rangeLow":0.005,"rangeClipHigh":true,"rangeHigh":0.9}"#,
            Params { normalize: Normalize::Multiplicative, reject: Reject::Sigma { low: 4.0, high: 3.0 }, range_low: Some(0.005), range_high: Some(0.9), ..none.clone() }, true),
        ("minmax_hi_only", r#"{"normalization":1,"rejection":1,"minMaxLow":2,"minMaxHigh":3,"clipLow":false,"rangeClipLow":false}"#,
            Params { normalize: Normalize::Additive, reject: Reject::MinMax { low: 2, high: 3 }, clip_low: false, ..none.clone() }, true),
        ("pclip", r#"{"normalization":0,"rejection":2,"pcClipLow":0.3,"pcClipHigh":0.15,"rangeClipLow":false}"#, Params { reject: Reject::Percentile { low: 0.3, high: 0.15 }, ..none.clone() }, true),
        // P09
        ("bwmv_add_scale", r#"{"normalization":3,"rejection":0,"rangeClipLow":false}"#, Params { normalize: Normalize::AdditiveScaling, scale_estimator: ScaleEstimator::Bwmv, ..none.clone() }, true),
        ("bwmv_mul_scale", r#"{"normalization":4,"rejection":0,"rangeClipLow":false}"#, Params { normalize: Normalize::MultiplicativeScaling, scale_estimator: ScaleEstimator::Bwmv, ..none.clone() }, true),
        ("min_add", r#"{"normalization":1,"rejection":0,"combination":2,"rangeClipLow":false}"#, Params { combine: Combine::Minimum, normalize: Normalize::Additive, ..none.clone() }, true),
        ("max_add", r#"{"normalization":1,"rejection":0,"combination":3,"rangeClipLow":false}"#, Params { combine: Combine::Maximum, normalize: Normalize::Additive, ..none.clone() }, true),
        ("oor_truncate", r#"{"normalization":1,"rejection":0,"combination":3,"rangeClipLow":false,"truncateOnOutOfRange":true}"#,
            Params { combine: Combine::Maximum, normalize: Normalize::Additive, out_of_range: OutOfRange::Truncate, ..none.clone() }, true),
        ("rejnorm_flux_sigma", r#"{"normalization":2,"rejection":3,"rejectionNormalization":2,"rangeClipLow":false}"#,
            Params { normalize: Normalize::Multiplicative, reject: Reject::Sigma { low: 4.0, high: 3.0 }, reject_norm: RejectNorm::EqualizeFluxes, ..none.clone() }, true),
        ("winsor_cut5", r#"{"normalization":1,"rejection":4,"winsorizationCutoff":5,"rangeClipLow":false}"#,
            Params { normalize: Normalize::Additive, reject: Reject::Winsorized { low: 4.0, high: 3.0 }, winsorization_cutoff: 5.0, ..none.clone() }, false),
        ("winsor_cut3", r#"{"normalization":1,"rejection":4,"winsorizationCutoff":3,"rangeClipLow":false}"#,
            Params { normalize: Normalize::Additive, reject: Reject::Winsorized { low: 4.0, high: 3.0 }, winsorization_cutoff: 3.0, ..none.clone() }, false),
        ("biweight", r#"{"normalization":1,"rejection":0,"combination":4,"rangeClipLow":false}"#, Params { combine: Combine::Biweight, normalize: Normalize::Additive, ..none.clone() }, false),
        ("largescale_hi", r#"{"normalization":1,"rejection":3,"largeScaleClipHigh":true,"largeScaleClipHighProtectedLayers":2,"largeScaleClipHighGrowth":2,"rangeClipLow":false}"#,
            Params { normalize: Normalize::Additive, reject: Reject::Sigma { low: 4.0, high: 3.0 }, large_scale: Some(LargeScale { low: None, high: Some((2, 2)) }), ..none.clone() }, true),
    ];
    let json = format!("[{}]", cases.iter().map(|(name, p, _, _)| format!(r#"{{"name":"{name}","files":{},"params":{p}}}"#, json_list(&files))).collect::<Vec<_>>().join(","));
    std::fs::write(dir.join("cases.json"), json).unwrap();
    std::fs::write(dir.join("run.js"), JS).unwrap();
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run the script");
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");

    let frames: Vec<Image> = files.iter().map(|f| io::load(&dir.join(f)).unwrap()).collect();
    let mut bad = vec![];
    for (name, _, p, exact) in &cases {
        let got = integrate(&frames, None, p).unwrap();
        let want = io::load(&dir.join(format!("o_{name}_integration.xisf"))).unwrap();
        let err = got.image.data.iter().zip(&want.data).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        let mut map_err = 0f32;
        for (mine, id) in [(&got.reject_low, "rejection_low"), (&got.reject_high, "rejection_high")] {
            let path = dir.join(format!("o_{name}_{id}.xisf"));
            let theirs = if path.exists() { io::load(&path).unwrap().data } else { vec![0.0; mine.data.len()] };
            map_err = map_err.max(mine.data.iter().zip(&theirs).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max));
        }
        let worst = got.image.data.iter().zip(&want.data).enumerate().max_by(|a, b| (a.1.0 - a.1.1).abs().total_cmp(&(b.1.0 - b.1.1).abs())).map(|(i, (a, b))| (i, *a, *b)).unwrap();
        let npx = got.image.data.iter().zip(&want.data).filter(|(a, b)| (*a - *b).abs() > 1e-6).count();
        eprintln!("{name}: max |image diff| {err:.2e} at {worst:?} ({npx}/{} px > 1e-6), max |map diff| {map_err:.2e}{}",
            want.data.len(), if *exact { "" } else { "  [differs: reported only]" });
        if *exact && !(err < 1e-6 && map_err < 1e-6) { bad.push(*name); }
    }
    assert!(bad.is_empty(), "not exact: {bad:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
