//! Calibration, star detection, star registration (triangle matching + RANSAC), sigma-clipped integration.
use crate::{median, median_sigma, process::debayer, Cfa, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

fn same_geometry(frames: &[Image]) -> R<()> {
    let f = frames.first().ok_or("no frames")?;
    if frames.iter().any(|g| (g.width, g.height, g.channels) != (f.width, f.height, f.channels)) {
        return Err("frames differ in geometry".into());
    }
    Ok(())
}

/// Winsorized sigma-clipped mean of one pixel stack (ImageIntegration docs):
/// clamp to m ± 1.5s, re-estimate m = median, s = 1.134·stddev until s converges (rel. 5e-4);
/// reject outside [m − lo·s, m + hi·s]; repeat while rejecting and N > 3. Mean of survivors.
/// N ≤ 3 (or all rejected) falls back to the median — a mean of so few is worse.
pub fn winsorized_mean(v: &mut Vec<f32>, lo: f32, hi: f32) -> f32 {
    v.retain(|x| x.is_finite());
    if v.is_empty() { return f32::NAN; }
    if v.len() <= 3 { return median(v); }
    loop {
        let (mut m, mut s) = (median(v), stddev(v));
        // ponytail: iteration cap guards the geometric-shrink case (identical samples + one outlier)
        for _ in 0..50 {
            if !(s > 1e-12) { break; }
            let w: Vec<f32> = v.iter().map(|x| x.clamp(m - 1.5 * s, m + 1.5 * s)).collect();
            let s0 = s;
            m = median(&w);
            s = 1.134 * stddev(&w);
            if ((s - s0) / s0).abs() <= 5e-4 { break; }
        }
        let before = v.len();
        // σ collapsed (majority identical): anything off the median is an outlier.
        let s = if s > 1e-7 * m.abs().max(1e-6) { s } else { 0.0 };
        v.retain(|x| *x >= m - lo * s && *x <= m + hi * s);
        if v.len() == before || v.len() <= 3 { break; }
    }
    v.iter().sum::<f32>() / v.len() as f32
}

fn stddev(v: &[f32]) -> f32 {
    let n = v.len() as f32;
    let mean = v.iter().sum::<f32>() / n;
    (v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / n).sqrt()
}

/// Same-colour grouping key: channel index, or CFA filter colour on a mosaic.
fn colour_key(img: &Image) -> impl Fn(usize) -> u8 + '_ {
    let (w, n) = (img.width, img.width * img.height);
    move |j: usize| img.cfa.as_ref().map_or((j / n) as u8, |c| c.at((j % n) % w, (j % n) / w))
}

/// Multiply each colour group so its median (or mean) becomes 1.
fn normalize_groups(img: &mut Image, use_median: bool) {
    let keys: Vec<u8> = { let k = colour_key(img); (0..img.data.len()).map(k).collect() };
    let mut groups = std::collections::HashMap::<u8, Vec<f32>>::new();
    for (v, k) in img.data.iter().zip(&keys) { if v.is_finite() { groups.entry(*k).or_default().push(*v); } }
    let level: std::collections::HashMap<u8, f32> = groups.into_iter()
        .map(|(k, g)| (k, if use_median { median(&g) } else { g.iter().sum::<f32>() / g.len() as f32 })).collect();
    for (v, k) in img.data.iter_mut().zip(&keys) {
        if let Some(l) = level.get(k).filter(|l| l.abs() > 1e-12) { *v /= l; }
    }
}

/// Pixel-wise Winsorized-sigma combine (low 3, high 3) of frames, each optionally minus `sub`.
fn winsor_combine(frames: &[Image], sub: Option<&Image>) -> R<Image> {
    same_geometry(frames)?;
    if let Some(s) = sub {
        same_geometry(&[frames[0].clone(), s.clone()])?;
    }
    let mut out = frames[0].clone();
    out.pedestal = 0.0;
    out.data.par_iter_mut().enumerate().for_each(|(i, v)| {
        let mut px: Vec<f32> = frames.iter().map(|f| f.data[i] - f.pedestal - sub.map_or(0.0, |s| s.data[i])).collect();
        *v = winsorized_mean(&mut px, 3.0, 3.0);
    });
    Ok(out)
}

pub fn master_bias(frames: &[Image]) -> R<Image> { winsor_combine(frames, None) }
pub fn master_dark(frames: &[Image], bias: Option<&Image>) -> R<Image> { winsor_combine(frames, bias) }

/// Bias-subtracted flats are scaled to a common level (per colour) before rejection, so
/// varying panel brightness doesn't look like outliers; the master is then normalized to mean 1
/// per channel / CFA colour. Dividing a light by it therefore equals `light / flat × mean(flat)`.
pub fn master_flat(frames: &[Image], bias: Option<&Image>) -> R<Image> {
    same_geometry(frames)?;
    if let Some(b) = bias { same_geometry(&[frames[0].clone(), b.clone()]).map_err(|_| "bias geometry differs from flats")?; }
    let scaled: Vec<Image> = frames.iter().map(|f| {
        let mut g = f.clone();
        g.data.iter_mut().enumerate().for_each(|(i, v)| *v -= g.pedestal + bias.map_or(0.0, |b| b.data[i]));
        g.pedestal = 0.0;
        normalize_groups(&mut g, true);
        g
    }).collect();
    let mut f = winsor_combine(&scaled, None)?;
    normalize_groups(&mut f, false);
    Ok(f)
}

/// Noise-minimising dark-current scale k for one light (design choice; see SPEC.md).
/// Requires a master bias (otherwise the dark still contains bias and k must be 1).
/// Per the docs, only "relatively bright" dark pixels are used, so read noise in the masters
/// doesn't dominate: pixels above median(D) + t·σ(D), t = 3. On that set we minimise the RMS
/// of differences between each such pixel and its same-colour horizontal neighbour (stride 2
/// on a CFA mosaic), which cancels sky/object signal. RMS (not MAD) because hot-pixel
/// residuals are exactly what must be minimised. That minimum has a closed form:
/// k = Σ Δl·Δd / Σ Δd². Falls back to 1 with fewer than 50 usable pixels; clamped to [0, 3].
pub fn dark_scale(light: &Image, bias: &Image, dark: &Image) -> f32 {
    let (w, h) = (light.width, light.height);
    if (bias.width, bias.height, bias.channels) != (w, h, light.channels)
        || (dark.width, dark.height, dark.channels) != (w, h, light.channels) {
        return 1.0; // calibrate() reports the geometry error
    }
    let step = if light.cfa.is_some() { 2 } else { 1 };
    let (dm, ds) = median_sigma(&dark.data);
    if !(ds > 0.0) { return 1.0; }
    let thr = dm + 3.0 * ds;
    let (mut num, mut den, mut n) = (0.0f64, 0.0f64, 0usize);
    for c in 0..light.channels {
        let o = c * w * h;
        for y in 0..h {
            for x in 0..w {
                let i = o + y * w + x;
                if !(dark.data[i] > thr) { continue; }
                // neighbour on whichever side exists
                let j = if x + step < w { i + step } else if x >= step { i - step } else { continue };
                let l = |q: usize| (light.data[q] - bias.data[q]) as f64;
                let (dl, dd) = (l(i) - l(j), (dark.data[i] - dark.data[j]) as f64);
                if dl.is_finite() && dd.is_finite() { num += dl * dd; den += dd * dd; n += 1; }
            }
        }
    }
    if n < 50 || den <= 0.0 { return 1.0; }
    ((num / den) as f32).clamp(0.0, 3.0)
}

pub fn calibrate(light: &mut Image, bias: Option<&Image>, dark: Option<&Image>, flat: Option<&Image>) -> R<()> {
    calibrate_scaled(light, bias, dark, flat, 1.0)
}

/// `(light − pedestal − bias − k·dark) / flat`; flat is mean-1 normalized (see master_flat).
pub fn calibrate_scaled(light: &mut Image, bias: Option<&Image>, dark: Option<&Image>, flat: Option<&Image>, k: f32) -> R<()> {
    for m in [bias, dark, flat].into_iter().flatten() {
        if (m.width, m.height, m.channels) != (light.width, light.height, light.channels) {
            return Err("master frame geometry differs from light".into());
        }
    }
    let ped = light.pedestal;
    light.data.par_iter_mut().enumerate().for_each(|(i, v)| {
        let mut x = *v - ped - bias.map_or(0.0, |b| b.data[i]) - k * dark.map_or(0.0, |d| d.data[i]);
        if let Some(f) = flat {
            x = if f.data[i] > 1e-6 { x / f.data[i] } else { f32::NAN };
        }
        *v = x;
    });
    light.pedestal = 0.0;
    Ok(())
}

/// Automatic output pedestal (ImageCalibration docs: applied only when more than `limit`
/// of pixels are ≤ 0). The docs call it a robust additive value with minimal truncation but
/// don't give the estimator; design choice: lift by the 0.01 % quantile so at most `limit`
/// of pixels stay ≤ 0, rounded up to whole 16-bit DN.
pub fn auto_pedestal(img: &mut Image, limit: f32) -> f32 {
    let mut v: Vec<f32> = img.data.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() { return 0.0; }
    let nonpos = v.iter().filter(|x| **x <= 0.0).count() as f32 / v.len() as f32;
    if nonpos <= limit { return 0.0; }
    let k = ((v.len() as f32 * limit) as usize).min(v.len() - 1);
    let q = *v.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1;
    let p = ((-q).max(0.0) * 65535.0).ceil() / 65535.0 + 1.0 / 65535.0;
    img.data.iter_mut().for_each(|x| *x += p);
    img.pedestal += p;
    p
}

#[derive(Clone, Copy, Debug)]
pub struct Star { pub x: f32, pub y: f32, pub flux: f32 }

