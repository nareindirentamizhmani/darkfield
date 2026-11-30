//! Endian-aware TIFF 6.0 IFD reader. DNG and NEF may be big-endian and RAF embeds a TIFF container, while
//! `cr2.rs` keeps its own little-endian walker untouched (P05 §4.5 design choice: thin wrapper, no rewrite of P00).
use super::R;

pub(crate) const TRUNC: &str = "truncated or corrupt raw file";

/// (tag, type, count, position of the 4-byte value/offset field)
pub(crate) type Ifd = Vec<(u16, u16, usize, usize)>;

pub(crate) struct Tiff<'a> {
    pub b: &'a [u8],
    pub be: bool,
}

impl<'a> Tiff<'a> {
    pub fn new(b: &'a [u8]) -> R<Self> {
        match b.get(..4) {
            Some(b"II*\0") => Ok(Self { b, be: false }),
            Some(b"MM\0*") => Ok(Self { b, be: true }),
            _ => Err("not a TIFF-based raw file".into()),
        }
    }
    fn rd<const N: usize>(&self, o: usize) -> R<[u8; N]> {
        self.b.get(o..o.checked_add(N).ok_or(TRUNC)?).and_then(|s| s.try_into().ok()).ok_or_else(|| TRUNC.into())
    }
    pub fn u16(&self, o: usize) -> R<usize> {
        let a = self.rd(o)?;
        Ok(if self.be { u16::from_be_bytes(a) } else { u16::from_le_bytes(a) } as usize)
    }
    pub fn u32(&self, o: usize) -> R<usize> {
        let a = self.rd(o)?;
        Ok(if self.be { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) } as usize)
    }
    pub fn ifd(&self, off: usize) -> R<Ifd> {
        let n = self.u16(off)?;
        (0..n).map(|i| { let p = off + 2 + 12 * i; Ok((self.u16(p)? as u16, self.u16(p + 2)? as u16, self.u32(p + 4)?, p + 8)) }).collect()
    }
    /// (type, count, value bytes) of a tag; values of ≤ 4 bytes are inline (TIFF 6.0). None if absent.
    pub fn raw(&self, d: &Ifd, t: u16) -> R<Option<(u16, usize, &'a [u8])>> {
        let Some(&(_, ty, n, at)) = d.iter().find(|e| e.0 == t) else { return Ok(None) };
        let sz = match ty { 1 | 2 | 6 | 7 => 1, 3 | 8 => 2, 4 | 9 | 11 | 13 => 4, 5 | 10 | 12 => 8, _ => return Err(format!("bad TIFF type {ty} in tag {t:#x}")) };
        let len = n.checked_mul(sz).ok_or(TRUNC)?;
        let off = if len <= 4 { at } else { self.u32(at)? };
        let s = self.b.get(off..off.checked_add(len).ok_or(TRUNC)?).ok_or(TRUNC)?;
        Ok(Some((ty, n, s)))
    }
    /// Numeric values of any integer/rational/float type (RATIONALs as quotients).
    pub fn vals(&self, d: &Ifd, t: u16) -> R<Option<Vec<f64>>> {
        let Some((ty, n, s)) = self.raw(d, t)? else { return Ok(None) };
        let v = Tiff { b: s, be: self.be };
        let q = |a: f64, b: f64| if b == 0.0 { f64::NAN } else { a / b };
        (0..n).map(|i| Ok(match ty {
            1 | 2 | 7 => s[i] as f64,
            6 => s[i] as i8 as f64,
            3 => v.u16(2 * i)? as f64,
            8 => v.u16(2 * i)? as u16 as i16 as f64,
            4 | 13 => v.u32(4 * i)? as f64,
            9 => v.u32(4 * i)? as u32 as i32 as f64,
            5 => q(v.u32(8 * i)? as f64, v.u32(8 * i + 4)? as f64),
            10 => q(v.u32(8 * i)? as u32 as i32 as f64, v.u32(8 * i + 4)? as u32 as i32 as f64),
            11 => f32::from_bits(v.u32(4 * i)? as u32) as f64,
            _ => { let (h, l) = (v.u32(8 * i)? as u64, v.u32(8 * i + 4)? as u64); f64::from_bits(if self.be { h << 32 | l } else { l << 32 | h }) }
        })).collect::<R<Vec<f64>>>().map(Some)
    }
    /// First value as a non-negative integer.
    pub fn num(&self, d: &Ifd, t: u16) -> R<Option<usize>> {
        Ok(self.vals(d, t)?.and_then(|v| v.first().copied()).filter(|x| x.is_finite() && *x >= 0.0).map(|x| x as usize))
    }
    pub fn need(&self, d: &Ifd, t: u16, what: &str) -> R<usize> { self.num(d, t)?.ok_or_else(|| format!("{what} missing")) }
    pub fn ascii(&self, d: &Ifd, t: u16) -> R<Option<String>> { Ok(self.raw(d, t)?.map(|(_, _, s)| crate::cr2::ascii(s))) }
}

