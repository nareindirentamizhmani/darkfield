//! Histogram transform, auto stretch, curves.
use crate::{median_sigma, Cfa, Image};
use rayon::prelude::*;

/// Midtones transfer function: mtf(m,0)=0, mtf(m,m)=0.5, mtf(m,1)=1.
pub fn mtf(m: f32, x: f32) -> f32 {
    if x <= 0.0 { return 0.0; }
    if x >= 1.0 { return 1.0; }
    (m - 1.0) * x / ((2.0 * m - 1.0) * x - m)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch { pub shadows: f32, pub midtones: f32, pub highlights: f32 }

impl Default for Stretch {
    fn default() -> Self { Self { shadows: 0.0, midtones: 0.5, highlights: 1.0 } }
}

impl Stretch {
    pub fn apply(&self, x: f32) -> f32 {
        let r = (self.highlights - self.shadows).max(1e-6);
        mtf(self.midtones, ((x - self.shadows) / r).clamp(0.0, 1.0))
    }
}

/// Per-channel auto-stretch parameters (median/MAD based).
pub fn auto_stretch(img: &Image) -> Vec<Stretch> { auto_stretch_to(img, 0.25) }

/// The screen auto-stretch rule with a chosen target background (0.25 = STF doc default). The GUI's beginner
/// "Apply auto stretch" uses this so the applied result matches the preview.
pub fn auto_stretch_to(img: &Image, target: f32) -> Vec<Stretch> {
    (0..img.channels).map(|c| {
        let (med, sig) = median_sigma(img.plane(c));
        let c0 = (med - 1.25 * sig).clamp(0.0, 1.0); // STF doc default: -1.25σ
        // midtones from the *normalized* median so apply(med) == target
        Stretch { shadows: c0, midtones: mtf(target.clamp(1e-3, 0.999), (med - c0) / (1.0 - c0).max(1e-6)), highlights: 1.0 }
    }).collect()
}

/// Colour-safe auto stretch (design choice): each channel gets its own shadows clip from its own background
/// (median − 1.25σ, as the STF rule), so a background colour offset can never turn the sky a colour; one shared
/// midtones value (solved on the mean of the per-channel normalised medians) keeps the colour balance of stars and
/// nebula. A single shared black point instead clipped the user's lower red background to 0 and turned the sky cyan.
pub fn auto_stretch_linked(img: &Image, target: f32) -> Vec<Stretch> {
    let per: Vec<(f32, f32)> = (0..img.channels).map(|c| {
        let (med, sig) = median_sigma(img.plane(c));
        let c0 = (med - 1.25 * sig).clamp(0.0, 1.0);
        (c0, (med - c0) / (1.0 - c0).max(1e-6))
    }).collect();
    let xm = per.iter().map(|p| p.1).sum::<f32>() / per.len().max(1) as f32;
    let m = mtf(target.clamp(1e-3, 0.999), xm);
    per.iter().map(|&(c0, _)| Stretch { shadows: c0, midtones: m, highlights: 1.0 }).collect()
}

/// One stretch per channel (last entry reused if fewer given).
pub fn histogram_transform(img: &mut Image, s: &[Stretch]) {
    let n = img.width * img.height;
    img.data.par_chunks_mut(n).enumerate().for_each(|(c, p)| {
        let st = s[c.min(s.len() - 1)];
        p.iter_mut().for_each(|v| *v = st.apply(*v));
    });
}

/// Monotone cubic (Fritsch–Carlson) curve; (0,0) and (1,1) always included.
pub struct Curve { xs: Vec<f32>, ys: Vec<f32>, ms: Vec<f32> }

impl Curve {
    pub fn new(points: &[(f32, f32)]) -> Self {
        let mut p: Vec<(f32, f32)> = points.iter().filter(|p| p.0 > 0.0 && p.0 < 1.0).copied().collect();
        p.push((0.0, 0.0));
        p.push((1.0, 1.0));
        p.sort_by(|a, b| a.0.total_cmp(&b.0));
        p.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);
        let (xs, ys): (Vec<f32>, Vec<f32>) = p.into_iter().unzip();
        let n = xs.len();
        let d: Vec<f32> = (0..n - 1).map(|i| (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i])).collect();
        let mut ms = vec![0.0; n];
        ms[0] = d[0];
        ms[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            ms[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 };
        }
        for i in 0..n - 1 {
            if d[i] == 0.0 { ms[i] = 0.0; ms[i + 1] = 0.0; continue; }
            let (a, b) = (ms[i] / d[i], ms[i + 1] / d[i]);
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                ms[i] = t * a * d[i];
                ms[i + 1] = t * b * d[i];
            }
        }
        Self { xs, ys, ms }
    }

    pub fn eval(&self, x: f32) -> f32 {
        if !x.is_finite() { return x; }
        let x = x.clamp(0.0, 1.0);
        let i = self.xs.partition_point(|&v| v <= x).clamp(1, self.xs.len() - 1) - 1;
        let h = self.xs[i + 1] - self.xs[i];
        let t = (x - self.xs[i]) / h;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[i] + (t3 - 2.0 * t2 + t) * h * self.ms[i]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[i + 1] + (t3 - t2) * h * self.ms[i + 1];
        y.clamp(0.0, 1.0)
    }
}

