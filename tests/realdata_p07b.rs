//! P07b on the user's M101 data (read-only inputs): MureDenoise on one calibrated R 300 s light, and LDD/LPS on an
//! unregistered B 300 s reference. Run: cargo test --release --test realdata_p07b -- --ignored --nocapture
use darkfield::{io, median, mure, pattern, stack, Image};
use std::{path::{Path, PathBuf}, time::Instant};

const M101: &str = "M101";

fn lights(filter: &str, n: usize) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(darkfield::testdata::root().join(M101).join("M101_part1")) else { return vec![] };
    let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().contains(&format!("_{filter}_")) && p.to_string_lossy().contains("300.00s")).collect();
    v.sort();
    v.truncate(n);
    v
}

fn masters(filter: &str) -> (Image, Image) {
    let m = darkfield::testdata::root().join(M101).join("Calibration_Masters_G90");
    let dark = io::load(&m.join("masterDark_BIN-1_4656x3520_EXPOSURE-300.00s.fit")).unwrap();
    let mut flat = io::load(&m.join(format!("masterFlat_BIN-1_4656x3520_FILTER-{filter}_mono.fit"))).unwrap();
    // stack::calibrate expects a mean-1 flat (master_flat's convention); the file's own scale is arbitrary
    let mean = flat.data.iter().filter(|v| v.is_finite()).map(|&v| v as f64).sum::<f64>() / flat.data.len() as f64;
    flat.data.iter_mut().for_each(|v| *v = (*v as f64 / mean) as f32);
    (dark, flat)
}

fn calibrated(p: &Path, dark: &Image, flat: &Image) -> Image {
    let mut l = io::load(p).unwrap();
    stack::calibrate(&mut l, None, Some(dark), Some(flat)).unwrap();
    l
}

fn patch(img: &Image, x: usize, y: usize, n: usize) -> Vec<f32> { (y..y + n).flat_map(|yy| (x..x + n).map(move |xx| img.data[yy * img.width + xx])).collect() }

fn sd(v: &[f32]) -> f32 { let m = v.iter().sum::<f32>() / v.len() as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt() }

/// Robust σ of a patch from horizontally adjacent differences (insensitive to smooth signal): 1.4826·MAD/√2.
fn diff_sigma(img: &Image, x: usize, y: usize, n: usize) -> f32 {
    let d: Vec<f32> = (y..y + n).flat_map(|yy| (x..x + n - 1).map(move |xx| (yy, xx))).map(|(yy, xx)| img.data[yy * img.width + xx + 1] - img.data[yy * img.width + xx]).collect();
    darkfield::median_sigma(&d).1 / std::f32::consts::SQRT_2
}

/// 64² patches away from the borders, star-free (max < median + 8σ), sorted darkest first.
fn sky_patches(img: &Image) -> Vec<(usize, usize, f32)> {
    let (w, h) = (img.width, img.height);
    let mut p: Vec<(usize, usize, f32)> = (2..h / 64 - 2).flat_map(|by| (2..w / 64 - 2).map(move |bx| (bx * 64, by * 64))).filter_map(|(x, y)| {
        let v = patch(img, x, y, 64);
        let m = median(&v);
        let s = diff_sigma(img, x, y, 64);
        (v.iter().all(|q| q.is_finite()) && v.iter().copied().fold(f32::MIN, f32::max) < m + 8.0 * s).then_some((x, y, m))
    }).collect();
    p.sort_by(|a, b| a.2.total_cmp(&b.2));
    p
}

