//! Adaptive and multiscale stretches: MultiscaleAdaptiveStretch (MAS), AdaptiveStretch, MaskedStretch,
//! LocalFuzzyHistogramHyperbolization (LFHH) and GHS helpers for the GUI. See SPEC.md
//! "Adaptive and multiscale stretches". Parameter names/defaults: PixInsight 1.9.6 process dump (doc);
//! the internal laws of MAS, AdaptiveStretch and MaskedStretch are not documented, so they are labelled
//! design choices here (oracle ladder in research/oracle/stretch.md).
use crate::color::{lab_to_rgb, rgb_to_lab};
use crate::edit::{Ghs, Rect};
use crate::process::mtf;
use crate::progress::Progress;
use crate::{median, median_sigma, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

/// Pixels per parallel work unit; a cancel check runs between units (≪ 100 ms each).
const CHUNK: usize = 1 << 16;

fn check_img(img: &Image) -> R<()> {
    if img.width == 0 || img.height == 0 || img.data.len() != img.width * img.height * img.channels { return Err("empty image".into()); }
    if img.channels != 1 && img.channels != 3 { return Err("needs a mono or RGB image".into()); }
    if !img.data.iter().any(|v| v.is_finite()) { return Err("image has no finite pixels".into()); }
    Ok(())
}

/// Clip a rectangle to the image; `None`, empty or outside → whole image.
fn roi_or_full(roi: Option<Rect>, w: usize, h: usize, min: usize) -> Rect {
    match roi {
        Some(r) if r.x < w && r.y < h => {
            let (rw, rh) = ((r.x + r.w).min(w) - r.x, (r.y + r.h).min(h) - r.y);
            if rw >= min.max(1) && rh >= min.max(1) { Rect { x: r.x, y: r.y, w: rw, h: rh } } else { Rect { x: 0, y: 0, w, h } }
        }
        _ => Rect { x: 0, y: 0, w, h },
    }
}

/// Finite values of `plane` inside `r`, subsampled to ≤ ~2 M values.
/// ponytail: strided subsample for statistics (16 MP → 2 M); exact enough for median/MAD, use all pixels if a test needs it.
fn sample(plane: &[f32], width: usize, r: Rect) -> Vec<f32> {
    let step = ((r.w * r.h) / 2_000_000).max(1);
    (r.y..r.y + r.h).flat_map(|y| (r.x..r.x + r.w).map(move |x| y * width + x)).step_by(step).map(|i| plane[i]).filter(|v| v.is_finite()).collect()
}

/// Robust background of one plane: (median, 1.4826·MAD) over `roi` (whole plane if `None`), the same estimator as
/// `process::auto_stretch` (design choice; MAS doc: "a robust estimate of the standard deviation").
pub fn robust_bg(plane: &[f32], width: usize, roi: Option<Rect>) -> (f32, f32) {
    if width == 0 || plane.is_empty() { return (f32::NAN, f32::NAN); }
    let r = roi_or_full(roi, width, plane.len() / width, 1);
    median_sigma(&sample(plane, width, r))
}

/// Apply `f` to every pixel's channel values (1 or 3) in parallel, with cancel checks.
fn map_pixels(img: &mut Image, progress: &Progress, f: impl Fn(&mut [f32]) + Sync) -> R<()> {
    let n = img.width * img.height;
    if img.channels == 1 {
        return img.data.par_chunks_mut(CHUNK).try_for_each(|c| { progress.check()?; c.iter_mut().for_each(|v| f(std::slice::from_mut(v))); Ok(()) });
    }
    let (r, rest) = img.data.split_at_mut(n);
    let (g, b) = rest.split_at_mut(n);
    r.par_chunks_mut(CHUNK).zip(g.par_chunks_mut(CHUNK)).zip(b.par_chunks_mut(CHUNK)).try_for_each(|((r, g), b)| {
        progress.check()?;
        for i in 0..r.len() {
            let mut p = [r[i], g[i], b[i]];
            f(&mut p);
            (r[i], g[i], b[i]) = (p[0], p[1], p[2]);
        }
        Ok(())
    })
}

// ---------------- MultiscaleAdaptiveStretch ----------------

/// MAS parameters; defaults = PixInsight 1.9.6 dump.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasParams {
    pub target_bg: f32,
    pub aggressiveness: f32,
    /// Dynamic range compression d ∈ [0,1]; 0 = plain MTF (doc).
    pub drc: f32,
    pub contrast_recovery: bool,
    /// Scale separation in pixels, [8, 1024] (doc parameter table and dump: 1024; prose "7 (128 px)" is U1).
    pub scale_px: usize,
    pub recovery_intensity: f32,
    /// (amount, boost, lightness mask); RGB only.
    pub saturation: Option<(f32, f32, bool)>,
    pub bg_roi: Option<Rect>,
}

impl Default for MasParams {
    fn default() -> Self {
        Self { target_bg: 0.15, aggressiveness: 0.7, drc: 0.4, contrast_recovery: true, scale_px: 1024, recovery_intensity: 1.0, saturation: Some((0.75, 0.5, true)), bg_roi: None }
    }
}

/// MAS shadows clip [oracle, PixInsight 1.9.6, ≤ 4.2e-7 on mono incl. m]: c0 = (1 − a)·max(0, med − 10σ) + a·(med − σ), with
/// med the median and σ = 1.4826 × the median of (med − x) over the pixels below the median (a lower-half MAD).
pub fn mas_clip(med: f32, sigma: f32, a: f32) -> f32 {
    ((1.0 - a) * (med - 10.0 * sigma).max(0.0) + a * (med - sigma)).clamp(0.0, 1.0 - 1e-6)
}

/// Median with the even-count convention (mean of the two middle values) [oracle: PixInsight's MAS statistics].
fn median_avg(v: &[f32]) -> f32 {
    let mut s: Vec<f64> = v.iter().filter(|x| x.is_finite()).map(|&x| x as f64).collect();
    if s.is_empty() { return f32::NAN; }
    s.sort_unstable_by(|a, b| a.total_cmp(b));
    let k = s.len();
    (if k % 2 == 1 { s[k / 2] } else { 0.5 * (s[k / 2 - 1] + s[k / 2]) }) as f32
}

/// (median, lower-half σ) of one plane over the ROI (oracle-identified MAS background statistics).
fn mas_stats(plane: &[f32], width: usize, roi: Option<Rect>) -> (f32, f32) {
    let v = sample(plane, width, roi_or_full(roi, width, plane.len() / width, 1));
    let m = median_avg(&v);
    let lo: Vec<f32> = v.iter().filter(|&&x| x < m).map(|&x| m - x).collect();
    let sg = 1.4826 * median_avg(&lo);
    (m, if sg.is_finite() { sg } else { 0.0 })
}

/// The MAS transfer curve on clipped, normalised data x ∈ [0,1] (design choice, U3):
/// S_d(x) = MTF(m,x) for x ≤ x_b; above the background S_d = MTF + w·(chord − MTF), with chord the straight line from
/// (x_b, MTF(x_b)) to (1,1) and w = d·(2 − d). A linear map above the background keeps a star's Gaussian profile
/// (doc: "preserving the Gaussian profile of stars") and its core below 1; d = 0 is exactly the MTF (doc). The MTF is
/// concave there, so the chord lies below it and every blend stays monotone. (A log/arcsinh-type compression was
/// tried first: it flattens cores and *widens* the FWHM.)
#[derive(Clone, Copy, Debug)]
struct MasCurve { m: f32, xb: f32, yb: f32, w: f32 }

