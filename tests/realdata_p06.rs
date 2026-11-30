//! P06 real-data checks on the user's datasets (read-only inputs; outputs under temp_dir()/darkfield-p06).
//! Run one at a time under scripts/guard.sh, e.g.
//!   scripts/guard.sh 6000 1800 cargo test --release --test realdata_p06 realdata_debayer -- --ignored --nocapture
use darkfield::{batch, debayer, drizzle, grade, io, stack, Image};
use std::path::{Path, PathBuf};
use std::time::Instant;

const ROSETTE: &str = "RosetteNebula";
const M101: &str = "M101";

fn files(dir: &Path, ext: &[&str]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|r| r.filter_map(|e| e.ok()).map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| ext.iter().any(|x| e.eq_ignore_ascii_case(x)))).collect()).unwrap_or_default();
    v.sort();
    v
}
fn out_dir(n: &str) -> PathBuf { let d = std::env::temp_dir().join("darkfield-p06").join(n); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); d }

/// Robust σ of (R − G) and (B − G) on background pixels (luminance below its median).
fn chroma_noise(img: &Image) -> f32 {
    let n = img.width * img.height;
    let lum = img.luminance();
    let med = darkfield::median(&lum);
    let mut rg = vec![];
    let mut bg = vec![];
    for i in (0..n).step_by(7) { if lum[i] < med { rg.push(img.data[i] - img.data[n + i]); bg.push(img.data[2 * n + i] - img.data[n + i]); } }
    0.5 * (darkfield::median_sigma(&rg).1 + darkfield::median_sigma(&bg).1)
}

/// Colour fringing: around the 50 brightest unsaturated stars, mean |(R − B) − median ring (R − B)| in a 3–6 px annulus.
fn fringing(img: &Image) -> f32 {
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let stars = stack::detect_stars(img, 400);
    let mut tot = 0.0;
    let mut k = 0;
    for s in stars.iter() {
        if k >= 50 { break; }
        let (cx, cy) = (s.x.round() as isize, s.y.round() as isize);
        if cx < 8 || cy < 8 || cx >= w as isize - 8 || cy >= h as isize - 8 { continue; }
        let peak = (0..3).map(|c| img.data[c * n + cy as usize * w + cx as usize]).fold(0f32, f32::max);
        if peak > 0.95 { continue; }
        let mut d = vec![];
        for dy in -6..=6isize { for dx in -6..=6isize {
            let r2 = dx * dx + dy * dy;
            if !(9..=36).contains(&r2) { continue; }
            let i = (cy + dy) as usize * w + (cx + dx) as usize;
            d.push(img.data[i] - img.data[2 * n + i]);
        }}
        let m = darkfield::median(&d);
        tot += d.iter().map(|v| (v - m).abs()).sum::<f32>() / d.len() as f32;
        k += 1;
    }
    tot / k.max(1) as f32
}

#[test]
#[ignore]
fn realdata_debayer_rosette_vng_vs_bilinear() {
    let light = darkfield::testdata::root().join(ROSETTE).join("lights/IMG_7568.CR2");
    if !light.exists() { eprintln!("Rosette data absent; skipping"); return; }
    let biases: Vec<Image> = files(&darkfield::testdata::root().join(ROSETTE).join("biases"), &["cr2"]).iter().take(5).map(|p| io::load(p).unwrap()).collect();
    let mb = stack::master_bias(&biases).unwrap();
    let mut img = io::load(&light).unwrap();
    stack::calibrate(&mut img, Some(&mb), None, None).unwrap();
    stack::auto_pedestal(&mut img, 1e-4);
    let cfa = img.cfa.clone().unwrap();
    let t = Instant::now();
    let v = debayer::debayer(&img, &cfa, debayer::Method::Vng).unwrap();
    let tv = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let b = debayer::debayer(&img, &cfa, debayer::Method::Bilinear).unwrap();
    let tb = t.elapsed().as_secs_f64();
    let (gv, gb) = (grade::grade(&v, 200), grade::grade(&b, 200));
    let (cv, cb) = (chroma_noise(&v), chroma_noise(&b));
    let (fv, fb) = (fringing(&v), fringing(&b));
    println!("grade (luminance pixel) noise: VNG {:.3e}, bilinear {:.3e}", gv.noise, gb.noise);
    println!("VNG     : FWHM {:.3} px, stars {}, chroma σ {cv:.3e}, fringing {fv:.3e}, {tv:.3} s", gv.fwhm, gv.stars);
    println!("Bilinear: FWHM {:.3} px, stars {}, chroma σ {cb:.3e}, fringing {fb:.3e}, {tb:.3} s", gb.fwhm, gb.stars);
    println!("ratios VNG/bilinear: FWHM {:.3}, chroma {:.3}, fringing {:.3}", gv.fwhm / gb.fwhm, cv / cb, fv / fb);
    assert!(gv.fwhm <= gb.fwhm * 1.0 + 1e-3, "FWHM {} vs {}", gv.fwhm, gb.fwhm);
    assert!(cv <= cb * 1.0, "chroma {cv} vs {cb}");
    assert!(fv <= 0.8 * fb, "fringing {fv} vs {fb}");
    assert!(tv <= 0.6, "VNG {tv} s");
}

