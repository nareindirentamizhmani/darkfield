//! Deconvolution: Richardson–Lucy (Richardson 1972, Lucy 1974) with a parametric PSF, optional wavelet-regularised
//! residual (Starck & Murtagh) and dark-ring protection. PSF family, kernel truncation, borders, RL update and
//! regularisation are [oracle]-exact against PixInsight 1.9.6 Deconvolution; see SPEC.md "Deconvolution" and
//! research/oracle/deconv.md. Zero/NaN masking, deringing, luminance mode and `estimate_psf` are design choices.
use crate::{denoise::{layer_sigma, mirror}, mask::rank_filter, median, median_sigma, progress::Progress, stack::detect_stars, Image};
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Psf {
    Gaussian { sigma: f32, aspect: f32, angle_deg: f32 },
    /// Design choice (no Moffat in PixInsight's parametric Deconvolution PSF): (1 + ρ²/σ²)^−β.
    Moffat { sigma: f32, beta: f32, aspect: f32, angle_deg: f32 },
    /// PixInsight's parametric PSF ([oracle]): exp(−ρ^k / k), ρ = elliptical radius in σ units; k = 2 is the Gaussian.
    VarShape { sigma: f32, shape: f32, aspect: f32, angle_deg: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    pub psf: Psf,
    pub iterations: usize,
    /// Per wavelet layer (threshold in σ, reduction 0..1], B3-spline starlet. None = unregularised.
    pub regularization: Option<Vec<(f32, f32)>>,
    /// Dark-ring protection amount 0..1. None = off.
    pub deringing: Option<f32>,
    /// Deconvolve the channel-mean luminance and rescale each channel by its ratio (colour kept).
    pub luminance_only: bool,
}

impl Default for Params {
    /// PixInsight 1.9.6 defaults: RL, 10 iterations, Gaussian σ = 2 (psfShape 2, aspect 1, angle 0), regularisation on
    /// with the first `numberOfWaveletLayers` = 2 rows of `waveletLayers` [(3, 1), (2, 0.7)], deringing off,
    /// toLuminance on (our luminance is a design choice, see SPEC).
    fn default() -> Self {
        Self { psf: Psf::Gaussian { sigma: 2.0, aspect: 1.0, angle_deg: 0.0 }, iterations: 10,
               regularization: Some(vec![(3.0, 1.0), (2.0, 0.7)]), deringing: None, luminance_only: true }
    }
}

/// Largest kernel half-width accepted (129×129). ponytail: direct convolution; FFT if wide PSFs become common.
const MAX_HW: usize = 64;

/// Normalised PSF kernel, row-major `size`×`size`, value at (dx, dy) with dy pointing down the image.
/// [oracle] truncation: square of half-width round(σ_major · r₁), where r₁ is the radius (σ units) at which the 1-D
/// profile falls to 1 % of its peak; normalised to unit sum over that square. Angle is counter-clockwise (y up).
pub fn psf_kernel(p: &Psf) -> (Vec<f32>, usize) {
    let (sigma, aspect, angle, f): (f32, f32, f32, Box<dyn Fn(f64) -> f64>) = match *p {
        Psf::Gaussian { sigma, aspect, angle_deg } => (sigma, aspect, angle_deg, Box::new(|r2: f64| (-r2 / 2.0).exp())),
        Psf::VarShape { sigma, shape, aspect, angle_deg } => { let k = shape as f64; (sigma, aspect, angle_deg, Box::new(move |r2: f64| (-r2.powf(k / 2.0) / k).exp())) }
        Psf::Moffat { sigma, beta, aspect, angle_deg } => { let b = beta as f64; (sigma, aspect, angle_deg, Box::new(move |r2: f64| (1.0 + r2).powf(-b))) }
    };
    let r1 = match *p {
        Psf::Gaussian { .. } => (2.0 * 100f64.ln()).sqrt(),
        Psf::VarShape { shape, .. } => (shape as f64 * 100f64.ln()).powf(1.0 / shape as f64),
        Psf::Moffat { beta, .. } => (100f64.powf(1.0 / beta as f64) - 1.0).sqrt(),
    };
    let (sx, sy) = (sigma as f64, sigma as f64 * aspect as f64); // aspect ≤ 1: x is the major axis
    let hw = ((sx.max(sy) * r1).round() as usize).clamp(0, MAX_HW);
    let n = 2 * hw + 1;
    let (s, c) = (angle as f64).to_radians().sin_cos();
    let mut k: Vec<f64> = (0..n * n).map(|i| {
        let (dx, dy) = ((i % n) as f64 - hw as f64, (i / n) as f64 - hw as f64);
        let (u, v) = (dx * c - dy * s, dx * s + dy * c); // rotate into PSF axes (dy down → −angle)
        f((u / sx).powi(2) + (v / sy).powi(2))
    }).collect();
    let t: f64 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= t);
    (k.into_iter().map(|v| v as f32).collect(), n)
}

