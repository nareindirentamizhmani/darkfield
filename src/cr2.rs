//! Canon CR2 camera raw reader: TIFF 6.0 container + one lossless JPEG (ITU-T T.81 process 14,
//! SOF3) + Canon's vertical-slice layout. Pure raw values: no black level, white balance,
//! clipping or demosaic here; calibration and debayer happen downstream. See SPEC.md "Camera raw".
use crate::{Cfa, Image, io::Header};

type R<T> = Result<T, String>;

const TRUNC: &str = "truncated or corrupt CR2";

fn rd<const N: usize>(b: &[u8], o: usize) -> R<[u8; N]> {
    b.get(o..o.checked_add(N).ok_or(TRUNC)?).and_then(|s| s.try_into().ok()).ok_or_else(|| TRUNC.into())
}
fn u16le(b: &[u8], o: usize) -> R<usize> { Ok(u16::from_le_bytes(rd(b, o)?) as usize) }
fn u32le(b: &[u8], o: usize) -> R<usize> { Ok(u32::from_le_bytes(rd(b, o)?) as usize) }

/// (tag, type, count, position of the 4-byte value/offset field)
pub(crate) type Ifd = Vec<(u16, u16, usize, usize)>;

pub(crate) fn ifd(b: &[u8], off: usize) -> R<Ifd> {
    let n = u16le(b, off)?;
    (0..n).map(|i| { let p = off + 2 + 12 * i; Ok((u16le(b, p)? as u16, u16le(b, p + 2)? as u16, u32le(b, p + 4)?, p + 8)) }).collect()
}

/// A tag's value bytes (inline when they fit in 4 bytes, per TIFF 6.0), or None if absent.
pub(crate) fn tag<'a>(b: &'a [u8], d: &Ifd, t: u16) -> R<Option<&'a [u8]>> {
    let Some(&(_, ty, n, at)) = d.iter().find(|e| e.0 == t) else { return Ok(None) };
    let sz = match ty { 1 | 2 | 6 | 7 => 1, 3 | 8 => 2, 4 | 9 | 11 => 4, 5 | 10 | 12 => 8, _ => return Err(format!("CR2: bad TIFF type {ty}")) };
    let len = n.checked_mul(sz).ok_or(TRUNC)?;
    let off = if len <= 4 { at } else { u32le(b, at)? };
    b.get(off..off.checked_add(len).ok_or(TRUNC)?).map(Some).ok_or_else(|| TRUNC.into())
}
pub(crate) fn need<'a>(b: &'a [u8], d: &Ifd, t: u16, what: &str) -> R<&'a [u8]> { tag(b, d, t)?.ok_or_else(|| format!("CR2: no {what}")) }
/// Data offset of a tag stored out of line (EXIF sub-IFD / MakerNote pointers).
pub(crate) fn ptr(b: &[u8], d: &Ifd, t: u16, what: &str) -> R<usize> {
    let s = need(b, d, t, what)?;
    Ok(if s.len() <= 4 { u32le(s, 0)? } else { s.as_ptr() as usize - b.as_ptr() as usize })
}
/// SHORT or LONG scalar.
pub(crate) fn num(s: &[u8]) -> R<usize> { if s.len() == 2 { u16le(s, 0) } else { u32le(s, 0) } }
pub(crate) fn shorts(s: &[u8]) -> Vec<usize> { s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]) as usize).collect() }
pub(crate) fn ascii(s: &[u8]) -> String { String::from_utf8_lossy(s.split(|&c| c == 0).next().unwrap_or(&[])).trim().to_string() }

/// Visible (light-sensitive) area by body: (model, raw w, raw h) → [left, top, width, height].
/// [oracle] rawpy/LibRaw `sizes` on the user's Canon EOS 40D frames: no tag in the file holds it
/// (SensorInfo's 40/23 borders are a narrower "recommended" crop). Other bodies fall back to SensorInfo.
const VISIBLE: &[(&str, usize, usize, [usize; 4])] = &[("Canon EOS 40D", 3944, 2622, [30, 18, 3908, 2602])];

