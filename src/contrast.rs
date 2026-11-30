//! Local contrast and finishing tools (Finish step): LocalHistogramEqualization (CLAHE), HDRMultiscaleTransform,
//! UnsharpMask, hue-curve saturation (ColorSaturation), ExponentialTransformation (PIP only) and parametric
//! Convolution. LHE follows its PixInsight doc (CLAHE; contrast limit = maximum slope of the transfer curve, 1 = no
//! change; amount = linear blend; 8/10/12-bit histogram; circular or square window). UnsharpMask, ExponentialTransformation,
//! Convolution and HDRMT's midtones/inverted rules are [oracle]-exact; the LHE clip law and the HDRMT core law are
//! design choices with measured divergence (research/oracle/contrast.md). See SPEC.md "Local contrast and sharpening".
//! All functions return a new image, keep NaN (no data) pixels as they are and work on CIE L* for RGB unless told not to.
use crate::{color::{self, lab_to_rgb, rgb_to_lab}, deconv::{psf_kernel, Psf}, denoise::mirror, median, process::mtf, progress::Progress, Image};
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

type R<T> = Result<T, String>;

/// Runs `f` on the work plane(s): CIE L*/100 for RGB when `lightness` (a*, b* kept, so hue and chroma stay), else
/// every channel plane on its own. Pixels whose work value `f` leaves unchanged keep their exact RGB (no Lab
/// round-trip drift); NaN pixels stay NaN.
fn on_planes(img: &Image, lightness: bool, f: impl Fn(&[f32]) -> R<Vec<f32>>) -> R<Image> {
    let n = img.width * img.height;
    if n == 0 || img.channels == 0 || img.data.len() != n * img.channels { return Err("empty or malformed image".into()); }
    let mut out = img.clone();
    if lightness && img.channels == 3 {
        let lab: Vec<[f32; 3]> = (0..n).into_par_iter().map(|i| {
            let (r, g, b) = (img.data[i], img.data[n + i], img.data[2 * n + i]);
            if r.is_finite() && g.is_finite() && b.is_finite() { let v = rgb_to_lab(r, g, b); [(v[0] / 100.0) as f32, v[1] as f32, v[2] as f32] } else { [f32::NAN; 3] }
        }).collect();
        let l: Vec<f32> = lab.iter().map(|v| v[0]).collect();
        let l2 = f(&l)?;
        let (r, rest) = out.data.split_at_mut(n);
        let (g, b) = rest.split_at_mut(n);
        r.par_iter_mut().zip(g.par_iter_mut()).zip(b.par_iter_mut()).enumerate().for_each(|(i, ((r, g), b))| {
            if !l2[i].is_finite() || l2[i] == l[i] { return; }
            let o = lab_to_rgb((l2[i] as f64 * 100.0).clamp(0.0, 100.0), lab[i][1] as f64, lab[i][2] as f64);
            (*r, *g, *b) = (o[0], o[1], o[2]);
        });
    } else {
        for c in 0..img.channels {
            let o = f(img.plane(c))?;
            out.data[c * n..(c + 1) * n].copy_from_slice(&o);
        }
    }
    Ok(out)
}

/// Separable convolution, mirrored (half-sample symmetric) borders; NaN samples carry no weight.
/// ponytail: same loop as denoise's private `sep_conv`; share it if a third user appears.
fn sep_conv(p: &[f32], w: usize, h: usize, kx: &[(isize, f32)], ky: &[(isize, f32)]) -> Vec<f32> {
    let pass = |src: &[f32], horiz: bool, taps: &[(isize, f32)]| {
        let mut out = vec![0.0f32; w * h];
        out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
            for x in 0..w {
                let (mut s, mut ws) = (0.0f32, 0.0f32);
                for &(d, k) in taps {
                    let v = if horiz { src[y * w + mirror(x as isize + d, w)] } else { src[mirror(y as isize + d, h) * w + x] };
                    if v.is_finite() { s += k * v; ws += k; }
                }
                o[x] = if ws > 0.0 { s / ws } else { f32::NAN };
            }
        });
        out
    };
    pass(&pass(p, true, kx), false, ky)
}

// ---------------------------------------------------------------------------------------------------------------
// LocalHistogramEqualization

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LheParams {
    /// Window radius in px (doc: 32–128 typical).
    pub radius: usize,
    /// Contrast limit = maximum slope of the transfer curve (doc); 1 = no change.
    pub slope_limit: f32,
    /// Blend with the original: out = (1 − amount)·x + amount·equalised (doc).
    pub amount: f32,
    /// Histogram resolution: 8, 10 or 12 bit.
    pub bins_bits: u8,
    /// Disc window (doc default) or square.
    pub circular: bool,
}

impl Default for LheParams {
    /// PixInsight 1.9.6 defaults (process-parameters.md).
    fn default() -> Self { Self { radius: 64, slope_limit: 2.0, amount: 1.0, bins_bits: 8, circular: true } }
}