fn validate(p: &Params) -> Result<(), String> {
    let ok = |v: f32, lo: f32, hi: f32| v.is_finite() && v > lo && v <= hi;
    let (sigma, aspect, angle, extra) = match p.psf {
        Psf::Gaussian { sigma, aspect, angle_deg } => (sigma, aspect, angle_deg, true),
        Psf::Moffat { sigma, beta, aspect, angle_deg } => (sigma, aspect, angle_deg, ok(beta, 0.0, 100.0)),
        Psf::VarShape { sigma, shape, aspect, angle_deg } => (sigma, aspect, angle_deg, ok(shape, 0.0, 100.0)),
    };
    if !ok(sigma, 0.0, 50.0) || !ok(aspect, 0.0, 1.0) || !angle.is_finite() || !extra { return Err("PSF: σ in (0,50], aspect in (0,1], shape/β > 0".into()); }
    if psf_kernel(&p.psf).1 == 2 * MAX_HW + 1 { return Err(format!("PSF too wide (kernel over {0}×{0})", 2 * MAX_HW + 1)); }
    if p.iterations > 1000 { return Err("iterations ≤ 1000".into()); }
    if let Some(l) = &p.regularization {
        // [oracle] PixInsight rejects threshold 0 / reduction 0; the table has 5 rows.
        if l.is_empty() || l.len() > 5 || !l.iter().all(|&(t, r)| ok(t, 0.0, 20.0) && ok(r, 0.0, 1.0)) {
            return Err("regularisation: 1–5 layers, threshold in (0,20], reduction in (0,1]".into());
        }
    }
    if let Some(d) = p.deringing { if !(d.is_finite() && (0.0..=1.0).contains(&d)) { return Err("deringing amount in [0,1]".into()); } }
    Ok(())
}

/// Correlation with a rank-1 kernel kx ⊗ ky, half-sample symmetric borders ([oracle]). `ky`/`kx` are (offset, weight).
fn sep_corr(p: &[f32], w: usize, h: usize, kx: &[(isize, f32)], ky: &[(isize, f32)]) -> Vec<f32> {
    let pad = kx.iter().map(|t| t.0.unsigned_abs()).max().unwrap_or(0);
    let mut t = vec![0.0f32; w * h];
    t.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        let row: Vec<f32> = (0..w + 2 * pad).map(|i| p[y * w + mirror(i as isize - pad as isize, w)]).collect();
        for &(d, k) in kx { let s = &row[(pad as isize + d) as usize..][..w]; o.iter_mut().zip(s).for_each(|(o, v)| *o += k * v); }
    });
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        for &(d, k) in ky { let s = &t[mirror(y as isize + d, h) * w..][..w]; o.iter_mut().zip(s).for_each(|(o, v)| *o += k * v); }
    });
    out
}

/// Kernel ready to apply: separable when rank-1 (axis-aligned Gaussian), else direct 2-D.
/// ponytail: direct 2-D costs n² taps per pixel per convolution (2 per iteration): σ 2 elliptical → 169 taps, about
/// 13× the separable path; at the 129² cap it is ~16k taps. Add FFT convolution when elliptical/wide PSFs matter.
enum Conv { Sep(Vec<(isize, f32)>, Vec<(isize, f32)>), Full(Vec<f32>, usize) }

impl Conv {
    fn new(p: &Psf) -> Self {
        let (k, n) = psf_kernel(p);
        let (hw, c) = (n / 2, k[(n / 2) * n + n / 2]);
        let rank1 = (0..n * n).all(|i| (k[i] * c - k[(i / n) * n + hw] * k[hw * n + i % n]).abs() <= 1e-6 * c * c);
        if !rank1 { return Conv::Full(k, n); }
        let col: f32 = (0..n).map(|j| k[j * n + hw]).sum();
        let row: f32 = (0..n).map(|i| k[hw * n + i]).sum();
        let tap = |v: Vec<f32>, s: f32| v.into_iter().enumerate().map(|(i, x)| (i as isize - hw as isize, x / s)).filter(|t| t.1 != 0.0).collect();
        Conv::Sep(tap((0..n).map(|i| k[hw * n + i]).collect(), row), tap((0..n).map(|j| k[j * n + hw]).collect(), col))
    }
    /// PSF is point-symmetric, so correlation = convolution and K* = K.
    fn apply(&self, p: &[f32], w: usize, h: usize) -> Vec<f32> {
        match self {
            Conv::Sep(kx, ky) => sep_corr(p, w, h, kx, ky),
            Conv::Full(k, n) => {
                let hw = n / 2;
                let padded: Vec<f32> = (0..h).flat_map(|y| (0..w + 2 * hw).map(move |i| (y, i)))
                    .map(|(y, i)| p[y * w + mirror(i as isize - hw as isize, w)]).collect();
                let pw = w + 2 * hw;
                let mut out = vec![0.0f32; w * h];
                out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
                    for j in 0..*n {
                        let r = &padded[mirror(y as isize + j as isize - hw as isize, h) * pw..][..pw];
                        for i in 0..*n {
                            let kv = k[j * n + i];
                            if kv == 0.0 { continue; }
                            o.iter_mut().zip(&r[i..i + w]).for_each(|(o, v)| *o += kv * v);
                        }
                    }
                });
                out
            }
        }
    }
}

/// White-noise σ of B3 starlet layer j relative to layer 1 (2-D, computed from the filter bank; Starck & Murtagh).
const B3_NOISE: [f32; 5] = [1.0, 0.225_263_45, 0.095_989_96, 0.046_270_34, 0.022_928_89];

/// Regularise the RL residual ([oracle], exact): B3 starlet of r; σ₁ = k-sigma noise of layer 1 (same estimator as
/// MultiscaleLinearTransform); layer j threshold T = t_j·σ₁·B3_NOISE[j]. Coefficients |w| < T are removed except for
/// the fraction (1 − reduction)·|w|/T, i.e. r −= w·(1 − (1 − red)·|w|/T). Larger ones are kept.
fn regularize(r: &mut [f32], keep: Option<&[bool]>, w: usize, h: usize, layers: &[(f32, f32)]) {
    let mut c = r.to_vec();
    let mut s1 = 0.0;
    for (j, &(t, red)) in layers.iter().enumerate() {
        let s = 1isize << j;
        let taps = [(-2 * s, 1.0 / 16.0), (-s, 0.25), (0, 0.375), (s, 0.25), (2 * s, 1.0 / 16.0)];
        let next = sep_corr(&c, w, h, &taps, &taps);
        let wl: Vec<f32> = c.iter().zip(&next).map(|(a, b)| a - b).collect();
        if j == 0 {
            s1 = match keep { Some(k) => layer_sigma(&wl.iter().zip(k).filter(|p| *p.1).map(|p| *p.0).collect::<Vec<_>>()), None => layer_sigma(&wl) };
        }
        let tt = t * s1 * B3_NOISE[j];
        if tt > 0.0 {
            r.par_iter_mut().zip(&wl).for_each(|(r, &v)| if v.abs() < tt { *r -= v * (1.0 - (1.0 - red) * v.abs() / tt) });
        }
        c = next;
    }
}