struct Meta { raw_w: usize, raw_h: usize, crop: [usize; 4], cfa: Cfa, keywords: Vec<(String, String)>, strip: (usize, usize), slices: Vec<usize> }

/// Everything except pixels. Only reads metadata, so a file prefix suffices (load_header).
fn meta(b: &[u8]) -> R<Meta> {
    if b.get(..4) != Some(b"II*\0") || b.get(8..11) != Some(b"CR\x02") { return Err("not a Canon CR2 file".into()); }
    let ifd0 = ifd(b, u32le(b, 4)?)?;
    let exif = ifd(b, ptr(b, &ifd0, 0x8769, "EXIF IFD")?)?;
    let mn = ifd(b, ptr(b, &exif, 0x927c, "MakerNote")?)?;
    let si = shorts(need(b, &mn, 0xe0, "SensorInfo")?);
    if si.len() < 9 { return Err("CR2: short SensorInfo".into()); }
    let (raw_w, raw_h) = (si[1], si[2]);
    if raw_w == 0 || raw_h == 0 || raw_w > 1 << 15 || raw_h > 1 << 15 { return Err(format!("CR2: bad sensor size {raw_w}x{raw_h}")); }
    let model = tag(b, &ifd0, 0x110)?.map(ascii).unwrap_or_default();
    // Crop source, in order: per-body table, SensorInfo borders, else the whole raw frame (design choice:
    // an unknown body with zero/inverted borders still opens). Recorded as CR2CROP so the choice is visible.
    let ok = |c: &[usize; 4]| c[2] > 0 && c[3] > 0 && c[0] + c[2] <= raw_w && c[1] + c[3] <= raw_h;
    let si_crop = [si[5], si[6], (si[7] + 1).saturating_sub(si[5]), (si[8] + 1).saturating_sub(si[6])];
    let (crop, crop_src) = match VISIBLE.iter().find(|v| v.0 == model && v.1 == raw_w && v.2 == raw_h) {
        Some(v) => (v.3, "table"),
        None if ok(&si_crop) => (si_crop, "sensorinfo"),
        None => ([0, 0, raw_w, raw_h], "full"),
    };
    // Raw (0,0) is R of an RGGB quad: [oracle] on the 40D (rawpy raw_pattern); other bodies unverified.
    // The phase moves with the crop offset parity.
    let base = Cfa::bayer("RGGB")?;
    let cfa = Cfa::bayer(&(0..4).map(|i| base.at(i % 2 + crop[0], i / 2 + crop[1]) as char).collect::<String>())?;

    let mut keywords = vec![];
    if let Some(s) = tag(b, &exif, 0x829a)? {
        let (n, d) = (u32le(s, 0)? as f64, u32le(s, 4)? as f64);
        if d > 0.0 { keywords.push(("EXPTIME".into(), format!("{}", n / d))); }
    }
    if let Some(s) = tag(b, &exif, 0x8827)? { keywords.push(("ISOSPEED".into(), num(s)?.to_string())); }
    if !model.is_empty() { keywords.push(("INSTRUME".into(), model)); }
    keywords.push(("CR2CROP".into(), crop_src.into()));
    if let Some(s) = tag(b, &exif, 0x9003)? {
        // EXIF "YYYY:MM:DD HH:MM:SS" (camera clock, no zone) → FITS "YYYY-MM-DDTHH:MM:SS"
        // ASCII only: byte-index slicing of a lossy-decoded string would split a U+FFFD.
        let t = ascii(s);
        if t.len() == 19 && t.is_ascii() { keywords.push(("DATE-OBS".into(), format!("{}-{}-{}T{}", &t[..4], &t[5..7], &t[8..10], &t[11..]))); }
    }

    let raw = ifd(b, u32le(b, 12)?)?;
    let strip = (num(need(b, &raw, 0x111, "raw strip offset")?)?, num(need(b, &raw, 0x117, "raw strip size")?)?);
    // Slice tag [n, w, last]: n slices of width w then one of width last; absent = one slice.
    let slices = match tag(b, &raw, 0xc640)?.map(shorts) {
        Some(s) if s.len() == 3 && s[0] > 0 => { let mut v = vec![s[1]; s[0]]; v.push(s[2]); v }
        _ => vec![raw_w],
    };
    if slices.iter().sum::<usize>() != raw_w || slices.contains(&0) { return Err(format!("CR2: slices {slices:?} don't tile width {raw_w}")); }
    Ok(Meta { raw_w, raw_h, crop, cfa, keywords, strip, slices })
}

