//! FFT registration (FFTRegistration script doc §1, re-implemented from the doc only): band-pass feature images,
//! phase correlation (Kuglin & Hines 1975), Fourier–Mellin rotation/scale (Reddy & Chatterji 1996) and
//! full-resolution tile refinement. For frames where star matching fails: planets, Moon, defocused, star-poor or
//! nebula-dominated frames. The doc's matrix maps reference → target; `FftResult.transform` is DarkField's
//! target → reference convention (`stack::Transform`).
use crate::distortion::{self, Distortion};
use crate::interp::{Algo, InterpOpts, Plane};
use crate::progress::Progress;
use crate::stack::{Model, Transform};
use crate::Image;
use rayon::prelude::*;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FftModel { Translation, Rigid, Similarity, Affine, Projective }

/// Doc §2.3 parameters and defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FftParams {
    pub model: FftModel,
    /// Working-image binning 1–4; lowered so the working image keeps ≥ 1024 px on its larger side (doc).
    pub reduction: usize,
    /// Band-pass σ_S and σ_L in px (doc 1 and 8).
    pub small_scale: f32,
    pub large_scale: f32,
    pub max_scale_ratio: f32,
    pub min_quality: f32,
    /// asinh dynamic-range compression of the binned working image.
    pub compress: bool,
    pub clip_defects: bool,
    /// Full-resolution tile refinement (forced for affine and projective).
    pub refine: bool,
    /// Refinement tile size: 128, 256 or 512.
    pub tile: usize,
    /// Surface-spline distortion from the tile displacements, with this smoothness (doc default 0.01).
    pub distortion: Option<f32>,
}
impl Default for FftParams {
    fn default() -> Self {
        Self { model: FftModel::Similarity, reduction: 4, small_scale: 1.0, large_scale: 8.0, max_scale_ratio: 2.0, min_quality: 10.0,
               compress: true, clip_defects: true, refine: true, tile: 256, distortion: None }
    }
}

#[derive(Clone, Debug)]
pub struct FftResult {
    /// target → reference (DarkField convention).
    pub transform: Transform,
    /// Phase-correlation quality of the accepted coarse hypothesis (doc §1.3).
    pub quality: f32,
    pub tiles_used: usize,
    /// RMS tile residual about the fitted model (px); 0 without refinement.
    pub rms: f32,
    pub distortion: Option<Distortion>,
}

/// Feature image of one frame (doc §1.1).
struct Feat { d: Vec<f32>, valid: Vec<bool>, w: usize, h: usize }

/// Working (binned, compressed, apodised, zero-padded) image.
struct Work { v: Vec<f32>, w: usize, h: usize }

/// Reference prepared once (doc: the reference's feature images and spectra are computed once per run).
pub struct FftReference {
    p: FftParams,
    full: Feat,
    work: Work,
    bin: usize,
    pw: usize,
    ph: usize,
    spec: (Vec<f32>, Vec<f32>),
    lp: (Vec<f32>, Vec<f32>),
}

/// Phase-correlation frequency weight σ_ω (cycles/px) for translations and the log-polar step (doc §1.3/§1.4).
const SIGMA_W: f64 = 0.2;
const SIGMA_W_LP: f64 = 0.25;
const K_DEFECT: f32 = 5.0;
const Q_BOX: isize = 5; // 11×11 exclusion box
const TILE_Q: f32 = 8.0;
const COVER: f64 = 0.75;
/// Fourier–Mellin: the working image is binned to ≤ FM_SIDE px and embedded in a 2× square (doc: 2× the largest side).
const FM_SIDE: usize = 512;
const NPHI: usize = 512;
const NRHO: usize = 256;
const RHO0: f64 = 0.025;
const RHO1: f64 = 0.45;

fn validate(p: &FftParams) -> R<()> {
    if !(1..=4).contains(&p.reduction) { return Err(format!("reduction {} must be 1–4", p.reduction)); }
    if !(0.5..=4.0).contains(&p.small_scale) { return Err(format!("small scale {} must be 0.5–4 px", p.small_scale)); }
    if !(p.large_scale >= 2.0 * p.small_scale && p.large_scale <= 64.0) { return Err(format!("large scale {} must be ≥ 2× small scale and ≤ 64 px", p.large_scale)); }
    if !(1.05..=4.0).contains(&p.max_scale_ratio) { return Err(format!("maximum scale ratio {} must be 1.05–4", p.max_scale_ratio)); }
    if ![128, 256, 512].contains(&p.tile) { return Err(format!("tile size {} must be 128, 256 or 512", p.tile)); }
    if !p.min_quality.is_finite() { return Err("minimum quality must be finite".into()); }
    if let Some(s) = p.distortion { if !(0.0..=1.0).contains(&s) { return Err(format!("spline smoothness {s} must be 0–1")); } }
    Ok(())
}

// ---------- FFT ----------

/// In-place radix-2 complex FFT of one line (length a power of two). f64 accumulation.
fn fft1(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    if n < 2 { return; }
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 { j ^= bit; bit >>= 1; }
        j |= bit;
        if i < j { re.swap(i, j); im.swap(i, j); }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let ang = sign * std::f64::consts::TAU / len as f64;
        let (ws, wc) = ang.sin_cos();
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr; im[b] = im[a] - ti;
                re[a] += tr; im[a] += ti;
                let t = cr * wc - ci * ws; ci = cr * ws + ci * wc; cr = t;
            }
        }
        len <<= 1;
    }
}