/// No-data mask (design choice): NaN, ≤ 0, or fill — pixels whose whole 5×5 neighbourhood equals the most frequent
/// exact value on the image edge (registration/integration fill is a flat constant, 1.56e-4 on the Rosette stack).
/// Flatness, not frequency, decides: quantised sky repeats values but is never flat over 5×5 with noise. The result is
/// grown by 2 px so the partial-coverage ramp at a stack edge is not sharpened into an overshoot. Masked pixels keep
/// their input value.
/// No-data pixels, **not grown**: NaN, ≤ 0, or a flat fill constant left by registration/integration (flat 5×5 areas
/// of the most common positive edge value). `data_mask` grows this by 2 px and inverts it.
pub(crate) fn nodata_mask(f: &[f32], w: usize, h: usize) -> Vec<bool> {
    let mut edge: Vec<u32> = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, y * w + w - 1]))
        .map(|i| f[i]).filter(|v| *v > 0.0).map(f32::to_bits).collect();
    edge.sort_unstable();
    let fill = edge.chunk_by(|a, b| a == b).max_by_key(|r| r.len()).map(|r| f32::from_bits(r[0]));
    let mut nd: Vec<bool> = f.iter().map(|&v| !(v > 0.0)).collect(); // NaN > 0 is false
    if let Some(c) = fill {
        let eq: Vec<f32> = f.iter().map(|&v| if v == c { 1.0 } else { 0.0 }).collect();
        let flat = rank_filter(&rank_filter(&eq, w, h, 2, false), w, h, 2, true);
        flat.iter().zip(nd.iter_mut()).for_each(|(&e, n)| if e == 1.0 { *n = true });
    }
    nd
}

fn data_mask(f: &[f32], w: usize, h: usize) -> Vec<bool> {
    let nd: Vec<f32> = nodata_mask(f, w, h).iter().map(|&b| if b { 1.0 } else { 0.0 }).collect();
    if nd.iter().all(|&v| v == 0.0) { return vec![true; w * h]; }
    rank_filter(&nd, w, h, 2, true).iter().map(|&v| v == 0.0).collect()
}

/// Deringing floor (design choice), applied once after the iterations. For each star bright enough to ring (smoothed
/// peak > 5σ_n above its annulus), the floor inside r ≤ hw + 1 is the median of the *input* over the annulus
/// r ∈ [hw + 1, 2·hw] (hw = kernel half-width ≈ 1.3 FWHM) minus (1 − amount)·σ_n: the level just outside the ring.
/// Overlaps take the lower floor. A pixel below the floor is raised to it; nothing outside the star discs changes.
/// History (Rosette GUI crop, mean profile of stars ranked 20–200): floors at local minima of f or K ⊛ f, openings and
/// cell-median backgrounds sat 1–2σ under the surroundings (dark halos) or, with small cells, over-filled into a
/// bright halo. Lifting inside the iterations pushed the deficit outward (RL lowers the surroundings to compensate).
fn deringing_floor(f: &[f32], m: &[bool], kw: &[f32], w: usize, h: usize, k: &Conv, amount: f32) -> Vec<f32> {
    let hw = match k { Conv::Sep(kx, _) => kx.iter().map(|t| t.0.unsigned_abs()).max().unwrap_or(0), Conv::Full(_, n) => n / 2 }.max(1) as isize;
    let mut s = k.apply(&f.iter().zip(m).map(|(&v, &b)| if b { v } else { 0.0 }).collect::<Vec<_>>(), w, h);
    s.iter_mut().zip(kw).zip(m).for_each(|((v, &d), &b)| *v = if b && d > 1e-6 { *v / d } else { f32::NAN });
    let sn = crate::grade::pixel_noise(&f.iter().zip(m).map(|(&v, &b)| if b { v } else { f32::NAN }).collect::<Vec<_>>(), w, 1);
    let sn = if sn.is_finite() { sn } else { 0.0 };
    let mut floor = vec![f32::NAN; w * h];
    if w < 3 || h < 3 { return floor; }
    let (r_in, r_out) = (hw + 1, 2 * hw);
    let inb = |x: isize, y: isize| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h;
    for y in 1..h - 1 { for x in 1..w - 1 {
        let v = s[y * w + x];
        // local maximum of the smoothed input (3×3)
        if !v.is_finite() || (-1..=1isize).any(|dy| (-1..=1isize).any(|dx| (dx, dy) != (0, 0) && !(s[(y as isize + dy) as usize * w + (x as isize + dx) as usize] < v))) { continue; }
        let ann: Vec<f32> = (-r_out..=r_out).flat_map(|dy| (-r_out..=r_out).map(move |dx| (dx, dy)))
            .filter(|&(dx, dy)| { let d = dx * dx + dy * dy; d >= r_in * r_in && d <= r_out * r_out })
            .map(|(dx, dy)| (x as isize + dx, y as isize + dy))
            .filter(|&(xx, yy)| inb(xx, yy) && m[yy as usize * w + xx as usize]).map(|(xx, yy)| f[yy as usize * w + xx as usize]).collect();
        if ann.len() < 8 { continue; }
        let bg = median(&ann);
        if !(v - bg > 5.0 * sn) { continue; }
        let fl = bg - (1.0 - amount) * sn;
        for dy in -r_in..=r_in { for dx in -r_in..=r_in {
            let (xx, yy) = (x as isize + dx, y as isize + dy);
            if dx * dx + dy * dy > r_in * r_in || !inb(xx, yy) { continue; }
            let i = yy as usize * w + xx as usize;
            if m[i] && !(floor[i] <= fl) { floor[i] = fl; }
        }}
    }}
    floor
}

