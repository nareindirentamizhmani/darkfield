//! P07a on the user's real data (read-only inputs; PNGs go to the temp dir): MultiscaleTGVDenoise and
//! MultiscaleMedianTransform on the Rosette (Siril result.fit, linear RGB), and timings on the M101 RGB combine.
//! Run: cargo test --release --test realdata_denoise2 -- --ignored --nocapture
use darkfield::{color, denoise::{self, MmtParams}, gradient, io, median, process, progress::Progress, stack, tgv::{self, TgvParams}, Image};
use std::time::Instant;

const ROSETTE: &str = "RosetteNebula/result.fit";
const M101: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/m101b");

fn png(img: &Image, name: &str) -> String {
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let px: Vec<u8> = (0..n).flat_map(|i| (0..3).map(move |c| (i, c))).map(|(i, c)| {
        let v = img.data[c.min(img.channels - 1) * n + i];
        (if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 } * 255.0).round() as u8
    }).collect();
    let p = std::env::temp_dir().join(format!("p07a_{name}.png"));
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&p).unwrap()), w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&px).unwrap();
    p.display().to_string()
}

/// Star-free 64² sky patches: the 12 whose luminance median is closest to the median patch level, no 5σ star.
fn sky_patches(img: &Image) -> Vec<(usize, usize)> {
    let (w, h) = (img.width, img.height);
    let lum = &img.luminance();
    let stars = stack::detect_stars(img, usize::MAX);
    let mut p: Vec<(f32, usize, usize)> = (1..h / 64 - 1).flat_map(|by| (1..w / 64 - 1).map(move |bx| (bx * 64, by * 64)))
        .filter(|&(x, y)| !stars.iter().any(|s| (s.x as usize).wrapping_sub(x) < 64 + 8 && (s.y as usize).wrapping_sub(y) < 64 + 8))
        .map(|(x, y)| (median(&(y..y + 64).flat_map(|yy| (x..x + 64).map(move |xx| lum[yy * w + xx])).collect::<Vec<_>>()), x, y)).collect();
    // sky = patches closest to the median patch level (the darkest ones are clipped borders of the stack)
    p.retain(|q| q.0 > 0.0);
    let mid = median(&p.iter().map(|q| q.0).collect::<Vec<_>>());
    p.sort_by(|a, b| (a.0 - mid).abs().total_cmp(&(b.0 - mid).abs()));
    p.into_iter().take(12).map(|(_, x, y)| (x, y)).collect()
}

/// (median per-patch luminance σ, median σ of the 8×8-binned patch = mottle).
fn bg_noise(img: &Image, patches: &[(usize, usize)]) -> (f32, f32) {
    let w = img.width;
    let lum = &img.luminance();
    let sd = |v: &[f32]| { let m = v.iter().sum::<f32>() / v.len() as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt() };
    let s: Vec<f32> = patches.iter().map(|&(x, y)| sd(&(y..y + 64).flat_map(|yy| (x..x + 64).map(move |xx| lum[yy * w + xx])).collect::<Vec<_>>())).collect();
    let m: Vec<f32> = patches.iter().map(|&(x, y)| sd(&(0..64).map(|b| {
        let (bx, by) = (x + (b % 8) * 8, y + (b / 8) * 8);
        (by..by + 8).flat_map(|yy| (bx..bx + 8).map(move |xx| lum[yy * w + xx])).sum::<f32>() / 64.0
    }).collect::<Vec<_>>())).collect();
    (median(&s), median(&m))
}

/// Median FWHM (half-max widths along rows/columns) of the given stars, measured on `img`.
fn fwhm(img: &Image, stars: &[stack::Star]) -> f32 {
    let (w, h) = (img.width, img.height);
    let lum = img.luminance();
    let f: Vec<f32> = stars.iter().filter_map(|s| {
        let (x, y) = (s.x.round() as usize, s.y.round() as usize);
        if x < 16 || y < 16 || x + 16 >= w || y + 16 >= h { return None; }
        let at = |dx: i32, dy: i32| lum[(y as i32 + dy) as usize * w + (x as i32 + dx) as usize];
        let ring: Vec<f32> = (0..32).map(|k| { let a = k as f32 * std::f32::consts::TAU / 32.0; at((12.0 * a.cos()) as i32, (12.0 * a.sin()) as i32) }).collect();
        let (bg, pk) = (median(&ring), at(0, 0));
        if !(pk - bg > 0.005) || pk >= 0.98 { return None; }
        let half = bg + 0.5 * (pk - bg);
        let wd = |dx: i32, dy: i32| { let mut k = 0; while k < 12 && at(dx * (k + 1), dy * (k + 1)) > half { k += 1; }
            let (a, b) = (at(dx * k, dy * k), at(dx * (k + 1), dy * (k + 1))); k as f32 + if a > b { (a - half) / (a - b) } else { 0.0 } };
        Some(0.5 * (wd(1, 0) + wd(-1, 0) + wd(0, 1) + wd(0, -1)))
    }).collect();
    median(&f)
}

