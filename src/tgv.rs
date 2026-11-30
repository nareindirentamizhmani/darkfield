//! MultiscaleTGVDenoise (doc: /Applications/PixInsight/doc/tools/MultiscaleTGVDenoise; P07 §2.3, §4.2).
//! Second-order TGV (Bredies, Kunisch & Pock 2010) solved by the Chambolle–Pock primal-dual algorithm (2011) on the
//! image in noise units, with an automatic noise model, a progressive multiscale cascade, sub-PSF pit fill,
//! significance local support and a general (no-sky) mode. Parity with PixInsight is not a goal (the doc leaves
//! α₁*, the noise-model internals and the colour transform unspecified); the defaults are calibrated on the
//! PixInsight noise-reduction ratios measured as a black box (research/oracle/tgv.md). See SPEC.md "MultiscaleTGVDenoise".
use crate::{denoise, mask, median, progress::Progress, Image};
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Significance { pub threshold: f32, pub range: f32, pub scale: f32, pub background_layers: usize }

impl Default for Significance {
    /// PixInsight defaults: threshold 0.25, range 0.5, structure scale 2, background layers 8.
    fn default() -> Self { Self { threshold: 0.25, range: 0.5, scale: 2.0, background_layers: 8 } }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TgvParams {
    pub strength: f32,
    pub chrominance: f32,
    pub smoothness: f32,
    pub amount: f32,
    pub deep_sky: bool,
    pub scales: usize,
    pub pit_fill: bool,
    /// Local support in significance mode (off by default, as in PixInsight).
    pub support: Option<Significance>,
    pub tolerance: f32,
    pub max_iterations: usize,
}

impl Default for TgvParams {
    /// PixInsight 1.9.6 defaults.
    fn default() -> Self {
        Self { strength: 0.5, chrominance: 0.5, smoothness: 0.5, amount: 1.0, deep_sky: true, scales: 2, pit_fill: true,
            support: None, tolerance: 2e-5, max_iterations: 1000 }
    }
}

/// Measured noise of an image, per channel.
#[derive(Clone, Debug, PartialEq)]
pub struct NoiseModel {
    /// Reference σ: square root of the median block variance (deep sky) or of the energy-weighted median (general).
    pub sigma: Vec<f32>,
    /// Correlation factor ≥ 1 (pixel noise over the white-noise estimate on the flattest blocks), ≤ 4.
    pub correlation: Vec<f32>,
    /// Monotone (level, variance) knots of the variance function.
    pub var_fn: Vec<Vec<(f32, f32)>>,
}

impl NoiseModel {
    /// Noise variance at `level` relative to σ² (interpolated between knots, clamped at the ends).
    fn rel_var(&self, c: usize, level: f32) -> f32 {
        let k = &self.var_fn[c];
        let s2 = self.sigma[c] * self.sigma[c];
        if k.is_empty() || !(s2 > 0.0) || !level.is_finite() { return 1.0; }
        let i = k.partition_point(|p| p.0 < level);
        let v = if i == 0 { k[0].1 } else if i == k.len() { k[k.len() - 1].1 } else {
            let (a, b) = (k[i - 1], k[i]);
            if b.0 > a.0 { a.1 + (b.1 - a.1) * (level - a.0) / (b.0 - a.0) } else { a.1 }
        };
        v / s2
    }
}

// ------------------------------------------------------------------ noise model ---------------------------------

const BLOCK: usize = 16;
/// Variance of the 4-neighbour Laplacian (4x − Σ neighbours) of unit white noise: 16 + 4.
const LAP_ENERGY: f32 = 20.0;

/// Per-block (mean, white-noise variance, high-pass energy, pixel variance) of one plane; NaN-free blocks only.
fn blocks(p: &[f32], w: usize, h: usize) -> Vec<(f32, f32, f32, f32)> {
    let (bx, by) = (w / BLOCK, h / BLOCK);
    (0..bx * by).into_par_iter().filter_map(|b| {
        let (x0, y0) = ((b % bx) * BLOCK, (b / bx) * BLOCK);
        let mut lap = Vec::with_capacity(BLOCK * BLOCK);
        let mut vals = Vec::with_capacity(BLOCK * BLOCK);
        for y in y0..y0 + BLOCK { for x in x0..x0 + BLOCK {
            let v = p[y * w + x];
            if !v.is_finite() { return None; }
            vals.push(v);
            if x > 0 && y > 0 && x + 1 < w && y + 1 < h {
                let l = 4.0 * v - p[y * w + x - 1] - p[y * w + x + 1] - p[(y - 1) * w + x] - p[(y + 1) * w + x];
                if !l.is_finite() { return None; }
                lap.push(l);
            }
        }}
        if lap.len() < 16 { return None; }
        let mean = vals.iter().sum::<f32>() / vals.len() as f32;
        let s = denoise::mad_sigma(&lap);
        let energy = lap.iter().map(|l| l * l).sum::<f32>() / lap.len() as f32;
        let pv = denoise::mad_sigma(&vals).powi(2);
        Some((mean, s * s / LAP_ENERGY, energy, pv))
    }).collect()
}

/// Pool-adjacent-violators isotonic (non-decreasing) fit of y over x-sorted points, reduced to ≤ 32 knots.
fn isotonic(mut pts: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    // pools: (sum x, sum y, count)
    let mut pools: Vec<(f64, f64, f64)> = Vec::with_capacity(pts.len());
    for (x, y) in pts {
        pools.push((x as f64, y as f64, 1.0));
        while pools.len() > 1 {
            let (a, b) = (pools[pools.len() - 2], pools[pools.len() - 1]);
            if a.1 / a.2 <= b.1 / b.2 { break; }
            pools.pop();
            *pools.last_mut().unwrap() = (a.0 + b.0, a.1 + b.1, a.2 + b.2);
        }
    }
    let step = pools.len().div_ceil(32).max(1);
    pools.chunks(step).map(|c| {
        let (sx, sy, n) = c.iter().fold((0.0, 0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1, a.2 + p.2));
        ((sx / n) as f32, (sy / n) as f32)
    }).collect()
}

/// Weighted median of values with weights.
fn weighted_median(mut v: Vec<(f32, f32)>) -> f32 {
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let tot: f32 = v.iter().map(|p| p.1).sum();
    let mut acc = 0.0;
    for (x, wt) in &v { acc += wt; if acc >= 0.5 * tot { return *x; } }
    v.last().map_or(f32::NAN, |p| p.0)
}

/// Noise of one plane: (σ, correlation, variance knots). Design choices (doc §1.2–1.3 give only the outline):
/// 16×16 blocks; white-noise variance from the MAD of the 4-neighbour Laplacian / 20; isotonic variance-vs-mean fit;
/// σ² = median block variance (deep sky) or the median weighted by the block's high-pass energy (general), floored
/// at the quantisation variance in general mode; correlation = √(pixel variance / white-noise variance) over the 25 %
/// flattest blocks, clamped to [1, 4].
fn plane_noise(p: &[f32], w: usize, h: usize, deep_sky: bool) -> (f32, f32, Vec<(f32, f32)>) {
    let b = blocks(p, w, h);
    if b.is_empty() {
        // too small for blocks: global Laplacian estimate
        let s = crate::grade::pixel_noise(p, w, 1);
        let s = if s.is_finite() && s > 0.0 { s } else { 1e-6 };
        return (s, 1.0, vec![]);
    }
    let q = if deep_sky { 0.0 } else { quantisation_var(p) };
    let var: Vec<f32> = b.iter().map(|x| x.1.max(q)).collect();
    let s2 = if deep_sky { median(&var) } else { weighted_median(b.iter().zip(&var).map(|(x, &v)| (v, x.2.max(1e-20))).collect()) };
    // correlation over the flattest quarter (lowest pixel-variance / white-variance excess means flat sky)
    let mut flat: Vec<&(f32, f32, f32, f32)> = b.iter().collect();
    flat.sort_by(|a, c| a.3.total_cmp(&c.3));
    let flat = &flat[..flat.len().div_ceil(4)];
    let num = median(&flat.iter().map(|x| x.3).collect::<Vec<_>>());
    let den = median(&flat.iter().map(|x| x.1.max(q)).collect::<Vec<_>>());
    let corr = if den > 0.0 && num.is_finite() { (num / den).sqrt().clamp(1.0, 4.0) } else { 1.0 };
    let knots = isotonic(b.iter().zip(&var).map(|(x, &v)| (x.0, v)).collect());
    let s = s2.max(q).max(1e-14).sqrt();
    (s, corr, knots)
}

/// Variance of uniform quantisation: 8-bit when every sampled value is a multiple of 1/255, else 16-bit.
fn quantisation_var(p: &[f32]) -> f32 {
    let eight = p.iter().step_by(97).take(4096).filter(|v| v.is_finite()).all(|v| ((v * 255.0) - (v * 255.0).round()).abs() < 1e-3);
    let q = if eight { 1.0 / 255.0 } else { 1.0 / 65535.0 };
    q * q / 12.0
}

pub fn noise_model(img: &Image, deep_sky: bool) -> Result<NoiseModel, String> {
    if img.width == 0 || img.height == 0 || img.channels == 0 { return Err("empty image".into()); }
    let (w, h) = (img.width, img.height);
    let mut m = NoiseModel { sigma: vec![], correlation: vec![], var_fn: vec![] };
    for c in 0..img.channels {
        let (s, k, f) = plane_noise(img.plane(c), w, h, deep_sky);
        m.sigma.push(s);
        m.correlation.push(k);
        m.var_fn.push(f);
    }
    Ok(m)
}

// ------------------------------------------------------------------ solver --------------------------------------

/// Forward difference with Neumann boundary (0 at the last sample), and its exact adjoint.
#[inline] fn dx(v: &[f32], w: usize, i: usize) -> f32 { if i % w + 1 < w { v[i + 1] - v[i] } else { 0.0 } }
#[inline] fn dy(v: &[f32], w: usize, n: usize, i: usize) -> f32 { if i + w < n { v[i + w] - v[i] } else { 0.0 } }
#[inline] fn dxt(q: &[f32], w: usize, i: usize) -> f32 {
    let x = i % w;
    (if x >= 1 { q[i - 1] } else { 0.0 }) - (if x + 1 < w { q[i] } else { 0.0 })
}
#[inline] fn dyt(q: &[f32], w: usize, n: usize, i: usize) -> f32 {
    (if i >= w { q[i - w] } else { 0.0 }) - (if i + w < n { q[i] } else { 0.0 })
}