/// RL on one plane. No-data pixels ([`data_mask`]) are masked out of the data term and the update is renormalised by
/// K ⊛ mask (design choice; PixInsight 1.9.6 does not mask and rings at a zero border). With no masked pixels this
/// is exactly PixInsight's update u ← u · K ⊛ (f′ / K ⊛ u), f′ = K ⊛ u + reg(f − K ⊛ u).
/// `done`/`total`: iterations finished before this plane and overall, for the progress fraction.
fn rl_plane(f: &[f32], w: usize, h: usize, k: &Conv, p: &Params, pr: &Progress, done: usize, total: usize) -> Result<Vec<f32>, String> {
    let m = data_mask(f, w, h);
    let masked = m.iter().any(|&b| !b);
    let kw_data = k.apply(&m.iter().map(|&b| b as u8 as f32).collect::<Vec<_>>(), w, h);
    let kw = masked.then_some(&kw_data);
    let norm = |v: &mut [f32]| if let Some(kw) = kw { v.par_iter_mut().zip(kw.par_iter()).for_each(|(v, &d)| *v = if d > 1e-6 { *v / d } else { 0.0 }) };
    let lb = p.deringing.filter(|&a| a > 0.0).map(|_| deringing_floor(f, &m, &kw_data, w, h, k, p.deringing.unwrap_or(0.0)));
    pr.check()?;
    let mut u: Vec<f32> = f.iter().zip(&m).map(|(&v, &b)| if b { v } else { 0.0 }).collect();
    for it in 0..p.iterations {
        pr.set((done + it) as f32 / total as f32, &format!("iteration {}/{}", done + it + 1, total));
        pr.check()?;
        let mut b = k.apply(&u, w, h);
        norm(&mut b);
        pr.check()?; // three checks per iteration: ~0.3 s per iteration per 16 MP plane
        let mut r: Vec<f32> = (0..w * h).map(|i| if m[i] { f[i] - b[i] } else { 0.0 }).collect();
        if let Some(l) = &p.regularization { regularize(&mut r, masked.then_some(&m[..]), w, h, l); }
        pr.check()?;
        let q: Vec<f32> = (0..w * h).map(|i| if m[i] && b[i] > 0.0 { (b[i] + r[i]) / b[i] } else { 0.0 }).collect();
        let mut c = k.apply(&q, w, h);
        norm(&mut c);
        u.par_iter_mut().enumerate().for_each(|(i, u)| *u = if m[i] { *u * c[i] } else { 0.0 });
    }
    if let Some(lb) = &lb {
        // masked pixels are never lifted (they stay 0 in u and keep their input value below)
        u.par_iter_mut().zip(lb).zip(&m).for_each(|((u, &l), &b)| if b && l.is_finite() && *u < l { *u = l });
    }
    // [oracle] output clamped to [0,1] once at the end (per-iteration clamping diverges by 8e-3); masked pixels keep input
    Ok((0..w * h).map(|i| if m[i] { u[i].clamp(0.0, 1.0) } else { f[i] }).collect())
}

pub fn apply(img: &Image, p: &Params) -> Result<Image, String> { apply_with(img, p, Progress::none()) }

/// [`apply`] with cancellation (checked three times per RL iteration) and a fraction over all planes' iterations.
pub fn apply_with(img: &Image, p: &Params, progress: &Progress) -> Result<Image, String> {
    if img.width == 0 || img.height == 0 || img.channels == 0 { return Err("empty image".into()); }
    validate(p)?;
    let mut out = img.clone();
    if p.iterations == 0 { return Ok(out); }
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let k = Conv::new(&p.psf);
    if p.luminance_only && img.channels > 1 {
        // design choice (PixInsight's toLuminance works on a nonlinear L*, not reproduced). Y = channel mean; the change
        // ΔY = Y′ − Y is shared out by the pixel's colour *above the sky*: c′ = c + ΔY·s_c,
        // s_c = max(0, c − bg_c + κ) / (Y − bg_Y + κ), κ = 3σ_Y. Bright signal → its own colour; sky-level pixels (rings,
        // background) → neutral (s_c → 1). Scaling the whole c (c·Y′/Y) would carry the tinted sky pedestal into star
        // cores and its complement into the rings. Σ_c s_c / channels = 1 when no clamp, so Y moves exactly by ΔY.
        let y = img.luminance();
        let y2 = rl_plane(&y, w, h, &k, p, progress, 0, p.iterations)?;
        let (bgy, sy) = median_sigma(&y);
        let kappa = 3.0 * sy.max(1e-6);
        for c in 0..img.channels {
            let bgc = median(img.plane(c));
            out.data[c * n..(c + 1) * n].par_iter_mut().enumerate().for_each(|(i, v)| {
                let d = y2[i] - y[i];
                if d.is_finite() && d != 0.0 {
                    let s = (*v - bgc + kappa).max(0.0) / (y[i] - bgy + kappa).max(kappa);
                    *v = (*v + d * s).clamp(0.0, 1.0);
                }
            });
        }
    } else {
        for c in 0..img.channels { let o = rl_plane(img.plane(c), w, h, &k, p, progress, c * p.iterations, img.channels * p.iterations)?; out.data[c * n..(c + 1) * n].copy_from_slice(&o); }
    }
    Ok(out)
}