#[test]
#[ignore]
fn realdata_p07_m101_mure() {
    let ls = lights("R", 1);
    if ls.is_empty() { eprintln!("no M101 data; skipping"); return; }
    let (dark, flat) = masters("Red");
    let raw = io::load(&ls[0]).unwrap();
    let q: Vec<u32> = raw.data.iter().take(200_000).map(|v| (v * 65535.0).round() as u32).collect();
    eprintln!("raw DN multiples of 4: {:.1} %, of 16: {:.1} %", 100.0 * q.iter().filter(|v| *v % 4 == 0).count() as f32 / q.len() as f32,
        100.0 * q.iter().filter(|v| *v % 16 == 0).count() as f32 / q.len() as f32);
    let mut img = calibrated(&ls[0], &dark, &flat);
    let nan = img.data.iter().filter(|v| !v.is_finite()).count();
    let lo = median(&img.data);
    img.data.iter_mut().for_each(|v| if !v.is_finite() { *v = lo });
    let hdr = io::load_header(&ls[0]).unwrap();
    let egain: f32 = hdr.keyword("EGAIN").unwrap().parse().unwrap();
    // EGAIN is e⁻ per native ADC unit; this camera's 12-bit values are stored ×16 (every raw DN is a multiple of 16),
    // so in the 16-bit DN DarkField uses the gain is EGAIN/16 (ADC step detected from the raw frame, design)
    let step = mure::adc_step(&raw, 65535.0);
    let gain = if std::env::var("P07B_RAW_EGAIN").is_ok() { egain } else { egain / step as f32 };
    const DN: f32 = 65535.0;
    // read + dark noise σ (DN) from the 5 darkest sky patches: diff-σ² minus the shot term x/α (design, P07 §6)
    let pats = sky_patches(&img);
    let dark5: Vec<(usize, usize, f32)> = pats.iter().take(5).copied().collect();
    let sig2: Vec<f32> = dark5.iter().map(|&(x, y, m)| { let s = diff_sigma(&img, x, y, 64) * DN; s * s - (m * DN).max(0.0) / gain }).collect();
    let sigma = median(&sig2).max(0.0).sqrt();
    eprintln!("M101 R light {}: {}×{}, {nan} NaN replaced; EGAIN {egain} ÷ ADC step {step} → gain {gain} e⁻/DN, read+dark σ {sigma:.2} DN, sky {:.1} DN",
        ls[0].file_name().unwrap().to_string_lossy(), img.width, img.height, dark5[0].2 * DN);
    let mut p = mure::MureParams::default().with_keywords(&img, step);
    p.detector = mure::Detector { gain, sigma, offset: 0.0 };
    let t = Instant::now();
    let (out, mn) = mure::denoise(&img, Some(&flat), DN, &p).unwrap();
    let dt = t.elapsed();
    eprintln!("MURE 8 spins, flat compensation: {dt:?}; method noise σ {mn:.2} DN");
    // method noise per background patch vs hypothesis √(x/α + σ²) at the denoised level x. The calibrated frame is
    // the raw frame / flat, so the hypothesis noise in calibrated DN is divided by the flat's local value.
    let mut ok = 0;
    for &(x, y, _) in pats.iter().step_by((pats.len() / 5).max(1)).take(5) {
        let mnp: Vec<f32> = patch(&img, x, y, 64).iter().zip(patch(&out, x, y, 64)).map(|(a, b)| (a - b) * DN).collect();
        let lvl = median(&patch(&out, x, y, 64)) * DN;
        let f = median(&patch(&flat, x, y, 64));
        let hyp = ((lvl * f).max(0.0) / gain + sigma * sigma).sqrt() / f;
        let r = sd(&mnp) / hyp;
        eprintln!("  patch ({x},{y}) level {lvl:.1} DN flat {f:.3}: method noise {:.2} DN, hypothesis {hyp:.2} → ratio {r:.3}", sd(&mnp));
        if (r - 1.0).abs() <= 0.15 { ok += 1; }
    }
    // signal dependence: method noise vs hypothesis on 32² patches spanning levels (sky → galaxy disk), smooth regions only
    let mut lv: Vec<(usize, usize, f32)> = (4..img.height / 32 - 4).flat_map(|by| (4..img.width / 32 - 4).map(move |bx| (bx * 32, by * 32)))
        .map(|(x, y)| (x, y, median(&patch(&out, x, y, 32)) * DN)).collect();
    lv.sort_by(|a, b| a.2.total_cmp(&b.2));
    for q in [0.5f32, 0.99, 0.999, 0.9997] {
        let (x, y, l) = lv[((lv.len() - 1) as f32 * q) as usize];
        let mnp: Vec<f32> = patch(&img, x, y, 32).iter().zip(patch(&out, x, y, 32)).map(|(a, b)| (a - b) * DN).collect();
        let f = median(&patch(&flat, x, y, 32));
        let hyp = ((l * f).max(0.0) / gain + sigma * sigma).sqrt() / f;
        eprintln!("  level quantile {q}: ({x},{y}) {l:.0} DN: method noise {:.1} DN vs hypothesis {hyp:.1} (ratio {:.3})", sd(&mnp), sd(&mnp) / hyp);
    }
    // background σ reduction (diff-σ in the same 5 darkest patches) and galaxy core (top 1 %) mean change
    let red: Vec<f32> = dark5.iter().map(|&(x, y, _)| 1.0 - sd(&patch(&out, x, y, 64)) / sd(&patch(&img, x, y, 64))).collect();
    // top 1 % chosen on a σ = 2 blurred copy: choosing on the noisy values selects positive noise, which any denoiser
    // then removes (regression to the mean), so it would read as a loss of core flux
    let sel = darkfield::mask::gaussian_blur(&img.data, img.width, img.height, 2.0);
    let mut idx: Vec<usize> = (0..img.data.len()).collect();
    idx.sort_by(|&a, &b| sel[b].total_cmp(&sel[a]));
    let top = &idx[..idx.len() / 100];
    let (mi, mo) = (top.iter().map(|&i| img.data[i] as f64).sum::<f64>(), top.iter().map(|&i| out.data[i] as f64).sum::<f64>());
    eprintln!("background σ reduction per dark patch {red:?}; top-1 % mean change {:.3} %", 100.0 * (mo / mi - 1.0));
    write_png(&img, &out, "p07b_m101_mure");
    assert_eq!(ok, 5, "method noise within 15 % of the hypothesis in {ok}/5 patches");
    assert!(median(&red) >= 0.40, "background σ reduced by {red:?}");
    assert!((mo / mi - 1.0).abs() < 0.02);
}

