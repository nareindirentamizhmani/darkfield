//! FITS writer (primary HDU, FITS Standard 4.0). The inverse of `io::read_fits`: for F32 data with
//! max ≤ 2, `read_fits(fits_bytes(img)) == img` including CFA, pedestal and carried keywords. See SPEC.md "FITS (write)".
use crate::Image;
use rayon::prelude::*;
use std::path::Path;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitsBitpix {
    /// BITPIX −32, raw values kept (NaN and out-of-range included).
    F32,
    /// BITPIX 16 with BZERO 32768 (unsigned 16-bit convention, FITS 4.0 §5.3).
    I16,
    /// BITPIX 8.
    U8,
}

/// Keys this writer owns (written from `Image` fields) or must never write: structural cards, and the
/// DarkField-private ASDISPLY import marker and LOADNOTE load-time notes.
const SKIP: &[&str] = &["SIMPLE", "BITPIX", "NAXIS", "NAXIS1", "NAXIS2", "NAXIS3", "EXTEND", "BZERO", "BSCALE", "END",
    "BAYERPAT", "ROWORDER", "XBAYROFF", "YBAYROFF", "PEDESTAL", "COMMENT", "HISTORY", "ASDISPLY", "LOADNOTE", ""];

pub fn write_fits(img: &Image, path: &Path, bitpix: FitsBitpix) -> R<()> {
    check(img)?;
    if bitpix == FitsBitpix::F32 && img.data.iter().any(|v| v.is_finite() && *v > 2.0) {
        // read_fits divides float data with max > 2 by 65535 (SPEC "FITS"), so this file won't read back unchanged.
        eprintln!("write_fits: data max > 2; values written raw, DarkField will read them back /65535");
    }
    std::fs::write(path, fits_bytes(img, bitpix)).map_err(|e| e.to_string())
}

fn check(img: &Image) -> R<()> {
    let n = img.width.checked_mul(img.height).and_then(|v| v.checked_mul(img.channels)).ok_or("geometry overflow")?;
    if n == 0 || img.data.len() != n { return Err(format!("bad image geometry {}x{}x{} for {} samples", img.width, img.height, img.channels, img.data.len())); }
    Ok(())
}

/// One 80-byte card. Non-ASCII is replaced by '?' so the header stays 7-bit printable (FITS 4.0 §4.1.2.1).
fn card(key: &str, value: &str) -> String {
    let s: String = format!("{key:<8}= {value}").chars().map(|c| if (' '..='~').contains(&c) { c } else { '?' }).take(80).collect();
    format!("{s:<80}")
}

/// Fixed-format value field: numbers and logicals right-justified to column 30, strings quoted
/// ('' escapes a quote, padded to ≥ 8 chars, truncated to fit the card).
fn value(v: &str) -> String {
    let numeric = v.parse::<f64>().is_ok_and(f64::is_finite);
    if numeric || v == "T" || v == "F" { return format!("{v:>20}"); }
    let mut inner = String::new();
    for c in v.chars() {
        let add = if c == '\'' { "''".to_string() } else { c.to_string() };
        if inner.len() + add.len() > 68 { eprintln!("write_fits: value truncated to 68 characters: {v:?}"); break; }
        inner.push_str(&add);
    }
    format!("'{inner:<8}'")
}