fn stretched(img: &Image, reference: &Image) -> Image {
    let mut o = img.clone();
    process::histogram_transform(&mut o, &process::auto_stretch_linked(reference, 0.15));
    o
}

#[test]
#[ignore]
fn realdata_p07_rosette_tgv() {
    let raw = io::load(&darkfield::testdata::root().join(ROSETTE)).unwrap();
    let (img, _, _) = gradient::remove_gradient(&raw, &gradient::GradientParams::default(), &[]).unwrap();
    eprintln!("Rosette {}×{}×{}", img.width, img.height, img.channels);
    let nm = tgv::noise_model(&img, true).unwrap();
    eprintln!("noise model σ {:?} correlation {:?}", nm.sigma, nm.correlation);
    let patches = sky_patches(&img);
    let stars: Vec<_> = stack::detect_stars(&img, 400).into_iter().skip(20).take(150).collect();
    let n5 = |im: &Image| stack::detect_stars(im, usize::MAX).len();
    // faint stars: the 200 faintest 5σ detections; peak above the local (12 px ring) median, measured at the same pixel
    let all = stack::detect_stars(&img, usize::MAX);
    let faint: Vec<_> = all[all.len().saturating_sub(200)..].to_vec();
    let peak = |im: &Image| -> Vec<f32> {
        let (w, h) = (im.width, im.height);
        let lum = im.luminance();
        faint.iter().filter_map(|s| {
            let (x, y) = (s.x.round() as usize, s.y.round() as usize);
            if x < 14 || y < 14 || x + 14 >= w || y + 14 >= h { return None; }
            let ring: Vec<f32> = (0..32).map(|k| { let a = k as f32 * std::f32::consts::TAU / 32.0;
                lum[(y as f32 + 12.0 * a.sin()) as usize * w + (x as f32 + 12.0 * a.cos()) as usize] }).collect();
            let pk = (y - 1..y + 2).flat_map(|yy| (x - 1..x + 2).map(move |xx| (xx, yy))).map(|(xx, yy)| lum[yy * w + xx]).fold(f32::MIN, f32::max);
            Some(pk - median(&ring))
        }).collect()
    };
    let p0 = peak(&img);
    let (s0, m0) = bg_noise(&img, &patches);
    let (f0, c0) = (fwhm(&img, &stars), n5(&img));
    for scales in [2, 4] {
        let t = Instant::now();
        let out = tgv::apply(&img, &TgvParams { scales, ..TgvParams::default() }, Progress::none()).unwrap();
        let dt = t.elapsed().as_secs_f32();
        let (s1, m1) = bg_noise(&out, &patches);
        let (f1, c1) = (fwhm(&out, &stars), n5(&out));
        let p1 = peak(&out);
        let ret = median(&p1.iter().zip(&p0).map(|(a, b)| a / b).collect::<Vec<_>>());
        eprintln!("  faint stars ({} of the faintest 5σ detections): median peak retention {:.2} (input peaks include +noise bias)", p0.len(), ret);
        eprintln!("TGV {scales} scales {dt:.1}s: bg σ {s0:.2e}→{s1:.2e} (−{:.0} %), mottle {m0:.2e}→{m1:.2e} (−{:.0} %), FWHM {f0:.2}→{f1:.2} ({:+.1} %), 5σ stars {c0}→{c1}",
            100.0 * (1.0 - s1 / s0), 100.0 * (1.0 - m1 / m0), 100.0 * (f1 / f0 - 1.0));
        eprintln!("PNG {} (input {})", png(&stretched(&out, &img), &format!("rosette_tgv{scales}")), png(&stretched(&img, &img), "rosette_in"));
        if scales == 2 {
            assert!(s1 <= 0.6 * s0, "background σ reduction {}", 1.0 - s1 / s0);
            assert!((f1 / f0 - 1.0).abs() <= 0.05, "FWHM change {}", f1 / f0 - 1.0);
            // faint-star loss: the detector's threshold is relative to the (now lower) noise, so count can rise
            assert!(c1 as f32 >= 0.9 * c0 as f32, "5σ stars {c0} → {c1}");
        }
    }
}