/// 2-D complex FFT, rows then columns (rayon over lines). `inverse` includes the 1/(w·h) scale.
/// w and h must be powers of two; anything else is left untouched.
pub(crate) fn fft2(re: &mut [f32], im: &mut [f32], w: usize, h: usize, inverse: bool) {
    if !w.is_power_of_two() || !h.is_power_of_two() || re.len() != w * h || im.len() != w * h { return; }
    let lines = |re: &mut [f32], im: &mut [f32], n: usize| {
        re.par_chunks_mut(n).zip(im.par_chunks_mut(n)).for_each(|(r, i)| {
            let (mut a, mut b): (Vec<f64>, Vec<f64>) = (r.iter().map(|&v| v as f64).collect(), i.iter().map(|&v| v as f64).collect());
            fft1(&mut a, &mut b, inverse);
            for k in 0..n { r[k] = a[k] as f32; i[k] = b[k] as f32; }
        });
    };
    lines(re, im, w);
    let tr = |s: &[f32], w: usize, h: usize| { let mut t = vec![0f32; w * h]; for y in 0..h { for x in 0..w { t[x * h + y] = s[y * w + x]; } } t };
    let (mut tre, mut tim) = (tr(re, w, h), tr(im, w, h));
    lines(&mut tre, &mut tim, h);
    let k = if inverse { 1.0 / (w * h) as f32 } else { 1.0 };
    for x in 0..w { for y in 0..h { re[y * w + x] = tre[x * h + y] * k; im[y * w + x] = tim[x * h + y] * k; } }
}

fn spectrum(v: &[f32], w: usize, h: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut re, mut im) = (v.to_vec(), vec![0f32; w * h]);
    fft2(&mut re, &mut im, w, h, false);
    (re, im)
}

/// Phase correlation of `b` against the reference spectrum `a` (doc §1.3): peak at t where b(u) = a(u − t).
/// Returns (tx, ty, quality). Sub-pixel by a 3-point Gaussian per axis, parabola when any value ≤ 0.
fn phase_corr(a: &(Vec<f32>, Vec<f32>), b: &[f32], w: usize, h: usize, sigma_w: f64) -> (f64, f64, f32) {
    let (mut re, mut im) = spectrum(b, w, h);
    let mx = re.iter().zip(&im).zip(a.0.iter().zip(&a.1)).map(|((r, i), (ar, ai))| (r.hypot(*i) * ar.hypot(*ai)) as f64).fold(0.0, f64::max);
    let eps = 1e-12 * mx.max(1e-30);
    let g = -0.5 / (sigma_w * sigma_w);
    re.par_chunks_mut(w).zip(im.par_chunks_mut(w)).enumerate().for_each(|(y, (rr, ii))| {
        let fy = { let f = y as f64 / h as f64; if f >= 0.5 { f - 1.0 } else { f } };
        for x in 0..w {
            let fx = { let f = x as f64 / w as f64; if f >= 0.5 { f - 1.0 } else { f } };
            let k = y * w + x;
            let (br, bi, ar, ai) = (rr[x] as f64, ii[x] as f64, a.0[k] as f64, a.1[k] as f64);
            // B·conj(A)
            let (cr, ci) = (br * ar + bi * ai, bi * ar - br * ai);
            let m = cr.hypot(ci) + eps;
            let wgt = (g * (fx * fx + fy * fy)).exp() / m;
            rr[x] = (cr * wgt) as f32; ii[x] = (ci * wgt) as f32;
        }
    });
    fft2(&mut re, &mut im, w, h, true);
    peak(&re, w, h)
}

fn peak(r: &[f32], w: usize, h: usize) -> (f64, f64, f32) {
    let (k, _) = r.iter().enumerate().fold((0, f32::MIN), |b, (k, &v)| if v > b.1 { (k, v) } else { b });
    let (px, py) = ((k % w) as isize, (k / w) as isize);
    let at = |x: isize, y: isize| r[y.rem_euclid(h as isize) as usize * w + x.rem_euclid(w as isize) as usize] as f64;
    let sub = |m: f64, c: f64, p: f64| {
        let d = if m > 0.0 && c > 0.0 && p > 0.0 {
            let (lm, lc, lp) = (m.ln(), c.ln(), p.ln());
            let den = lm - 2.0 * lc + lp;
            if den.abs() > 1e-12 { 0.5 * (lm - lp) / den } else { 0.0 }
        } else {
            let den = m - 2.0 * c + p;
            if den.abs() > 1e-12 { 0.5 * (m - p) / den } else { 0.0 }
        };
        d.clamp(-0.5, 0.5)
    };
    let c = at(px, py);
    let dx = sub(at(px - 1, py), c, at(px + 1, py));
    let dy = sub(at(px, py - 1), c, at(px, py + 1));
    // quality (doc): (r_max − mean)/σ over the surface without the 11×11 box around the peak
    let (mut s, mut s2, mut n) = (0.0f64, 0.0f64, 0.0f64);
    for y in 0..h as isize { for x in 0..w as isize {
        let (ddx, ddy) = ((x - px).rem_euclid(w as isize), (y - py).rem_euclid(h as isize));
        let near = |d: isize, n: usize| d <= Q_BOX || d >= n as isize - Q_BOX;
        if near(ddx, w) && near(ddy, h) { continue; }
        let v = r[y as usize * w + x as usize] as f64; s += v; s2 += v * v; n += 1.0;
    }}
    let q = if n > 1.0 { let m = s / n; let sd = (s2 / n - m * m).max(0.0).sqrt(); if sd > 0.0 { ((c - m) / sd) as f32 } else { 0.0 } } else { 0.0 };
    let wrap = |p: isize, n: usize| if p > n as isize / 2 { p - n as isize } else { p };
    (wrap(px, w) as f64 + dx, wrap(py, h) as f64 + dy, q)
}

// ---------- feature and working images ----------

