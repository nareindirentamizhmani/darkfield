//! R1–R3: `rawfmt` vs rawpy (LibRaw) dumps, bit-exact (rawpy is a test oracle only, never linked).
//! Setup: `research/oracle/tools/fetch_raws.py` (CC0 samples → $DARKFIELD_RAW_CACHE), then
//! `<venv>/bin/python -I research/oracle/tools/rawdump.py $DARKFIELD_RAW_REF <files…>`.
//! Optional extra (non-CC0, never committed) raws: $DARKFIELD_RAW_EXTRA = colon-separated paths, dumped the same way.
//! Run: cargo test --release --test oracle_rawformats -- --ignored --nocapture
use darkfield::rawfmt;
use std::{path::PathBuf, time::Instant};

/// Files that must be rejected cleanly, by name fragment → expected error fragment.
const REJECT: &[(&str, &str)] = &[("Lossy JPEG", "lossy JPEG"), ("compressed (Lossless)", "lossless-compressed NEF")];

#[test]
#[ignore]
fn oracle_rawformats_bit_exact_r1_r3() {
    let (Ok(cache), Ok(reff)) = (std::env::var("DARKFIELD_RAW_CACHE"), std::env::var("DARKFIELD_RAW_REF")) else {
        panic!("set DARKFIELD_RAW_CACHE and DARKFIELD_RAW_REF (see header)");
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&cache).unwrap().map(|e| e.unwrap().path()).collect();
    files.extend(std::env::var("DARKFIELD_RAW_EXTRA").unwrap_or_default().split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    files.sort();
    let mut checked = 0;
    for p in files {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !["dng", "arw", "raf", "nef"].contains(&ext.as_str()) { continue; }
        let name = p.file_name().unwrap().to_str().unwrap().to_string();
        let b = std::fs::read(&p).unwrap();
        if let Some((_, msg)) = REJECT.iter().find(|r| name.contains(r.0)) {
            let e = rawfmt::read(&b, &ext).unwrap_err();
            assert!(e.contains(msg), "{name}: {e}");
            println!("{name}: rejected cleanly ({e})");
            continue;
        }
        let Ok(js) = std::fs::read_to_string(format!("{reff}/{name}.json")) else { println!("{name}: no oracle dump, skipped"); continue };
        let num = |k: &str| -> usize { let i = js.find(&format!("\"{k}\": ")).unwrap() + k.len() + 4; js[i..].split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap() };
        let u16s = |f: String| -> Vec<u16> { std::fs::read(f).unwrap().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect() };
        // R1: full sensor
        let t = Instant::now();
        let (w, h, raw) = rawfmt::decode_raw(&b, &ext).unwrap_or_else(|e| panic!("{name}: {e}"));
        let dt = t.elapsed();
        let oracle = u16s(format!("{reff}/{name}.u16"));
        assert_eq!((w, h), (num("raw_width"), num("raw_height")), "{name}: sensor size");
        let bad = raw.iter().zip(&oracle).filter(|(a, b)| a != b).count();
        assert_eq!(bad, 0, "{name}: {bad} raw values differ");
        // R2: visible area = rawpy raw_image_visible
        let img = rawfmt::read(&b, &ext).unwrap();
        let (vw, vh) = (num("width"), num("height"));
        assert_eq!((img.width, img.height), (vw, vh), "{name}: visible size (crop source {:?})", img.keyword("RAWCROP"));
        let vis = u16s(format!("{reff}/{name}.visible.u16"));
        assert!(img.data.iter().zip(&vis).all(|(a, &b)| (a * 65535.0).round() as u16 == b), "{name}: visible pixels differ");
        // R3: CFA = raw_pattern through color_desc (index 3 is the second G of "RGBG"; 6 = no filter, monochrome)
        let i = js.find("\"raw_pattern\": ").unwrap() + 15;
        let pat: Vec<usize> = js[i..js[i..].find("]]").unwrap() + i].split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
        let want = if pat == [6] { None } else { Some(pat.iter().map(|&c| b"RGBG"[c] as char).collect::<String>()) };
        assert_eq!(img.cfa.as_ref().map(|c| c.pattern.clone()), want, "{name}: CFA");
        let hd = rawfmt::header(&b, &ext).unwrap();
        assert_eq!((hd.width, hd.height, &hd.keywords), (img.width, img.height, &img.keywords), "{name}: header");
        // io::load_header reads a 2 MiB prefix first (RAF metadata sits ~0.9 MB in)
        let hp = rawfmt::header(&b[..b.len().min(2 << 20)], &ext).unwrap_or_else(|e| panic!("{name}: header from 2 MiB prefix: {e}"));
        assert_eq!(hp, hd, "{name}: prefix header");
        println!("{name}: R1–R3 exact, {w}x{h} decode {:.0} ms ({:.1} MP), crop {:?}, CFA {:?}, keywords {:?}",
            dt.as_secs_f64() * 1e3, (w * h) as f64 / 1e6, img.keyword("RAWCROP"), want, img.keywords);
        checked += 1;
    }
    assert!(checked > 0, "no raws with oracle dumps found");
}