/// Header facts for the cropped visible area; `b` may be just a prefix of the file.
pub fn header(b: &[u8]) -> R<Header> {
    let m = meta(b)?;
    Ok(Header { width: m.crop[2], height: m.crop[3], channels: 1, cfa: true, keywords: m.keywords })
}

/// Full uncropped sensor readout (incl. masked borders) as raw ADU: (width, height, row-major).
pub fn decode_raw(b: &[u8]) -> R<(usize, usize, Vec<u16>)> {
    let m = meta(b)?;
    Ok((m.raw_w, m.raw_h, decode(b, &m)?))
}

fn decode(b: &[u8], m: &Meta) -> R<Vec<u16>> {
    let s = b.get(m.strip.0..m.strip.0.checked_add(m.strip.1).ok_or(TRUNC)?).ok_or(TRUNC)?;
    let (lines, n, flat) = ljpeg(s, m.raw_w * m.raw_h)?;
    if lines * n != m.raw_w * m.raw_h { return Err(format!("CR2: JPEG {n}x{lines} ≠ sensor {}x{}", m.raw_w, m.raw_h)); }
    // The JPEG stream is slice after slice; each slice is raw_h rows of its width (CR2 write-up).
    let mut raw = vec![0u16; flat.len()];
    let (mut i, mut x0) = (0, 0);
    for &sw in &m.slices {
        for r in 0..m.raw_h {
            raw[r * m.raw_w + x0..][..sw].copy_from_slice(&flat[i..i + sw]);
            i += sw;
        }
        x0 += sw;
    }
    Ok(raw)
}

/// Decode a CR2 to a 1-channel CFA image of the visible area, value = ADU / 65535 (frame-independent).
pub fn read_cr2(b: &[u8]) -> R<Image> {
    let m = meta(b)?;
    let raw = decode(b, &m)?;
    let [l, t, w, h] = m.crop;
    let data = (t..t + h).flat_map(|y| raw[y * m.raw_w + l..][..w].iter().map(|&v| v as f32 / 65535.0)).collect();
    Ok(Image { width: w, height: h, channels: 1, data, cfa: Some(m.cfa), pedestal: 0.0, keywords: m.keywords })
}

// ---------------- lossless JPEG (T.81 Annex H) ----------------

