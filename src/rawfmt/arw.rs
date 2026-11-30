//! Sony ARW: uncompressed 12/14-bit, and cRAW ("ARW2") 16-pixel blocks + tone curve.
//! Block layout from the RawDigger "Inside SONY cRAW format" write-up (max 11 b, min 11 b, max index 4 b, min index 4 b,
//! 14 × 7-bit deltas, 32-pixel chunks of two interleaved colours); bit order, step rule and curve form are [oracle]
//! (black-box fit, then rawpy bit-exact on ILCE-7M3, ILCE-6600, SLT-A55 and DSLR-A700). Tag numbers: ExifTool Sony table.
use super::{Codec, Data, Meta, R, dng::chunks, exif_keywords, level_kw, plain, tiff::Tiff, tiff_ep_cfa};

pub(super) fn meta(t: &Tiff) -> R<Meta> {
    let ifd0 = t.ifd(t.u32(4)?)?;
    let mut raw = None;
    for o in t.vals(&ifd0, 0x14a)?.unwrap_or_default() {
        if let Ok(d) = t.ifd(o as usize) && d.iter().any(|e| e.0 == 0x828e) { raw = Some(d); break; }
    }
    let d = raw.ok_or("ARW: no raw sub-IFD (old ARW1/SRF files are not supported)")?;
    let (w, h) = (t.need(&d, 0x100, "ImageWidth")?, t.need(&d, 0x101, "ImageLength")?);
    let bits = t.num(&d, 0x102)?.unwrap_or(12);
    let (tw, tl, strips, ch) = chunks(t, &d, w, h)?;
    let first = ch.first().map_or(0, |c| c.1);
    let codec = match t.num(&d, 0x103)?.unwrap_or(1) {
        1 => plain(bits, first, tl, tw, t.be, false)?,
        // cRAW is one byte per pixel; anything smaller is a different Sony codec
        32767 if first >= w * h && w % 32 == 0 => {
            let k = t.vals(&d, 0x7010)?.ok_or("ARW2: no tone curve (0x7010)")?;
            let k: [f64; 4] = k.get(..4).and_then(|s| s.try_into().ok()).ok_or("ARW2: short tone curve")?;
            if k.iter().any(|v| !(0.0..=65535.0).contains(v)) || k.windows(2).any(|p| p[1] < p[0]) { return Err("ARW2: bad tone curve".into()); }
            Codec::Arw2 { knots: k.map(|v| v as i64) }
        }
        32767 => return Err("Sony ARW1/old compressed raw not supported".into()),
        7 => return Err("Sony lossless-compressed ARW not supported yet".into()),
        c => return Err(format!("ARW: compression {c} not supported")),
    };
    let model = t.ascii(&ifd0, 0x110)?.unwrap_or_default();
    let cfa = tiff_ep_cfa(t, &d)?.ok_or("ARW: no CFAPattern")?;
    // DefaultCropOrigin/Size: the camera's recommended crop, narrower than the visible area (fallback only)
    let declared = match (t.vals(&d, 0xc61f)?.as_deref(), t.vals(&d, 0xc620)?.as_deref()) {
        (Some([x, y]), Some([cw, chh])) => Some([*x as usize, *y as usize, *cw as usize, *chh as usize]),
        _ => None,
    };
    let mut kw = exif_keywords(t, &ifd0, &model);
    level_kw(&mut kw, "BLACKLVL", t.vals(&d, 0x7310)?);
    level_kw(&mut kw, "WHITELVL", t.vals(&d, 0xc61d)?);
    Meta::new(&model, w, h, declared, Some(cfa), kw, Data { tw, tl, strips, chunks: ch, codec, lin: None })
}