/// Star-registers `paths` (debayered with VNG, uncalibrated) against the first, keeping only star lists and transforms.
fn transforms(paths: &[PathBuf]) -> (Vec<stack::Transform>, usize, usize, f32) {
    let rp = stack::RegParams::default();
    let load = |p: &Path| { let i = io::load(p).unwrap(); let c = i.cfa.clone(); match c { Some(c) => debayer::debayer(&i, &c, debayer::Method::Vng).unwrap(), None => i } };
    let r0 = load(&paths[0]);
    let (w, h) = (r0.width, r0.height);
    let fw = grade::grade(&r0, 200).fwhm;
    let refs = stack::detect_stars(&r0, rp.stars());
    drop(r0);
    let mut ts = vec![stack::Transform::identity()];
    for p in &paths[1..] {
        let img = load(p);
        match stack::register(&refs, &stack::detect_stars(&img, rp.stars()), &rp) { Ok(r) => ts.push(r.transform), Err(e) => eprintln!("  {}: {e}", p.display()) }
    }
    (ts, w, h, fw)
}

fn spread(ts: &[stack::Transform], w: usize, h: usize) -> f64 {
    let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = ts.iter().map(|t| { let t = *t; Box::new(move |x: f64, y: f64| t.map(x, y)) as _ }).collect();
    drizzle::dither_spread(&maps.iter().map(|m| m.as_ref()).collect::<Vec<_>>(), w, h)
}

#[test]
#[ignore]
fn realdata_drizzle_rosette_dither() {
    let lights = files(&darkfield::testdata::root().join(ROSETTE).join("lights"), &["cr2"]);
    if lights.is_empty() { eprintln!("Rosette data absent; skipping"); return; }
    let t = Instant::now();
    let (ts, w, h, fw) = transforms(&lights);
    let sp = spread(&ts, w, h);
    let sp40 = spread(&ts.iter().step_by(3).copied().collect::<Vec<_>>(), w, h);
    println!("Rosette: {} of {} lights registered, reference FWHM {fw:.2} px, dither spread {sp:.2} px (every 3rd: {sp40:.2} px), {:.0} s", ts.len(), lights.len(), t.elapsed().as_secs_f64());
    for (k, t) in ts.iter().enumerate().take(12) { let (dx, dy, r, _) = t.describe(w, h); println!("  {k}: dx {dx:.2} dy {dy:.2} rot {r:.3}°"); }
    assert!(sp.is_finite() && fw.is_finite());
}

