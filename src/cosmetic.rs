//! Cosmetic correction: hot/cold pixels and bad rows/columns. See SPEC.md "Cosmetic correction".
//! Rules are from the public CosmeticCorrection doc, with footprints, boundaries and DEV
//! pinned down by black-box comparison against PixInsight 1.9.6 (research/oracle/cosmetic.md).
use crate::{median, Image};

#[derive(Clone, Debug, PartialEq)]
pub struct Defect { pub row: bool, pub pos: usize, pub range: Option<(usize, usize)> }

#[derive(Clone, Debug)]
pub struct Params {
    pub amount: f32,
    /// Neighbours step 2 px, so a Bayer mosaic samples the same colour.
    pub cfa: bool,
    pub dark_hot: Option<f32>,
    pub dark_cold: Option<f32>,
    pub auto_hot: Option<f32>,
    pub auto_cold: Option<f32>,
    pub defects: Vec<Defect>,
}

impl Default for Params {
    fn default() -> Self { Self { amount: 1.0, cfa: false, dark_hot: None, dark_cold: None, auto_hot: None, auto_cold: None, defects: vec![] } }
}

impl Params {
    pub fn is_noop(&self) -> bool {
        self.dark_hot.is_none() && self.dark_cold.is_none() && self.auto_hot.is_none() && self.auto_cold.is_none() && self.defects.is_empty()
    }
}

const DIAG: [(i32, i32); 4] = [(-1, -1), (1, -1), (-1, 1), (1, 1)];

fn off16() -> impl Iterator<Item = (i32, i32)> { (-2..=2).flat_map(|j| (-2..=2).map(move |i| (i, j))).filter(|&(i, j)| i != 0 && j != 0) }
fn n8() -> impl Iterator<Item = (i32, i32)> { (-1..=1).flat_map(|j| (-1..=1).map(move |i| (i, j))).filter(|&(i, j)| i != 0 || j != 0) }
fn ring() -> impl Iterator<Item = (i32, i32)> { (-3i32..=3).flat_map(|j| (-3i32..=3).map(move |i| (i, j))).filter(|&(i, j)| i.abs().max(j.abs()) >= 2) }

/// Symmetric mirror that repeats the edge pixel: -1 -> 0, n -> n-1.
fn mirror(v: i32, n: usize) -> usize {
    let n = n as i32;
    let m = v.rem_euclid(2 * n);
    (if m < n { m } else { 2 * n - 1 - m }) as usize
}

/// Out-of-bounds neighbours dropped (dark and defect-list modes).
fn clipped(p: &[f32], w: usize, h: usize, x: usize, y: usize, s: i32, offs: impl Iterator<Item = (i32, i32)>) -> Vec<f32> {
    offs.filter_map(|(i, j)| {
        let (xx, yy) = (x as i32 + i * s, y as i32 + j * s);
        (xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h).then(|| p[yy as usize * w + xx as usize])
    }).collect()
}

fn mirrored(p: &[f32], w: usize, h: usize, x: usize, y: usize, s: i32, offs: impl Iterator<Item = (i32, i32)>) -> Vec<f32> {
    offs.map(|(i, j)| p[mirror(y as i32 + j * s, h) * w + mirror(x as i32 + i * s, w)]).collect()
}

fn mean(v: &[f32]) -> f32 { v.iter().map(|&x| x as f64).sum::<f64>() as f32 / v.len() as f32 }

/// Even-length median averages the middle pair (unlike crate::median, which takes the upper one).
fn med(v: &mut [f32]) -> f32 {
    let n = v.len();
    v.sort_unstable_by(f32::total_cmp);
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) * 0.5 }
}

/// Global dispersion DEV: mean |x - median| over pixels inside 90% of the span from median to min (below) and to max (above).
/// Observed from the oracle (exact on 13 images: Gaussian, uniform, outlier-heavy); the doc only names it a "trimmed average deviation".
pub fn dev(p: &[f32]) -> f32 {
    let m = median(p);
    let (lo, hi) = p.iter().fold((f32::MAX, f32::MIN), |a, &v| (a.0.min(v), a.1.max(v)));
    let (a, b) = (m - 0.9 * (m - lo), m + 0.9 * (hi - m));
    let (s, n) = p.iter().filter(|&&v| v >= a && v <= b).fold((0f64, 0usize), |acc, &v| (acc.0 + (v - m).abs() as f64, acc.1 + 1));
    if n == 0 { 0.0 } else { (s / n as f64) as f32 }
}