/// Report only: MURE on an DarkField batch master (η > 1, registered). The hypothesis holds only approximately
/// (weighted, normalised integration); P07 §6 names the single frame as the acceptance case.
#[test]
#[ignore]
fn realdata_p07_m101_mure_master() {
    let m = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/m101b/MasterLight_M_101_Red_300s_g90.xisf"));
    let ls = lights("R", 1);
    if !m.exists() || ls.is_empty() { eprintln!("no master; skipping"); return; }
    let mut img = io::load(m).unwrap();
    let nan = img.data.iter().filter(|v| !v.is_finite()).count();
    eprintln!("master {}×{}: NCOMBINE {:?}, REGINTRP {:?}, EGAIN {:?}, {nan} NaN", img.width, img.height,
        img.keyword("NCOMBINE"), img.keyword("REGINTRP"), img.keyword("EGAIN"));
    let raw = io::load(&ls[0]).unwrap();
    let step = mure::adc_step(&raw, 65535.0);
    let egain: f32 = io::load_header(&ls[0]).unwrap().keyword("EGAIN").unwrap().parse().unwrap();
    let mut p = mure::MureParams::default().with_keywords(&img, step);
    p.detector = mure::Detector { gain: egain / step as f32, sigma: 29.9, offset: 0.0 }; // σ from the single-frame fit
    eprintln!("params: gain {:.4}, η {}, interp {:?}", p.detector.gain, p.combination, p.interp);
    match mure::denoise(&img, None, 65535.0, &p) {
        Err(e) => eprintln!("as loaded: Err({e})"),
        Ok((_, mn)) => eprintln!("as loaded: method noise {mn:.2} DN"),
    }
    // NaN borders filled with the median, as a Part B crop/fill would
    let md = median(&img.data);
    img.data.iter_mut().for_each(|v| if !v.is_finite() { *v = md });
    let t = Instant::now();
    let (out, mn) = mure::denoise(&img, None, 65535.0, &p).unwrap();
    let pats = sky_patches(&img);
    let red: Vec<f32> = pats.iter().take(5).map(|&(x, y, _)| 1.0 - sd(&patch(&out, x, y, 64)) / sd(&patch(&img, x, y, 64))).collect();
    let ratio: Vec<f32> = pats.iter().take(5).map(|&(x, y, _)| {
        let mnp: Vec<f32> = patch(&img, x, y, 64).iter().zip(patch(&out, x, y, 64)).map(|(a, b)| (a - b) * 65535.0).collect();
        let l = median(&patch(&out, x, y, 64)) * 65535.0;
        sd(&mnp) / (((l.max(0.0) / p.detector.gain + 29.9 * 29.9) / p.combination as f32).sqrt())
    }).collect();
    eprintln!("NaN filled: {:?}, method noise {mn:.2} DN; background σ reduction {red:?}; method noise / (single-frame hypothesis/√η) {ratio:?}", t.elapsed());
    write_png(&img, &out, "p07b_m101_mure_master");
}

