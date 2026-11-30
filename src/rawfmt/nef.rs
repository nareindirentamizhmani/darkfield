//! Nikon NEF: TIFF/EP container (big-endian on the bodies seen), raw image in a SubIFD. Uncompressed only:
//! 16-bit words or MSB-first packed 12-bit [oracle: rawpy bit-exact on D300 14-bit and D200 12-bit].
use super::{Data, Meta, R, dng::chunks, exif_keywords, plain, tiff::Tiff, tiff_ep_cfa};

pub(super) fn meta(t: &Tiff) -> R<Meta> {
    let ifd0 = t.ifd(t.u32(4)?)?;
    let mut raw = None;
    for o in t.vals(&ifd0, 0x14a)?.unwrap_or_default() {
        if let Ok(d) = t.ifd(o as usize) && t.num(&d, 0x106)? == Some(32803) { raw = Some(d); break; }
    }
    let d = raw.ok_or("NEF: no CFA raw sub-IFD")?;
    let (w, h) = (t.need(&d, 0x100, "ImageWidth")?, t.need(&d, 0x101, "ImageLength")?);
    let bits = t.num(&d, 0x102)?.unwrap_or(12);
    let (tw, tl, strips, ch) = chunks(t, &d, w, h)?;
    let codec = match t.num(&d, 0x103)?.unwrap_or(1) {
        1 => plain(bits, ch.first().map_or(0, |c| c.1), tl, tw, t.be, false)?,
        // U-NEF1: the Huffman trees are only published as source code, so clean room stops here
        34713 => return Err("Nikon lossless-compressed NEF not supported yet (convert to DNG with Adobe DNG Converter)".into()),
        32769 => return Err("Nikon packed NEF (compression 32769) not supported yet".into()),
        c => return Err(format!("NEF: compression {c} not supported")),
    };
    let model = t.ascii(&ifd0, 0x110)?.unwrap_or_default();
    let cfa = tiff_ep_cfa(t, &d)?.ok_or("NEF: no CFAPattern")?;
    let mut kw = exif_keywords(t, &ifd0, &model);
    kw.push(("WHITELVL".into(), ((1u32 << bits.min(16)) - 1).to_string()));
    Meta::new(&model, w, h, None, Some(cfa), kw, Data { tw, tl, strips, chunks: ch, codec, lin: None })
}

#[cfg(test)]
mod tests {
    use super::super::{decode_raw, read, test_util::*, tiff::build::W};

    fn nef(be: bool, w: usize, h: usize, bits: u16, comp: u16, strips: &[Vec<u8>], rps: usize) -> Vec<u8> {
        let mut f = W::new(be);
        let mut offs = vec![];
        for s in strips { offs.push(f.data(s)); }
        let cnt: Vec<u32> = strips.iter().map(|s| s.len() as u32).collect();
        let preview = f.ifd(&[f.e_lg(0xfe, &[1]), f.e_sh(0x103, &[6])]);
        let raw = f.ifd(&[f.e_lg(0xfe, &[0]), f.e_lg(0x100, &[w as u32]), f.e_lg(0x101, &[h as u32]), f.e_sh(0x102, &[bits]), f.e_sh(0x103, &[comp]), f.e_sh(0x106, &[32803]),
            f.e_lg(0x111, &offs), f.e_lg(0x116, &[rps as u32]), f.e_lg(0x117, &cnt), f.e_sh(0x828d, &[2, 2]), (0x828e, 1, 4, vec![1, 0, 2, 1])]);
        let exif = f.ifd(&[f.e_rat(0x829a, 10, 1600), f.e_str(0x9003, "2008:08:20 14:07:36")]);
        let ifd0 = f.ifd(&[f.e_str(0x110, "NIKON DTEST"), f.e_lg(0x14a, &[preview, raw]), f.e_lg(0x8769, &[exif])]);
        f.set_first(ifd0);
        f.b
    }

    #[test]
    fn nef_uncompressed() {
        // 14-bit in big-endian 16-bit words, strips of 3 rows (last short)
        let (w, h) = (6, 7);
        let sensor = noise(w * h, 5, 16384);
        let strips: Vec<Vec<u8>> = sensor.chunks(3 * w).map(|s| s.iter().flat_map(|v| v.to_be_bytes()).collect()).collect();
        let f = nef(true, w, h, 14, 1, &strips, 3);
        assert_eq!(decode_raw(&f, "nef").unwrap(), (w, h, sensor.clone()));
        let img = read(&f, "NEF").unwrap();
        assert_eq!((img.width, img.height, img.cfa.as_ref().unwrap().pattern.as_str()), (6, 7, "GRBG"));
        for (k, v) in [("EXPTIME", "0.00625"), ("INSTRUME", "NIKON DTEST"), ("DATE-OBS", "2008-08-20T14:07:36"), ("WHITELVL", "16383"), ("RAWCROP", "full")] { assert_eq!(img.keyword(k), Some(v), "{k}"); }
        fuzz(&f, "nef");
        // 12-bit MSB-first packed (D200 layout)
        let s12 = noise(w * h, 6, 4096);
        let packed: Vec<u8> = s12.chunks(2).flat_map(|p| [(p[0] >> 4) as u8, ((p[0] & 15) << 4 | p[1] >> 8) as u8, p[1] as u8]).collect();
        let f = nef(true, w, h, 12, 1, &[packed], h);
        assert_eq!(decode_raw(&f, "nef").unwrap().2, s12);
        // lossless compressed → clean error
        assert!(read(&nef(true, w, h, 14, 34713, &strips, 3), "nef").unwrap_err().contains("lossless-compressed NEF"));
    }
}