/// Local maxima above median+5σ, centroided; brightest first.
pub fn detect_stars(img: &Image, max: usize) -> Vec<Star> {
    let (w, h) = (img.width, img.height);
    if w < 8 || h < 8 { return vec![]; }
    let lum = img.luminance();
    let (bg, sig) = median_sigma(&lum);
    let thr = bg + 5.0 * sig.max(1e-6);
    let at = |x: usize, y: usize| { let v = lum[y * w + x]; if v.is_finite() { v } else { bg } };
    let mut stars: Vec<Star> = (3..h - 3).into_par_iter().flat_map_iter(|y| {
        (3..w - 3).filter_map(move |x| {
            let v = at(x, y);
            if !(v > thr) { return None; }
            for dy in -2i32..=2 { for dx in -2i32..=2 {
                if (dx, dy) == (0, 0) { continue; }
                let u = at((x as i32 + dx) as usize, (y as i32 + dy) as usize);
                if u > v || (u == v && (dy, dx) < (0, 0)) { return None; } // tie-break plateaus
            }}
            let (mut sx, mut sy, mut s) = (0.0, 0.0, 0.0);
            for dy in -3i32..=3 { for dx in -3i32..=3 {
                let u = (at((x as i32 + dx) as usize, (y as i32 + dy) as usize) - bg).max(0.0);
                sx += u * (x as f32 + dx as f32);
                sy += u * (y as f32 + dy as f32);
                s += u;
            }}
            Some(Star { x: sx / s, y: sy / s, flux: s })
        })
    }).collect();
    stars.sort_by(|a, b| b.flux.total_cmp(&a.flux));
    stars.truncate(max);
    stars
}

/// Geometric model fitted by `register`. Projective is StarAlignment's documented model; the
/// lower ones are for experts (fewer degrees of freedom = steadier with few stars).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Model { Rigid, Similarity, Affine, #[default] Projective }
pub use crate::interp::{Algo as InterpAlgo, InterpOpts};
/// Resampling kernel for `warp`, StarAlignment's list (doc InterpolationAlgorithms). Kept for source compatibility
/// (gui/steps.rs, RegParams.interp); maps 1:1 onto `interp::Algo`. Bicubic = Keys a = −½ bicubic spline.
/// The `Debug` name is the REGINTRP keyword value (P09).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Interp { Bilinear, Bicubic, #[default] Lanczos3, Nearest, BicubicBSpline, Lanczos4, Lanczos5,
                  MitchellNetravali, CatmullRomFilter, CubicBSplineFilter, CardinalQuintic, Auto }
impl Interp {
    pub fn algo(self) -> InterpAlgo {
        match self {
            Interp::Bilinear => InterpAlgo::Bilinear, Interp::Bicubic => InterpAlgo::BicubicSpline,
            Interp::Lanczos3 => InterpAlgo::Lanczos3, Interp::Nearest => InterpAlgo::Nearest,
            Interp::BicubicBSpline => InterpAlgo::BicubicBSpline, Interp::Lanczos4 => InterpAlgo::Lanczos4,
            Interp::Lanczos5 => InterpAlgo::Lanczos5, Interp::MitchellNetravali => InterpAlgo::MitchellNetravali,
            Interp::CatmullRomFilter => InterpAlgo::CatmullRom, Interp::CubicBSplineFilter => InterpAlgo::CubicBSplineFilter,
            Interp::CardinalQuintic => InterpAlgo::CardinalQuinticBSpline, Interp::Auto => InterpAlgo::Auto,
        }
    }
}

/// target coords -> reference coords, homogeneous 3x3 row-major, h[8] normalised to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform { pub h: [f64; 9] }

fn mat_mul(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut m = [0.0; 9];
    for r in 0..3 { for c in 0..3 { m[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum(); } }
    m
}

impl Transform {
    pub fn identity() -> Self { Transform { h: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] } }
    pub fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let h = &self.h;
        let w = h[6] * x + h[7] * y + h[8];
        ((h[0] * x + h[1] * y + h[2]) / w, (h[3] * x + h[4] * y + h[5]) / w)
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) { let (u, v) = self.map(x as f64, y as f64); (u as f32, v as f32) }
    fn normalised(h: [f64; 9]) -> Option<Transform> {
        (h[8].abs() > 1e-12 && h.iter().all(|v| v.is_finite())).then(|| Transform { h: h.map(|v| v / h[8]) })
    }
    pub fn inverse(&self) -> Option<Transform> {
        let [a, b, c, d, e, f, g, h, i] = self.h;
        let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        if !(det.abs() > 1e-15) { return None; }
        Self::normalised([e * i - f * h, c * h - b * i, b * f - c * e, f * g - d * i, a * i - c * g, c * d - a * f, d * h - e * g, b * g - a * h, a * e - b * d])
    }
    /// Jacobian of the mapping at (x, y): the local linear part (rotation, scale, shear).
    pub(crate) fn jacobian(&self, x: f64, y: f64) -> [f64; 4] {
        let h = &self.h;
        let w = h[6] * x + h[7] * y + h[8];
        let (u, v) = self.map(x, y);
        [(h[0] - h[6] * u) / w, (h[1] - h[7] * u) / w, (h[3] - h[6] * v) / w, (h[4] - h[7] * v) / w]
    }
    /// For logs/UI: translation of the image centre (dx, dy), rotation in degrees, mean scale.
    pub fn describe(&self, w: usize, h: usize) -> (f32, f32, f32, f32) {
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (u, v) = self.map(cx, cy);
        let j = self.jacobian(cx, cy);
        let rot = (j[2] - j[1]).atan2(j[0] + j[3]).to_degrees();
        ((u - cx) as f32, (v - cy) as f32, rot as f32, (j[0] * j[3] - j[1] * j[2]).abs().sqrt() as f32)
    }
}

