//! Tile-compressed FITS images (FITS Standard 4.0 §10; Tiled Image Convention v2.3): RICE_1, GZIP_1,
//! GZIP_2 and NOCOMPRESS tiles, NO_DITHER / SUBTRACTIVE_DITHER_1/2 dequantisation and ZBLANK.
//! Tiles are decoded into an in-memory plain FITS and handed to `io::read_fits`, so normalisation,
//! the bottom-up flip, BAYERPAT and keywords follow exactly the uncompressed path.
//! RICE_1's bitstream is not in either document; the layout here was fixed by black-box probes of
//! astropy-written files (research/oracle/formats.md, H-RICE), never by reading any implementation.
use crate::io::{card, fits_cards};
use rayon::prelude::*;
use std::{io::Read, sync::OnceLock};

type R<T> = Result<T, String>;

/// True for a BINTABLE HDU holding a compressed image.
pub fn is_tile_compressed(cards: &[(String, String)]) -> bool {
    card(cards, "XTENSION").is_some_and(|v| v.trim() == "BINTABLE") && card(cards, "ZIMAGE") == Some("T")
}

/// 10000 Park–Miller uniform deviates (a = 16807, m = 2³¹ − 1, seed 1), FITS 4.0 Appendix I.
pub fn dither_table() -> &'static [f32; 10000] {
    static T: OnceLock<Box<[f32; 10000]>> = OnceLock::new();
    T.get_or_init(|| park_miller().0)
}

fn park_miller() -> (Box<[f32; 10000]>, f64) {
    let (a, m) = (16807.0f64, 2147483647.0f64);
    let mut seed = 1.0f64;
    let mut t = Box::new([0f32; 10000]);
    for v in t.iter_mut() {
        let temp = a * seed;
        seed = temp - m * (temp / m).trunc();
        *v = (seed / m) as f32;
    }
    (t, seed)
}

/// Decode one RICE_1 tile into `out.len()` integers (BYTEPIX 1 unsigned, 2/4 signed).
/// Layout (probe-confirmed): the first pixel raw, big-endian, BYTEPIX·8 bits; then blocks of
/// `blocksize` mapped differences (the first difference is against the first pixel itself, so 0).
/// Each block opens with an FS field of 3/4/5 bits holding fs+1: 0 = every difference is 0,
/// fsmax+1 (7/15/26) = raw block of full-width mapped values, else per value a unary run of zeros
/// ended by a 1 (the high part) then fs low bits. Mapping: even m → m/2, odd m → −(m+1)/2.
/// Pixels add up with wrap-around at the BYTEPIX width.
pub fn rice_decode(src: &[u8], out: &mut [i64], blocksize: usize, bytepix: usize) -> R<()> {
    let (fsbits, fsmax, bbits) = match bytepix { 1 => (3, 6, 8), 2 => (4, 14, 16), 4 => (5, 25, 32), _ => return Err(format!("RICE_1: BYTEPIX {bytepix} not supported")) };
    if blocksize == 0 { return Err("RICE_1: block size 0".into()); }
    let mut bits = Bits { s: src, pos: 0, acc: 0, n: 0 };
    let wrap = |v: i64| -> i64 { match bytepix { 1 => v as u8 as i64, 2 => v as i16 as i64, _ => v as i32 as i64 } };
    let mut last = wrap(bits.get(bbits)? as i64);
    for blk in out.chunks_mut(blocksize) {
        let fs = bits.get(fsbits)? as i64 - 1;
        if fs < 0 {
            blk.fill(last);
            continue;
        }
        for o in blk {
            let m = if fs == fsmax { bits.get(bbits)? } else if fs > fsmax {
                return Err("RICE_1: bad FS code".into());
            } else {
                let hi = bits.unary()?;
                (hi << fs) | bits.get(fs as u32)?
            };
            let d = if m & 1 == 0 { (m >> 1) as i64 } else { !((m >> 1) as i64) };
            last = wrap(last.wrapping_add(d));
            *o = last;
        }
    }
    Ok(())
}

/// MSB-first bit reader.
struct Bits<'a> { s: &'a [u8], pos: usize, acc: u64, n: u32 }
impl Bits<'_> {
    fn refill(&mut self) -> R<()> {
        while self.n <= 56 {
            match self.s.get(self.pos) {
                Some(&b) => { self.acc |= (b as u64) << (56 - self.n); self.n += 8; self.pos += 1; }
                None if self.n > 0 => return Ok(()),
                None => return Err("RICE_1: tile data truncated".into()),
            }
        }
        Ok(())
    }
    fn get(&mut self, k: u32) -> R<u64> {
        if k == 0 { return Ok(0); }
        if self.n < k { self.refill()?; if self.n < k { return Err("RICE_1: tile data truncated".into()); } }
        let v = self.acc >> (64 - k);
        self.acc <<= k;
        self.n -= k;
        Ok(v)
    }
    /// Count zeros up to and including the terminating 1.
    fn unary(&mut self) -> R<u64> {
        let mut z = 0u64;
        loop {
            if self.n == 0 { self.refill()?; }
            let lz = self.acc.leading_zeros().min(self.n);
            if lz < self.n {
                z += lz as u64;
                // lz + 1 can be 64 (63 zeros then the 1 in a full buffer); a 64-bit shift would overflow.
                self.acc = self.acc.checked_shl(lz + 1).unwrap_or(0);
                self.n -= lz + 1;
                return Ok(z);
            }
            z += self.n as u64;
            self.acc = 0;
            self.n = 0;
            if z > 1 << 33 { return Err("RICE_1: corrupt unary code".into()); }
        }
    }
}