/// Corrects every channel plane. Returns (corrected image, number of pixels changed).
/// `dark` is the reference master dark for the dark-based mode (same geometry, need not match exposure).
pub fn correct(img: &Image, dark: Option<&Image>, p: &Params) -> Result<(Image, usize), String> {
    let (w, h) = (img.width, img.height);
    if let Some(d) = dark {
        if (d.width, d.height) != (w, h) { return Err("master dark geometry differs from target".into()); }
    }
    if (p.dark_hot.is_some() || p.dark_cold.is_some()) && dark.is_none() { return Err("dark thresholds set but no master dark".into()); }
    for d in &p.defects {
        let (lim, other) = if d.row { (h, w) } else { (w, h) };
        if d.pos >= lim || d.range.is_some_and(|(a, b)| a > b || b >= other) { return Err(format!("defect outside the image: {d:?}")); }
    }
    let s = if p.cfa { 2 } else { 1 };
    let am = p.amount.clamp(0.0, 1.0);
    let mut out = img.clone();
    let mut changed = 0;
    for c in 0..img.channels {
        let a = img.plane(c);
        let mut fix: Vec<Option<f32>> = vec![None; w * h];
        let mut o = a.to_vec();
        // 1. Master dark: hot -> mean of the 4 diagonals, cold -> median of the 16 off-axis 5x5 pixels.
        //    Raster order, in place on blended values: later pixels see earlier fixes (oracle).
        if let Some(d) = dark {
            let dp = d.plane(c.min(d.channels - 1));
            for i in 0..w * h {
                let (x, y) = (i % w, i / w);
                let v = if p.dark_hot.is_some_and(|t| dp[i] >= t) {
                    mean(&clipped(&o, w, h, x, y, s, DIAG.into_iter()))
                } else if p.dark_cold.is_some_and(|t| dp[i] <= t) {
                    med(&mut clipped(&o, w, h, x, y, s, off16()))
                } else { continue };
                fix[i] = Some(v);
                o[i] = v * am + a[i] * (1.0 - am);
                changed += 1;
            }
        }
        // 2. Auto detect on the original pixels, not the dark-fixed ones (oracle), skipping pixels already fixed.
        //    Doc §1.1.2: M, A from the 8 neighbours, B from the 7x7 ring outside 3x3.
        if p.auto_hot.is_some() || p.auto_cold.is_some() {
            use rayon::prelude::*;
            let dv = dev(a);
            let found: Vec<(usize, f32)> = (0..w * h).into_par_iter().filter(|&i| fix[i].is_none()).filter_map(|i| {
                let (x, y, t) = (i % w, i / w, a[i]);
                let mut nb = mirrored(a, w, h, x, y, s, n8());
                let avg = mean(&nb);
                let m = med(&mut nb);
                let b = med(&mut mirrored(a, w, h, x, y, s, ring()));
                if let Some(k) = p.auto_hot && t > m + dv * k && avg < b + dv / 2.0 && t > b + dv { return Some((i, avg)); }
                if let Some(k) = p.auto_cold && t < m - dv * k && t < b - dv * k { return Some((i, b)); }
                None
            }).collect();
            for (i, v) in found { fix[i] = Some(v); o[i] = v * am + a[i] * (1.0 - am); changed += 1; }
        }
        // 3. Defect list: list order, in place (later pixels see earlier fixes), median of the 16 off-axis 5x5 pixels.
        for d in &p.defects {
            let (lo, hi) = d.range.unwrap_or((0, if d.row { w - 1 } else { h - 1 }));
            for k in lo..=hi {
                let (x, y) = if d.row { (k, d.pos) } else { (d.pos, k) };
                let i = y * w + x;
                let v = med(&mut clipped(&o, w, h, x, y, s, off16()));
                if fix[i].is_none() { changed += 1; fix[i] = Some(v); }
                o[i] = v * am + o[i] * (1.0 - am); // blends with the current value: a pixel fixed earlier gets Amount applied again (oracle)
            }
        }
        out.data[c * w * h..(c + 1) * w * h].copy_from_slice(&o);
    }
    Ok((out, changed))
}