/// Registration settings. Defaults: Projective, 200 stars, StarAlignment's documented
/// ransacTolerance 1.9 px and ransacMaxIterations 2000, Lanczos-3, clamping threshold 0.3 (doc),
/// no distortion correction (StarAlignment default), FFT fallback on (design choice: a frame is dropped only if
/// both star and FFT registration fail).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegParams {
    pub model: Model, pub max_stars: usize, pub tolerance: f32, pub iterations: usize, pub interp: Interp,
    /// Interpolation clamping threshold in [0,1]; None = off (doc: StarAlignment threshold 1 disables it).
    pub clamp: Option<f32>,
    /// Surface-spline distortion correction (`register_distorted`); None = global transform only.
    pub distortion: Option<crate::distortion::SplineParams>,
    /// When star matching fails, try `fftreg::register` before dropping the frame (batch).
    pub fft_fallback: bool,
}
impl Default for RegParams {
    fn default() -> Self {
        RegParams { model: Model::Projective, max_stars: 200, tolerance: 1.9, iterations: 2000, interp: Interp::Lanczos3,
                    clamp: Some(0.3), distortion: None, fft_fallback: true }
    }
}
impl RegParams {
    /// Star count to detect/use: `max_stars`, with 0 ("auto") meaning the default 200 (design choice).
    pub fn stars(&self) -> usize { if self.max_stars > 0 { self.max_stars } else { 200 } }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Registration { pub transform: Transform, pub matches: usize, pub rms: f32 }

type P = (f64, f64);
/// (target, reference) correspondence.
pub(crate) type Pair = (P, P);

/// Gaussian elimination with partial pivoting; None when (near-)singular.
fn solve(mut a: Vec<f64>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    let scale = a.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    for c in 0..n {
        let p = (c..n).max_by(|&i, &j| a[i * n + c].abs().total_cmp(&a[j * n + c].abs()))?;
        if !(a[p * n + c].abs() > 1e-10 * scale) { return None; }
        for k in 0..n { a.swap(c * n + k, p * n + k); }
        b.swap(c, p);
        for r in c + 1..n {
            let f = a[r * n + c] / a[c * n + c];
            for k in c..n { a[r * n + k] -= f * a[c * n + k]; }
            b[r] -= f * b[c];
        }
    }
    for c in (0..n).rev() {
        b[c] = (b[c] - (c + 1..n).map(|k| a[c * n + k] * b[k]).sum::<f64>()) / a[c * n + c];
    }
    Some(b)
}

/// Hartley normalisation: centroid to origin, mean distance √2. Returns the 3x3 similarity.
fn hartley(pts: &[P]) -> [f64; 9] {
    let n = pts.len().max(1) as f64;
    let (cx, cy) = pts.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
    let d = pts.iter().map(|p| (p.0 - cx).hypot(p.1 - cy)).sum::<f64>() / n;
    let s = if d > 1e-12 { 2f64.sqrt() / d } else { 1.0 };
    [s, 0.0, -s * cx, 0.0, s, -s * cy, 0.0, 0.0, 1.0]
}

/// Least-squares fit of `model` to pairs, in f64. Rigid = 2D Kabsch, Similarity = Umeyama,
/// Affine = linear LS, Projective = Hartley-normalised DLT (h8 = 1). Rejects reflections
/// (local det ≤ 0) and projective fits whose horizon passes through the star field.
pub(crate) fn fit(model: Model, pairs: &[Pair]) -> Option<Transform> {
    let t = match model {
        Model::Rigid | Model::Similarity => {
            if pairs.len() < 2 { return None; }
            let n = pairs.len() as f64;
            let (mut a, mut b) = ((0.0, 0.0), (0.0, 0.0));
            for &(p, q) in pairs { a = (a.0 + p.0 / n, a.1 + p.1 / n); b = (b.0 + q.0 / n, b.1 + q.1 / n); }
            let (mut sc, mut ss, mut aa) = (0.0, 0.0, 0.0);
            for &(p, q) in pairs {
                let (x, y, u, v) = (p.0 - a.0, p.1 - a.1, q.0 - b.0, q.1 - b.1);
                sc += x * u + y * v; ss += x * v - y * u; aa += x * x + y * y;
            }
            if !(aa > 1e-9) { return None; }
            let k = if model == Model::Rigid { 1.0 } else { sc.hypot(ss) / aa };
            let (s, c) = ss.atan2(sc).sin_cos();
            let (m0, m1, m3, m4) = (k * c, -k * s, k * s, k * c);
            Transform { h: [m0, m1, b.0 - (m0 * a.0 + m1 * a.1), m3, m4, b.1 - (m3 * a.0 + m4 * a.1), 0.0, 0.0, 1.0] }
        }
        Model::Affine | Model::Projective => {
            let proj = model == Model::Projective;
            if pairs.len() < if proj { 4 } else { 3 } { return None; }
            let tp: Vec<P> = pairs.iter().map(|p| p.0).collect();
            let rp: Vec<P> = pairs.iter().map(|p| p.1).collect();
            let (tt, tr) = (hartley(&tp), hartley(&rp));
            let m = if proj { 8 } else { 6 };
            let (mut ata, mut atb) = (vec![0.0; m * m], vec![0.0; m]);
            let mut add = |row: [f64; 8], rhs: f64| {
                for i in 0..m { atb[i] += row[i] * rhs; for j in 0..m { ata[i * m + j] += row[i] * row[j]; } }
            };
            for &(p, q) in pairs {
                let (x, y) = (tt[0] * p.0 + tt[2], tt[4] * p.1 + tt[5]);
                let (u, v) = (tr[0] * q.0 + tr[2], tr[4] * q.1 + tr[5]);
                let (gu, gv) = if proj { (-u, -v) } else { (0.0, 0.0) };
                add([x, y, 1.0, 0.0, 0.0, 0.0, gu * x, gu * y], u);
                add([0.0, 0.0, 0.0, x, y, 1.0, gv * x, gv * y], v);
            }
            let s = solve(ata, atb)?;
            let hn = [s[0], s[1], s[2], s[3], s[4], s[5], if proj { s[6] } else { 0.0 }, if proj { s[7] } else { 0.0 }, 1.0];
            let tr_inv = [1.0 / tr[0], 0.0, -tr[2] / tr[0], 0.0, 1.0 / tr[4], -tr[5] / tr[4], 0.0, 0.0, 1.0];
            Transform::normalised(mat_mul(&tr_inv, &mat_mul(&hn, &tt)))?
        }
    };
    pairs.iter().all(|&(p, _)| {
        let j = t.jacobian(p.0, p.1);
        t.h[6] * p.0 + t.h[7] * p.1 + 1.0 > 0.0 && j[0] * j[3] - j[1] * j[2] > 0.0
    }).then_some(t)
}

/// Invariant-space match radius on (b/a, c/a) (design choice: ~0.1 px centroid noise on ≥ 10 px sides).
const MATCH_TOL: f64 = 0.01;
/// Neighbours per star for local triangles (design choice; doc trick: triangles with nearest neighbours).
const NEIGHBOURS: usize = 8;

/// Triangle with scale/rotation invariants (Groth 1986, Valdes et al. 1995): sides a ≥ b ≥ c,
/// (x, y) = (b/a, c/a), orientation, and vertices ordered by opposite side (a, b, c).
struct Tri { x: f64, y: f64, ccw: bool, v: [usize; 3] }

/// Triangles from each star with pairs of its nearest neighbours (deduplicated). Local
/// triangles survive partial overlap and missing stars better than global ones.
fn triangles(s: &[P]) -> Vec<Tri> {
    let mut keys: Vec<[usize; 3]> = vec![];
    for i in 0..s.len() {
        let mut nn: Vec<(f64, usize)> = (0..s.len()).filter(|&j| j != i).map(|j| ((s[j].0 - s[i].0).hypot(s[j].1 - s[i].1), j)).collect();
        nn.sort_by(|a, b| a.0.total_cmp(&b.0));
        nn.truncate(NEIGHBOURS);
        for a in 0..nn.len() { for b in a + 1..nn.len() {
            let mut k = [i, nn[a].1, nn[b].1];
            k.sort_unstable();
            keys.push(k);
        }}
    }
    keys.sort_unstable();
    keys.dedup();
    keys.into_iter().filter_map(|k| {
        let d = |i: usize, j: usize| (s[k[i]].0 - s[k[j]].0).hypot(s[k[i]].1 - s[k[j]].1);
        let mut o = [(d(1, 2), k[0]), (d(0, 2), k[1]), (d(0, 1), k[2])]; // (opposite side, vertex)
        o.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (a, b, c) = (o[0].0, o[1].0, o[2].0);
        let (x, y) = (b / a, c / a);
        // drop slivers and near-isosceles shapes whose vertex order is ambiguous under noise
        if !(c > 3.0 && y > 0.1 && 1.0 - x > MATCH_TOL && x - y > MATCH_TOL) { return None; }
        let (pa, pb, pc) = (s[o[0].1], s[o[1].1], s[o[2].1]);
        let ccw = (pb.0 - pa.0) * (pc.1 - pa.1) - (pb.1 - pa.1) * (pc.0 - pa.0) > 0.0;
        Some(Tri { x, y, ccw, v: [o[0].1, o[1].1, o[2].1] })
    }).collect()
}

/// Putative (target, reference) star indices: each matched triangle pair votes for its three
/// vertex pairs; keep mutual-best pairs, most votes first.
fn putatives(r: &[P], t: &[P]) -> Vec<(usize, usize)> {
    let (rt, mut tt) = (triangles(r), triangles(t));
    tt.sort_by(|a, b| a.x.total_cmp(&b.x));
    let nt = t.len();
    // ponytail: dense r×t vote table, fine at ≤ ~2000 stars; switch to a HashMap if max_stars grows past that
    let mut votes = vec![0u32; r.len() * nt];
    for a in &rt {
        let lo = tt.partition_point(|b| b.x < a.x - MATCH_TOL);
        for b in tt[lo..].iter().take_while(|b| b.x <= a.x + MATCH_TOL) {
            // same orientation only: a mirror image is not a physical transform of the sky
            if b.ccw != a.ccw || (b.y - a.y).abs() > MATCH_TOL { continue; }
            for k in 0..3 { votes[a.v[k] * nt + b.v[k]] += 1; }
        }
    }
    let best_t: Vec<usize> = (0..r.len()).map(|i| (0..nt).max_by_key(|&j| votes[i * nt + j]).unwrap_or(usize::MAX)).collect();
    let mut out: Vec<(u32, usize, usize)> = (0..nt).filter_map(|j| {
        let i = (0..r.len()).max_by_key(|&i| votes[i * nt + j])?;
        let v = votes[i * nt + j];
        (v > 0 && best_t[i] == j).then_some((v, j, i))
    }).collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, j, i)| (j, i)).collect()
}

fn residual(t: &Transform, (p, q): Pair) -> f64 { let (u, v) = t.map(p.0, p.1); (u - q.0).hypot(v - q.1) }

/// Nearest reference star within `tol` of every mapped target star, one-to-one (closest wins).
fn collect(t: &Transform, r: &[P], tg: &[P], tol: f64) -> Vec<Pair> {
    let mut m: Vec<(f64, usize, usize)> = tg.iter().enumerate().filter_map(|(j, &p)| {
        let (u, v) = t.map(p.0, p.1);
        r.iter().enumerate().map(|(i, q)| ((q.0 - u).hypot(q.1 - v), i)).filter(|d| d.0 < tol)
            .min_by(|a, b| a.0.total_cmp(&b.0)).map(|(d, i)| (d, j, i))
    }).collect();
    m.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut used = vec![false; r.len()];
    m.into_iter().filter(|&(_, _, i)| !std::mem::replace(&mut used[i], true)).map(|(_, j, i)| (tg[j], r[i])).collect()
}

/// Find the transform mapping `tgt` stars onto `refs` stars, StarAlignment-style (doc):
/// triangle-similarity matching, RANSAC, then least-squares refit on all inliers.
pub fn register(refs: &[Star], tgt: &[Star], p: &RegParams) -> R<Registration> {
    let cap = |s: &[Star]| -> Vec<P> { s.iter().take(p.stars()).map(|s| (s.x as f64, s.y as f64)).collect() };
    let (r, tg) = (cap(refs), cap(tgt));
    let min_ok = if r.len().min(tg.len()) < 10 { 4 } else { 6 };
    let fail = |n: usize| format!("only {n} stars matched — frame may be cloudy, trailed, or of a different field");
    let put: Vec<Pair> = putatives(&r, &tg).into_iter().map(|(j, i)| (tg[j], r[i])).collect();
    // a projective fit needs redundancy to be trustworthy: below 8 candidates use affine
    let model = if p.model == Model::Projective && put.len() < 8 { Model::Affine } else { p.model };
    let ss = match model { Model::Rigid | Model::Similarity => 2, Model::Affine => 3, Model::Projective => 4 };
    if put.len() < ss.max(min_ok) { return Err(fail(put.len())); }
    let tol = p.tolerance as f64;
    let ransac = |model: Model| -> Option<Transform> {
        let ss = match model { Model::Rigid | Model::Similarity => 2, Model::Affine => 3, Model::Projective => 4 };
        let mut seed = 0x9E37_79B9_7F4A_7C15u64; // fixed-seed xorshift: reproducible results
        let mut rnd = |n: usize| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed % n as u64) as usize };
        let (mut best, mut best_n, mut best_err) = (None, 0usize, f64::MAX);
        let (mut need, mut it) = (p.iterations, 0);
        while it < need {
            it += 1;
            let mut idx = [0usize; 4];
            for k in 0..ss { loop { idx[k] = rnd(put.len()); if !idx[..k].contains(&idx[k]) { break; } } }
            let sample: Vec<Pair> = idx[..ss].iter().map(|&k| put[k]).collect();
            let Some(h) = fit(model, &sample) else { continue };
            let (n, err) = put.iter().fold((0, 0.0), |(n, e), &q| { let d = residual(&h, q); if d < tol { (n + 1, e + d * d) } else { (n, e) } });
            if n > best_n || (n == best_n && err < best_err) {
                (best, best_n, best_err) = (Some(h), n, err);
                // doc: stop early above 98 % inliers. Design choice: also the standard adaptive bound (99.9 % confidence).
                if best_n as f64 > 0.98 * put.len() as f64 { break; }
                let w = (best_n as f64 / put.len() as f64).powi(ss as i32);
                if w > 0.0 && w < 1.0 { need = need.min(((1e-3f64).ln() / (1.0 - w).ln()).ceil() as usize + 50); }
            }
        }
        best
    };
    // every projective sample degenerate/rejected: fall back to affine (ill-conditioned rule)
    let (model, best) = match ransac(model) {
        Some(b) => (model, b),
        None if model == Model::Projective => (Model::Affine, ransac(Model::Affine).ok_or_else(|| fail(0))?),
        None => return Err(fail(0)),
    };
    // ill-conditioned or < 8 inliers: projective falls back to affine
    let refit = |pairs: &[Pair]| match model {
        Model::Projective if pairs.len() >= 8 => fit(model, pairs).or_else(|| fit(Model::Affine, pairs)),
        Model::Projective => fit(Model::Affine, pairs),
        m => fit(m, pairs),
    };
    let inl: Vec<Pair> = put.iter().copied().filter(|&q| residual(&best, q) < tol).collect();
    let t1 = refit(&inl).unwrap_or(best);
    let t2 = refit(&collect(&t1, &r, &tg, tol)).unwrap_or(t1);
    let fin = collect(&t2, &r, &tg, tol);
    if fin.len() < min_ok { return Err(fail(fin.len())); }
    let rms = (fin.iter().map(|&q| residual(&t2, q).powi(2)).sum::<f64>() / fin.len() as f64).sqrt();
    Ok(Registration { transform: t2, matches: fin.len(), rms: rms as f32 })
}