/// A BINTABLE column: byte offset in the row, and the variable-array kind ('P'/'Q' + element type) or a scalar type.
#[derive(Clone, Copy)]
struct Col { off: usize, va: Option<(bool, u8)>, ty: u8 }

fn elem_size(t: u8) -> R<usize> {
    Ok(match t { b'L' | b'B' | b'A' | b'X' => 1, b'I' => 2, b'J' | b'E' => 4, b'K' | b'D' | b'C' => 8, b'M' => 16, _ => return Err(format!("BINTABLE: unknown type {}", t as char)) })
}

/// Read the first tile-compressed image HDU of a FITS file.
pub fn read_tiled(b: &[u8]) -> R<crate::Image> {
    // ---- walk HDUs (FITS 4.0 §7) ----
    let mut off = 0usize;
    let (cards, hdr_start, data_start) = loop {
        let (cards, dlen) = fits_cards(b.get(off..).ok_or("FITS: no tile-compressed image HDU")?)?;
        let num = |k: &str| card(&cards, k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) as u64;
        if is_tile_compressed(&cards) { break (cards, off, off + dlen); }
        let naxis = num("NAXIS");
        let mut n = if naxis == 0 { 0 } else { (1..=naxis).try_fold(1u64, |a, i| a.checked_mul(num(&format!("NAXIS{i}")))).ok_or("FITS: size overflow")? };
        let bytes = card(&cards, "BITPIX").and_then(|v| v.parse::<i64>().ok()).unwrap_or(8).unsigned_abs() / 8;
        let gcount = if card(&cards, "GCOUNT").is_some() { num("GCOUNT") } else { 1 };
        n = n.checked_add(num("PCOUNT")).and_then(|v| v.checked_mul(gcount)).and_then(|v| v.checked_mul(bytes)).ok_or("FITS: size overflow")?;
        off = (off + dlen).checked_add((n as usize).div_ceil(2880) * 2880).ok_or("FITS: size overflow")?;
        if off >= b.len() { return Err("FITS: no tile-compressed image HDU".into()); }
    };
    let s = |k: &str| card(&cards, k).map(str::trim);
    let int = |k: &str| s(k).and_then(|v| v.parse::<f64>().ok()).map(|v| v as i64);
    let need = |k: &str| int(k).ok_or_else(|| format!("tiled FITS: no {k}"));

    // ---- image geometry ----
    let zbitpix = need("ZBITPIX")?;
    if ![8, 16, 32, -32, -64].contains(&zbitpix) { return Err(format!("tiled FITS: ZBITPIX {zbitpix} not supported")); }
    let znaxis = need("ZNAXIS")? as usize;
    if !(2..=3).contains(&znaxis) { return Err("tiled FITS: need ZNAXIS 2 or 3".into()); }
    let mut dims = [1usize; 3];
    let mut tile = [1usize; 3];
    for i in 0..znaxis {
        let d = need(&format!("ZNAXIS{}", i + 1))?;
        if d <= 0 || d > 1 << 20 { return Err(format!("tiled FITS: bad ZNAXIS{} = {d}", i + 1)); }
        dims[i] = d as usize;
        let t = int(&format!("ZTILE{}", i + 1)).unwrap_or(if i == 0 { d } else { 1 });
        if t <= 0 { return Err("tiled FITS: bad ZTILE".into()); }
        tile[i] = (t as usize).min(dims[i]);
    }
    let npix = dims[0].checked_mul(dims[1]).and_then(|v| v.checked_mul(dims[2])).ok_or("tiled FITS: size overflow")?;
    let nt = [0, 1, 2].map(|i| dims[i].div_ceil(tile[i]));
    let ntiles = nt[0] * nt[1] * nt[2];

    // ---- compression parameters ----
    let cmp = s("ZCMPTYPE").ok_or("tiled FITS: no ZCMPTYPE")?.to_string();
    let zparam = |name: &str| (1..=999).map_while(|i| s(&format!("ZNAME{i}")).map(|n| (i, n)))
        .find(|(_, n)| n.eq_ignore_ascii_case(name)).and_then(|(i, _)| int(&format!("ZVAL{i}")));
    let blocksize = zparam("BLOCKSIZE").unwrap_or(32) as usize;
    if matches!(cmp.as_str(), "RICE_1" | "RICE_ONE") && blocksize != 16 && blocksize != 32 { return Err(format!("tiled FITS: RICE_1 BLOCKSIZE {blocksize} (16 or 32 allowed)")); }
    let bytepix = zparam("BYTEPIX").unwrap_or(4) as usize;
    let quant = s("ZQUANTIZ").unwrap_or("NO_DITHER").to_string();
    let dither = match quant.as_str() { "NO_DITHER" => 0, "SUBTRACTIVE_DITHER_1" => 1, "SUBTRACTIVE_DITHER_2" => 2, q => return Err(format!("tiled FITS: ZQUANTIZ {q} not supported")) };
    let zdither0 = int("ZDITHER0").unwrap_or(1).rem_euclid(10000) as usize;

    // ---- table layout ----
    let row_len = need("NAXIS1")? as usize;
    let nrows = need("NAXIS2")? as usize;
    if nrows < ntiles { return Err(format!("tiled FITS: {nrows} table rows for {ntiles} tiles")); }
    let table_len = row_len.checked_mul(nrows).ok_or("tiled FITS: size overflow")?;
    let heap = data_start.checked_add(int("THEAP").map_or(table_len, |v| v.max(0) as usize)).ok_or("tiled FITS: size overflow")?;
    let mut cols: Vec<(String, Col)> = vec![];
    let mut pos = 0;
    for i in 1..=need("TFIELDS")? {
        let f = s(&format!("TFORM{i}")).ok_or("tiled FITS: missing TFORM")?.to_ascii_uppercase();
        let digits = f.bytes().take_while(u8::is_ascii_digit).count();
        let rep: usize = if digits == 0 { 1 } else { f[..digits].parse().map_err(|_| "bad TFORM")? };
        let fb = f.as_bytes();
        let t = *fb.get(digits).ok_or("bad TFORM")?;
        let (col, size) = if t == b'P' || t == b'Q' {
            let et = *fb.get(digits + 1).ok_or("bad TFORM")?;
            (Col { off: pos, va: Some((t == b'Q', et)), ty: et }, if t == b'Q' { 16 } else { 8 } * rep)
        } else {
            (Col { off: pos, va: None, ty: t }, if t == b'X' { rep.div_ceil(8) } else { elem_size(t)? * rep })
        };
        cols.push((s(&format!("TTYPE{i}")).unwrap_or("").to_ascii_uppercase().replace(' ', "_"), col));
        pos += size;
    }
    if pos > row_len { return Err(format!("tiled FITS: columns need {pos} bytes per row, NAXIS1 = {row_len}")); }
    if data_start.checked_add(table_len).is_none_or(|e| e > b.len()) { return Err("tiled FITS: table truncated".into()); }
    let col = |n: &str| cols.iter().find(|(c, _)| c == n).map(|(_, c)| *c);
    let (cdata, gzdata, rawdata) = (col("COMPRESSED_DATA").ok_or("tiled FITS: no COMPRESSED_DATA column")?, col("GZIP_COMPRESSED_DATA"), col("UNCOMPRESSED_DATA"));
    let (czs, czz, czb) = (col("ZSCALE"), col("ZZERO"), col("ZBLANK"));
    let fnum = |k: &str| s(k).and_then(|v| v.parse::<f64>().ok());
    let (kzs, kzz, kzb) = (fnum("ZSCALE"), fnum("ZZERO"), int("ZBLANK"));
    let quantised = zbitpix < 0 && (czs.is_some() || kzs.is_some());

    let row = |r: usize| b.get(data_start + r * row_len..data_start + (r + 1) * row_len).ok_or_else(|| "tiled FITS: table truncated".to_string());
    // Heap bytes of a variable-length array cell, and its element count.
    let cell = |r: usize, c: Col| -> R<(&[u8], usize)> {
        let rw = row(r)?;
        let (q, et) = c.va.ok_or("tiled FITS: data column is not a variable-length array")?;
        let (n, o) = if q {
            let g = |k: usize| u64::from_be_bytes(rw[c.off + k..c.off + k + 8].try_into().unwrap()) as usize;
            (g(0), g(8))
        } else {
            let g = |k: usize| u32::from_be_bytes(rw[c.off + k..c.off + k + 4].try_into().unwrap()) as usize;
            (g(0), g(4))
        };
        let len = n.checked_mul(elem_size(et)?).ok_or("tiled FITS: size overflow")?;
        let st = heap.checked_add(o).ok_or("tiled FITS: size overflow")?;
        Ok((b.get(st..st.checked_add(len).ok_or("tiled FITS: size overflow")?).ok_or("tiled FITS: heap truncated")?, n))
    };
    let scalar = |r: usize, c: Option<Col>, k: Option<f64>| -> R<Option<f64>> {
        match c {
            Some(c) => {
                let rw = row(r)?;
                let x = &rw[c.off..];
                Ok(Some(match c.ty { b'D' => f64::from_be_bytes(x[..8].try_into().unwrap()), b'E' => f32::from_be_bytes(x[..4].try_into().unwrap()) as f64,
                    b'J' => i32::from_be_bytes(x[..4].try_into().unwrap()) as f64, b'K' => i64::from_be_bytes(x[..8].try_into().unwrap()) as f64,
                    b'I' => i16::from_be_bytes(x[..2].try_into().unwrap()) as f64, _ => return Err("tiled FITS: bad scale column type".into()) }))
            }
            None => Ok(k),
        }
    };
    let pix_bytes = zbitpix.unsigned_abs() as usize / 8;
    let table = dither_table();

    // ---- decode tiles in parallel ----
    let tiles: Vec<Vec<f64>> = (0..ntiles).into_par_iter().map(|t| -> R<Vec<f64>> {
        let (tx, ty, tz) = (t % nt[0], t / nt[0] % nt[1], t / (nt[0] * nt[1]));
        let n = [(0, tx), (1, ty), (2, tz)].iter().map(|&(i, k)| tile[i].min(dims[i] - k * tile[i])).product::<usize>();
        let (cd, _) = cell(t, cdata)?;
        let typed = |bytes: &[u8], sz: usize, float: bool| -> R<Vec<f64>> {
            if bytes.len() < n * sz { return Err(format!("tiled FITS: tile {} holds {} of {} bytes", t + 1, bytes.len(), n * sz)); }
            Ok(bytes.chunks_exact(sz).take(n).map(|c| match (sz, float) {
                (1, _) => c[0] as f64,
                (2, _) => i16::from_be_bytes([c[0], c[1]]) as f64,
                (4, false) => i32::from_be_bytes(c.try_into().unwrap()) as f64,
                (4, true) => f32::from_be_bytes(c.try_into().unwrap()) as f64,
                (_, false) => i64::from_be_bytes(c.try_into().unwrap()) as f64,
                _ => f64::from_be_bytes(c.try_into().unwrap()),
            }).collect())
        };
        let gunzip = |z: &[u8]| -> R<Vec<u8>> {
            let mut o = vec![];
            flate2::read::MultiGzDecoder::new(z).take((n * 8 + 1) as u64).read_to_end(&mut o).map_err(|e| format!("tiled FITS: gzip tile {}: {e}", t + 1))?;
            Ok(o)
        };
        if cd.is_empty() {
            // Fallback rows hold the raw ZBITPIX-typed pixels: never dequantised (convention §3).
            if let Some(g) = gzdata.map(|c| cell(t, c)).transpose()?.filter(|g| g.1 > 0) {
                return typed(&gunzip(g.0)?, pix_bytes, zbitpix < 0);
            }
            if let Some(u) = rawdata.map(|c| cell(t, c)).transpose()?.filter(|u| u.1 > 0) {
                let et = rawdata.unwrap().ty;
                return typed(u.0, elem_size(et)?, et == b'E' || et == b'D');
            }
            return Err(format!("tiled FITS: tile {} has no data", t + 1));
        }
        // Integers coming out of the codec: quantised floats use 32-bit ints.
        let isz = if quantised { 4 } else { pix_bytes };
        let ints: Vec<f64> = match cmp.as_str() {
            "RICE_1" | "RICE_ONE" => {
                // Every block costs at least one FS field, so this bounds n by the stored bytes before allocating.
                if n > cd.len().saturating_mul(8 * blocksize) { return Err(format!("tiled FITS: tile {} too short for {n} pixels", t + 1)); }
                let mut o = vec![0i64; n];
                rice_decode(cd, &mut o, blocksize, bytepix)?;
                o.into_iter().map(|v| v as f64).collect()
            }
            "GZIP_1" => typed(&gunzip(cd)?, isz, !quantised && zbitpix < 0)?,
            "GZIP_2" => {
                let z = gunzip(cd)?;
                let m = z.len() / isz;
                let un: Vec<u8> = (0..m * isz).map(|k| z[(k % isz) * m + k / isz]).collect();
                typed(&un, isz, !quantised && zbitpix < 0)?
            }
            "NOCOMPRESS" => typed(cd, isz, !quantised && zbitpix < 0)?,
            c => return Err(format!("tiled FITS: ZCMPTYPE {c} not supported")),
        };
        if !quantised { return Ok(ints); }
        let zs = scalar(t, czs, kzs)?.ok_or("tiled FITS: no ZSCALE")?;
        let zz = scalar(t, czz, kzz)?.unwrap_or(0.0);
        let blank = scalar(t, czb, kzb.map(|v| v as f64))?;
        // Dither schedule, FITS 4.0 §10.2.1 steps 4–5. FITS 4.0 says I1 wraps at 500, convention v2.3
        // at 10000; astropy-written files only decode with 10000 (probe f3_d1_bigtile, 22000-px tile).
        // The text gives I0 = (Ntile − 1 + ZDITHER0) mod 10000 with Ntile the 1-based row; astropy-written
        // files decode only one lower, i.e. with the 0-based tile index t (probes f3_*, f5_gzip2_f32_q).
        let mut i0 = (t + zdither0 + 9999) % 10000;
        let mut i1 = (table[i0] * 500.0) as usize;
        Ok(ints.into_iter().map(|v| {
            let r = table[i1];
            i1 += 1;
            if i1 == 10000 { i0 = (i0 + 1) % 10000; i1 = (table[i0] * 500.0) as usize; }
            if Some(v) == blank { f64::NAN }
            // FITS 4.0 says −2147483647; astropy-written files use −2147483646 (probe F4). Accept both:
            // ZZERO sits ~2³¹ above any real quantised pixel, so neither code occurs as data.
            else if dither == 2 && (v == -2147483647.0 || v == -2147483646.0) { 0.0 }
            else if dither == 0 { v * zs + zz }
            else { (v - r as f64 + 0.5) * zs + zz }
        }).collect())
    }).collect::<R<_>>()?;

    // ---- assemble a plain FITS and reuse the normal reader ----
    let mut px = vec![0f64; npix];
    for (t, v) in tiles.iter().enumerate() {
        let (tx, ty, tz) = (t % nt[0], t / nt[0] % nt[1], t / (nt[0] * nt[1]));
        let (x0, y0, z0) = (tx * tile[0], ty * tile[1], tz * tile[2]);
        let (w, h, d) = (tile[0].min(dims[0] - x0), tile[1].min(dims[1] - y0), tile[2].min(dims[2] - z0));
        if v.len() != w * h * d { return Err(format!("tiled FITS: tile {} decoded {} of {} pixels", t + 1, v.len(), w * h * d)); }
        for z in 0..d { for y in 0..h {
            let dst = ((z0 + z) * dims[1] + y0 + y) * dims[0] + x0;
            px[dst..dst + w].copy_from_slice(&v[(z * h + y) * w..(z * h + y + 1) * w]);
        } }
    }
    let mut out = String::new();
    let mut put = |k: &str, v: String| out.push_str(&format!("{k:<8}= {v:>20}{:50}", ""));
    put("SIMPLE", "T".into());
    put("BITPIX", zbitpix.to_string());
    put("NAXIS", znaxis.to_string());
    for i in 0..znaxis { put(&format!("NAXIS{}", i + 1), dims[i].to_string()); }
    let mut hdr = out.into_bytes();
    for c in b[hdr_start..data_start].chunks(80) {
        let key = String::from_utf8_lossy(&c[..8.min(c.len())]).trim().to_string();
        if key == "END" { break; }
        if !table_or_z_key(&key) { hdr.extend_from_slice(c); }
    }
    hdr.extend_from_slice(format!("{:<80}", "END").as_bytes());
    hdr.resize(hdr.len().div_ceil(2880) * 2880, b' ');
    hdr.reserve(npix * pix_bytes);
    for v in px {
        match zbitpix {
            8 => hdr.push(v as u8),
            16 => hdr.extend_from_slice(&(v as i16).to_be_bytes()),
            32 => hdr.extend_from_slice(&(v as i32).to_be_bytes()),
            -32 => hdr.extend_from_slice(&(v as f32).to_be_bytes()),
            _ => hdr.extend_from_slice(&v.to_be_bytes()),
        }
    }
    crate::io::read_fits(&hdr)
}