/// The whole file. Empty when the image geometry is inconsistent (`write_fits` reports that as an error).
pub fn fits_bytes(img: &Image, bitpix: FitsBitpix) -> Vec<u8> {
    if check(img).is_err() { return Vec::new(); }
    let (w, h, c) = (img.width, img.height, img.channels);
    let mut cards = vec![
        card("SIMPLE", &value("T")),
        card("BITPIX", &value(match bitpix { FitsBitpix::F32 => "-32", FitsBitpix::I16 => "16", FitsBitpix::U8 => "8" })),
        card("NAXIS", &value(if c > 1 { "3" } else { "2" })),
        card("NAXIS1", &value(&w.to_string())),
        card("NAXIS2", &value(&h.to_string())),
    ];
    if c > 1 { cards.push(card("NAXIS3", &value(&c.to_string()))); }
    cards.push(card("EXTEND", &value("T")));
    if bitpix == FitsBitpix::I16 {
        cards.push(card("BZERO", &value("32768")));
        cards.push(card("BSCALE", &value("1")));
    }
    // Rows go bottom-up (FITS row 0 = bottom). With BOTTOM-UP, read_fits applies BAYERPAT to the stored
    // (top-down) pixel grid as-is (io::fits_cfa), so the pattern is written unchanged and round-trips for odd and even heights.
    cards.push(card("ROWORDER", &value("BOTTOM-UP")));
    match &img.cfa {
        Some(cfa) if c == 1 && cfa.width == 2 && cfa.height == 2 => {
            cards.push(card("BAYERPAT", &value(&cfa.pattern)));
            cards.push(card("XBAYROFF", &value("0")));
            cards.push(card("YBAYROFF", &value("0")));
        }
        Some(cfa) if c == 1 => eprintln!("write_fits: {}x{} CFA has no FITS BAYERPAT form; not written", cfa.width, cfa.height),
        _ => {}
    }
    if img.pedestal > 0.0 { cards.push(card("PEDESTAL", &value(&format!("{}", (img.pedestal * 65535.0).round())))); }
    for (k, v) in &img.keywords {
        let k = k.trim().to_ascii_uppercase();
        if SKIP.contains(&k.as_str()) { continue; }
        if k.len() > 8 || !k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
            eprintln!("write_fits: keyword {k:?} is not a valid FITS name; skipped");
            continue;
        }
        cards.push(card(&k, &value(v)));
    }
    cards.push(format!("{:<80}", "END"));
    let mut out: Vec<u8> = cards.concat().into_bytes();
    out.resize(out.len().div_ceil(2880) * 2880, b' ');

    let sz = match bitpix { FitsBitpix::F32 => 4, FitsBitpix::I16 => 2, FitsBitpix::U8 => 1 };
    let data_start = out.len();
    out.resize(data_start + w * h * c * sz, 0);
    let q = |v: f32, m: f32| if v.is_nan() { 0.0 } else { (v.clamp(0.0, 1.0) * m).round() };
    // One output row per chunk: file row fy of plane ch is stored row h-1-fy.
    out[data_start..].par_chunks_mut(w * sz).enumerate().for_each(|(r, dst)| {
        let (ch, fy) = (r / h, r % h);
        let src = &img.data[ch * w * h + (h - 1 - fy) * w..][..w];
        for (d, &v) in dst.chunks_exact_mut(sz).zip(src) {
            match bitpix {
                FitsBitpix::F32 => d.copy_from_slice(&v.to_be_bytes()),
                FitsBitpix::I16 => d.copy_from_slice(&((q(v, 65535.0) as i32 - 32768) as i16).to_be_bytes()),
                FitsBitpix::U8 => d[0] = q(v, 255.0) as u8,
            }
        }
    });
    out.resize(out.len().div_ceil(2880) * 2880, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{io::read_fits, Cfa};

    fn ramp(w: usize, h: usize, c: usize) -> Image {
        let mut img = Image::new(w, h, c);
        for (i, v) in img.data.iter_mut().enumerate() { *v = (i as f32 * 0.37).sin() * 0.5 + 0.5; }
        img
    }

    fn same_bits(a: &Image, b: &Image) -> bool {
        a.data.len() == b.data.len() && a.data.iter().zip(&b.data).all(|(x, y)| x.to_bits() == y.to_bits())
    }

    #[test]
    fn roundtrip_f32_rgb_cfa_keywords_identity() {
        let mut rgb = ramp(7, 5, 3);
        rgb.data[3] = f32::NAN;
        rgb.data[4] = 1.43;
        rgb.data[5] = -0.25;
        rgb.keywords = vec![("OBJECT".into(), "M 101".into()), ("EXPTIME".into(), "300.5".into()), ("FLAG".into(), "T".into()),
            ("DATE-OBS".into(), "2022-10-18T03:35:06.232".into())];
        let back = read_fits(&fits_bytes(&rgb, FitsBitpix::F32)).unwrap();
        assert!(same_bits(&rgb, &back));
        assert_eq!((back.width, back.height, back.channels), (7, 5, 3));
        assert_eq!(back.keywords, rgb.keywords);

        let mut cfa = ramp(6, 4, 1);
        cfa.cfa = Some(Cfa::bayer("GBRG").unwrap());
        cfa.pedestal = 100.0 / 65535.0;
        let back = read_fits(&fits_bytes(&cfa, FitsBitpix::F32)).unwrap();
        assert!(same_bits(&cfa, &back));
        assert_eq!(back.cfa, cfa.cfa);
        assert_eq!(back.pedestal, cfa.pedestal);
    }

    #[test]
    fn i16_uses_bzero_32768() {
        let mut img = Image::new(3, 1, 1);
        img.data = vec![0.0, 1.0, f32::NAN];
        let b = fits_bytes(&img, FitsBitpix::I16);
        let head = String::from_utf8_lossy(&b[..2880]);
        assert!(head.contains("BZERO   =                32768"));
        assert!(head.contains("BITPIX  =                   16"));
        assert_eq!(&b[2880..2886], &[0x80, 0x00, 0x7f, 0xff, 0x80, 0x00]);
        let back = read_fits(&b).unwrap();
        assert_eq!(back.data, vec![0.0, 1.0, 0.0]);
        // quantised values are exact
        let mut q = Image::new(4, 2, 1);
        for (i, v) in q.data.iter_mut().enumerate() { *v = (i as f32 * 9000.0).round() / 65535.0; }
        assert_eq!(read_fits(&fits_bytes(&q, FitsBitpix::I16)).unwrap().data, q.data);
        let back8 = read_fits(&fits_bytes(&q, FitsBitpix::U8)).unwrap();
        assert!(back8.data.iter().zip(&q.data).all(|(a, b)| (a - b).abs() <= 0.5 / 255.0 + 1e-6));
    }

    #[test]
    fn header_is_2880_multiple_and_cards_80() {
        let mut img = ramp(5, 3, 1);
        img.keywords = (0..40).map(|i| (format!("K{i}"), format!("v{i}"))).collect();
        let b = fits_bytes(&img, FitsBitpix::F32);
        assert_eq!(b.len() % 2880, 0);
        let end = b.chunks(80).position(|c| c.starts_with(b"END ")).unwrap();
        let hdr = (end + 1) * 80;
        assert_eq!(hdr.div_ceil(2880) * 2880, 5760); // 47 cards → 2 header blocks
        assert!(b[..5760].iter().all(|&c| (32..=126).contains(&c)));
        assert_eq!(b.len(), 5760 + 2880);
        assert_eq!(&b[..30], b"SIMPLE  =                    T");
    }

    #[test]
    fn bayerpat_reanchored_bottom_up() {
        for h in [4, 5] {
            for p in ["RGGB", "BGGR", "GRBG", "GBRG"] {
                let mut img = ramp(4, h, 1);
                img.cfa = Some(Cfa::bayer(p).unwrap());
                let back = read_fits(&fits_bytes(&img, FitsBitpix::F32)).unwrap();
                assert_eq!(back.cfa, img.cfa, "h={h} {p}");
                assert!(same_bits(&img, &back));
            }
        }
    }

    #[test]
    fn string_with_quote_escaped() {
        let mut img = ramp(2, 2, 1);
        let long = "x".repeat(100);
        img.keywords = vec![("OBSERVER".into(), "O'Brien / me".into()), ("NOTE".into(), "naN".into()), ("LONG".into(), long), ("Ünï".into(), "a".into())];
        let b = fits_bytes(&img, FitsBitpix::F32);
        assert!(String::from_utf8_lossy(&b[..2880]).contains("OBSERVER= 'O''Brien / me'"));
        let back = read_fits(&b).unwrap();
        assert_eq!(back.keyword("OBSERVER"), Some("O'Brien / me"));
        assert_eq!(back.keyword("NOTE"), Some("naN"));
        assert_eq!(back.keyword("LONG").unwrap().len(), 68);
        assert_eq!(back.keywords.len(), 3);
    }

    #[test]
    fn asdisply_not_written() {
        let mut img = ramp(2, 2, 1);
        img.keywords = vec![("ASDISPLY".into(), "T".into()), ("NAXIS".into(), "9".into()), ("LOADNOTE".into(), "x".into())];
        let b = fits_bytes(&img, FitsBitpix::F32);
        assert!(!String::from_utf8_lossy(&b[..2880]).contains("ASDISPLY") && !String::from_utf8_lossy(&b[..2880]).contains("LOADNOTE"));
        assert!(read_fits(&b).unwrap().keywords.is_empty());
    }

    #[test]
    fn bad_geometry_is_err_not_panic() {
        let mut img = Image::new(2, 2, 1);
        img.data.pop();
        assert!(fits_bytes(&img, FitsBitpix::F32).is_empty());
        assert!(write_fits(&img, &std::env::temp_dir().join("darkfield-bad.fits"), FitsBitpix::F32).is_err());
        assert!(write_fits(&Image::new(0, 0, 1), &std::env::temp_dir().join("darkfield-bad.fits"), FitsBitpix::U8).is_err());
    }
}
