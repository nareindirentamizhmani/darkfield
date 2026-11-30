//! P01 real-data checks on the user's Rosette stack (read-only) plus 16 MP release timings.
//! `cargo test --release --test realdata_p01 -- --ignored --nocapture`
use darkfield::{contrast::*, deconv::Psf, edit, gradient, grade, io, mask, median, process, progress::Progress, Image};
use std::time::Instant;

const ROSETTE: &str = "RosetteNebula/result.fit";

/// GUI default chain up to the stretch: gradient removal, star white balance, linked auto stretch to 0.25.
fn stretched_rosette() -> Option<Image> {
    if !darkfield::testdata::root().join(ROSETTE).exists() { eprintln!("Rosette data missing; skipping"); return None; }
    let img = io::load(&darkfield::testdata::root().join(ROSETTE)).unwrap();
    let (mut img, _, _) = gradient::remove_gradient(&img, &gradient::GradientParams::default(), &[]).unwrap();
    edit::star_white_balance(&mut img).unwrap();
    let s = process::auto_stretch_linked(&img, 0.25);
    process::histogram_transform(&mut img, &s);
    Some(img)
}

fn lum_window(img: &Image, x0: usize, y0: usize, s: usize) -> Vec<f32> {
    let l = img.luminance();
    (y0..y0 + s).flat_map(|y| (x0..x0 + s).map(move |x| (x, y))).map(|(x, y)| l[y * img.width + x]).collect()
}
fn rms(v: &[f32]) -> f32 { let m = v.iter().sum::<f32>() / v.len() as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt() }