impl MasCurve {
    fn new(m: f32, xb: f32, d: f32) -> Self {
        let d = d.clamp(0.0, 1.0);
        Self { m, xb, yb: mtf(m, xb), w: d * (2.0 - d) }
    }
    fn s0(&self, x: f32) -> f32 { mtf(self.m, x) }
    fn eval(&self, x: f32) -> f32 {
        let y = mtf(self.m, x);
        if self.w <= 0.0 || x <= self.xb { return y; }
        let chord = self.yb + (1.0 - self.yb) * (x - self.xb) / (1.0 - self.xb);
        y + self.w * (chord - y)
    }
}

/// Shadows clip c0 per channel and the shared curve. Mono = the oracle law: c0 from [`mas_clip`],
/// m = MTF(target, med − c0). RGB (design choice, U6; PixInsight instead applies one c0 and one m from pooled statistics,
/// which keeps any background colour cast): the clip distance is computed per channel and averaged in normalised
/// units (xm); each channel's clip is then placed so its own median lands at xm, c0 = (b − xm)/(1 − xm), and one
/// midtones value serves all channels → neutral sky at the target, star colour ratios kept above it.
fn mas_setup(img: &Image, p: &MasParams) -> R<(Vec<f32>, MasCurve)> {
    check_img(img)?;
    if !(p.target_bg > 0.0 && p.target_bg <= 0.5) { return Err("target background must be in (0, 0.5]".into()); }
    if !(0.0..=1.0).contains(&p.aggressiveness) || !(0.0..=1.0).contains(&p.drc) || !(0.0..=1.0).contains(&p.recovery_intensity) {
        return Err("aggressiveness, compression and intensity must be in [0, 1]".into());
    }
    if p.contrast_recovery && !(8..=1024).contains(&p.scale_px) { return Err("scale separation must be 8–1024 px".into()); }
    let st: Vec<(f32, f32)> = (0..img.channels).into_par_iter().map(|c| {
        let (b, s) = mas_stats(img.plane(c), img.width, p.bg_roi);
        let c0 = if s > 0.0 { mas_clip(b, s, p.aggressiveness) } else { b };
        (b, (b - c0) / (1.0 - c0))
    }).collect();
    let xm = (st.iter().map(|s| s.1).sum::<f32>() / st.len() as f32).min(0.999);
    if !(xm > 1e-7) { return Err("no dynamic range above the background (constant image?)".into()); }
    let c0: Vec<f32> = st.iter().map(|&(b, _)| ((b - xm) / (1.0 - xm)).clamp(0.0, 1.0 - 1e-6)).collect();
    // [oracle] midtones from the *unnormalised* distance med − c0: m = MTF(target, med − c0) (exact, ≤ 1e-6 on m).
    // The background therefore lands slightly above the target (0.151–0.155 for target 0.15), as in PixInsight.
    let d = (st.iter().zip(&c0).map(|(s, c)| s.0 - c).sum::<f32>() / st.len() as f32).clamp(1e-7, 0.999);
    Ok((c0, MasCurve::new(mtf(p.target_bg, d), xm, p.drc)))
}

/// Large-scale component of a plane: block median on a grid of ~scale/8 px cells, then a 9×9 cell median
/// (≈ scale px), bilinearly upsampled. NaN-aware.
/// ponytail: binned-median approximation of MAS's "variant of MultiscaleMedianTransform"; swap to
/// `denoise::median_transform` after P07a lands (RECONCILE row 40).
fn large_scale(p: &[f32], w: usize, h: usize, scale_px: usize) -> Vec<f32> {
    let b = (scale_px / 8).max(1);
    let (bw, bh) = (w.div_ceil(b), h.div_ceil(b));
    let binned: Vec<f32> = (0..bw * bh).into_par_iter().map(|k| {
        let (bx, by) = (k % bw * b, k / bw * b);
        let v: Vec<f32> = (by..(by + b).min(h)).flat_map(|y| (bx..(bx + b).min(w)).map(move |x| p[y * w + x])).collect();
        median(&v)
    }).collect();
    let r = (scale_px as f32 / (2.0 * b as f32)).round().max(1.0) as usize;
    let binned = &binned;
    let sm: Vec<f32> = (0..bw * bh).into_par_iter().map(|k| {
        let (x, y) = (k % bw, k / bw);
        let v: Vec<f32> = (y.saturating_sub(r)..(y + r + 1).min(bh)).flat_map(|yy| (x.saturating_sub(r)..(x + r + 1).min(bw)).map(move |xx| binned[yy * bw + xx])).collect();
        median(&v)
    }).collect();
    let coord = |v: usize, n: usize| -> (usize, usize, f32) {
        let u = ((v as f32 + 0.5) / b as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        let i0 = u.floor() as usize;
        (i0, (i0 + 1).min(n - 1), u - i0 as f32)
    };
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let (y0, y1, ty) = coord(y, bh);
        for (x, o) in row.iter_mut().enumerate() {
            let (x0, x1, tx) = coord(x, bw);
            let top = sm[y0 * bw + x0] * (1.0 - tx) + sm[y0 * bw + x1] * tx;
            let bot = sm[y1 * bw + x0] * (1.0 - tx) + sm[y1 * bw + x1] * tx;
            *o = top * (1.0 - ty) + bot * ty;
        }
    });
    out
}

/// MultiscaleAdaptiveStretch (design choices labelled; doc: robust shadows clip, MTF to the target background,
/// dynamic range compression keeping star profiles, multiscale contrast recovery, HSV-saturation boost with a
/// lightness mask). Contrast recovery (design choice, U4): the large-scale component L of the clipped linear data
/// gets the uncompressed MTF contrast back: out = S_d(x) + r·(MTF(L) − S_d(L)). Stars (small scale) keep the
/// compressed profile; with d = 0 recovery is a no-op.
pub fn mas(img: &Image, p: &MasParams, progress: &Progress) -> R<Image> {
    let (c0, cv) = mas_setup(img, p)?;
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let mut out = img.clone();
    let norm = |c: usize, v: f32| ((v - c0[c]) / (1.0 - c0[c])).clamp(0.0, 1.0);
    let rec = p.contrast_recovery && p.recovery_intensity > 0.0 && p.drc > 0.0;
    let ls: Vec<Vec<f32>> = if rec {
        (0..img.channels).map(|c| {
            progress.set(c as f32 / (img.channels as f32 + 1.0), "MAS: large-scale component");
            progress.check()?;
            let x: Vec<f32> = img.plane(c).par_iter().map(|&v| if v.is_finite() { norm(c, v) } else { v }).collect();
            Ok(large_scale(&x, w, h, p.scale_px))
        }).collect::<R<_>>()?
    } else { vec![] };
    progress.set(img.channels as f32 / (img.channels as f32 + 1.0), "MAS: stretch");
    out.data.par_chunks_mut(CHUNK).enumerate().try_for_each(|(k, ch)| {
        progress.check()?;
        for (j, v) in ch.iter_mut().enumerate() {
            if !v.is_finite() { continue; }
            let i = k * CHUNK + j;
            let c = i / n;
            let x = norm(c, *v);
            let mut y = cv.eval(x);
            if rec {
                let l = ls[c][i % n];
                if l.is_finite() { y += p.recovery_intensity * (cv.s0(l) - cv.eval(l)); }
            }
            *v = y.clamp(0.0, 1.0);
        }
        Ok::<(), String>(())
    })?;
    if let (Some((amount, boost, lmask)), 3) = (p.saturation, img.channels) {
        progress.set(0.95, "MAS: colour saturation");
        mas_saturation(&mut out, amount, boost, lmask, progress)?;
    }
    Ok(out)
}