/// Cards that describe the table or the compression, not the image (FITS 4.0 §10.1, §7.3).
fn table_or_z_key(k: &str) -> bool {
    const EXACT: &[&str] = &["XTENSION", "BITPIX", "NAXIS", "NAXIS1", "NAXIS2", "NAXIS3", "PCOUNT", "GCOUNT", "TFIELDS", "THEAP", "EXTNAME",
        "CHECKSUM", "DATASUM", "ZIMAGE", "ZCMPTYPE", "ZBITPIX", "ZNAXIS", "ZQUANTIZ", "ZDITHER0", "ZBLANK", "ZSCALE", "ZZERO", "ZSIMPLE",
        "ZEXTEND", "ZBLOCKED", "ZTENSION", "ZPCOUNT", "ZGCOUNT", "ZHECKSUM", "ZDATASUM", "ZMASKCMP", "SIMPLE", "EXTEND"];
    const INDEXED: &[&str] = &["TTYPE", "TFORM", "TUNIT", "TDIM", "TSCAL", "TZERO", "TNULL", "TDISP", "ZNAXIS", "ZTILE", "ZNAME", "ZVAL"];
    EXACT.contains(&k) || INDEXED.iter().any(|p| k.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    #[test]
    fn dither_table_10000th_seed() {
        let (t, seed) = park_miller();
        assert_eq!(seed, 1043618065.0);
        assert_eq!(t[0], (16807.0f64 / 2147483647.0) as f32);
        assert_eq!(dither_table()[9999], t[9999]);
    }

    #[test]
    fn rice_known_vectors() {
        // (name, BYTEPIX, astropy RICE_1 tile bytes, pixels) from research/oracle/tools probes (BLOCKSIZE 32)
        let v: &[(&str, usize, &str, Vec<i64>)] = &[
            ("const", 2, "000700", vec![7; 40]),
            ("ramp", 2, "000019249249249249249249249244924924", (0..40).collect()),
            ("outlier", 2, "0000c80080080080080080080080080080080080080080080080080080080080000000005300000000297e00200200200200200200200200200000",
                (0..40).map(|i| if i == 20 { 30000 } else { 0 }).collect()),
            ("raw16", 2, "f922f000013c87c9663fe2b3837f6a477405c0", vec![-1758, 774, 16721, 29520, -30484, -23321, 21163, 29401]),
            ("wrap16", 2, "80001a5294", [-32768, 32767].repeat(4)),
            ("topfs", 2, "0000e8001f403e7f7d00f9fdf403e7f7d00f9fdf403e7f7d00f9fdf403e7f7d00f9fdf403e7f7d00f9fdf403e7f7d00f9fdf403e7f7d00f9fdf403e7f7d000", [0, 8000].repeat(16)),
            ("u8raw", 1, "3fe0041c7c697c7b89c0", vec![63, 79, 221, 107, 69, 211, 65, 104]),
            ("wrapu8", 1, "0034a528", [0, 255].repeat(4)),
            ("i32ramp", 4, "fffe79601c666660", (0..6).map(|i| i * 3 - 100000).collect()),
            ("i32raw", 4, "24d1fa29d00000000181fce27f6bf299f8ee4e52f8", vec![617740841, 213003265, -1779236255, -2029118159]),
            ("wrap32", 4, "800000000d2940", [-2147483648, 2147483647].repeat(3)),
            ("const1000", 2, "fffd00000000000000000000000000000000", vec![-3; 1000]),
        ];
        for (name, bp, hex, want) in v {
            let mut out = vec![0i64; want.len()];
            rice_decode(&hx(hex), &mut out, 32, *bp).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(&out, want, "{name}");
        }
    }

    #[test]
    fn rice_zero_block_and_raw_block() {
        // first value 5, FS code 0 → the block repeats it
        let mut o = [0i64; 16];
        rice_decode(&[0, 5, 0], &mut o, 16, 2).unwrap();
        assert_eq!(o, [5; 16]);
        // raw block (code 15 for BYTEPIX 2): first 0, mapped 0 then mapped 3 → diff −2
        let mut o = [0i64; 2];
        rice_decode(&[0, 0, 0xf0, 0, 0, 0, 0x30], &mut o, 16, 2).unwrap();
        assert_eq!(o, [0, -2]);
    }

    #[test]
    fn rice_blocksize_16_two_blocks_and_long_unary() {
        // hand-built: first 5; block 1 (16 px) zero code; block 2 FS code 1 (fs 0): four mapped 2 → +1 each
        let mut o = [0i64; 20];
        rice_decode(&[0x00, 0x05, 0x01, 0x24, 0x90], &mut o, 16, 2).unwrap();
        assert_eq!(o[..16], [5; 16]);
        assert_eq!(o[16..], [6, 7, 8, 9]);
        // unary run of 63 zeros ending in the last bit of a full 64-bit buffer, then a zero raw value
        let mut b = Bits { s: &[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0], pos: 0, acc: 0, n: 0 };
        assert_eq!(b.unary().unwrap(), 63);
        assert_eq!((b.get(32).unwrap(), b.get(32).unwrap()), (0, 0));
    }

    #[test]
    fn rice_bad_input_is_err() {
        let mut o = [0i64; 40];
        assert!(rice_decode(&hx("000019249249"), &mut o, 32, 2).is_err()); // truncated
        assert!(rice_decode(&[], &mut o, 32, 2).is_err());
        assert!(rice_decode(&[0, 0, 0xff, 0xff], &mut o, 32, 8).is_err());
        assert!(rice_decode(&[0, 0, 0xff, 0xff], &mut o, 0, 2).is_err());
        assert!(rice_decode(&[0xff; 64], &mut o, 32, 4).is_err()); // FS code 31 > 26 (raw) for BYTEPIX 4
        assert!(rice_decode(&[0, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0], &mut o, 32, 2).is_err()); // endless unary
    }

    /// Test-only writer: a primary HDU plus one tile-compressed BINTABLE. Each row has a data cell
    /// and optionally a GZIP_COMPRESSED_DATA cell and ZSCALE/ZZERO/ZBLANK values.
    struct Row { data: Vec<u8>, gz: Vec<u8>, scale: Option<(f64, f64)>, blank: Option<i32> }
    fn row(data: Vec<u8>) -> Row { Row { data, gz: vec![], scale: None, blank: None } }
    fn fz(cards: &[(&str, &str)], rows: &[Row]) -> Vec<u8> {
        let gz = rows.iter().any(|r| !r.gz.is_empty());
        let sc = rows.iter().any(|r| r.scale.is_some());
        let bl = rows.iter().any(|r| r.blank.is_some());
        let mut forms = vec![("COMPRESSED_DATA", "1PB")];
        if gz { forms.push(("GZIP_COMPRESSED_DATA", "1PB")); }
        if sc { forms.extend([("ZSCALE", "1D"), ("ZZERO", "1D")]); }
        if bl { forms.push(("ZBLANK", "1J")); }
        let rowlen: usize = forms.iter().map(|f| match f.1 { "1PB" | "1D" => 8, _ => 4 }).sum();
        let (mut table, mut heap) = (vec![], vec![]);
        for r in rows {
            let mut desc = |d: &[u8]| { table.extend_from_slice(&(d.len() as u32).to_be_bytes()); table.extend_from_slice(&(heap.len() as u32).to_be_bytes()); heap.extend_from_slice(d); };
            desc(&r.data);
            if gz { desc(&r.gz); }
            if sc { let (s, z) = r.scale.unwrap(); table.extend_from_slice(&s.to_be_bytes()); table.extend_from_slice(&z.to_be_bytes()); }
            if bl { table.extend_from_slice(&r.blank.unwrap().to_be_bytes()); }
        }
        let mut h = String::new();
        let mut put = |k: &str, v: &str| h.push_str(&format!("{:<80}", format!("{k:<8}= {v:>20}")));
        put("SIMPLE", "T"); put("BITPIX", "8"); put("NAXIS", "0");
        h.push_str(&format!("{:<80}", "END"));
        let mut b = h.into_bytes();
        b.resize(2880, b' ');
        let mut h = String::new();
        let mut put = |k: &str, v: &str| h.push_str(&format!("{:<80}", format!("{k:<8}= {v:>20}")));
        put("XTENSION", "'BINTABLE'"); put("BITPIX", "8"); put("NAXIS", "2"); put("NAXIS1", &rowlen.to_string()); put("NAXIS2", &rows.len().to_string());
        put("PCOUNT", &heap.len().to_string()); put("GCOUNT", "1"); put("TFIELDS", &forms.len().to_string());
        for (i, (t, f)) in forms.iter().enumerate() { put(&format!("TTYPE{}", i + 1), &format!("'{t}'")); put(&format!("TFORM{}", i + 1), &format!("'{f}'")); }
        put("ZIMAGE", "T");
        for (k, v) in cards { put(k, v); }
        h.push_str(&format!("{:<80}", "END"));
        let mut hb = h.into_bytes();
        hb.resize(hb.len().div_ceil(2880) * 2880, b' ');
        b.extend(hb);
        table.extend(heap);
        b.extend(&table);
        b.resize(b.len().div_ceil(2880) * 2880, 0);
        b
    }
    fn gzip(d: &[u8]) -> Vec<u8> { let mut e = flate2::write::GzEncoder::new(vec![], flate2::Compression::default()); e.write_all(d).unwrap(); e.finish().unwrap() }
    fn be16(v: &[i16]) -> Vec<u8> { v.iter().flat_map(|x| x.to_be_bytes()).collect() }
    fn be32(v: &[i32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_be_bytes()).collect() }

    #[test]
    fn partial_edge_tiles() {
        // 5x3 int16 image, 2x2 tiles (3x2 grid, edges partial), NOCOMPRESS; FITS row 0 is the bottom
        let px = |x: usize, y: usize| (100 * y + x) as i16;
        let mut rows = vec![];
        for ty in 0..2 { for tx in 0..3 {
            let mut v = vec![];
            for y in ty * 2..(ty * 2 + 2).min(3) { for x in tx * 2..(tx * 2 + 2).min(5) { v.push(px(x, y)); } }
            rows.push(row(be16(&v)));
        } }
        let b = fz(&[("ZCMPTYPE", "'NOCOMPRESS'"), ("ZBITPIX", "16"), ("ZNAXIS", "2"), ("ZNAXIS1", "5"), ("ZNAXIS2", "3"), ("ZTILE1", "2"), ("ZTILE2", "2"), ("OBJECT", "'M 51'")], &rows);
        let img = read_tiled(&b).unwrap();
        assert_eq!((img.width, img.height), (5, 3));
        for y in 0..3 { for x in 0..5 {
            assert_eq!(img.data[(2 - y) * 5 + x], (px(x, y) as f32 + 32768.0) / 65535.0, "({x},{y})");
        } }
        assert_eq!(img.keyword("OBJECT"), Some("M 51"));
        assert!(img.keywords.iter().all(|(k, _)| !k.starts_with('Z') && !k.starts_with('T')), "{:?}", img.keywords);
    }

    #[test]
    fn gzip2_unshuffle() {
        let v: Vec<i16> = (0..12).map(|i| i * 300 - 1000).collect();
        let raw = be16(&v);
        let sh: Vec<u8> = (0..2).flat_map(|j| raw.iter().skip(j).step_by(2).copied().collect::<Vec<_>>()).collect();
        let base = [("ZBITPIX", "16"), ("ZNAXIS", "2"), ("ZNAXIS1", "12"), ("ZNAXIS2", "1")];
        let a = read_tiled(&fz(&[&[("ZCMPTYPE", "'GZIP_2'")][..], &base].concat(), &[row(gzip(&sh))])).unwrap();
        let b = read_tiled(&fz(&[&[("ZCMPTYPE", "'GZIP_1'")][..], &base].concat(), &[row(gzip(&raw))])).unwrap();
        assert_eq!(a.data, b.data);
        assert_eq!(a.data[1], (-700.0 + 32768.0) / 65535.0);
    }

    fn qfloat(quant: &str, ints: &[i32], blank: Option<&str>) -> crate::Image {
        let mut cards = vec![("ZCMPTYPE", "'GZIP_1'"), ("ZBITPIX", "-32"), ("ZNAXIS", "2"), ("ZNAXIS1", "4"), ("ZNAXIS2", "1"), ("ZQUANTIZ", quant), ("ZDITHER0", "1")];
        if let Some(b) = blank { cards.push(("ZBLANK", b)); }
        read_tiled(&fz(&cards, &[Row { data: gzip(&be32(ints)), gz: vec![], scale: Some((0.25, 0.5)), blank: None }])).unwrap()
    }

    #[test]
    fn zblank_to_nan() {
        let img = qfloat("'NO_DITHER'", &[0, 4, -2147483648, 2], Some("-2147483648"));
        assert_eq!(img.data[0], 0.5);
        assert_eq!(img.data[1], 1.5);
        assert!(img.data[2].is_nan());
        // ZBLANK as a column wins over the keyword
        let b = fz(&[("ZCMPTYPE", "'GZIP_1'"), ("ZBITPIX", "-32"), ("ZNAXIS", "2"), ("ZNAXIS1", "2"), ("ZNAXIS2", "1"), ("ZBLANK", "7")],
            &[Row { data: gzip(&be32(&[7, 9])), gz: vec![], scale: Some((1.0, 0.0)), blank: Some(9) }]);
        let img = read_tiled(&b).unwrap();
        assert!(img.data[0] == 7.0 / 65535.0 && img.data[1].is_nan(), "{:?}", img.data);
    }

    #[test]
    fn dither2_zero_exact() {
        let img = qfloat("'SUBTRACTIVE_DITHER_2'", &[-2147483647, 4, 4, -2147483647], None);
        assert_eq!((img.data[0], img.data[3]), (0.0, 0.0));
        assert_eq!(qfloat("'SUBTRACTIVE_DITHER_2'", &[-2147483646, 4, 4, 4], None).data[0], 0.0);
        // DITHER_1 keeps the same code as an ordinary value; pixel 1 uses RN(I1 + 1); tile 0, ZDITHER0 1 → I0 = 0
        let t = dither_table();
        let i1 = (t[0] * 500.0) as usize;
        let want = ((4.0 - t[i1 + 1] as f64 + 0.5) * 0.25 + 0.5) as f32;
        assert_eq!(qfloat("'SUBTRACTIVE_DITHER_2'", &[0, 4, 4, 4], None).data[1], want);
        assert_ne!(qfloat("'SUBTRACTIVE_DITHER_1'", &[-2147483647, 0, 0, 0], None).data[0], 0.0);
    }

    #[test]
    fn dither_schedule_tile_wrap() {
        // second tile (t = 1) with ZDITHER0 = 10000 starts at I0 = (1 + 10000 − 1) mod 10000 = 0; I1 runs
        // past 9999, which steps I0 to 1 and restarts I1 at INT(RN(1)·500).
        let t = dither_table();
        let i1 = (t[0] * 500.0) as usize;
        let n = 10000 - i1 + 2;
        let b = fz(&[("ZCMPTYPE", "'GZIP_1'"), ("ZBITPIX", "-32"), ("ZNAXIS", "2"), ("ZNAXIS1", &n.to_string()), ("ZNAXIS2", "2"),
            ("ZQUANTIZ", "'SUBTRACTIVE_DITHER_1'"), ("ZDITHER0", "10000")],
            &[0, 1].map(|_| Row { data: gzip(&be32(&vec![0; n])), gz: vec![], scale: Some((1.0, 0.0)), blank: None }));
        let img = read_tiled(&b).unwrap();
        // FITS row 1 (tile 2) is displayed as row 0; values are 0.5 − RN, never > 2, so kept as is
        let r = &img.data[..n];
        assert_eq!(r[0], (0.5 - t[i1] as f64) as f32);
        assert_eq!(r[n - 3], (0.5 - t[9999] as f64) as f32);
        let j = (t[1] * 500.0) as usize;
        assert_eq!((r[n - 2], r[n - 1]), ((0.5 - t[j] as f64) as f32, (0.5 - t[j + 1] as f64) as f32));
    }

    #[test]
    fn gzip_fallback_rows_not_dequantised() {
        let raw: Vec<u8> = [1.5f32, -2.0].iter().flat_map(|v| v.to_be_bytes()).collect();
        let b = fz(&[("ZCMPTYPE", "'RICE_1'"), ("ZBITPIX", "-32"), ("ZNAXIS", "2"), ("ZNAXIS1", "2"), ("ZNAXIS2", "1"), ("ZQUANTIZ", "'SUBTRACTIVE_DITHER_1'")],
            &[Row { data: vec![], gz: gzip(&raw), scale: Some((0.0, 0.0)), blank: None }]);
        assert_eq!(read_tiled(&b).unwrap().data, vec![1.5, -2.0]);
    }

    #[test]
    fn bad_tables_are_clean_err() {
        let ok = [("ZCMPTYPE", "'NOCOMPRESS'"), ("ZBITPIX", "16"), ("ZNAXIS", "2"), ("ZNAXIS1", "2"), ("ZNAXIS2", "1")];
        assert!(read_tiled(&fz(&ok, &[row(be16(&[1, 2]))])).is_ok());
        assert!(read_tiled(&fz(&ok, &[row(be16(&[1]))])).is_err()); // short tile
        assert!(read_tiled(&fz(&ok, &[])).is_err()); // no rows
        let mut b = fz(&ok, &[row(be16(&[1, 2]))]);
        b.truncate(2880 * 2 + 4);
        assert!(read_tiled(&b).is_err());
        for (k, v) in [("ZCMPTYPE", "'HCOMPRESS_1'"), ("ZBITPIX", "64"), ("ZNAXIS", "1"), ("ZNAXIS1", "-5"), ("ZTILE1", "0"), ("ZQUANTIZ", "'FOO'")] {
            let c: Vec<_> = ok.iter().filter(|c| c.0 != k).copied().chain([(k, v)]).collect();
            assert!(read_tiled(&fz(&c, &[row(be16(&[1, 2]))])).is_err(), "{k}={v}");
        }
        assert!(read_tiled(&[0u8; 100]).is_err());
        // NAXIS1 shorter than the columns: Err, not an out-of-bounds index
        let b = fz(&ok, &[row(be16(&[1, 2]))]);
        let txt = String::from_utf8_lossy(&b).replacen("NAXIS1  =                    8", "NAXIS1  =                    4", 1).into_bytes();
        assert!(read_tiled(&txt).unwrap_err().contains("NAXIS1"));
        // huge claimed geometry on a tiny Rice tile: Err before allocating
        let huge = [("ZCMPTYPE", "'RICE_1'"), ("ZBITPIX", "16"), ("ZNAXIS", "3"), ("ZNAXIS1", "1048576"), ("ZNAXIS2", "1048576"), ("ZNAXIS3", "1048576"),
            ("ZTILE1", "1048576"), ("ZTILE2", "1048576"), ("ZTILE3", "1048576")];
        assert!(read_tiled(&fz(&huge, &[row(vec![0, 5, 0])])).is_err());
        let bs: Vec<_> = ok.iter().filter(|c| c.0 != "ZCMPTYPE").copied().chain([("ZCMPTYPE", "'RICE_1'"), ("ZNAME1", "'BLOCKSIZE'"), ("ZVAL1", "64")]).collect();
        assert!(read_tiled(&fz(&bs, &[row(vec![0, 5, 0])])).unwrap_err().contains("BLOCKSIZE"));
        assert!(read_tiled(&[b' '; 2880 * 3]).is_err());
    }
}
