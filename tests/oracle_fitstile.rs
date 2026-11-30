//! Tile-compressed FITS vs astropy (BSD, black box): rungs F1–F5 of plan/reqs/P05.
//! Make the probes: `python -I research/oracle/tools/fitstile_probe.py $FITSTILE_PROBES` (astropy + numpy),
//! then: FITSTILE_PROBES=<dir> cargo test --release --test oracle_fitstile -- --ignored --nocapture
use darkfield::{fitstile, io};
use std::time::Instant;

#[test]
#[ignore]
fn oracle_fitstile_rice_f1_f5() {
    let dir = std::env::var("FITSTILE_PROBES").expect("set FITSTILE_PROBES to the fitstile_probe.py output dir");
    let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".fz").map(str::to_string)).collect();
    names.sort();
    assert!(names.len() >= 25, "only {} probes", names.len());
    for n in &names {
        let ours = fitstile::read_tiled(&std::fs::read(format!("{dir}/{n}.fz")).unwrap()).unwrap_or_else(|e| panic!("{n}: {e}"));
        // astropy's own decode written as a plain FITS goes through the same normaliser, so equal
        // decoded values give equal normalised pixels.
        let refi = io::read_fits(&std::fs::read(format!("{dir}/{n}.ref.fits")).unwrap()).unwrap();
        assert_eq!((ours.width, ours.height, ours.channels), (refi.width, refi.height, refi.channels), "{n}");
        // Dithered floats: allow 1e-6 of ZSCALE-level noise relative to the normalised range.
        let tol = if n.starts_with("f3") || n.starts_with("f4") || n.contains("_q") { 1e-6 } else { 0.0 };
        let mut worst = 0f32;
        for (i, (a, b)) in ours.data.iter().zip(&refi.data).enumerate() {
            if a.is_nan() || b.is_nan() { assert!(a.is_nan() && b.is_nan(), "{n}: NaN mismatch at {i}: {a} vs {b}"); continue; }
            worst = worst.max((a - b).abs() / b.abs().max(1.0));
        }
        assert!(worst <= tol, "{n}: max rel diff {worst:e} > {tol:e}");
        if n == "f5_second_ext" {
            assert_eq!(ours.keyword("OBJECT"), Some("M 101"));
            assert_eq!(ours.cfa.as_ref().map(|c| c.pattern.as_str()), Some("RGGB"));
        }
        println!("{n:24} {}x{}x{} max rel diff {worst:e}", ours.width, ours.height, ours.channels);
    }
}

/// §4.8 budget: Rice read of a 16 MP RGB image ≤ 1.0 s. Needs `$FITSTILE_PROBES/big_rgb.fz`
/// (made by fitstile_probe.py --big).
#[test]
#[ignore]
fn oracle_fitstile_big_rgb_budget() {
    let dir = std::env::var("FITSTILE_PROBES").expect("set FITSTILE_PROBES");
    let b = std::fs::read(format!("{dir}/big_rgb.fz")).unwrap();
    let t = Instant::now();
    let img = fitstile::read_tiled(&b).unwrap();
    let dt = t.elapsed().as_secs_f64();
    println!("big_rgb {}x{}x{}: {dt:.3} s", img.width, img.height, img.channels);
    let r = io::read_fits(&std::fs::read(format!("{dir}/big_rgb.ref.fits")).unwrap()).unwrap();
    assert!(img.data == r.data, "big_rgb differs from astropy");
    assert!(dt <= 1.0, "{dt:.3} s > 1.0 s budget");
}