pub fn apply_curve(img: &mut Image, curve: &Curve) {
    img.data.par_iter_mut().for_each(|v| *v = curve.eval(*v));
}

/// Bilinear demosaic of a 2×2 R/G/B Bayer mosaic into RGB. Each missing colour is the
/// mean of the finite same-colour pixels in the 3×3 neighbourhood (standard bilinear for Bayer).
// ponytail: bilinear gives colour fringing on sharp edges; upgrade to VNG/AHD if users need it
pub fn debayer(img: &Image, cfa: &Cfa) -> Result<Image, String> {
    if img.channels != 1 {
        return Err("debayer needs a single-channel mosaic".into());
    }
    if cfa.width != 2 || cfa.height != 2 || !cfa.pattern.bytes().all(|c| b"RGB".contains(&c))
        || !(b"RGB".iter().all(|c| cfa.pattern.as_bytes().contains(c))) {
        return Err(format!("only 2x2 RGB Bayer patterns supported, got {:?}", cfa.pattern));
    }
    let (w, h) = (img.width, img.height);
    let src = &img.data;
    let mut out = Image::new(w, h, 3);
    out.pedestal = img.pedestal;
    out.keywords = img.keywords.clone();
    let n = w * h;
    out.data.par_chunks_mut(w).enumerate().for_each(|(row, line)| {
        let (c, y) = (row / h, row % h);
        let want = b"RGB"[c];
        for (x, o) in line.iter_mut().enumerate() {
            if cfa.at(x, y) == want {
                *o = src[y * w + x];
                continue;
            }
            let (mut s, mut k) = (0.0, 0);
            for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let v = src[yy * w + xx];
                    if cfa.at(xx, yy) == want && v.is_finite() { s += v; k += 1; }
                }
            }
            *o = if k > 0 { s / k as f32 } else { f32::NAN };
        }
    });
    debug_assert_eq!(out.data.len(), 3 * n);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debayer_exact_on_linear_ramps_all_patterns() {
        // Ground-truth RGB is a different linear ramp per channel; bilinear must reproduce it in the interior.
        let truth = |c: usize, x: usize, y: usize| 0.1 + 0.01 * (c as f32 + 1.0) * x as f32 + 0.007 * (3.0 - c as f32) * y as f32;
        // Hand-written layouts: [row0col0, row0col1, row1col0, row1col1] -> channel index.
        for (name, layout) in [("RGGB", [0, 1, 1, 2]), ("BGGR", [2, 1, 1, 0]), ("GRBG", [1, 0, 2, 1]), ("GBRG", [1, 2, 0, 1])] {
            let (w, h) = (10, 8);
            let mut m = Image::new(w, h, 1);
            for y in 0..h { for x in 0..w { m.data[y * w + x] = truth(layout[(y % 2) * 2 + x % 2], x, y); } }
            let rgb = debayer(&m, &Cfa::bayer(name).unwrap()).unwrap();
            for c in 0..3 { for y in 1..h - 1 { for x in 1..w - 1 {
                let got = rgb.data[c * w * h + y * w + x];
                assert!((got - truth(c, x, y)).abs() < 1e-5, "{name} c{c} ({x},{y}): {got} vs {}", truth(c, x, y));
            }}}
            assert!(rgb.cfa.is_none());
        }
    }

    #[test]
    fn debayer_rejects_non_bayer() {
        let m = Image::new(4, 4, 1);
        assert!(debayer(&m, &Cfa::bayer("RRGG").unwrap()).is_err());
        assert!(debayer(&m, &Cfa::parse("RGBGRBGBR", 3, 3).unwrap()).is_err());
    }

    #[test]
    fn mtf_fixed_points() {
        for m in [0.1, 0.25, 0.5, 0.9] {
            assert_eq!(mtf(m, 0.0), 0.0);
            assert!((mtf(m, m) - 0.5).abs() < 1e-6);
            assert_eq!(mtf(m, 1.0), 1.0);
        }
    }

    #[test]
    fn auto_stretch_maps_median_to_quarter() {
        let mut img = Image::new(100, 100, 1);
        for (i, v) in img.data.iter_mut().enumerate() { *v = 0.1 + 0.01 * ((i % 7) as f32 / 7.0); }
        let s = auto_stretch(&img)[0];
        let med = crate::median(&img.data);
        assert!((s.apply(med) - 0.25).abs() < 1e-3, "{}", s.apply(med));
        // the GUI's applied auto stretch: same rule, chosen background, and 0.25 is exactly the preview
        assert!((auto_stretch_to(&img, 0.15)[0].apply(med) - 0.15).abs() < 1e-3);
        assert_eq!(auto_stretch_to(&img, 0.25)[0], s);
    }

    #[test]
    fn linked_stretch_neutral_sky_keeps_star_colour() {
        // sky: red background lower than green/blue (the user's Rosette case); a star 2:1 red:green above background
        let (w, h) = (64, 64);
        let mut img = Image::new(w, h, 3);
        let bg = [0.006f32, 0.0076, 0.0076];
        let mut s = 1u32;
        for c in 0..3 { for v in img.data[c * w * h..(c + 1) * w * h].iter_mut() {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223); *v = bg[c] + 0.0003 * ((s >> 8) as f32 / (1 << 24) as f32 - 0.5);
        }}
        let star = 32 * w + 32;
        let amp = [0.04f32, 0.02, 0.02];
        for c in 0..3 { img.data[c * w * h + star] = bg[c] + amp[c]; }
        let st = auto_stretch_linked(&img, 0.25);
        let mut o = img.clone();
        histogram_transform(&mut o, &st);
        let med: Vec<f32> = (0..3).map(|c| crate::median(o.plane(c))).collect();
        assert!(med.iter().all(|m| (m - med[0]).abs() < 0.03), "sky not neutral: {med:?}");
        assert!(o.data[star] > o.data[w * h + star] && o.data[star] > o.data[2 * w * h + star], "star lost its red: {:?}", [o.data[star], o.data[w * h + star]]);
        assert!(st.iter().all(|x| x.midtones == st[0].midtones));
    }

    #[test]
    fn curve_identity_and_monotone() {
        assert!((Curve::new(&[]).eval(0.3) - 0.3).abs() < 1e-6);
        let c = Curve::new(&[(0.2, 0.5), (0.5, 0.55), (0.8, 0.9)]);
        let mut prev = 0.0;
        for i in 0..=100 {
            let y = c.eval(i as f32 / 100.0);
            assert!(y >= prev - 1e-6);
            prev = y;
        }
        assert!((c.eval(0.2) - 0.5).abs() < 1e-6);
    }
}