fn features(img: &Image, p: &FftParams) -> R<Feat> {
    let (w, h) = (img.width, img.height);
    if w < 32 || h < 32 || img.channels == 0 || img.data.len() < w * h * img.channels { return Err(format!("image {w}×{h} too small for FFT registration (min 32×32)")); }
    let mut f = img.luminance();
    let mut valid: Vec<bool> = f.iter().map(|v| v.is_finite()).collect();
    let nv = valid.iter().filter(|&&v| v).count();
    if nv < w * h / 4 { return Err("too little valid data for FFT registration".into()); }
    let (med, sn) = crate::median_sigma(&f);
    // artificial zero regions (doc §1.1): 0.1 % quantile of the non-zero valid data well above zero
    let zeros = f.iter().filter(|&&v| v == 0.0).count();
    if zeros > 0 {
        let mut s: Vec<f32> = f.iter().copied().filter(|v| v.is_finite() && *v != 0.0).step_by(((w * h) / 200_000).max(1)).collect();
        s.sort_by(f32::total_cmp);
        let delta = s.windows(2).map(|p| p[1] - p[0]).filter(|&d| d > 0.0).fold(f32::INFINITY, f32::min);
        let q = s.get(s.len() / 1000).copied().unwrap_or(0.0);
        if q > 5.0 * sn.max(if delta.is_finite() { delta } else { 0.0 }) {
            for (v, ok) in f.iter().zip(valid.iter_mut()) { if *v == 0.0 { *ok = false; } }
        }
    }
    if valid.iter().any(|v| !v) {
        // normalised convolution fill, σ_f = 2σ_L (Knutsson & Westin 1993); far pixels take the median
        let masked: Vec<f32> = f.iter().zip(&valid).map(|(&v, &ok)| if ok { v } else { f32::NAN }).collect();
        let b = crate::mask::gaussian_blur(&masked, w, h, 2.0 * p.large_scale);
        for k in 0..w * h { if !valid[k] { f[k] = if b[k].is_finite() { b[k] } else { med }; } }
    }
    if p.clip_defects {
        let src = f.clone();
        let t = K_DEFECT * sn;
        f.par_chunks_mut(w).enumerate().skip(1).take(h.saturating_sub(2)).for_each(|(y, row)| {
            for x in 1..w - 1 {
                let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
                for (dx, dy) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
                    let v = src[(y as isize + dy) as usize * w + (x as isize + dx) as usize];
                    lo = lo.min(v); hi = hi.max(v);
                }
                if row[x] > hi + t { row[x] = hi } else if row[x] < lo - t { row[x] = lo }
            }
        });
    }
    let (a, b) = (crate::mask::gaussian_blur(&f, w, h, p.small_scale), crate::mask::gaussian_blur(&f, w, h, p.large_scale));
    let d: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a - b).collect();
    Ok(Feat { d, valid, w, h })
}

fn reduction(w: usize, h: usize, r: usize) -> usize {
    let mut b = r.max(1);
    while b > 1 && w.max(h) / b < 1024 { b -= 1; }
    b
}

/// Average-bin by b, optional asinh compression, apodisation (doc §1.2). Unpadded.
fn working(f: &Feat, b: usize, compress: bool) -> Work {
    let (ww, wh) = (f.w / b, f.h / b);
    let mut v = vec![0f32; ww * wh];
    v.par_chunks_mut(ww).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut s = 0.0;
            for j in 0..b { for i in 0..b { s += f.d[(y * b + j) * f.w + x * b + i]; } }
            *o = s / (b * b) as f32;
        }
    });
    if b > 1 && compress {
        let (mu, sd) = crate::median_sigma(&v);
        let k = 1.0 / (3.0 * sd.max(1e-12));
        v.iter_mut().for_each(|x| *x = ((*x - mu) * k).asinh());
    }
    Work { v, w: ww, h: wh }
}

fn hann1(n: usize) -> Vec<f32> {
    (0..n).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * (i as f64 + 0.5) / n as f64).cos()) as f32).collect()
}

/// Edge apodisation over T = ⌊min(w,h)/10⌋ rows/columns, a(t) = ½ − ½cos(π(t+½)/T) (doc §1.2), then zero-pad to pw×ph.
fn apodise_pad(v: &[f32], w: usize, h: usize, pw: usize, ph: usize) -> Vec<f32> {
    let t = (w.min(h) / 10).max(1);
    let a = |i: usize, n: usize| { let d = i.min(n - 1 - i); if d >= t { 1.0 } else { (0.5 - 0.5 * (std::f64::consts::PI * (d as f64 + 0.5) / t as f64).cos()) as f32 } };
    let mut out = vec![0f32; pw * ph];
    for y in 0..h.min(ph) { let ay = a(y, h); for x in 0..w.min(pw) { out[y * pw + x] = v[y * w + x] * ay * a(x, w); } }
    out
}

/// Log-polar log-amplitude spectrum (doc §1.4), radius-normalised and Hann-windowed on the radial axis.
/// Layout: NPHI rows (angle over [0, π)) × NRHO columns (log radius).
fn log_polar(work: &Work, fm: usize) -> (Vec<f32>, Vec<f32>) {
    let (fw, fh) = (work.w / fm, work.h / fm);
    let mut b = vec![0f32; fw * fh];
    for y in 0..fh { for x in 0..fw {
        let mut s = 0.0;
        for j in 0..fm { for i in 0..fm { s += work.v[(y * fm + j) * work.w + x * fm + i]; } }
        b[y * fw + x] = s / (fm * fm) as f32;
    }}
    let n = (2 * fw.max(fh)).next_power_of_two().min(2 * FM_SIDE);
    let (re, im) = spectrum(&apodise_pad(&b, fw, fh, n, n), n, n);
    let mag: Vec<f32> = re.iter().zip(&im).map(|(r, i)| r.hypot(*i)).collect();
    let med = crate::median(&mag).max(1e-30);
    let la: Vec<f32> = mag.iter().map(|m| (1.0 + m / med).ln()).collect();
    let at = |fx: f64, fy: f64| -> f64 {
        let (u, v) = (fx * n as f64, fy * n as f64);
        let (u0, v0) = (u.floor(), v.floor());
        let (du, dv) = (u - u0, v - v0);
        let g = |x: f64, y: f64| la[(y as isize).rem_euclid(n as isize) as usize * n + (x as isize).rem_euclid(n as isize) as usize] as f64;
        (g(u0, v0) * (1.0 - du) + g(u0 + 1.0, v0) * du) * (1.0 - dv) + (g(u0, v0 + 1.0) * (1.0 - du) + g(u0 + 1.0, v0 + 1.0) * du) * dv
    };
    let drho = (RHO1 / RHO0).ln() / NRHO as f64;
    let mut lp = vec![0f32; NPHI * NRHO];
    for j in 0..NPHI {
        let (s, c) = (std::f64::consts::PI * j as f64 / NPHI as f64).sin_cos();
        for i in 0..NRHO { let r = RHO0 * (i as f64 * drho).exp(); lp[j * NRHO + i] = at(r * c, r * s) as f32; }
    }
    let win = hann1(NRHO);
    for i in 0..NRHO {
        let (m, s2) = (0..NPHI).fold((0.0f64, 0.0f64), |a, j| { let v = lp[j * NRHO + i] as f64; (a.0 + v, a.1 + v * v) });
        let mean = m / NPHI as f64;
        let sd = (s2 / NPHI as f64 - mean * mean).max(0.0).sqrt().max(1e-12);
        for j in 0..NPHI { let k = j * NRHO + i; lp[k] = ((lp[k] as f64 - mean) / sd) as f32 * win[i]; }
    }
    spectrum(&lp, NRHO, NPHI)
}

