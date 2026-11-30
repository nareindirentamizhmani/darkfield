//! Camera raws other than CR2: Adobe DNG, Sony ARW, Fujifilm RAF (uncompressed), Nikon NEF (uncompressed).
//! Same contract as `cr2::read_cr2`: a 1-channel CFA image of the visible area, value = ADU/65535, with no black
//! level, white balance, clipping or demosaic (PixInsight's `raw cfa` hint). See SPEC.md "Camera raw (DNG, ARW, RAF, NEF)".
mod arw;
mod dng;
mod nef;
mod raf;
pub(crate) mod tiff;

use crate::{Cfa, Image, io::Header};
use rayon::prelude::*;
use tiff::{Ifd, TRUNC, Tiff};

type R<T> = Result<T, String>;

/// Decode to a 1-channel image of the visible area (CFA set unless the sensor is monochrome).
pub fn read(b: &[u8], ext: &str) -> R<Image> {
    let m = meta(b, ext)?;
    let raw = decode(b, &m)?;
    let [l, t, w, h] = m.crop;
    let data = (t..t + h).flat_map(|y| raw[y * m.w + l..][..w].iter().map(|&v| v as f32 / 65535.0)).collect();
    Ok(Image { width: w, height: h, channels: 1, data, cfa: m.cfa_visible(), pedestal: 0.0, keywords: m.keywords })
}

/// Header facts of the visible area without touching pixel data, so a file prefix suffices
/// (RAF keeps its metadata ~1 MB in: the caller should offer at least the first 2 MiB, else the whole file).
pub fn header(b: &[u8], ext: &str) -> R<Header> {
    let m = meta(b, ext)?;
    Ok(Header { width: m.crop[2], height: m.crop[3], channels: 1, cfa: m.cfa.is_some(), keywords: m.keywords })
}

/// Full uncropped sensor readout as stored values (after DNG linearization / Sony tone curve): (width, height, row-major).
pub fn decode_raw(b: &[u8], ext: &str) -> R<(usize, usize, Vec<u16>)> {
    let m = meta(b, ext)?;
    Ok((m.w, m.h, decode(b, &m)?))
}

/// Dispatch on magic first (RAF; TIFF carrying DNGVersion), then on the extension.
fn meta(b: &[u8], ext: &str) -> R<Meta> {
    if b.starts_with(b"FUJIFILMCCD-RAW") { return raf::meta(b); }
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    if let Ok(t) = Tiff::new(b) && t.ifd(t.u32(4)?).is_ok_and(|d| d.iter().any(|e| e.0 == 0xc612)) { return dng::meta(&t); }
    match ext.as_str() {
        "dng" => dng::meta(&Tiff::new(b)?),
        "arw" => arw::meta(&Tiff::new(b)?),
        "nef" => nef::meta(&Tiff::new(b)?),
        "raf" => Err("not a Fujifilm RAF file".into()),
        _ => Err(format!("unsupported raw extension {ext:?} (use .dng/.arw/.raf/.nef)")),
    }
}

/// How the sensor samples are stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Codec {
    /// One sample per 16-bit word in the given byte order (also 9–15-bit data in 16-bit containers).
    U16 { be: bool },
    /// Tightly packed `bits`-bit samples, rows padded to a byte (TIFF 6.0). MSB-first is TIFF FillOrder 1 (DNG spec
    /// "BitsPerSample"); LSB-first is Fujifilm's 12-bit layout [oracle: rawpy bit-exact on X-Pro1/X-S1/X-M1/X30].
    Packed { bits: u32, lsb: bool },
    /// ITU-T T.81 process 14, one stream per tile/strip; only the sample count must match (DNG spec "Compression").
    Ljpeg,
    /// Sony cRAW: 16-byte blocks of 16 same-colour pixels plus the 0x7010 tone curve, doubled-knot form.
    Arw2 { knots: [i64; 4] },
}

/// Sample storage as a grid of tiles; a strip is a tile `w` wide and RowsPerStrip tall whose last one may be short.
pub(super) struct Data { pub tw: usize, pub tl: usize, pub strips: bool, pub chunks: Vec<(usize, usize)>, pub codec: Codec, pub lin: Option<Vec<u16>> }