#[test]
#[ignore]
fn realdata_p07_m101_ldd() {
    let ls = lights("B", 5);
    if ls.len() < 5 { eprintln!("no M101 data; skipping"); return; }
    let (dark, flat) = masters("Blue");
    let frames: Vec<Image> = ls.iter().map(|p| { let mut f = calibrated(p, &dark, &flat); f.data.iter_mut().for_each(|v| if !v.is_finite() { *v = 0.0 }); f }).collect();
    let t = Instant::now();
    let reference = stack::integrate(&frames).unwrap(); // unregistered: the defect pattern stays put (tutorial step 1)
    eprintln!("reference: 5 B 300 s frames, unregistered integrate {:?}", t.elapsed());
    for cols in [true, false] {
        let t = Instant::now();
        let r = pattern::detect(&reference, &pattern::LddParams { columns: cols, ..Default::default() }).unwrap();
        eprintln!("LDD {} (defaults): {} defects in {:?}: {}", if cols { "columns" } else { "rows" }, r.defects.len(), t.elapsed(),
            pattern::defects_to_text(&r.defects[..r.defects.len().min(12)]).replace('\n', "; "));
        let t = Instant::now();
        let rp = pattern::detect(&reference, &pattern::LddParams { columns: cols, partial: Some(Default::default()), ..Default::default() }).unwrap();
        eprintln!("  with partial lines (4σ, shift 50): {} defects ({} partial) in {:?}", rp.defects.len(), rp.defects.iter().filter(|d| d.range.is_some()).count(), t.elapsed());
        let lens: Vec<f32> = rp.defects.iter().filter_map(|d| d.range.map(|(a, b)| (b - a + 1) as f32)).collect();
        let n = if cols { reference.width } else { reference.height };
        let hist: Vec<usize> = (0..8).map(|k| rp.defects.iter().filter(|d| d.range.is_some() && d.pos * 8 / n == k).count()).collect();
        eprintln!("  partial segment length median {:.0} max {:.0}; per-eighth of the {} axis {hist:?}", median(&lens), lens.iter().copied().fold(0.0, f32::max), if cols { "x" } else { "y" });
        for th in [6.0f32, 8.0] {
            let rq = pattern::detect(&reference, &pattern::LddParams { columns: cols, partial: Some(pattern::Partial { threshold: th, shift: 50 }), ..Default::default() }).unwrap();
            eprintln!("  partial threshold {th}σ: {} partial", rq.defects.iter().filter(|d| d.range.is_some()).count());
        }
    }
    // LPS whole-image on each frame: column-median RMS (high-passed ±16) before/after, star flux change
    let colrms = |im: &Image| {
        let (w, h) = (im.width, im.height);
        let m: Vec<f32> = (0..w).map(|x| median(&(0..h).step_by(2).map(|y| im.data[y * w + x]).collect::<Vec<_>>())).collect();
        ((16..w - 16).map(|x| { let l = median(&m[x - 16..=x + 16]); (m[x] - l).powi(2) }).sum::<f32>() / (w - 32) as f32).sqrt()
    };
    let mut worst = 0.0f32;
    for (k, f) in frames.iter().enumerate() {
        let t = Instant::now();
        let (o, _) = pattern::subtract(f, &pattern::LpsParams::default()).unwrap();
        let dt = t.elapsed();
        let flux = |im: &Image, s: &stack::Star| {
            let (x, y) = (s.x.round() as usize, s.y.round() as usize);
            if x < 12 || y < 12 || x + 12 >= im.width || y + 12 >= im.height { return None; }
            let ap: Vec<f32> = (y - 4..=y + 4).flat_map(|yy| (x - 4..=x + 4).map(move |xx| (xx, yy))).map(|(xx, yy)| im.data[yy * im.width + xx]).collect();
            let an: Vec<f32> = (y - 10..=y + 10).flat_map(|yy| (x - 10..=x + 10).map(move |xx| (xx, yy)))
                .filter(|&(xx, yy)| (xx as i32 - x as i32).abs().max((yy as i32 - y as i32).abs()) >= 7).map(|(xx, yy)| im.data[yy * im.width + xx]).collect();
            let fl = ap.iter().sum::<f32>() - ap.len() as f32 * median(&an);
            (fl > 0.0).then_some(fl)
        };
        let stars = stack::detect_stars(f, 200); // per frame: the lights are dithered
        let ch: Vec<f32> = stars.iter().filter_map(|s| Some((flux(&o, s)? / flux(f, s)? - 1.0).abs())).collect();
        let mc = median(&ch);
        worst = worst.max(mc);
        eprintln!("LPS frame {k}: {dt:?}; column-median RMS {:.3e} → {:.3e}; median |star flux change| {:.3} % over {} stars",
            colrms(f), colrms(&o), 100.0 * mc, ch.len());
    }
    assert!(worst < 0.01, "star flux change {worst}");
}

fn write_png(a: &Image, b: &Image, name: &str) {
    // side-by-side 1024² centre crops with the same autostretch (median + [−1, +12] noise σ), for the report
    let (w, h) = (a.width, a.height);
    let (x0, y0, n) = (w / 2 - 512, h / 2 - 512, 1024);
    let crop = |im: &Image| patch(im, x0, y0, n);
    let ca = crop(a);
    let (m, s) = darkfield::median_sigma(&ca);
    let px: Vec<u8> = (0..n).flat_map(|y| (0..2 * n).map(move |x| (x, y))).map(|(x, y)| {
        let v = if x < n { a.data[(y0 + y) * w + x0 + x] } else { b.data[(y0 + y) * w + x0 + x - n] };
        (((v - m + s) / (13.0 * s)).clamp(0.0, 1.0).sqrt() * 255.0) as u8
    }).collect();
    let p = std::env::temp_dir().join(format!("{name}.png"));
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&p).unwrap()), 2 * n as u32, n as u32);
    e.set_color(png::ColorType::Grayscale);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&px).unwrap();
    eprintln!("wrote {}", p.display());
    let _ = h;
}