/// MAS "Preview large-scale component": the large-scale component, stretched with the plain MTF so it is visible.
pub fn mas_large_scale(img: &Image, p: &MasParams, progress: &Progress) -> R<Image> {
    let (c0, cv) = mas_setup(img, p)?;
    if !(8..=1024).contains(&p.scale_px) { return Err("scale separation must be 8–1024 px".into()); }
    let mut out = img.clone();
    for c in 0..img.channels {
        progress.check()?;
        let x: Vec<f32> = img.plane(c).par_iter().map(|&v| if v.is_finite() { ((v - c0[c]) / (1.0 - c0[c])).clamp(0.0, 1.0) } else { v }).collect();
        let l = large_scale(&x, img.width, img.height, p.scale_px);
        let n = img.width * img.height;
        out.data[c * n..(c + 1) * n].par_iter_mut().zip(l.par_iter()).for_each(|(o, &l)| *o = if l.is_finite() { cv.s0(l) } else { l });
    }
    Ok(out)
}

/// MAS saturation gain on HSV saturation s (design choice, U5): g(s) = s^p·(1−s) normalised to peak 1, p = 1 − boost.
/// boost 0 peaks at s = 0.5 and leaves grey pixels alone; boost 1 puts the most gain on the least saturated (doc).
pub fn mas_saturation_gain(s: f32, boost: f32) -> f32 {
    let s = s.clamp(0.0, 1.0);
    let p = (1.0 - boost.clamp(0.0, 1.0)) as f64;
    if p <= 1e-6 { return 1.0 - s; }
    let peak = (p / (1.0 + p)).powf(p) / (1.0 + p);
    ((s as f64).powf(p) * (1.0 - s as f64) / peak) as f32
}

/// Chroma × (1 + amount·g(s)·mask) in CIE L*a*b* (L* and hue kept). Lightness mask: clamp((L* − 10)/30, 0, 1)
/// protects the dark background from chroma noise (design choice).
fn mas_saturation(img: &mut Image, amount: f32, boost: f32, lmask: bool, progress: &Progress) -> R<()> {
    if !(0.0..=1.0).contains(&amount) || !(0.0..=1.0).contains(&boost) { return Err("saturation amount and boost must be in [0, 1]".into()); }
    map_pixels(img, progress, |px| {
        if !px.iter().all(|v| v.is_finite()) { return; }
        let mx = px.iter().copied().fold(f32::MIN, f32::max);
        let mn = px.iter().copied().fold(f32::MAX, f32::min);
        if mx <= 0.0 { return; }
        let [l, a, b] = rgb_to_lab(px[0], px[1], px[2]);
        let m = if lmask { ((l - 10.0) / 30.0).clamp(0.0, 1.0) } else { 1.0 };
        let k = 1.0 + (amount * mas_saturation_gain((mx - mn) / mx, boost)) as f64 * m;
        px.copy_from_slice(&lab_to_rgb(l, a * k, b * k));
    })
}

// ---------------- AdaptiveStretch ----------------

/// AdaptiveStretch parameters; defaults = dump (protection 0.01 when enabled).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AsParams { pub noise_threshold: f64, pub protection: Option<f64>, pub max_points: usize, pub roi: Option<Rect> }

impl Default for AsParams {
    fn default() -> Self { Self { noise_threshold: 1e-3, protection: None, max_points: 1_000_000, roi: None } }
}

/// AdaptiveStretch (doc: forces from adjacent-pixel differences; no clipping; ROI < 16×16 ignored).
/// Design choice (Petrou & Petrou hypothesis, U7): every horizontal/vertical neighbour pair (v1 < v2) adds +1 over the
/// curve bins (v1, v2] to the positive force P if v2 − v1 > threshold, else to the negative force Q. Slope per bin
/// = max(0, P − Q); with protection p the slope is capped at mean(nonzero slopes)/p (contrast limit). The curve is the
/// normalised cumulative slope (0 → 0, 1 → 1), applied by linear interpolation; RGB uses one curve from luminance.
/// Returns the image and ≤ 64 curve points for display / CurvesTransformation.
pub fn adaptive_stretch(img: &Image, p: &AsParams, progress: &Progress) -> R<(Image, Vec<(f32, f32)>)> {
    check_img(img)?;
    if !(p.noise_threshold > 0.0 && p.noise_threshold < 1.0) { return Err("noise threshold must be in (0, 1)".into()); }
    if let Some(pr) = p.protection { if !(pr > 0.0 && pr <= 1.0) { return Err("contrast protection must be in (0, 1]".into()); } }
    if p.max_points < 16 { return Err("need at least 16 curve points".into()); }
    let nb = p.max_points.min(1 << 20);
    let (w, h) = (img.width, img.height);
    let lum = if img.channels == 1 { img.data.clone() } else { img.luminance() };
    let r = roi_or_full(p.roi, w, h, 16);
    let q = |v: f32| (v.clamp(0.0, 1.0) as f64 * nb as f64).round() as usize;
    let thr = p.noise_threshold as f32;
    let parts = rayon::current_num_threads().clamp(1, 8);
    let rows_per = r.h.div_ceil(parts);
    let (pf, qf) = (0..parts).into_par_iter().map(|k| -> R<(Vec<i64>, Vec<i64>)> {
        let (mut pf, mut qf) = (vec![0i64; nb + 2], vec![0i64; nb + 2]);
        for y in r.y + k * rows_per..(r.y + (k + 1) * rows_per).min(r.y + r.h) {
            if y % 64 == 0 { progress.check()?; }
            for x in r.x..r.x + r.w {
                let a = lum[y * w + x];
                if !a.is_finite() { continue; }
                for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                    if nx >= r.x + r.w || ny >= r.y + r.h { continue; }
                    let b = lum[ny * w + nx];
                    if !b.is_finite() { continue; }
                    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                    let (q1, q2) = (q(lo), q(hi));
                    if q1 == q2 { continue; }
                    let f = if hi - lo > thr { &mut pf } else { &mut qf };
                    f[q1 + 1] += 1;
                    f[q2 + 1] -= 1;
                }
            }
        }
        Ok((pf, qf))
    }).try_reduce(|| (vec![0i64; nb + 2], vec![0i64; nb + 2]), |(mut a, mut b), (c, d)| {
        a.iter_mut().zip(&c).for_each(|(x, y)| *x += y);
        b.iter_mut().zip(&d).for_each(|(x, y)| *x += y);
        Ok((a, b))
    })?;
    let (mut ps, mut qs) = (0i64, 0i64);
    let mut slope: Vec<f64> = (1..=nb).map(|k| { ps += pf[k]; qs += qf[k]; (ps - qs).max(0) as f64 }).collect();
    if let Some(pr) = p.protection {
        let nz: Vec<f64> = slope.iter().copied().filter(|&s| s > 0.0).collect();
        if !nz.is_empty() {
            let cap = nz.iter().sum::<f64>() / nz.len() as f64 / pr;
            slope.iter_mut().for_each(|s| *s = s.min(cap));
        }
    }
    let total: f64 = slope.iter().sum();
    let mut lut = Vec::with_capacity(nb + 1);
    lut.push(0.0f32);
    let mut acc = 0.0;
    for (k, s) in slope.iter().enumerate() {
        acc += s;
        lut.push(if total > 0.0 { (acc / total) as f32 } else { (k + 1) as f32 / nb as f32 });
    }
    let eval = |x: f32| -> f32 {
        if !x.is_finite() { return x; }
        let u = x.clamp(0.0, 1.0) * nb as f32;
        let i = (u as usize).min(nb - 1);
        lut[i] + (lut[i + 1] - lut[i]) * (u - i as f32)
    };
    let mut out = img.clone();
    out.data.par_chunks_mut(CHUNK).try_for_each(|c| { progress.check()?; c.iter_mut().for_each(|v| *v = eval(*v)); Ok::<(), String>(()) })?;
    // ≤ 64 display points, evenly spaced in output (steep stretch curves need their points near black)
    let mut pts = vec![(0.0f32, 0.0f32)];
    let mut k = 0;
    for j in 1..63 {
        let t = j as f32 / 63.0;
        while k < nb && lut[k + 1] < t { k += 1; }
        let x = k as f32 / nb as f32;
        if x > pts.last().unwrap().0 + 1e-6 && x < 1.0 { pts.push((x, lut[k])); }
    }
    pts.push((1.0, 1.0));
    Ok((out, pts))
}

