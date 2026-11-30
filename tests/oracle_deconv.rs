//! Black-box parity: DarkField deconvolution vs PixInsight 1.9.6 Deconvolution (RL, parametric PSF). Mono synthetic
//! star fields with no ≤ 0 pixels (DarkField masks those; PixInsight does not). Exact (≤ 1e-6) for PSF shape /
//! aspect / angle, RL 1–10 iterations, final clamp and 1-iteration wavelet regularisation. Regularised multi-iteration
//! runs drift (measured 9.7e-5 at 2 it × 3 layers, 4.1e-4 at 10 it): the k-sigma σ₁ diverges on structured residuals
//! as in MultiscaleLinearTransform (SPEC "Noise reduction"). Deringing and luminance mode differ (design choices): quality only.
//! Ignored by default: `cargo test --release -- --ignored oracle_deconv --nocapture`.
use darkfield::{deconv::{self, Params, Psf}, grade, io, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

fn field(w: usize, h: usize, noise: f32, seed: u32) -> Vec<f32> {
    let mut s = seed;
    let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 };
    let stars: Vec<(f32, f32, f32)> = (0..25).map(|_| (u() * w as f32, u() * h as f32, 0.05 + 0.4 * u())).collect();
    (0..w * h).map(|i| {
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let mut v = 0.1 + 0.05 * x / w as f32;
        for &(sx, sy, a) in &stars { v += a * (-((x - sx).powi(2) + (y - sy).powi(2)) / (2.0 * 1.8 * 1.8)).exp(); }
        v + noise * (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos()
    }).collect()
}

fn img(w: usize, h: usize, planes: &[Vec<f32>]) -> Image { let mut m = Image::new(w, h, planes.len()); m.data = planes.concat(); m }

/// PJSR parameter object for `p` (VarShape/Gaussian only; PixInsight has no Moffat parametric PSF).
fn pjsr(p: &Params) -> String {
    let (s, k, a, t) = match p.psf {
        Psf::Gaussian { sigma, aspect, angle_deg } => (sigma, 2.0, aspect, angle_deg),
        Psf::VarShape { sigma, shape, aspect, angle_deg } => (sigma, shape, aspect, angle_deg),
        Psf::Moffat { .. } => unreachable!(),
    };
    let mut o = format!("{{\"algorithm\":0,\"numberOfIterations\":{},\"psfMode\":0,\"psfSigma\":{s},\"psfShape\":{k},\"psfAspectRatio\":{a},\"psfRotationAngle\":{t},\"toLuminance\":{l},\"useLuminance\":{l}",
                        p.iterations, l = p.luminance_only);
    match &p.regularization {
        Some(l) => {
            let mut rows: Vec<String> = l.iter().map(|(t, r)| format!("[{t},{r}]")).collect();
            while rows.len() < 5 { rows.push("[1,0.7]".into()); }
            o += &format!(",\"useRegularization\":true,\"numberOfWaveletLayers\":{},\"scalingFunction\":0,\"noiseModel\":0,\"waveletLayers\":[{}]", l.len(), rows.join(","));
        }
        None => o += ",\"useRegularization\":false",
    }
    o + &format!(",\"deringing\":{}}}", p.deringing.is_some())
}

#[test]
#[ignore]
fn oracle_deconv_parity() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-deconv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h) = (96, 72);
    let clean = field(w, h, 0.002, 1);
    let noisy = field(w, h, 0.02, 2);
    let inputs = [("a", img(w, h, &[clean.clone()])), ("n", img(w, h, &[noisy.clone()])),
                  ("rgb", img(w, h, &[clean.clone(), clean.iter().map(|v| 0.6 * v).collect(), field(w, h, 0.002, 3).iter().map(|v| 0.3 + 0.4 * v).collect()]))];
    for (n, im) in &inputs { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }

    let g = |s: f32, a: f32, t: f32| Psf::Gaussian { sigma: s, aspect: a, angle_deg: t };
    let v = |s: f32, k: f32, a: f32, t: f32| Psf::VarShape { sigma: s, shape: k, aspect: a, angle_deg: t };
    let pl = |psf: Psf, it: usize| Params { psf, iterations: it, regularization: None, deringing: None, luminance_only: false };
    let rg = |l: &[(f32, f32)], it: usize| Params { regularization: Some(l.to_vec()), ..pl(g(1.5, 1.0, 0.0), it) };
    // (name, input, params, tolerance)
    let cases: Vec<(&str, &str, Params, f32)> = vec![
        ("g15_1", "a", pl(g(1.5, 1.0, 0.0), 1), 1e-6),
        ("g15_2", "a", pl(g(1.5, 1.0, 0.0), 2), 1e-6),
        ("g15_10", "a", pl(g(1.5, 1.0, 0.0), 10), 2e-6),
        ("g1_5", "a", pl(g(1.0, 1.0, 0.0), 5), 2e-6),
        ("g3_3", "a", pl(g(3.0, 1.0, 0.0), 3), 2e-6),
        ("k1_3", "a", pl(v(2.0, 1.0, 1.0, 0.0), 3), 2e-6),
        ("k4_3", "a", pl(v(2.0, 4.0, 1.0, 0.0), 3), 2e-6),
        ("ar_3", "a", pl(g(2.0, 0.5, 0.0), 3), 2e-6),
        ("ar30_3", "a", pl(g(2.0, 0.6, 30.0), 3), 2e-6),
        ("a110_3", "a", pl(v(2.5, 3.0, 0.4, 110.0), 3), 2e-6),
        ("reg1", "n", rg(&[(3.0, 1.0)], 1), 1e-6),
        ("reg1r", "n", rg(&[(2.0, 0.5)], 1), 2e-6),
        ("regdef1", "n", rg(&[(3.0, 1.0), (2.0, 0.7)], 1), 1e-6),
        ("reg3l", "n", rg(&[(3.0, 1.0), (2.0, 0.7), (1.0, 0.7)], 2), 2e-4),
        ("regdef10", "n", rg(&[(3.0, 1.0), (2.0, 0.7)], 10), 1e-3),
        ("rgb_chan", "rgb", pl(g(1.5, 1.0, 0.0), 10), 2e-6),
    ];
    let quality: Vec<(&str, &str, Params)> = vec![
        ("plain", "a", pl(g(1.5, 1.0, 0.0), 10)),
        ("dering", "a", Params { deringing: Some(0.1), ..pl(g(1.5, 1.0, 0.0), 10) }),
        ("rgb_lum", "rgb", Params { luminance_only: true, ..pl(g(1.5, 1.0, 0.0), 10) }),
    ];
    let mut js = String::from("var D = jsArguments[0]; var log = \"\";\nvar cases = [\n");
    for (n, i, p, _) in &cases { js += &format!("[\"{n}\",\"{i}\",{}],\n", pjsr(p)); }
    for (n, i, p) in &quality { js += &format!("[\"{n}\",\"{i}\",{}],\n", pjsr(p)); }
    js += r#"];