/// Resample `src` (sw×sh) into a dw×dh frame through `map` (destination → source), bicubic, 0 outside.
fn resample(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize, map: &(dyn Fn(f64, f64) -> (f64, f64) + Sync)) -> Vec<f32> {
    let o = InterpOpts { algo: Algo::BicubicSpline, clamp: None, ..Default::default() };
    let pl = Plane::new(src, sw, sh, Algo::BicubicSpline, &o, (2, 2));
    let mut out = vec![0f32; dw * dh];
    out.par_chunks_mut(dw).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() { let (sx, sy) = map(x as f64, y as f64); *v = pl.sample(sx, sy).unwrap_or(0.0); }
    });
    out
}

fn mat(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut m = [0.0; 9];
    for r in 0..3 { for c in 0..3 { m[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum(); } }
    m
}

pub fn prepare(reference: &Image, p: &FftParams, progress: &Progress) -> R<FftReference> {
    validate(p)?;
    progress.set(0.0, "FFT registration: reference features");
    let full = features(reference, p)?;
    progress.check()?;
    let bin = reduction(full.w, full.h, p.reduction);
    let work = working(&full, bin, p.compress);
    let (pw, ph) = (work.w.next_power_of_two(), work.h.next_power_of_two());
    let spec = spectrum(&apodise_pad(&work.v, work.w, work.h, pw, ph), pw, ph);
    progress.check()?;
    let lp = log_polar(&work, work.w.max(work.h).div_ceil(FM_SIDE));
    Ok(FftReference { p: *p, full, work, bin, pw, ph, spec, lp })
}

/// Register `target` against the prepared reference. Feature parameters (scales, reduction, compression, defect
/// clipping) come from `prepare`; model, quality, refinement, tile and distortion from `p`.
pub fn register(r: &FftReference, target: &Image, p: &FftParams, progress: &Progress) -> R<FftResult> {
    validate(p)?;
    let q = &r.p;
    if (q.reduction, q.small_scale, q.large_scale, q.compress, q.clip_defects) != (p.reduction, p.small_scale, p.large_scale, p.compress, p.clip_defects) {
        return Err("feature parameters differ from the prepared reference".into());
    }
    progress.set(0.1, "FFT registration: target features");
    let tf = features(target, p)?;
    progress.check()?;
    let tw = working(&tf, r.bin, p.compress);
    // ---- coarse: Fourier–Mellin hypotheses, each scored by translation phase correlation at working scale ----
    let (rw, rh) = (r.work.w, r.work.h);
    let (crx, cry) = (rw as f64 / 2.0, rh as f64 / 2.0);
    let (ctx, cty) = (tw.w as f64 / 2.0, tw.h as f64 / 2.0);
    let mut hyps: Vec<(f64, f64)> = vec![(0.0, 1.0)];
    if p.model != FftModel::Translation {
        let fm = rw.max(rh).div_ceil(FM_SIDE);
        let tlp = log_polar(&tw, fm);
        let (mut re, mut im) = tlp;
        // cross-power spectrum against the reference log-polar spectrum
        let g = -0.5 / (SIGMA_W_LP * SIGMA_W_LP);
        for y in 0..NPHI { for x in 0..NRHO {
            let k = y * NRHO + x;
            let fx = { let f = x as f64 / NRHO as f64; if f >= 0.5 { f - 1.0 } else { f } };
            let fy = { let f = y as f64 / NPHI as f64; if f >= 0.5 { f - 1.0 } else { f } };
            let (br, bi, ar, ai) = (re[k] as f64, im[k] as f64, r.lp.0[k] as f64, r.lp.1[k] as f64);
            let (cr, ci) = (br * ar + bi * ai, bi * ar - br * ai);
            let wgt = (g * (fx * fx + fy * fy)).exp() / (cr.hypot(ci) + 1e-20);
            re[k] = (cr * wgt) as f32; im[k] = (ci * wgt) as f32;
        }}
        fft2(&mut re, &mut im, NRHO, NPHI, true);
        let drho = (RHO1 / RHO0).ln() / NRHO as f64;
        // three peaks more than 3 samples apart (doc), within the scale limit
        let mut surf = re;
        for _ in 0..3 {
            let (x, y, _) = peak(&surf, NRHO, NPHI);
            let th = std::f64::consts::PI * y / NPHI as f64;
            let s = if p.model == FftModel::Rigid { 1.0 } else { (-x * drho).exp() };
            if s.ln().abs() <= (p.max_scale_ratio as f64).ln() + 1e-9 {
                hyps.push((th, s));
                hyps.push((th + std::f64::consts::PI, s));
            }
            let (px, py) = (x.round() as isize, y.round() as isize);
            for dy in -3..=3 { for dx in -3..=3 {
                surf[(py + dy).rem_euclid(NPHI as isize) as usize * NRHO + (px + dx).rem_euclid(NRHO as isize) as usize] = f32::MIN;
            }}
        }
    }
    progress.check()?;
    // candidate in working coords: x_ref = c_r + (1/s)·R(−θ)(x_tgt − c_t), so the target sample at reference u is
    // x_tgt = c_t + s·R(θ)(u − c_r); then phase correlation measures the residual shift t (x_ref = M(x_tgt) − t).
    let scored: Vec<(f32, [f64; 9])> = hyps.par_iter().enumerate().map(|(k, &(th, s))| {
        let (sn, cs) = th.sin_cos();
        let (a, b) = (s * cs, s * sn);
        let samp = resample(&tw.v, tw.w, tw.h, rw, rh, &|u, v| { let (du, dv) = (u - crx, v - cry); (ctx + a * du - b * dv, cty + b * du + a * dv) });
        let (tx, ty, q) = phase_corr(&r.spec, &apodise_pad(&samp, rw, rh, r.pw, r.ph), r.pw, r.ph, SIGMA_W);
        // target → reference: inverse of u ↦ c_t + sR(θ)(u − c_r), then − t
        let (ia, ib) = (cs / s, sn / s);
        let m = [ia, ib, crx - (ia * ctx + ib * cty) - tx, -ib, ia, cry - (-ib * ctx + ia * cty) - ty, 0.0, 0.0, 1.0];
        (if k == 0 { q * 1.1 } else { q }, m)
    }).collect();
    let (best_q, mw) = scored.iter().copied().fold((f32::MIN, [0.0; 9]), |b, c| if c.0 > b.0 { c } else { b });
    if !(best_q >= p.min_quality) { return Err(format!("FFT registration quality {best_q:.1} below minimum {}", p.min_quality)); }
    // working → full: x_full = b·u + (b−1)/2
    let (bf, o) = (r.bin as f64, (r.bin as f64 - 1.0) / 2.0);
    let s_up = [bf, 0.0, o, 0.0, bf, o, 0.0, 0.0, 1.0];
    let s_dn = [1.0 / bf, 0.0, -o / bf, 0.0, 1.0 / bf, -o / bf, 0.0, 0.0, 1.0];
    let mut t = Transform { h: mat(&s_up, &mat(&mw, &s_dn)) };
    let refine = p.refine || matches!(p.model, FftModel::Affine | FftModel::Projective);
    if !refine { return Ok(FftResult { transform: t, quality: best_q, tiles_used: 0, rms: 0.0, distortion: None }); }
    // ---- full-resolution tile refinement (doc §1.6) ----
    let (fw, fh) = (r.full.w, r.full.h);
    let mut ts = p.tile;
    while ts > 32 && ts > fw.min(fh) / 4 { ts /= 2; }
    let (nx, ny) = ((fw / ts).clamp(3, 10), (fh / ts).clamp(3, 10));
    let centres: Vec<(usize, usize)> = (0..ny).flat_map(|j| (0..nx).map(move |i| (i, j)))
        .map(|(i, j)| ((i * (fw - ts)) / (nx - 1), (j * (fh - ts)) / (ny - 1))).collect();
    let win: Vec<f32> = { let h1 = hann1(ts); (0..ts * ts).map(|k| h1[k % ts] * h1[k / ts]).collect() };
    let tiles: Vec<((usize, usize), (Vec<f32>, Vec<f32>))> = centres.par_iter().filter_map(|&(x0, y0)| {
        let bad = (0..ts * ts).filter(|&k| !r.full.valid[(y0 + k / ts) * fw + x0 + k % ts]).count();
        if bad * 4 > ts * ts { return None; }
        let v: Vec<f32> = (0..ts * ts).map(|k| r.full.d[(y0 + k / ts) * fw + x0 + k % ts] * win[k]).collect();
        Some(((x0, y0), spectrum(&v, ts, ts)))
    }).collect();
    // design choice: the doc resamples tiles bicubically; Lanczos-3 removed a 0.03 px bias on sharp texture
    // (fft_translation_subpixel 0.034 → 0.009 px)
    let o = InterpOpts { algo: Algo::Lanczos3, clamp: None, ..Default::default() };
    let tplane = Plane::new(&tf.d, tf.w, tf.h, Algo::Lanczos3, &o, (2, 2));
    let mut used: Vec<((f64, f64), (f64, f64))> = vec![];
    let mut rms = 0.0;
    let model = match p.model { FftModel::Translation => None, FftModel::Rigid => Some(Model::Rigid), FftModel::Similarity => Some(Model::Similarity),
                                FftModel::Affine => Some(Model::Affine), FftModel::Projective => Some(Model::Projective) };
    let need = match p.model { FftModel::Translation => 1, FftModel::Rigid | FftModel::Similarity => 2, FftModel::Affine => 3, FftModel::Projective => 4 }.max(3);
    let corners = [(0.0, 0.0), (fw as f64, 0.0), (0.0, fh as f64), (fw as f64, fh as f64)];
    for it in 0..3 {
        progress.check()?;
        progress.set(0.3 + 0.2 * it as f32, "FFT registration: refining tiles");
        let inv = t.inverse().ok_or("singular FFT transform")?;
        let meas: Vec<((f64, f64), (f64, f64))> = tiles.par_iter().filter_map(|&((x0, y0), ref spec)| {
            let mut cover = 0usize;
            let mut v = vec![0f32; ts * ts];
            for k in 0..ts * ts {
                let (sx, sy) = inv.map((x0 + k % ts) as f64, (y0 + k / ts) as f64);
                if let Some(s) = tplane.sample(sx, sy) {
                    if tf.valid[(sy.round() as usize).min(tf.h - 1) * tf.w + (sx.round() as usize).min(tf.w - 1)] { cover += 1; }
                    v[k] = s * win[k];
                }
            }
            if (cover as f64) < COVER * (ts * ts) as f64 { return None; }
            let (dx, dy, q) = phase_corr(spec, &v, ts, ts, SIGMA_W);
            if q < TILE_Q { return None; }
            let c = (x0 as f64 + ts as f64 / 2.0, y0 as f64 + ts as f64 / 2.0);
            // resampled target = reference tile displaced by δ: target(T⁻¹(c + δ)) = reference(c)
            Some((inv.map(c.0 + dx, c.1 + dy), c))
        }).collect();
        if meas.len() < need { break; }
        // robust refit: reject > 3σ (MAD) residuals twice. ponytail: unweighted LSQ + MAD clip stands in for the
        // doc's information-matrix weights and robust Chauvenet; add them if tile-dominated edges bias real frames.
        let mut sel = meas.clone();
        let mut nt = t;
        for _ in 0..3 {
            nt = match model {
                None => { let n = sel.len() as f64; let (dx, dy) = sel.iter().fold((0.0, 0.0), |a, (p, q)| (a.0 + (q.0 - p.0) / n, a.1 + (q.1 - p.1) / n)); Transform { h: [1.0, 0.0, dx, 0.0, 1.0, dy, 0.0, 0.0, 1.0] } }
                Some(m) => crate::stack::fit(m, &sel).or_else(|| if m == Model::Projective { crate::stack::fit(Model::Affine, &sel) } else { None }).ok_or("tile fit failed")?,
            };
            let res: Vec<f32> = sel.iter().map(|&(p, q)| { let (u, v) = nt.map(p.0, p.1); (u - q.0).hypot(v - q.1) as f32 }).collect();
            let (_, sd) = crate::median_sigma(&res);
            let lim = (3.0 * sd).max(0.05) + crate::median(&res);
            let before = sel.len();
            let keep: Vec<_> = sel.iter().zip(&res).filter(|(_, r)| **r <= lim).map(|(p, _)| *p).collect();
            if keep.len() < need || keep.len() == before { break; }
            sel = keep;
        }
        let moved = corners.iter().map(|&(x, y)| { let (a, b) = (t.inverse().unwrap().map(x, y), nt.inverse().map_or((f64::NAN, f64::NAN), |i| i.map(x, y))); (a.0 - b.0).hypot(a.1 - b.1) }).fold(0.0, f64::max);
        rms = (sel.iter().map(|&(p, q)| { let (u, v) = nt.map(p.0, p.1); (u - q.0).powi(2) + (v - q.1).powi(2) }).sum::<f64>() / sel.len() as f64).sqrt();
        t = nt;
        used = sel;
        if !(moved >= 0.02) { break; }
    }
    // doc §1.6: at least m valid tile measurements. With refinement on, none passing (quality ≥ 8, ≥ 75 % covered)
    // means the coarse lock is spurious (e.g. a different field sharing only large-scale structure): fail.
    if used.len() < need { return Err(format!("FFT refinement: {} usable tiles (need {need}); coarse quality {best_q:.1}", used.len())); }
    let distortion = match p.distortion {
        Some(s) if used.len() >= 10 => {
            let inv = t.inverse().ok_or("singular FFT transform")?;
            let ctrl: Vec<_> = used.iter().map(|&(tp, c)| { let b = inv.map(c.0, c.1); (c, (tp.0 - b.0, tp.1 - b.1)) }).collect();
            Some(distortion::fit_tps(&ctrl, s, fw, fh)?)
        }
        _ => None,
    };
    progress.set(1.0, "FFT registration done");
    Ok(FftResult { transform: t, quality: best_q, tiles_used: used.len(), rms: rms as f32, distortion })
}

/// Run CPU-heavy tests one at a time on a private 1-thread rayon pool, so it can't starve latency-asserting tests
/// (deconv's 200 ms cancel check) that share the global pool in the parallel test run.
#[cfg(test)]
pub(crate) fn small_pool<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("test pool").install(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: u32) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f64 / (1 << 24) as f64 }
    }

    /// Lunar-like texture: smooth fractal (sum of random sinusoids with 1/f amplitudes) plus craters, defined in
    /// continuous coordinates so any transform can be rendered exactly.
    struct Tex { waves: Vec<(f64, f64, f64, f64)>, craters: Vec<(f64, f64, f64)> }
    fn texture(seed: u32) -> Tex {
        let mut r = lcg(seed);
        let waves = (0..120).map(|_| { let f = 0.004 + 0.25 * r().powi(2); let a = r() * std::f64::consts::TAU; (f * a.cos(), f * a.sin(), r() * 6.3, 0.02 / (f * 40.0).max(0.3)) }).collect();
        let craters = (0..120).map(|_| (r() * 1400.0 - 300.0, r() * 1200.0 - 300.0, 3.0 + 25.0 * r().powi(2))).collect();
        Tex { waves, craters }
    }
    impl Tex {
        fn at(&self, x: f64, y: f64) -> f64 {
            let mut v = 0.4;
            for &(fx, fy, ph, a) in &self.waves { v += a * (std::f64::consts::TAU * (fx * x + fy * y) + ph).sin(); }
            for &(cx, cy, rr) in &self.craters {
                let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / rr;
                if d < 1.6 { v += if d < 1.0 { -0.08 * (1.0 - d * d) } else { 0.1 * (1.0 - (d - 1.3).abs() / 0.3).max(0.0) }; }
            }
            v
        }
    }
    /// Render: target pixel (x, y) shows reference point truth(x, y) (truth: target → reference).
    fn render(f: &(dyn Fn(f64, f64) -> f64 + Sync), truth: &Transform, w: usize, h: usize, noise: f64, seed: u32) -> Image {
        let mut img = Image::new(w, h, 1);
        let mut r = lcg(seed);
        let nz: Vec<f64> = (0..w * h).map(|_| (r() - 0.5) * noise).collect();
        img.data.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() { let (u, q) = truth.map(x as f64, y as f64); *v = (f(u, q) + nz[y * w + x]) as f32; }
        });
        img
    }
    fn sim(th_deg: f64, s: f64, dx: f64, dy: f64, w: f64, h: f64) -> Transform {
        // target → reference about the centre
        let (sn, cs) = th_deg.to_radians().sin_cos();
        let (a, b) = (s * cs, s * sn);
        let (cx, cy) = (w / 2.0, h / 2.0);
        Transform { h: [a, -b, cx + dx - (a * cx - b * cy), b, a, cy + dy - (b * cx + a * cy), 0.0, 0.0, 1.0] }
    }
    fn corner_err(t: &Transform, truth: &Transform, w: f64, h: f64) -> f64 {
        [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (w / 2.0, h / 2.0)].iter().map(|&(x, y)| { let (a, b) = (t.map(x, y), truth.map(x, y)); (a.0 - b.0).hypot(a.1 - b.1) }).fold(0.0, f64::max)
    }

    #[test]
    fn fft_roundtrip() {
        let (w, h) = (32, 16);
        let mut r = lcg(1);
        let orig: Vec<f32> = (0..w * h).map(|_| r() as f32).collect();
        let (mut re, mut im) = (orig.clone(), vec![0f32; w * h]);
        fft2(&mut re, &mut im, w, h, false);
        fft2(&mut re, &mut im, w, h, true);
        for (a, b) in re.iter().zip(&orig) { assert!((a - b).abs() < 1e-5); }
        assert!(im.iter().all(|v| v.abs() < 1e-5));
        let mut d = vec![0f32; w * h]; d[0] = 1.0;
        let (re, im) = spectrum(&d, w, h);
        assert!(re.iter().all(|v| (v - 1.0).abs() < 1e-6) && im.iter().all(|v| v.abs() < 1e-6), "delta → flat");
        // non power of two is a no-op, not a panic
        let (mut a, mut b) = (vec![1f32; 12], vec![0f32; 12]);
        fft2(&mut a, &mut b, 4, 3, false);
        assert_eq!(a, vec![1f32; 12]);
    }

    #[test]
    fn fft_translation_subpixel() { crate::fftreg::small_pool(|| {
        let tex = texture(3);
        let (w, h) = (512, 384);
        let rf = render(&|x, y| tex.at(x, y), &Transform::identity(), w, h, 0.002, 1);
        let truth = Transform { h: [1.0, 0.0, 13.37, 0.0, 1.0, -7.81, 0.0, 0.0, 1.0] };
        let tg = render(&|x, y| tex.at(x, y), &truth, w, h, 0.002, 2);
        let p = FftParams { model: FftModel::Translation, ..Default::default() };
        let r = prepare(&rf, &p, Progress::none()).unwrap();
        let res = register(&r, &tg, &p, Progress::none()).unwrap();
        let e = corner_err(&res.transform, &truth, w as f64, h as f64);
        eprintln!("translation: err {e:.4} px, q {:.1}, tiles {}", res.quality, res.tiles_used);
        assert!(e <= 0.02, "{e} {:?}", res.transform);
    })
    }

    #[test]
    fn fft_similarity_any_angle() { crate::fftreg::small_pool(|| {
        let tex = texture(5);
        let tab = |x: f64, y: f64| tex.at(x, y);
        // 256² (FFT working image without reduction) keeps this 18-frame sweep at a few CPU-seconds
        let (w, h) = (256, 256);
        let rf = render(&tab, &Transform::identity(), w, h, 0.002, 1);
        let p = FftParams::default();
        let r = prepare(&rf, &p, Progress::none()).unwrap();
        let mut worst = (0.0f64, 0.0f64);
        let scales = [0.6, 0.8, 1.0, 1.25, 1.5, 1.8];
        for (k, ang) in (-170..=170).step_by(20).enumerate() {
            let s = scales[k % scales.len()];
            let truth = sim(ang as f64, s, 3.3, -2.1, w as f64, h as f64);
            let tg = render(&tab, &truth, w, h, 0.002, 10 + k as u32);
            let res = register(&r, &tg, &p, Progress::none()).unwrap_or_else(|e| panic!("{ang}° ×{s}: {e}"));
            let m = res.transform.h;
            let (got_a, got_s) = (m[3].atan2(m[0]).to_degrees(), m[0].hypot(m[3]));
            let da = ((got_a - ang as f64 + 540.0) % 360.0 - 180.0).abs();
            let ds = (got_s / s - 1.0).abs();
            worst = (worst.0.max(da), worst.1.max(ds));
            assert!(da <= 0.1 && ds <= 0.003, "{ang}° ×{s}: got {got_a:.3}° ×{got_s:.4} (q {:.1})", res.quality);
        }
        eprintln!("similarity sweep: worst angle {:.4}°, scale {:.5}", worst.0, worst.1);
    })
    }

    /// Star field (Gaussian σ) in reference coords.
    fn stars(n: usize, seed: u32) -> Vec<(f64, f64, f64)> {
        let mut r = lcg(seed);
        (0..n).map(|_| (r() * 700.0 - 50.0, r() * 560.0 - 50.0, 0.05 + 0.6 * r().powi(3))).collect()
    }
    fn starfield(st: &[(f64, f64, f64)], sigma: f64) -> impl Fn(f64, f64) -> f64 + '_ {
        move |x, y| 0.1 + st.iter().filter(|s| (s.0 - x).abs() < 5.0 * sigma && (s.1 - y).abs() < 5.0 * sigma)
            .map(|s| s.2 * (-((s.0 - x).powi(2) + (s.1 - y).powi(2)) / (2.0 * sigma * sigma)).exp()).sum::<f64>()
    }

    #[test]
    fn fft_meridian_flip_star_field() { crate::fftreg::small_pool(|| {
        let st = stars(400, 7);
        let f = starfield(&st, 1.5);
        let (w, h) = (600, 460);
        let rf = render(&f, &Transform::identity(), w, h, 0.004, 1);
        let truth = sim(180.0, 1.0, 6.2, -3.5, w as f64, h as f64);
        let tg = render(&f, &truth, w, h, 0.004, 2);
        let p = FftParams { model: FftModel::Rigid, ..Default::default() };
        let res = register(&prepare(&rf, &p, Progress::none()).unwrap(), &tg, &p, Progress::none()).unwrap();
        let e = corner_err(&res.transform, &truth, w as f64, h as f64);
        eprintln!("meridian flip: err {e:.3} px q {:.1}", res.quality);
        assert!(e < 0.1, "{e}");
    })
    }

    #[test]
    fn fft_defocused_star_field() { crate::fftreg::small_pool(|| {
        // donuts where star detection fails: FFT still registers (F3)
        let st = stars(250, 9);
        let donut = |x: f64, y: f64| 0.1 + st.iter().filter(|s| (s.0 - x).abs() < 12.0 && (s.1 - y).abs() < 12.0)
            .map(|s| { let d = ((s.0 - x).powi(2) + (s.1 - y).powi(2)).sqrt(); s.2 * 0.3 * (-((d - 7.0) / 1.5).powi(2)).exp() }).sum::<f64>();
        let (w, h) = (600, 460);
        let rf = render(&donut, &Transform::identity(), w, h, 0.003, 1);
        let truth = sim(1.3, 1.0, -9.4, 5.1, w as f64, h as f64);
        let tg = render(&donut, &truth, w, h, 0.003, 2);
        let p = FftParams::default();
        let res = register(&prepare(&rf, &p, Progress::none()).unwrap(), &tg, &p, Progress::none()).unwrap();
        let e = corner_err(&res.transform, &truth, w as f64, h as f64);
        eprintln!("defocused: err {e:.3} px q {:.1}", res.quality);
        assert!(e < 0.1, "{e}");
    })
    }

    #[test]
    fn fft_projective_refined() { crate::fftreg::small_pool(|| {
        let tex = texture(11);
        let (w, h) = (640, 512);
        let rf = render(&|x, y| tex.at(x, y), &Transform::identity(), w, h, 0.002, 1);
        let mut truth = sim(2.0, 1.02, 4.0, -6.0, w as f64, h as f64);
        (truth.h[6], truth.h[7]) = (2e-5, -1.5e-5);
        let tg = render(&|x, y| tex.at(x, y), &truth, w, h, 0.002, 2);
        let p = FftParams { model: FftModel::Projective, tile: 128, distortion: Some(0.01), ..Default::default() };
        let res = register(&prepare(&rf, &p, Progress::none()).unwrap(), &tg, &p, Progress::none()).unwrap();
        let e = corner_err(&res.transform, &truth, w as f64, h as f64);
        eprintln!("projective: err {e:.3} px, {} tiles, rms {:.3}", res.tiles_used, res.rms);
        assert!(e < 0.15 && res.tiles_used >= 9, "{e}");
        assert!(res.distortion.as_ref().is_some_and(|d| d.max() < 0.2), "flat field expected");
    })
    }

    #[test]
    fn fft_artificial_borders_ignored() { crate::fftreg::small_pool(|| {
        let tex = texture(13);
        let (w, h) = (512, 400);
        let rf = render(&|x, y| tex.at(x, y), &Transform::identity(), w, h, 0.002, 1);
        let truth = Transform { h: [1.0, 0.0, 21.6, 0.0, 1.0, 9.3, 0.0, 0.0, 1.0] };
        let mut tg = render(&|x, y| tex.at(x, y), &truth, w, h, 0.002, 2);
        // 15 % zero border on two sides (as left by a previous registration)
        for y in 0..h { for x in 0..w { if x < w * 15 / 100 || y < h * 15 / 100 { tg.data[y * w + x] = 0.0; } } }
        let p = FftParams { model: FftModel::Translation, ..Default::default() };
        let res = register(&prepare(&rf, &p, Progress::none()).unwrap(), &tg, &p, Progress::none()).unwrap();
        let e = corner_err(&res.transform, &truth, w as f64, h as f64);
        assert!(e < 0.05, "{e} {:?}", res.transform);
    })
    }

    #[test]
    fn fft_rejects_noise_and_bad_params() { crate::fftreg::small_pool(|| {
        let (w, h) = (256, 256);
        let mk = |seed| render(&|_, _| 0.3, &Transform::identity(), w, h, 0.05, seed);
        let p = FftParams::default();
        let e = register(&prepare(&mk(1), &p, Progress::none()).unwrap(), &mk(2), &p, Progress::none()).err().unwrap();
        assert!(e.contains("quality"), "{e}");
        // different fields: Err, not a false lock
        let (t1, t2) = (texture(21), texture(22));
        let a = render(&|x, y| t1.at(x, y), &Transform::identity(), 384, 320, 0.002, 1);
        let b = render(&|x, y| t2.at(x, y), &Transform::identity(), 384, 320, 0.002, 2);
        let df = register(&prepare(&a, &p, Progress::none()).unwrap(), &b, &p, Progress::none());
        assert!(df.is_err(), "different field must fail: {:?}", df.map(|r| (r.quality, r.tiles_used, r.rms)));
        for bad in [FftParams { tile: 100, ..p }, FftParams { reduction: 0, ..p }, FftParams { small_scale: 9.0, ..p }, FftParams { large_scale: 1.0, ..p },
                    FftParams { max_scale_ratio: 1.0, ..p }, FftParams { distortion: Some(2.0), ..p }] {
            assert!(prepare(&mk(1), &bad, Progress::none()).is_err(), "{bad:?}");
        }
        assert!(prepare(&Image::new(1, 1, 1), &p, Progress::none()).is_err());
        assert!(prepare(&Image::new(0, 0, 3), &p, Progress::none()).is_err());
        let mut nan = mk(1); nan.data.fill(f32::NAN);
        assert!(prepare(&nan, &p, Progress::none()).is_err());
        // RGB reference, mono target works (channel mean)
        let tex = texture(3);
        let g = render(&|x, y| tex.at(x, y), &Transform::identity(), 256, 256, 0.002, 4);
        let mut rgb = Image::new(256, 256, 3);
        for c in 0..3 { rgb.data[c * 65536..(c + 1) * 65536].copy_from_slice(&g.data); }
        let tp = FftParams { model: FftModel::Translation, ..p };
        assert!(register(&prepare(&rgb, &tp, Progress::none()).unwrap(), &g, &tp, Progress::none()).is_ok());
        let cancelled = Progress::new(); cancelled.cancel();
        assert!(prepare(&g, &tp, &cancelled).is_err());
    })
    }
}
