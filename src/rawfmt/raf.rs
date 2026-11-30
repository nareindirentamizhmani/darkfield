//! Fujifilm RAF (uncompressed). Container per the libopenraw format notes: big-endian header with magic
//! `FUJIFILMCCD-RAW`, offsets at 0x54 to the JPEG preview (EXIF inside), the meta records and the CFA container (a TIFF
//! whose 0xF000 "FujiIFD" holds size, bit depth and the strip; tag names from ExifTool's FujiFilm table).
//! Sample layout and X-Trans mapping are [oracle] (rawpy bit-exact on X-Pro1, X-M1, X30, X-S1 and X-T1).
use super::{Codec, Data, Meta, R, exif_keywords, level_kw, tiff::{TRUNC, Tiff}};
use crate::Cfa;

fn be32(b: &[u8], o: usize) -> R<usize> { Ok(u32::from_be_bytes(b.get(o..o + 4).ok_or(TRUNC)?.try_into().unwrap()) as usize) }

pub(super) fn meta(b: &[u8]) -> R<Meta> {
    let model = crate::cr2::ascii(b.get(0x1c..0x3c).ok_or(TRUNC)?);
    let (jo, jl, mo, ml, co, cl) = (be32(b, 0x54)?, be32(b, 0x58)?, be32(b, 0x5c)?, be32(b, 0x60)?, be32(b, 0x64)?, be32(b, 0x68)?);
    // Meta records: count, then (tag u16, size u16, data), all big-endian
    let m = b.get(mo..mo.checked_add(ml).ok_or(TRUNC)?).ok_or(TRUNC)?;
    let mut rec = std::collections::HashMap::new();
    let (n, mut p) = (be32(m, 0)?, 4);
    for _ in 0..n {
        let (t, s) = (u16::from_be_bytes(m.get(p..p + 2).ok_or(TRUNC)?.try_into().unwrap()), u16::from_be_bytes(m.get(p + 2..p + 4).ok_or(TRUNC)?.try_into().unwrap()) as usize);
        rec.insert(t, m.get(p + 4..p + 4 + s).ok_or(TRUNC)?);
        p += 4 + s;
    }
    let pair = |t: u16| rec.get(&t).filter(|d| d.len() == 4).map(|d| (u16::from_be_bytes([d[0], d[1]]) as usize, u16::from_be_bytes([d[2], d[3]]) as usize));
    // CFA container: TIFF (little-endian in every sample) whose FujiIFD gives the raw strip
    // only the container's IFDs are read here (the strip is bounds-checked at decode), so a header prefix works
    let cb = b.get(co..co.checked_add(cl).ok_or(TRUNC)?.min(b.len())).ok_or(TRUNC)?;
    let t = Tiff::new(cb).map_err(|_| "RAF: CFA container is not a TIFF (older RAF layout not supported)")?;
    let ifd = t.ifd(t.u32(4)?)?;
    let fuji = t.ifd(t.need(&ifd, 0xf000, "RAF FujiIFD")?)?;
    let (w, h, bits) = (t.need(&fuji, 0xf001, "RAF width")?, t.need(&fuji, 0xf002, "RAF height")?, t.need(&fuji, 0xf003, "RAF bit depth")?);
    if w == 0 || h == 0 || w > 1 << 16 || h > 1 << 16 { return Err(format!("RAF: bad sensor size {w}x{h}")); }
    let (so, sl) = (t.need(&fuji, 0xf007, "RAF strip offset")?, t.need(&fuji, 0xf008, "RAF strip size")?);
    if pair(0x100).is_some_and(|(rh, rw)| (rw, rh) != (w, h)) { return Err("RAF: sensor size records disagree".into()); }
    let codec = match bits {
        12 if sl == (w * 12).div_ceil(8) * h => Codec::Packed { bits: 12, lsb: true },
        12 | 14 | 16 if sl >= w * h * 2 => Codec::U16 { be: false },
        _ => return Err("compressed RAF not supported yet".into()),
    };
    // X-Trans: record 0x131 is the 6x6 pattern (0 R, 1 G, 2 B) stored in reverse: raw (x,y) = byte 35 − (6y + x).
    // Bayer bodies carry no 0x131; their phase is a per-body fact (no tag found) → table, else RGGB with a warning keyword.
    let cfa = match rec.get(&0x131) {
        Some(x) if x.len() == 36 => Some(Cfa::parse(&(0..36).map(|i| b"RGB".get(x[35 - i] as usize).map(|&c| c as char).ok_or_else(|| "RAF: bad X-Trans colour".to_string())).collect::<R<String>>()?, 6, 6)?),
        Some(_) => return Err("RAF: X-Trans layout record is not 6x6".into()),
        None => BAYER.iter().find(|v| v.0 == model).map(|v| Cfa::bayer(v.1)).transpose()?,
    };
    let mut kw = vec![];
    // EXIF lives in the JPEG preview's APP1 (Exif\0\0 + TIFF); missing or corrupt EXIF only drops keywords
    if let Some(j) = b.get(jo..jo.saturating_add(jl).min(b.len())) && j.get(4..6).is_some() && j.get(6..12) == Some(b"Exif\0\0") {
        let len = u16::from_be_bytes([j[4], j[5]]) as usize;
        if let Some(Ok(e)) = j.get(12..(4 + len).max(12)).map(Tiff::new) && let Ok(ifd0) = e.u32(4).and_then(|o| e.ifd(o)) { kw = exif_keywords(&e, &ifd0, &model); }
    }
    if !kw.iter().any(|k| k.0 == "INSTRUME") && !model.is_empty() { kw.push(("INSTRUME".into(), model.clone())); }
    if cfa.is_none() { kw.push(("RAFCFA".into(), "unknown Bayer phase, assumed RGGB".into())); }
    level_kw(&mut kw, "BLACKLVL", t.vals(&fuji, 0xf00a)?);
    kw.push(("WHITELVL".into(), ((1u32 << bits) - 1).to_string()));
    // 0x110/0x111 = recommended crop (top, left) + (height, width): narrower than the visible area, fallback only
    let declared = match (pair(0x110), pair(0x111)) { (Some((tp, l)), Some((ch, cw))) => Some([l, tp, cw, ch]), _ => None };
    let cfa = cfa.or(Some(Cfa::bayer("RGGB")?));
    Meta::new(&model, w, h, declared, cfa, kw, Data { tw: w, tl: h, strips: true, chunks: vec![(co + so, sl)], codec, lin: None })
}