/// Weighted least-squares fit of ln(v − bg) = c₀ + c₁x + c₂y + c₃x² + c₄xy + c₅y² (weights (v − bg)², Caruana) over
/// pixels above 10 % of the peak → Gaussian covariance (σxx, σxy, σyy). Wings are excluded, so a Moffat-like star
/// reads its core width (a too-wide PSF is what makes RL ring).
fn fit_star(lum: &[f32], w: usize, cx: usize, cy: usize, r: usize, bg: f32) -> Option<[f64; 3]> {
    let peak = lum[cy * w + cx] - bg;
    let mut a = [[0.0f64; 6]; 6];
    let mut b = [0.0f64; 6];
    for y in cy - r..=cy + r { for x in cx - r..=cx + r {
        let v = lum[y * w + x] - bg;
        if !(v > 0.1 * peak) { continue; }
        let (dx, dy) = (x as f64 - cx as f64, y as f64 - cy as f64);
        let row = [1.0, dx, dy, dx * dx, dx * dy, dy * dy];
        let wt = (v as f64).powi(2);
        for i in 0..6 { b[i] += wt * row[i] * (v as f64).ln(); for j in 0..6 { a[i][j] += wt * row[i] * row[j]; } }
    }}
    // Gaussian elimination with partial pivoting
    for i in 0..6 {
        let piv = (i..6).max_by(|&p, &q| a[p][i].abs().total_cmp(&a[q][i].abs()))?;
        a.swap(i, piv); b.swap(i, piv);
        if a[i][i].abs() < 1e-12 { return None; }
        for j in i + 1..6 { let f = a[j][i] / a[i][i]; for k in i..6 { a[j][k] -= f * a[i][k]; } b[j] -= f * b[i]; }
    }
    let mut c = [0.0; 6];
    for i in (0..6).rev() { c[i] = (b[i] - (i + 1..6).map(|k| a[i][k] * c[k]).sum::<f64>()) / a[i][i]; }
    // precision matrix P = −2·[[c3, c4/2], [c4/2, c5]]; covariance = P⁻¹
    let (pxx, pxy, pyy) = (-2.0 * c[3], -c[4], -2.0 * c[5]);
    let det = pxx * pyy - pxy * pxy;
    if !(pxx > 0.0 && det > 0.0) { return None; }
    Some([pyy / det, -pxy / det, pxx / det])
}

