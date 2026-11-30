//! P05b real-data checks on the user's M101 frames (read-only; outputs under temp_dir).
//! .fz: `python -I research/oracle/tools/fitstile_probe.py $FITSTILE_PROBES --m101 <M101 light>` first.
//! Run: FITSTILE_PROBES=<dir> cargo test --release --test realdata_formats_p05b -- --ignored --nocapture
use darkfield::{fitstile, io, progress::Progress, ser};
use std::{path::Path, time::Instant};

const M101: &str = "M101/M101_short_exposure";

fn first_light() -> std::path::PathBuf {
    let mut v: Vec<_> = std::fs::read_dir(M101).unwrap().filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == "fits")).collect();
    v.sort();
    v.remove(0)
}

#[test]
#[ignore]
fn realdata_p05b_m101_fz_equals_fits() {
    let dir = std::env::var("FITSTILE_PROBES").expect("set FITSTILE_PROBES");
    let orig = io::load(&first_light()).unwrap();
    let t = Instant::now();
    let rice = fitstile::read_tiled(&std::fs::read(format!("{dir}/m101_rice.fz")).unwrap()).unwrap();
    println!("m101 RICE_1 {}x{}: {:.3} s", rice.width, rice.height, t.elapsed().as_secs_f64());
    // lossless Rice of the uint16 frame: identical pixels and keywords to the original FITS
    assert_eq!(rice.data, orig.data);
    for k in ["EXPTIME", "DATE-OBS", "FILTER", "INSTRUME"] {
        assert_eq!(rice.keyword(k), orig.keyword(k), "{k}");
    }
    // quantised float copy: matches astropy's own decode
    let q = fitstile::read_tiled(&std::fs::read(format!("{dir}/m101_q.fz")).unwrap()).unwrap();
    let r = io::read_fits(&std::fs::read(format!("{dir}/m101_q.ref.fits")).unwrap()).unwrap();
    let worst = q.data.iter().zip(&r.data).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    println!("m101 quantised: max |Δ| vs astropy {worst:e}");
    assert!(worst <= 1e-6, "{worst}");
}

/// A SER built from three real M101 frames (16-bit, little-endian data, flag 0): frames and
/// byte-order detection on real sky, extraction to XISF and timings vs the §4.8 budgets.
#[test]
#[ignore]
fn realdata_p05b_m101_ser() {
    let mut v: Vec<_> = std::fs::read_dir(M101).unwrap().filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == "fits")).collect();
    v.sort();
    let imgs: Vec<_> = v[..3].iter().map(|p| io::load(p).unwrap()).collect();
    let (w, h) = (640usize, 480usize); // planetary-size crop from the image centre
    let (x0, y0) = ((imgs[0].width - w) / 2, (imgs[0].height - h) / 2);
    let dir = std::env::temp_dir().join(format!("darkfield-p05b-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (flag, name) in [(0, "le_flag0.ser"), (1, "le_flag1.ser")] {
        let mut b = b"LUCAM-RECORDER".to_vec();
        for x in [0i32, 0, flag, w as i32, h as i32, 16, 3] { b.extend_from_slice(&x.to_le_bytes()); }
        b.resize(178, 0);
        for img in &imgs { for y in 0..h { for x in 0..w {
            b.extend_from_slice(&((img.data[(y0 + y) * img.width + x0 + x] * 65535.0).round() as u16).to_le_bytes());
        } } }
        let p = dir.join(name);
        std::fs::write(&p, &b).unwrap();
        let t = Instant::now();
        let hd = ser::read_header(&p).unwrap();
        let th = t.elapsed();
        assert!(hd.little_endian, "{name}: {:?}", hd.notes);
        let t = Instant::now();
        let f1 = ser::read_frame(&p, &hd, 1).unwrap();
        let tf = t.elapsed();
        println!("{name}: header+detect {:.2} ms, frame {:.2} ms, {:?}", th.as_secs_f64() * 1e3, tf.as_secs_f64() * 1e3, hd.notes);
        for y in [0, 239, 479] { for x in [0, 320, 639] {
            assert_eq!(f1.data[y * w + x], imgs[1].data[(y0 + y) * imgs[1].width + x0 + x], "({x},{y})");
        } }
        let out = ser::extract_frames(&p, &dir, 0..3, Progress::none()).unwrap();
        assert_eq!(io::load(Path::new(&out[2])).unwrap().data.len(), w * h);
    }
    // §4.8 budget: extract 1000 frames (640×480×16) ≤ 10 s. Frame data cycles the three real crops.
    let one = std::fs::read(dir.join("le_flag0.ser")).unwrap();
    let fb = w * h * 2;
    let mut b = one[..178].to_vec();
    b[38..42].copy_from_slice(&1000i32.to_le_bytes());
    for i in 0..1000 { b.extend_from_slice(&one[178 + (i % 3) * fb..178 + (i % 3 + 1) * fb]); }
    let p = dir.join("long.ser");
    std::fs::write(&p, &b).unwrap();
    let out = dir.join("long");
    std::fs::create_dir_all(&out).unwrap();
    let t = Instant::now();
    assert_eq!(ser::extract_frames(&p, &out, 0..1000, Progress::none()).unwrap().len(), 1000);
    let dt = t.elapsed().as_secs_f64();
    println!("extract 1000 frames: {dt:.2} s (budget 10 s)");
    assert!(dt <= 10.0);
    std::fs::remove_dir_all(&dir).ok();
}