#[test]
#[ignore]
fn realdata_p07_rosette_mmt() {
    let raw = io::load(&darkfield::testdata::root().join(ROSETTE)).unwrap();
    let (lin, _, _) = gradient::remove_gradient(&raw, &gradient::GradientParams::default(), &[]).unwrap();
    let img = stretched(&lin, &lin);
    let patches = sky_patches(&lin);
    let stars: Vec<_> = stack::detect_stars(&lin, 400).into_iter().skip(20).take(150).collect();
    let t = Instant::now();
    let out = denoise::apply_mmt(&img, &MmtParams::preset(0.5)).unwrap();
    let dt = t.elapsed().as_secs_f32();
    let (s0, m0) = bg_noise(&img, &patches);
    let (s1, m1) = bg_noise(&out, &patches);
    let (f0, f1) = (fwhm(&img, &stars), fwhm(&out, &stars));
    // ringing: deepest dip below the input's local minimum (13×13 around each star); MLT preset 0.5 for reference
    let mlt = denoise::apply(&img, &denoise::Params::preset(0.5)).unwrap();
    let (w, n) = (img.width, img.width * img.height);
    let dip = |out: &Image| {
        let mut u = 0.0f32;
        for s in &stars {
            let (x, y) = (s.x as usize, s.y as usize);
            if x < 8 || y < 8 || x + 8 >= w || y + 8 >= img.height { continue; }
            for c in 0..img.channels {
                let win = || (y - 6..y + 7).flat_map(|yy| (x - 6..x + 7).map(move |xx| c * n + yy * w + xx));
                let lo = win().map(|i| img.data[i]).fold(f32::MAX, f32::min);
                let lo2 = win().map(|i| out.data[i]).fold(f32::MAX, f32::min);
                u = u.max(lo - lo2);
            }
        }
        u
    };
    let (undershoot, mlt_dip) = (dip(&out), dip(&mlt));
    let mut sharp = MmtParams::default();
    sharp.layers[1].bias = 0.3;
    let mut sharp_l = denoise::Params::default();
    sharp_l.layers[1].bias = 0.3;
    let (sd_m, sd_l) = (dip(&denoise::apply_mmt(&img, &sharp).unwrap()), dip(&denoise::apply(&img, &sharp_l).unwrap()));
    eprintln!("sharpen layer 2 bias 0.3: dip below local min MMT {sd_m:.2e} vs MLT {sd_l:.2e}");
    eprintln!("MMT preset 0.5 on stretched Rosette {dt:.1}s: bg σ {s0:.2e}→{s1:.2e} (−{:.0} %), mottle {m0:.2e}→{m1:.2e}, FWHM {f0:.2}→{f1:.2}, max dip below local min {undershoot:.2e} (MLT preset 0.5: {mlt_dip:.2e})",
        100.0 * (1.0 - s1 / s0));
    eprintln!("PNG {} (input {})", png(&out, "rosette_mmt"), png(&img, "rosette_stretched"));
    assert!(s1 < s0 && m1 <= m0, "noise reduction {}", 1.0 - s1 / s0);
    let (sl, _) = bg_noise(&mlt, &patches);
    eprintln!("MLT preset 0.5 on the same patches: bg σ {s0:.2e}→{sl:.2e} (−{:.0} %); sharpening dips MMT {sd_m:.2e} MLT {sd_l:.2e}; FWHM {f0:.2}→{f1:.2}",
        100.0 * (1.0 - sl / s0));
    // FWHM and dips on stretched, crowded data are reported, not asserted (stretched profiles are not Gaussian;
    // overlapping cluster stars make "local minimum" ill-defined); ringing-freedom is tested on a step in the unit tests
}

/// Performance budgets (P07 §4.5) on the M101 RGB combine, 16 MP (4627×3479×3).
#[test]
#[ignore]
fn realdata_p07_m101_performance() {
    let ld = |c: &str| io::load(&darkfield::testdata::root().join(M101).join(format!("MasterLight_M_101_{c}_300s_g90.xisf"))).unwrap();
    let (rgb, _) = color::combine(&ld("Red"), &ld("Green"), &ld("Blue"), None).unwrap();
    eprintln!("M101 {}×{}×{}", rgb.width, rgb.height, rgb.channels);
    let nm = tgv::noise_model(&rgb, true).unwrap();
    eprintln!("noise model σ {:?} correlation {:?}", nm.sigma, nm.correlation);
    let t = Instant::now();
    let _ = denoise::apply_mmt(&rgb, &MmtParams::preset(0.5)).unwrap();
    eprintln!("MMT median, 4 layers: {:.1}s (budget 6)", t.elapsed().as_secs_f32());
    let t = Instant::now();
    let _ = denoise::apply_mmt(&rgb, &MmtParams { transform: denoise::MedianTransform::MedianWavelet, ..MmtParams::preset(0.5) }).unwrap();
    eprintln!("MMT median-wavelet: {:.1}s (budget 8)", t.elapsed().as_secs_f32());
    for scales in [2, 8] {
        let t = Instant::now();
        let out = tgv::apply(&rgb, &TgvParams { scales, ..TgvParams::default() }, Progress::none()).unwrap();
        eprintln!("TGV {scales} scales: {:.1}s (budget {})", t.elapsed().as_secs_f32(), if scales == 2 { 25 } else { 40 });
        if scales == 2 { eprintln!("PNG {}", png(&stretched(&out, &rgb), "m101_tgv2")); }
    }
    let mut prev = Image::new(512, 512, 3);
    for c in 0..3 { for y in 0..512 { for x in 0..512 { prev.data[c * 512 * 512 + y * 512 + x] = rgb.data[c * rgb.width * rgb.height + (1500 + y) * rgb.width + 2000 + x]; } } }
    let t = Instant::now();
    let _ = tgv::apply(&prev, &TgvParams::default(), Progress::none()).unwrap();
    eprintln!("TGV 512² preview: {:.2}s (budget 1)", t.elapsed().as_secs_f32());
}