pub(super) struct Meta { pub w: usize, pub h: usize, pub crop: [usize; 4], pub cfa: Option<Cfa>, pub keywords: Vec<(String, String)>, pub data: Data }

impl Meta {
    /// Common tail of every format's `meta`: sanity limits, crop choice (recorded as RAWCROP), CFA pattern check.
    /// `cfa` is anchored at raw pixel (0,0); `declared` is the file's own visible-area tag, if any.
    pub fn new(model: &str, w: usize, h: usize, declared: Option<[usize; 4]>, cfa: Option<Cfa>, mut keywords: Vec<(String, String)>, data: Data) -> R<Self> {
        if w == 0 || h == 0 || w > 1 << 16 || h > 1 << 16 { return Err(format!("raw: bad sensor size {w}x{h}")); }
        let ok = |c: &[usize; 4]| c[2] > 0 && c[3] > 0 && c[0] + c[2] <= w && c[1] + c[3] <= h;
        let (crop, src) = match VISIBLE.iter().find(|v| v.0 == model && v.1 == w && v.2 == h) {
            Some(v) => (v.3, "table"),
            None => match declared.filter(ok) { Some(c) => (c, "file"), None => ([0, 0, w, h], "full") },
        };
        keywords.push(("RAWCROP".into(), src.into()));
        let d = &data;
        if d.tw == 0 || d.tl == 0 { return Err("raw: zero tile/strip size".into()); }
        let n = w.div_ceil(d.tw) * h.div_ceil(d.tl);
        if d.chunks.len() != n { return Err(format!("raw: {} strips/tiles, expected {n}", d.chunks.len())); }
        Ok(Meta { w, h, crop, cfa, keywords, data })
    }
    fn cfa_visible(&self) -> Option<Cfa> { self.cfa.as_ref().map(|c| shift(c, self.crop[0], self.crop[1])) }
}

/// Visible (light-sensitive, non-padding) area by body: (model, raw w, raw h) → [left, top, width, height].
/// [oracle] rawpy/LibRaw `sizes` (left/top margin, width, height = `raw_image_visible`); no tag in these files holds it
/// (ARW/RAF/NEF only declare the full frame plus a narrower "recommended" crop, as CR2 does). Unknown bodies use the
/// file's own tag (DNG ActiveArea) or the full frame.
const VISIBLE: &[(&str, usize, usize, [usize; 4])] = &[
    ("PENTAX K-5", 4992, 3284, [10, 0, 4950, 3284]),
    ("ILCE-7M3", 6048, 4024, [0, 0, 6024, 4024]),
    ("ILCE-6600", 6048, 4024, [0, 0, 6024, 4024]),
    ("ILCE-7SM3", 4288, 2848, [0, 0, 4256, 2848]),
    ("ILCE-7RM3", 8000, 5320, [0, 0, 7968, 5320]),
    ("DSLR-A700", 4288, 2856, [0, 0, 4256, 2856]),
    ("NIKON D300", 4352, 2868, [0, 0, 4320, 2868]),
    ("NIKON D200", 3904, 2616, [2, 0, 3899, 2616]),
    ("X-Pro1", 5120, 3288, [0, 0, 4952, 3288]),
    ("X-M1", 5120, 3288, [0, 0, 4952, 3288]),
    ("X-S1", 2944, 2144, [48, 0, 2848, 2144]),
    ("X30", 4096, 3012, [0, 0, 4032, 3012]),
    ("X-T1", 4992, 3296, [6, 0, 4934, 3296]),
];

/// Pattern whose origin is moved to (dx, dy) of `c`: result.at(x, y) == c.at(x + dx, y + dy).
pub(super) fn shift(c: &Cfa, dx: usize, dy: usize) -> Cfa {
    let p = (0..c.width * c.height).map(|i| c.at(i % c.width + dx, i / c.width + dy) as char).collect::<String>();
    Cfa { pattern: p, width: c.width, height: c.height }
}