/// Batch run (lights + biases, VNG) with a drizzle pass; returns (VNG master, drizzled master, weights, log, secs).
fn rosette_batch(name: &str, dp: drizzle::Params) -> Option<(Image, Image, Image, Vec<String>, f64)> {
    let lights = files(&darkfield::testdata::root().join(ROSETTE).join("lights"), &["cr2"]);
    if lights.is_empty() { return None; }
    let mut frames: Vec<batch::Frame> = lights.iter().step_by(3).map(|p| batch::read_frame(p, batch::Kind::Light).unwrap()).collect();
    for p in files(&darkfield::testdata::root().join(ROSETTE).join("biases"), &["cr2"]).iter().take(9) { frames.push(batch::read_frame(p, batch::Kind::Bias).unwrap()); }
    let plan = batch::plan(frames);
    println!("plan: peak {:.2} GB + drizzle {:.2} GB, temp disk {:.2} GB + CFA {:.2} GB", plan.peak_bytes(false) as f64 / 1e9, plan.drizzle_bytes(&dp) as f64 / 1e9,
        plan.temp_disk_bytes(false) as f64 / 1e9, plan.drizzle_temp_bytes() as f64 / 1e9);
    let opt = batch::RunOptions { out_dir: out_dir(name), reject_k: 3.0, max_memory: 6_000_000_000, drizzle: Some(dp), ..Default::default() };
    let mut log = vec![];
    let t = Instant::now();
    let outs = batch::run(&plan, &opt, &std::sync::atomic::AtomicBool::new(false), &mut |s| { if !s.starts_with("  IMG") && !s.starts_with("  drizzle IMG") { println!("{s}"); } log.push(s) }).unwrap();
    let secs = t.elapsed().as_secs_f64();
    Some((io::load(&outs[0]).unwrap(), io::load(&outs[1]).unwrap(), io::load(&outs[2]).unwrap(), log, secs))
}

fn report(tag: &str, m: &Image, d: &Image, wt: &Image, log: &[String], secs: f64, scale: f64) -> (f32, f32, f32, f32, f64) {
    let (gm, gd) = (grade::grade(m, 200), grade::grade(d, 200));
    let cov: f64 = d.keyword("DRIZCOV").unwrap().parse().unwrap();
    let (iw, ih) = (wt.width, wt.height);
    let interior: Vec<f32> = (0..wt.channels).flat_map(|c| { let p = wt.plane(c); (ih / 4..3 * ih / 4).flat_map(move |y| (iw / 4..3 * iw / 4).step_by(3).map(move |x| p[y * iw + x])) }).collect();
    let wmed = darkfield::median(&interior);
    let per: Vec<f32> = log.iter().filter_map(|l| l.trim().strip_prefix("drizzle IMG")?.rsplit(", ").next()?.trim_end_matches(" s").parse().ok()).collect();
    let pf = per.iter().sum::<f32>() / per.len().max(1) as f32;
    println!("{tag}: master FWHM {:.3} noise {:.3e} | drizzle {}x{} FWHM {:.3} (÷scale {:.3}) noise {:.3e} | coverage {cov:.4}, interior weight median {wmed:.3}, {:.2} s/frame, run {secs:.0} s",
        gm.fwhm, gm.noise, d.width, d.height, gd.fwhm, gd.fwhm / scale as f32, gd.noise, pf);
    for l in log.iter().filter(|l| l.contains("dither spread") || l.contains("recommended")) { println!("  log: {}", l.trim()); }
    // rejection on real data: rejected / (used + rejected) over all drizzle frames, and star flux master vs drizzle
    let (mut u, mut r) = (0f64, 0f64);
    for l in log.iter().filter_map(|l| l.trim().strip_prefix("drizzle ")) {
        let mut it = l.split(", ");
        let used = it.next().and_then(|a| a.rsplit(' ').nth(1)).and_then(|v| v.parse::<f64>().ok());
        let rej = it.next().and_then(|a| a.split(' ').next()).and_then(|v| v.parse::<f64>().ok());
        if let (Some(a), Some(b)) = (used, rej) { u += a; r += b; }
    }
    println!("{tag}: rejected {:.4}% of drizzled samples; star flux master {:.4e} drizzle {:.4e} (ratio {:.4})", 100.0 * r / (u + r).max(1.0), gm.star_flux, gd.star_flux, gd.star_flux / gm.star_flux);
    (gm.fwhm, gd.fwhm, gm.noise, gd.noise, cov)
}