/// Resample `img` into the reference frame by inverse mapping through `t.inverse()` (same size as `img`):
/// `warp_with` with clamping 0.3 (doc default), no distortion. Pixels whose kernel footprint leaves the source,
/// or that touch a NaN, are NaN (integration skips them).
pub fn warp(img: &Image, t: &Transform, interp: Interp) -> Image {
    warp_with(img, t, None, img.width, img.height, &InterpOpts { clamp: Some(0.3), ..Default::default() }, interp)
}

/// Kernel taps around ⌊x⌋ (lo below, hi above) that must lie inside the source for a registered pixel to be valid.
/// Design choice: registration keeps the "footprint fully inside" rule (NaN otherwise) instead of the geometry
/// tools' mirrored border (`interp::Plane`), so no mirrored fake signal is integrated at frame edges.
fn footprint(a: InterpAlgo, r: usize) -> (f64, f64) {
    match a {
        InterpAlgo::Nearest | InterpAlgo::Bilinear => (0.0, 0.0),
        InterpAlgo::BicubicSpline | InterpAlgo::BicubicBSpline => (1.0, 2.0),
        InterpAlgo::Lanczos3 => (2.0, 3.0),
        InterpAlgo::Lanczos4 => (3.0, 4.0),
        InterpAlgo::Lanczos5 => (4.0, 5.0),
        InterpAlgo::CardinalQuinticBSpline => (2.0, 3.0),
        _ => (r as f64, r as f64 + 1.0), // scaled filters: ±r around the nearest pixel
    }
}

/// Full-control registration resample (P09 mixed sizes, P06, P14): output `out_w`×`out_h` on the reference grid;
/// reference pixel p samples the target at T⁻¹(p) + D(p) (`Distortion` convention). `algo` overrides `opts.algo`;
/// `Auto` follows StarAlignment's rule from the local scale at the output centre (`resolve_auto_registration`).
/// NaN where T⁻¹ is behind the horizon, the footprint leaves the source, or it touches a NaN. Each channel is then
/// clipped to its source plane's finite [min, max] (design choice: doc §5.3 clips to the sample range; using the
/// plane's own range keeps Siril float data > 1 and stops ringing from triggering integration's whole-image rescale).
pub fn warp_with(img: &Image, t: &Transform, d: Option<&crate::distortion::Distortion>, out_w: usize, out_h: usize, opts: &InterpOpts, algo: Interp) -> Image {
    let mut out = Image::new(out_w, out_h, img.channels);
    out.pedestal = img.pedestal;
    out.keywords = img.keywords.clone();
    let Some(inv) = t.inverse() else { out.data.fill(f32::NAN); return out };
    if img.width == 0 || img.height == 0 { out.data.fill(f32::NAN); return out; }
    let o = InterpOpts { algo: algo.algo(), gamma: false, clamp: opts.clamp.map(|c| c.clamp(0.0, 1.0)), ..*opts };
    let (cx, cy) = (out_w as f64 / 2.0, out_h as f64 / 2.0);
    let (a, r, _) = crate::interp::resolve_auto_registration(&o, inv.jacobian(cx, cy));
    let (lo, hi) = footprint(a, r);
    let (wl, hl) = ((img.width - 1) as f64, (img.height - 1) as f64);
    let map = |x: f64, y: f64| -> (f64, f64) {
        const OUT: (f64, f64) = (f64::NAN, f64::NAN);
        // behind the projection (w ≤ 0) would map to a mirrored ghost
        if inv.h[6] * x + inv.h[7] * y + inv.h[8] <= 0.0 { return OUT; }
        let (mut sx, mut sy) = inv.map(x, y);
        if let Some(d) = d { let (ex, ey) = d.at(x, y); sx += ex; sy += ey; }
        let (fx, fy) = (sx.floor(), sy.floor());
        if !(sx >= 0.0 && sy >= 0.0 && sx <= wl && sy <= hl && fx - lo >= 0.0 && fy - lo >= 0.0 && fx + hi <= wl && fy + hi <= hl) { return OUT; }
        (sx, sy)
    };
    let mut res = crate::interp::transform(img, out_w, out_h, &map, a, &o, (r, r), None);
    let (n, on) = (img.width * img.height, out_w * out_h);
    for c in 0..img.channels {
        let (lo, hi) = img.data[c * n..(c + 1) * n].iter().filter(|v| v.is_finite()).fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
        if lo <= hi { res.data[c * on..(c + 1) * on].par_iter_mut().for_each(|v| if v.is_finite() { *v = v.clamp(lo, hi) }); }
    }
    out.data = res.data;
    out
}

/// Global registration, then surface-spline distortion growth (`distortion::grow`) when `p.distortion` is set.
/// `refs`/`tgt` may hold more stars than `p.stars()`: the global fit uses the brightest `p.stars()`, the spline all.
/// The returned `Registration` keeps the global transform; `matches`/`rms` describe the final spline fit.
pub fn register_distorted(refs: &[Star], tgt: &[Star], p: &RegParams) -> R<(Registration, Option<crate::distortion::Distortion>)> {
    let reg = register(refs, tgt, p)?;
    let Some(sp) = p.distortion else { return Ok((reg, None)) };
    let (d, matches, rms) = crate::distortion::grow(refs, tgt, &reg.transform, p.tolerance, &sp)?;
    Ok((Registration { matches, rms, ..reg }, Some(d)))
}

/// Additive median normalization to frame 0, then per-pixel iterative 3σ clipped mean.
pub fn integrate(frames: &[Image]) -> R<Image> {
    let ones = vec![1.0; frames.len()];
    integrate_weighted(frames, &ones, &vec![1.0; frames.len()])
}

/// Normalise each frame to frame 0 — scale by 1/`scales[k]` (transparency), then additive
/// median offset — clip per pixel with equal weights (iterative 3σ about the median), then
/// take the `weights`-weighted mean of the survivors, renormalised per pixel.
pub fn integrate_weighted(frames: &[Image], weights: &[f32], scales: &[f32]) -> R<Image> {
    same_geometry(frames)?;
    if weights.len() != frames.len() || scales.len() != frames.len() { return Err("one weight and scale per frame".into()); }
    let n = frames[0].width * frames[0].height;
    let chans = frames[0].channels;
    let inv: Vec<f32> = scales.iter().map(|s| if *s > 0.0 { 1.0 / s } else { 1.0 }).collect();
    let ref_med: Vec<f32> = (0..chans).map(|c| median(frames[0].plane(c)) * inv[0]).collect();
    let offs: Vec<Vec<f32>> = frames.iter().zip(&inv)
        .map(|(f, k)| (0..chans).map(|c| ref_med[c] - median(f.plane(c)) * k).collect()).collect();
    let mut out = frames[0].clone();
    out.data.par_iter_mut().enumerate().for_each(|(i, o)| {
        let c = i / n;
        let mut v: Vec<(f32, f32)> = frames.iter().zip(&offs).zip(inv.iter().zip(weights))
            .map(|((f, off), (k, w))| (f.data[i] * k + off[c], *w))
            .filter(|(x, w)| x.is_finite() && *w > 0.0).collect();
        for _ in 0..3 {
            if v.len() < 3 { break; }
            let vals: Vec<f32> = v.iter().map(|p| p.0).collect();
            let (m, s) = median_sigma(&vals);
            let before = v.len();
            v.retain(|p| (p.0 - m).abs() <= 3.0 * s.max(1e-7));
            if v.len() == before { break; }
        }
        let ws: f32 = v.iter().map(|p| p.1).sum();
        *o = if ws > 0.0 { v.iter().map(|p| p.0 * p.1).sum::<f32>() / ws } else { f32::NAN };
    });
    Ok(out)
}

/// Full pipeline: build masters, calibrate lights, register to first light, integrate.
/// `cfa_override`: force this Bayer pattern on all frames (for files with missing/wrong headers).
/// Mosaics are calibrated raw, then debayered, then registered — never warped as mosaics.
pub fn stack(lights: Vec<Image>, bias: Vec<Image>, darks: Vec<Image>, flats: Vec<Image>, cfa_override: Option<&Cfa>, log: &mut dyn FnMut(String)) -> R<Image> {
    stack_with(lights, bias, darks, flats, cfa_override, true, log)
}