/// 11-bit → linear curve: slope 1, 2, 4, 8, 16, 32 between 0 and the four 0x7010 knots / 8, output doubled.
pub(super) fn curve(k: [i64; 4]) -> Vec<u16> {
    let knots = [0.0, k[0] as f64 / 8.0, k[1] as f64 / 8.0, k[2] as f64 / 8.0, k[3] as f64 / 8.0, f64::INFINITY];
    (0..2048).map(|x| {
        let x = x as f64;
        let (mut y, mut s) = (0.0, 1.0);
        for p in knots.windows(2) {
            if x <= p[0] { break; }
            y += s * (x.min(p[1]) - p[0]);
            s *= 2.0;
        }
        (2.0 * y).round().min(65535.0) as u16
    }).collect()
}

/// One 16-byte block → 16 values (11-bit codes before the curve).
pub(super) fn block(b: &[u8]) -> [u16; 16] {
    let v = u128::from_le_bytes(b.try_into().expect("16-byte block"));
    let (mx, mn) = ((v & 0x7ff) as i32, ((v >> 11) & 0x7ff) as i32);
    let (imx, imn) = (((v >> 22) & 15) as usize, ((v >> 26) & 15) as usize);
    let mut sh = 0;
    while sh < 4 && (0x80 << sh) <= mx - mn { sh += 1; }
    let (mut p, mut out) = (30, [0u16; 16]);
    for (i, o) in out.iter_mut().enumerate() {
        *o = if i == imx { mx } else if i == imn { mn } else {
            // a corrupt block with max index == min index has 15 delta slots but only 14 deltas: the last pixel gets
            // delta 0 (design choice; never seen in real files, where the diff vs rawpy is 0)
            let d = if p < 128 { ((v >> p) & 0x7f) as i32 } else { 0 };
            p += 7;
            (mn + (d << sh)).min(0x7ff)
        } as u16;
    }
    out
}