for (var c = 0; c < cases.length; ++c) {
  try {
    var w = ImageWindow.open(D + "/" + cases[c][1] + ".xisf")[0];
    var P = new Deconvolution; var o = cases[c][2];
    for (var k in o) P[k] = o[k];
    P.executeOn(w.mainView);
    w.saveAs(D + "/o_" + cases[c][0] + ".xisf", false, false, false, false); w.forceClose(); log += cases[c][0] + " ok\n";
  } catch (e) { log += cases[c][0] + " ERR " + e + "\n"; var ws = ImageWindow.windows; for (var j = 0; j < ws.length; ++j) ws[j].forceClose(); }
}
File.writeTextFile(D + "/runlog.txt", log);
"#;
    std::fs::write(dir.join("run.js"), js).unwrap();
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run");
    assert!(!log.contains("ERR"), "{log}");
    let input = |n: &str| inputs.iter().find(|i| i.0 == n).unwrap().1.clone();
    let mut fails = vec![];
    for (n, i, p, tol) in &cases {
        let pi = io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();
        let ours = deconv::apply(&input(i), p).unwrap();
        let d = pi.data.iter().zip(&ours.data).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("{n:10} max|Δ| {d:.2e} (tol {tol:.0e})");
        if d > *tol { fails.push(format!("{n}: {d:.2e}")); }
    }
    for (n, i, p) in &quality {
        let pi = io::load(&dir.join(format!("o_{n}.xisf"))).unwrap();
        let ours = deconv::apply(&input(i), p).unwrap();
        let src = input(i);
        let (g0, gp, go) = (grade::grade(&src, 30), grade::grade(&pi, 30), grade::grade(&ours, 30));
        // ring depth = deepest undershoot below the input (dark rings); noise = pixel-difference σ ratio out/in
        let ring = |im: &Image| im.data.iter().zip(&src.data).map(|(o, i)| o - i).fold(0.0f32, f32::min);
        let nz = |im: &Image| grade::pixel_noise(&im.data, w, 1) / grade::pixel_noise(&src.data, w, 1);
        let d = pi.data.iter().zip(&ours.data).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("{n:7} FWHM in {:.3} PI {:.3} AS {:.3} | ring depth PI {:.4} AS {:.4} | noise ×PI {:.2} AS {:.2} | max|Δ| {d:.3}",
                  g0.fwhm, gp.fwhm, go.fwhm, ring(&pi), ring(&ours), nz(&pi), nz(&ours));
        assert!(go.fwhm < g0.fwhm, "{n}: DarkField did not sharpen");
        assert!(go.fwhm <= 1.25 * gp.fwhm, "{n}: much less sharpening than PixInsight");
    }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Per-star radial profiles (rounded radius) for stars ranked 20–200 of the input, each minus that star's own level