/// TIFF/EP CFARepeatPatternDim (rows, cols) + CFAPattern colour codes 0..6 = R G B C M Y W.
pub(super) fn tiff_ep_cfa(t: &Tiff, d: &Ifd) -> R<Option<Cfa>> {
    let (Some(dim), Some((_, _, pat))) = (t.vals(d, 0x828d)?, t.raw(d, 0x828e)?) else { return Ok(None) };
    let (rows, cols) = match dim[..] { [r, c] if r >= 1.0 && c >= 1.0 => (r as usize, c as usize), _ => return Err("raw: bad CFARepeatPatternDim".into()) };
    let p = pat.iter().map(|&v| b"RGBCMYW".get(v as usize).map(|&c| c as char).ok_or_else(|| "raw: CFA colour code out of range".to_string())).collect::<R<String>>()?;
    Cfa::parse(&p, cols, rows).map(Some)
}

/// EXPTIME, ISOSPEED, DATE-OBS, INSTRUME from IFD0 and its EXIF sub-IFD. Never fails the load: a corrupt EXIF only
/// loses keywords (design choice).
pub(super) fn exif_keywords(t: &Tiff, ifd0: &Ifd, model: &str) -> Vec<(String, String)> {
    let mut kw = vec![];
    let exif = t.num(ifd0, 0x8769).ok().flatten().and_then(|o| t.ifd(o).ok());
    let get = |tag: u16| t.vals(ifd0, tag).ok().flatten().or_else(|| exif.as_ref().and_then(|e| t.vals(e, tag).ok().flatten()));
    if let Some(v) = get(0x829a).and_then(|v| v.first().copied()).filter(|v| v.is_finite() && *v > 0.0) { kw.push(("EXPTIME".into(), format!("{v}"))); }
    if let Some(v) = get(0x8827).and_then(|v| v.first().copied()).filter(|v| *v > 0.0) { kw.push(("ISOSPEED".into(), format!("{v}"))); }
    if !model.is_empty() { kw.push(("INSTRUME".into(), model.into())); }
    let date = t.ascii(ifd0, 0x9003).ok().flatten().or_else(|| exif.as_ref().and_then(|e| t.ascii(e, 0x9003).ok().flatten()));
    // EXIF "YYYY:MM:DD HH:MM:SS" (camera clock, no zone) → FITS "YYYY-MM-DDTHH:MM:SS"; ASCII only (see cr2.rs)
    if let Some(s) = date && s.len() == 19 && s.is_ascii() { kw.push(("DATE-OBS".into(), format!("{}-{}-{}T{}", &s[..4], &s[5..7], &s[8..10], &s[11..]))); }
    kw
}

/// Mean of a black-level tag's values, as information only (never subtracted: raw hint).
pub(super) fn level_kw(kw: &mut Vec<(String, String)>, name: &str, v: Option<Vec<f64>>) {
    if let Some(v) = v.filter(|v| !v.is_empty() && v.iter().all(|x| x.is_finite())) { kw.push((name.into(), format!("{}", v.iter().sum::<f64>() / v.len() as f64))); }
}

/// Uncompressed layout from the byte count of the first chunk: 16-bit containers when they fit, else packed.
pub(super) fn plain(bits: usize, first_count: usize, rows: usize, tw: usize, be: bool, lsb: bool) -> R<Codec> {
    if !(1..=16).contains(&bits) { return Err(format!("raw: {bits} bits per sample unsupported")); }
    Ok(if bits > 8 && first_count >= rows * tw * 2 { Codec::U16 { be } } else { Codec::Packed { bits: bits as u32, lsb } })
}