/// CLAHE with a per-pixel sliding window (doc: "works on individual pixels"). For each pixel the window histogram
/// (in-image, non-NaN pixels only; x quantised to ⌊x·(B−1)⌋, [oracle]) is clipped at slope·N/B counts per bin and the
/// clipped excess is redistributed by water-filling, h' = min(h + δ, limit) with Σh' = N (design choice: under it a
/// limit of 1 reproduces PixInsight's quantised identity exactly). Output = clipped CDF below the pixel's bin / N ·
/// B/(B−1). Measured against PixInsight for slope > 1: within ~4e-3 to ~1e-2 (research/oracle/contrast.md).
/// RGB works on L*; mono per plane.
pub fn local_hist_eq(img: &Image, p: &LheParams, progress: &Progress) -> R<Image> {
    if p.radius == 0 || p.radius > 1024 { return Err("LHE radius must be 1–1024 px".into()); }
    if !(p.slope_limit.is_finite() && p.slope_limit >= 1.0) { return Err("LHE contrast limit must be ≥ 1".into()); }
    if !(0.0..=1.0).contains(&p.amount) { return Err("LHE amount must be 0–1".into()); }
    if ![8, 10, 12].contains(&p.bins_bits) { return Err("LHE histogram resolution must be 8, 10 or 12 bit".into()); }
    let planes = if img.channels == 3 { 1 } else { img.channels.max(1) };
    let done = AtomicUsize::new(0);
    on_planes(img, true, |pl| lhe_plane(pl, img.width, img.height, p, progress, &done, planes * img.height))
}

fn lhe_plane(v: &[f32], w: usize, h: usize, p: &LheParams, progress: &Progress, done: &AtomicUsize, total: usize) -> R<Vec<f32>> {
    let nb = 1usize << p.bins_bits;
    let bf = nb as f32;
    const NODATA: u16 = u16::MAX;
    // [oracle]: at contrast limit 1 PixInsight returns ⌊x·(B−1)⌋/(B−1), i.e. floor quantisation to B−1 steps
    let q: Vec<u16> = v.iter().map(|&x| if x.is_finite() { (x.clamp(0.0, 1.0) * (bf - 1.0)) as u16 } else { NODATA }).collect();
    let r = p.radius as isize;
    let half: Vec<isize> = (-r..=r).map(|dy| if p.circular { (((r * r - dy * dy) as f64).sqrt().floor()) as isize } else { r }).collect();
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().try_for_each(|(y, o)| -> R<()> {
        progress.check()?;
        // (row offset, half-width) of the window rows inside the image
        let rows: Vec<(usize, isize)> = (-r..=r).filter_map(|dy| {
            let yy = y as isize + dy;
            (yy >= 0 && yy < h as isize).then(|| (yy as usize * w, half[(dy + r) as usize]))
        }).collect();
        let mut hist = vec![0u32; nb];
        let mut n = 0u32;
        for &(row, d) in &rows {
            for xx in 0..=(d as usize).min(w - 1) { let b = q[row + xx]; if b != NODATA { hist[b as usize] += 1; n += 1; } }
        }
        for x in 0..w {
            let i = y * w + x;
            o[x] = if q[i] == NODATA { v[i] } else {
                let t = clahe_transfer(&hist, n, q[i] as usize, p.slope_limit);
                (1.0 - p.amount) * v[i] + p.amount * t
            };
            if x + 1 == w { break; }
            for &(row, d) in &rows {
                let xo = x as isize - d;
                if xo >= 0 { let b = q[row + xo as usize]; if b != NODATA { hist[b as usize] -= 1; n -= 1; } }
                let xn = x as isize + 1 + d;
                if xn < w as isize { let b = q[row + xn as usize]; if b != NODATA { hist[b as usize] += 1; n += 1; } }
            }
        }
        let k = done.fetch_add(1, Ordering::Relaxed);
        if k % 32 == 0 { progress.set(k as f32 / total as f32, "local histogram equalization"); }
        Ok(())
    })?;
    Ok(out)
}

