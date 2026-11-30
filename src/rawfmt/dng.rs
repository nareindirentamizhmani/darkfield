//! Adobe DNG (spec 1.6/1.7): uncompressed or lossless-JPEG raw IFD, strips or tiles, either byte order.
use super::{Codec, Data, Meta, R, exif_keywords, level_kw, plain, shift, tiff::{Ifd, Tiff}, tiff_ep_cfa};
use crate::Cfa;

/// The raw IFD: the first of IFD0 and its SubIFDs (one level, as DNG writers use) with NewSubFileType 0 (spec "NewSubFileType").
fn raw_ifd(t: &Tiff, ifd0: &Ifd) -> R<Ifd> {
    let full = |d: &Ifd| t.num(d, 0xfe).map(|v| v.unwrap_or(0) == 0);
    if full(ifd0)? { return Ok(ifd0.clone()); }
    for o in t.vals(ifd0, 0x14a)?.unwrap_or_default() {
        if let Ok(d) = t.ifd(o as usize) && full(&d)? { return Ok(d); }
    }
    Err("DNG: no full-resolution raw IFD".into())
}

/// Strip or tile geometry plus (offset, byte count) per chunk.
pub(super) fn chunks(t: &Tiff, d: &Ifd, w: usize, h: usize) -> R<(usize, usize, bool, Vec<(usize, usize)>)> {
    let list = |tag, what| t.vals(d, tag)?.map(|v| v.into_iter().map(|x| x as usize).collect::<Vec<_>>()).ok_or_else(|| format!("raw: no {what}"));
    let (tw, tl, strips, offs, cnts) = match t.num(d, 0x142)? {
        Some(tw) => (tw, t.need(d, 0x143, "TileLength")?, false, list(0x144, "TileOffsets")?, list(0x145, "TileByteCounts")?),
        None => (w, t.num(d, 0x116)?.unwrap_or(h).min(h), true, list(0x111, "StripOffsets")?, list(0x117, "StripByteCounts")?),
    };
    // bound every dimension before any product of them (Meta::new repeats the sensor check)
    if [w, h, tw, tl].iter().any(|&v| v == 0 || v > 1 << 16) { return Err(format!("raw: bad size {w}x{h}, tile {tw}x{tl}")); }
    if offs.len() != cnts.len() { return Err("raw: offset/byte-count length mismatch".into()); }
    Ok((tw, tl, strips, offs.into_iter().zip(cnts).collect()))
}

pub(super) fn meta(t: &Tiff) -> R<Meta> {
    let ifd0 = t.ifd(t.u32(4)?)?;
    let d = raw_ifd(t, &ifd0)?;
    let (w, h) = (t.need(&d, 0x100, "ImageWidth")?, t.need(&d, 0x101, "ImageLength")?);
    let bits = t.vals(&d, 0x102)?.and_then(|v| v.first().copied()).unwrap_or(1.0) as usize;
    let spp = t.num(&d, 0x115)?.unwrap_or(1);
    let photo = t.need(&d, 0x106, "PhotometricInterpretation")?;
    let comp = t.num(&d, 0x103)?.unwrap_or(1);
    match comp {
        34892 => return Err("DNG: lossy JPEG raw data not supported".into()),
        52546 => return Err("DNG: JPEG XL raw data not supported".into()),
        _ => {}
    }
    if spp != 1 { return Err(format!("DNG: {spp} samples per pixel (demosaiced/LinearRaw RGB) not supported")); }
    if t.num(&d, 0x153)?.unwrap_or(1) != 1 { return Err("DNG: floating-point raw data not supported".into()); }
    let cfa = match photo {
        32803 => {
            if t.num(&d, 0xc617)?.unwrap_or(1) != 1 { return Err("DNG: staggered CFALayout not supported".into()); }
            // CFAPattern values index CFAPlaneColor (default R,G,B) (spec "CFAPlaneColor")
            let c = tiff_ep_cfa(t, &d)?.ok_or("DNG: CFA image without CFAPattern")?;
            let planes = t.raw(&d, 0xc616)?.map(|s| s.2.to_vec()).unwrap_or(vec![0, 1, 2]);
            let p = c.pattern.bytes().map(|ch| { let k = b"RGBCMYW".iter().position(|&x| x == ch).unwrap_or(0); planes.get(k).and_then(|&v| b"RGBCMYW".get(v as usize)).map(|&v| v as char).ok_or_else(|| "DNG: bad CFAPlaneColor".to_string()) }).collect::<R<String>>()?;
            Some(Cfa::parse(&p, c.width, c.height)?)
        }
        34892 => None, // LinearRaw, one sample: monochrome sensor
        p => return Err(format!("DNG: raw PhotometricInterpretation {p} not supported")),
    };
    // ActiveArea = top, left, bottom, right; the CFA origin is its top-left corner (spec "PhotometricInterpretation")
    let aa = match t.vals(&d, 0xc68d)?.as_deref() {
        Some([tp, l, b, r]) if b > tp && r > l => Some([*l as usize, *tp as usize, (r - l) as usize, (b - tp) as usize]),
        Some(_) => return Err("DNG: bad ActiveArea".into()),
        None => None,
    };
    let [al, at] = aa.map_or([0, 0], |a| [a[0], a[1]]);
    let cfa = cfa.map(|c| shift(&c, c.width - al % c.width, c.height - at % c.height));
    let (tw, tl, strips, ch) = chunks(t, &d, w, h)?;
    let codec = match comp {
        1 => plain(bits, ch.first().map_or(0, |c| c.1), tl, tw, t.be, false)?,
        7 => Codec::Ljpeg,
        c => return Err(format!("DNG: compression {c} not supported")),
    };
    let lin = t.vals(&d, 0xc618)?.map(|v| v.into_iter().map(|x| x as u16).collect::<Vec<_>>());
    let model = t.ascii(&ifd0, 0x110)?.filter(|s| !s.is_empty()).or(t.ascii(&ifd0, 0xc614)?).unwrap_or_default();
    let mut kw = exif_keywords(t, &ifd0, &model);
    level_kw(&mut kw, "BLACKLVL", t.vals(&d, 0xc61a)?);
    level_kw(&mut kw, "WHITELVL", t.vals(&d, 0xc61d)?.or(Some(vec![((1u64 << bits.min(16)) - 1) as f64])));
    Meta::new(&model, w, h, aa, cfa, kw, Data { tw, tl, strips, chunks: ch, codec, lin })
}