fn decode(b: &[u8], m: &Meta) -> R<Vec<u16>> {
    let d = &m.data;
    let (w, h) = (m.w, m.h);
    // Every sample costs ≥ 1 bit in any codec here: refuse header-claimed sizes the file can't hold, before allocating.
    let have: usize = d.chunks.iter().map(|c| c.1.min(b.len())).sum();
    if have.saturating_mul(8) < w * h { return Err("raw: image data shorter than the claimed sensor size".into()); }
    let across = w.div_ceil(d.tw);
    let tiles = d.chunks.par_iter().enumerate().map(|(i, &(off, len))| {
        let s = b.get(off..off.checked_add(len).ok_or(TRUNC)?).ok_or(TRUNC)?;
        let rows = if d.strips { d.tl.min(h - (i / across) * d.tl) } else { d.tl };
        tile(s, d.tw, rows, d.codec)
    }).collect::<R<Vec<_>>>()?;
    let mut raw = vec![0u16; w * h];
    for (i, t) in tiles.iter().enumerate() {
        let (x0, y0) = ((i % across) * d.tw, (i / across) * d.tl);
        let cw = d.tw.min(w - x0);
        for (r, row) in t.chunks(d.tw).take(h.saturating_sub(y0)).enumerate() { raw[(y0 + r) * w + x0..][..cw].copy_from_slice(&row[..cw]); }
    }
    if let Some(lut) = &d.lin {
        // DNG spec ch. 5 "Linearization": values past the table map to its last entry
        let last = *lut.last().ok_or("DNG: empty LinearizationTable")?;
        raw.par_iter_mut().for_each(|v| *v = lut.get(*v as usize).copied().unwrap_or(last));
    }
    Ok(raw)
}

/// Decode one tile/strip of `tw` × `rows` samples.
fn tile(s: &[u8], tw: usize, rows: usize, codec: Codec) -> R<Vec<u16>> {
    let n = tw * rows;
    match codec {
        Codec::U16 { be } => {
            let s = s.get(..n * 2).ok_or(TRUNC)?;
            Ok(s.chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect())
        }
        Codec::Packed { bits, lsb } => {
            let rb = (tw * bits as usize).div_ceil(8);
            let s = s.get(..rb * rows).ok_or(TRUNC)?;
            let mut out = Vec::with_capacity(n);
            for row in s.chunks_exact(rb) {
                let (mut acc, mut nb, mut p) = (0u64, 0u32, 0);
                for _ in 0..tw {
                    while nb < bits { let v = row[p] as u64; acc = if lsb { acc | v << nb } else { acc << 8 | v }; nb += 8; p += 1; }
                    let mask = (1u64 << bits) - 1;
                    out.push(if lsb { let v = acc & mask; acc >>= bits; v } else { (acc >> (nb - bits)) & mask } as u16);
                    nb -= bits;
                }
            }
            Ok(out)
        }
        Codec::Ljpeg => crate::cr2::ljpeg(s, n).map(|r| r.2).map_err(|e| e.replace("CR2: raw strip is", "raw: tile is").replace("CR2:", "lossless JPEG:")),
        Codec::Arw2 { knots } => {
            if tw % 32 != 0 { return Err(format!("ARW2: width {tw} is not a multiple of 32")); }
            let s = s.get(..n).ok_or(TRUNC)?;
            let curve = arw::curve(knots);
            let mut out = vec![0u16; n];
            out.par_chunks_mut(tw).zip(s.par_chunks(tw)).for_each(|(o, row)| arw::row(row, o, &curve));
            Ok(out)
        }
    }
}