/// over r ∈ [4, 6]·FWHM, in units of the input's global 1.4826·MAD σ; per radius the median across stars (robust to a
/// few bright stars' wings, which dominate a mean on the full image). Returns that median profile.
fn profile(src: &Image, l: &[f32], fw: f32, sig: f32) -> Vec<f32> {
    let (w, h) = (src.width, src.height);
    let rm = (6.0 * fw).ceil() as usize + 1;
    let (o0, o1) = ((4.0 * fw).ceil() as usize, (6.0 * fw).floor() as usize);
    let mut per: Vec<Vec<f32>> = vec![vec![]; rm + 1];
    for s in darkfield::stack::detect_stars(src, 300).iter().skip(20).take(180) {
        let (cx, cy) = (s.x.round() as isize, s.y.round() as isize);
        if cx < rm as isize || cy < rm as isize || cx + rm as isize >= w as isize || cy + rm as isize >= h as isize { continue; }
        let mut p = vec![(0.0f64, 0usize); rm + 1];
        for dy in -(rm as isize)..=rm as isize { for dx in -(rm as isize)..=rm as isize {
            let r = ((dx * dx + dy * dy) as f64).sqrt().round() as usize;
            if r > rm { continue; }
            p[r].0 += l[(cy + dy) as usize * w + (cx + dx) as usize] as f64; p[r].1 += 1;
        }}
        let m = |r: usize| p[r].0 / p[r].1.max(1) as f64;
        let outer = (o0..=o1).map(m).sum::<f64>() / (o1 + 1 - o0) as f64;
        for r in 0..=rm { per[r].push(((m(r) - outer) / sig as f64) as f32); }
    }
    per.iter().map(|v| darkfield::median(v)).collect()
}

/// Dip metric: min of the median profile over r ∈ [hw, hw + 1], where RL's dark ring sits (hw = PSF kernel
/// half-width ≈ round(3.03σ); r = 3–4 px on the Rosette, which the coordinator's [1.5, 3]·FWHM window (r = 5–9) missed).
/// < 0 = a dark halo below the star's own surroundings. The input reads ≈ 0 for faint stars, > 0 for bright ones
/// (wing light at r = hw); above that is over-fill.
fn dip(prof: &[f32], hw: usize) -> f32 { prof[hw.min(prof.len() - 1)].min(prof[(hw + 1).min(prof.len() - 1)]) }