#[test]
#[ignore]
fn realdata_drizzle_rosette_cfa1x() {
    let rej = if std::env::var("P06_NOREJ").is_ok() { None } else { Some((4.0, 3.0)) };
    let Some((m, d, wt, log, secs)) = rosette_batch("cfa1x", drizzle::Params { scale: 1.0, drop_shrink: 0.9, reject: rej, ..Default::default() }) else { eprintln!("absent"); return };
    let (fm, fd, nm, nd, cov) = report("CFA 1x", &m, &d, &wt, &log, secs, 1.0);
    let spread: f64 = log.iter().find_map(|l| l.trim().strip_prefix("dither spread ")?.trim_end_matches(" px").parse().ok()).unwrap_or(0.0);
    if spread >= 1.0 {
        assert!(cov >= 0.98, "coverage {cov}");
        assert!(fd <= fm * 1.02, "FWHM {fd} vs {fm}");
        assert!(nd <= nm * 1.15, "noise {nd} vs {nm}");
    } else {
        assert!(log.iter().any(|l| l.contains("barely dithered")), "warning expected at spread {spread}");
    }
}

#[test]
#[ignore]
fn realdata_drizzle_rosette_2x() {
    let Some((m, d, wt, log, secs)) = rosette_batch("cfa2x", drizzle::Params { scale: 2.0, drop_shrink: 0.7, ..Default::default() }) else { eprintln!("absent"); return };
    assert_eq!((d.width, d.height), (2 * m.width, 2 * m.height));
    let (fm, fd, _, _, _) = report("CFA 2x", &m, &d, &wt, &log, secs, 2.0);
    println!("accumulator {:.2} GB", drizzle::accumulator_bytes(m.width, m.height, 3, &drizzle::Params { scale: 2.0, ..Default::default() }) as f64 / 1e9);
    assert!(fd / 2.0 <= fm * 1.05, "FWHM/2 {} vs {fm}", fd / 2.0);
}

#[test]
#[ignore]
fn realdata_drizzle_m101_mono() {
    let dir = darkfield::testdata::root().join(M101).join("M101_part1");
    let lights: Vec<PathBuf> = files(&dir, &["fits", "fit"]).into_iter().filter(|p| p.file_name().unwrap().to_string_lossy().contains("_R_")).take(20).collect();
    if lights.len() < 3 { eprintln!("M101 data absent; skipping"); return; }
    let mut frames: Vec<batch::Frame> = lights.iter().map(|p| batch::read_frame(p, batch::Kind::Light).unwrap()).collect();
    let cal = darkfield::testdata::root().join(M101).join("Calibration_Masters_G90");
    for p in files(&cal, &["fit"]) {
        let n = p.file_name().unwrap().to_string_lossy().into_owned();
        if n.contains("EXPOSURE-300") { frames.push(batch::read_frame(&p, batch::Kind::Dark).unwrap()); }
        if n.contains("FILTER-Red") { frames.push(batch::read_frame(&p, batch::Kind::Flat).unwrap()); }
    }
    let plan = batch::plan(frames);
    print!("{}", plan.describe());
    let dp = drizzle::Params { scale: 1.0, ..Default::default() };
    let opt = batch::RunOptions { out_dir: out_dir("m101"), reject_k: 3.0, max_memory: 6_000_000_000, drizzle: Some(dp), ..Default::default() };
    let mut log = vec![];
    let t = Instant::now();
    let outs = batch::run(&plan, &opt, &std::sync::atomic::AtomicBool::new(false), &mut |s| { if !s.contains(".fits") { println!("{s}"); } log.push(s) }).unwrap();
    let secs = t.elapsed().as_secs_f64();
    let (m, d, wt) = (io::load(&outs[0]).unwrap(), io::load(&outs[1]).unwrap(), io::load(&outs[2]).unwrap());
    assert_eq!(d.channels, 1, "mono path");
    let (_, _, _, _, cov) = report("M101 R mono 1x", &m, &d, &wt, &log, secs, 1.0);
    let spread: f64 = log.iter().find_map(|l| l.trim().strip_prefix("dither spread ")?.trim_end_matches(" px").parse().ok()).unwrap_or(0.0);
    if spread >= 1.0 { assert!(cov >= 0.98, "coverage {cov}"); }
}