// ---------------- MaskedStretch ----------------

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum MaskType { #[default] Intensity, Value }

/// MaskedStretch parameters; defaults = dump.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MsParams { pub target_bg: f32, pub iterations: usize, pub clip_fraction: f32, pub bg_low: f32, pub bg_high: f32, pub roi: Option<Rect>, pub mask_type: MaskType }

impl Default for MsParams {
    fn default() -> Self { Self { target_bg: 0.125, iterations: 100, clip_fraction: 0.0005, bg_low: 0.0, bg_high: 0.05, roi: None, mask_type: MaskType::Intensity } }
}

/// One masked step on the mask value v (design choice, U8): x ← x·M + MTF(m,x)·(1−M), M = the pixel's own mask.
fn ms_step(m: f32, x: f32, mask: f32) -> f32 { x * mask + mtf(m, x) * (1.0 - mask) }

/// MaskedStretch (tutorial description: successive masked histogram transformations until the background reaches
/// the target; each pass is masked by the current image so bright areas are protected). Design choices (U8–U11):
/// shadows are clipped first at the `clip_fraction` quantile and rescaled; the background b0 is the mean of mask
/// values within (bg_low, bg_high] in the ROI ([oracle]: mean fits better than median); one midtones m for all passes is solved by bisection so that N masked
/// passes take b0 exactly to the target; mask = channel mean (Intensity) or max (Value); all channels share m.
pub fn masked_stretch(img: &Image, p: &MsParams, progress: &Progress) -> R<Image> {
    check_img(img)?;
    if !(p.target_bg > 0.0 && p.target_bg < 1.0) { return Err("target background must be in (0, 1)".into()); }
    if p.iterations == 0 || p.iterations > 10_000 { return Err("iterations must be 1–10000".into()); }
    if !(0.0..0.5).contains(&p.clip_fraction) { return Err("clipping fraction must be in [0, 0.5)".into()); }
    if !(p.bg_low >= 0.0 && p.bg_low < p.bg_high && p.bg_high <= 1.0) { return Err("background range must satisfy 0 ≤ low < high ≤ 1".into()); }
    let (w, h, n, ch) = (img.width, img.height, img.width * img.height, img.channels);
    let mt = p.mask_type;
    let maskv = move |px: &[f32]| -> f32 { match mt { MaskType::Intensity => px.iter().sum::<f32>() / px.len() as f32, MaskType::Value => px.iter().copied().fold(f32::MIN, f32::max) } };
    let mplane: Vec<f32> = if ch == 1 { img.data.clone() } else { (0..n).into_par_iter().map(|i| maskv(&[img.data[i], img.data[n + i], img.data[2 * n + i]])).collect() };
    let c0 = if p.clip_fraction > 0.0 {
        let mut s = sample(&img.data, img.data.len(), Rect { x: 0, y: 0, w: img.data.len(), h: 1 });
        let k = ((p.clip_fraction * s.len() as f32) as usize).min(s.len() - 1);
        *s.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
    } else { 0.0 }.clamp(0.0, 1.0 - 1e-6);
    let r = roi_or_full(p.roi, w, h, 1);
    let bgv: Vec<f32> = sample(&mplane, w, r).into_iter().filter(|&v| v > p.bg_low && v <= p.bg_high).collect();
    if bgv.is_empty() { return Err("no background pixels within the background range".into()); }
    let b0 = ((bgv.iter().sum::<f32>() / bgv.len() as f32 - c0) / (1.0 - c0)).clamp(1e-7, 1.0 - 1e-7);
    let run = |m: f32| (0..p.iterations).fold(b0, |b, _| ms_step(m, b, b));
    // run(m) decreases with m: bisection in log m
    let (mut lo, mut hi) = (1e-12f64.ln(), (1.0f64 - 1e-7).ln());
    for _ in 0..200 { let mid = 0.5 * (lo + hi); if run(mid.exp() as f32) > p.target_bg { lo = mid } else { hi = mid } }
    let m = (0.5 * (lo + hi)).exp() as f32;
    let mut out = img.clone();
    let it = p.iterations;
    map_pixels(&mut out, progress, |px| {
        if !px.iter().all(|v| v.is_finite()) { return; }
        px.iter_mut().for_each(|v| *v = ((*v - c0) / (1.0 - c0)).clamp(0.0, 1.0));
        for _ in 0..it {
            let mk = if px.len() == 1 { px[0] } else { maskv(px) };
            px.iter_mut().for_each(|v| *v = ms_step(m, *v, mk));
        }
    })?;
    Ok(out)
}

// ---------------- LocalFuzzyHistogramHyperbolization ----------------

/// LFHH membership functions (doc eqs. 6–11).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Membership { Linear, Sigmoid { x0: f32, gamma: f32 }, Gauss { sigma: f32 }, NormGauss { sigma: f32 } }

/// LFHH parameters. Defaults are design choices from the doc's typical values and M16 example (U12).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LfhhParams { pub grid: usize, pub cluster: Option<f32>, pub glb: f32, pub lub: f32, pub beta: f32, pub local_beta: bool, pub membership: Membership, pub target_median: Option<f32> }

impl Default for LfhhParams {
    fn default() -> Self { Self { grid: 15, cluster: Some(0.05), glb: 0.3, lub: 0.8, beta: 1.1, local_beta: true, membership: Membership::Linear, target_median: Some(0.23) } }
}

/// Fuzzy histogram hyperbolization of one grey level g (doc eqs. 5–11):
/// g′ = λ·(e^(−μ^β) − 1), λ = 1/(e^−1 − 1); normalised Gaussian: g′ = (e^(−μ^β) − 1 − y0)/(e^−1 − 1 − y0),
/// y0 = e^(−(e^(−1/(2σ²)))^β) − 1. Clamped to [0,1].
pub fn fhh(g: f32, gmin: f32, gmax: f32, beta: f32, mf: Membership) -> f32 {
    let (g, gmin, gmax, beta) = (g as f64, gmin as f64, gmax as f64, beta as f64);
    let span = (gmax - gmin).max(1e-9);
    let t = ((g - gmin) / span).clamp(0.0, 1.0);
    let e1 = (-1.0f64).exp() - 1.0;
    let gauss = |s: f64| (-0.5 * (gmax - g.min(gmax)).powi(2) / (s * s * span * span)).exp();
    let out = match mf {
        Membership::Linear => ((-t.powf(beta)).exp() - 1.0) / e1,
        Membership::Sigmoid { x0, gamma } => {
            let mu = 1.0 / (1.0 + (gamma as f64 * (x0 as f64 - (g - gmin) / span)).exp());
            ((-mu.powf(beta)).exp() - 1.0) / e1
        }
        Membership::Gauss { sigma } => ((-gauss(sigma as f64).powf(beta)).exp() - 1.0) / e1,
        Membership::NormGauss { sigma } => {
            let s = sigma as f64;
            let y0 = (-(-1.0 / (2.0 * s * s)).exp().powf(beta)).exp() - 1.0;
            let mu = if g <= gmin { (-1.0 / (2.0 * s * s)).exp() } else { gauss(s) };
            ((-mu.powf(beta)).exp() - 1.0 - y0) / (e1 - y0)
        }
    };
    out.clamp(0.0, 1.0) as f32
}

/// Local FHH (doc): n×n segments with their own gmin/gmax, bilinear blending of the 4 nearest segment transfers
/// (the doc's "final interpolation"), optional star mask, final HT to a target median. Design choices: gmin =
/// min(glb, p0.1), gmax = max(lub, p99.9) per segment, so glb/lub keep every segment range at least [glb, lub]
/// wide; local β_s = β·(0.5 + mean_s)/(0.5 + mean) clamped to [0.5, 3] (U14); clustering averages a segment's
/// (gmin, gmax, β) with 4-neighbours whose gmin and gmax both differ by < threshold (U15). Mono, or L* of RGB
/// with a*b* kept (doc: greyscale only).
pub fn lfhh(img: &Image, p: &LfhhParams, star_mask: Option<&Image>, progress: &Progress) -> R<Image> {
    check_img(img)?;
    if !(2..=64).contains(&p.grid) { return Err("grid must be 2–64".into()); }
    if !(0.0 <= p.glb && p.glb < p.lub && p.lub <= 1.0) { return Err("need 0 ≤ glb < lub ≤ 1".into()); }
    if !(p.beta > 0.0 && p.beta <= 10.0) { return Err("β must be in (0, 10]".into()); }
    match p.membership {
        Membership::Gauss { sigma } | Membership::NormGauss { sigma } if !(sigma > 0.0) => return Err("σ must be > 0".into()),
        Membership::Sigmoid { gamma, .. } if !gamma.is_finite() => return Err("γ must be finite".into()),
        _ => {}
    }
    if let Some(t) = p.target_median { if !(t > 0.0 && t < 1.0) { return Err("target median must be in (0, 1)".into()); } }
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    if let Some(m) = star_mask { if m.width != w || m.height != h { return Err("star mask size differs from the image".into()); } }
    let lab: Vec<[f64; 3]> = if img.channels == 3 { (0..n).into_par_iter().map(|i| rgb_to_lab(img.data[i], img.data[n + i], img.data[2 * n + i])).collect() } else { vec![] };
    let g: Vec<f32> = if img.channels == 1 { img.data.clone() } else { lab.iter().map(|l| (l[0] / 100.0) as f32).collect() };
    let ng = p.grid.min(w).min(h).max(1);
    let edge = |k: usize, len: usize| k * len / ng;
    // per segment (gmin, gmax, mean)
    let mut seg: Vec<(f32, f32, f32)> = (0..ng * ng).into_par_iter().map(|k| {
        let (sx, sy) = (k % ng, k / ng);
        let mut v: Vec<f32> = (edge(sy, h)..edge(sy + 1, h)).flat_map(|y| (edge(sx, w)..edge(sx + 1, w)).map(move |x| y * w + x)).map(|i| g[i]).filter(|v| v.is_finite()).collect();
        if v.is_empty() { return (p.glb, p.lub, 0.5); }
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        v.sort_unstable_by(|a, b| a.total_cmp(b));
        let q = |f: f32| v[((f * (v.len() - 1) as f32).round() as usize).min(v.len() - 1)];
        (q(0.001).min(p.glb), q(0.999).max(p.lub), mean)
    }).collect();
    let gmean = seg.iter().map(|s| s.2).sum::<f32>() / seg.len() as f32;
    let mut beta: Vec<f32> = seg.iter().map(|s| if p.local_beta { (p.beta * (0.5 + s.2) / (0.5 + gmean)).clamp(0.5, 3.0) } else { p.beta }).collect();
    if let Some(t) = p.cluster {
        let (s0, b0) = (seg.clone(), beta.clone());
        for k in 0..ng * ng {
            let (sx, sy) = ((k % ng) as isize, (k / ng) as isize);
            let (mut a, mut b, mut bb, mut cnt) = (s0[k].0, s0[k].1, b0[k], 1.0);
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (sx + dx, sy + dy);
                if nx < 0 || ny < 0 || nx >= ng as isize || ny >= ng as isize { continue; }
                let j = ny as usize * ng + nx as usize;
                if (s0[j].0 - s0[k].0).abs() < t && (s0[j].1 - s0[k].1).abs() < t { a += s0[j].0; b += s0[j].1; bb += b0[j]; cnt += 1.0; }
            }
            seg[k].0 = a / cnt;
            seg[k].1 = b / cnt;
            beta[k] = bb / cnt;
        }
    }
    let coord = |v: usize, len: usize| -> (usize, usize, f32) {
        let u = ((v as f32 + 0.5) / len as f32 * ng as f32 - 0.5).clamp(0.0, (ng - 1) as f32);
        let i0 = u.floor() as usize;
        (i0, (i0 + 1).min(ng - 1), u - i0 as f32)
    };
    let tf = |k: usize, v: f32| fhh(v, seg[k].0, seg[k].1, beta[k], p.membership);
    let mut out = vec![0.0f32; n];
    out.par_chunks_mut(w).enumerate().try_for_each(|(y, row)| {
        if y % 64 == 0 { progress.check()?; }
        let (y0, y1, ty) = coord(y, h);
        for (x, o) in row.iter_mut().enumerate() {
            let v = g[y * w + x];
            if !v.is_finite() { *o = v; continue; }
            let (x0, x1, tx) = coord(x, w);
            let top = tf(y0 * ng + x0, v) * (1.0 - tx) + tf(y0 * ng + x1, v) * tx;
            let bot = tf(y1 * ng + x0, v) * (1.0 - tx) + tf(y1 * ng + x1, v) * tx;
            let mut e = top * (1.0 - ty) + bot * ty;
            if let Some(m) = star_mask { let mk = m.data[y * w + x]; if mk.is_finite() { e = v + (1.0 - mk.clamp(0.0, 1.0)) * (e - v); } }
            *o = e;
        }
        Ok::<(), String>(())
    })?;
    if let Some(t) = p.target_median {
        let med = median(&out);
        if med.is_finite() && med > 0.0 && med < 1.0 {
            let m = mtf(t, med);
            out.par_iter_mut().for_each(|v| *v = mtf(m, *v));
        }
    }
    let mut res = img.clone();
    if img.channels == 1 { res.data = out; } else {
        let px: Vec<[f32; 3]> = (0..n).into_par_iter().map(|i| if out[i].is_finite() { lab_to_rgb(out[i] as f64 * 100.0, lab[i][1], lab[i][2]) } else { [img.data[i], img.data[n + i], img.data[2 * n + i]] }).collect();
        for (i, q) in px.iter().enumerate() { for c in 0..3 { res.data[c * n + i] = q[c]; } }
    }
    Ok(res)
}