/// Clipped, water-filled CDF below bin `q`, over N, scaled by B/(B−1) so a flat histogram maps bin q to q/(B−1).
/// Newton on the concave piecewise-linear
/// g(δ) = Σ min(h + δ, limit) starts below the root and lands on it in a few steps.
fn clahe_transfer(hist: &[u32], n: u32, q: usize, slope: f32) -> f32 {
    let nf = n as f32;
    let lim = slope * nf / hist.len() as f32;
    let fill = |d: f32| hist.iter().fold((0.0f32, 0u32), |(g, k), &c| { let v = c as f32 + d; if v < lim { (g + v, k + 1) } else { (g + lim, k) } });
    let mut d = 0.0f32;
    let (mut g, mut k) = fill(0.0);
    for _ in 0..32 {
        if nf - g <= 1e-5 * nf || k == 0 { break; }
        d += (nf - g) / k as f32;
        (g, k) = fill(d);
    }
    let c = |x: u32| (x as f32 + d).min(lim);
    let b = hist.len() as f32;
    (hist[..q].iter().map(|&x| c(x)).sum::<f32>() / nf * b / (b - 1.0)).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------------------------------------------
// HDRMultiscaleTransform

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Midtones { None, Auto, Manual(f32) }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrmtParams {
    /// Wavelet layers n: structures up to 2^(n−1) px are kept, larger ones are compressed.
    pub layers: usize,
    pub iterations: usize,
    /// Odd iterations work on the inverted image, so dark structures are treated too.
    pub inverted: bool,
    /// Extra compression gain, 0–1.
    pub overdrive: f32,
    /// Weight the change by the original lightness (bright areas change most).
    pub lightness_mask: bool,
    pub midtones: Midtones,
    /// RGB: work on CIE L* (colour kept). Off: every channel on its own.
    pub to_lightness: bool,
}

impl Default for HdrmtParams {
    /// PixInsight 1.9.6 defaults (6 layers, 1 iteration, inverted, overdrive 0, no mask, automatic midtones), except
    /// `to_lightness` on (design choice: colour is kept).
    fn default() -> Self { Self { layers: 6, iterations: 1, inverted: true, overdrive: 0.0, lightness_mask: false, midtones: Midtones::Auto, to_lightness: true } }
}

/// HDR wavelet compression. Design choice: PixInsight's core law is unresolved after three oracle rounds
/// (research/oracle/contrast.md), and flattening the whole large-scale residual removed 43 % of Rosette's local contrast.
/// Per iteration: R = B3-spline starlet residual after `layers` à trous smoothings (kernel [1,4,6,4,1]/16, holes 2^j,
/// mirrored borders); above its 90th percentile t, R is compressed to t + (R − t)·0.5·(1 − overdrive) and the
/// difference is taken off x, so only the brightest large structures (cores) are compressed and every detail layer
/// stays. Rescaled linearly to [0,1] only if it left that range. Odd iterations with `inverted` work on 1 − x (so one
/// iteration is unaffected, [oracle]). Then the optional lightness mask x0 + (x − x0)·x0, then midtones: Auto maps the
/// result's median back to the input median with a midtones transfer function ([oracle], 1e-7); Manual(m) applies mtf(m).
pub fn hdrmt(img: &Image, p: &HdrmtParams, progress: &Progress) -> R<Image> {
    if !(1..=10).contains(&p.layers) { return Err("HDRMT layers must be 1–10".into()); }
    if !(1..=32).contains(&p.iterations) { return Err("HDRMT iterations must be 1–32".into()); }
    if !(0.0..=1.0).contains(&p.overdrive) { return Err("HDRMT overdrive must be 0–1".into()); }
    if let Midtones::Manual(m) = p.midtones { if !(m > 0.0 && m < 1.0) { return Err("HDRMT midtones balance must be in (0,1)".into()); } }
    on_planes(img, p.to_lightness, |pl| hdrmt_plane(pl, img.width, img.height, p, progress))
}

/// HDRMT highlight knee: quantile of the large-scale residual above which it is compressed, and the slope kept above it
/// (design choice, tuned so Rosette/M101 local contrast drops ≤ 10 % at defaults; see SPEC).
const KNEE_Q: f32 = 0.9;
const KNEE_SLOPE: f32 = 0.5;

fn hdrmt_plane(x0: &[f32], w: usize, h: usize, p: &HdrmtParams, progress: &Progress) -> R<Vec<f32>> {
    let mut x = x0.to_vec();
    for it in 0..p.iterations {
        let inv = p.inverted && it % 2 == 1;
        if inv { x.par_iter_mut().for_each(|v| *v = 1.0 - *v); }
        let mut res = x.clone();
        for j in 0..p.layers {
            progress.check()?;
            progress.set((it * p.layers + j) as f32 / (p.iterations * p.layers) as f32, "HDR multiscale transform");
            let s = 1isize << j;
            let taps = [(-2 * s, 0.0625), (-s, 0.25), (0, 0.375), (s, 0.25), (2 * s, 0.0625)];
            res = sep_conv(&res, w, h, &taps, &taps);
        }
        let mut fin: Vec<f32> = res.iter().copied().filter(|v| v.is_finite()).collect();
        if fin.is_empty() { return Ok(x0.to_vec()); }
        // knee = KNEE_Q quantile of the large-scale residual: only the brightest large structures are compressed
        let k = ((fin.len() - 1) as f32 * KNEE_Q) as usize;
        let t = *fin.select_nth_unstable_by(k, f32::total_cmp).1;
        let c = KNEE_SLOPE * (1.0 - p.overdrive);
        x.par_iter_mut().zip(&res).for_each(|(v, &r)| if r > t { *v -= (r - t) * (1.0 - c) });
        let (lo, hi) = x.iter().filter(|v| v.is_finite()).fold((0.0f32, 1.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        if lo < 0.0 || hi > 1.0 { x.par_iter_mut().for_each(|v| *v = (*v - lo) / (hi - lo)); }
        if inv { x.par_iter_mut().for_each(|v| *v = 1.0 - *v); }
    }
    if p.lightness_mask { x.par_iter_mut().zip(x0).for_each(|(v, &o)| *v = o + (*v - o) * o.clamp(0.0, 1.0)); }
    let m = match p.midtones {
        Midtones::None => None,
        Midtones::Manual(m) => Some(m),
        Midtones::Auto => {
            let (a, b) = (median(&x).clamp(1e-6, 1.0 - 1e-6), median(x0).clamp(1e-6, 1.0 - 1e-6));
            // mtf(m, a) = b  ⇔  m = a(b − 1) / (2ab − a − b)
            (a.is_finite() && b.is_finite()).then(|| (a * (b - 1.0) / (2.0 * a * b - a - b)).clamp(1e-6, 1.0 - 1e-6))
        }
    };
    if let Some(m) = m { x.par_iter_mut().for_each(|v| if v.is_finite() { *v = mtf(m, *v) }); }
    Ok(x)
}

// ---------------------------------------------------------------------------------------------------------------
// UnsharpMask

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UsmParams { pub sigma: f32, pub amount: f32, /** RGB: sharpen L* only */ pub luminance: bool }

impl Default for UsmParams {
    /// PixInsight 1.9.6 defaults: σ 2, amount 0.8, luminance on.
    fn default() -> Self { Self { sigma: 2.0, amount: 0.8, luminance: true } }
}

/// Normalised 1-D Gaussian taps of half-width `hw`.
fn gauss_taps(sigma: f32, hw: usize) -> Vec<(isize, f32)> {
    let k: Vec<f32> = (-(hw as isize)..=hw as isize).map(|d| (-(d * d) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    k.iter().enumerate().map(|(i, v)| (i as isize - hw as isize, v / s)).collect()
}

/// Unsharp mask, [oracle]-exact against PixInsight 1.9.6 (≤ 2e-5): out = clamp(x + k·(x − G_σ⊛x)), gain
/// k = a / (2(1 − a) + 0.004), Gaussian half-width round(2.4σ), mirrored borders. Luminance mode sharpens CIE L* of
/// the working space (a*, b* kept); off = each channel. a ∈ [0, 0.99].
pub fn unsharp_mask(img: &Image, p: &UsmParams) -> R<Image> {
    if !(p.sigma.is_finite() && p.sigma > 0.0 && p.sigma <= 100.0) { return Err("sharpen σ must be in (0, 100] px".into()); }
    if !(0.0..=0.99).contains(&p.amount) { return Err("sharpen amount must be 0–0.99".into()); }
    let a = p.amount;
    let k = a / (2.0 * (1.0 - a) + 0.004);
    let taps = gauss_taps(p.sigma, ((2.4 * p.sigma).round() as usize).max(1));
    on_planes(img, p.luminance, |pl| {
        let g = sep_conv(pl, img.width, img.height, &taps, &taps);
        Ok(pl.par_iter().zip(&g).map(|(&x, &b)| if x.is_finite() && a > 0.0 && b.is_finite() { (x + k * (x - b)).clamp(0.0, 1.0) } else { x }).collect())
    })
}

// ---------------------------------------------------------------------------------------------------------------
// ColorSaturation (hue curve)

/// Maps a CIE a*b* hue (0–1 = 0–360°) onto an HSV-like axis where the working space's primaries and secondaries sit at
/// R 0, Y 1/6, G 2/6, C 3/6, B 4/6, M 5/6, piecewise linear between them, so curve knots mean what PixInsight's
/// ColorSaturation hue axis shows (design choice: the curve shape matches, the saturation law is L*a*b* chroma).
fn lab_hue_to_axis(h: f32) -> f32 {
    static A: std::sync::OnceLock<[f32; 7]> = std::sync::OnceLock::new();
    let a = A.get_or_init(|| {
        let hue = |r, g, b| { let v = rgb_to_lab(r, g, b); (v[2].atan2(v[1]).to_degrees().rem_euclid(360.0) / 360.0) as f32 };
        let p = [hue(1.0, 0.0, 0.0), hue(1.0, 1.0, 0.0), hue(0.0, 1.0, 0.0), hue(0.0, 1.0, 1.0), hue(0.0, 0.0, 1.0), hue(1.0, 0.0, 1.0)];
        let mut o = [1.0f32; 7];
        for k in 0..6 { o[k] = (p[k] - p[0]).rem_euclid(1.0); }
        o
    });
    static A0: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    let a0 = *A0.get_or_init(|| { let v = rgb_to_lab(1.0, 0.0, 0.0); (v[2].atan2(v[1]).to_degrees().rem_euclid(360.0) / 360.0) as f32 });
    let t = (h - a0).rem_euclid(1.0);
    let k = (0..6).find(|&k| t < a[k + 1]).unwrap_or(5);
    ((k as f32 + (t - a[k]) / (a[k + 1] - a[k]).max(1e-6)) / 6.0).clamp(0.0, 1.0)
}

/// Periodic linear interpolation through knots sorted by x (hue wraps 1 → 0).
/// ponytail: linear, not Akima; switch if the GUI curve looks kinked with 6 knots.
fn periodic_lerp(k: &[(f32, f32)], h: f32) -> f32 {
    let n = k.len();
    let i = k.partition_point(|p| p.0 <= h);
    let (a, b) = if i == 0 { ((k[n - 1].0 - 1.0, k[n - 1].1), k[0]) } else if i == n { (k[n - 1], (k[0].0 + 1.0, k[0].1)) } else { (k[i - 1], k[i]) };
    if b.0 - a.0 <= 1e-9 { b.1 } else { a.1 + (b.1 - a.1) * (h - a.0) / (b.0 - a.0) }
}

/// Hue-dependent saturation: chroma × (1 + curve(hue + hue_shift)) via [`color::saturation`] (L* and hue angle kept).
/// `curve`: (hue ∈ [0,1], change ∈ [−1, 3]) knots on the HSV-like hue axis (R 0, Y 1/6, G 1/3, C 1/2, B 2/3, M 5/6),
/// wrapping at 1 → 0. PixInsight's identity curve is [(0,0),(1,0)].
pub fn color_saturation_curve(img: &Image, curve: &[(f32, f32)], hue_shift: f32) -> R<Image> { color_saturation_curve_with(img, curve, hue_shift, 0.0) }

/// [`color_saturation_curve`] with `color::saturation`'s dark-sky protection (the boost fades out below L* =
/// `protect_dark`; design choice, the GUI's "Protect dark sky" so sky noise doesn't turn into coloured blotches).
pub fn color_saturation_curve_with(img: &Image, curve: &[(f32, f32)], hue_shift: f32, protect_dark: f32) -> R<Image> {
    if curve.is_empty() { return Err("saturation curve needs at least one point".into()); }
    if curve.iter().any(|&(x, y)| !(0.0..=1.0).contains(&x) || !(-1.0..=3.0).contains(&y)) { return Err("saturation curve points: hue 0–1, change −1…3".into()); }
    if !hue_shift.is_finite() { return Err("hue shift must be finite".into()); }
    let mut k = curve.to_vec();
    k.sort_by(|a, b| a.0.total_cmp(&b.0));
    let f = move |h: f32| periodic_lerp(&k, (lab_hue_to_axis(h) + hue_shift).rem_euclid(1.0));
    color::saturation(img, 1.0, Some(&f), protect_dark)
}

// ---------------------------------------------------------------------------------------------------------------
// ExponentialTransformation

/// PIP = power of inverted pixels, SMI = screen mask invert (PixInsight names).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExpFn { Pip, Smi }

/// ExponentialTransformation, [oracle]-exact on mono (≤ 6e-8): s = x, or its Gaussian blur at `sigma` (half-width
/// ⌈3σ⌉, mirrored borders); PIP x' = x^((1 − s)^order); SMI x' = 1 − (1 − s)^(order + 1) (screen of the inverted
/// pixel with itself, order + 1 times; σ blur only verified for PIP); `lightness_mask` x + (x' − x)·(1 − x), so dark
/// pixels change most. RGB works on CIE L* (design choice; PixInsight's RGB mode was not measured).
pub fn exponential_transform(img: &Image, f: ExpFn, order: f32, sigma: f32, lightness_mask: bool) -> R<Image> {
    if !(0.0..=6.0).contains(&order) { return Err("order must be 0–6".into()); }
    if !(0.0..=50.0).contains(&sigma) { return Err("σ must be 0–50 px".into()); }
    on_planes(img, true, |pl| {
        let s = if sigma > 0.0 { let t = gauss_taps(sigma, (3.0 * sigma).ceil() as usize); sep_conv(pl, img.width, img.height, &t, &t) } else { pl.to_vec() };
        Ok(pl.par_iter().zip(&s).map(|(&x, &s)| {
            if !x.is_finite() || (f == ExpFn::Pip && order == 0.0) { return x; }
            let xc = x.clamp(0.0, 1.0);
            let s = if s.is_finite() { s.clamp(0.0, 1.0) } else { xc };
            let y = match f { ExpFn::Pip => xc.powf((1.0 - s).powf(order)), ExpFn::Smi => 1.0 - (1.0 - s).powf(order + 1.0) };
            if lightness_mask { x + (y - x) * (1.0 - xc) } else { y }
        }).collect())
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Convolution

/// Parametric convolution, [oracle]-exact (≤ 6e-7): [`deconv::psf_kernel`](crate::deconv::psf_kernel) (unit sum, the
/// Deconvolution PSF family and 1 %-of-peak truncation), mirrored borders, NaN samples carry no weight; separable when the kernel is rank 1
/// (round or axis-aligned Gaussian). Every channel on its own.
pub fn convolve(img: &Image, psf: &Psf, progress: &Progress) -> R<Image> {
    let ok = |v: f32, lo: f32, hi: f32| v.is_finite() && v > lo && v <= hi;
    let (sigma, aspect, angle, extra) = match *psf {
        Psf::Gaussian { sigma, aspect, angle_deg } => (sigma, aspect, angle_deg, 1.0),
        Psf::Moffat { sigma, beta, aspect, angle_deg } => (sigma, aspect, angle_deg, beta),
        Psf::VarShape { sigma, shape, aspect, angle_deg } => (sigma, aspect, angle_deg, shape),
    };
    if !ok(sigma, 0.0, 50.0) || !ok(aspect, 0.0, 1.0) || !angle.is_finite() || !ok(extra, 0.0, 100.0) { return Err("convolution: σ in (0,50], aspect in (0,1], shape > 0".into()); }
    let (k, n) = psf_kernel(psf);
    if n >= 129 { return Err("convolution kernel too wide (over 129×129)".into()); }
    let hw = n / 2;
    let c = k[hw * n + hw];
    let rank1 = (0..n * n).all(|i| (k[i] * c - k[(i / n) * n + hw] * k[hw * n + i % n]).abs() <= 1e-6 * c * c);
    let (w, h) = (img.width, img.height);
    on_planes(img, false, |pl| {
        progress.check()?;
        if rank1 {
            let tap = |v: Vec<f32>| { let s: f32 = v.iter().sum(); v.into_iter().enumerate().map(|(i, x)| (i as isize - hw as isize, x / s)).collect::<Vec<_>>() };
            return Ok(sep_conv(pl, w, h, &tap((0..n).map(|i| k[hw * n + i]).collect()), &tap((0..n).map(|j| k[j * n + hw]).collect())));
        }
        // ponytail: direct 2-D, n² taps per pixel; FFT if wide elliptical kernels get used
        let mut out = vec![0.0f32; w * h];
        out.par_chunks_mut(w).enumerate().try_for_each(|(y, o)| -> R<()> {
            progress.check()?;
            for x in 0..w {
                let (mut s, mut ws) = (0.0f32, 0.0f32);
                for j in 0..n {
                    let row = mirror(y as isize + j as isize - hw as isize, h) * w;
                    for i in 0..n {
                        let v = pl[row + mirror(x as isize + i as isize - hw as isize, w)];
                        if v.is_finite() { s += k[j * n + i] * v; ws += k[j * n + i]; }
                    }
                }
                o[x] = if ws > 0.0 { s / ws } else { f32::NAN };
            }
            Ok(())
        })?;
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(w: usize, h: usize, f: impl Fn(usize, usize) -> f32) -> Image {
        let mut m = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { m.data[y * w + x] = f(x, y); } }
        m
    }
    fn noisy(w: usize, h: usize, base: impl Fn(usize, usize) -> f32, sigma: f32, seed: u64) -> Image {
        let mut r = crate::synth::Rng::new(seed);
        let mut m = mono(w, h, base);
        m.data.iter_mut().for_each(|v| *v += sigma * r.normal() as f32);
        m
    }
    fn maxdiff(a: &[f32], b: &[f32]) -> f32 { a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max) }
    fn std(v: &[f32]) -> f32 { let m = v.iter().sum::<f32>() / v.len() as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt() }
    fn patch(img: &Image, x0: usize, y0: usize, s: usize) -> Vec<f32> { (y0..y0 + s).flat_map(|y| (x0..x0 + s).map(move |x| (x, y))).map(|(x, y)| img.data[y * img.width + x]).collect() }
    fn none() -> &'static Progress { Progress::none() }
    fn lhe(r: usize, s: f32, a: f32) -> LheParams { LheParams { radius: r, slope_limit: s, amount: a, ..LheParams::default() } }

    #[test]
    fn lhe_identity_at_slope_one() {
        let i = noisy(64, 48, |x, _| 0.2 + 0.4 * x as f32 / 64.0, 0.02, 1);
        for circ in [true, false] {
            let o = local_hist_eq(&i, &LheParams { circular: circ, ..lhe(8, 1.0, 1.0) }, none()).unwrap();
            assert!(maxdiff(&o.data, &i.data) <= 1.0 / 255.0 + 1e-6, "{}", maxdiff(&o.data, &i.data)); // ⌊x·255⌋/255 ([oracle])
        }
    }

    #[test]
    fn lhe_amount_blends_linearly() {
        let i = noisy(48, 40, |x, y| 0.3 + 0.2 * ((x as f32 / 5.0).sin() * (y as f32 / 7.0).cos()), 0.01, 2);
        let full = local_hist_eq(&i, &lhe(6, 3.0, 1.0), none()).unwrap();
        let half = local_hist_eq(&i, &lhe(6, 3.0, 0.5), none()).unwrap();
        let mix: Vec<f32> = i.data.iter().zip(&full.data).map(|(a, b)| 0.5 * a + 0.5 * b).collect();
        assert!(maxdiff(&half.data, &mix) < 1e-5);
    }

    #[test]
    fn lhe_flat_image_unchanged() {
        let i = mono(40, 30, |_, _| 0.3);
        let o = local_hist_eq(&i, &lhe(10, 2.0, 1.0), none()).unwrap();
        assert!(o.data.iter().all(|v| (v - 0.3).abs() <= 1.0 / 255.0), "{:?}", &o.data[..4]);
    }

    #[test]
    fn lhe_increases_local_contrast() {
        // low-contrast texture (0.45 ± 0.02) inside a bright frame
        let i = noisy(96, 96, |x, y| if (24..72).contains(&x) && (24..72).contains(&y) { 0.45 + 0.02 * ((x as f32 / 3.0).sin()) } else { 0.9 }, 0.003, 3);
        let o = local_hist_eq(&i, &lhe(16, 3.0, 1.0), none()).unwrap();
        let (a, b) = (std(&patch(&i, 36, 36, 24)), std(&patch(&o, 36, 36, 24)));
        assert!(b > 1.5 * a, "{a} → {b}");
    }

    #[test]
    fn lhe_rgb_keeps_hue_and_handles_nan() {
        let (w, h) = (48, 40);
        let base = noisy(w, h, |x, y| 0.3 + 0.2 * ((x as f32 / 4.0).sin() * (y as f32 / 6.0).cos()), 0.01, 4);
        let mut i = Image::new(w, h, 3);
        let n = w * h;
        for k in 0..n { let v = base.data[k]; i.data[k] = v; i.data[n + k] = 0.7 * v; i.data[2 * n + k] = 0.5 * v; }
        i.data[5] = f32::NAN;
        let o = local_hist_eq(&i, &lhe(8, 2.5, 1.0), none()).unwrap();
        assert!(o.data[5].is_nan() && o.data.iter().enumerate().all(|(k, v)| k == 5 || v.is_finite()));
        let hue = |d: &[f32], k: usize| { let l = rgb_to_lab(d[k], d[n + k], d[2 * n + k]); l[2].atan2(l[1]).to_degrees() };
        for k in (6..n).step_by(37) { assert!((hue(&o.data, k) - hue(&i.data, k)).abs() < 1.0, "pixel {k}"); }
    }

    #[test]
    fn hdrmt_compresses_core_keeps_small_detail() {
        let core = |x: usize, y: usize| {
            let d2 = |cx: f32, cy: f32| (x as f32 - cx).powi(2) + (y as f32 - cy).powi(2);
            0.1 + 0.85 * (-d2(64.0, 64.0) / (2.0 * 15.0 * 15.0)).exp() + 0.2 * (-d2(110.0, 20.0) / (2.0 * 1.5 * 1.5)).exp()
        };
        let i = mono(128, 128, core);
        // 4 layers keep structures up to 8 px: the σ = 15 px core is large-scale, the σ = 1.5 px star is detail
        let p = HdrmtParams { layers: 4, midtones: Midtones::None, ..HdrmtParams::default() };
        let o = hdrmt(&i, &p, none()).unwrap();
        let at = |m: &Image, x: usize, y: usize| m.data[y * 128 + x];
        let ratio = |m: &Image| at(m, 64, 64) / at(m, 64 + 40, 64);
        // highlight-knee law (design choice): the core compresses ≥ 15 %, while a mid-level background is untouched
        assert!(ratio(&o) < 0.85 * ratio(&i), "{} → {}", ratio(&i), ratio(&o));
        assert!((at(&o, 10, 120) - at(&i, 10, 120)).abs() < 1e-3);
        let blob = |m: &Image| at(m, 110, 20) - 0.5 * (at(m, 104, 20) + at(m, 116, 20));
        assert!((blob(&o) / blob(&i) - 1.0).abs() < 0.1, "{} → {}", blob(&i), blob(&o));
    }

    #[test]
    fn hdrmt_auto_midtones_keeps_median_and_modes_run() {
        let i = noisy(80, 64, |x, y| 0.15 + 0.7 * (-((x as f32 - 40.0).powi(2) + (y as f32 - 32.0).powi(2)) / 300.0).exp(), 0.01, 5);
        let o = hdrmt(&i, &HdrmtParams::default(), none()).unwrap();
        assert!((median(&o.data) - median(&i.data)).abs() < 0.005);
        for p in [HdrmtParams { iterations: 3, overdrive: 0.5, lightness_mask: true, midtones: Midtones::Manual(0.4), ..HdrmtParams::default() },
                  HdrmtParams { layers: 1, inverted: false, ..HdrmtParams::default() }] {
            let o = hdrmt(&i, &p, none()).unwrap();
            assert!(o.data.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        }
    }

    #[test]
    fn usm_zero_amount_identity_and_edge_overshoot() {
        let i = noisy(40, 30, |x, _| 0.4 + 0.1 * x as f32 / 40.0, 0.01, 6);
        let o = unsharp_mask(&i, &UsmParams { amount: 0.0, ..UsmParams::default() }).unwrap();
        assert_eq!(o.data, i.data);
        let step = mono(64, 16, |x, _| if x < 32 { 0.3 } else { 0.6 });
        let o = unsharp_mask(&step, &UsmParams { sigma: 2.0, amount: 0.5, luminance: true }).unwrap();
        let row = &o.data[8 * 64..9 * 64];
        assert!(row[33] > 0.62 && row[30] < 0.28, "{:?}", &row[28..36]);
        let mean = |d: &[f32]| d.iter().sum::<f32>() / d.len() as f32;
        assert!((mean(&o.data) - mean(&step.data)).abs() < 1e-4);
    }

    #[test]
    fn saturation_curve_flat_zero_identity_and_red_only() {
        let (w, h) = (6, 1);
        let mut i = Image::new(w, h, 3);
        // red, yellow, green, cyan, blue, magenta patches at s = 0.5, v = 0.6
        let px = [(0.6, 0.3, 0.3), (0.6, 0.6, 0.3), (0.3, 0.6, 0.3), (0.3, 0.6, 0.6), (0.3, 0.3, 0.6), (0.6, 0.3, 0.6)];
        for (k, &(r, g, b)) in px.iter().enumerate() { i.data[k] = r; i.data[6 + k] = g; i.data[12 + k] = b; }
        let o = color_saturation_curve(&i, &[(0.0, 0.0), (1.0, 0.0)], 0.0).unwrap();
        assert!(maxdiff(&o.data, &i.data) < 1e-4);
        let o = color_saturation_curve(&i, &[(0.0, 0.8), (1.0 / 6.0, 0.0), (5.0 / 6.0, 0.0)], 0.0).unwrap();
        let chroma = |d: &[f32], k: usize| { let l = rgb_to_lab(d[k], d[6 + k], d[12 + k]); l[1].hypot(l[2]) };
        assert!(chroma(&o.data, 0) > 1.3 * chroma(&i.data, 0), "red {} → {}", chroma(&i.data, 0), chroma(&o.data, 0));
        for k in [2, 3, 4] { assert!((chroma(&o.data, k) - chroma(&i.data, k)).abs() < 1e-3 * chroma(&i.data, k).max(1.0), "patch {k}"); }
        // a hue shift of 1/3 moves the bump from red to blue (curve read at hue + shift)
        let o = color_saturation_curve(&i, &[(0.0, 0.8), (1.0 / 6.0, 0.0), (5.0 / 6.0, 0.0)], 1.0 / 3.0).unwrap();
        assert!(chroma(&o.data, 4) > 1.3 * chroma(&i.data, 4) && (chroma(&o.data, 0) - chroma(&i.data, 0)).abs() < 1e-3 * chroma(&i.data, 0));
    }

    #[test]
    fn convolve_unit_sum_preserves_mean_and_elliptical_path() {
        let i = noisy(50, 40, |x, y| 0.3 + 0.2 * ((x as f32 / 6.0).sin() + (y as f32 / 9.0).cos()), 0.02, 7);
        let mean = |d: &[f32]| d.iter().map(|&v| v as f64).sum::<f64>() / d.len() as f64;
        let g = convolve(&i, &Psf::VarShape { sigma: 2.0, shape: 2.0, aspect: 1.0, angle_deg: 0.0 }, none()).unwrap();
        assert!((mean(&g.data) - mean(&i.data)).abs() < 2e-3 && std(&g.data) < std(&i.data));
        let e = convolve(&i, &Psf::VarShape { sigma: 2.0, shape: 1.5, aspect: 0.5, angle_deg: 30.0 }, none()).unwrap();
        assert!((mean(&e.data) - mean(&i.data)).abs() < 2e-3);
        // flat stays flat (normalised kernel, mirrored borders)
        let f = convolve(&mono(20, 20, |_, _| 0.4), &Psf::Gaussian { sigma: 3.0, aspect: 0.6, angle_deg: 10.0 }, none()).unwrap();
        assert!(f.data.iter().all(|v| (v - 0.4).abs() < 1e-6));
    }

    #[test]
    fn exp_pip_order_zero_identity_and_smi_formula() {
        let i = mono(20, 10, |x, _| x as f32 / 19.0);
        assert_eq!(exponential_transform(&i, ExpFn::Pip, 0.0, 0.0, false).unwrap().data, i.data);
        let o = exponential_transform(&i, ExpFn::Pip, 1.0, 0.0, false).unwrap();
        let x = 10.0f32 / 19.0;
        assert!((o.data[10] - x.powf(1.0 - x)).abs() < 1e-6);
        let o = exponential_transform(&i, ExpFn::Smi, 1.0, 0.0, true).unwrap();
        let y = 1.0 - (1.0 - x).powi(2);
        assert!((o.data[10] - (x + (y - x) * (1.0 - x))).abs() < 1e-6);
    }

    #[test]
    fn bad_input_errors_not_panics() {
        let i = mono(10, 10, |x, _| x as f32 / 10.0);
        assert!(local_hist_eq(&i, &lhe(0, 2.0, 1.0), none()).is_err());
        assert!(local_hist_eq(&i, &lhe(8, 0.5, 1.0), none()).is_err());
        assert!(local_hist_eq(&i, &LheParams { bins_bits: 9, ..LheParams::default() }, none()).is_err());
        assert!(hdrmt(&i, &HdrmtParams { layers: 0, ..HdrmtParams::default() }, none()).is_err());
        assert!(unsharp_mask(&i, &UsmParams { sigma: -1.0, ..UsmParams::default() }).is_err());
        assert!(unsharp_mask(&i, &UsmParams { amount: 1.0, ..UsmParams::default() }).is_err());
        assert!(color_saturation_curve(&i, &[(0.0, 0.5)], 0.0).is_err()); // mono
        assert!(color_saturation_curve(&Image::new(2, 2, 3), &[], 0.0).is_err());
        assert!(convolve(&i, &Psf::Gaussian { sigma: -2.0, aspect: 1.0, angle_deg: 0.0 }, none()).is_err());
        assert!(local_hist_eq(&Image::new(0, 0, 1), &LheParams::default(), none()).is_err());
        // 1×1, all-NaN and RGB inputs run without panicking
        let one = mono(1, 1, |_, _| 0.5);
        let nan = mono(4, 3, |_, _| f32::NAN);
        let mut rgb = Image::new(3, 2, 3);
        rgb.data.iter_mut().enumerate().for_each(|(k, v)| *v = 0.1 + 0.04 * k as f32);
        for m in [&one, &nan, &rgb] {
            local_hist_eq(m, &LheParams::default(), none()).unwrap();
            hdrmt(m, &HdrmtParams::default(), none()).unwrap();
            unsharp_mask(m, &UsmParams::default()).unwrap();
            convolve(m, &Psf::VarShape { sigma: 2.0, shape: 2.0, aspect: 1.0, angle_deg: 0.0 }, none()).unwrap();
            exponential_transform(m, ExpFn::Pip, 1.0, 1.0, true).unwrap();
        }
        assert!(local_hist_eq(&nan, &LheParams::default(), none()).unwrap().data.iter().all(|v| v.is_nan()));
        color_saturation_curve(&rgb, &[(0.0, 0.5)], 0.2).unwrap();
        let p = Progress::new();
        p.cancel();
        assert_eq!(local_hist_eq(&i, &LheParams::default(), &p).unwrap_err(), "cancelled");
    }
}