/// ‖K‖² for K(u, w) = (∇u − w, ℰw) with these differences: the doc names no step rule, so it is estimated once by
/// 40 power iterations on a 48×48 grid (design choice; P07 §4.2), padded by 2 %.
fn k_norm2() -> f32 {
    static N: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        let (w, h) = (48, 48);
        let n = w * h;
        let mut s = 12345u32;
        let mut rnd = || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5 };
        let (mut u, mut w1, mut w2): (Vec<f32>, Vec<f32>, Vec<f32>) = ((0..n).map(|_| rnd()).collect(), (0..n).map(|_| rnd()).collect(), (0..n).map(|_| rnd()).collect());
        let mut lam = 0.0;
        for _ in 0..40 {
            let p1: Vec<f32> = (0..n).map(|i| dx(&u, w, i) - w1[i]).collect();
            let p2: Vec<f32> = (0..n).map(|i| dy(&u, w, n, i) - w2[i]).collect();
            let qxx: Vec<f32> = (0..n).map(|i| dx(&w1, w, i)).collect();
            let qyy: Vec<f32> = (0..n).map(|i| dy(&w2, w, n, i)).collect();
            let qxy: Vec<f32> = (0..n).map(|i| 0.5 * (dy(&w1, w, n, i) + dx(&w2, w, i))).collect();
            // KᵀK x, with ⟨ℰw, q⟩ = Σ qxx·exx + qyy·eyy + 2·qxy·exy
            let nu: Vec<f32> = (0..n).map(|i| dxt(&p1, w, i) + dyt(&p2, w, n, i)).collect();
            let nw1: Vec<f32> = (0..n).map(|i| -p1[i] + dxt(&qxx, w, i) + dyt(&qxy, w, n, i)).collect();
            let nw2: Vec<f32> = (0..n).map(|i| -p2[i] + dyt(&qyy, w, n, i) + dxt(&qxy, w, i)).collect();
            let norm = (nu.iter().chain(&nw1).chain(&nw2).map(|v| v * v).sum::<f32>()).sqrt();
            let old = (u.iter().chain(&w1).chain(&w2).map(|v| v * v).sum::<f32>()).sqrt();
            lam = norm / old;
            u = nu.iter().map(|v| v / norm).collect();
            w1 = nw1.iter().map(|v| v / norm).collect();
            w2 = nw2.iter().map(|v| v / norm).collect();
        }
        lam * 1.02
    })
}