// ---------------- GHS helpers (engine in edit.rs) ----------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GhsPreset { Initial, Gentle, BoostFaint }

/// GHS starting points with SP from the luminance background (design choices, to tune on real data):
/// Initial: ln(D+1) 3, b 6, SP = bg median, HP 0.95; Gentle: 1, b 2, SP = bg; Boost faint: 1.5, b 10, SP = bg + 1σ.
pub fn ghs_preset(pr: GhsPreset, img: &Image) -> Ghs {
    let lum = if img.channels == 1 { img.data.clone() } else { img.luminance() };
    let (b, s) = if img.width == 0 { (f32::NAN, f32::NAN) } else { robust_bg(&lum, img.width, None) };
    let bg = if b.is_finite() { b.clamp(0.0, 1.0) as f64 } else { 0.0 };
    let sg = if s.is_finite() { s.max(0.0) as f64 } else { 0.0 };
    match pr {
        GhsPreset::Initial => Ghs { stretch: 3.0, b: 6.0, sp: bg, lp: 0.0, hp: 0.95f64.max(bg) },
        GhsPreset::Gentle => Ghs { stretch: 1.0, b: 2.0, sp: bg, lp: 0.0, hp: 1.0 },
        GhsPreset::BoostFaint => Ghs { stretch: 1.5, b: 10.0, sp: (bg + sg).min(1.0), lp: 0.0, hp: 1.0 },
    }
}

