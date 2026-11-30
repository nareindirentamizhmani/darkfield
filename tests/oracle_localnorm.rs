//! Black-box quality comparison: DarkField local normalisation vs PixInsight 1.9.6 LocalNormalization on frames
//! with different gradients and transparencies. Not pixel parity: PixInsight's background estimator is
//! unpublished. Asserts DarkField's residual background is no worse than 1.5× PixInsight's and star fluxes match.
//! Ignored by default: `cargo test --release -- --ignored oracle`.
use darkfield::{grade, io, localnorm, median, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

fn frame(w: usize, h: usize, seed: u32, grad: impl Fn(f32, f32) -> f32, flux: f32) -> Image {
    let mut s = seed;
    let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 };
    let mut img = Image::new(w, h, 1);
    for y in 0..h { for x in 0..w {
        let g = (-2.0 * u().max(1e-12).ln()).sqrt() * (std::f32::consts::TAU * u()).cos();
        img.data[y * w + x] = grad(x as f32 / w as f32, y as f32 / h as f32) + 0.002 * g;
    }}
    let mut s2 = 7u32;
    let mut v = move || { s2 = s2.wrapping_mul(1664525).wrapping_add(1013904223); (s2 >> 8) as f32 / (1 << 24) as f32 };
    for _ in 0..250 {
        let (x0, y0, a) = (10.0 + v() * (w - 20) as f32, 10.0 + v() * (h - 20) as f32, 0.03 + 0.4 * v().powi(2));
        for y in (y0 as usize - 7)..(y0 as usize + 8) { for x in (x0 as usize - 7)..(x0 as usize + 8) {
            img.data[y * w + x] += flux * a * (-((x as f32 - x0).powi(2) + (y as f32 - y0).powi(2)) / (2.0 * 1.6 * 1.6)).exp();
        }}
    }
    img
}

#[test]
#[ignore]
fn oracle_localnorm_quality() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-ln-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let (w, h) = (512, 384);
    let r = frame(w, h, 1, |u, _| 0.08 + 0.01 * u, 1.0);
    let targets = [("t1", frame(w, h, 2, |u, v| 0.12 + 0.05 * v - 0.02 * u + 0.03 * u * v, 0.7)),
                   ("t2", frame(w, h, 3, |u, v| 0.06 + 0.04 * (u - 0.5).powi(2) + 0.02 * v, 1.2))];
    io::write_xisf(&r, &dir.join("ref.xisf")).unwrap();
    for (n, t) in &targets { io::write_xisf(t, &dir.join(format!("{n}.xisf"))).unwrap(); }
    let js = r#"
var D = jsArguments[0]; var log = "";
try {
  var P = new LocalNormalization;
  P.referencePathOrViewId = D + "/ref.xisf"; P.referenceIsView = false; P.scale = 128;
  P.targetItems = [[true, D + "/t1.xisf"], [true, D + "/t2.xisf"]];
  P.generateNormalizedImages = 3; P.outputDirectory = D + "/out"; P.overwriteExistingFiles = true;
  P.executeGlobal(); log += "ok\n";
} catch (e) { log += "TOP " + e + "\n"; }
File.writeTextFile(D + "/runlog.txt", log);
"#;
    std::fs::write(dir.join("run.js"), js).unwrap();
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run");
    assert!(log.starts_with("ok"), "{log}");

    let r = io::load(&dir.join("ref.xisf")).unwrap();
    let rd = &r.data;
    let patches: Vec<(usize, usize)> = (0..h / 16).flat_map(|by| (0..w / 16).map(move |bx| (bx * 16, by * 16))).filter(|&(x0, y0)| {
        let v: Vec<f32> = (y0..y0 + 16).flat_map(|y| (x0..x0 + 16).map(move |x| rd[y * w + x])).collect();
        v.iter().cloned().fold(f32::MIN, f32::max) - median(&v) < 0.01
    }).collect();
    let pm = |im: &Image, (x0, y0): (usize, usize)| { let d = &im.data; median(&(y0..y0 + 16).flat_map(|y| (x0..x0 + 16).map(move |x| d[y * w + x])).collect::<Vec<_>>()) };
    let rms = |im: &Image| (patches.iter().map(|&p| (pm(im, p) - pm(&r, p)).powi(2)).sum::<f32>() / patches.len() as f32).sqrt();
    for (n, _) in &targets {
        let t = io::load(&dir.join(format!("{n}.xisf"))).unwrap();
        let pi = io::load(&dir.join(format!("out/{n}_n.xisf"))).unwrap();
        let (ours, k) = localnorm::normalize(&t, &r, &localnorm::Params { scale: 128, ..Default::default() }).unwrap();
        let flux = grade::flux_scale(&ours, &r, |x, y| (x, y)).unwrap();
        eprintln!("{n}: residual rms before {:.5}, PixInsight {:.5}, DarkField {:.5}; DarkField 1/k {:.4}, flux ratio after {flux:.4}", rms(&t), rms(&pi), rms(&ours), 1.0 / k);
        assert!(rms(&ours) <= 1.5 * rms(&pi), "{n}: residual worse than PixInsight");
        assert!((flux - 1.0).abs() < 0.01, "{n}: flux ratio {flux}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