/// Huffman lookup on a 16-bit peek: entry = code length << 8 | symbol; 0 = invalid code.
pub(crate) fn huff_lut(bits: &[u8], vals: &[u8]) -> R<Vec<u16>> {
    let mut lut = vec![0u16; 1 << 16];
    let (mut code, mut k) = (0usize, 0);
    for l in 1..=16 {
        for _ in 0..bits[l - 1] {
            let &v = vals.get(k).ok_or("bad Huffman table")?;
            if code >= 1 << l { return Err("bad Huffman table".into()); }
            let span = 1 << (16 - l);
            lut[code * span..][..span].fill((l as u16) << 8 | v as u16);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    Ok(lut)
}

struct Bits<'a> { s: &'a [u8], p: usize, acc: u64, n: u32, pad: usize }

impl Bits<'_> {
    /// Refill to >56 bits. FF 00 is a stuffed FF; any other marker or end of data feeds zeros
    /// (counted in `pad` so over-reads are detected as truncation).
    fn fill(&mut self) {
        while self.n <= 56 {
            let v = match self.s.get(self.p) {
                Some(&0xFF) if self.s.get(self.p + 1) == Some(&0) => { self.p += 2; 0xFF }
                Some(&0xFF) | None => { self.pad += 1; 0 }
                Some(&v) => { self.p += 1; v }
            };
            self.acc = self.acc << 8 | v as u64;
            self.n += 8;
        }
    }
    fn get(&mut self, k: u32) -> i32 {
        if k == 0 { return 0; }
        if self.n < k { self.fill(); }
        self.n -= k;
        ((self.acc >> self.n) & ((1 << k) - 1)) as i32
    }
    fn diff(&mut self, lut: &[u16]) -> R<i32> {
        if self.n < 32 { self.fill(); }
        let e = lut[((self.acc >> (self.n - 16)) & 0xFFFF) as usize];
        if e == 0 { return Err("bad Huffman code".into()); }
        self.n -= (e >> 8) as u32;
        let s = (e & 0xFF) as u32;
        Ok(match s {
            0 => 0,
            16 => 32768, // H.1.2.2: SSSS 16 has no extra bits
            1..=15 => { let v = self.get(s); if v < 1 << (s - 1) { v - (1 << s) + 1 } else { v } }
            _ => return Err("bad SSSS".into()),
        })
    }
}