/// `n` (x, GHS(x)) points on [0,1] for plotting.
pub fn ghs_curve_points(g: &Ghs, n: usize) -> Vec<(f32, f32)> {
    let n = n.max(2);
    (0..n).map(|i| { let x = i as f32 / (n - 1) as f32; (x, g.apply(x)) }).collect()
}

/// Colour-preserving GHS (design choice following the GHS docs' colour mode and ArcsinhStretch): Y = channel mean,
/// RGB × GHS(Y)/Y, then the whole image is rescaled by its max if anything exceeds 1, so colour ratios survive.
pub fn ghs_luminance(img: &Image, g: &Ghs) -> R<Image> {
    g.validate()?;
    if img.width == 0 || img.height == 0 { return Err("empty image".into()); }
    let mut out = img.clone();
    if img.channels == 1 { out.data.par_iter_mut().for_each(|v| *v = g.apply(*v)); return Ok(out); }
    let n = img.width * img.height;
    let lum = img.luminance();
    out.data.par_iter_mut().enumerate().for_each(|(j, v)| {
        let y = lum[j % n];
        *v = if y > 1e-7 { (*v * g.apply(y) / y).max(0.0) } else { g.apply(v.max(0.0)) };
    });
    let mx = out.data.iter().filter(|v| v.is_finite()).fold(0.0f32, |a, &v| a.max(v));
    if mx > 1.0 { out.data.par_iter_mut().for_each(|v| *v /= mx); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{histogram_transform, Stretch};
    use crate::synth::Rng;

    fn none() -> &'static Progress { Progress::none() }

    /// bg + N(0,σ) + optional Gaussian star(s) (x, y, σ, peak).
    fn sky(w: usize, h: usize, bg: f32, sigma: f32, stars: &[(f32, f32, f32, f32)], seed: u64) -> Image {
        let mut r = Rng::new(seed);
        let mut im = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w {
            let mut v = bg + sigma * r.normal() as f32;
            for &(sx, sy, s, a) in stars { v += a * (-((x as f32 - sx).powi(2) + (y as f32 - sy).powi(2)) / (2.0 * s * s)).exp(); }
            im.data[y * w + x] = v.clamp(0.0, 1.0);
        } }
        im
    }

    /// FWHM along the row through (cx, cy), relative to the far background level.
    fn fwhm(im: &Image, cx: usize, cy: usize) -> f32 {
        let w = im.width;
        let row = &im.data[cy * w..(cy + 1) * w];
        let bg = median(&row[..cx.saturating_sub(20)]);
        let half = bg + 0.5 * (row[cx] - bg);
        let mut l = cx; while l > 0 && row[l] > half { l -= 1; }
        let mut r = cx; while r + 1 < w && row[r] > half { r += 1; }
        let fl = l as f32 + (half - row[l]) / (row[l + 1] - row[l]);
        let fr = r as f32 - (half - row[r]) / (row[r - 1] - row[r]);
        fr - fl
    }

    fn off() -> MasParams { MasParams { drc: 0.0, contrast_recovery: false, saturation: None, ..MasParams::default() } }

    #[test]
    fn mas_drc_zero_equals_mtf() {
        let im = sky(64, 48, 0.02, 0.002, &[(30.0, 20.0, 2.0, 0.5)], 1);
        let p = off();
        let out = mas(&im, &p, none()).unwrap();
        let (b, s) = mas_stats(&im.data, 64, None);
        let c0 = mas_clip(b, s, 0.7);
        let mut ht = im.clone();
        histogram_transform(&mut ht, &[Stretch { shadows: c0, midtones: mtf(0.15, b - c0), highlights: 1.0 }]);
        let d = out.data.iter().zip(&ht.data).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(d <= 1e-6, "max diff {d}");
    }

    #[test]
    fn mas_background_hits_target() {
        let im = sky(128, 96, 0.02, 0.002, &[(60.0, 40.0, 2.0, 0.6), (20.0, 70.0, 1.5, 0.3)], 2);
        for t in [0.1, 0.15, 0.25] {
            let out = mas(&im, &MasParams { target_bg: t, saturation: None, ..MasParams::default() }, none()).unwrap();
            let m = median(&out.data);
            assert!((m - t).abs() < 0.005, "target {t} got {m}");
        }
    }

    #[test]
    fn mas_keeps_star_profile() {
        let im = sky(128, 64, 0.02, 0.001, &[(64.0, 32.0, 2.0, 0.5)], 3);
        let plain = mas(&im, &off(), none()).unwrap();
        let drc = mas(&im, &MasParams { drc: 0.4, contrast_recovery: false, saturation: None, ..MasParams::default() }, none()).unwrap();
        let rec = mas(&im, &MasParams { saturation: None, ..MasParams::default() }, none()).unwrap();
        let (f0, f1, f2) = (fwhm(&plain, 64, 32), fwhm(&drc, 64, 32), fwhm(&rec, 64, 32));
        assert!(f1 <= 0.9 * f0 && f2 <= 0.9 * f0, "plain {f0} drc {f1} drc+recovery {f2}");
    }

    #[test]
    fn mas_recovery_increases_local_contrast() {
        // broad nebula (σ 20 px) on sky: recovery should restore large-scale contrast lost to compression
        let im = sky(160, 120, 0.02, 0.001, &[(80.0, 60.0, 20.0, 0.15)], 4);
        let base = MasParams { drc: 0.8, saturation: None, scale_px: 16, ..MasParams::default() };
        let a = mas(&im, &MasParams { contrast_recovery: false, ..base }, none()).unwrap();
        let b = mas(&im, &base, none()).unwrap();
        let c = |o: &Image| o.data[60 * 160 + 80] - o.data[60 * 160 + 5];
        assert!(c(&b) > 1.1 * c(&a), "no recovery {} recovery {}", c(&a), c(&b));
    }

    #[test]
    fn mas_saturation_boost_targets_low_chroma() {
        assert!(mas_saturation_gain(0.0, 0.0).abs() < 1e-6, "boost 0 leaves grey alone");
        assert!(mas_saturation_gain(0.1, 1.0) > mas_saturation_gain(0.1, 0.0));
        assert!(mas_saturation_gain(0.8, 1.0) < mas_saturation_gain(0.8, 0.0));
        for b in [0.0, 0.5, 1.0] { let mx = (0..=100).map(|i| mas_saturation_gain(i as f32 / 100.0, b)).fold(0.0f32, f32::max); assert!((mx - 1.0).abs() < 0.02, "{b}: {mx}"); }
        // on pixels: a weakly coloured pixel gains relatively more chroma with boost 1
        let mut im = Image::new(2, 1, 3);
        im.data = vec![0.5, 0.6, 0.48, 0.42, 0.5, 0.2];
        let chroma = |o: &Image, i: usize| { let l = rgb_to_lab(o.data[i], o.data[2 + i], o.data[4 + i]); l[1].hypot(l[2]) };
        let gain = |b: f32, i: usize| { let mut o = im.clone(); mas_saturation(&mut o, 0.75, b, false, none()).unwrap(); chroma(&o, i) / chroma(&im, i) };
        assert!(gain(1.0, 0) > gain(0.0, 0), "{} {}", gain(1.0, 0), gain(0.0, 0));
    }

    #[test]
    fn mas_rgb_linked_neutral_sky() {
        let mut im = Image::new(64, 48, 3);
        for (c, bg) in [0.02f32, 0.022, 0.025].iter().enumerate() {
            let p = sky(64, 48, *bg, 0.002, &[(30.0, 20.0, 2.0, 0.4)], 10 + c as u64);
            im.data[c * 3072..(c + 1) * 3072].copy_from_slice(&p.data);
        }
        let out = mas(&im, &MasParams { saturation: Some((0.75, 0.5, true)), ..MasParams::default() }, none()).unwrap();
        let m: Vec<f32> = (0..3).map(|c| median(out.plane(c))).collect();
        assert!((m[0] - m[1]).abs() < 0.01 && (m[2] - m[1]).abs() < 0.01, "{m:?}");
        assert!(mas_large_scale(&im, &MasParams::default(), none()).is_ok());
    }

    #[test]
    fn adaptive_no_clipping_endpoints() {
        let mut im = sky(64, 48, 0.05, 0.003, &[(30.0, 20.0, 2.0, 0.8)], 5);
        im.data[0] = 0.0;
        im.data[1] = 1.0;
        let (out, pts) = adaptive_stretch(&im, &AsParams::default(), none()).unwrap();
        assert_eq!((out.data[0], out.data[1]), (0.0, 1.0));
        assert!(pts.len() <= 64 && pts[0] == (0.0, 0.0) && *pts.last().unwrap() == (1.0, 1.0));
        assert!(pts.windows(2).all(|w| w[1].0 > w[0].0 && w[1].1 >= w[0].1), "{pts:?}");
        // monotone transfer
        let mut idx: Vec<usize> = (0..im.data.len()).collect();
        idx.sort_by(|&a, &b| im.data[a].total_cmp(&im.data[b]));
        assert!(idx.windows(2).all(|w| out.data[w[1]] >= out.data[w[0]] - 1e-6));
        assert!(process_curve_ok(&pts));
    }

    fn process_curve_ok(pts: &[(f32, f32)]) -> bool { let c = crate::process::Curve::new(pts); (c.eval(0.0), c.eval(1.0)) == (0.0, 1.0) }

    #[test]
    fn adaptive_threshold_monotone_aggressiveness() {
        let im = sky(96, 64, 0.03, 0.002, &[(40.0, 30.0, 3.0, 0.6)], 6);
        let med = |t: f64| median(&adaptive_stretch(&im, &AsParams { noise_threshold: t, ..AsParams::default() }, none()).unwrap().0.data);
        let (a, b, c) = (med(1e-2), med(3e-3), med(1e-4));
        assert!(a < b && b < c, "{a} {b} {c}");
        // protection limits contrast: background slope lower → median lower than unprotected
        let p = median(&adaptive_stretch(&im, &AsParams { noise_threshold: 1e-4, protection: Some(0.5), ..AsParams::default() }, none()).unwrap().0.data);
        assert!(p < c, "protected {p} vs {c}");
    }

    #[test]
    fn masked_stretch_reaches_target() {
        let im = sky(128, 96, 0.02, 0.002, &[(60.0, 40.0, 2.0, 0.9)], 7);
        for (t, it) in [(0.125, 100), (0.2, 10), (0.125, 1)] {
            let out = masked_stretch(&im, &MsParams { target_bg: t, iterations: it, clip_fraction: 0.0, ..MsParams::default() }, none()).unwrap();
            let m = median(&out.data);
            assert!((m - t).abs() <= 0.003, "{t}/{it}: {m}");
        }
    }

    #[test]
    fn masked_stretch_star_core_not_saturated() {
        let im = sky(64, 48, 0.02, 0.002, &[(30.0, 24.0, 2.0, 0.88)], 8);
        let peak = im.data[24 * 64 + 30];
        let out = masked_stretch(&im, &MsParams::default(), none()).unwrap();
        let bg = median(&out.data);
        let p = &MasParams { target_bg: bg, ..off() };
        let plain = mas(&im, p, none()).unwrap();
        assert!(out.data[24 * 64 + 30] < 0.999 && plain.data[24 * 64 + 30] > out.data[24 * 64 + 30], "peak {peak}: masked {} plain {}", out.data[24 * 64 + 30], plain.data[24 * 64 + 30]);
        // Value mask on RGB runs
        let mut rgb = Image::new(64, 48, 3);
        for c in 0..3 { rgb.data[c * 3072..(c + 1) * 3072].copy_from_slice(&im.data); }
        let o = masked_stretch(&rgb, &MsParams { mask_type: MaskType::Value, iterations: 10, ..MsParams::default() }, none()).unwrap();
        assert!((median(o.plane(0)) - 0.125).abs() < 0.01);
    }

    #[test]
    fn lfhh_linear_membership_matches_equation() {
        let e1 = (-1.0f64).exp() - 1.0;
        for g in [0.1f32, 0.3, 0.5, 0.7, 0.9] {
            let mu = ((g - 0.1) / 0.8) as f64;
            let want = (1.0 / e1) * ((-mu.powf(1.3)).exp() - 1.0);
            assert!((fhh(g, 0.1, 0.9, 1.3, Membership::Linear) as f64 - want).abs() < 1e-6, "{g}");
        }
        assert_eq!(fhh(0.0, 0.1, 0.9, 1.3, Membership::Linear), 0.0);
        assert!((fhh(1.0, 0.1, 0.9, 1.3, Membership::Linear) - 1.0).abs() < 1e-6);
        // sigmoid and Gauss stay in range and are monotone
        for mf in [Membership::Sigmoid { x0: 0.5, gamma: 5.0 }, Membership::Gauss { sigma: 0.6 }] {
            let v: Vec<f32> = (0..=20).map(|i| fhh(i as f32 / 20.0, 0.1, 0.9, 1.1, mf)).collect();
            assert!(v.windows(2).all(|w| w[1] >= w[0] - 1e-6) && v.iter().all(|x| (0.0..=1.0).contains(x)), "{mf:?} {v:?}");
        }
    }

    #[test]
    fn lfhh_normgauss_endpoints() {
        let mf = Membership::NormGauss { sigma: 0.75 };
        assert!(fhh(0.1, 0.1, 0.9, 1.1, mf).abs() < 1e-6);
        assert!((fhh(0.9, 0.1, 0.9, 1.1, mf) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn lfhh_no_segment_seams() {
        let (w, h) = (150, 150);
        let mut im = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { im.data[y * w + x] = 0.1 + 0.6 * (x as f32 / w as f32) + 0.2 * (y as f32 / h as f32).powi(2); } }
        let p = LfhhParams { grid: 5, cluster: None, target_median: None, ..LfhhParams::default() };
        let out = lfhh(&im, &p, None, none()).unwrap();
        let gx = |x: usize, y: usize| (out.data[y * w + x + 1] - out.data[y * w + x]).abs();
        let border: f32 = (0..h).flat_map(|y| (1..5).map(move |k| (k * w / 5 - 1, y))).map(|(x, y)| gx(x, y)).fold(0.0, f32::max);
        let interior: f32 = (0..h).flat_map(|y| (0..5).map(move |k| (k * w / 5 + 15, y))).map(|(x, y)| gx(x, y)).fold(0.0, f32::max);
        assert!(border <= 1.5 * interior, "border {border} interior {interior}");
    }

    #[test]
    fn lfhh_star_mask_protects() {
        let im = sky(100, 80, 0.3, 0.02, &[(50.0, 40.0, 2.0, 0.5)], 9);
        let mut mask = Image::new(100, 80, 1);
        for y in 30..50 { for x in 40..60 { mask.data[y * 100 + x] = 1.0; } }
        let p = LfhhParams { target_median: None, ..LfhhParams::default() };
        let out = lfhh(&im, &p, Some(&mask), none()).unwrap();
        assert_eq!(out.data[40 * 100 + 50], im.data[40 * 100 + 50]);
        assert_ne!(out.data[10 * 100 + 10], im.data[10 * 100 + 10]);
        let tm = lfhh(&im, &LfhhParams::default(), None, none()).unwrap();
        assert!((median(&tm.data) - 0.23).abs() < 1e-3);
        // RGB path keeps a*b* roughly (hue)
        let mut rgb = Image::new(100, 80, 3);
        for c in 0..3 { rgb.data[c * 8000..(c + 1) * 8000].iter_mut().zip(&im.data).for_each(|(o, v)| *o = v * [1.0, 0.9, 0.8][c]); }
        assert!(lfhh(&rgb, &p, None, none()).is_ok());
    }

    #[test]
    fn ghs_curve_points_monotone_and_endpoints() {
        let g = Ghs { stretch: 3.0, b: 6.0, sp: 0.05, lp: 0.0, hp: 0.95 };
        let pts = ghs_curve_points(&g, 256);
        assert_eq!(pts.len(), 256);
        assert!(pts[0].1.abs() < 1e-6 && (pts[255].1 - 1.0).abs() < 1e-6);
        assert!(pts.windows(2).all(|w| w[1].1 >= w[0].1));
        let t = std::time::Instant::now();
        for _ in 0..100 { std::hint::black_box(ghs_curve_points(&g, 256)); }
        assert!(t.elapsed().as_secs_f32() / 100.0 < 1e-3);
    }

    #[test]
    fn ghs_luminance_keeps_ratios() {
        let mut im = Image::new(3, 1, 3);
        im.data = vec![0.02, 0.1, 0.3, 0.01, 0.08, 0.2, 0.015, 0.05, 0.1];
        let g = Ghs { stretch: 2.0, b: 2.0, sp: 0.02, lp: 0.0, hp: 1.0 };
        let out = ghs_luminance(&im, &g).unwrap();
        for i in 0..3 {
            let (r0, r1) = (im.data[i] / im.data[3 + i], out.data[i] / out.data[3 + i]);
            assert!((r0 - r1).abs() < 1e-4, "{i}: {r0} {r1}");
        }
        assert!(out.data[0] > im.data[0]);
    }

    #[test]
    fn ghs_preset_sp_from_background() {
        let im = sky(64, 48, 0.04, 0.003, &[(30.0, 20.0, 2.0, 0.6)], 11);
        let (b, s) = robust_bg(&im.data, 64, None);
        let g = ghs_preset(GhsPreset::Initial, &im);
        assert!((g.sp - b as f64).abs() < 1e-6 && g.validate().is_ok());
        let f = ghs_preset(GhsPreset::BoostFaint, &im);
        assert!((f.sp - (b + s) as f64).abs() < 1e-6 && f.validate().is_ok());
        assert!(ghs_preset(GhsPreset::Gentle, &im).validate().is_ok());
    }

    #[test]
    fn robust_bg_matches_median_sigma_and_roi() {
        let mut im = sky(64, 48, 0.02, 0.002, &[], 12);
        for y in 0..48 { for x in 32..64 { im.data[y * 64 + x] += 0.1; } }
        let (b, s) = robust_bg(&im.data, 64, Some(Rect { x: 0, y: 0, w: 32, h: 48 }));
        assert!((b - 0.02).abs() < 0.001 && (s - 0.002).abs() < 0.0005, "{b} {s}");
        assert_eq!(robust_bg(&im.data, 64, None), median_sigma(&im.data));
        // ROI outside → whole image
        assert_eq!(robust_bg(&im.data, 64, Some(Rect { x: 100, y: 0, w: 5, h: 5 })), median_sigma(&im.data));
    }

    #[test]
    fn bad_input_errors_not_panics() {
        let mut nan = Image::new(8, 8, 1);
        nan.data.iter_mut().for_each(|v| *v = f32::NAN);
        let one = Image::new(1, 1, 1);
        let mut cst = Image::new(16, 16, 3);
        cst.data.iter_mut().for_each(|v| *v = 0.3);
        let empty = Image::new(0, 0, 1);
        for im in [&nan, &one, &cst, &empty] {
            let _ = mas(im, &MasParams::default(), none());
            let _ = mas_large_scale(im, &MasParams::default(), none());
            let _ = adaptive_stretch(im, &AsParams::default(), none());
            let _ = masked_stretch(im, &MsParams::default(), none());
            let _ = lfhh(im, &LfhhParams::default(), None, none());
            let _ = ghs_luminance(im, &Ghs::default());
            let _ = ghs_preset(GhsPreset::BoostFaint, im);
        }
        assert!(mas(&nan, &MasParams::default(), none()).is_err());
        assert!(mas(&cst, &MasParams::default(), none()).is_err());
        let im = sky(32, 32, 0.02, 0.002, &[], 13);
        assert!(mas(&im, &MasParams { target_bg: 0.0, ..MasParams::default() }, none()).is_err());
        assert!(mas(&im, &MasParams { scale_px: 4, ..MasParams::default() }, none()).is_err());
        assert!(masked_stretch(&im, &MsParams { iterations: 0, ..MsParams::default() }, none()).is_err());
        assert!(masked_stretch(&im, &MsParams { target_bg: 0.0, ..MsParams::default() }, none()).is_err());
        assert!(adaptive_stretch(&im, &AsParams { noise_threshold: 0.0, ..AsParams::default() }, none()).is_err());
        assert!(lfhh(&im, &LfhhParams { glb: 0.9, lub: 0.1, ..LfhhParams::default() }, None, none()).is_err());
        // NaN pixels survive untouched
        let mut hole = im.clone();
        hole.data[5] = f32::NAN;
        assert!(mas(&hole, &MasParams::default(), none()).unwrap().data[5].is_nan());
        assert!(adaptive_stretch(&hole, &AsParams::default(), none()).unwrap().0.data[5].is_nan());
        // scale larger than the image is fine
        assert!(mas(&im, &MasParams { scale_px: 1024, ..MasParams::default() }, none()).is_ok());
    }

    #[test]
    fn cancel_is_honoured() {
        let im = sky(64, 48, 0.02, 0.002, &[], 14);
        let p = Progress::new();
        p.cancel();
        assert!(mas(&im, &MasParams::default(), &p).is_err());
        assert!(masked_stretch(&im, &MsParams::default(), &p).is_err());
        assert!(adaptive_stretch(&im, &AsParams::default(), &p).is_err());
        assert!(lfhh(&im, &LfhhParams::default(), None, &p).is_err());
    }
}