#[cfg(test)]
pub(super) mod test_util {
    /// Minimal T.81 process-14 encoder: 1 component, predictor 1, all 17 SSSS symbols at code length 5.
    pub fn enc_ljpeg(lines: usize, x: usize, smp: &[u16]) -> Vec<u8> {
        let mut o = vec![0xFF, 0xD8, 0xFF, 0xC4, 0, 36, 0];
        let mut bits = [0u8; 16]; bits[4] = 17; o.extend(bits); o.extend(0..=16u8);
        o.extend([0xFF, 0xC3, 0, 11, 16]); o.extend((lines as u16).to_be_bytes()); o.extend((x as u16).to_be_bytes()); o.extend([1, 1, 0x11, 0]);
        o.extend([0xFF, 0xDA, 0, 8, 1, 1, 0, 1, 0, 0]);
        let (mut acc, mut nb) = (0u64, 0u32);
        let mut put = |o: &mut Vec<u8>, v: u32, k: u32| {
            acc = acc << k | v as u64; nb += k;
            while nb >= 8 { nb -= 8; let byte = (acc >> nb) as u8; o.push(byte); if byte == 0xFF { o.push(0); } }
        };
        for i in 0..smp.len() {
            let (y, xi) = (i / x, i % x);
            let pred = if i == 0 { 1 << 15 } else if y == 0 || xi > 0 { smp[i - 1] as i32 } else { smp[i - x] as i32 };
            let d = (smp[i] as i32 - pred).rem_euclid(65536);
            let d = if d > 32768 { d - 65536 } else { d };
            let s = if d == 32768 { 16 } else { 32 - d.unsigned_abs().leading_zeros() };
            put(&mut o, s, 5);
            if (1..16).contains(&s) { put(&mut o, (if d < 0 { d + (1 << s) - 1 } else { d }) as u32, s); }
        }
        put(&mut o, 0x7F, 7);
        o.extend([0xFF, 0xD9]);
        o
    }
    pub fn noise(n: usize, seed: u32, max: u16) -> Vec<u16> {
        let mut s = seed;
        (0..n).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 12) as u16 % max }).collect()
    }
    /// Truncation at every length, byte flips, and fixed-seed multi-byte corruption: Err allowed, panic not.
    pub fn fuzz(f: &[u8], ext: &str) {
        // a cut may only drop optional trailing metadata (keywords), never yield a different image
        let full = super::read(f, ext).unwrap();
        for cut in 0..f.len() {
            if let Ok(i) = super::read(&f[..cut], ext) { assert_eq!((i.width, i.height, &i.data), (full.width, full.height, &full.data), "cut {cut}"); }
            let _ = super::header(&f[..cut], ext);
        }
        for i in 0..f.len() { for v in [0u8, 0xFF, 0x7F, 0x80] { let mut g = f.to_vec(); g[i] = v; let _ = super::read(&g, ext); } }
        let mut s = 777u32;
        let mut rnd = |m: usize| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as usize % m };
        for _ in 0..3000 {
            let mut g = f.to_vec();
            for _ in 0..1 + rnd(6) { let i = rnd(g.len()); g[i] = rnd(256) as u8; }
            let _ = super::read(&g, ext);
            let _ = super::header(&g[..rnd(g.len())], ext);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_msb_and_lsb_orders() {
        // 12-bit 0xABC, 0x123: MSB-first AB C1 23; LSB-first = little-endian 0x123ABC = BC 3A 12
        assert_eq!(tile(&[0xAB, 0xC1, 0x23], 2, 1, Codec::Packed { bits: 12, lsb: false }).unwrap(), [0xABC, 0x123]);
        assert_eq!(tile(&[0xBC, 0x3A, 0x12], 2, 1, Codec::Packed { bits: 12, lsb: true }).unwrap(), [0xABC, 0x123]);
        // 10-bit with row padding: 3 samples = 30 bits → 4 bytes per row
        let v = [0x3FF, 0x001, 0x2AA, 0x155, 0x000, 0x3FF];
        let mut s = vec![];
        for r in v.chunks(3) { let x = (r[0] as u64) << 22 | (r[1] as u64) << 12 | (r[2] as u64) << 2; s.extend(&x.to_be_bytes()[4..]); }
        assert_eq!(tile(&s, 3, 2, Codec::Packed { bits: 10, lsb: false }).unwrap(), v);
        assert!(tile(&s[..7], 3, 2, Codec::Packed { bits: 10, lsb: false }).is_err());
    }

    #[test]
    fn shift_moves_origin() {
        let c = Cfa::bayer("RGGB").unwrap();
        assert_eq!(shift(&c, 1, 0).pattern, "GRBG");
        assert_eq!(shift(&c, 1, 1).pattern, "BGGR");
        assert_eq!(shift(&c, 2, 4).pattern, "RGGB");
    }

    #[test]
    fn unknown_extension_and_garbage_err() {
        assert!(read(b"hello", "dng").is_err());
        assert!(read(b"II*\0\x08\0\0\0\0\0", "xyz").unwrap_err().contains("unsupported raw extension"));
        assert!(header(&[], "raf").is_err());
    }
}
