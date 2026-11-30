//! Masks (range, star), mask-weighted edits and star reduction. See SPEC.md "Masks" and "Star reduction".
use crate::{median_sigma, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

/// Separable Gaussian blur as normalised convolution: NaN pixels and pixels outside the image carry no
/// weight, so edges neither darken nor smear no-data into neighbours. All-NaN neighbourhoods stay NaN.
/// ponytail: direct convolution, O(σ) per pixel; switch to a recursive/box approximation if large σ gets slow
pub fn gaussian_blur(p: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    if sigma <= 0.0 { return p.to_vec(); }
    let r = (3.0 * sigma).ceil() as isize;
    let k: Vec<f32> = (-r..=r).map(|d| (-(d * d) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    // pass 1 (rows): numerator and weight planes
    let mut num = vec![0.0f32; w * h];
    let mut den = vec![0.0f32; w * h];
    num.par_chunks_mut(w).zip(den.par_chunks_mut(w)).enumerate().for_each(|(y, (nr, dr))| {
        let row = &p[y * w..(y + 1) * w];
        for x in 0..w {
            let (mut s, mut ws) = (0.0, 0.0);
            for (j, kv) in k.iter().enumerate() {
                let xx = x as isize + j as isize - r;
                if xx < 0 || xx >= w as isize { continue; }
                let v = row[xx as usize];
                if v.is_finite() { s += kv * v; ws += kv; }
            }
            nr[x] = s;
            dr[x] = ws;
        }
    });
    // pass 2 (columns)
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, or)| {
        for x in 0..w {
            let (mut s, mut ws) = (0.0, 0.0);
            for (j, kv) in k.iter().enumerate() {
                let yy = y as isize + j as isize - r;
                if yy < 0 || yy >= h as isize { continue; }
                let i = yy as usize * w + x;
                s += kv * num[i];
                ws += kv * den[i];
            }
            or[x] = if ws > 0.0 { s / ws } else { f32::NAN };
        }
    });
    out
}

/// Separable square max (`max = true`) or min filter of half-width `r`. NaN is ignored.
pub(crate) fn rank_filter(p: &[f32], w: usize, h: usize, r: usize, max: bool) -> Vec<f32> {
    let pick = |a: f32, b: f32| if !b.is_finite() { a } else if !a.is_finite() { b } else if max { a.max(b) } else { a.min(b) };
    let mut tmp = vec![0.0; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, t)| {
        for x in 0..w { t[x] = (x.saturating_sub(r)..(x + r + 1).min(w)).fold(f32::NAN, |a, xx| pick(a, p[y * w + xx])); }
    });
    let mut out = vec![0.0; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        for x in 0..w { o[x] = (y.saturating_sub(r)..(y + r + 1).min(h)).fold(f32::NAN, |a, yy| pick(a, tmp[yy * w + x])); }
    });
    out
}

fn mono(w: usize, h: usize, data: Vec<f32>) -> Image {
    let mut m = Image::new(w, h, 1);
    m.data = data;
    m
}

/// Range mask parameters (official RangeSelection doc lists these controls; the formulas are design choices).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeParams { pub lo: f32, pub hi: f32, pub fuzziness: f32, pub smoothness: f32, pub screening: bool, pub invert: bool }

impl Default for RangeParams {
    fn default() -> Self { Self { lo: 0.2, hi: 1.0, fuzziness: 0.0, smoothness: 0.0, screening: false, invert: false } }
}