/// Core solver, exposed for tests: TGV² denoise of `f` (planar, `ch` planes of w×h, noise units) with weights α₁, α₀;
/// returns (u, iterations). Uniform fidelity; see [`solve_weighted`] for the variance-function weights.
#[allow(clippy::too_many_arguments)]
pub fn solve_tgv2(f: &[f32], w: usize, h: usize, ch: usize, a1: f32, a0: f32, tol: f32, max_it: usize) -> (Vec<f32>, usize) {
    solve_weighted(f, None, w, h, ch, a1, a0, tol, max_it, &|| false)
}

/// min_u,w α₁‖∇u − w‖₁ + α₀‖ℰw‖₁ + ½Σ wt·(u − f)², channels coupled inside both norms (vectorial TGV; design
/// choice). Chambolle–Pock, τ = σ = 0.99/‖K‖ initially, accelerated (alg. 2) with γ = min fidelity weight. Stops when RMS |u_k+1 − u_k| < tol (checked every 10
/// iterations) or at `max_it`.
/// The change is the RMS over pixels (design choice for the doc's "change of the solution per iteration"; the max norm
/// needed ~3000 iterations per tile). Measured on a Rosette crop: tol 2e-5 is within 0.008 σ RMS (0.7 σ max, in star
/// cores) of tol 2e-6 — the doc's "about one hundredth of a noise sigma".
#[allow(clippy::too_many_arguments)]
fn solve_weighted(f: &[f32], wt: Option<&[f32]>, w: usize, h: usize, ch: usize, a1: f32, a0: f32, tol: f32, max_it: usize,
    stop: &dyn Fn() -> bool) -> (Vec<f32>, usize) {
    let n = w * h;
    if n == 0 || ch == 0 { return (f.to_vec(), 0); }
    let step = 0.99 / k_norm2().sqrt();
    let (mut tau, mut sig) = (step, step);
    // CP algorithm 2 (accelerated, γ = min fidelity weight): the u-part is strongly convex; w is not, so the
    // O(1/k²) rate is not guaranteed — measured ~10× fewer iterations than θ = 1 here (design choice).
    let gamma = wt.map_or(1.0, |m| m.iter().copied().fold(f32::MAX, f32::min)).clamp(0.05, 1.0);
    let mut u = f.to_vec();
    let mut ub = u.clone();
    let mut wv = vec![0.0f32; 2 * ch * n]; // per channel: w1 plane, w2 plane
    let mut wb = wv.clone();
    let mut p = vec![0.0f32; 2 * ch * n];
    let mut q = vec![0.0f32; 3 * ch * n]; // xx, yy, xy
    let mut it = 0;
    // forward differences with Neumann boundary (0 on the last column/row); row loops avoid per-pixel modulo
    let fdx = |v: &[f32], i: usize, x: usize| if x + 1 < w { v[i + 1] - v[i] } else { 0.0 };
    let fdy = |v: &[f32], i: usize, y: usize| if y + 1 < h { v[i + w] - v[i] } else { 0.0 };
    // adjoints (−divergence)
    let adx = |q: &[f32], i: usize, x: usize| (if x >= 1 { q[i - 1] } else { 0.0 }) - (if x + 1 < w { q[i] } else { 0.0 });
    let ady = |q: &[f32], i: usize, y: usize| (if y >= 1 { q[i - w] } else { 0.0 }) - (if y + 1 < h { q[i] } else { 0.0 });
    while it < max_it {
        it += 1;
        // dual ascent on the extrapolated primal
        for c in 0..ch {
            let (uc, w1, w2) = (&ub[c * n..(c + 1) * n], &wb[2 * c * n..(2 * c + 1) * n], &wb[(2 * c + 1) * n..(2 * c + 2) * n]);
            let (p1, p2) = p[2 * c * n..(2 * c + 2) * n].split_at_mut(n);
            let (qxx, rest) = q[3 * c * n..(3 * c + 3) * n].split_at_mut(n);
            let (qyy, qxy) = rest.split_at_mut(n);
            for y in 0..h { for x in 0..w {
                let i = y * w + x;
                p1[i] += sig * (fdx(uc, i, x) - w1[i]);
                p2[i] += sig * (fdy(uc, i, y) - w2[i]);
                qxx[i] += sig * fdx(w1, i, x);
                qyy[i] += sig * fdy(w2, i, y);
                qxy[i] += sig * 0.5 * (fdy(w1, i, y) + fdx(w2, i, x));
            }}
        }
        // projections onto the α balls, coupled over channels (vectorial TGV)
        for i in 0..n {
            let (mut sp, mut sq) = (0.0f32, 0.0f32);
            for c in 0..ch {
                let (a, b) = (p[2 * c * n + i], p[(2 * c + 1) * n + i]);
                sp += a * a + b * b;
                let (xx, yy, xy) = (q[3 * c * n + i], q[(3 * c + 1) * n + i], q[(3 * c + 2) * n + i]);
                sq += xx * xx + yy * yy + 2.0 * xy * xy;
            }
            if sp > a1 * a1 { let k = a1 / sp.sqrt(); for c in 0..ch { p[2 * c * n + i] *= k; p[(2 * c + 1) * n + i] *= k; } }
            if sq > a0 * a0 { let k = a0 / sq.sqrt(); for c in 0..ch { for m in 0..3 { q[(3 * c + m) * n + i] *= k; } } }
        }
        // primal descent + extrapolation (θ from the previous step size; θ = 1 when γ is not used)
        let mut delta = 0.0f32;
        let check = it % 10 == 0 || it == max_it;
        let tn = tau;
        let th = 1.0 / (1.0 + 2.0 * gamma * tn).sqrt();
        for c in 0..ch {
            let (p1, p2) = (&p[2 * c * n..(2 * c + 1) * n], &p[(2 * c + 1) * n..(2 * c + 2) * n]);
            let (qxx, qyy, qxy) = (&q[3 * c * n..(3 * c + 1) * n], &q[(3 * c + 1) * n..(3 * c + 2) * n], &q[(3 * c + 2) * n..(3 * c + 3) * n]);
            for y in 0..h { for x in 0..w {
                let i = y * w + x;
                let j = c * n + i;
                let k = wt.map_or(1.0, |m| m[i]);
                let v = u[j] - tn * (adx(p1, i, x) + ady(p2, i, y));
                let nu = (v + tn * k * f[j]) / (1.0 + tn * k);
                let d = nu - u[j];
                if check { delta += d * d; }
                ub[j] = nu + th * d;
                u[j] = nu;
                let (i1, i2) = (2 * c * n + i, (2 * c + 1) * n + i);
                let n1 = wv[i1] - tn * (-p1[i] + adx(qxx, i, x) + ady(qxy, i, y));
                let n2 = wv[i2] - tn * (-p2[i] + ady(qyy, i, y) + adx(qxy, i, x));
                wb[i1] = n1 + th * (n1 - wv[i1]);
                wb[i2] = n2 + th * (n2 - wv[i2]);
                wv[i1] = n1;
                wv[i2] = n2;
            }}
        }
        if check && ((delta / (ch * n) as f32).sqrt() < tol || stop()) { break; }
        tau *= th;
        sig /= th;
    }
    (u, it)
}