/// Coordinator's original definition (mean profile, min over [1.5, 3]·FWHM minus mean over [4, 6]·FWHM), for reference.
fn dip_coord(src: &Image, l: &[f32], fw: f32, sig: f32) -> f32 {
    let (w, h) = (src.width, src.height);
    let rm = (6.0 * fw).ceil() as usize + 1;
    let mut prof = vec![(0.0f64, 0usize); rm + 1];
    for s in darkfield::stack::detect_stars(src, 300).iter().skip(20).take(180) {
        let (cx, cy) = (s.x.round() as isize, s.y.round() as isize);
        if cx < rm as isize || cy < rm as isize || cx + rm as isize >= w as isize || cy + rm as isize >= h as isize { continue; }
        for dy in -(rm as isize)..=rm as isize { for dx in -(rm as isize)..=rm as isize {
            let r = ((dx * dx + dy * dy) as f64).sqrt().round() as usize;
            if r > rm { continue; }
            prof[r].0 += l[(cy + dy) as usize * w + (cx + dx) as usize] as f64; prof[r].1 += 1;
        }}
    }
    let m = |r: usize| prof[r].0 / prof[r].1.max(1) as f64;
    let inner = ((1.5 * fw).ceil() as usize..=(3.0 * fw).floor() as usize).map(m).fold(f64::MAX, f64::min);
    let outer: Vec<f64> = ((4.0 * fw).ceil() as usize..=(6.0 * fw).floor() as usize).map(m).collect();
    ((inner - outer.iter().sum::<f64>() / outer.len() as f64) / sig as f64) as f32
}

/// Median half-max diameter (interpolated crossings on ±x, ±y; bg = median over r 12–16) of stars ranked 20–200.
/// Second-moment FWHM (grade.rs) shrinks when a ring is negative, so it understates what deringing keeps.
fn halfmax(src: &Image, l: &[f32]) -> f32 {
    let w = src.width;
    let mut fw = vec![];
    for s in darkfield::stack::detect_stars(src, 300).iter().skip(20).take(180) {
        let (cx, cy) = (s.x.round() as i32, s.y.round() as i32);
        if cx < 20 || cy < 20 || cx + 20 >= w as i32 || cy + 20 >= src.height as i32 { continue; }
        let at = |x: i32, y: i32| l[y as usize * w + x as usize];
        let bg = darkfield::median(&(-16i32..=16).flat_map(|dy| (-16i32..=16).map(move |dx| (dx, dy))).filter(|(dx, dy)| { let d = dx * dx + dy * dy; d > 144 && d <= 256 }).map(|(dx, dy)| at(cx + dx, cy + dy)).collect::<Vec<_>>());
        let half = bg + 0.5 * (at(cx, cy) - bg);
        let cross = |dx: i32, dy: i32| { for r in 0..15 { let (a, b) = (at(cx + dx * r, cy + dy * r), at(cx + dx * (r + 1), cy + dy * (r + 1))); if b <= half { return r as f32 + (a - half) / (a - b); } } f32::NAN };
        let d = 0.5 * (cross(1, 0) + cross(-1, 0) + cross(0, 1) + cross(0, -1));
        if d.is_finite() { fw.push(d); }
    }
    darkfield::median(&fw)
}

/// Deringing sweep (0 / 0.5 / 1, per channel as the GUI). Returns (input dip, dip at off, at 0.5, at 1.0, noise ratio
/// at off, at 0.5).
fn sweep(name: &str, img: &Image) -> [f32; 6] {
    let w = img.width;
    let psf = deconv::estimate_psf(img).unwrap();
    let hw = (deconv::psf_kernel(&psf).1 / 2).max(1);
    let l0 = img.luminance();
    let (_, sig) = darkfield::median_sigma(&l0);
    let g0 = grade::grade(img, 200);
    let pn = |l: &[f32]| grade::pixel_noise(&l.iter().zip(&l0).map(|(&v, &o)| if o > 2e-4 { v } else { f32::NAN }).collect::<Vec<_>>(), w, 1);
    let s0 = pn(&l0);
    let fmt = |p: &[f32]| p.iter().take(2 * hw + 3).map(|v| format!("{v:+.1}")).collect::<Vec<_>>().join(" ");
    let p0 = profile(img, &l0, g0.fwhm, sig);
    eprintln!("{name} {}×{}: {psf:?}, kernel half-width {hw}", img.width, img.height);
    eprintln!("| deringing | FWHM (moments) | half-max FWHM | dip σ (r {hw}–{}) | coordinator dip σ | noise × | apply s | median profile r = 0… (σ) |\n|---|---|---|---|---|---|---|---|", hw + 1);
    eprintln!("| input | {:.3} | {:.3} | {:+.2} | {:+.2} | 1 | | {} |", g0.fwhm, halfmax(img, &l0), dip(&p0, hw), dip_coord(img, &l0, g0.fwhm, sig), fmt(&p0));
    let mut out = [dip(&p0, hw), 0.0, 0.0, 0.0, 0.0, 0.0];
    for (j, d) in [None, Some(0.5), Some(1.0)].into_iter().enumerate() {
        let t = std::time::Instant::now();
        let o = deconv::apply(img, &Params { psf, deringing: d, luminance_only: false, ..Params::default() }).unwrap();
        let ta = t.elapsed().as_secs_f32();
        let l1 = o.luminance();
        let p1 = profile(img, &l1, g0.fwhm, sig);
        let nr = pn(&l1) / s0;
        eprintln!("| {d:?} | {:.3} | {:.3} | {:+.2} | {:+.2} | {nr:.2} | {ta:.2} | {} |", grade::grade(&o, 200).fwhm, halfmax(img, &l1), dip(&p1, hw), dip_coord(img, &l1, g0.fwhm, sig), fmt(&p1));
        out[1 + j] = dip(&p1, hw);
        if j < 2 { out[4 + j] = nr; }
    }
    out
}

