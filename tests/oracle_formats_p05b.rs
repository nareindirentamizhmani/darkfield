//! P05b vs the PixInsight black box. Make the inputs: `python -I research/oracle/tools/ser_probe.py DIR`, copy
//! some fitstile_probe.py `.fz` files into DIR, list the SER/.fz names in DIR/open.txt, then run
//! `PixInsight -n --automation-mode --no-focus-stealing -r=research/oracle/tools/formats_p05b.js,DIR --force-exit`.
//! Run: PI_FORMATS=DIR cargo test --release --test oracle_formats -- --ignored --nocapture
use darkfield::{fitstile, xisfcodec};

/// Decode the image block of a PixInsight XISF (attachment) with `xisfcodec`; returns (geometry, UInt16 samples).
fn decode_pi(b: &[u8]) -> (Vec<usize>, Vec<u16>, String) {
    let hlen = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let xml = std::str::from_utf8(&b[16..16 + hlen]).unwrap();
    let doc = roxmltree::Document::parse(xml).unwrap();
    let img = doc.descendants().find(|n| n.has_tag_name("Image")).unwrap();
    let g: Vec<usize> = img.attribute("geometry").unwrap().split(':').map(|v| v.parse().unwrap()).collect();
    let loc: Vec<usize> = img.attribute("location").unwrap().split(':').skip(1).map(|v| v.parse().unwrap()).collect();
    let blk = &b[loc[0]..loc[0] + loc[1]];
    let comp = img.attribute("compression").unwrap_or("none").to_string();
    let raw = match img.attribute("compression") {
        Some(c) => xisfcodec::decompress(&xisfcodec::parse_compression(c, img.attribute("subblocks")).unwrap(), blk).unwrap(),
        None => blk.to_vec(),
    };
    (g, raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(), comp)
}

#[test]
#[ignore]
fn oracle_formats_xisf_codecs_x1_x2() {
    let dir = std::env::var("PI_FORMATS").expect("set PI_FORMATS");
    let mut seen = vec![];
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if !name.starts_with("x_") || name.contains("noise") { continue; }
        let (g, px, comp) = decode_pi(&std::fs::read(&p).unwrap());
        assert_eq!(g, vec![512, 384, 3], "{name}");
        // formats.js ramp, planar: (x·37 + y·11 + 5000·(c+1)) mod 65536, written to a UInt16 window
        let mut bad = 0;
        for c in 0..3 { for y in 0..384 { for x in 0..512 {
            let want = ((x * 37 + y * 11 + 5000 * (c + 1)) % 65536) as u16;
            if px[(c * 384 + y) * 512 + x].abs_diff(want) > 1 { bad += 1; }
        } } }
        println!("{name:22} {comp:24} bad={bad}");
        assert_eq!(bad, 0, "{name}");
        seen.push(comp);
    }
    for codec in ["zlib:", "zlib+sh:", "lz4:", "lz4+sh:", "lz4hc:", "lz4hc+sh:", "zstd:", "zstd+sh:"] {
        assert!(seen.iter().any(|c| c.starts_with(codec)), "no PixInsight file with {codec}");
    }
    // X2: an incompressible 16 MP image — PixInsight stores it without compression (no subblocks needed)
    let (g, px, comp) = decode_pi(&std::fs::read(format!("{dir}/x_noise_zstd_sh.xisf")).unwrap());
    println!("x_noise_zstd_sh: {g:?} compression={comp}");
    assert_eq!(px.len(), 4627 * 3479 * 3);
}

/// F6: PixInsight's reading of our `.fz` probes vs ours. Findings (formats.md): PixInsight keeps FITS rows
/// top-down while `io::read_fits` (and so `read_tiled`) flips bottom-up for every FITS, a pre-existing global
/// convention; after undoing the flip, integers are identical and quantised floats differ only by
/// PixInsight's affine rescale to [0,1] (residual < 1e-6). NaN pixels differ (PixInsight replaces them).
#[test]
#[ignore]
fn oracle_formats_fitstile_f6() {
    let dir = std::env::var("PI_FORMATS").expect("set PI_FORMATS");
    for (fz, out) in [("f1_u16", "o_f1_u16_fz_0"), ("f5_second_ext", "o_f5_second_ext_fz_1"), ("f3_d1_s1", "o_f3_d1_s1_fz_0"), ("f4_d2", "o_f4_d2_fz_0")] {
        let mut ours = fitstile::read_tiled(&std::fs::read(format!("{dir}/{fz}.fz")).unwrap()).unwrap();
        {
            let (w, h) = (ours.width, ours.height);
            let d = ours.data.clone();
            for y in 0..h { ours.data[y * w..(y + 1) * w].copy_from_slice(&d[(h - 1 - y) * w..(h - y) * w]); }
        }
        let pi = darkfield::io::load(std::path::Path::new(&format!("{dir}/{out}.xisf"))).unwrap();
        assert_eq!((ours.width, ours.height), (pi.width, pi.height), "{fz}");
        // Both are on PixInsight-normalised [0,1]? Report the best affine fit and the residual.
        let (n, mut sx, mut sy, mut sxx, mut sxy) = (ours.data.len() as f64, 0f64, 0f64, 0f64, 0f64);
        let mut nan_mismatch = 0;
        let mut m = 0f64;
        for (a, b) in ours.data.iter().zip(&pi.data) {
            if a.is_nan() || b.is_nan() { if a.is_nan() != b.is_nan() { nan_mismatch += 1; } continue; }
            let (a, b) = (*a as f64, *b as f64);
            sx += a; sy += b; sxx += a * a; sxy += a * b; m += 1.0;
        }
        let k = (m * sxy - sx * sy) / (m * sxx - sx * sx);
        let c = (sy - k * sx) / m;
        let worst = ours.data.iter().zip(&pi.data).filter(|(a, b)| a.is_finite() && b.is_finite())
            .map(|(a, b)| ((*a as f64) * k + c - *b as f64).abs()).fold(0f64, f64::max);
        let direct = ours.data.iter().zip(&pi.data).filter(|(a, b)| a.is_finite() && b.is_finite())
            .map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        println!("{fz:16} n={n} direct max|Δ|={direct:e}  PI ≈ {k:.6}·ours + {c:.6}, residual {worst:e}, NaN mismatches {nan_mismatch}");
        assert!(worst < 1e-6, "{fz}: PixInsight is not an affine map of ours (residual {worst})");
        if !fz.starts_with("f3") && !fz.starts_with("f4") { assert_eq!(direct, 0.0, "{fz}: integer image must be identical"); }
    }
}