/// Synthetic TIFF writer for the unit tests (either byte order).
#[cfg(test)]
pub(crate) mod build {
    /// (tag, type, count, value bytes in the file's byte order)
    pub type E = (u16, u16, u32, Vec<u8>);
    pub struct W { pub b: Vec<u8>, pub be: bool }
    impl W {
        pub fn new(be: bool) -> Self { W { b: if be { b"MM\0*\0\0\0\0".to_vec() } else { b"II*\0\0\0\0\0".to_vec() }, be } }
        pub fn sh(&self, v: &[u16]) -> Vec<u8> { v.iter().flat_map(|x| if self.be { x.to_be_bytes() } else { x.to_le_bytes() }).collect() }
        pub fn lg(&self, v: &[u32]) -> Vec<u8> { v.iter().flat_map(|x| if self.be { x.to_be_bytes() } else { x.to_le_bytes() }).collect() }
        pub fn e_sh(&self, t: u16, v: &[u16]) -> E { (t, 3, v.len() as u32, self.sh(v)) }
        pub fn e_lg(&self, t: u16, v: &[u32]) -> E { (t, 4, v.len() as u32, self.lg(v)) }
        pub fn e_rat(&self, t: u16, n: u32, d: u32) -> E { (t, 5, 1, self.lg(&[n, d])) }
        pub fn e_str(&self, t: u16, s: &str) -> E { let mut v = s.as_bytes().to_vec(); v.push(0); (t, 2, v.len() as u32, v) }
        /// Append raw bytes, return their offset.
        pub fn data(&mut self, d: &[u8]) -> u32 { let at = self.b.len(); self.b.extend(d); at as u32 }
        /// Append an IFD (out-of-line values right after it), return its offset.
        pub fn ifd(&mut self, es: &[E]) -> u32 {
            let at = self.b.len();
            let mut ext = at + 2 + 12 * es.len() + 4;
            let mut tail: Vec<u8> = vec![];
            let n = es.len() as u16;
            self.b.extend(if self.be { n.to_be_bytes() } else { n.to_le_bytes() });
            for (t, ty, n, d) in es {
                let (t, ty, n) = if self.be { (t.to_be_bytes(), ty.to_be_bytes(), n.to_be_bytes()) } else { (t.to_le_bytes(), ty.to_le_bytes(), n.to_le_bytes()) };
                self.b.extend(t); self.b.extend(ty); self.b.extend(n);
                if d.len() <= 4 { let mut v = d.clone(); v.resize(4, 0); self.b.extend(v); } else { let o = self.lg(&[ext as u32]); self.b.extend(o); ext += d.len(); tail.extend(d); }
            }
            self.b.extend([0; 4]);
            self.b.extend(tail);
            at as u32
        }
        pub fn set_first(&mut self, off: u32) { let o = self.lg(&[off]); self.b[4..8].copy_from_slice(&o); }
    }
}