fn save_png(img: &Image, name: &str) {
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let px: Vec<u8> = (0..n).flat_map(|i| (0..3).map(move |c| (i, c)))
        .map(|(i, c)| (img.data[(c % img.channels) * n + i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect();
    let p = std::env::temp_dir().join(name);
    image::save_buffer(&p, &px, w as u32, h as u32, image::ColorType::Rgb8).unwrap();
    eprintln!("wrote {}", p.display());
}

#[test]
#[ignore]
fn realdata_p01_rosette_finish() {
    let Some(st) = stretched_rosette() else { return };
    let (w, h) = (st.width, st.height);
    let t = Instant::now();
    let a = hdrmt(&st, &HdrmtParams::default(), Progress::none()).unwrap();
    let t_hdr = t.elapsed();
    let t = Instant::now();
    let e = local_hist_eq(&a, &LheParams { radius: 64, slope_limit: 1.7, amount: 0.7, ..LheParams::default() }, Progress::none()).unwrap();
    // LHE through a luminance range mask (doc: protect the background; the official NGC 7023 chain also masks LHE):
    // full above 0.38, fading to 0 by 0.26 (sky ≈ 0.31 stays out), smoothed 8 px
    let m = mask::range_mask(&a, &mask::RangeParams { lo: 0.38, hi: 1.0, fuzziness: 0.12, smoothness: 8.0, ..Default::default() }).unwrap();
    let b = mask::blend(&a, &e, &m, false).unwrap();
    let t_lhe = t.elapsed();
    eprintln!("Rosette {w}×{h}: HDRMT {t_hdr:.2?}, LHE {t_lhe:.2?}");
    assert!(b.data.iter().all(|v| v.is_finite()));
    // 5 fixed 128 px windows over the nebula (centre and around it)
    let (cx, cy) = (w / 2, h / 2);
    let wins = [(cx, cy), (cx - 300, cy), (cx + 300, cy), (cx, cy - 300), (cx, cy + 300)];
    let gain_of = |m: &Image| { let g: Vec<f32> = wins.iter().map(|&(x, y)| rms(&lum_window(m, x - 64, y - 64, 128)) / rms(&lum_window(&st, x - 64, y - 64, 128))).collect(); g };
    let gain = gain_of(&b);
    let mean_gain = gain.iter().sum::<f32>() / gain.len() as f32;
    let hg = gain_of(&a);
    let hdr_gain = hg.iter().sum::<f32>() / hg.len() as f32;
    let p99 = |m: &Image| { let mut l = m.luminance(); l.sort_by(f32::total_cmp); l[l.len() * 999 / 1000] };
    eprintln!("HDRMT alone: window gains {hg:?} (mean {hdr_gain:.3}); 99.9th pct lum {:.4} → {:.4}", p99(&st), p99(&a));
    let sky = |m: &Image| median(&[(200, 200), (w - 300, 200), (200, h - 300), (w - 300, h - 300)].iter().flat_map(|&(x, y)| lum_window(m, x, y, 100)).collect::<Vec<_>>());
    let (s0, s1) = (lum_window(&st, cx - 64, cy - 64, 128), lum_window(&b, cx - 64, cy - 64, 128));
    eprintln!("centre window median {:.4} → {:.4}, rms {:.4} → {:.4}", median(&s0), median(&s1), rms(&s0), rms(&s1));
    eprintln!("sky after HDRMT alone {:.4}", sky(&a));
    eprintln!("local RMS contrast gain per window {gain:?} (mean {mean_gain:.3}); sky median {:.4} → {:.4}", sky(&st), sky(&b));
    save_png(&b, "realdata_p01_rosette.png");
    assert!(hdr_gain >= 0.9, "HDRMT alone cut local contrast to {hdr_gain}");
    assert!(mean_gain >= 1.15, "contrast gain {mean_gain}");
    assert!((sky(&b) - sky(&st)).abs() <= 0.02);
}

/// Star size (px) at (x, y) on `lum`: flux-weighted mean radius within 8 px, flux above the 9..12 px annulus median. None if the star is saturated, near the edge or has no positive flux.
fn hfr(lum: &[f32], w: usize, h: usize, x: usize, y: usize) -> Option<f32> {
    if x < 12 || y < 12 || x + 12 >= w || y + 12 >= h { return None; }
    let mut ann = vec![];
    let mut pts = vec![];
    for dy in -12i32..=12 { for dx in -12i32..=12 {
        let r = ((dx * dx + dy * dy) as f32).sqrt();
        let v = lum[(y as i32 + dy) as usize * w + (x as i32 + dx) as usize];
        if (9.0..=12.0).contains(&r) { ann.push(v) } else if r <= 8.0 { pts.push((r, v)) }
    }}
    if pts.iter().any(|p| p.1 >= 0.98) { return None; }
    let bg = median(&ann);
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let tot: f32 = pts.iter().map(|p| (p.1 - bg).max(0.0)).sum();
    if !(tot > 0.0) { return None; }
    // flux-weighted mean radius (continuous HFR estimate)
    Some(pts.iter().map(|p| p.0 * (p.1 - bg).max(0.0)).sum::<f32>() / tot)
}

/// USM on the stretched Rosette. The star list comes from the input: `stack::detect_stars` uses a global
/// median + 5σ threshold, which on this nebula-filled frame rises from 0.87 to 1.02 after sharpening (σ grows with the
/// sharpened nebula), above the [0,1] ceiling, so it finds 0 stars on the output (detector limitation, not a USM defect).
/// Amount 0.3 = recommended GUI default (noise +17 %; 0.4 → +26 %, 0.5 → +38 %, over the 25 % limit).
#[test]
#[ignore]
fn realdata_p01_usm_rosette() {
    let Some(st) = stretched_rosette() else { return };
    let (w, h) = (st.width, st.height);
    let stars: Vec<(usize, usize)> = darkfield::stack::detect_stars(&st, 3000).iter().map(|s| (s.x.round() as usize, s.y.round() as usize)).collect();
    let l0 = st.luminance();
    let n0 = grade::pixel_noise(&l0, w, 1);
    for a in [0.3f32, 0.5] {
        let o = unsharp_mask(&st, &UsmParams { sigma: 2.0, amount: a, luminance: true }).unwrap();
        assert!(o.data.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let l1 = o.luminance();
        let pairs: Vec<(f32, f32)> = stars.iter().filter_map(|&(x, y)| Some((hfr(&l0, w, h, x, y)?, hfr(&l1, w, h, x, y)?))).collect();
        let (f0, f1) = (median(&pairs.iter().map(|p| p.0).collect::<Vec<_>>()), median(&pairs.iter().map(|p| p.1).collect::<Vec<_>>()));
        let rise = grade::pixel_noise(&l1, w, 1) / n0 - 1.0;
        eprintln!("USM amount {a}: {} stars, median HFR {f0:.3} → {f1:.3} px, noise +{:.1} %", pairs.len(), 100.0 * rise);
        if a == 0.3 {
            assert!(pairs.len() >= 50 && f1 <= f0 * 1.01, "HFR {f0} → {f1}");
            assert!(rise <= 0.25);
        }
    }
}

/// Release timings on a 16 MP RGB image (M101 combine size 4627×3479×3), synthetic content.
#[test]
#[ignore]
fn realdata_p01_timings_16mp() {
    let (w, h) = (4627, 3479);
    let mut img = Image::new(w, h, 3);
    let mut r = darkfield::synth::Rng::new(3);
    img.data.iter_mut().enumerate().for_each(|(i, v)| { let x = (i % w) as f32; *v = 0.2 + 0.1 * (x / 300.0).sin() + 0.02 * r.normal() as f32 });
    let p = Progress::none();
    let time = |n: &str, f: &dyn Fn() -> Image| { let t = Instant::now(); let o = f(); eprintln!("{n:12} {:.2?}", t.elapsed()); assert_eq!(o.data.len(), img.data.len()); };
    time("LHE r64", &|| local_hist_eq(&img, &LheParams::default(), p).unwrap());
    time("HDRMT 6", &|| hdrmt(&img, &HdrmtParams::default(), p).unwrap());
    time("USM σ2", &|| unsharp_mask(&img, &UsmParams::default()).unwrap());
    time("hue sat", &|| color_saturation_curve(&img, &[(0.0, 0.5), (0.5, 0.0)], 0.0).unwrap());
    time("conv σ2", &|| convolve(&img, &Psf::VarShape { sigma: 2.0, shape: 2.0, aspect: 1.0, angle_deg: 0.0 }, p).unwrap());
}



const M101: &str = "M101";

/// R, G, B 300 s masters of the user's M101 (read-only source), built with `batch::run` into a temp cache on first use
/// (same recipe as P03: parts 1+2, pre-made darks/flats, defaults).
fn m101_rgb() -> Option<Image> {
    use darkfield::batch;
    if !darkfield::testdata::root().join(M101).exists() { eprintln!("M101 data missing; skipping"); return None; }
    let out = std::env::temp_dir().join("darkfield_p01_m101_masters");
    let find = |f: &str| std::fs::read_dir(&out).ok()?.filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.file_name().unwrap().to_string_lossy().ends_with(&format!("_{f}.xisf")));
    let want = ["Red", "Green", "Blue"];
    if want.iter().any(|f| find(f).is_none()) {
        std::fs::create_dir_all(&out).unwrap();
        let mut frames = vec![];
        for d in ["M101_part1", "M101_part2"] {
            for e in std::fs::read_dir(darkfield::testdata::root().join(M101).join(d)).unwrap() {
                let p = e.unwrap().path();
                if p.extension().is_some_and(|x| x == "fits") { frames.push(batch::read_frame(&p, batch::Kind::Light).unwrap()); }
            }
        }
        for e in std::fs::read_dir(darkfield::testdata::root().join(M101).join("Calibration_Masters_G90")).unwrap() {
            let p = e.unwrap().path();
            let k = if p.file_name().unwrap().to_string_lossy().starts_with("masterDark") { batch::Kind::Dark } else { batch::Kind::Flat };
            frames.push(batch::read_frame(&p, k).unwrap());
        }
        let opt = batch::RunOptions { out_dir: out.clone(), cfa_override: None, optimize_dark: false, reject_k: 3.0, max_memory: 24_000_000_000,
            cosmetic: None, integration: Default::default(), rejection_maps: false, local_norm: None, registration: Default::default(), ..Default::default() };
        batch::run(&batch::plan(frames), &opt, &std::sync::atomic::AtomicBool::new(false), &mut |s| if s.contains("wrote") { eprintln!("{s}") }).unwrap();
    }
    let m: Vec<Image> = want.iter().map(|f| io::load(&find(f).unwrap()).unwrap()).collect();
    Some(darkfield::color::combine(&m[0], &m[1], &m[2], None).unwrap().0)
}

/// M101: combine, gradient removal, linked auto stretch, then HDRMT at defaults. The bright galaxy core is found as the
/// peak of a heavily smoothed luminance. Accept: core 95th percentile (60 px radius) falls ≥ 0.05 while the arm-region
/// median (annulus 750–1100 px; in this 1325 mm frame the bright inner disc reaches ~700 px, so the arms lie outside
/// it — measured on the stretched image) changes ≤ 0.03, and local RMS contrast in the arms drops ≤ 10 %.
#[test]
#[ignore]
fn realdata_p01_m101_core() {
    let Some(img) = m101_rgb() else { return };
    let (mut img, _, _) = gradient::remove_gradient(&img, &gradient::GradientParams::default(), &[]).unwrap();
    let s = process::auto_stretch_linked(&img, 0.25);
    process::histogram_transform(&mut img, &s);
    let (w, h) = (img.width, img.height);
    let t = Instant::now();
    let o = hdrmt(&img, &HdrmtParams::default(), Progress::none()).unwrap();
    eprintln!("M101 {w}×{h}: HDRMT {:.2?}", t.elapsed());
    // core = maximum of the luminance smoothed at σ 20 px, away from the edges
    let sm = darkfield::mask::gaussian_blur(&img.luminance(), w, h, 20.0);
    let (mut cx, mut cy, mut best) = (w / 2, h / 2, f32::MIN);
    for y in (200..h - 200).step_by(4) { for x in (200..w - 200).step_by(4) { if sm[y * w + x] > best { best = sm[y * w + x]; (cx, cy) = (x, y); } } }
    let ring = |m: &Image, r0: f32, r1: f32| { let l = m.luminance(); let r1i = r1 as i64;
        (-r1i..=r1i).flat_map(|dy| (-r1i..=r1i).map(move |dx| (dx, dy))).filter(|&(dx, dy)| { let r = ((dx * dx + dy * dy) as f32).sqrt(); r >= r0 && r <= r1 })
            .filter_map(|(dx, dy)| { let (x, y) = (cx as i64 + dx, cy as i64 + dy); (x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h).then(|| l[y as usize * w + x as usize]) }).collect::<Vec<f32>>() };
    let p95 = |v: &mut Vec<f32>| { v.sort_by(f32::total_cmp); v[v.len() * 95 / 100] };
    let (c0, c1) = (p95(&mut ring(&img, 0.0, 60.0)), p95(&mut ring(&o, 0.0, 60.0)));
    let (a0, a1) = (median(&ring(&img, 750.0, 1100.0)), median(&ring(&o, 750.0, 1100.0)));
    let arm = |m: &Image| { let l = m.luminance(); [(900i64, 0i64), (-900, 0), (0, 900), (0, -900)].iter().map(|&(dx, dy)| {
        let (x0, y0) = ((cx as i64 + dx - 64).clamp(0, w as i64 - 128) as usize, (cy as i64 + dy - 64).clamp(0, h as i64 - 128) as usize);
        rms(&(y0..y0 + 128).flat_map(|y| (x0..x0 + 128).map(move |x| (x, y))).map(|(x, y)| l[y * w + x]).collect::<Vec<_>>()) }).sum::<f32>() / 4.0 };
    let g = arm(&o) / arm(&img);
    eprintln!("core at ({cx}, {cy}): 95th pct {c0:.4} → {c1:.4}; arm median {a0:.4} → {a1:.4}; arm local contrast ×{g:.3}");
    save_png(&o, "realdata_p01_m101.png");
    assert!(o.data.iter().all(|v| v.is_finite()));
    assert!(c0 - c1 >= 0.05, "core fell only {}", c0 - c1);
    let disc = |m: &Image| median(&ring(m, 150.0, 400.0));
    eprintln!("inner disc (150–400 px) median {:.4} → {:.4}", disc(&img), disc(&o));
    assert!((a1 - a0).abs() <= 0.03);
    assert!(g >= 0.9, "arm contrast ×{g}");
}