fn crop(img: &Image, x0: usize, y0: usize, w: usize, h: usize) -> Image {
    let mut c = Image::new(w, h, img.channels);
    let n = img.width * img.height;
    for ch in 0..img.channels { for y in 0..h { for x in 0..w { c.data[ch * w * h + y * w + x] = img.data[ch * n + (y0 + y) * img.width + x0 + x]; } } }
    c
}

/// Real-data acceptance on the user's Rosette stack (read-only; skipped when absent). DarkField only.
#[test]
#[ignore]
fn realdata_deconv_rosette() {
    let path = darkfield::testdata::path("RosetteNebula/result.fit");
    if !path.exists() { eprintln!("{} absent; skipping", path.display()); return; }
    let img = io::load(&path).unwrap();
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let t = std::time::Instant::now();
    let psf = deconv::estimate_psf(&img).unwrap();
    let te = t.elapsed();
    // deringing 0.5 = the GUI default (PixInsight default off leaves −51σ rings on this image; see SPEC)
    let p = Params { psf, deringing: Some(0.5), ..Params::default() };
    let t = std::time::Instant::now();
    let out = deconv::apply(&img, &p).unwrap();
    let ta = t.elapsed();
    eprintln!("{w}×{h}×{}: estimate_psf {psf:?} in {te:.2?}; apply (defaults + deringing 0.5) {ta:.2?}", img.channels);

    let (g0, g1) = (grade::grade(&img, 200), grade::grade(&out, 200));
    let (l0, l1) = (img.luminance(), out.luminance());
    // background σ: pixel-difference noise over the luminance, no-data excluded
    let nz = |l: &[f32]| grade::pixel_noise(&l.iter().zip(&l0).map(|(&v, &o)| if o > 0.0 { v } else { f32::NAN }).collect::<Vec<_>>(), w, 1);
    let (s0, s1) = (nz(&l0), nz(&l1));
    // dark-ring check around the 20 brightest unsaturated stars: min over r ∈ [1.5, 3]·FWHM minus local background
    // (median over r ∈ [4, 6]·FWHM), in units of the input background σ
    let fw = g0.fwhm;
    let stars: Vec<_> = darkfield::stack::detect_stars(&img, 400).into_iter()
        .filter(|s| { let (x, y) = (s.x as usize, s.y as usize); l0[y * w + x] < 0.9 && x > 40 && y > 40 && x + 40 < w && y + 40 < h }).take(20).collect();
    let ring = |l: &[f32], s: &darkfield::stack::Star| {
        let (mut lo, mut bgv) = (f32::MAX, vec![]);
        for dy in -40i32..=40 { for dx in -40i32..=40 {
            let r = ((dx * dx + dy * dy) as f32).sqrt() / fw;
            let v = l[(s.y as i32 + dy) as usize * w + (s.x as i32 + dx) as usize];
            if (1.5..=3.0).contains(&r) { lo = lo.min(v); } else if (4.0..=6.0).contains(&r) { bgv.push(v); }
        }}
        (lo - darkfield::median(&bgv)) / s0
    };
    let r0: Vec<f32> = stars.iter().map(|s| ring(&l0, s)).collect();
    let r1: Vec<f32> = stars.iter().map(|s| ring(&l1, s)).collect();
    // black border: pixels that were exactly 0 in every channel stay 0; ringing = change in the first 5 px inside it
    // (the Rosette fill is a flat 1.56e-4 in every channel, not 0; it covers the top-left corner)
    let lmin = l0[0];
    let black: Vec<bool> = l0.iter().map(|&v| v == lmin).collect();
    let nb = black.iter().filter(|&&b| b).count();
    let border_kept = (0..n).filter(|&i| black[i]).all(|i| (0..img.channels).all(|c| out.data[c * n + i] == img.data[c * n + i]));
    let near: Vec<usize> = (0..n).filter(|&i| !black[i] && {
        let (x, y) = ((i % w) as i64, (i / w) as i64);
        (-5i64..=5).any(|d| { let (xx, yy) = (x + d, y + d); (xx >= 0 && (xx as usize) < w && black[y as usize * w + xx as usize]) || (yy >= 0 && (yy as usize) < h && black[yy as usize * w + x as usize]) })
    }).collect();
    let edge = |l: &[f32]| darkfield::median(&near.iter().map(|&i| l[i]).collect::<Vec<_>>());
    eprintln!("| metric | before | after |\n|---|---|---|");
    eprintln!("| median star FWHM (px, grade.rs) | {:.3} | {:.3} |", g0.fwhm, g1.fwhm);
    eprintln!("| eccentricity | {:.3} | {:.3} |", g0.eccentricity, g1.eccentricity);
    eprintln!("| background σ (pixel-diff) | {s0:.3e} | {s1:.3e} (×{:.2}) |", s1 / s0);
    eprintln!("| ring min − local bg, 20 stars, median (σ units) | {:.2} | {:.2} |", darkfield::median(&r0), darkfield::median(&r1));
    eprintln!("| ring min − local bg, worst star (σ units) | {:.2} | {:.2} |", r0.iter().cloned().fold(f32::MAX, f32::min), r1.iter().cloned().fold(f32::MAX, f32::min));
    eprintln!("| black-fill pixels ({lmin:.3e}) / unchanged | {nb} | {border_kept} |");
    eprintln!("| median of {} px within 5 px of black | {:.5} | {:.5} |", near.len(), edge(&l0), edge(&l1));
    // ringing into the frame: per row, mean over 3..12 px inside the fill edge, out/in − 1 (overshoot > 0)
    let dev: Vec<f32> = (100..h - 100).step_by(50).filter_map(|y| {
        let x0 = (0..w).take_while(|&x| black[y * w + x]).count();
        (x0 > 0 && x0 + 12 < w).then(|| (x0 + 3..x0 + 12).map(|x| l1[y * w + x] / l0[y * w + x] - 1.0).fold(0.0f32, |a, d| if d.abs() > a.abs() { d } else { a }))
    }).collect();
    let worst = dev.iter().cloned().fold(0.0f32, |a, d| if d.abs() > a.abs() { d } else { a });
    eprintln!("| edge ringing: worst out/in − 1, px 3–11 inside the fill, {} rows | | {worst:+.3} |", dev.len());
    eprintln!("| runtime apply (s) | | {:.2} |", ta.as_secs_f32());
    assert!(g1.fwhm < g0.fwhm, "no sharpening");
    assert!(border_kept, "black border changed");
    // deringing sweep with the visible-moat metric, full image and a 1039×675 centre crop
    for (name, im) in [("full", img.clone()), ("crop (GUI x1795 y504)", crop(&img, 1795, 504, 1039, 675))] {
        let [d_in, d_off, d05, _, n_off, n05] = sweep(name, &im);
        // two-sided: no dark halo (≥ −0.5σ below the star's own surroundings) and no over-fill (not above the input's
        // level at that radius, which still holds wing light for bright stars, + 0.5σ); noise not clipped (≥ 0.8 × off)
        assert!(d05 >= -0.5 && d05 <= d_in.max(0.0) + 0.5, "{name}: dip at deringing 0.5 {d05:+.2}σ, input {d_in:+.2}σ (off {d_off:+.2}σ)");
        assert!(n05 >= 0.8 * n_off, "{name}: deringing clipped the noise ({n05:.2} vs {n_off:.2})");
    }
    assert!(ta.as_secs_f32() <= 30.0, "too slow: {ta:?}");
}