/// Mask from a luminance interval: 1 inside [lo, hi], ramping linearly to 0 over `fuzziness` outside it;
/// optional screening (× luminance), Gaussian smoothing (σ = smoothness px), then inversion.
pub fn range_mask(img: &Image, p: &RangeParams) -> R<Image> {
    if !(p.lo <= p.hi) { return Err("lower limit must not exceed upper limit".into()); }
    let lum = img.luminance();
    let m: Vec<f32> = lum.par_iter().map(|&v| {
        if !v.is_finite() { return 0.0; }
        let d = if v < p.lo { p.lo - v } else if v > p.hi { v - p.hi } else { 0.0 };
        let m = if d == 0.0 { 1.0 } else if p.fuzziness > 0.0 { (1.0 - d / p.fuzziness).max(0.0) } else { 0.0 };
        if p.screening { m * v.clamp(0.0, 1.0) } else { m }
    }).collect();
    let mut m = gaussian_blur(&m, img.width, img.height, p.smoothness);
    m.iter_mut().for_each(|v| { let x = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }; *v = if p.invert { 1.0 - x } else { x }; });
    Ok(mono(img.width, img.height, m))
}

/// Star mask parameters (design choice; StarMask has no official doc in research/).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StarParams {
    /// Detection threshold in robust σ of the small-scale residual.
    pub threshold: f32,
    /// Background scale (Gaussian σ, px). Must exceed the largest star radius to keep.
    pub scale: f32,
    /// Ignore smooth bright structure: residual must exceed this fraction of the local brightness above the median.
    pub nebula_reject: f32,
    /// Dilation half-width (px) after detection.
    pub grow: usize,
    /// Feather (Gaussian σ, px) after dilation.
    pub soften: f32,
}

impl Default for StarParams {
    fn default() -> Self { Self { threshold: 5.0, scale: 8.0, nebula_reject: 0.1, grow: 2, soften: 1.5 } }
}

