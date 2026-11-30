//! P09 integration on the user's M101 data (read-only inputs). Frames are calibrated (300 s master dark, Red
//! master flat) and cropped to a 1024² centre window, unregistered: these tests measure background level and
//! rejection statistics, which don't need alignment. Peak memory ≈ 20 × 4 MB crops + one full frame (~65 MB).
//! Run: scripts/guard.sh 3000 900 cargo test --release --test realdata_integration -- --ignored --nocapture
use darkfield::integrate::*;
use darkfield::{io, median, stack, Image};

const M101: &str = "M101";
const N: usize = 20;
const CROP: usize = 1024;

fn crop(f: &Image) -> Image {
    let (x0, y0) = ((f.width - CROP) / 2, (f.height - CROP) / 2);
    let mut o = Image::new(CROP, CROP, 1);
    for y in 0..CROP { o.data[y * CROP..(y + 1) * CROP].copy_from_slice(&f.data[(y0 + y) * f.width + x0..(y0 + y) * f.width + x0 + CROP]); }
    o
}

/// 20 calibrated R lights (part1), cropped; None if the data set is absent.
fn lights() -> Option<Vec<Image>> {
    let dir = darkfield::testdata::root().join(M101).join("M101_part1");
    let cal = darkfield::testdata::root().join(M101).join("Calibration_Masters_G90");
    if !dir.exists() { return None; }
    let dark = io::load(&cal.join("masterDark_BIN-1_4656x3520_EXPOSURE-300.00s.fit")).ok()?;
    let flat = io::load(&cal.join("masterFlat_BIN-1_4656x3520_FILTER-Red_mono.fit")).ok()?;
    let mut flat = flat;
    let m = flat.data.iter().sum::<f32>() / flat.data.len() as f32;
    flat.data.iter_mut().for_each(|v| *v /= m);
    let mut names: Vec<_> = std::fs::read_dir(&dir).ok()?.filter_map(|e| e.ok()).map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().contains("_R_M 101_300")).collect();
    names.sort();
    Some(names.iter().take(N).map(|p| {
        let mut l = io::load(p).unwrap();
        stack::calibrate(&mut l, None, Some(&dark), Some(&flat)).unwrap();
        crop(&l)
    }).collect())
}

fn quantile(v: &[f32], q: f32) -> f32 {
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let k = ((s.len() as f32 * q) as usize).min(s.len() - 1);
    *s.select_nth_unstable_by(k, f32::total_cmp).1
}

#[test]
#[ignore]
fn realdata_p09_m101_black_level() {
    let Some(f) = lights() else { eprintln!("M101 absent; skipping"); return };
    // no rejection so the planted pixel reaches the output; additive normalisation as in the batch
    let p = Params { reject: Reject::None, range_low: None, ..Default::default() };
    let mut planted = f.clone();
    planted[3].data[CROP * 512 + 512] = -0.5;
    for mode in [OutOfRange::RescaleMinMax, OutOfRange::RescaleRobust] {
        let p = Params { out_of_range: mode, ..p.clone() };
        let (a, b) = (integrate(&f, None, &p).unwrap(), integrate(&planted, None, &p).unwrap());
        let (ma, mb) = (median(&a.image.data), median(&b.image.data));
        eprintln!("{mode:?}: median {ma:.6} → {mb:.6} (shift {:.2e}); 0.01% quantile {:.6}; out_min {:.5} → {:.5}; pedestal {:.2e} → {:.2e}; rescale {:?} → {:?}",
            (mb - ma).abs(), quantile(&a.image.data, 1e-4), a.stats.out_min, b.stats.out_min, a.stats.pedestal_added, b.stats.pedestal_added, a.stats.rescale, b.stats.rescale);
        match mode {
            OutOfRange::RescaleRobust => assert!((mb - ma).abs() < 1e-6),
            _ => assert!((mb - ma).abs() > 1e-4, "MinMax must show the issue"),
        }
    }
}

#[test]
#[ignore]
fn realdata_p09_m101_rejection_parity() {
    let Some(f) = lights() else { eprintln!("M101 absent; skipping"); return };
    for cut in [0.0f32, 5.0] {
        let t = std::time::Instant::now();
        let o = integrate(&f, None, &Params { winsorization_cutoff: cut, ..Default::default() }).unwrap();
        eprintln!("Winsorized 4/3 cutoff {cut}: rejected low {:.3}% high {:.3}%, median {:.6}, {:.2} s",
            o.stats.rejected_low_pct[0], o.stats.rejected_high_pct[0], median(&o.image.data), t.elapsed().as_secs_f32());
        assert!(o.stats.rejected_low_pct[0] + o.stats.rejected_high_pct[0] < 5.0);
    }
    for (name, p) in [("biweight", Params { combine: Combine::Biweight, reject: Reject::None, ..Default::default() }),
                      ("add+scale BWMV", Params { normalize: Normalize::AdditiveScaling, ..Default::default() }),
                      ("large-scale high (2,2)", Params { large_scale: Some(LargeScale { low: None, high: Some((2, 2)) }), ..Default::default() })] {
        let t = std::time::Instant::now();
        let o = integrate(&f, None, &p).unwrap();
        eprintln!("{name}: rejected low {:.3}% high {:.3}%, median {:.6}, {:.2} s", o.stats.rejected_low_pct[0], o.stats.rejected_high_pct[0], median(&o.image.data), t.elapsed().as_secs_f32());
    }
}