/// `optimize_dark`: scale dark current per light (needs bias). Disable for amp-glow sensors (docs).
pub fn stack_with(mut lights: Vec<Image>, mut bias: Vec<Image>, mut darks: Vec<Image>, mut flats: Vec<Image>, cfa_override: Option<&Cfa>, optimize_dark: bool, log: &mut dyn FnMut(String)) -> R<Image> {
    for (name, set) in [("bias", &bias), ("dark", &darks), ("flat", &flats)] {
        if (1..=3).contains(&set.len()) { log(format!("{name}: only {} frames, using median (rejection needs >3)", set.len())); }
    }
    if let Some(c) = cfa_override {
        for f in lights.iter_mut().chain(&mut bias).chain(&mut darks).chain(&mut flats) {
            if f.channels == 1 { f.cfa = Some(c.clone()); }
        }
    }
    let cfa = lights.first().ok_or("no lights")?.cfa.clone();
    if lights.iter().any(|l| l.cfa != cfa) {
        return Err("lights mix colour-mosaic and non-mosaic (or different patterns)".into());
    }
    let mb = if bias.is_empty() { None } else { Some(master_bias(&bias)?) };
    let md = if darks.is_empty() { None } else { Some(master_dark(&darks, mb.as_ref())?) };
    // flats take the lights' pattern so per-colour normalization lines up
    flats.iter_mut().for_each(|f| f.cfa = cfa.clone());
    let mf = if flats.is_empty() { None } else { Some(master_flat(&flats, mb.as_ref())?) };
    if optimize_dark && mb.is_none() && md.is_some() {
        log("no bias frames: dark scaling disabled (dark still contains bias)".into());
    }
    for (i, l) in lights.iter_mut().enumerate() {
        let k = match (&mb, &md) {
            (Some(b), Some(d)) if optimize_dark => { let k = dark_scale(l, b, d); log(format!("light {i}: dark scale k={k:.3}")); k }
            _ => 1.0,
        };
        calibrate_scaled(l, mb.as_ref(), md.as_ref(), mf.as_ref(), k)?;
        let p = auto_pedestal(l, 1e-4);
        if p > 0.0 { log(format!("light {i}: auto pedestal {:.0} DN", p * 65535.0)); }
    }
    match &cfa {
        Some(c) => {
            log(format!("debayering {} lights ({})", lights.len(), c.pattern));
            lights = lights.iter().map(|l| debayer(l, c)).collect::<R<_>>()?;
        }
        None if lights[0].channels == 1 => log("note: mono lights with no Bayer pattern; if this is a colour camera, pick its pattern".into()),
        None => {}
    }
    let rp = RegParams::default();
    let refs = detect_stars(lights.first().ok_or("no lights")?, rp.stars());
    log(format!("reference: {} stars", refs.len()));
    let mut aligned = vec![lights[0].clone()];
    for (i, l) in lights.iter().enumerate().skip(1) {
        match register(&refs, &detect_stars(l, rp.stars()), &rp) {
            Ok(r) => {
                let (dx, dy, rot, sc) = r.transform.describe(l.width, l.height);
                log(format!("frame {i}: dx={dx:.2} dy={dy:.2} rot={rot:.3}° scale={sc:.4}, {} stars matched, rms {:.2} px", r.matches, r.rms));
                aligned.push(warp(l, &r.transform, rp.interp));
            }
            Err(e) => log(format!("frame {i}: skipped ({e})")),
        }
    }
    log(format!("integrating {} frames", aligned.len()));
    integrate(&aligned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: u32) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 }
    }

    /// Rigid transform (rotation θ about the origin, then shift) as a homography.
    fn rigid(theta: f64, tx: f64, ty: f64) -> Transform {
        let (s, c) = theta.sin_cos();
        Transform { h: [c, -s, tx, s, c, ty, 0.0, 0.0, 1.0] }
    }
    fn id() -> Transform { Transform::identity() }

    /// Synthetic star field; stars fixed in reference coords, rendered through `t`'s inverse.
    fn field(t: &Transform, noise_seed: u32) -> Image {
        let (w, h) = (200, 160);
        let inv = t.inverse().unwrap();
        let mut img = Image::new(w, h, 1);
        let mut n = lcg(noise_seed);
        img.data.iter_mut().for_each(|v| *v = 0.1 + 0.002 * n());
        let mut s = lcg(7);
        for k in 0..30 {
            let (rx, ry) = (20.0 + s() * 160.0, 20.0 + s() * 120.0);
            let (x0, y0) = inv.apply(rx, ry);
            let amp = 0.3 + 0.02 * k as f32;
            for y in 0..h { for x in 0..w {
                let d2 = (x as f32 - x0).powi(2) + (y as f32 - y0).powi(2);
                if d2 < 36.0 { img.data[y * w + x] += amp * (-d2 / 3.0).exp(); }
            }}
        }
        img
    }

    #[test]
    fn registers_rigid_shift_and_rotation() {
        let truth = rigid(0.03, 4.5, -3.2);
        let refs = detect_stars(&field(&id(), 1), 200);
        let tgt = detect_stars(&field(&truth, 2), 200);
        let p = RegParams { model: Model::Rigid, ..Default::default() };
        let t = register(&refs, &tgt, &p).unwrap().transform;
        assert!((t.h[3] - truth.h[3]).abs() < 2e-3 && (t.h[0] - truth.h[0]).abs() < 1e-4, "{t:?}");
        assert!((t.h[2] - truth.h[2]).abs() < 0.3 && (t.h[5] - truth.h[5]).abs() < 0.3, "{t:?}");
    }

    /// Well-separated random stars (≥ 12 px apart, 10 px margin), in reference coords, brightest first.
    fn star_list(n: usize, w: f32, h: f32, seed: u32) -> Vec<Star> {
        let mut r = lcg(seed);
        let mut v: Vec<Star> = vec![];
        while v.len() < n {
            let (x, y) = (10.0 + r() * (w - 20.0), 10.0 + r() * (h - 20.0));
            if v.iter().all(|s| (s.x - x).hypot(s.y - y) >= 12.0) { v.push(Star { x, y, flux: 0.3 + 0.6 * r() }); }
        }
        v.sort_by(|a, b| b.flux.total_cmp(&a.flux));
        v
    }

    /// Render reference-coord stars into a target frame (σ ≈ 1.2 px Gaussians on a 0.1 sky).
    fn render(stars: &[Star], t: &Transform, w: usize, h: usize, seed: u32) -> Image {
        let inv = t.inverse().unwrap();
        let mut img = Image::new(w, h, 1);
        let mut n = lcg(seed);
        img.data.iter_mut().for_each(|v| *v = 0.1 + 0.002 * n());
        for s in stars {
            let (x0, y0) = inv.apply(s.x, s.y);
            let (xa, ya) = (x0.floor() as isize, y0.floor() as isize);
            for y in ya - 6..=ya + 6 { for x in xa - 6..=xa + 6 {
                if x < 0 || y < 0 || x >= w as isize || y >= h as isize { continue; }
                let d2 = (x as f32 - x0).powi(2) + (y as f32 - y0).powi(2);
                img.data[y as usize * w + x as usize] += s.flux * (-d2 / 3.0).exp();
            }}
        }
        img
    }

    /// RMS distance between `got` and `truth` mappings at the given target-frame points.
    fn map_err(got: &Transform, truth: &Transform, pts: &[(f32, f32)]) -> f32 {
        (pts.iter().map(|&(x, y)| { let (a, b) = (got.apply(x, y), truth.apply(x, y)); (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) }).sum::<f32>() / pts.len() as f32).sqrt()
    }

    /// Similarity about the frame centre: rotate θ, scale k, then shift.
    fn similarity(theta: f64, k: f64, dx: f64, dy: f64, w: f64, h: f64) -> Transform {
        let (s, c) = theta.sin_cos();
        let (cx, cy) = (w / 2.0, h / 2.0);
        let (a, b) = (k * c, k * s);
        Transform { h: [a, -b, cx + dx - (a * cx - b * cy), b, a, cy + dy - (b * cx + a * cy), 0.0, 0.0, 1.0] }
    }

    #[test]
    fn registers_meridian_flip_with_scale() {
        let (w, h) = (400, 300);
        let stars = star_list(150, w as f32, h as f32, 11);
        let truth = similarity(std::f64::consts::PI, 1.03, 12.5, -7.25, w as f64, h as f64);
        let refs = detect_stars(&render(&stars, &id(), w, h, 1), 200);
        let tgt = detect_stars(&render(&stars, &truth, w, h, 2), 200);
        let pts: Vec<(f32, f32)> = tgt.iter().map(|s| (s.x, s.y)).collect();
        for model in [Model::Similarity, Model::Projective] {
            let r = register(&refs, &tgt, &RegParams { model, ..Default::default() }).unwrap();
            let e = map_err(&r.transform, &truth, &pts);
            assert!(e < 0.1 && r.matches > 100 && r.rms < 0.2, "{model:?}: err {e} {r:?}");
            let (dx, dy, rot, sc) = r.transform.describe(w, h);
            assert!((dx - 12.5).abs() < 0.2 && (dy + 7.25).abs() < 0.2 && (rot.abs() - 180.0).abs() < 0.05 && (sc - 1.03).abs() < 1e-3, "{:?}", (dx, dy, rot, sc));
        }
    }

    #[test]
    fn projective_model_matters() {
        let (w, h) = (400, 300);
        let stars = star_list(150, w as f32, h as f32, 12);
        let mut truth = similarity(0.1, 1.0, 5.0, 3.0, w as f64, h as f64);
        (truth.h[6], truth.h[7]) = (6e-5, -4e-5); // ≈ 2.5 % perspective across the frame
        let refs = detect_stars(&render(&stars, &id(), w, h, 1), 200);
        let tgt = detect_stars(&render(&stars, &truth, w, h, 2), 200);
        let pts: Vec<(f32, f32)> = tgt.iter().map(|s| (s.x, s.y)).collect();
        let pr = register(&refs, &tgt, &RegParams::default()).unwrap();
        let t = pr.transform;
        assert!((t.h[6] - 6e-5).abs() < 5e-6 && (t.h[7] + 4e-5).abs() < 5e-6, "fell back to affine? {t:?}");
        assert!(map_err(&t, &truth, &pts) < 0.1 && pr.rms < 0.2, "{pr:?}");
        let af = register(&refs, &tgt, &RegParams { model: Model::Affine, ..Default::default() }).unwrap();
        assert!(af.rms > 3.0 * pr.rms || af.matches + 20 < pr.matches, "affine {af:?} vs projective {pr:?}");
    }

    #[test]
    fn robust_to_missing_extra_stars_and_partial_overlap() {
        let (w, h) = (1000.0, 700.0);
        let all = star_list(400, 2.0 * w, h, 21);
        // reference sees x ∈ [0, w); target sees x ∈ [0.4w, 1.4w) (60 % overlap), flipped 180°
        let truth = similarity(std::f64::consts::PI, 1.0, 0.4 * w as f64, 0.0, w as f64, h as f64);
        let inv = truth.inverse().unwrap();
        let mut r = lcg(5);
        let refs: Vec<Star> = all.iter().filter(|s| s.x < w).copied().collect();
        let keep: Vec<Star> = all.iter().filter(|s| s.x >= 0.4 * w && s.x < 1.4 * w && r() > 0.3).copied().collect(); // 30 % missing
        let mut tgt: Vec<Star> = keep.iter().map(|s| { let (x, y) = inv.apply(s.x, s.y); Star { x: x + 0.1 * (r() - 0.5), y: y + 0.1 * (r() - 0.5), flux: s.flux } }).collect();
        let extra = tgt.len() * 3 / 10; // 30 % spurious detections
        tgt.extend((0..extra).map(|_| Star { x: r() * w, y: r() * h, flux: 0.3 + 0.6 * r() }));
        tgt.sort_by(|a, b| b.flux.total_cmp(&a.flux));
        // check points inside the overlap (target x ∈ [0, 0.6w) maps into the reference)
        let pts: Vec<(f32, f32)> = (0..12).map(|i| (40.0 * i as f32 + 50.0, 50.0 * i as f32 + 60.0)).collect();
        for model in [Model::Rigid, Model::Similarity, Model::Affine, Model::Projective] {
            let reg = register(&refs, &tgt, &RegParams { model, ..Default::default() }).unwrap();
            assert!(map_err(&reg.transform, &truth, &pts) < 0.3 && reg.matches > 40, "{model:?} {reg:?}");
        }
        // mirror image: not a physical transform
        let mirrored: Vec<Star> = refs.iter().map(|s| Star { x: w - s.x, ..*s }).collect();
        assert!(register(&refs, &mirrored, &RegParams::default()).is_err());
        // unrelated field: clear, beginner-readable failure
        let e = register(&refs, &star_list(200, w, h, 99), &RegParams::default()).unwrap_err();
        assert!(e.contains("stars matched"), "{e}");
    }

    #[test]
    fn register_200_stars_is_fast() {
        let (w, h) = (2000.0, 1500.0);
        let all = star_list(260, w, h, 31);
        let truth = similarity(0.7, 0.97, 30.0, -20.0, w as f64, h as f64);
        let inv = truth.inverse().unwrap();
        let refs = all[..200].to_vec();
        let tgt: Vec<Star> = all[60..].iter().map(|s| { let (x, y) = inv.apply(s.x, s.y); Star { x, y, flux: s.flux } }).collect();
        let t0 = std::time::Instant::now();
        let reg = register(&refs, &tgt, &RegParams::default()).unwrap();
        let dt = t0.elapsed().as_secs_f32();
        eprintln!("register 200 vs 200: {:.1} ms, {} matches", dt * 1e3, reg.matches);
        assert!(reg.matches >= 100 && dt < 3.0, "{dt} s {reg:?}");
    }

    #[test]
    fn warp_lanczos_accurate_range_clipped_and_nan_outside() {
        let (w, h) = (120, 100);
        let f = |x: f64, y: f64| 0.5 + 0.3 * (x / 7.0).sin() * (y / 9.0).cos();
        let mut img = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { img.data[y * w + x] = f(x as f64, y as f64) as f32; } }
        let t = similarity(0.2, 1.02, 3.3, -2.7, w as f64, h as f64);
        let inv = t.inverse().unwrap();
        let out = warp(&img, &t, Interp::Lanczos3);
        let mut n = 0;
        for y in 0..h { for x in 0..w {
            let v = out.data[y * w + x];
            if !v.is_finite() { continue; }
            n += 1;
            let (sx, sy) = inv.apply(x as f32, y as f32);
            let want = f(sx as f64, sy as f64) as f32;
            assert!((v - want).abs() < 1e-3, "({x},{y}) {v} vs {want}");
        }}
        assert!(n > w * h / 2, "{n}");
        // hot pixel on black: ringing must never leave [0, 1]
        let mut hot = Image::new(w, h, 1);
        hot.data[50 * w + 60] = 1.0;
        for interp in [Interp::Bilinear, Interp::Bicubic, Interp::Lanczos3] {
            let o = warp(&hot, &rigid(0.0, 0.37, 0.61), interp);
            assert!(o.data.iter().filter(|v| v.is_finite()).all(|v| (0.0..=1.0).contains(v)), "{interp:?}");
            assert!(o.data.iter().any(|v| *v > 0.1), "{interp:?} lost the hot pixel");
        }
        // shifted 30 px right: the uncovered left strip (and kernel border) is NaN, interior finite
        let o = warp(&img, &rigid(0.0, 30.0, 0.0), Interp::Lanczos3);
        assert!((0..h).all(|y| (0..30).all(|x| o.data[y * w + x].is_nan())));
        assert!(o.data[50 * w + 60].is_finite());
    }

    #[test]
    fn warp_with_bigger_canvas() {
        let (w, h) = (100, 80);
        let f = |x: f64, y: f64| 0.4 + 0.2 * (x / 6.0).sin() * (y / 5.0).cos();
        let mut img = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { img.data[y * w + x] = f(x as f64, y as f64) as f32; } }
        let t = rigid(0.0, 7.25, 4.5); // target → reference
        let o = warp_with(&img, &t, None, 120, 90, &InterpOpts::default(), Interp::Lanczos3);
        assert_eq!((o.width, o.height, o.channels), (120, 90, 1));
        for y in 0..90 { for x in 0..120 {
            let v = o.data[y * 120 + x];
            let (sx, sy) = (x as f64 - 7.25, y as f64 - 4.5);
            let inside = sx.floor() >= 2.0 && sy.floor() >= 2.0 && sx.floor() + 3.0 <= (w - 1) as f64 && sy.floor() + 3.0 <= (h - 1) as f64; // Lanczos-3 footprint fully inside
            if inside { assert!((v as f64 - f(sx, sy)).abs() < 2e-3, "({x},{y}) {v}"); } else { assert!(v.is_nan(), "({x},{y}) uncovered must be NaN"); }
        }}
        // degenerate inputs never panic
        assert!(warp_with(&Image::new(0, 0, 1), &t, None, 4, 4, &InterpOpts::default(), Interp::Lanczos3).data.iter().all(|v| v.is_nan()));
        assert_eq!(warp_with(&img, &t, None, 0, 0, &InterpOpts::default(), Interp::Auto).data.len(), 0);
        let one = warp(&Image::new(1, 1, 3), &id(), Interp::CardinalQuintic);
        assert_eq!(one.data.len(), 3);
        let bad = InterpOpts { clamp: Some(7.0), ..Default::default() };
        assert!(warp_with(&img, &t, None, 120, 90, &bad, Interp::Lanczos5).data.iter().any(|v| v.is_finite()));
    }

    /// Doc Table 5: 512², 150 Gaussian stars FWHM 3 px on a constant background, rotated 1.5° about the centre,
    /// clamping 0.3. Truth is analytic. Returns rms error over the interior.
    fn table5_rms(interp: Interp, clamp: Option<f32>) -> f64 {
        let n = 512usize;
        let mut r = lcg(17);
        let st: Vec<(f64, f64, f64)> = (0..150).map(|_| (20.0 + r() as f64 * 472.0, 20.0 + r() as f64 * 472.0, 0.2 + 0.7 * r() as f64)).collect();
        let sig = 3.0 / 2.3548;
        let f = |x: f64, y: f64| 0.1 + st.iter().filter(|s| (s.0 - x).abs() < 8.0 && (s.1 - y).abs() < 8.0)
            .map(|s| s.2 * (-((s.0 - x).powi(2) + (s.1 - y).powi(2)) / (2.0 * sig * sig)).exp()).sum::<f64>();
        let mut img = Image::new(n, n, 1);
        for y in 0..n { for x in 0..n { img.data[y * n + x] = f(x as f64, y as f64) as f32; } }
        let t = similarity(1.5f64.to_radians(), 1.0, 0.0, 0.0, n as f64, n as f64);
        let o = warp_with(&img, &t, None, n, n, &InterpOpts { clamp, ..Default::default() }, interp);
        let inv = t.inverse().unwrap();
        let (mut s2, mut k) = (0.0, 0usize);
        for y in 30..n - 30 { for x in 30..n - 30 {
            let v = o.data[y * n + x];
            if !v.is_finite() { continue; }
            let (sx, sy) = inv.map(x as f64, y as f64);
            s2 += (v as f64 - f(sx, sy)).powi(2); k += 1;
        }}
        (s2 / k as f64).sqrt()
    }

    #[test]
    fn table5_rotation_accuracy() { crate::fftreg::small_pool(|| {
        // doc Table 5 rms (clamp 0.3); acceptance: same ordering and each within ±30 % of the doc after removing a
        // common factor (unknown star amplitudes), anchored on Lanczos-3
        let doc = [(Interp::Nearest, 4.9e-3), (Interp::Bilinear, 1.6e-3), (Interp::MitchellNetravali, 1.7e-3), (Interp::Bicubic, 4.5e-4),
                   (Interp::Lanczos3, 1.4e-4), (Interp::CardinalQuintic, 2.6e-5)];
        let got: Vec<f64> = doc.iter().map(|&(i, _)| table5_rms(i, Some(0.3))).collect();
        let k = got[4] / doc[4].1;
        for ((i, d), g) in doc.iter().zip(&got) { eprintln!("table5 {i:?}: ours {g:.2e} (÷{k:.2} = {:.2e}) doc {d:.1e}", g / k); }
        for w in got.windows(2) { assert!(w[0] > w[1] || (w[0] - w[1]).abs() < 0.3 * w[1], "ordering {got:?}"); }
        assert!(got[0] > got[1] && got[3] > got[4] && got[4] > got[5], "ordering {got:?}");
        for (j, ((i, d), g)) in doc.iter().zip(&got).enumerate() {
            if j == 0 { continue; } // nearest: dominated by the 0.5 px grid, depends on star amplitudes nonlinearly
            let r = g / k / d;
            assert!((0.5..=2.0).contains(&r), "{i:?}: ratio to doc {r:.2}");
        }
    })
    }

    #[test]
    fn table7_noise_preserved() { crate::fftreg::small_pool(|| {
        // pure Gaussian noise rotated 1.5°: kept noise σ_out/σ_in in % (doc Table 7, no clamping for Lanczos-3)
        let n = 512usize;
        let mut r = lcg(23);
        let mut img = Image::new(n, n, 1);
        for v in img.data.iter_mut() { *v = 0.5 + 0.05 * ((-2.0 * (r().max(1e-9)).ln()).sqrt() * (6.2831853 * r()).cos()); }
        let t = similarity(1.5f64.to_radians(), 1.0, 0.0, 0.0, n as f64, n as f64);
        let sd = |v: &[f32]| { let f: Vec<f64> = v.iter().filter(|x| x.is_finite()).map(|&x| x as f64).collect(); let m = f.iter().sum::<f64>() / f.len() as f64; (f.iter().map(|x| (x - m).powi(2)).sum::<f64>() / f.len() as f64).sqrt() };
        let s0 = sd(&img.data);
        let doc = [(Interp::Lanczos3, None, 89.2), (Interp::CardinalQuintic, Some(0.3), 92.0), (Interp::Bicubic, Some(0.3), 81.8), (Interp::Bilinear, None, 67.1), (Interp::MitchellNetravali, None, 54.6)];
        for (i, c, d) in doc {
            let o = warp_with(&img, &t, None, n, n, &InterpOpts { clamp: c, ..Default::default() }, i);
            let k = 100.0 * sd(&o.data) / s0;
            eprintln!("table7 {i:?}: {k:.1} % (doc {d})");
            assert!((k - d).abs() <= 1.5, "{i:?}: {k:.1} % vs doc {d}");
        }
    })
    }

    #[test]
    fn registration_edge_cases() {
        let s = |x: f32, y: f32| Star { x, y, flux: 1.0 };
        let few = [s(10.0, 10.0), s(50.0, 20.0)];
        for n in 0..=2 { assert!(register(&few[..n], &few[..n], &RegParams::default()).is_err(), "{n} stars"); }
        assert!(Transform { h: [1.0, 2.0, 0.0, 2.0, 4.0, 0.0, 0.0, 0.0, 1.0] }.inverse().is_none(), "singular");
        let mut t = similarity(0.4, 1.05, 7.0, -3.0, 200.0, 100.0);
        (t.h[6], t.h[7]) = (1e-4, -5e-5);
        let inv = t.inverse().unwrap();
        for (x, y) in [(0.0, 0.0), (123.4, 56.7), (199.0, 99.0)] {
            let (u, v) = t.apply(x, y);
            let (a, b) = inv.apply(u, v);
            assert!((a - x).abs() < 1e-3 && (b - y).abs() < 1e-3, "({x},{y}) -> ({a},{b})");
        }
        assert_eq!(RegParams { max_stars: 0, ..Default::default() }.stars(), 200, "0 = auto = default");
    }

    #[test]
    fn warp_nan_and_horizon_stay_local() {
        let (w, h) = (60, 50);
        let mut img = Image::new(w, h, 1);
        img.data.iter_mut().for_each(|v| *v = 0.1);
        for y in 20..30 { for x in 20..30 { img.data[y * w + x] += 0.5 * (-((x as f32 - 25.0).powi(2) + (y as f32 - 25.0).powi(2)) / 3.0).exp(); } }
        img.data[25 * w + 27] = f32::NAN; // bad pixel next to the star
        let o = warp(&img, &rigid(0.0, 0.3, 0.4), Interp::Lanczos3);
        // non-finite only within the 6×6 footprint of the NaN (shifted by < 1 px)
        for y in 0..h { for x in 0..w {
            let far = (x as i32 - 27).abs() > 4 || (y as i32 - 25).abs() > 4;
            let border = x < 3 || y < 3 || x + 4 > w || y + 4 > h;
            if far && !border { assert!(o.data[y * w + x].is_finite(), "({x},{y}) poisoned"); }
        }}
        assert!(o.data[25 * w + 27].is_nan() || o.data[26 * w + 27].is_nan(), "NaN must not be clamped away");
        // horizon through the frame: pixels behind it (w ≤ 0) are NaN, not mirrored ghosts
        // inverse with w = 1 − x/30: for x ∈ (30, 50) it maps to positive in-frame coords (a ghost without the w check)
        let inv = Transform { h: [1.0, 0.0, -50.0, 0.0, 1.0, -40.0, -1.0 / 30.0, 0.0, 1.0] };
        let o = warp(&img, &inv.inverse().unwrap(), Interp::Bilinear);
        let (gx, gy) = inv.apply(40.0, 25.0);
        assert!(gx > 0.0 && gy > 0.0 && gx < w as f32 && gy < h as f32, "test must land the ghost in-frame: {gx},{gy}");
        assert!((31..50).all(|x| o.data[25 * w + x].is_nan()), "ghost behind the horizon");
    }

    #[test]
    fn stack_end_to_end_aligns_to_reference() {
        let id = id();
        let lights = vec![
            field(&id, 1),
            field(&rigid(0.02, 3.3, -2.1), 2),
            field(&rigid(-0.015, -4.0, 1.7), 3),
        ];
        let reference = detect_stars(&lights[0], 10);
        let out = stack(lights, vec![], vec![], vec![], None, &mut |_| {}).unwrap();
        let got = detect_stars(&out, 10);
        for r in &reference {
            let d = got.iter().map(|g| (g.x - r.x).hypot(g.y - r.y)).fold(f32::MAX, f32::min);
            assert!(d < 0.3, "star at ({},{}) off by {d}", r.x, r.y);
        }
        // peaks not smeared: brightest star keeps most of its peak
        let peak = |img: &Image, s: &Star| img.data[s.y.round() as usize * img.width + s.x.round() as usize];
        let ref_img = field(&id, 1);
        assert!(peak(&out, &got[0]) > 0.8 * peak(&ref_img, &reference[0]));
    }

    /// Mosaic an RGB-ish field: R = field, G = 0.6*field, B = 0.3*field, sampled through RGGB.
    fn mosaic(gray: &Image) -> Image {
        let cfa = Cfa::bayer("RGGB").unwrap();
        let mut m = gray.clone();
        let w = m.width;
        for (i, v) in m.data.iter_mut().enumerate() {
            *v *= match cfa.at(i % w, i / w) { b'R' => 1.0, b'G' => 0.6, _ => 0.3 };
        }
        m.cfa = Some(cfa);
        m
    }

    #[test]
    fn stack_osc_debayers_then_aligns() {
        let id = id();
        let lights = vec![
            mosaic(&field(&id, 1)),
            mosaic(&field(&rigid(0.02, 3.3, -2.1), 2)),
            mosaic(&field(&rigid(-0.015, -4.0, 1.7), 3)),
        ];
        let out = stack(lights, vec![], vec![], vec![], None, &mut |_| {}).unwrap();
        assert_eq!((out.channels, out.cfa.clone()), (3, None));
        let reference = detect_stars(&field(&id, 1), 10);
        let got = detect_stars(&out, 10);
        for r in &reference {
            let d = got.iter().map(|g| (g.x - r.x).hypot(g.y - r.y)).fold(f32::MAX, f32::min);
            assert!(d < 0.5, "star at ({},{}) off by {d}", r.x, r.y);
        }
        // colour preserved: background R:G:B ≈ 1 : 0.6 : 0.3
        let med = |c| median(out.plane(c));
        assert!((med(1) / med(0) - 0.6).abs() < 0.02 && (med(2) / med(0) - 0.3).abs() < 0.02, "{} {} {}", med(0), med(1), med(2));
    }

    #[test]
    fn stack_override_debayers_headerless_lights() {
        let mut l = mosaic(&field(&rigid(0.0, 0.0, 0.0), 1));
        l.cfa = None;
        let out = stack(vec![l], vec![], vec![], vec![], Some(&Cfa::bayer("RGGB").unwrap()), &mut |_| {}).unwrap();
        assert_eq!(out.channels, 3);
        assert!((median(out.plane(2)) / median(out.plane(0)) - 0.3).abs() < 0.02);
    }

    #[test]
    fn stack_rejects_mixed_mosaic_and_mono() {
        let a = mosaic(&Image { data: vec![0.5; 64], ..Image::new(8, 8, 1) });
        let b = Image { data: vec![0.5; 64], ..Image::new(8, 8, 1) };
        assert!(stack(vec![a, b], vec![], vec![], vec![], None, &mut |_| {}).is_err());
    }

    #[test]
    fn master_flat_normalizes_per_cfa_colour() {
        // Reddish flat panel: R sites 0.8, G 0.4, B 0.2 -> each colour normalizes to 1.
        let f = mosaic(&Image { data: vec![0.8; 16], ..Image::new(4, 4, 1) });
        let mf = master_flat(&[f], None).unwrap();
        assert!(mf.data.iter().all(|v| (v - 1.0).abs() < 1e-5), "{:?}", mf.data);
    }

    #[test]
    fn winsorized_mean_rejects_and_terminates() {
        let mut v = vec![1.0, 1.01, 0.99, 1.0, 1.02, 0.98, 1.0, 5.0];
        assert!((winsorized_mean(&mut v, 3.0, 3.0) - 1.0).abs() < 0.01);
        let mut same = vec![0.5; 10];
        assert_eq!(winsorized_mean(&mut same, 3.0, 3.0), 0.5); // σ=0 must not hang
        let mut spike = vec![0.5; 20];
        spike.push(1.0); // identical + one outlier: geometric σ shrink case
        assert!((winsorized_mean(&mut spike, 3.0, 3.0) - 0.5).abs() < 1e-6);
        let mut few = vec![0.1, 0.2, 9.0];
        assert_eq!(winsorized_mean(&mut few, 3.0, 3.0), 0.2); // N≤3 → median
    }

    /// Dark current pattern: smooth + hot pixels, deterministic.
    fn dark_pattern(w: usize, h: usize) -> Vec<f32> {
        let mut r = lcg(11);
        (0..w * h).map(|i| 0.01 * r() + if i % 37 == 0 { 0.2 } else { 0.0 }).collect()
    }

    #[test]
    fn dark_scale_finds_exposure_ratio() {
        let (w, h) = (64, 64);
        let dc = dark_pattern(w, h);
        let bias = Image { data: vec![0.05; w * h], ..Image::new(w, h, 1) };
        let dark = Image { data: dc.clone(), ..Image::new(w, h, 1) }; // bias-subtracted master dark
        let mut n = lcg(3);
        for (ratio, cfa) in [(0.5f32, None), (1.0, None), (0.5, Some(Cfa::bayer("RGGB").unwrap()))] {
            let light = Image { data: (0..w * h).map(|i| 0.05 + 0.2 + ratio * dc[i] + 0.0005 * n()).collect(), cfa, ..Image::new(w, h, 1) };
            let k = dark_scale(&light, &bias, &dark);
            assert!((k - ratio).abs() < 0.05, "ratio {ratio}: k={k}");
        }
    }

    #[test]
    fn dark_scale_realistic_noise() {
        // Weak dense dark pattern, a noisy master dark, ~0.5% hot pixels, light noise ≈10× the pattern.
        let (w, h) = (256, 256);
        let mut r = lcg(21);
        let mut g = move || { let s: f32 = (0..6).map(|_| r()).sum(); s - 3.0 }; // ≈N(0, 0.5²·2)
        let truth: Vec<f32> = (0..w * h).map(|i| 0.0002 * g() + if i % 199 == 0 { 0.1 } else { 0.0 }).collect();
        let dark = Image { data: truth.iter().map(|t| t + 0.0002 * g()).collect(), ..Image::new(w, h, 1) };
        let bias = Image { data: vec![0.02; w * h], ..Image::new(w, h, 1) };
        for ratio in [1.0f32, 0.5] {
            let light = Image { data: truth.iter().map(|t| 0.02 + 0.1 + ratio * t + 0.002 * g()).collect(), ..Image::new(w, h, 1) };
            let k = dark_scale(&light, &bias, &dark);
            assert!((k - ratio).abs() < 0.08, "ratio {ratio}: k={k}");
            let mut cal = light.clone();
            calibrate_scaled(&mut cal, Some(&bias), Some(&dark), None, k).unwrap();
            let (m, s) = median_sigma(&cal.data);
            let worst = (0..w * h).step_by(199).map(|i| (cal.data[i] - m).abs()).fold(0.0f32, f32::max);
            assert!(worst < 6.0 * s, "ratio {ratio}: hot pixel residual {worst} vs σ {s}");
        }
    }

    #[test]
    fn stack_full_calibration_osc_end_to_end() {
        // Physical model per mosaic pixel: raw = bias + t·dark + vignette·colour·scene + noise.
        let id = id();
        let (w, h) = (200, 160);
        let cfa = Cfa::bayer("RGGB").unwrap();
        let colour = |x: usize, y: usize| match cfa.at(x, y) { b'R' => 1.0, b'G' => 0.6, _ => 0.3 };
        let vig = |x: usize, y: usize| { let (dx, dy) = (x as f32 / w as f32 - 0.5, y as f32 / h as f32 - 0.5); 1.0 - 0.6 * (dx * dx + dy * dy) };
        let dc: Vec<f32> = (0..w * h).map(|i| if i % 211 == 0 { 0.15 } else { 0.002 }).collect();
        let mut nz = lcg(77);
        let mut frame = |scene: &dyn Fn(usize, usize) -> f32, t: f32, osc: bool| {
            let mut img = Image::new(w, h, 1);
            for y in 0..h { for x in 0..w {
                let i = y * w + x;
                img.data[i] = 0.05 + t * dc[i] + vig(x, y) * colour(x, y) * scene(x, y) + 0.0005 * nz();
            }}
            if osc { img.cfa = Some(cfa.clone()); }
            img
        };
        let bias: Vec<Image> = (0..5).map(|_| frame(&|_, _| 0.0, 0.0, false)).collect();
        let darks: Vec<Image> = (0..5).map(|_| frame(&|_, _| 0.0, 1.0, false)).collect();
        let flats: Vec<Image> = (0..5).map(|k| { let b = 0.4 + 0.02 * k as f32; frame(&move |_, _| b, 0.0, false) }).collect();
        let shifts = [id, rigid(0.01, 2.5, -1.5), rigid(-0.01, -2.0, 1.0)];
        let lights: Vec<Image> = shifts.iter().enumerate().map(|(k, t)| {
            let f = field(t, 100 + k as u32);
            frame(&move |x, y| f.data[y * w + x], 0.5, true) // half-exposure darks → k≈0.5
        }).collect();
        let mut logs = vec![];
        let out = stack(lights, bias, darks, flats, None, &mut |s| logs.push(s)).unwrap();
        assert_eq!(out.channels, 3);
        for l in logs.iter().filter(|l| l.contains("dark scale")) {
            let k: f32 = l.rsplit('=').next().unwrap().parse().unwrap();
            assert!((k - 0.5).abs() < 0.1, "{l}");
        }
        // Flat-fielded: background uniform across the field despite vignetting; colour removed by flat.
        let n = w * h;
        for c in 0..3 {
            let p = &out.data[c * n..(c + 1) * n];
            let (centre, corner) = (p[(h / 2) * w + w / 2 - 20], p[12 * w + 12]);
            let bg = median(p);
            let _ = centre;
            // scene bg 0.1 × colour (1, 0.6, 0.3), vignette removed by the mean-1 flat
            let want = 0.1 * [1.0, 0.6, 0.3][c] * 0.95;
            assert!((corner - bg).abs() < 0.002 && (bg - want).abs() < 0.2 * want, "c{c}: corner {corner} bg {bg} want≈{want}");
        }
        let ref_stars = detect_stars(&field(&id, 100), 8);
        let got = detect_stars(&out, 8);
        for r in &ref_stars {
            let d = got.iter().map(|g| (g.x - r.x).hypot(g.y - r.y)).fold(f32::MAX, f32::min);
            assert!(d < 0.5, "star off by {d}");
        }
    }

    #[test]
    fn no_bias_means_no_dark_scaling() {
        let (w, h) = (16, 16);
        let dark = Image { data: dark_pattern(w, h), ..Image::new(w, h, 1) };
        let light = Image { data: dark.data.iter().map(|d| 0.3 + 0.5 * d).collect(), ..Image::new(w, h, 1) };
        let mut logs = vec![];
        let out = stack(vec![light.clone()], vec![], vec![dark.clone()], vec![], None, &mut |s| logs.push(s)).unwrap();
        assert!(logs.iter().any(|l| l.contains("dark scaling disabled")));
        // k = 1 exactly: light − dark
        assert!((out.data[0] - (light.data[0] - dark.data[0])).abs() < 1e-6);
    }

    #[test]
    fn flat_preserves_light_brightness() {
        // Vignetted flat with mean ≈ 0.3; light = 0.4 × same vignette. Calibrated light ≈ 0.4 × mean(vignette)/mean ⇒ flat field, mean brightness kept.
        let (w, h) = (16, 16);
        let vig: Vec<f32> = (0..w * h).map(|i| 0.8 + 0.4 * ((i % w) as f32 / w as f32)).collect();
        let mean_v = vig.iter().sum::<f32>() / vig.len() as f32;
        let flats: Vec<Image> = (0..5).map(|k| Image { data: vig.iter().map(|v| 0.3 / mean_v * v * (1.0 + 0.01 * k as f32)).collect(), ..Image::new(w, h, 1) }).collect();
        let light = Image { data: vig.iter().map(|v| 0.4 * v).collect(), ..Image::new(w, h, 1) };
        let out = stack(vec![light], vec![], vec![], flats, None, &mut |_| {}).unwrap();
        let target = 0.4 * mean_v;
        assert!(out.data.iter().all(|v| (v - target).abs() < 1e-3), "{} vs {target}", out.data[0]);
    }

    #[test]
    fn pedestal_in_and_auto_out() {
        let (w, h) = (10, 10);
        // Input pedestal is subtracted before bias.
        let mut l = Image { data: vec![0.3; w * h], pedestal: 100.0 / 65535.0, ..Image::new(w, h, 1) };
        calibrate(&mut l, None, None, None).unwrap();
        assert!((l.data[0] - (0.3 - 100.0 / 65535.0)).abs() < 1e-7 && l.pedestal == 0.0);
        // Auto pedestal lifts a frame with many negatives, leaves a positive frame alone.
        let mut neg = Image { data: (0..w * h).map(|i| -0.001 + 0.0001 * i as f32).collect(), ..Image::new(w, h, 1) };
        let p = auto_pedestal(&mut neg, 1e-4);
        assert!(p > 0.0 && neg.data.iter().all(|v| *v > 0.0) && neg.pedestal == p);
        let mut pos = Image { data: vec![0.2; w * h], ..Image::new(w, h, 1) };
        assert_eq!(auto_pedestal(&mut pos, 1e-4), 0.0);
    }

    #[test]
    fn weighted_integration() {
        let mk = |v: f32| Image { data: vec![v; 16], ..Image::new(4, 4, 1) };
        let frames = vec![mk(0.5), mk(0.5), mk(0.5), mk(0.5)];
        // equal weights == plain integrate
        assert_eq!(integrate_weighted(&frames, &[1.0; 4], &[1.0; 4]).unwrap(), integrate(&frames).unwrap());
        // per-pixel weighted mean of survivors: two values, weights 3:1
        let mut a = mk(0.5); a.data[5] = 0.6;
        let b = mk(0.5);
        let out = integrate_weighted(&[a, b], &[3.0, 1.0], &[1.0, 1.0]).unwrap();
        assert!((out.data[5] - 0.575).abs() < 1e-6, "{}", out.data[5]);
        // transparency: a frame at half signal is rescaled to the reference before combining
        let r = Image { data: (0..16).map(|i| 0.1 + 0.01 * i as f32).collect(), ..Image::new(4, 4, 1) };
        let half = Image { data: r.data.iter().map(|v| 0.5 * v).collect(), ..r.clone() };
        let out = integrate_weighted(&[r.clone(), half], &[1.0, 0.25], &[1.0, 0.5]).unwrap();
        assert!(out.data.iter().zip(&r.data).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn integration_rejects_outlier() {
        let mut frames: Vec<Image> = (0..6).map(|k| {
            let mut i = Image::new(4, 4, 1);
            i.data.iter_mut().for_each(|v| *v = 0.5 + 0.001 * k as f32);
            i
        }).collect();
        frames[3].data[5] = 1.0; // cosmic ray
        let out = integrate(&frames).unwrap();
        assert!((out.data[5] - out.data[4]).abs() < 1e-3, "{} vs {}", out.data[5], out.data[4]);
    }

    #[test]
    fn calibration_removes_bias_and_flat() {
        let mut light = Image::new(2, 1, 1);
        light.data = vec![0.1 + 0.4 * 0.5, 0.1 + 0.4 * 1.5];
        let bias = Image { data: vec![0.1, 0.1], ..light.clone() };
        let flat = Image { data: vec![0.5, 1.5], ..light.clone() };
        calibrate(&mut light, Some(&bias), None, Some(&flat)).unwrap();
        assert!(light.data.iter().all(|v| (v - 0.4).abs() < 1e-6), "{:?}", light.data);
    }
}