/// Decode a lossless JPEG with all components at 1x1 sampling (interleaved). Returns
/// (lines, samples per line × components, samples); `max` bounds the allocation.
pub(crate) fn ljpeg(s: &[u8], max: usize) -> R<(usize, usize, Vec<u16>)> {
    if s.get(..2) != Some(&[0xFF, 0xD8]) { return Err("CR2: raw strip is not a JPEG".into()); }
    let mut luts: [Option<Vec<u16>>; 4] = Default::default();
    let mut sof = None;
    let mut p = 2;
    loop {
        while s.get(p) == Some(&0xFF) && s.get(p + 1) == Some(&0xFF) { p += 1; }
        if s.get(p) != Some(&0xFF) { return Err("CR2: bad JPEG marker".into()); }
        let mk = *s.get(p + 1).ok_or(TRUNC)?;
        let len = u16::from_be_bytes(rd(s, p + 2)?) as usize;
        let seg = s.get(p + 4..(p + 2 + len).max(p + 4)).ok_or(TRUNC)?;
        match mk {
            0xC4 => {
                let mut q = 0;
                while q < seg.len() {
                    let (tc_th, bits) = (seg[q], seg.get(q + 1..q + 17).ok_or(TRUNC)?);
                    let nv = bits.iter().map(|&v| v as usize).sum::<usize>();
                    let vals = seg.get(q + 17..q + 17 + nv).ok_or(TRUNC)?;
                    *luts.get_mut((tc_th & 15) as usize).ok_or("bad Huffman table id")? = Some(huff_lut(bits, vals)?);
                    q += 17 + nv;
                }
            }
            0xC3 => {
                let (pr, y, x, nf) = (*seg.first().ok_or(TRUNC)? as u32, u16::from_be_bytes(rd(seg, 1)?) as usize, u16::from_be_bytes(rd(seg, 3)?) as usize, *seg.get(5).ok_or(TRUNC)? as usize);
                let comps = seg.get(6..6 + 3 * nf).ok_or(TRUNC)?;
                if !(2..=16).contains(&pr) || nf == 0 || comps.chunks(3).any(|c| c[1] != 0x11) { return Err("CR2: unsupported lossless JPEG frame".into()); }
                sof = Some((pr, y, x, nf, comps.chunks(3).map(|c| c[0]).collect::<Vec<_>>()));
            }
            0xC0..=0xCF => return Err("CR2: not a lossless (SOF3) JPEG".into()),
            0xDD if u16::from_be_bytes(rd(seg, 0)?) != 0 => return Err("CR2: JPEG restart intervals unsupported".into()), // ponytail: none seen in Canon CR2
            0xDA => {
                let (pr, lines, x, nf, ids) = sof.ok_or("CR2: SOS before SOF3")?;
                let ns = *seg.first().ok_or(TRUNC)? as usize;
                if ns != nf { return Err("CR2: multi-scan JPEG unsupported".into()); }
                let mut tab = vec![];
                for (i, &id) in ids.iter().enumerate() {
                    let c = seg.get(1 + 2 * i..3 + 2 * i).ok_or(TRUNC)?;
                    if c[0] != id { return Err("CR2: scan component order differs from frame".into()); }
                    tab.push(luts.get((c[1] >> 4) as usize).and_then(|l| l.as_deref()).ok_or("CR2: missing Huffman table")?);
                }
                let (psv, pt) = (*seg.get(1 + 2 * ns).ok_or(TRUNC)? as usize, (*seg.get(3 + 2 * ns).ok_or(TRUNC)? & 15) as u32);
                if !(1..=7).contains(&psv) || pt >= pr { return Err("CR2: bad predictor/point transform".into()); }
                let n = x * nf;
                if n.checked_mul(lines).is_none_or(|t| t != max) { return Err(format!("CR2: JPEG {x}x{lines}x{nf} doesn't match sensor")); }
                // Every sample costs ≥1 Huffman bit: refuse a header-claimed frame the stream can't hold, before allocating.
                if max / 8 > s.len().saturating_sub(p + 2 + len) { return Err("CR2: JPEG stream too short for the claimed frame".into()); }
                let mut out = vec![0u16; n * lines];
                let mut bits = Bits { s: s.get(p + 2 + len..).ok_or(TRUNC)?, p: 0, acc: 0, n: 0, pad: 0 };
                let first = 1i32 << (pr - pt - 1);
                for y in 0..lines {
                    for i in y * n..(y + 1) * n {
                        let (xi, c) = ((i - y * n) / nf, i % nf);
                        let pred = if y == 0 && xi == 0 { first } else if y == 0 { out[i - nf] as i32 } else if xi == 0 { out[i - n] as i32 } else {
                            let (ra, rb, rc) = (out[i - nf] as i32, out[i - n] as i32, out[i - n - nf] as i32);
                            match psv { 1 => ra, 2 => rb, 3 => rc, 4 => ra + rb - rc, 5 => ra + ((rb - rc) >> 1), 6 => rb + ((ra - rc) >> 1), _ => (ra + rb) >> 1 }
                        };
                        out[i] = (pred + bits.diff(tab[c])?) as u16; // modulo 2^16 (H.1.2.1)
                    }
                    if bits.pad * 8 > bits.n as usize { return Err("CR2: truncated JPEG data".into()); }
                }
                if pt > 0 { out.iter_mut().for_each(|v| *v <<= pt); }
                return Ok((lines, n, out));
            }
            _ => {}
        }
        p += 2 + len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal T.81 process-14 encoder: one table per component, all 17 SSSS symbols at code length `l[c]`.
    fn enc_ljpeg(lines: usize, x: usize, nf: usize, smp: &[u16], psv: usize, l: &[u32]) -> Vec<u8> {
        let mut o = vec![0xFF, 0xD8, 0xFF, 0xC4];
        let mut dht = vec![];
        for c in 0..nf { dht.push(c as u8); let mut bits = [0u8; 16]; bits[l[c] as usize - 1] = 17; dht.extend(bits); dht.extend(0..=16u8); }
        o.extend(((dht.len() + 2) as u16).to_be_bytes()); o.extend(dht);
        o.extend([0xFF, 0xC3]); o.extend(((8 + 3 * nf) as u16).to_be_bytes()); o.push(14);
        o.extend((lines as u16).to_be_bytes()); o.extend((x as u16).to_be_bytes()); o.push(nf as u8);
        for c in 0..nf { o.extend([c as u8 + 1, 0x11, 0]); }
        o.extend([0xFF, 0xDA]); o.extend(((6 + 2 * nf) as u16).to_be_bytes()); o.push(nf as u8);
        for c in 0..nf { o.extend([c as u8 + 1, (c as u8) << 4]); }
        o.extend([psv as u8, 0, 0]);
        let (mut acc, mut nb) = (0u64, 0u32);
        let mut put = |o: &mut Vec<u8>, v: u32, k: u32| {
            acc = acc << k | v as u64; nb += k;
            while nb >= 8 { nb -= 8; let byte = (acc >> nb) as u8; o.push(byte); if byte == 0xFF { o.push(0); } }
        };
        let n = x * nf;
        for i in 0..smp.len() {
            let (y, xi, c) = (i / n, i % n / nf, i % nf);
            let g = |j: usize| smp[j] as i32;
            let pred = if y == 0 && xi == 0 { 1 << 13 } else if y == 0 { g(i - nf) } else if xi == 0 { g(i - n) } else {
                let (a, b, cc) = (g(i - nf), g(i - n), g(i - n - nf));
                match psv { 1 => a, 2 => b, 3 => cc, 4 => a + b - cc, 5 => a + ((b - cc) >> 1), 6 => b + ((a - cc) >> 1), _ => (a + b) >> 1 }
            };
            let d = (smp[i] as i32 - pred).rem_euclid(65536);
            let d = if d > 32768 { d - 65536 } else { d };
            let s = if d == 32768 { 16 } else { 32 - d.unsigned_abs().leading_zeros() };
            put(&mut o, s, l[c]);
            if (1..16).contains(&s) { put(&mut o, (if d < 0 { d + (1 << s) - 1 } else { d }) as u32, s); }
        }
        put(&mut o, 0x7F, 7); // pad with 1 bits
        o.extend([0xFF, 0xD9]);
        o
    }

    /// Hand-built CR2: TIFF header + 'CR' v2, IFD0 (Model, EXIF ptr), EXIF (exposure, ISO, date,
    /// MakerNote → SensorInfo), raw IFD (strip, slice tag).
    fn cr2(model: &str, w: usize, h: usize, si_borders: [u16; 4], slices: Option<[u16; 3]>, jpeg: &[u8]) -> Vec<u8> {
        type E = (u16, u16, u32, Vec<u8>);
        fn put_ifd(b: &mut Vec<u8>, es: &[E]) -> u32 {
            let at = b.len();
            let mut ext = at + 2 + 12 * es.len() + 4;
            let mut tail: Vec<u8> = vec![];
            b.extend((es.len() as u16).to_le_bytes());
            for (t, ty, n, d) in es {
                b.extend(t.to_le_bytes()); b.extend(ty.to_le_bytes()); b.extend(n.to_le_bytes());
                if d.len() <= 4 { let mut v = d.clone(); v.resize(4, 0); b.extend(v); } else { b.extend((ext as u32).to_le_bytes()); ext += d.len(); tail.extend(d); }
            }
            b.extend([0; 4]); b.extend(tail);
            at as u32
        }
        let sh = |v: &[u16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut b = b"II*\0\0\0\0\0CR\x02\0\0\0\0\0".to_vec();
        let mut si = vec![34, w as u16, h as u16, 1, 1]; si.extend(si_borders); si.extend([0; 8]);
        let mn = put_ifd(&mut b, &[(0xe0, 3, 17, sh(&si))]);
        let exif = put_ifd(&mut b, &[(0x829a, 5, 1, [1u32, 2].iter().flat_map(|v| v.to_le_bytes()).collect()), (0x8827, 3, 1, sh(&[800])),
            (0x9003, 2, 20, b"2022:03:04 22:02:38\0".to_vec()), (0x927c, 7, 64, mn.to_le_bytes().to_vec())]);
        let mut name = model.as_bytes().to_vec(); name.push(0);
        let ifd0 = put_ifd(&mut b, &[(0x110, 2, name.len() as u32, name), (0x8769, 4, 1, exif.to_le_bytes().to_vec())]);
        let strip = (b.len() + 200) as u32;
        let mut re = vec![(0x111, 4, 1, strip.to_le_bytes().to_vec()), (0x117, 4, 1, (jpeg.len() as u32).to_le_bytes().to_vec())];
        if let Some(s) = slices { re.push((0xc640, 3, 3, sh(&s))); }
        let raw = put_ifd(&mut b, &re);
        b[4..8].copy_from_slice(&ifd0.to_le_bytes());
        b[12..16].copy_from_slice(&raw.to_le_bytes());
        b.resize(strip as usize, 0);
        b.extend(jpeg);
        b
    }

    fn noise(n: usize, seed: u32) -> Vec<u16> {
        let mut s = seed;
        (0..n).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); 1000 + (s >> 20) as u16 % 3000 }).collect()
    }

    #[test]
    fn ljpeg_roundtrip_all_predictors_and_components() {
        for nf in [1, 2, 4] {
            for psv in 1..=7 {
                let (x, lines) = (5, 4);
                let mut smp = noise(x * nf * lines, psv as u32 * 7 + nf as u32);
                smp[3] = 0xFF; smp[4] = 0xFFFF; // big diffs, stuffed bytes, SSSS 16
                let l: Vec<u32> = (0..nf as u32).map(|c| 5 + c % 2).collect();
                let (y, n, out) = ljpeg(&enc_ljpeg(lines, x, nf, &smp, psv, &l), x * nf * lines).unwrap();
                assert_eq!((y, n, &out), (lines, x * nf, &smp), "nf={nf} psv={psv}");
            }
        }
    }

    #[test]
    fn cr2_slices_crop_phase_and_keywords() {
        // sensor 9x4 in slices 4+5; JPEG 6 samples x 2 components x 3 lines: line width (12) ≠ slice widths
        let (w, h) = (9, 4);
        let sensor = noise(w * h, 3);
        let mut stream = vec![];
        for (x0, sw) in [(0, 4), (4, 5)] { for r in 0..h { stream.extend(&sensor[r * w + x0..][..sw]); } }
        let j = enc_ljpeg(3, 6, 2, &stream, 1, &[5, 6]);
        let f = cr2("Test Cam", w, h, [1, 1, 7, 3], Some([1, 4, 5]), &j);
        assert_eq!(decode_raw(&f).unwrap(), (w, h, sensor.clone()));
        let img = read_cr2(&f).unwrap();
        assert_eq!((img.width, img.height, img.channels), (7, 3, 1)); // SensorInfo fallback crop
        assert_eq!(img.cfa.as_ref().unwrap().pattern, "BGGR"); // odd offset (1,1) flips RGGB
        assert_eq!(img.data[0], sensor[w + 1] as f32 / 65535.0);
        assert_eq!(img.data[7 * 3 - 1], sensor[3 * w + 7] as f32 / 65535.0);
        for (k, v) in [("EXPTIME", "0.5"), ("ISOSPEED", "800"), ("INSTRUME", "Test Cam"), ("DATE-OBS", "2022-03-04T22:02:38")] {
            assert_eq!(img.keyword(k), Some(v), "{k}");
        }
        let hd = header(&f[..f.len() - j.len()]).unwrap(); // header needs no pixel data
        assert_eq!((hd.width, hd.height, hd.channels, hd.cfa, hd.keywords), (7, 3, 1, true, img.keywords));
        // the 40D table entry wins over SensorInfo; no slice tag = one slice
        let (w, h) = (3944, 2622);
        let j = enc_ljpeg(h, w, 1, &vec![1024; w * h], 1, &[5]);
        let img = read_cr2(&cr2("Canon EOS 40D", w, h, [40, 23, 3927, 2614], None, &j)).unwrap();
        assert_eq!((img.width, img.height, img.cfa.unwrap().pattern.as_str()), (3908, 2602, "RGGB"));
    }

    #[test]
    fn cr2_bad_input_errs_never_panics() {
        let (w, h) = (9, 4);
        let sensor = noise(w * h, 5);
        let mut stream = vec![];
        for (x0, sw) in [(0, 4), (4, 5)] { for r in 0..h { stream.extend(&sensor[r * w + x0..][..sw]); } }
        let f = cr2("X", w, h, [0, 0, 8, 3], Some([1, 4, 5]), &enc_ljpeg(3, 6, 2, &stream, 1, &[5, 5]));
        for cut in 0..f.len() { assert!(read_cr2(&f[..cut]).is_err(), "cut {cut}"); }
        for i in 0..f.len() { for v in [0u8, 0xFF, 0x7F] { let mut g = f.clone(); g[i] = v; let _ = read_cr2(&g); } }
        // plain TIFF (no 'CR' marker) and a wrong slice tag
        let mut t = f.clone(); t[8] = 0;
        assert!(read_cr2(&t).unwrap_err().contains("not a Canon CR2"));
        assert!(read_cr2(&cr2("X", w, h, [0, 0, 8, 3], Some([1, 4, 4]), &[])).is_err());
        // fixed-seed random multi-byte corruption of the metadata/JPEG-header region, then truncation of each
        let hdr_end = f.len() - 40;
        let mut s = 12345u32;
        let mut rnd = |m: usize| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as usize % m };
        for _ in 0..3000 {
            let mut g = f.clone();
            for _ in 0..1 + rnd(6) { let i = rnd(hdr_end); g[i] = rnd(256) as u8; }
            let _ = read_cr2(&g);
            let cut = rnd(g.len());
            let _ = read_cr2(&g[..cut]);
            let _ = header(&g[..cut]);
        }
    }

    #[test]
    fn cr2_non_ascii_date_no_panic() {
        // 13 visible bytes + 2×0xFF: lossy UTF-8 expands to exactly 19 bytes (the old slicing panicked)
        let f = cr2("X", 9, 4, [0, 0, 8, 3], None, &[]);
        let at = f.windows(19).position(|w| w == b"2022:03:04 22:02:38").unwrap();
        let mut g = f.clone();
        g[at..at + 19].copy_from_slice(b"2022:\xFF\xFF:04 22:0\0\0\0\0");
        assert_eq!(header(&g).unwrap().keyword("DATE-OBS"), None);
    }

    #[test]
    fn cr2_huge_claim_errs_without_allocating() {
        // SensorInfo + SOF3 claim 32768×32768 (~2 GB of u16) but the stream is a few bytes
        let (w, h) = (32768, 32768);
        let mut j = enc_ljpeg(1, 1, 1, &[1000], 1, &[5]);
        let sof = j.windows(2).position(|m| m == [0xFF, 0xC3]).unwrap();
        j[sof + 5..sof + 9].copy_from_slice(&[0x80, 0, 0x80, 0]);
        let t = std::time::Instant::now();
        assert!(read_cr2(&cr2("X", w, h, [0, 0, 100, 100], None, &j)).unwrap_err().contains("too short"));
        assert!(t.elapsed().as_millis() < 100, "{:?}", t.elapsed());
    }

    #[test]
    fn cr2_crop_fallback_full_frame() {
        let (w, h) = (9, 4);
        let sensor = noise(w * h, 9);
        let f = cr2("Unknown", w, h, [5, 3, 2, 1], None, &enc_ljpeg(h, w, 1, &sensor, 1, &[5])); // inverted borders
        let img = read_cr2(&f).unwrap();
        assert_eq!((img.width, img.height, img.keyword("CR2CROP"), img.cfa.as_ref().unwrap().pattern.as_str()), (9, 4, Some("full"), "RGGB"));
    }
}