/// Bayer RAF bodies → phase at raw (0,0). [oracle] rawpy `raw_colors`.
const BAYER: &[(&str, &str)] = &[("X-S1", "BGGR")];

#[cfg(test)]
mod tests {
    use super::super::{decode_raw, header, read, test_util::*, tiff::build::W};

    /// RAF: 0x94-byte header, Exif-in-JPEG preview, meta records, CFA TIFF container with FujiIFD.
    fn raf(model: &str, w: usize, h: usize, bits: u32, xtrans: Option<&[u8; 36]>, strip: &[u8]) -> Vec<u8> {
        let mut e = W::new(false);
        let ifd0 = e.ifd(&[e.e_str(0x110, model), e.e_rat(0x829a, 1, 250), e.e_sh(0x8827, &[640]), e.e_str(0x9003, "2017:01:29 16:28:18")]);
        e.set_first(ifd0);
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend(((e.b.len() + 8) as u16).to_be_bytes()); jpeg.extend(b"Exif\0\0"); jpeg.extend(&e.b); jpeg.extend([0xFF, 0xD9]);
        let mut meta = vec![];
        let mut recs: Vec<(u16, Vec<u8>)> = vec![(0x100, [(h as u16).to_be_bytes(), (w as u16).to_be_bytes()].concat()), (0x110, vec![0, 1, 0, 2]), (0x111, [(h as u16 - 2).to_be_bytes(), (w as u16 - 4).to_be_bytes()].concat())];
        if let Some(x) = xtrans { recs.push((0x131, x.to_vec())); }
        meta.extend((recs.len() as u32).to_be_bytes());
        for (t, d) in recs { meta.extend(t.to_be_bytes()); meta.extend((d.len() as u16).to_be_bytes()); meta.extend(d); }
        let mut c = W::new(false);
        let fuji = c.ifd(&[c.e_lg(0xf001, &[w as u32]), c.e_lg(0xf002, &[h as u32]), c.e_lg(0xf003, &[bits]), c.e_lg(0xf007, &[0]), c.e_lg(0xf008, &[strip.len() as u32]), c.e_lg(0xf00a, &[256, 256, 256, 256])]);
        let top = c.ifd(&[(0xf000, 13, 1, c.lg(&[fuji]))]);
        c.set_first(top);
        let so = c.b.len() as u32;
        c.b.extend(strip);
        // patch 0xF007 (strip offset) now that the container size is known
        let at = c.b.windows(2).position(|p| p == [0x07, 0xf0]).unwrap();
        c.b[at + 8..at + 12].copy_from_slice(&so.to_le_bytes());
        let mut f = b"FUJIFILMCCD-RAW 0201FF000000".to_vec();
        let mut name = model.as_bytes().to_vec(); name.resize(32, 0); f.extend(name);
        f.resize(0x94, 0);
        let (jo, mo) = (0x94, 0x94 + jpeg.len());
        let co = mo + meta.len();
        for (i, v) in [jo, jpeg.len(), mo, meta.len(), co, c.b.len()].iter().enumerate() { f[0x54 + 4 * i..][..4].copy_from_slice(&(*v as u32).to_be_bytes()); }
        f.extend(jpeg); f.extend(meta); f.extend(&c.b);
        f
    }