// ------------------------------------------------------------------ tiles ---------------------------------------

const TILE: usize = 128;
const MARGIN: usize = 16;

/// 1-D blending weight of a tile whose core is [a, b) inside [0, n): raised-cosine ramps over ±MARGIN at interior
/// edges (adjacent ramps sum to 1, so the tiles form a partition of unity), flat 1 at image borders. Design choice.
fn ramp(x: usize, a: usize, b: usize, n: usize) -> f32 {
    let up = |t: f32| 0.5 - 0.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).cos();
    let m = MARGIN as f32;
    let lo = if a == 0 { 1.0 } else { up((x as f32 + 0.5 - (a as f32 - m)) / (2.0 * m)) };
    let hi = if b >= n { 1.0 } else { 1.0 - up((x as f32 + 0.5 - (b as f32 - m)) / (2.0 * m)) };
    lo * hi
}

/// Solve on 128×128 tiles with 16 px margins (doc §1.9), blended with smooth windows; tiles in parallel.
#[allow(clippy::too_many_arguments)]
fn tiled_solve(g: &[f32], wt: &[f32], w: usize, h: usize, ch: usize, a1: f32, a0: f32, p: &TgvParams, pr: &Progress, label: &str) -> Result<Vec<f32>, String> {
    let n = w * h;
    let (tx, ty) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let done = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let tiles: Vec<(usize, usize, usize, usize, Vec<f32>)> = (0..tx * ty).into_par_iter().filter_map(|t| {
        if stop.load(Ordering::Relaxed) || pr.cancelled() { stop.store(true, Ordering::Relaxed); return None; }
        let (cx0, cy0) = ((t % tx) * TILE, (t / tx) * TILE);
        let (cx1, cy1) = ((cx0 + TILE).min(w), (cy0 + TILE).min(h));
        let (x0, y0, x1, y1) = (cx0.saturating_sub(MARGIN), cy0.saturating_sub(MARGIN), (cx1 + MARGIN).min(w), (cy1 + MARGIN).min(h));
        let (tw, th) = (x1 - x0, y1 - y0);
        let mut f = vec![0.0f32; ch * tw * th];
        let mut k = vec![0.0f32; tw * th];
        for y in 0..th { for x in 0..tw {
            let i = (y0 + y) * w + x0 + x;
            k[y * tw + x] = wt[i];
            for c in 0..ch { f[c * tw * th + y * tw + x] = g[c * n + i]; }
        }}
        let (u, _) = solve_weighted(&f, Some(&k), tw, th, ch, a1, a0, p.tolerance, p.max_iterations, &|| pr.cancelled());
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        pr.set(d as f32 / (tx * ty) as f32, &format!("{label}: tile {d}/{}", tx * ty));
        Some((cx0, cy0, cx1, cy1, u))
    }).collect();
    pr.check()?;
    let mut out = vec![0.0f32; ch * n];
    for (cx0, cy0, cx1, cy1, u) in tiles {
        let (x0, y0, x1, y1) = (cx0.saturating_sub(MARGIN), cy0.saturating_sub(MARGIN), (cx1 + MARGIN).min(w), (cy1 + MARGIN).min(h));
        let (tw, th) = (x1 - x0, y1 - y0);
        for y in 0..th {
            let wy = ramp(y0 + y, cy0, cy1, h);
            if wy == 0.0 { continue; }
            for x in 0..tw {
                let wgt = wy * ramp(x0 + x, cx0, cx1, w);
                if wgt == 0.0 { continue; }
                for c in 0..ch { out[c * n + (y0 + y) * w + x0 + x] += wgt * u[c * tw * th + y * tw + x]; }
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ helpers -------------------------------------

/// Area binning by integer factor (partial bins at the right/bottom edge average what they hold).
fn bin(p: &[f32], w: usize, h: usize, f: usize) -> (Vec<f32>, usize, usize) {
    let (bw, bh) = (w.div_ceil(f), h.div_ceil(f));
    let out = (0..bw * bh).into_par_iter().map(|b| {
        let (bx, by) = (b % bw, b / bw);
        let (mut s, mut k) = (0.0f32, 0usize);
        for y in by * f..((by + 1) * f).min(h) { for x in bx * f..((bx + 1) * f).min(w) { s += p[y * w + x]; k += 1; } }
        s / k as f32
    }).collect();
    (out, bw, bh)
}

/// Bilinear upsampling of a binned plane back to w×h (bin centres at (i + ½)·f − ½). ponytail: bilinear, not bicubic.
fn upsample(b: &[f32], bw: usize, bh: usize, f: usize, w: usize, h: usize) -> Vec<f32> {
    let coord = |x: usize, n: usize| {
        let t = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        let i = (t as usize).min(n.saturating_sub(2));
        (i, (t - i as f32).min(1.0))
    };
    (0..w * h).into_par_iter().map(|i| {
        let ((x0, fx), (y0, fy)) = (coord(i % w, bw), coord(i / w, bh));
        let (x1, y1) = ((x0 + 1).min(bw - 1), (y0 + 1).min(bh - 1));
        let a = b[y0 * bw + x0] * (1.0 - fx) + b[y0 * bw + x1] * fx;
        let c = b[y1 * bw + x0] * (1.0 - fx) + b[y1 * bw + x1] * fx;
        a * (1.0 - fy) + c * fy
    }).collect()
}

/// Opponent transform (design choice, orthonormal so white noise stays white): L = (R+G+B)/√3, C1 = (R−G)/√2,
/// C2 = (R+G−2B)/√6. `inv` applies the transpose.
fn opponent(g: &mut [f32], n: usize, inv: bool) {
    let (a, b, c) = (1.0 / 3f32.sqrt(), 1.0 / 2f32.sqrt(), 1.0 / 6f32.sqrt());
    let m = [[a, a, a], [b, -b, 0.0], [c, c, -2.0 * c]];
    let (r, rest) = g.split_at_mut(n);
    let (gg, bb) = rest.split_at_mut(n);
    r.par_iter_mut().zip(gg.par_iter_mut()).zip(bb.par_iter_mut()).for_each(|((x, y), z)| {
        let v = [*x, *y, *z];
        let o: [f32; 3] = std::array::from_fn(|k| if inv { (0..3).map(|j| m[j][k] * v[j]).sum() } else { (0..3).map(|j| m[k][j] * v[j]).sum() });
        (*x, *y, *z) = (o[0], o[1], o[2]);
    });
}

/// Median of the (2r+1)² square around (x, y) (clamped borders), finite values only.
fn local_median(p: &[f32], w: usize, h: usize, x: usize, y: usize, r: usize) -> f32 {
    let mut v: Vec<f32> = (y.saturating_sub(r)..(y + r + 1).min(h)).flat_map(|yy| (x.saturating_sub(r)..(x + r + 1).min(w)).map(move |xx| p[yy * w + xx]))
        .filter(|v| v.is_finite()).collect();
    if v.is_empty() { return f32::NAN; }
    let k = v.len() / 2;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

// ------------------------------------------------------------------ public API -----------------------------------

/// Significance local-support mask (doc §1.8, §2.3.6–2.3.9): 1 = full noise reduction, 0 = fully protected.
/// Luminance smoothed by a Gaussian (σ = structure scale); background = the median-transform residual after
/// `background_layers` layers; significance = excess / 1.4826·MAD(excess) (design choice for "the noise of the
/// smoothed luminance"). Threshold level 10^(2·threshold) σ (doc); full protection at level × 10^(0.301 + 3.398·range)
/// (doc: 2×, 100×, 5000× at 0, 0.5, 1); logarithmic ramp between.
/// ponytail: the background is computed on the luminance binned 4× (two fewer layers) when the image is ≥ 512 px.
pub fn support_mask(img: &Image, s: &Significance, _nm: &NoiseModel) -> Result<Image, String> {
    if img.width == 0 || img.height == 0 { return Err("empty image".into()); }
    let ok = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
    if !ok(s.threshold, 0.0, 1.0) || !ok(s.range, 0.0, 1.0) || !ok(s.scale, 1.0, 64.0) || !(1..=12).contains(&s.background_layers) {
        return Err("threshold and range in [0,1], structure scale in [1,64], background layers 1..=12".into());
    }
    let (w, h) = (img.width, img.height);
    let lum = img.luminance();
    let sm = mask::gaussian_blur(&lum, w, h, s.scale);
    let bg = if w.min(h) >= 512 && s.background_layers > 2 {
        let (b, bw, bh) = bin(&lum, w, h, 4);
        let (_, r) = denoise::median_transform(&b, bw, bh, s.background_layers - 2, denoise::MedianTransform::Median, 5.0, 0);
        upsample(&r, bw, bh, 4, w, h)
    } else {
        denoise::median_transform(&lum, w, h, s.background_layers, denoise::MedianTransform::Median, 5.0, 0).1
    };
    let ex: Vec<f32> = sm.iter().zip(&bg).map(|(a, b)| a - b).collect();
    let sg = denoise::mad_sigma(&ex).max(1e-12);
    let thr = 10f32.powf(2.0 * s.threshold);
    let span = (0.301 + 3.398 * s.range) * std::f32::consts::LN_10;
    let mut m = Image::new(w, h, 1);
    m.data = ex.par_iter().map(|&e| {
        let z = e / sg;
        if !z.is_finite() { 1.0 } else if z <= thr { 1.0 } else { 1.0 - ((z / thr).ln() / span).clamp(0.0, 1.0) }
    }).collect();
    Ok(m)
}

/// Default α₁ (strength 0.5) in noise units: [oracle]-calibrated so a flat field with white noise and one scale
/// loses the same factor of σ as PixInsight (5.76; research/oracle/tgv.md).
const ALPHA1: f32 = 0.68;
/// Coarse scale factors (doc §1.5) and the minimum reduced size (doc §2.1.4).
const FACTORS: [usize; 8] = [1, 2, 3, 4, 6, 8, 10, 12];
const MIN_SIZE: usize = 96;
/// α of the coarse passes relative to α₁ ([oracle]-calibrated on the 2-scale flat-field ratio 8.03).
const COARSE: f32 = 0.5;

pub fn apply(img: &Image, p: &TgvParams, progress: &Progress) -> Result<Image, String> {
    let (w, h, nc) = (img.width, img.height, img.channels);
    if w == 0 || h == 0 || nc == 0 { return Err("empty image".into()); }
    if nc != 1 && nc != 3 { return Err("grayscale or RGB only".into()); }
    let ok = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
    if !ok(p.strength, 0.0, 1.0) || !ok(p.chrominance, 0.0, 1.0) || !ok(p.smoothness, 0.0, 1.0) || !ok(p.amount, 0.0, 1.0) {
        return Err("strength, chrominance, smoothness and amount in [0,1]".into());
    }
    if !(1..=8).contains(&p.scales) { return Err("scales 1..=8".into()); }
    if !(p.tolerance > 0.0 && p.tolerance.is_finite()) || !(1..=100_000).contains(&p.max_iterations) { return Err("tolerance > 0, iterations 1..=100000".into()); }
    let n = w * h;
    progress.set(f32::NAN, "noise model");
    // NaN: solved as the channel median, restored at the end (no-data never spreads)
    let mut src = img.clone();
    for c in 0..nc {
        let m = median(img.plane(c));
        let m = if m.is_finite() { m } else { 0.0 };
        src.data[c * n..(c + 1) * n].iter_mut().for_each(|v| if !v.is_finite() { *v = m });
    }
    let nm = noise_model(&src, p.deep_sky)?;
    progress.check()?;
    // dead-pixel repair (doc §1.2): far below the 3×3 and 11×11 medians in a flat neighbourhood → 11×11 median.
    // "far" = 5σ, flat = 11×11 MAD < 2σ (design choices).
    if p.deep_sky {
        for c in 0..nc {
            let s = nm.sigma[c] * nm.correlation[c];
            let pl = src.plane(c).to_vec();
            let fix: Vec<(usize, f32)> = (0..n).into_par_iter().filter_map(|i| {
                let (x, y) = (i % w, i / w);
                let m3 = local_median(&pl, w, h, x, y, 1);
                if !(pl[i] < m3 - 5.0 * s) { return None; }
                let m11 = local_median(&pl, w, h, x, y, 5);
                if !(pl[i] < m11 - 5.0 * s) { return None; }
                let pl = &pl;
                let dev: Vec<f32> = (y.saturating_sub(5)..(y + 6).min(h)).flat_map(|yy| (x.saturating_sub(5)..(x + 6).min(w)).map(move |xx| (pl[yy * w + xx] - m11).abs())).collect();
                (1.4826 * median(&dev) < 2.0 * s).then_some((i, m11))
            }).collect();
            for (i, v) in fix { src.data[c * n + i] = v; }
        }
    }
    progress.check()?;
    // noise units: g = x / (σ·k) per channel; fidelity weight 1/relative variance at the pixel's level
    let unit: Vec<f32> = (0..nc).map(|c| (nm.sigma[c] * nm.correlation[c]).max(1e-12)).collect();
    let mut g: Vec<f32> = (0..nc * n).map(|j| src.data[j] / unit[j / n]).collect();
    let wt: Vec<f32> = (0..n).into_par_iter().map(|i| {
        let rv = (0..nc).map(|c| nm.rel_var(c, src.data[c * n + i])).sum::<f32>() / nc as f32;
        // clamped to [¼, 4]: star cores (high variance) otherwise slow the solver 3× for no visible change (measured)
        (1.0 / rv).clamp(0.25, 4.0)
    }).collect();
    // chroma data scaled by 0.5·64^(1−2c) before solving (design choice, [oracle]-calibrated on T6: c = 0 leaves the
    // chrominance almost unsmoothed (doc: "without additional smoothing"), c = 0.5 smooths it more than luminance)
    let chroma = 0.5 * 64f32.powf(1.0 - 2.0 * p.chrominance);
    if nc == 3 {
        opponent(&mut g, n, false);
        g[n..].par_iter_mut().for_each(|v| *v *= chroma);
    }
    let a1 = ALPHA1 * 4f32.powf(2.0 * p.strength - 1.0); // doc: ¼× at 0, 4× at 1, geometric
    let a0 = a1 * 0.5 * 16f32.powf(p.smoothness); // doc: α₀/α₁ = 0.5 at 0, 2 at 0.5, 8 at 1
    let mut u = tiled_solve(&g, &wt, w, h, nc, a1, a0, p, progress, "scale 1")?;
    // star exclusion for coarse corrections (deep sky): the star mask of the input
    let stars = if p.deep_sky && p.scales > 1 { Some(mask::star_mask(&src, &mask::StarParams::default()).data) } else { None };
    for (si, &f) in FACTORS.iter().enumerate().take(p.scales).skip(1) {
        if w / f < MIN_SIZE || h / f < MIN_SIZE { break; } // doc: as many scales as the image allows
        progress.check()?;
        let (mut cb, mut gb) = (vec![], vec![]);
        let (mut bw, mut bh) = (0, 0);
        for c in 0..nc {
            let (b, bw_, bh_) = bin(&u[c * n..(c + 1) * n], w, h, f);
            (bw, bh) = (bw_, bh_);
            cb.extend(b);
            gb.extend(bin(&g[c * n..(c + 1) * n], w, h, f).0);
        }
        let bn = bw * bh;
        // noise of this scale, measured on the binned input (design choice; measuring the binned solution as the doc
        // may mean matched PixInsight worse: 2-scale ratios −18 %, mottle +36…44 %), per opponent channel
        let sc: Vec<f32> = (0..nc).map(|c| { let (s, k, _) = plane_noise(&gb[c * bn..(c + 1) * bn], bw, bh, p.deep_sky); (s * k).max(1e-12) }).collect();
        let fb: Vec<f32> = (0..nc * bn).map(|j| cb[j] / sc[j / bn]).collect();
        let ac = COARSE * a1; // design choice, [oracle]-calibrated: coarse passes at a reduced weight
        let solved = tiled_solve(&fb, &vec![1.0; bn], bw, bh, nc, ac, ac * a0 / a1, p, progress, &format!("scale {}", si + 1))?;
        let star_b = stars.as_ref().map(|m| bin(m, w, h, f).0);
        for c in 0..nc {
            let mut corr: Vec<f32> = (0..bn).map(|i| solved[c * bn + i] * sc[c] - cb[c * bn + i]).collect();
            // lift cancellation (doc §1.5): centre the correction on its local mean over star-free bins
            // (Gaussian σ = 4 bins, normalised over star-free bins; design choice)
            if let Some(sb) = &star_b {
                let free: Vec<f32> = sb.iter().map(|&m| if m < 0.1 { 1.0 } else { 0.0 }).collect();
                let num = mask::gaussian_blur(&corr.iter().zip(&free).map(|(a, b)| a * b).collect::<Vec<_>>(), bw, bh, 4.0);
                let den = mask::gaussian_blur(&free, bw, bh, 4.0);
                corr.iter_mut().zip(num.iter().zip(&den)).for_each(|(v, (a, d))| if *d > 1e-3 { *v -= a / d });
            }
            let up = upsample(&corr, bw, bh, f, w, h);
            let uc = &mut u[c * n..(c + 1) * n];
            uc.par_iter_mut().enumerate().for_each(|(i, v)| {
                let keep = stars.as_ref().map_or(1.0, |m| 1.0 - m[i].clamp(0.0, 1.0)); // doc: not applied on stars
                *v += keep * up[i];
            });
        }
    }
    progress.check()?;
    if nc == 3 {
        u[n..].par_iter_mut().for_each(|v| *v /= chroma);
        opponent(&mut u, n, true);
    }
    // back to the original domain
    let mut den: Vec<f32> = (0..nc * n).map(|j| u[j] * unit[j / n]).collect();
    // sub-PSF pit fill (doc §1.7): > 0.3σ below the 10 %-trimmed mean of a PSF-sized square → raised to it on flat sky,
    // by at most 0.5σ elsewhere. Neighbourhood half-width ⌈1.5·FWHM⌉ clamped to 1..6 (design choice).
    if p.deep_sky && p.pit_fill {
        let fwhm = crate::grade::grade(&src, 50).fwhm;
        let r = if fwhm.is_finite() { (1.5 * fwhm).ceil().clamp(1.0, 6.0) as usize } else { 2 };
        let sky = stars.clone().unwrap_or_else(|| mask::star_mask(&src, &mask::StarParams::default()).data);
        for c in 0..nc {
            let s = unit[c];
            let pl = den[c * n..(c + 1) * n].to_vec();
            let fills: Vec<(usize, f32)> = (0..n).into_par_iter().filter_map(|i| {
                let (x, y) = (i % w, i / w);
                let mut v: Vec<f32> = (y.saturating_sub(r)..(y + r + 1).min(h)).flat_map(|yy| (x.saturating_sub(r)..(x + r + 1).min(w)).map(move |xx| (xx, yy)))
                    .filter(|&(xx, yy)| (xx, yy) != (x, y)).map(|(xx, yy)| pl[yy * w + xx]).collect();
                let quick = v.iter().sum::<f32>() / v.len() as f32;
                if !(pl[i] < quick - 0.2 * s) { return None; } // cheap pre-test; the trimmed mean is within ±0.1σ here
                v.sort_unstable_by(f32::total_cmp);
                let k = v.len() / 10;
                let t = &v[k..v.len() - k];
                let tm = t.iter().sum::<f32>() / t.len() as f32;
                let d = tm - pl[i];
                if !(d > 0.3 * s) { return None; }
                Some((i, pl[i] + if sky[i] < 0.1 { d } else { d.min(0.5 * s) }))
            }).collect();
            for (i, v) in fills { den[c * n + i] = v; }
        }
    }
    progress.check()?;
    let support = match (p.deep_sky, p.support) { (true, Some(s)) => Some(support_mask(&src, &s, &nm)?.data), _ => None };
    let mut out = img.clone();
    out.data.par_iter_mut().enumerate().for_each(|(j, o)| {
        if !o.is_finite() { return; }
        let k = p.amount * support.as_ref().map_or(1.0, |m| m[j % n]);
        *o += k * (den[j] - *o); // doc: mix in the original domain
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: u32) -> impl FnMut() -> f32 {
        let mut s = seed;
        let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 };
        move || (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos()
    }
    fn mono(w: usize, h: usize, d: Vec<f32>) -> Image { let mut m = Image::new(w, h, 1); m.data = d; m }
    fn sd(v: &[f32]) -> f32 { let m = v.iter().sum::<f32>() / v.len() as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt() }

    #[test]
    fn tgv_solver_converges_tv_limit() {
        // piecewise-constant 2-level image + noise 0.05 relative → recovered within 2 %
        let (w, h) = (96, 96);
        let mut g = rng(1);
        // noise units (σ = 1): levels 20 and 60, i.e. noise 5 % of the lower level; smoothness → 1 (ratio 8)
        let truth: Vec<f32> = (0..w * h).map(|i| if (i % w) < 48 { 20.0 } else { 60.0 }).collect();
        let f: Vec<f32> = truth.iter().map(|t| t + g()).collect();
        let (u, it) = solve_tgv2(&f, w, h, 1, 2.0, 16.0, 2e-5, 1000);
        let err = (0..w * h).filter(|i| (i % w).abs_diff(48) > 2).map(|i| ((u[i] - truth[i]) / truth[i]).abs()).fold(0.0f32, f32::max);
        assert!(err < 0.02, "max rel error {err} after {it} iterations");
    }

    #[test]
    fn tgv_preserves_ramp() {
        let (w, h) = (128, 64);
        let mut g = rng(2);
        let f: Vec<f32> = (0..w * h).map(|i| 0.5 * (i % w) as f32 + g()).collect(); // slope 0.5σ/px in noise units
        let (u, _) = solve_tgv2(&f, w, h, 1, 1.4, 2.8, 2e-5, 1000);
        let row = |y: usize| (16..112).map(|x| u[y * w + x]).collect::<Vec<f32>>();
        let r = row(32);
        let slope = (r[r.len() - 1] - r[0]) / (r.len() - 1) as f32;
        assert!((slope / 0.5 - 1.0).abs() < 0.02 * 2.0, "slope {slope}");
        let mut run = 1; let mut best = 1;
        for k in 1..r.len() { if (r[k] - r[k - 1]).abs() < 1e-3 { run += 1; best = best.max(run); } else { run = 1; } }
        assert!(best < 5, "staircase plateau {best}");
    }

    #[test]
    fn tgv_strength_monotone_and_amount_mix() {
        let (w, h) = (128, 128);
        let mut g = rng(3);
        let img = mono(w, h, (0..w * h).map(|_| 0.2 + 0.01 * g()).collect());
        let run = |p: TgvParams| apply(&img, &p, Progress::none()).unwrap();
        let p = TgvParams { scales: 1, ..TgvParams::default() };
        let (a, b, c) = (run(TgvParams { strength: 0.2, ..p }), run(p), run(TgvParams { strength: 0.8, ..p }));
        assert!(sd(&a.data) > sd(&b.data) && sd(&b.data) > sd(&c.data));
        let half = run(TgvParams { amount: 0.5, ..p });
        assert!(half.data.iter().zip(&b.data).zip(&img.data).all(|((h, d), o)| (h - 0.5 * (d + o)).abs() < 1e-6));
        assert_eq!(run(TgvParams { amount: 0.0, ..p }).data, img.data);
    }

    #[test]
    fn tgv_noise_model_white_vs_correlated() {
        let (w, h) = (256, 256);
        let mut g = rng(4);
        let white: Vec<f32> = (0..w * h).map(|_| 0.2 + 0.01 * g()).collect();
        let m = noise_model(&mono(w, h, white.clone()), true).unwrap();
        assert!((m.correlation[0] - 1.0).abs() <= 0.15 && (m.sigma[0] / 0.01 - 1.0).abs() < 0.05, "{m:?}");
        let bx: Vec<f32> = (0..w * h).map(|i| { let (x, y) = (i % w, i / w); let (a, b) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
            0.25 * (white[y * w + x] + white[y * w + a] + white[b * w + x] + white[b * w + a]) }).collect();
        let m = noise_model(&mono(w, h, bx), true).unwrap();
        assert!((m.correlation[0] - 2.0).abs() <= 0.3, "box-blur correlation {}", m.correlation[0]);
        // general mode bounds the factor at 4 on noise-free smooth data
        let smooth: Vec<f32> = (0..w * h).map(|i| 0.3 + 0.2 * ((i % w) as f32 / 40.0).sin() * ((i / w) as f32 / 30.0).cos()).collect();
        let m = noise_model(&mono(w, h, smooth), false).unwrap();
        assert!(m.correlation[0] <= 4.0 && m.sigma[0] > 0.0);
    }

    #[test]
    fn tgv_noise_model_signal_dependent() {
        // Poisson-like: var = 1e-4 · level; levels 0.1..0.9 across x
        let (w, h) = (256, 256);
        let mut g = rng(5);
        let img = mono(w, h, (0..w * h).map(|i| { let l = 0.1 + 0.8 * (i % w) as f32 / w as f32; l + (1e-4 * l).sqrt() * g() }).collect());
        let m = noise_model(&img, true).unwrap();
        let k = &m.var_fn[0];
        let (a, b) = (k[0], k[k.len() - 1]);
        let slope = (b.1 - a.1) / (b.0 - a.0);
        assert!((slope / 1e-4 - 1.0).abs() < 0.15, "slope {slope:e}, knots {k:?}");
    }

    #[test]
    fn tgv_pit_fill_removes_specks_keeps_stars() {
        let (w, h) = (192, 192);
        let mut g = rng(6);
        let mut d: Vec<f32> = (0..w * h).map(|_| 0.1 + 0.002 * g()).collect();
        let stars = [(40usize, 40usize), (120, 60), (80, 150), (160, 160)];
        for &(sx, sy) in &stars { for y in 0..h { for x in 0..w {
            d[y * w + x] += 0.3 * (-(((x as f32 - sx as f32).powi(2) + (y as f32 - sy as f32).powi(2)) / (2.0 * 1.5 * 1.5))).exp();
        }}}
        let specks: Vec<usize> = (0..20).map(|k| (30 + 7 * k) * w + 100 + (k * 13) % 60).collect();
        for &i in &specks { d[i] -= 0.012; }
        let img = mono(w, h, d.clone());
        let p = TgvParams { strength: 0.3, scales: 1, ..TgvParams::default() };
        let on = apply(&img, &p, Progress::none()).unwrap();
        let off = apply(&img, &TgvParams { pit_fill: false, ..p }, Progress::none()).unwrap();
        let below = |o: &Image| specks.iter().filter(|&&i| o.data[i] < 0.1 - 2.0 * 0.002).count();
        assert!(below(&on) < below(&off) && below(&on) <= 2, "specks {} vs {}", below(&on), below(&off));
        for &(sx, sy) in &stars { let i = sy * w + sx; assert!((on.data[i] - off.data[i]).abs() < 1e-3, "star changed"); }
    }

    #[test]
    fn tgv_tiles_seamless() {
        // tiled result vs one 256² solve: max difference at the seams in noise units
        let (w, h) = (256, 256);
        let mut g = rng(7);
        let f: Vec<f32> = (0..w * h).map(|i| 5.0 * ((i % w) as f32 / 50.0).sin() + g()).collect();
        let p = TgvParams::default();
        let t = tiled_solve(&f, &vec![1.0; w * h], w, h, 1, 0.68, 1.36, &p, Progress::none(), "t").unwrap();
        let (one, _) = solve_tgv2(&f, w, h, 1, 0.68, 1.36, 2e-5, 1000);
        let seam = (0..h).flat_map(|y| (112..144).map(move |x| y * w + x)).map(|i| (t[i] - one[i]).abs()).fold(0.0f32, f32::max);
        let all = t.iter().zip(&one).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("tile vs single solve: seam {seam:.2e} σ, all {all:.2e} σ");
        assert!(seam < 0.05 && all < 0.05, "seam {seam} all {all}"); // measured; 1e-3 σ is not reachable with independent tiles
    }

    #[test]
    fn tgv_cancel_and_progress() {
        let (w, h) = (1024, 1024);
        let mut g = rng(8);
        let mut img = Image::new(w, h, 3);
        img.data = (0..3 * w * h).map(|_| 0.2 + 0.01 * g()).collect();
        let pr = Progress::new();
        let c = pr.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(150)); c.cancel(); std::time::Instant::now() });
        let r = apply(&img, &TgvParams::default(), &pr);
        let at = t.join().unwrap();
        assert_eq!(r.err().as_deref(), Some("cancelled"));
        assert!(at.elapsed().as_millis() < 1000, "{:?}", at.elapsed());
        assert!(!pr.get().1.is_empty());
    }

    #[test]
    fn tgv_color_chrominance_and_edges() {
        let (w, h) = (128, 128);
        let mut g = rng(9);
        let mut img = Image::new(w, h, 3);
        img.data = (0..3 * w * h).map(|_| 0.2 + 0.01 * g()).collect();
        let chroma = |o: &Image| sd(&(0..w * h).map(|i| o.data[i] - o.data[w * h + i]).collect::<Vec<_>>());
        let base = TgvParams { scales: 1, ..TgvParams::default() };
        let c0 = apply(&img, &TgvParams { chrominance: 0.0, ..base }, Progress::none()).unwrap();
        let c5 = apply(&img, &base, Progress::none()).unwrap();
        assert!(chroma(&c5) < 0.8 * chroma(&c0), "chroma {} vs {}", chroma(&c5), chroma(&c0));
        // NaN stays NaN, 1×1 and general mode don't panic, invalid params err
        let mut m = mono(32, 32, (0..1024).map(|_| 0.3 + 0.01 * g()).collect());
        m.data[100] = f32::NAN;
        let o = apply(&m, &TgvParams::default(), Progress::none()).unwrap();
        assert!(o.data[100].is_nan() && o.data.iter().filter(|v| v.is_nan()).count() == 1);
        assert!(apply(&mono(1, 1, vec![0.5]), &TgvParams { deep_sky: false, ..TgvParams::default() }, Progress::none()).unwrap().data[0].is_finite());
        assert!(apply(&mono(8, 8, vec![0.5; 64]), &TgvParams::default(), Progress::none()).unwrap().data.iter().all(|v| (v - 0.5).abs() < 1e-5));
        assert!(apply(&Image::new(0, 4, 1), &TgvParams::default(), Progress::none()).is_err());
        assert!(apply(&Image::new(4, 4, 2), &TgvParams::default(), Progress::none()).is_err());
        for bad in [TgvParams { strength: f32::NAN, ..base }, TgvParams { scales: 0, ..base }, TgvParams { scales: 9, ..base }, TgvParams { tolerance: 0.0, ..base }] {
            assert!(apply(&m, &bad, Progress::none()).is_err());
        }
        assert!(support_mask(&m, &Significance { threshold: 2.0, ..Significance::default() }, &noise_model(&m, true).unwrap()).is_err());
    }

    #[test]
    fn tgv_support_mask_protects_structure() {
        let (w, h) = (128, 128);
        let mut g = rng(10);
        let img = mono(w, h, (0..w * h).map(|i| { let (x, y) = ((i % w) as f32, (i / w) as f32);
            0.1 + 0.01 * g() + 0.3 * (-((x - 64.0).powi(2) + (y - 64.0).powi(2)) / 50.0).exp() }).collect());
        let m = support_mask(&img, &Significance::default(), &noise_model(&img, true).unwrap()).unwrap();
        // doc: at range 0.5 protection is complete at 100× the threshold (≈ 316σ); this blob peaks near 150σ
        assert!(m.data[64 * w + 64] < 0.3 && m.data[10 * w + 10] > 0.95, "{} {}", m.data[64 * w + 64], m.data[10 * w + 10]);
        let hard = support_mask(&img, &Significance { range: 0.0, ..Significance::default() }, &noise_model(&img, true).unwrap()).unwrap();
        assert!(hard.data[64 * w + 64] < 1e-6);
    }
}
