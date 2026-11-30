//! Canon CR2 decoder vs rawpy (LibRaw) raw dumps of the user's Rosette frames (test oracle only).
//! Run: cargo test --release --test realdata_cr2 -- --ignored --nocapture
use darkfield::{cr2, io};
use std::{path::Path, time::Instant};

const DATA: &str = "RosetteNebula";
const REF: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/cr2ref");

#[test]
#[ignore]
fn realdata_cr2_rosette() {
    // (folder, file, EXPTIME, ISOSPEED)
    for (dir, name, exp, iso) in [("lights", "IMG_7568", "45", "1600"), ("darks", "IMG_7702", "45", "1600"), ("flats", "IMG_7290", "2.5", "100"), ("biases", "IMG_7724", "0.5", "1600")] {
        let p = darkfield::testdata::root().join(DATA).join(dir).join(format!("{name}.CR2"));
        let b = std::fs::read(&p).unwrap();
        let t = Instant::now();
        let (w, h, raw) = cr2::decode_raw(&b).unwrap();
        let dt = t.elapsed();
        let oracle: Vec<u16> = std::fs::read(format!("{REF}/{dir}_{name}.CR2.u16")).unwrap().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!((w, h), (3944, 2622));
        let bad = raw.iter().zip(&oracle).filter(|(a, b)| a != b).count();
        assert_eq!(bad, 0, "{dir}: {bad} raw values differ from the oracle");
        let img = io::load(&p).unwrap();
        assert_eq!((img.width, img.height, img.channels, img.cfa.as_ref().unwrap().pattern.as_str()), (3908, 2602, 1, "RGGB"));
        for y in 0..2602 { for x in 0..3908 {
            assert_eq!((img.data[y * 3908 + x] * 65535.0).round() as u16, oracle[(y + 18) * 3944 + x + 30], "{dir} visible ({x},{y})");
        } }
        let hd = io::load_header(&p).unwrap();
        assert_eq!((hd.width, hd.height, hd.channels, hd.cfa), (3908, 2602, 1, true));
        assert_eq!(hd.keyword("CR2CROP"), Some("table"), "{dir}: 40D crop must come from the per-body table");
        assert_eq!((hd.keyword("EXPTIME"), hd.keyword("ISOSPEED"), hd.keyword("INSTRUME")), (Some(exp), Some(iso), Some("Canon EOS 40D")), "{dir}");
        println!("{dir}/{name}: bit-exact, decode {:.0} ms, DATE-OBS {:?}", dt.as_secs_f64() * 1e3, hd.keyword("DATE-OBS"));
    }
}

/// Integration check: plan + full batch run on all Rosette CR2 frames, compared with Siril's stack.
/// Run: cargo test --release --test realdata_cr2 realdata_cr2_stack -- --ignored --nocapture
#[test]
#[ignore]
fn realdata_cr2_stack() {
    use darkfield::{batch, grade, stack};
    let mut frames = vec![];
    for (dir, k) in [("lights", batch::Kind::Light), ("darks", batch::Kind::Dark), ("flats", batch::Kind::Flat), ("biases", batch::Kind::Bias)] {
        let mut ps: Vec<_> = std::fs::read_dir(darkfield::testdata::root().join(DATA).join(dir)).unwrap().map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cr2"))).collect();
        ps.sort();
        for p in ps { frames.push(batch::read_frame(&p, k).unwrap()); }
    }
    for k in [batch::Kind::Light, batch::Kind::Dark, batch::Kind::Flat, batch::Kind::Bias] {
        let mut s: Vec<_> = frames.iter().filter(|f| f.kind == k).map(|f| format!("{}s/ISO{:?}", f.exposure, f.gain)).collect();
        s.sort(); s.dedup();
        println!("{k:?}: {} frames, {s:?}", frames.iter().filter(|f| f.kind == k).count());
    }
    let plan = batch::plan(frames);
    print!("{}", plan.describe());
    println!("peak_bytes {:.2} GB, temp disk {:.2} GB", plan.peak_bytes(false) as f64 / 1e9, plan.temp_disk_bytes(false) as f64 / 1e9);
    if std::env::var("CR2_PLAN_ONLY").is_ok() { return; }
    let out_dir = Path::new(REF).parent().unwrap().join("cr2stack");
    let opt = batch::RunOptions { out_dir, cfa_override: None, optimize_dark: false, reject_k: 3.0, max_memory: 16_000_000_000, cosmetic: None,
        integration: Default::default(), rejection_maps: false, local_norm: None, registration: Default::default(), ..Default::default() };
    let t = Instant::now();
    let outs = batch::run(&plan, &opt, &std::sync::atomic::AtomicBool::new(false), &mut |s| println!("{s}")).unwrap();
    println!("run {:.0} s → {outs:?}", t.elapsed().as_secs_f64());
    let mine = io::load(&outs[0]).unwrap();
    let siril = io::load(&darkfield::testdata::root().join(DATA).join("result.fit")).unwrap();
    for (n, im) in [("DarkField", &mine), ("Siril", &siril)] {
        let g = grade::grade(im, 200);
        println!("{n}: {}x{}x{}, stars {}, FWHM {:.2}, ecc {:.2}, noise {:.5}, bg {:.4}", im.width, im.height, im.channels, g.stars, g.fwhm, g.eccentricity, g.noise, g.background);
    }
    let rp = stack::RegParams::default();
    let r = stack::register(&stack::detect_stars(&siril, 200), &stack::detect_stars(&mine, 200), &rp).unwrap();
    let (dx, dy, rot, sc) = r.transform.describe(mine.width, mine.height);
    println!("mine → Siril: dx {dx:.1} dy {dy:.1} rot {rot:.3}° scale {sc:.5}, {} stars, rms {:.2} px", r.matches, r.rms);
}