    // X-Pro1's 0x131 record and the pattern rawpy reports for it (raw_pattern 0 R, 1 G, 2 B)
    const XPRO1: [u8; 36] = [1, 0, 2, 1, 2, 0, 2, 1, 1, 0, 1, 1, 0, 1, 1, 2, 1, 1, 1, 2, 0, 1, 0, 2, 0, 1, 1, 2, 1, 1, 2, 1, 1, 0, 1, 1];
    const XPRO1_RAWPY: &str = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG";

    #[test]
    fn xtrans_cfa_6x6_parsed() {
        let (w, h) = (12, 6);
        let sensor = noise(w * h, 8, 1 << 14);
        let f = raf("X-Pro1", w, h, 14, Some(&XPRO1), &sensor.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        let img = read(&f, "raf").unwrap();
        // the visible image starts at the declared crop (left 2, top 1): its pattern is rawpy's moved by (2, 1)
        let c = img.cfa.unwrap();
        let want = super::super::shift(&crate::Cfa::parse(XPRO1_RAWPY, 6, 6).unwrap(), 2, 1);
        assert_eq!((c.width, c.height, &c.pattern), (6, 6, &want.pattern));
        assert_eq!(decode_raw(&f, "raf").unwrap(), (w, h, sensor));
    }

    #[test]
    fn raf_magic_and_directory() {
        // 12-bit LSB-first packed (Fujifilm layout), unknown Bayer body: declared crop, RGGB assumed and flagged
        let (w, h) = (8, 4);
        let s12 = noise(w * h, 9, 4096);
        let packed: Vec<u8> = s12.chunks(2).flat_map(|p| [p[0] as u8, ((p[0] >> 8) | (p[1] & 15) << 4) as u8, (p[1] >> 4) as u8]).collect();
        let f = raf("FinePix TEST", w, h, 12, None, &packed);
        assert_eq!(decode_raw(&f, "raf").unwrap(), (w, h, s12.clone()));
        let img = read(&f, "raf").unwrap();
        // 0x110 = (top 1, left 2), 0x111 = (h−2, w−4) → [2, 1, 4, 2]; RGGB re-anchored at odd row → GBRG
        assert_eq!((img.width, img.height, img.cfa.as_ref().unwrap().pattern.as_str()), (4, 2, "GBRG"));
        assert_eq!(img.data[0], s12[w + 2] as f32 / 65535.0);
        for (k, v) in [("EXPTIME", "0.004"), ("ISOSPEED", "640"), ("INSTRUME", "FinePix TEST"), ("DATE-OBS", "2017-01-29T16:28:18"), ("BLACKLVL", "256"), ("WHITELVL", "4095"), ("RAWCROP", "file")] {
            assert_eq!(img.keyword(k), Some(v), "{k}");
        }
        assert!(img.keyword("RAFCFA").is_some());
        let strip_at = f.len() - packed.len();
        let hd = header(&f[..strip_at], "raf").unwrap(); // header needs no pixel data
        assert_eq!((hd.width, hd.height, hd.cfa, hd.keywords), (4, 2, true, img.keywords));
        fuzz(&f, "raf");
        // compressed (strip smaller than any uncompressed layout) → clean error
        let f = raf("X-T2", w, h, 14, Some(&XPRO1), &packed[..20]);
        assert!(read(&f, "raf").unwrap_err().contains("compressed RAF"));
        assert!(read(b"FUJIFILMCCD-RAW 0201", "raf").is_err());
    }
}