#[cfg(test)]
mod tests {
    use super::super::{decode_raw, header, read, test_util::*, tiff::build::W};

    /// DNG with a preview IFD0 and the raw image in a SubIFD (as Adobe DNG Converter writes).
    fn dng(be: bool, w: usize, h: usize, raw: &[(u16, u16, u32, Vec<u8>)], data: &[u8]) -> Vec<u8> {
        let mut f = W::new(be);
        let at = f.data(data);
        let mut es = vec![f.e_lg(0xfe, &[0]), f.e_lg(0x100, &[w as u32]), f.e_lg(0x101, &[h as u32])];
        for e in raw { let mut e = e.clone(); if e.0 == 0x111 || e.0 == 0x144 { let v: Vec<u32> = e.3.chunks(4).map(|c| { let x = if be { u32::from_be_bytes(c.try_into().unwrap()) } else { u32::from_le_bytes(c.try_into().unwrap()) }; x + at }).collect(); e.3 = f.lg(&v); } es.push(e); }
        es.sort_by_key(|e| e.0);
        let sub = f.ifd(&es);
        let exif = f.ifd(&[f.e_rat(0x829a, 1, 4), f.e_sh(0x8827, &[1600]), f.e_str(0x9003, "2024:01:02 03:04:05")]);
        let ifd0 = f.ifd(&[f.e_lg(0xfe, &[1]), f.e_str(0x110, "Test DNG"), f.e_lg(0x14a, &[sub]), f.e_lg(0x8769, &[exif]), (0xc612, 1, 4, vec![1, 4, 0, 0])]);
        f.set_first(ifd0);
        f.b
    }

    #[test]
    fn dng_tiles_ljpeg_synthetic() {
        // 20x10 sensor in 16x8 tiles (2x2 grid, partial right/bottom tiles stored full-size), big-endian file
        let (w, h, tw, tl) = (20, 10, 16, 8);
        let sensor = noise(w * h, 11, 4096);
        let (mut data, mut offs, mut cnts) = (vec![], vec![], vec![]);
        for ty in 0..2 { for tx in 0..2 {
            let t: Vec<u16> = (0..tw * tl).map(|i| { let (x, y) = (tx * tw + i % tw, ty * tl + i / tw); if x < w && y < h { sensor[y * w + x] } else { 0 } }).collect();
            let j = enc_ljpeg(tl, tw, &t);
            offs.push(data.len() as u32); cnts.push(j.len() as u32); data.extend(j);
        } }
        let f0 = W::new(true);
        let raw = vec![f0.e_sh(0x102, &[12]), f0.e_sh(0x103, &[7]), f0.e_sh(0x106, &[32803]), f0.e_lg(0x142, &[tw as u32]), f0.e_lg(0x143, &[tl as u32]),
            f0.e_lg(0x144, &offs), f0.e_lg(0x145, &cnts), f0.e_sh(0x828d, &[2, 2]), (0x828e, 1, 4, vec![0, 1, 1, 2]),
            f0.e_sh(0xc61a, &[256]), f0.e_sh(0xc61d, &[4000]), f0.e_lg(0xc68d, &[1, 3, 9, 19])];
        let f = dng(true, w, h, &raw, &data);
        assert_eq!(decode_raw(&f, "dng").unwrap(), (w, h, sensor.clone()));
        let img = read(&f, "DNG").unwrap();
        // ActiveArea top 1, left 3 → 16x8 visible; CFA anchored at the ActiveArea corner stays RGGB there
        assert_eq!((img.width, img.height, img.cfa.as_ref().unwrap().pattern.as_str()), (16, 8, "RGGB"));
        assert_eq!(img.data[0], sensor[w + 3] as f32 / 65535.0);
        for (k, v) in [("EXPTIME", "0.25"), ("ISOSPEED", "1600"), ("INSTRUME", "Test DNG"), ("DATE-OBS", "2024-01-02T03:04:05"), ("BLACKLVL", "256"), ("WHITELVL", "4000"), ("RAWCROP", "file")] {
            assert_eq!(img.keyword(k), Some(v), "{k}");
        }
        let hd = header(&f, "dng").unwrap();
        assert_eq!((hd.width, hd.height, hd.cfa, hd.keywords), (16, 8, true, img.keywords));
        fuzz(&f, "dng");
    }