/// Measure the image's average star PSF (design choice): bright, unsaturated, isolated stars away from no-data,
/// each fitted with an elliptical Gaussian core ([`fit_star`]); the median covariance gives σ (major axis), aspect
/// and angle. Aspect ≥ 0.9 is snapped to a circular PSF of the geometric-mean σ (within measurement scatter, and
/// the separable path is ~6× faster).
pub fn estimate_psf(img: &Image) -> Result<Psf, String> {
    let (w, h) = (img.width, img.height);
    if w < 32 || h < 32 { return Err("image too small to measure stars".into()); }
    let lum = img.luminance();
    let (_, noise) = median_sigma(&lum);
    let stars = detect_stars(img, 2000);
    let pos: Vec<(f32, f32)> = stars.iter().map(|s| (s.x, s.y)).collect();
    let covs: Vec<[f64; 3]> = stars.par_iter().take(500).filter_map(|s| {
        let (cx, cy) = (s.x.round() as usize, s.y.round() as usize);
        if !(s.x.is_finite() && s.y.is_finite()) || cx < 8 || cy < 8 || cx + 8 >= w || cy + 8 >= h { return None; }
        let peak = lum[cy * w + cx];
        if !(peak < 0.95) { return None; }
        let mut hr = 1;
        while hr < 16 && cx + hr < w && lum[cy * w + cx + hr] > 0.5 * peak { hr += 1; }
        let r = (3 * hr).max(4);
        let ro = r + 4;
        if cx < ro || cy < ro || cx + ro >= w || cy + ro >= h { return None; }
        let win: Vec<f32> = (cy - ro..=cy + ro).flat_map(|y| lum[y * w + cx - ro..=y * w + cx + ro].to_vec()).collect();
        if win.iter().any(|v| !(*v > 0.0)) { return None; } // no-data / border nearby
        let n = 2 * ro + 1;
        let ann: Vec<f32> = (0..n * n).filter(|&i| { let (x, y) = ((i % n) as isize - ro as isize, (i / n) as isize - ro as isize); let d = x * x + y * y; d > (r * r) as isize && d <= (ro * ro) as isize }).map(|i| win[i]).collect();
        let bg = median(&ann);
        if !(peak - bg > 20.0 * noise.max(1e-6)) { return None; }
        if win.iter().filter(|&&v| v >= bg + 0.97 * (peak - bg)).count() > 3 { return None; } // flat top: saturated
        let iso = (2 * r) as f32;
        if pos.iter().any(|&(x, y)| { let d = (x - s.x).powi(2) + (y - s.y).powi(2); d > 1.0 && d < iso * iso }) { return None; }
        fit_star(&lum, w, cx, cy, r, bg)
    }).collect();
    if covs.len() < 5 { return Err(format!("only {} usable stars (need 5)", covs.len())); }
    let med = |j: usize| median(&covs.iter().map(|c| c[j] as f32).collect::<Vec<_>>()) as f64;
    let (sxx, sxy, syy) = (med(0), med(1), med(2));
    let (tr, det) = (sxx + syy, sxx * syy - sxy * sxy);
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let (l1, l2) = (tr / 2.0 + disc, (tr / 2.0 - disc).max(1e-6));
    let (a, b) = (l1.sqrt() as f32, l2.sqrt() as f32);
    if b / a >= 0.9 { return Ok(Psf::Gaussian { sigma: (a * b).sqrt(), aspect: 1.0, angle_deg: 0.0 }); }
    // major-axis direction (dx, dy down) → counter-clockwise angle with y up
    let (ex, ey) = if sxy.abs() > 1e-12 { (l1 - syy, sxy) } else if sxx >= syy { (1.0, 0.0) } else { (0.0, 1.0) };
    let mut ang = (-ey).atan2(ex).to_degrees() as f32;
    if ang <= -90.0 { ang += 180.0 } else if ang > 90.0 { ang -= 180.0 }
    Ok(Psf::Gaussian { sigma: a, aspect: b / a, angle_deg: ang })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grade;

    fn field(w: usize, h: usize, sigma: f32, noise: f32, seed: u32) -> Image {
        let mut s = seed;
        let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 };
        let mut img = Image::new(w, h, 1);
        // star centres kept 12 px inside the frame; saturating_sub keeps frames under 24 px from underflowing
        let (sw, sh) = (w.saturating_sub(24) as f32, h.saturating_sub(24) as f32);
        let stars: Vec<(f32, f32, f32)> = (0..60).map(|_| (12.0 + u() * sw, 12.0 + u() * sh, 0.02 + 0.15 * u())).collect();
        for y in 0..h { for x in 0..w {
            let mut v = 0.05;
            for &(sx, sy, a) in &stars { v += a * (-((x as f32 - sx).powi(2) + (y as f32 - sy).powi(2)) / (2.0 * sigma * sigma)).exp(); }
            img.data[y * w + x] = v + noise * (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos();
        }}
        img
    }
    fn plain(sigma: f32, it: usize) -> Params { Params { psf: Psf::Gaussian { sigma, aspect: 1.0, angle_deg: 0.0 }, iterations: it, regularization: None, ..Params::default() } }

    #[test]
    fn kernel_normalised_symmetric_sized() {
        for p in [Psf::Gaussian { sigma: 2.0, aspect: 1.0, angle_deg: 0.0 }, Psf::VarShape { sigma: 2.0, shape: 1.0, aspect: 0.5, angle_deg: 30.0 },
                  Psf::Moffat { sigma: 2.0, beta: 4.0, aspect: 0.7, angle_deg: -20.0 }] {
            let (k, n) = psf_kernel(&p);
            assert!(n % 2 == 1 && k.len() == n * n);
            assert!((k.iter().sum::<f32>() - 1.0).abs() < 1e-5);
            assert!((0..n * n).all(|i| (k[i] - k[n * n - 1 - i]).abs() < 1e-7), "point-symmetric");
        }
        // [oracle] sizes: σ 1 → 7, 1.5 → 11, 2 → 13, 4 → 25; VarShape k = 1 σ 2 → 19, k = 6 → 7
        for (s, n) in [(1.0, 7), (1.5, 11), (2.0, 13), (4.0, 25)] { assert_eq!(psf_kernel(&Psf::Gaussian { sigma: s, aspect: 1.0, angle_deg: 0.0 }).1, n); }
        assert_eq!(psf_kernel(&Psf::VarShape { sigma: 2.0, shape: 1.0, aspect: 1.0, angle_deg: 0.0 }).1, 19);
        assert_eq!(psf_kernel(&Psf::VarShape { sigma: 2.0, shape: 6.0, aspect: 1.0, angle_deg: 0.0 }).1, 7);
        // angle is counter-clockwise with y up: at +45° the major axis runs to (+1, −1) in (x, y-down)
        let (k, n) = psf_kernel(&Psf::Gaussian { sigma: 2.0, aspect: 0.4, angle_deg: 45.0 });
        let c = n / 2;
        assert!(k[(c - 2) * n + c + 2] > 5.0 * k[(c + 2) * n + c + 2]);
    }

    #[test]
    fn separable_equals_full() {
        let img = field(64, 48, 2.0, 0.002, 3);
        let g = Conv::new(&Psf::Gaussian { sigma: 1.7, aspect: 1.0, angle_deg: 0.0 });
        assert!(matches!(g, Conv::Sep(..)));
        let (k, n) = psf_kernel(&Psf::Gaussian { sigma: 1.7, aspect: 1.0, angle_deg: 0.0 });
        let (a, b) = (g.apply(&img.data, 64, 48), Conv::Full(k, n).apply(&img.data, 64, 48));
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-5));
        assert!(matches!(Conv::new(&Psf::Gaussian { sigma: 2.0, aspect: 0.5, angle_deg: 30.0 }), Conv::Full(..)));
    }

    #[test]
    fn rl_sharpens_and_conserves_flux() {
        let img = field(160, 120, 2.0, 0.0005, 1);
        let out = apply(&img, &Params { psf: Psf::Gaussian { sigma: 2.0, aspect: 1.0, angle_deg: 0.0 }, iterations: 20, ..Params::default() }).unwrap();
        let (g0, g1) = (grade::grade(&img, 50), grade::grade(&out, 50));
        assert!(g1.fwhm < 0.8 * g0.fwhm, "FWHM {} → {}", g0.fwhm, g1.fwhm);
        let (s0, s1) = (img.data.iter().map(|&v| v as f64).sum::<f64>(), out.data.iter().map(|&v| v as f64).sum::<f64>());
        assert!((s1 / s0 - 1.0).abs() < 0.01, "flux {s0} → {s1}");
    }

    #[test]
    fn zero_iterations_identity_and_nan_local() {
        let mut img = field(64, 64, 1.5, 0.001, 2);
        assert_eq!(apply(&img, &plain(1.5, 0)).unwrap(), img);
        img.data[30 * 64 + 30] = f32::NAN;
        let o = apply(&img, &Params { psf: Psf::Gaussian { sigma: 1.5, aspect: 1.0, angle_deg: 0.0 }, deringing: Some(0.5), ..Params::default() }).unwrap();
        assert!(o.data[30 * 64 + 30].is_nan());
        assert_eq!(o.data.iter().filter(|v| v.is_nan()).count(), 1);
    }

    #[test]
    fn zero_border_no_ringing() {
        let (w, h) = (96, 64);
        let img = field(w, h, 1.8, 0.001, 4);
        let mut z = img.clone();
        for y in 0..h { for x in 0..10 { z.data[y * w + x] = 0.0; } }
        let p = plain(1.8, 10);
        let (a, b) = (apply(&img, &p).unwrap(), apply(&z, &p).unwrap());
        assert!((0..h).all(|y| (0..10).all(|x| b.data[y * w + x] == 0.0)), "border stays black");
        // next to the border, the masked result stays close to the unbordered one (PixInsight: +0.06 overshoot)
        let col = |im: &Image, x: usize| (8..h - 8).map(|y| im.data[y * w + x]).sum::<f32>() / (h - 16) as f32;
        for x in 10..16 { assert!((col(&b, x) - col(&a, x)).abs() < 0.01, "x={x}: {} vs {}", col(&b, x), col(&a, x)); }
    }

    #[test]
    fn quantised_sky_not_masked_and_flat_fill_kept() {
        let (w, h) = (96, 64);
        let img = field(w, h, 1.8, 0.0003, 9);
        let mut q = img.clone();
        q.data.iter_mut().for_each(|v| *v = (*v * 65535.0).round() / 65535.0); // 16-bit: background repeats values
        let p = plain(1.8, 10);
        let (a, b) = (apply(&img, &p).unwrap(), apply(&q, &p).unwrap());
        assert!(a.data.iter().zip(&b.data).all(|(x, y)| (x - y).abs() < 2e-3), "quantised result diverges");
        assert!(b.data.iter().zip(&q.data).filter(|(o, i)| o != i).count() > w * h * 9 / 10, "sky masked");
        let mut z = img.clone();
        for y in 0..h { for x in 0..12 { z.data[y * w + x] = 1.5e-4; } }
        let o = apply(&z, &p).unwrap();
        assert!((0..h).all(|y| (0..12).all(|x| o.data[y * w + x] == 1.5e-4)), "fill unchanged");
        let col = |im: &Image, x: usize| (8..h - 8).map(|y| im.data[y * w + x]).sum::<f32>() / (h - 16) as f32;
        for x in 14..20 { assert!((col(&o, x) - col(&a, x)).abs() < 0.01, "x={x}"); }
    }

    #[test]
    fn deringing_leaves_fill_untouched() {
        let (w, h) = (96, 64);
        let img = field(w, h, 1.8, 0.001, 10);
        let mut z = img.clone();
        for y in 0..h { for x in 0..12 { z.data[y * w + x] = 1.5e-4; } }
        let p = Params { deringing: Some(0.5), ..plain(1.8, 10) };
        let (a, o) = (apply(&img, &p).unwrap(), apply(&z, &p).unwrap());
        assert!((0..h).all(|y| (0..12).all(|x| o.data[y * w + x] == 1.5e-4)), "fill changed");
        let col = |im: &Image, x: usize| (8..h - 8).map(|y| im.data[y * w + x]).sum::<f32>() / (h - 16) as f32;
        for x in 14..20 { assert!((col(&o, x) - col(&a, x)).abs() < 0.01, "bleed at x={x}: {} vs {}", col(&o, x), col(&a, x)); }
    }

    #[test]
    fn tiny_images_no_panic() {
        let p = Params { deringing: Some(0.5), iterations: 10, ..Params::default() };
        let mut one = Image::new(1, 1, 1); one.data[0] = 0.3;
        assert!(apply(&one, &p).unwrap().data[0].is_finite());
        assert!(estimate_psf(&one).is_err());
        let small = field(5, 4, 1.0, 0.001, 11); // smaller than the σ 2 PSF support (13×13)
        assert!(apply(&small, &p).unwrap().data.iter().all(|v| v.is_finite()));
        let mut rgb = Image::new(3, 2, 3); rgb.data.iter_mut().enumerate().for_each(|(i, v)| *v = 0.1 + 0.01 * i as f32);
        assert!(apply(&rgb, &p).is_ok());
    }

    #[test]
    fn regularization_damps_noise_and_deringing_lifts_rings() {
        let img = field(128, 96, 2.0, 0.01, 5);
        let un = apply(&img, &plain(2.0, 10)).unwrap();
        let re = apply(&img, &Params { psf: Psf::Gaussian { sigma: 2.0, aspect: 1.0, angle_deg: 0.0 }, ..Params::default() }).unwrap();
        // RL starts from the noisy input, so regularisation can only stop amplification: compare the excess
        let nz = |im: &Image| grade::pixel_noise(&im.data, 128, 1);
        let (n, n0, n1) = (nz(&img), nz(&un), nz(&re));
        assert!(n1 - n < 0.5 * (n0 - n), "noise {n} → unregularised {n0}, regularised {n1}");
        let dr = apply(&img, &Params { deringing: Some(1.0), ..plain(2.0, 10) }).unwrap();
        let low = |im: &Image| im.data.iter().cloned().fold(f32::MAX, f32::min);
        assert!(low(&dr) >= low(&un));
    }

    #[test]
    fn luminance_only_keeps_colour_ratio() {
        let m = field(64, 64, 1.6, 0.0005, 6);
        let mut img = Image::new(64, 64, 3);
        for c in 0..3 { for i in 0..64 * 64 { img.data[c * 4096 + i] = m.data[i] * [1.0, 0.6, 0.3][c]; } }
        let o = apply(&img, &Params { regularization: None, ..plain(1.6, 5) }).unwrap();
        let i = (0..4096).max_by(|&a, &b| m.data[a].total_cmp(&m.data[b])).unwrap();
        // colour of the signal above the sky is kept (sky is the same 1 : 0.6 : 0.3, so subtract per channel)
        let bg = |c: usize| crate::median(&img.data[c * 4096..(c + 1) * 4096]);
        let r = (o.data[4096 + i] - bg(1)) / (o.data[i] - bg(0));
        assert!((r - 0.6).abs() < 0.02 && o.data[i] > m.data[i], "g/r above sky {r}");
    }

    #[test]
    fn luminance_only_tinted_sky_no_colour_fringes() {
        // reddish sky (r > g > b), white stars: core colour above sky stays neutral, rings not complementary-tinted
        let (w, h) = (96, 96);
        let mut img = Image::new(w, h, 3);
        let sky = [0.08f32, 0.05, 0.03];
        let stars = [(30.0f32, 30.0f32), (66.0, 60.0), (40.0, 70.0)];
        for y in 0..h { for x in 0..w {
            let s: f32 = stars.iter().map(|&(sx, sy)| 0.4 * (-((x as f32 - sx).powi(2) + (y as f32 - sy).powi(2)) / (2.0 * 1.8 * 1.8)).exp()).sum();
            for c in 0..3 { img.data[c * w * h + y * w + x] = sky[c] + s; }
        }}
        let o = apply(&img, &Params { luminance_only: true, ..plain(1.8, 10) }).unwrap();
        let at = |c: usize, x: usize, y: usize| o.data[c * w * h + y * w + x] - sky[c];
        let core: Vec<f32> = (0..3).map(|c| at(c, 30, 30)).collect();
        assert!(core[0] > 0.4, "sharpened {core:?}");
        let m = core.iter().sum::<f32>() / 3.0;
        assert!(core.iter().all(|v| (v / m - 1.0).abs() < 0.03), "core tinted {core:?}");
        // ring ≈ 2–3 σ from the star: the (negative) change must be the same in every channel
        let ring: Vec<f32> = (0..3).map(|c| (0..360).step_by(10).map(|a| { let t = (a as f32).to_radians();
            at(c, (30.0 + 4.5 * t.cos()).round() as usize, (30.0 + 4.5 * t.sin()).round() as usize) }).sum::<f32>() / 36.0).collect();
        let rm = ring.iter().sum::<f32>() / 3.0;
        assert!(ring.iter().all(|v| (v - rm).abs() < 0.05 * rm.abs().max(1e-3)), "ring tinted {ring:?}");
    }

    #[test]
    fn estimate_psf_recovers_sigma() {
        for s in [1.5, 2.5] {
            let img = field(400, 300, s, 0.001, 7);
            match estimate_psf(&img).unwrap() {
                Psf::Gaussian { sigma, aspect, .. } => { assert!((sigma / s - 1.0).abs() < 0.1, "σ {s} → {sigma}"); assert_eq!(aspect, 1.0); }
                p => panic!("{p:?}"),
            }
        }
        assert!(estimate_psf(&Image::new(64, 64, 1)).is_err());
    }

    #[test]
    fn invalid_params_err() {
        let im = field(32, 32, 1.5, 0.001, 8);
        let bad = |p: Params| apply(&im, &p).is_err();
        assert!(bad(Params { psf: Psf::Gaussian { sigma: 0.0, aspect: 1.0, angle_deg: 0.0 }, ..Params::default() }));
        assert!(bad(Params { psf: Psf::Gaussian { sigma: f32::NAN, aspect: 1.0, angle_deg: 0.0 }, ..Params::default() }));
        assert!(bad(Params { psf: Psf::Gaussian { sigma: 2.0, aspect: 1.5, angle_deg: 0.0 }, ..Params::default() }));
        assert!(bad(Params { psf: Psf::VarShape { sigma: 40.0, shape: 0.5, aspect: 1.0, angle_deg: 0.0 }, ..Params::default() }));
        assert!(bad(Params { regularization: Some(vec![(0.0, 1.0)]), ..Params::default() }));
        assert!(bad(Params { regularization: Some(vec![(3.0, 0.0)]), ..Params::default() }));
        assert!(bad(Params { regularization: Some(vec![]), ..Params::default() }));
        assert!(bad(Params { deringing: Some(2.0), ..Params::default() }));
        assert!(apply(&Image::new(0, 4, 1), &Params::default()).is_err());
        assert!(apply(&Image::new(3, 2, 1), &Params::default()).unwrap().data.iter().all(|&v| v == 0.0));
    }

    // Latency bound only holds in the optimised build (debug: ~2.6 s per 16 MP RL pass). Runs in release only.
    #[test]
    #[cfg_attr(debug_assertions, ignore = "200 ms bound is for release builds; run with --release")]
    fn deconv_with_cancels_within_200ms() {
        // GUI-like run (regularisation on by default, deringing) long enough to still be going at 50 ms
        let img = field(2000, 2000, 2.0, 0.002, 11);
        let p = Params { iterations: 200, deringing: Some(0.5), ..Params::default() };
        let pr = crate::progress::Progress::new();
        let c = pr.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(50)); c.cancel(); std::time::Instant::now() });
        let r = apply_with(&img, &p, &pr);
        let end = std::time::Instant::now();
        let at = t.join().unwrap();
        assert_eq!(r.err().as_deref(), Some("cancelled"));
        assert!(end.duration_since(at).as_millis() < 200, "{:?}", end.duration_since(at));
    }
}
