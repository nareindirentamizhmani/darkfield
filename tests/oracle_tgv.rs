//! MultiscaleTGVDenoise: quality comparison against PixInsight 1.9.6 (not parity; research/oracle/tgv.md).
//! T1/T2: noise-reduction ratios σ_in/σ_out on 256² flat fields (white σ = 0.01, and 2×2-box-correlated noise)
//! measured from PixInsight outputs as a black box (P07a round 5). The PixInsight ratios are constants here; the
//! inputs are regenerated when `TGV_ORACLE_DIR` (holding flat.xisf / box.xisf from that round) is unset.
//! `cargo test --release --test oracle_tgv -- --ignored --nocapture`
use darkfield::{io, progress::Progress, tgv::{self, TgvParams}, Image};
use std::path::Path;

fn lcg(seed: u32) -> impl FnMut() -> f32 {
    let mut s = seed;
    move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 }
}

fn inputs() -> (Image, Image) {
    if let Ok(d) = std::env::var("TGV_ORACLE_DIR") {
        let d = Path::new(&d);
        return (io::load(&d.join("flat.xisf")).unwrap(), io::load(&d.join("box.xisf")).unwrap());
    }
    let (w, h) = (256, 256);
    let mut u = lcg(21);
    let mut g = move || (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos();
    let mut flat = Image::new(w, h, 1);
    flat.data = (0..w * h).map(|_| 0.2 + 0.01 * g()).collect();
    let n2: Vec<f32> = (0..w * h).map(|_| 0.01 * g()).collect();
    let mut bx = Image::new(w, h, 1);
    bx.data = (0..w * h).map(|i| { let (x, y) = (i % w, i / w); let (x1, y1) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
        0.2 + (n2[y * w + x] + n2[y * w + x1] + n2[y1 * w + x] + n2[y1 * w + x1]) / 2.0 }).collect();
    (flat, bx)
}

/// σ of 8×8 block means over 16..232 (the mottle band).
fn binned_sd(img: &Image) -> f32 {
    let w = img.width;
    let v: Vec<f32> = (0..27).flat_map(|by| (0..27).map(move |bx| (bx, by))).map(|(bx, by)| {
        (0..64).map(|k| img.data[(16 + by * 8 + k / 8) * w + 16 + bx * 8 + k % 8]).sum::<f32>() / 64.0
    }).collect();
    let m = v.iter().sum::<f32>() / v.len() as f32;
    (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
}

fn sd_crop(img: &Image) -> f32 {
    let w = img.width;
    let v: Vec<f32> = (16..240).flat_map(|y| (16..240).map(move |x| (x, y))).map(|(x, y)| img.data[y * w + x]).collect();
    let m = v.iter().sum::<f32>() / v.len() as f32;
    (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
}

#[test]
#[ignore]
fn oracle_tgv_ratios() {
    let (flat, bx) = inputs();
    let d = TgvParams::default();
    // (name, input, params, PixInsight pixel-σ ratio, PixInsight 8×8-binned σ out )
    let cases: Vec<(&str, &Image, TgvParams, f32, f32)> = vec![
        ("flat 1 scale (T1 calibration)", &flat, TgvParams { scales: 1, ..d }, 5.76, 0.000974),
        ("flat default (2 scales)", &flat, d, 8.03, 0.000594),
        ("flat strength 0", &flat, TgvParams { strength: 0.0, ..d }, 1.89, 0.001088),
        ("flat strength 1", &flat, TgvParams { strength: 1.0, ..d }, 16.35, 0.000552),
        ("flat 1 scale general", &flat, TgvParams { scales: 1, deep_sky: false, ..d }, 5.31, 0.000978),
        ("flat smoothness 0, 1 scale", &flat, TgvParams { scales: 1, smoothness: 0.0, ..d }, 3.89, 0.001125),
        ("flat amount 0.5", &flat, TgvParams { amount: 0.5, ..d }, 1.86, 0.000874),
        ("box 1 scale (T2)", &bx, TgvParams { scales: 1, ..d }, 2.81, 0.001881),
        ("box default", &bx, d, 4.03, 0.001161),
    ];
    let mut fails = vec![];
    for (n, im, p, pi, pib) in cases {
        let t = std::time::Instant::now();
        let o = tgv::apply(im, &p, Progress::none()).unwrap();
        let r = sd_crop(im) / sd_crop(&o);
        let rel = r / pi - 1.0;
        let b = binned_sd(&o);
        eprintln!("{n:30} ours {r:6.2}  PixInsight {pi:6.2}  {:+5.1} % | binned σ in {:.6} ours {b:.6} PixInsight {pib:.6} ({:+.0} %)  ({:?})",
            100.0 * rel, binned_sd(im), 100.0 * (b / pib - 1.0), t.elapsed());
        if n.contains("T1") && rel.abs() > 0.10 { fails.push(n); }
    }
    let nm = tgv::noise_model(&bx, true).unwrap();
    let nf = tgv::noise_model(&flat, true).unwrap();
    eprintln!("noise model: flat σ {:.5} corr {:.2}; box σ {:.5} corr {:.2}", nf.sigma[0], nf.correlation[0], nm.sigma[0], nm.correlation[0]);
    assert!(fails.is_empty(), "{fails:?}");
}

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

/// 512² synthetic nebula: smooth gradient, faint filaments (3σ), 200 stars (amplitudes 3σ…200σ, FWHM 2.8 px),
/// white noise σ = 0.004. Returns (image, star list (x, y, amplitude), filament mask).
fn nebula(seed: u32) -> (Image, Vec<(f32, f32, f32)>, Vec<bool>) {
    let (w, h, s) = (512usize, 512usize, 0.004f32);
    let mut u = lcg(seed);
    let stars: Vec<(f32, f32, f32)> = (0..200).map(|k| (8.0 + 496.0 * u(), 8.0 + 496.0 * u(), s * 3.0 * (200.0f32 / 3.0).powf(k as f32 / 199.0))).collect();
    let mut g = lcg(seed + 1);
    let mut gauss = move || (-2.0 * g().ln()).sqrt() * (std::f32::consts::TAU * g()).cos();
    let mut fil = vec![false; w * h];
    let mut im = Image::new(w, h, 1);
    im.data = (0..w * h).map(|i| {
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let d = ((x - 0.6 * y - 120.0).abs()).min((0.4 * x + y - 380.0).abs()); // two straight filaments, 3 px wide
        let f = 3.0 * s * (-(d * d) / (2.0 * 1.5 * 1.5)).exp();
        if d < 1.5 { fil[i] = true; }
        0.05 + 0.02 * x / w as f32 + 0.01 * y / h as f32 + f
    }).collect();
    for &(sx, sy, a) in &stars {
        let (x0, x1, y0, y1) = ((sx - 8.0) as usize, (sx + 8.0) as usize, (sy - 8.0) as usize, (sy + 8.0) as usize);
        for y in y0..=y1.min(h - 1) { for x in x0..=x1.min(w - 1) {
            im.data[y * w + x] += a * (-((x as f32 - sx).powi(2) + (y as f32 - sy).powi(2)) / (2.0 * 1.2 * 1.2)).exp();
        }}
    }
    im.data.iter_mut().for_each(|v| *v += s * gauss());
    (im, stars, fil)
}

/// (background σ (star- and filament-free pixels), filament contrast over local background, faint-star peak retention
/// (median, 30 faintest stars, at their true positions), dark specks below −2σ of the local level on sky)
fn metrics(out: &Image, stars: &[(f32, f32, f32)], fil: &[bool]) -> (f32, f32, f32, usize) {
    let (w, n) = (out.width, out.width * out.height);
    let near_star = |i: usize| stars.iter().any(|&(x, y, _)| ((i % w) as f32 - x).abs() < 8.0 && ((i / w) as f32 - y).abs() < 8.0);
    let sky: Vec<usize> = (0..n).filter(|&i| !fil[i] && !near_star(i)).collect();
    // residual vs the known smooth background model
    let bg = |i: usize| 0.05 + 0.02 * (i % w) as f32 / w as f32 + 0.01 * (i / w) as f32 / out.height as f32;
    let r: Vec<f32> = sky.iter().map(|&i| out.data[i] - bg(i)).collect();
    let m = r.iter().sum::<f32>() / r.len() as f32;
    let sd = (r.iter().map(|x| (x - m).powi(2)).sum::<f32>() / r.len() as f32).sqrt();
    let fc: Vec<f32> = (0..n).filter(|&i| fil[i] && !near_star(i)).map(|i| out.data[i] - bg(i)).collect();
    let fcon = fc.iter().sum::<f32>() / fc.len() as f32;
    let mut ret: Vec<f32> = stars.iter().take(30).map(|&(x, y, a)| { let i = y.round() as usize * w + x.round() as usize; (out.data[i] - bg(i)) / a }).collect();
    ret.sort_by(f32::total_cmp);
    let specks = sky.iter().filter(|&&i| out.data[i] - bg(i) < -2.0 * 0.004).count();
    (sd, fcon, ret[ret.len() / 2], specks)
}

/// T3–T6 live: runs PixInsight headless once on synthetic inputs and compares quality metrics.
/// `cargo test --release --test oracle_tgv -- --ignored oracle_tgv_live --nocapture`
#[test]
#[ignore]
fn oracle_tgv_live() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-tgv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (neb, stars, fil) = nebula(31);
    let mut u = lcg(41);
    let mut g = move || (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos();
    let mut rgb = Image::new(256, 256, 3);
    rgb.data = (0..3 * 256 * 256).map(|j| [0.2f32, 0.18, 0.15][j / 65536] + 0.01 * g()).collect();
    io::write_xisf(&neb, &dir.join("neb.xisf")).unwrap();
    io::write_xisf(&rgb, &dir.join("rgb.xisf")).unwrap();
    let d = TgvParams::default();
    let sig = tgv::Significance::default();
    let cases: Vec<(&str, &str, String, TgvParams)> = vec![
        ("neb_def", "neb", "{}".into(), d),
        ("neb_sc4", "neb", "{\"scales\":4}".into(), TgvParams { scales: 4, ..d }),
        ("neb_nopit_s03", "neb", "{\"pitFill\":false,\"strength\":0.3,\"scales\":1}".into(), TgvParams { pit_fill: false, strength: 0.3, scales: 1, ..d }),
        ("neb_pit_s03", "neb", "{\"strength\":0.3,\"scales\":1}".into(), TgvParams { strength: 0.3, scales: 1, ..d }),
        ("neb_s07", "neb", "{\"strength\":0.7}".into(), TgvParams { strength: 0.7, ..d }),
        ("neb_mask", "neb", "{\"mask\":true,\"maskPreview\":true}".into(), TgvParams { support: Some(sig), ..d }),
        ("rgb_c0", "rgb", "{\"chrominance\":0,\"scales\":1}".into(), TgvParams { chrominance: 0.0, scales: 1, ..d }),
        ("rgb_c05", "rgb", "{\"scales\":1}".into(), TgvParams { scales: 1, ..d }),
    ];
    let json: Vec<String> = cases.iter().map(|(n, i, p, _)| format!("{{\"name\":\"{n}\",\"input\":\"{i}.xisf\",\"params\":{p}}}")).collect();
    std::fs::write(dir.join("cases.json"), format!("[{}]", json.join(","))).unwrap();
    let js = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      var w = ImageWindow.open(D + "/" + c.input)[0];
      var P = new MultiscaleTGVDenoise;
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
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run the script (headless unavailable)");
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");
    let m0 = metrics(&neb, &stars, &fil);
    eprintln!("input: bg σ {:.5}, filament {:.5}, faint-star peak ratio {:.2}, specks {}", m0.0, m0.1, m0.2, m0.3);
    let chroma = |o: &Image| { let n = o.width * o.height; let v: Vec<f32> = (0..n).map(|i| o.data[i] - o.data[n + i]).collect();
        let m = v.iter().sum::<f32>() / n as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / n as f32).sqrt() };
    for (n, i, _, p) in &cases {
        let pi = io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();
        let src = if *i == "neb" { &neb } else { &rgb };
        if n.contains("mask") {
            let ours = tgv::support_mask(src, &sig, &tgv::noise_model(src, true).unwrap()).unwrap();
            let (a, b) = (&ours.data, &pi.data);
            let (ma, mb) = (a.iter().sum::<f32>() / a.len() as f32, b.iter().sum::<f32>() / b.len() as f32);
            let cov: f32 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
            let r = cov / (a.iter().map(|x| (x - ma).powi(2)).sum::<f32>() * b.iter().map(|y| (y - mb).powi(2)).sum::<f32>()).sqrt();
            eprintln!("T5 {n}: correlation of masks {r:.3} (target ≥ 0.9); mean ours {ma:.3} PixInsight {mb:.3}");
            continue;
        }
        let ours = tgv::apply(src, p, Progress::none()).unwrap();
        if *i == "rgb" {
            eprintln!("T6 {n}: chroma σ in {:.5} ours {:.5} PixInsight {:.5}; lum-ish σ ours {:.5} PixInsight {:.5}", chroma(src), chroma(&ours), chroma(&pi), sd_crop(&ours), sd_crop(&pi));
            continue;
        }
        let (a, b) = (metrics(&ours, &stars, &fil), metrics(&pi, &stars, &fil));
        eprintln!("T3 {n:14} bg σ ours {:.5} PI {:.5} ({:+.0} %) | filament ours {:.5} PI {:.5} ({:+.0} %) | faint-star peak ours {:.2} PI {:.2} | specks ours {} PI {}",
            a.0, b.0, 100.0 * (a.0 / b.0 - 1.0), a.1, b.1, 100.0 * (a.1 / b.1 - 1.0), a.2, b.2, a.3, b.3);
    }
}