/// One sensor row: each 32-pixel chunk is two blocks, the first holding even columns and the second odd ones.
pub(super) fn row(src: &[u8], out: &mut [u16], curve: &[u16]) {
    for (k, b) in src.chunks_exact(16).enumerate() {
        let x0 = (k / 2) * 32 + k % 2;
        for (i, &c) in block(b).iter().enumerate() { out[x0 + 2 * i] = curve[c as usize]; }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{decode_raw, read, test_util::*, tiff::build::W};
    use super::*;

    #[test]
    fn arw2_block_decode_vector() {
        // max 1000 at index 3, min 900 at index 7 → span 100 < 128, step 1; deltas 0..13 for the other 14 pixels
        let mut v: u128 = 1000 | 900 << 11 | 3 << 22 | 7 << 26;
        for i in 0..14u128 { v |= i << (30 + 7 * i); }
        let got = block(&v.to_le_bytes());
        let mut want = [0u16; 16];
        let mut d = 0;
        for (i, w) in want.iter_mut().enumerate() { *w = match i { 3 => 1000, 7 => 900, _ => { d += 1; 900 + d - 1 } }; }
        assert_eq!(got, want);
        // span 1000 → step 8 (0x80 << 3 = 1024 > 1000): 1000 + 5·8; span 1100 → step 16 and 900 + 127·16 clamps at 0x7ff
        let v: u128 = 2000 | 1000 << 11 | 0 << 22 | 1 << 26 | 127 << 30 | 5 << 37;
        let b = block(&v.to_le_bytes());
        assert_eq!((b[0], b[1], b[2], b[3]), (2000, 1000, 2016, 1040));
        let v: u128 = 2000 | 900 << 11 | 0 << 22 | 1 << 26 | 127 << 30 | 5 << 37;
        let b = block(&v.to_le_bytes());
        assert_eq!((b[2], b[3]), (0x7ff, 980));
        // corrupt: both indices 0 → 15 slots, 14 deltas; no overflow, last pixel = min
        let v: u128 = 1000 | 900 << 11 | 1 << 127;
        assert_eq!(block(&v.to_le_bytes())[15], 900);
        // the Sony curve (0x7010 = 8000 10400 12900 14100) as fitted against rawpy: slopes 2, 4, 8, … in output units
        let c = curve([8000, 10400, 12900, 14100]);
        assert_eq!((c[0], c[1], c[1000], c[1001], c[1300], c[1612], c[1613], c[1763], c[2047]), (0, 2, 2000, 2004, 3200, 5696, 5708, 8116, 17204));
    }

    fn arw(w: usize, h: usize, comp: u16, bits: u16, data: &[u8], crop: bool) -> Vec<u8> {
        let mut f = W::new(false);
        let at = f.data(data);
        let mut es = vec![f.e_lg(0xfe, &[0]), f.e_sh(0x100, &[w as u16]), f.e_sh(0x101, &[h as u16]), f.e_sh(0x102, &[bits]), f.e_sh(0x103, &[comp]),
            f.e_lg(0x111, &[at]), f.e_sh(0x116, &[h as u16]), f.e_lg(0x117, &[data.len() as u32]), f.e_sh(0x828d, &[2, 2]), (0x828e, 1, 4, vec![0, 1, 1, 2]),
            f.e_sh(0x7010, &[8000, 10400, 12900, 14100]), f.e_sh(0x7310, &[512, 512, 512, 512]), f.e_sh(0xc61d, &[16383])];
        if crop { es.extend([f.e_lg(0xc61f, &[1, 2]), f.e_lg(0xc620, &[30, 2])]); }
        let sub = f.ifd(&es);
        let ifd0 = f.ifd(&[f.e_str(0x110, "ILCE-TEST"), f.e_lg(0x14a, &[sub]), f.e_rat(0x829a, 30, 1), f.e_sh(0x8827, &[3200])]);
        f.set_first(ifd0);
        f.b
    }

    #[test]
    fn arw2_and_uncompressed_files() {
        // ARW2: 32x4, every block max 2000@0, min 100@1, deltas = column-dependent small values (step 16: span 1900)
        let (w, h) = (32, 4);
        let mut data = vec![];
        for y in 0..h { for k in 0..2u128 {
            let mut v: u128 = 2000 | 100 << 11 | 0 << 22 | 1 << 26;
            for i in 0..14u128 { v |= ((i * 9 + y as u128 + k) % 128) << (30 + 7 * i); }
            data.extend(v.to_le_bytes());
        } }
        let f = arw(w, h, 32767, 12, &data, true);
        let c = curve([8000, 10400, 12900, 14100]);
        let (rw, rh, raw) = decode_raw(&f, "arw").unwrap();
        assert_eq!((rw, rh), (w, h));
        for y in 0..h { for k in 0..2 {
            let b = block(&data[(y * 2 + k) * 16..][..16]);
            for i in 0..16 { assert_eq!(raw[y * w + k + 2 * i], c[b[i] as usize]); }
        } }
        let img = read(&f, "arw").unwrap();
        assert_eq!((img.width, img.height, img.keyword("RAWCROP"), img.cfa.as_ref().unwrap().pattern.as_str()), (30, 2, Some("file"), "GRBG"));
        for (k, v) in [("EXPTIME", "30"), ("ISOSPEED", "3200"), ("INSTRUME", "ILCE-TEST"), ("BLACKLVL", "512"), ("WHITELVL", "16383")] { assert_eq!(img.keyword(k), Some(v), "{k}"); }
        fuzz(&f, "arw");
        // uncompressed 14-bit LE words
        let sensor = noise(w * h, 3, 16384);
        let px: Vec<u8> = sensor.iter().flat_map(|v| v.to_le_bytes()).collect();
        let f = arw(w, h, 1, 14, &px, false);
        assert_eq!(decode_raw(&f, "arw").unwrap(), (w, h, sensor));
        assert_eq!(read(&f, "arw").unwrap().keyword("RAWCROP"), Some("full"));
        // Sony lossless (compression 7) and short cRAW data are clean errors
        assert!(read(&arw(w, h, 7, 14, &px, false), "arw").unwrap_err().contains("lossless"));
        assert!(read(&arw(w, h, 32767, 12, &data[..64], false), "arw").unwrap_err().contains("ARW1"));
    }
}