/// Parse a defect list: one per line, `Col|Row <pos> [<from> <to>]`, '#' starts a comment.
pub fn parse_defects(text: &str) -> Result<Vec<Defect>, String> {
    text.lines().map(|l| l.split('#').next().unwrap_or("").trim()).filter(|l| !l.is_empty()).map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let n = |s: &str| s.parse::<usize>().map_err(|_| format!("bad number in defect line {l:?}"));
        let row = match f[0].to_ascii_lowercase().as_str() { "row" => true, "col" => false, _ => return Err(format!("defect line must start with Col or Row: {l:?}")) };
        match f.len() {
            2 => Ok(Defect { row, pos: n(f[1])?, range: None }),
            4 => Ok(Defect { row, pos: n(f[1])?, range: Some((n(f[2])?, n(f[3])?)) }),
            _ => Err(format!("defect line needs 2 or 4 fields: {l:?}")),
        }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(w: usize, h: usize, seed: u32) -> Image {
        let mut s = seed;
        let mut img = Image::new(w, h, 1);
        for v in img.data.iter_mut() { s = s.wrapping_mul(1664525).wrapping_add(1013904223); *v = 0.2 + 0.02 * ((s >> 8) as f32 / (1 << 24) as f32); }
        img
    }

    #[test]
    fn auto_hot_uses_mean_of_8_and_amount_blends() {
        let mut img = field(32, 32, 1);
        img.data[16 * 32 + 16] = 0.9;
        let nb = mean(&mirrored(&img.data, 32, 32, 16, 16, 1, n8()));
        let (o, n) = correct(&img, None, &Params { auto_hot: Some(3.0), ..Default::default() }).unwrap();
        assert!((o.data[16 * 32 + 16] - nb).abs() < 1e-7 && n >= 1);
        let (o, _) = correct(&img, None, &Params { auto_hot: Some(3.0), amount: 0.5, ..Default::default() }).unwrap();
        assert!((o.data[16 * 32 + 16] - (0.5 * nb + 0.45)).abs() < 1e-6);
    }

    #[test]
    fn auto_cold_uses_ring_median() {
        let mut img = field(32, 32, 2);
        img.data[10 * 32 + 10] = 0.0;
        let want = med(&mut mirrored(&img.data, 32, 32, 10, 10, 1, ring()));
        let (o, _) = correct(&img, None, &Params { auto_cold: Some(3.0), ..Default::default() }).unwrap();
        assert_eq!(o.data[10 * 32 + 10], want);
    }

    #[test]
    fn dark_modes_drop_out_of_bounds() {
        let img = field(20, 20, 3);
        let mut dark = Image::new(20, 20, 1);
        dark.data.iter_mut().for_each(|v| *v = 0.01);
        dark.data[5] = 0.5; // hot at (5,0): only the 2 lower diagonals exist
        dark.data[10 * 20 + 10] = 0.0;
        let (o, n) = correct(&img, Some(&dark), &Params { dark_hot: Some(0.2), dark_cold: Some(0.001), ..Default::default() }).unwrap();
        assert_eq!(n, 2);
        assert!((o.data[5] - (img.data[20 + 4] + img.data[20 + 6]) / 2.0).abs() < 1e-7);
        assert_eq!(o.data[210], med(&mut clipped(&img.data, 20, 20, 10, 10, 1, off16())));
        assert!(correct(&img, None, &Params { dark_hot: Some(0.2), ..Default::default() }).is_err());
    }

    #[test]
    fn defects_sequential_and_cfa_stride() {
        let mut img = field(24, 24, 4);
        for y in 0..24 { img.data[y * 24 + 7] = 0.9; }
        let p = Params { defects: parse_defects("Col 7\nRow 0 3 20 # partial").unwrap(), ..Default::default() };
        let (o, _) = correct(&img, None, &p).unwrap();
        assert!((0..24).all(|y| o.data[y * 24 + 7] < 0.25));
        // (8,0) lies on the row defect; its footprint includes (7,1), already fixed by the column pass.
        let mut seq = o.data.clone();
        seq[8] = img.data[8];
        assert_eq!(o.data[8], med(&mut clipped(&seq, 24, 24, 8, 0, 1, off16())));
        let (c, _) = correct(&img, None, &Params { cfa: true, ..p }).unwrap();
        assert_eq!(c.data[12 * 24 + 7], med(&mut clipped(&img.data, 24, 24, 7, 12, 2, off16())));
        assert!(parse_defects("Bad 3").is_err() && parse_defects("Col 1 2").is_err());
        assert!(correct(&img, None, &Params { defects: vec![Defect { row: false, pos: 30, range: None }], ..Default::default() }).is_err());
    }

    #[test]
    fn dev_and_mirror() {
        assert_eq!((mirror(-1, 5), mirror(-2, 5), mirror(5, 5), mirror(6, 5), mirror(2, 5)), (0, 1, 4, 3, 2));
        let v: Vec<f32> = (0..101).map(|i| i as f32).collect(); // median 50, keeps 5..=95
        assert!((dev(&v) - (2.0 * (1..=45).sum::<i32>() as f32) / 91.0).abs() < 1e-4);
    }
}