/// Star mask: pixels standing out from a large-scale background model (luminance minus its Gaussian blur),
/// above `threshold`·σ and above `nebula_reject`·(local level), then grown and feathered.
/// Works on clipped cores (no peak finding), and on linear or stretched data.
pub fn star_mask(img: &Image, p: &StarParams) -> Image {
    let (w, h) = (img.width, img.height);
    let lum = img.luminance();
    let fine = gaussian_blur(&lum, w, h, 0.7); // knock down single-pixel noise
    let bg = gaussian_blur(&lum, w, h, p.scale.max(1.0));
    let res: Vec<f32> = fine.iter().zip(&bg).map(|(f, b)| f - b).collect();
    let (rm, rs) = median_sigma(&res);
    let (lm, _) = median_sigma(&lum);
    let bin: Vec<f32> = res.par_iter().zip(bg.par_iter()).map(|(&r, &b)| {
        let ok = r.is_finite() && r - rm > p.threshold * rs.max(1e-7) && r - rm > p.nebula_reject * (b - lm).max(0.0);
        if ok { 1.0 } else { 0.0 }
    }).collect();
    let grown = if p.grow > 0 { rank_filter(&bin, w, h, p.grow, true) } else { bin };
    let mut m = gaussian_blur(&grown, w, h, p.soften);
    m.iter_mut().for_each(|v| *v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
    mono(w, h, m)
}

/// Blend an edit through a mask: out = orig + m·(edited − orig). Where m = 0 the original is returned
/// bit-exactly (including NaN). `invert` uses 1 − m.
pub fn blend(orig: &Image, edited: &Image, mask: &Image, invert: bool) -> R<Image> {
    if (edited.width, edited.height, edited.channels) != (orig.width, orig.height, orig.channels) {
        return Err("edit changed the image shape; mask not applicable".into());
    }
    if (mask.width, mask.height, mask.channels) != (orig.width, orig.height, 1) {
        return Err(format!("mask is {}×{}×{}, image is {}×{}", mask.width, mask.height, mask.channels, orig.width, orig.height));
    }
    let n = orig.width * orig.height;
    let mut out = edited.clone();
    out.data.par_iter_mut().zip(orig.data.par_iter()).enumerate().for_each(|(i, (e, &o))| {
        let m = mask.data[i % n];
        let m = if invert { 1.0 - m } else { m };
        *e = if m <= 0.0 { o } else if m >= 1.0 { *e } else { o + m * (*e - o) };
    });
    Ok(out)
}

/// Morphological star reduction: `iterations` passes of a 3×3 minimum filter, blended through `mask`
/// with weight `amount`. No pixel is pulled below min(original, local background), where the local background
/// is a Gaussian (σ = `scale`) of the channel with masked pixels excluded, so star surroundings don't get dark rings.
pub fn reduce_stars(img: &Image, mask: &Image, iterations: usize, amount: f32, scale: f32) -> R<Image> {
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let mut ero = img.clone();
    for c in 0..img.channels {
        let p = img.plane(c);
        // star-free local background: masked pixels are treated as no-data by the blur
        let holed: Vec<f32> = p.iter().zip(&mask.data).map(|(&v, &m)| if m > 0.01 { f32::NAN } else { v }).collect();
        let bg = gaussian_blur(&holed, w, h, scale.max(1.0));
        let mut e = p.to_vec();
        for _ in 0..iterations { e = rank_filter(&e, w, h, 1, false); }
        for (i, v) in e.iter_mut().enumerate() {
            if !p[i].is_finite() { *v = p[i]; } else if bg[i].is_finite() { *v = v.max(p[i].min(bg[i])); }
        }
        ero.data[c * n..(c + 1) * n].copy_from_slice(&e);
    }
    let mut m = mask.clone();
    m.data.iter_mut().for_each(|v| *v *= amount.clamp(0.0, 1.0));
    blend(img, &ero, &m, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grade::{grade, tests::field};

    #[test]
    fn blur_preserves_flat_and_ignores_nan() {
        let (w, h) = (20, 10);
        let mut p = vec![0.3; w * h];
        p[55] = f32::NAN;
        let b = gaussian_blur(&p, w, h, 2.0);
        assert!(b.iter().all(|v| (v - 0.3).abs() < 1e-5), "flat stays flat at edges and around NaN");
        let b = gaussian_blur(&vec![f32::NAN; 4], 2, 2, 1.0);
        assert!(b.iter().all(|v| v.is_nan()));
    }

    #[test]
    fn range_mask_fuzz_screen_invert() {
        let mut img = Image::new(5, 1, 1);
        img.data = vec![0.0, 0.25, 0.5, 0.75, f32::NAN];
        let p = RangeParams { lo: 0.4, hi: 0.6, fuzziness: 0.3, ..Default::default() };
        let m = range_mask(&img, &p).unwrap().data;
        let want = [0.0, 0.5, 1.0, 0.5, 0.0];
        for (a, b) in m.iter().zip(want) { assert!((a - b).abs() < 1e-5, "{m:?}"); }
        let m = range_mask(&img, &RangeParams { screening: true, invert: true, ..p }).unwrap().data;
        let want = [1.0, 0.875, 0.5, 0.625, 1.0];
        for (a, b) in m.iter().zip(want) { assert!((a - b).abs() < 1e-5, "{m:?}"); }
        assert!(range_mask(&img, &RangeParams { lo: 0.7, hi: 0.2, ..p }).is_err());
    }

    #[test]
    fn blend_exact_outside_mask_and_nan_safe() {
        let mut o = Image::new(3, 1, 2);
        o.data = vec![0.1, f32::NAN, 0.3, 0.4, 0.5, 0.6];
        let mut e = o.clone();
        e.data = vec![0.9; 6];
        let mut m = Image::new(3, 1, 1);
        m.data = vec![0.0, 0.0, 0.5];
        let b = blend(&o, &e, &m, false).unwrap().data;
        assert_eq!(b[0].to_bits(), o.data[0].to_bits());
        assert!(b[1].is_nan(), "NaN under m=0 stays NaN, edit not leaked");
        assert!((b[2] - 0.6).abs() < 1e-6 && (b[5] - 0.75).abs() < 1e-6);
        let b = blend(&o, &e, &m, true).unwrap().data;
        assert_eq!(b[0], 0.9);
        assert!(blend(&o, &Image::new(2, 1, 2), &m, false).is_err());
    }

    /// Star field + a wide clipped star + a bright smooth nebula.
    fn scene() -> (Image, (usize, usize), (usize, usize)) {
        let mut img = field(2.0, 2.0, 0.0, 1.0, 0.001, 7);
        let (w, h) = (img.width, img.height);
        let (sx, sy) = (168.0f32, 128.0f32); // between grid stars
        let (nx, ny) = (48.0f32, 48.0f32);
        for y in 0..h { for x in 0..w {
            let (fx, fy) = (x as f32, y as f32);
            let r = ((fx - sx).powi(2) + (fy - sy).powi(2)).sqrt();
            let star = if r <= 5.0 { 1.0 } else { (-(r - 5.0).powi(2) / 8.0).exp() };
            let neb = 0.3 * (-((fx - nx).powi(2) + (fy - ny).powi(2)) / (2.0 * 40.0 * 40.0)).exp();
            let v = &mut img.data[y * w + x];
            *v = (*v + neb + star).min(1.0);
        }}
        (img, (sx as usize, sy as usize), (nx as usize, ny as usize))
    }

    #[test]
    fn star_mask_covers_clipped_star_not_nebula() {
        let (img, (sx, sy), (nx, ny)) = scene();
        let w = img.width;
        let m = star_mask(&img, &StarParams::default()).data;
        for dy in -5i32..=5 { for dx in -5i32..=5 {
            if dx * dx + dy * dy > 25 { continue; }
            let v = m[(sy as i32 + dy) as usize * w + (sx as i32 + dx) as usize];
            assert!(v > 0.9, "clipped core covered at ({dx},{dy}): {v}");
        }}
        let neb_max = (ny - 6..ny + 7).flat_map(|y| (nx - 6..nx + 7).map(move |x| (x, y))).map(|(x, y)| m[y * w + x]).fold(0.0f32, f32::max);
        assert!(neb_max < 0.05, "nebula core not masked: {neb_max}");
        let stars_hit = (0..36).filter(|k| { let (x, y) = (28 + 40 * (k % 6), 28 + 40 * (k / 6)); m[y * w + x] > 0.5 }).count();
        assert!(stars_hit >= 32, "field stars masked: {stars_hit}/36");
        let frac = m.iter().filter(|v| **v > 0.5).count() as f32 / m.len() as f32;
        assert!(frac < 0.15, "mask is mostly background-free: {frac}");
    }

    #[test]
    fn star_reduction_shrinks_stars_without_rings() {
        let img = field(2.5, 2.5, 0.0, 1.0, 0.001, 9);
        let w = img.width;
        let m = star_mask(&img, &StarParams::default());
        let out = reduce_stars(&img, &m, 2, 1.0, 8.0).unwrap();
        let (g0, g1) = (grade(&img, 30), grade(&out, 30));
        assert!(g1.fwhm < 0.85 * g0.fwhm, "FWHM {} -> {}", g0.fwhm, g1.fwhm);
        for i in 0..img.data.len() {
            if m.data[i] == 0.0 { assert_eq!(out.data[i].to_bits(), img.data[i].to_bits(), "unmasked pixel {i} changed"); }
        }
        // ring check: mean of the 9..14 px annulus around grid stars must not sink
        let ann = |im: &Image| {
            let (mut s, mut c) = (0.0f64, 0);
            for k in 0..36 { let (cx, cy) = (28 + 40 * (k % 6), 28 + 40 * (k / 6));
                for y in cy - 14..=cy + 14 { for x in cx - 14..=cx + 14 {
                    let d2 = (x as i32 - cx as i32).pow(2) + (y as i32 - cy as i32).pow(2);
                    if (81..=196).contains(&d2) { s += im.data[y * w + x] as f64; c += 1; }
                }}
            }
            s / c as f64
        };
        let (a0, a1) = (ann(&img), ann(&out));
        assert!(a1 > a0 - 0.0005, "annulus darkened: {a0} -> {a1}");
    }
}