    #[test]
    fn dng_linearization_table() {
        // uncompressed 10-bit packed strips (2 rows each, last strip short), little-endian; table of 4 maps 0..3, others clamp
        let (w, h) = (3, 5);
        let stored = [0u16, 1, 2, 3, 4, 1023, 2, 1, 0, 3, 3, 3, 0, 0, 1];
        let mut data = vec![];
        let mut cnt = vec![];
        for s in stored.chunks(2 * w) {
            let mut bytes: Vec<u8> = vec![];
            for r in s.chunks(w) { let x = (r[0] as u64) << 22 | (r[1] as u64) << 12 | (r[2] as u64) << 2; bytes.extend(&x.to_be_bytes()[4..]); }
            cnt.push(bytes.len() as u32); data.extend(bytes);
        }
        let offs: Vec<u32> = (0..cnt.len()).map(|i| cnt[..i].iter().sum()).collect();
        let f0 = W::new(false);
        let lut = [100u16, 200, 300, 400];
        let raw = vec![f0.e_sh(0x102, &[10]), f0.e_sh(0x103, &[1]), f0.e_sh(0x106, &[34892]), f0.e_lg(0x111, &offs), f0.e_lg(0x116, &[2]), f0.e_lg(0x117, &cnt), f0.e_sh(0xc618, &lut)];
        let f = dng(false, w, h, &raw, &data);
        let want: Vec<u16> = stored.iter().map(|&v| lut[(v as usize).min(3)]).collect();
        assert_eq!(decode_raw(&f, "dng").unwrap(), (w, h, want));
        let img = read(&f, "dng").unwrap();
        assert_eq!((img.width, img.height, &img.cfa, img.keyword("RAWCROP"), img.keyword("WHITELVL")), (3, 5, &None, Some("full"), Some("1023")));
        fuzz(&f, "dng");
    }

    #[test]
    fn dng_cfa_anchored_at_odd_active_area_and_plane_colors() {
        let (w, h) = (4, 4);
        let f0 = W::new(false);
        let px: Vec<u8> = (0..w * h).flat_map(|v| (v as u16).to_le_bytes()).collect();
        // CFAPattern indices 0 1 1 2 through CFAPlaneColor (2,1,0) = B G G R at ActiveArea (top 1, left 1)
        let raw = vec![f0.e_sh(0x102, &[16]), f0.e_sh(0x103, &[1]), f0.e_sh(0x106, &[32803]), f0.e_lg(0x111, &[0]), f0.e_lg(0x117, &[px.len() as u32]),
            f0.e_sh(0x828d, &[2, 2]), (0x828e, 1, 4, vec![0, 1, 1, 2]), (0xc616, 1, 3, vec![2, 1, 0]), f0.e_lg(0xc68d, &[1, 1, 4, 4])];
        let f = dng(false, w, h, &raw, &px);
        let img = read(&f, "dng").unwrap();
        assert_eq!((img.width, img.height, img.cfa.unwrap().pattern.as_str()), (3, 3, "BGGR"));
    }

    #[test]
    fn unsupported_variants_are_clean_err() {
        let f0 = W::new(false);
        for (tag, v, msg) in [(0x103, 34892u16, "lossy"), (0x103, 52546, "JPEG XL"), (0x103, 8, "compression 8"), (0x106, 2, "Photometric")] {
            let mut raw = vec![f0.e_sh(0x102, &[16]), f0.e_sh(0x103, &[1]), f0.e_sh(0x106, &[34892]), f0.e_lg(0x111, &[0]), f0.e_lg(0x117, &[8])];
            raw.retain(|e| e.0 != tag);
            raw.push(f0.e_sh(tag, &[v]));
            let e = read(&dng(false, 2, 2, &raw, &[0; 8]), "dng").unwrap_err();
            assert!(e.contains(msg), "{e}");
        }
    }
}
