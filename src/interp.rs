//! Shared pixel interpolation layer (PixInsight "Interpolation Algorithms" doc §3–§8; equations read from its SVGs).
//! Pixel centres sit at integer coordinates. Every kernel is separable: rows first, then the column of row results.
//! Consumers: `geometry` (P02), `stack::warp` migration and Lanczos-5 (P08), mosaic reprojection (P14).
use crate::progress::Progress;
use crate::Image;
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Algo {
    Nearest, Bilinear, BicubicSpline, BicubicBSpline, Lanczos3, Lanczos4,
    MitchellNetravali, CatmullRom, CubicBSplineFilter, #[default] Auto, CardinalQuinticBSpline,
    /// 10×10, registration/FastIntegration only (doc §4.7; StarAlignment enum 6). Added by P08.
    Lanczos5,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterpOpts {
    pub algo: Algo,
    /// Clamping threshold c (doc default 0.3). `None` disables clamping (registration only). In the geometry tools
    /// c = 1 still clamps when the negative contribution exceeds the positive one (doc §6.3), which falls out of the
    /// formulas below unchanged.
    pub clamp: Option<f32>,
    /// σ of eq. 16 (doc default 1.5, range 1–5).
    pub smoothness: f32,
    /// Interpolate in linear light: sRGB-decode before, re-encode after (design choice: the working space is sRGB).
    pub gamma: bool,
}

impl Default for InterpOpts {
    fn default() -> Self { Self { algo: Algo::Auto, clamp: Some(0.3), smoothness: 1.5, gamma: false } }
}

/// Keys cubic a (eqn_0029), cubic-filter half width W (eqn_0069), quintic ceiling constants (eqn_0110/0111).
const KEYS_A: f64 = -0.5;
const FILTER_W: f64 = 2.0;
const K_S: f64 = 0.35;
const K_P: f64 = 0.7;
/// Quintic B-spline poles (Unser 1993; Thévenaz–Blu–Unser 2000): roots inside the unit circle of z⁴+26z³+66z²+26z+1.
const QUINTIC_POLES: [f64; 2] = [-0.430575347099973, -0.0430962882032647];

/// Resolve Auto for a geometry op (doc §8.1, eq. 16). `fx`, `fy` = source/output size ratios (≥ 1 when reducing).
/// Returns the algorithm and the cubic-filter radii (≥ 2, only used by the scaled filters).
/// `rotated` is kept for the U1 doc conflict; the oracle (research/oracle/geometry.md) decides what it selects.
pub fn resolve_auto(opts: &InterpOpts, fx: f64, fy: f64, rotated: bool) -> (Algo, usize, usize) {
    let s = opts.smoothness.clamp(1.0, 5.0) as f64;
    let r = |f: f64| if f.is_finite() && f > 0.0 { (s * f).floor().min(1e6) as usize } else { 0 };
    let (rx, ry) = (r(fx), r(fy));
    let algo = match opts.algo {
        Algo::Auto if (fx > 1.0 || fy > 1.0) && (rx > 2 || ry > 2) => Algo::MitchellNetravali,
        Algo::Auto => { let _ = rotated; Algo::BicubicSpline }
        a => a,
    };
    (algo, rx.max(2), ry.max(2))
}

/// Resolve Auto for registration (StarAlignment/FastIntegration, doc §8.1 eqn_0167): r = max(2, ⌈1.2·‖H(1,1) − H(0,0)‖/√2⌉)
/// with `jac` the local Jacobian [∂x/∂u, ∂x/∂v, ∂y/∂u, ∂y/∂v] of reference → target at the image centre, i.e. how
/// many target pixels one reference pixel spans. r > 4 → cubic B-spline filter, r > 2 → Mitchell–Netravali, else
/// Lanczos-3. An explicit algorithm is kept; the radius is returned either way (used only by the scaled filters).
pub fn resolve_auto_registration(opts: &InterpOpts, jac: [f64; 4]) -> (Algo, usize, usize) {
    let d = (jac[0] + jac[1]).hypot(jac[2] + jac[3]) / std::f64::consts::SQRT_2;
    let r = if d.is_finite() { ((1.2 * d).ceil().min(4096.0) as usize).max(2) } else { 2 };
    let algo = match opts.algo {
        Algo::Auto if r > 4 => Algo::CubicBSplineFilter,
        Algo::Auto if r > 2 => Algo::MitchellNetravali,
        Algo::Auto => Algo::Lanczos3,
        a => a,
    };
    (algo, r, r)
}

#[derive(Clone, Copy, PartialEq)]
enum Border { Replicate, MirrorRep, Mirror }

/// Index of `i` under a boundary rule (doc §5.1). Mirror rules reflect repeatedly so any radius fits any size.
#[inline]
fn bidx(i: isize, n: usize, b: Border) -> usize {
    let n = n as isize;
    if (0..n).contains(&i) { return i as usize; }
    match b {
        Border::Replicate => i.clamp(0, n - 1) as usize,
        Border::MirrorRep => { // −1−k → k, period 2n
            let p = 2 * n; let m = i.rem_euclid(p);
            (if m < n { m } else { p - 1 - m }) as usize
        }
        Border::Mirror => { // −k → k, period 2n−2
            if n == 1 { return 0; }
            let p = 2 * n - 2; let m = i.rem_euclid(p);
            (if m < n { m } else { p - m }) as usize
        }
    }
}

/// Keys cubic convolution kernel (eqn_0046).
fn keys(x: f64) -> f64 {
    let (a, x) = (KEYS_A, x.abs());
    if x < 1.0 { (a + 2.0) * x * x * x - (a + 3.0) * x * x + 1.0 }
    else if x < 2.0 { a * x * x * x - 5.0 * a * x * x + 8.0 * a * x - 4.0 * a } else { 0.0 }
}
/// Mitchell–Netravali (B, C) cubic (eqn_0059). (1,0) = cubic B-spline (eqn_0047), (0,½) = Keys a = −½.
fn mn(x: f64, b: f64, c: f64) -> f64 {
    let x = x.abs();
    (if x < 1.0 { (12.0 - 9.0 * b - 6.0 * c) * x * x * x + (-18.0 + 12.0 * b + 6.0 * c) * x * x + 6.0 - 2.0 * b }
     else if x < 2.0 { (-b - 6.0 * c) * x * x * x + (6.0 * b + 30.0 * c) * x * x + (-12.0 * b - 48.0 * c) * x + 8.0 * b + 24.0 * c }
     else { 0.0 }) / 6.0
}
fn bspline3(x: f64) -> f64 { mn(x, 1.0, 0.0) }
/// Quintic B-spline basis β5 (eqn_0054).
fn bspline5(x: f64) -> f64 {
    let x = x.abs();
    let p = |t: f64| if t > 0.0 { t.powi(5) } else { 0.0 };
    if x >= 3.0 { 0.0 } else { (p(3.0 - x) - 6.0 * p(2.0 - x) + 15.0 * p(1.0 - x)) / 120.0 }
}
fn sinc(x: f64) -> f64 { if x.abs() < 1e-12 { 1.0 } else { let p = std::f64::consts::PI * x; p.sin() / p } }

/// Lanczos-n weights for taps k = −n+1..n at phase d ∈ [0,1), moment-corrected (eqn_0021):
/// w′(k) = w(k) + a + b(k − d) with Σw′ = 1 and Σw′(k − d) = 0.
pub(crate) fn lanczos_weights(n: usize, d: f64, out: &mut [f64]) {
    let nn = n as f64;
    let (mut s0, mut s1, mut m1, mut m2) = (0.0, 0.0, 0.0, 0.0);
    for (i, o) in out.iter_mut().enumerate().take(2 * n) {
        let t = i as f64 - nn + 1.0 - d;
        *o = if t.abs() < nn { sinc(t) * sinc(t / nn) } else { 0.0 };
        s0 += *o; s1 += *o * t; m1 += t; m2 += t * t;
    }
    let cnt = 2.0 * nn;
    // [cnt m1; m1 m2] [a b]ᵀ = [1 − s0, −s1]ᵀ
    let det = cnt * m2 - m1 * m1;
    let (a, b) = ((((1.0 - s0) * m2) - (-s1) * m1) / det, (cnt * (-s1) - m1 * (1.0 - s0)) / det);
    for (i, o) in out.iter_mut().enumerate().take(2 * n) { *o += a + b * (i as f64 - nn + 1.0 - d); }
}

/// Lanczos clamped combination (eqn_0093). s±, w± are positive/negative contributions and weight sums (magnitudes).
fn lanczos_clamp(sp: f64, sn: f64, wp: f64, wn: f64, c: Option<f32>) -> f64 {
    let plain = |k: f64| { let d = wp - k * wn; if d.abs() > 1e-300 { (sp - k * sn) / d } else { 0.0 } };
    let Some(c) = c else { return plain(1.0) };
    let c = c as f64;
    let r = if sp > 0.0 { sn / sp } else if sn > 0.0 { f64::INFINITY } else { 0.0 };
    if r >= 1.0 { if wp > 0.0 { sp / wp } else { 0.0 } }
    else if r > c { plain(1.0 - ((r - c) / (1.0 - c)).powi(2)) }
    else { plain(1.0) }
}

/// Bicubic-spline 1-D pass with the linear clamp (eqn_0087).
fn keys_pass(p: [f64; 4], w: [f64; 4], c: Option<f32>) -> f64 {
    let f12 = w[1] * p[1] + w[2] * p[2];
    let f03 = w[0] * p[0] + w[3] * p[3];
    match c {
        Some(c) if !(-f03 < c as f64 * f12) => f12 / (w[1] + w[2]),
        _ => f12 + f03,
    }
}

/// One plane ready for sampling: quintic coefficients are prefiltered once here and shared by all threads.
pub struct Plane<'a> {
    p: &'a [f32],
    coef: Vec<f32>,
    w: usize,
    h: usize,
    algo: Algo,
    clamp: Option<f32>,
    rx: usize,
    ry: usize,
}

impl<'a> Plane<'a> {
    /// `Auto` here (no transform known) means bicubic spline; radii below 2 are raised to 2 (doc: r ≥ 2).
    pub fn new(p: &'a [f32], w: usize, h: usize, algo: Algo, opts: &InterpOpts, radii: (usize, usize)) -> Self {
        let algo = if algo == Algo::Auto { Algo::BicubicSpline } else { algo };
        let ok = w > 0 && h > 0 && p.len() >= w * h;
        let coef = if algo == Algo::CardinalQuinticBSpline && ok { prefilter_quintic(&p[..w * h], w, h) } else { vec![] };
        Self { p, coef, w: if ok { w } else { 0 }, h: if ok { h } else { 0 }, algo, clamp: opts.clamp,
               rx: radii.0.clamp(2, 4096), ry: radii.1.clamp(2, 4096) }
    }

    /// Sampling domain [oracle, Rotation/Resample/DynamicCrop]: 0 ≤ x < W, 0 ≤ y < H, i.e. from the first pixel
    /// centre to one pixel past the last; the border rules of doc §5.1 supply the missing neighbours.
    #[inline]
    pub fn inside(&self, x: f64, y: f64) -> bool {
        x >= 0.0 && y >= 0.0 && x < self.w as f64 && y < self.h as f64
    }

    #[inline]
    fn at(&self, x: isize, y: isize, b: (Border, Border)) -> f32 {
        self.p[bidx(y, self.h, b.1) * self.w + bidx(x, self.w, b.0)]
    }

    /// Value at continuous source coords (pixel centres at integers). None = outside the image, or a NaN in the
    /// footprint (as `stack::warp`; design choice, PixInsight has no NaN). No [0,1] clip here (doc §5.3 is the caller's).
    pub fn sample(&self, x: f64, y: f64) -> Option<f32> {
        if !self.inside(x, y) { return None; }
        let v = match self.algo {
            Algo::Nearest => self.at((x + 0.5).floor() as isize, (y + 0.5).floor() as isize, (Border::Replicate, Border::Replicate)) as f64,
            Algo::Bilinear => {
                let b = (Border::Replicate, Border::Replicate);
                let (x0, y0) = (x.floor(), y.floor());
                let (dx, dy) = (x - x0, y - y0);
                let (x0, y0) = (x0 as isize, y0 as isize);
                let r = |y| self.at(x0, y, b) as f64 * (1.0 - dx) + self.at(x0 + 1, y, b) as f64 * dx;
                r(y0) * (1.0 - dy) + r(y0 + 1) * dy
            }
            Algo::BicubicSpline | Algo::BicubicBSpline => {
                // doc §5.1: mirror with repetition horizontally, replicate vertically
                let b = (Border::MirrorRep, Border::Replicate);
                let k: fn(f64) -> f64 = if self.algo == Algo::BicubicSpline { keys } else { bspline3 };
                let (x0, y0) = (x.floor(), y.floor());
                let (dx, dy) = (x - x0, y - y0);
                let wx = [k(dx + 1.0), k(dx), k(1.0 - dx), k(2.0 - dx)];
                let wy = [k(dy + 1.0), k(dy), k(1.0 - dy), k(2.0 - dy)];
                let c = if self.algo == Algo::BicubicSpline { self.clamp } else { None };
                let (x0, y0) = (x0 as isize, y0 as isize);
                let mut col = [0.0; 4];
                for (j, cv) in col.iter_mut().enumerate() {
                    let yy = y0 - 1 + j as isize;
                    let p = [0, 1, 2, 3].map(|i| self.at(x0 - 1 + i, yy, b) as f64);
                    *cv = if c.is_some() { keys_pass(p, wx, c) } else { (0..4).map(|i| p[i] * wx[i]).sum() };
                }
                if c.is_some() { keys_pass(col, wy, c) } else { (0..4).map(|j| col[j] * wy[j]).sum() }
            }
            Algo::Lanczos3 | Algo::Lanczos4 | Algo::Lanczos5 => {
                let n = match self.algo { Algo::Lanczos3 => 3, Algo::Lanczos4 => 4, _ => 5 };
                let b = (Border::Mirror, Border::Mirror);
                let (x0, y0) = (x.floor(), y.floor());
                let (mut wx, mut wy) = ([0.0; 10], [0.0; 10]);
                lanczos_weights(n, x - x0, &mut wx);
                lanczos_weights(n, y - y0, &mut wy);
                let (x0, y0) = (x0 as isize - n as isize + 1, y0 as isize - n as isize + 1);
                // eq. 13/14 with the eqn_0093 clamp applied once to the 2-D sum, product weights split by sign
                let (mut sp, mut sn, mut wp, mut wn) = (0.0, 0.0, 0.0, 0.0);
                for (j, &wj) in wy[..2 * n].iter().enumerate() {
                    for (i, &wi) in wx[..2 * n].iter().enumerate() {
                        let (wk, v) = (wi * wj, self.at(x0 + i as isize, y0 + j as isize, b) as f64);
                        if wk >= 0.0 { sp += wk * v; wp += wk } else { sn -= wk * v; wn -= wk }
                    }
                }
                lanczos_clamp(sp, sn, wp, wn, self.clamp)
            }
            Algo::MitchellNetravali | Algo::CatmullRom | Algo::CubicBSplineFilter | Algo::Auto => {
                // scaled filter (eqn_0068): (2r+1)² around the nearest pixel, s = W/(r+½), normalised per axis
                let (bb, cc) = match self.algo { Algo::CatmullRom => (0.0, 0.5), Algo::CubicBSplineFilter => (1.0, 0.0), _ => (1.0 / 3.0, 1.0 / 3.0) };
                let b = (Border::MirrorRep, Border::MirrorRep);
                let (x0, y0) = ((x + 0.5).floor(), (y + 0.5).floor());
                let (dx, dy) = (x - x0, y - y0);
                let (rx, ry) = (self.rx as isize, self.ry as isize);
                let (sx, sy) = (FILTER_W / (self.rx as f64 + 0.5), FILTER_W / (self.ry as f64 + 0.5));
                let wx: Vec<f64> = (-rx..=rx).map(|i| mn(sx * (i as f64 - dx), bb, cc)).collect();
                let wy: Vec<f64> = (-ry..=ry).map(|j| mn(sy * (j as f64 - dy), bb, cc)).collect();
                let (sx_, sy_) = (wx.iter().sum::<f64>(), wy.iter().sum::<f64>());
                let (x0, y0) = (x0 as isize, y0 as isize);
                let mut acc = 0.0;
                for (j, &wj) in wy.iter().enumerate() {
                    if wj == 0.0 { continue; }
                    let yy = y0 - ry + j as isize;
                    let row: f64 = wx.iter().enumerate().map(|(i, &wi)| wi * self.at(x0 - rx + i as isize, yy, b) as f64).sum();
                    acc += wj * row;
                }
                acc / (sx_ * sy_)
            }
            Algo::CardinalQuinticBSpline => return self.quintic(x, y),
        };
        v.is_finite().then_some(v as f32)
    }

    fn quintic(&self, x: f64, y: f64) -> Option<f32> {
        let b = (Border::Mirror, Border::Mirror);
        let (fx, fy) = (x.floor(), y.floor());
        let (dx, dy) = (x - fx, y - fy);
        let (x0, y0) = (fx as isize, fy as isize);
        let wx = [-2.0, -1.0, 0.0, 1.0, 2.0, 3.0].map(|k: f64| bspline5(k - dx));
        let wy = [-2.0, -1.0, 0.0, 1.0, 2.0, 3.0].map(|k: f64| bspline5(k - dy));
        let mut f = 0.0;
        let mut win = [0f32; 36];
        for j in 0..6 {
            let yy = y0 - 2 + j as isize;
            let mut row = 0.0;
            for i in 0..6 {
                let ii = bidx(yy, self.h, b.1) * self.w + bidx(x0 - 2 + i as isize, self.w, b.0);
                row += wx[i] * self.coef[ii] as f64;
                win[j * 6 + i] = self.p[ii];
            }
            f += wy[j] * row;
        }
        if win.iter().any(|v| !v.is_finite()) { return None; }
        if let Some(c) = self.clamp {
            // floor (eqn_0098): m = min, M = median of the 6×6 window (upper middle of 36, design choice)
            let m = win.iter().copied().fold(f32::INFINITY, f32::min) as f64;
            let med = *win.select_nth_unstable_by(18, |a, b| a.total_cmp(b)).1 as f64;
            f = f.max(m - c as f64 * (med - m));
            // ceiling (eqn_0104) from the 2×2 cell and its 4×4 neighbourhood
            let px = |i: isize, j: isize| self.at(x0 + i, y0 + j, b) as f64;
            let fb = (px(0, 0) * (1.0 - dx) + px(1, 0) * dx) * (1.0 - dy) + (px(0, 1) * (1.0 - dx) + px(1, 1) * dx) * dy;
            let (mut qx, mut qy, mut dmin, mut dmax) = (0.0f64, 0.0f64, f64::INFINITY, f64::NEG_INFINITY);
            for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let ddx = px(i - 1, j) - 2.0 * px(i, j) + px(i + 1, j);
                let ddy = px(i, j - 1) - 2.0 * px(i, j) + px(i, j + 1);
                qx = qx.max(-ddx); qy = qy.max(-ddy); // magnitude of the most concave second difference, 0 if none
                dmin = dmin.min(ddx.min(ddy)); dmax = dmax.max(ddx.max(ddy));
            }
            let ceil = fb + dx * (1.0 - dx) / 2.0 * qx + dy * (1.0 - dy) / 2.0 * qy + K_P * (-dmin - K_S * dmax.max(0.0)).max(0.0);
            f = f.min(ceil);
        }
        f.is_finite().then_some(f as f32)
    }
}

/// Cardinal quintic prefilter (doc eq. 9; Unser 1993): per pole a causal and an anticausal first-order recursion,
/// rows then columns, overall gain 120, mirror (no repetition) initial conditions. NaN enters as 0 so one no-data
/// pixel does not poison its whole row; samples whose 6×6 window touches a NaN return None anyway.
// ponytail: zero-filled NaN rings faintly (0.43ⁿ per px) into the 3 px beyond a no-data edge; fill by nearest if it shows
fn prefilter_quintic(p: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut c: Vec<f64> = p.iter().map(|&v| if v.is_finite() { v as f64 } else { 0.0 }).collect();
    c.par_chunks_mut(w).for_each(|r| filter_line(r));
    let mut t = vec![0.0; w * h];
    for y in 0..h { for x in 0..w { t[x * h + y] = c[y * w + x]; } }
    t.par_chunks_mut(h).for_each(|r| filter_line(r));
    let mut out = vec![0f32; w * h];
    for x in 0..w { for y in 0..h { out[y * w + x] = t[x * h + y] as f32; } }
    out
}

fn filter_line(c: &mut [f64]) {
    let n = c.len();
    if n < 2 { return; }
    let gain: f64 = QUINTIC_POLES.iter().map(|z| (1.0 - z) * (1.0 - 1.0 / z)).product();
    c.iter_mut().for_each(|v| *v *= gain);
    for &z in &QUINTIC_POLES {
        // causal init, whole-sample symmetric extension: Σ_{k=0}^{2n−3} z^k c[mirror(k)] / (1 − z^{2n−2})
        let horizon = ((1e-12f64).ln() / z.abs().ln()).ceil() as usize;
        c[0] = if horizon < n {
            let mut s = c[0]; let mut zk = z;
            for v in c.iter().take(horizon).skip(1) { s += zk * v; zk *= z; }
            s
        } else { // exact (Thévenaz–Blu–Unser 2000): Σ_{k=0}^{2n−3} z^k c[mirror(k)] / (1 − z^{2n−2})
            let zinv = 1.0 / z;
            let mut z2n = z.powi(n as i32 - 1);
            let mut s = c[0] + z2n * c[n - 1];
            z2n *= z2n * zinv;
            let mut zn = z;
            for v in c.iter().take(n - 1).skip(1) { s += (zn + z2n) * v; zn *= z; z2n *= zinv; }
            s / (1.0 - zn * zn)
        };
        for k in 1..n { c[k] += z * c[k - 1]; }
        c[n - 1] = z / (z * z - 1.0) * (c[n - 1] + z * c[n - 2]);
        for k in (0..n - 1).rev() { c[k] = z * (c[k + 1] - c[k]); }
    }
}

/// Whole-image inverse-mapped transform: out(u, v) = src(map(u, v)). `fill` per channel where `sample` is None
/// (None = NaN, the registration semantics). Keywords, pedestal carried; CFA dropped (callers refuse CFA input).
pub fn transform(img: &Image, out_w: usize, out_h: usize, map: &(dyn Fn(f64, f64) -> (f64, f64) + Sync),
                 algo: Algo, opts: &InterpOpts, radii: (usize, usize), fill: Option<[f32; 3]>) -> Image {
    transform_with(img, out_w, out_h, map, algo, opts, radii, fill, Progress::none()).expect("never cancelled")
}

/// `transform` with progress/cancel (checked every 32 output rows).
#[allow(clippy::too_many_arguments)]
pub fn transform_with(img: &Image, out_w: usize, out_h: usize, map: &(dyn Fn(f64, f64) -> (f64, f64) + Sync),
                      algo: Algo, opts: &InterpOpts, radii: (usize, usize), fill: Option<[f32; 3]>,
                      progress: &Progress) -> Result<Image, String> {
    let mut out = Image::new(out_w, out_h, img.channels);
    out.pedestal = img.pedestal;
    out.keywords = img.keywords.clone();
    let on = out_w * out_h;
    if on == 0 { return Ok(out); }
    for c in 0..img.channels {
        let src: Vec<f32>;
        let p: &[f32] = if opts.gamma {
            src = img.plane(c).iter().map(|&v| crate::color::srgb_to_linear(v as f64) as f32).collect();
            &src
        } else { img.plane(c) };
        let plane = Plane::new(p, img.width, img.height, algo, opts, radii);
        let fv = fill.map_or(f32::NAN, |f| f[c.min(2)]);
        let dst = &mut out.data[c * on..(c + 1) * on];
        for (k, block) in dst.chunks_mut(out_w * 32).enumerate() {
            progress.check()?;
            progress.set((c as f32 + k as f32 * 32.0 / out_h as f32) / img.channels as f32, "Interpolating");
            block.par_chunks_mut(out_w).enumerate().for_each(|(r, line)| {
                let v = (k * 32 + r) as f64;
                for (u, o) in line.iter_mut().enumerate() {
                    let (x, y) = map(u as f64, v);
                    *o = match plane.sample(x, y) {
                        Some(s) if opts.gamma => crate::color::linear_to_srgb(s as f64) as f32,
                        Some(s) => s,
                        None => fv,
                    };
                }
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(algo: Algo, clamp: Option<f32>) -> InterpOpts { InterpOpts { algo, clamp, ..Default::default() } }
    const ALL: [Algo; 11] = [Algo::Nearest, Algo::Bilinear, Algo::BicubicSpline, Algo::BicubicBSpline, Algo::Lanczos3,
                             Algo::Lanczos4, Algo::MitchellNetravali, Algo::CatmullRom, Algo::CubicBSplineFilter, Algo::CardinalQuinticBSpline,
                             Algo::Lanczos5];

    #[test]
    fn quintic_poles() {
        for z in QUINTIC_POLES {
            let v = z.powi(4) + 26.0 * z.powi(3) + 66.0 * z * z + 26.0 * z + 1.0;
            assert!(v.abs() < 1e-12 && z.abs() < 1.0, "{z}: {v}");
        }
        let g: f64 = QUINTIC_POLES.iter().map(|z| (1.0 - z) * (1.0 - 1.0 / z)).product();
        assert!((g - 120.0).abs() < 1e-9, "gain {g}");
    }

    #[test]
    fn kernels_partition_of_unity() {
        for k in 0..=20 {
            let d = k as f64 / 20.0;
            let s = |f: &dyn Fn(f64) -> f64| (-3..=3).map(|i| f(i as f64 - d)).sum::<f64>();
            assert!((s(&keys) - 1.0).abs() < 1e-12);
            assert!((s(&bspline3) - 1.0).abs() < 1e-12);
            assert!((s(&|x| mn(x, 1.0 / 3.0, 1.0 / 3.0)) - 1.0).abs() < 1e-12);
            assert!((s(&bspline5) - 1.0).abs() < 1e-12);
            // Keys = MN(0, ½) (doc: agree over the whole support)
            assert!((keys(d * 2.0) - mn(d * 2.0, 0.0, 0.5)).abs() < 1e-12);
        }
    }

    #[test]
    fn lanczos_moment_correction_exact() {
        for n in [3, 4, 5] {
            for k in 0..=16 {
                let d = k as f64 / 16.0 * 0.999;
                let mut w = [0.0; 10];
                lanczos_weights(n, d, &mut w);
                let s0: f64 = w[..2 * n].iter().sum();
                let s1: f64 = w[..2 * n].iter().enumerate().map(|(i, v)| v * (i as f64 - n as f64 + 1.0 - d)).sum();
                assert!((s0 - 1.0).abs() < 1e-6 && s1.abs() < 1e-6, "n{n} d{d}: {s0} {s1}");
            }
        }
    }

    fn sample_line(p: &[f32], w: usize, h: usize, a: Algo, c: Option<f32>, pts: &[(f64, f64)]) -> Vec<f32> {
        let pl = Plane::new(p, w, h, a, &opts(a, c), (2, 2));
        pts.iter().map(|&(x, y)| pl.sample(x, y).unwrap()).collect()
    }

    #[test]
    fn keys_reproduces_quadratic() {
        let (w, h) = (12, 12);
        let f = |x: f64, y: f64| 0.1 + 0.01 * x + 0.002 * x * x + 0.003 * y * y;
        let p: Vec<f32> = (0..w * h).map(|i| f((i % w) as f64, (i / w) as f64) as f32).collect();
        let pts = [(5.3, 6.7), (4.5, 4.5), (6.9, 5.1)];
        for (v, &(x, y)) in sample_line(&p, w, h, Algo::BicubicSpline, None, &pts).iter().zip(&pts) {
            assert!((*v as f64 - f(x, y)).abs() < 1e-5, "{v} vs {}", f(x, y));
        }
    }

    #[test]
    fn interpolating_algos_reproduce_samples() {
        let (w, h) = (10, 9);
        let p: Vec<f32> = (0..w * h).map(|i| ((i * 37) % 17) as f32 / 17.0 + 0.1).collect();
        for a in [Algo::Nearest, Algo::Bilinear, Algo::BicubicSpline, Algo::Lanczos3, Algo::Lanczos4, Algo::Lanczos5, Algo::CardinalQuinticBSpline] {
            let pl = Plane::new(&p, w, h, a, &opts(a, None), (2, 2));
            for (x, y) in [(0, 0), (4, 5), (9, 8), (2, 7)] {
                let v = pl.sample(x as f64, y as f64).unwrap();
                assert!((v - p[y * w + x]).abs() < 1e-5, "{a:?} ({x},{y}) {v} vs {}", p[y * w + x]);
            }
        }
    }

    #[test]
    fn quintic_interpolates_samples() {
        let (w, h) = (16, 11);
        let p: Vec<f32> = (0..w * h).map(|i| ((i as f32) * 0.7).sin() * 0.4 + 0.5).collect();
        let pl = Plane::new(&p, w, h, Algo::CardinalQuinticBSpline, &opts(Algo::CardinalQuinticBSpline, None), (2, 2));
        for i in 0..w * h {
            let v = pl.sample((i % w) as f64, (i / w) as f64).unwrap();
            assert!((v - p[i]).abs() < 1e-5, "{i}: {v} {}", p[i]);
        }
    }

    #[test]
    fn linear_ramp_exact_for_all_interpolating() {
        let (w, h) = (20, 16);
        let p: Vec<f32> = (0..w * h).map(|i| 0.2 + 0.02 * (i % w) as f32 + 0.01 * (i / w) as f32).collect();
        for a in [Algo::Bilinear, Algo::BicubicSpline, Algo::Lanczos3, Algo::Lanczos4, Algo::Lanczos5, Algo::CardinalQuinticBSpline,
                  Algo::MitchellNetravali, Algo::CatmullRom, Algo::CubicBSplineFilter, Algo::BicubicBSpline] {
            let v = sample_line(&p, w, h, a, Some(0.3), &[(9.37, 7.81)])[0];
            let t = 0.2 + 0.02 * 9.37 + 0.01 * 7.81;
            // stretched cubic filters (r = 2, s = 0.8) are partitions of unity but not exactly first-order on the lattice
            let tol = if matches!(a, Algo::MitchellNetravali | Algo::CatmullRom | Algo::CubicBSplineFilter) { 1e-3 } else { 1e-5 };
            assert!((v - t).abs() < tol, "{a:?} {v} {t}");
        }
    }

    fn spike(w: usize, h: usize, bg: f32, peak: f32) -> Vec<f32> {
        let mut p = vec![bg; w * h]; p[(h / 2) * w + w / 2] = peak; p
    }

    #[test]
    fn bicubic_clamp_linear_on_spike() {
        let (w, h) = (15, 15);
        // isolated pixel on a zero background (doc Fig. 8): the test −f03 < c·f12 fails wherever a lobe is negative
        let p = spike(w, h, 0.0, 1.0);
        let pl = Plane::new(&p, w, h, Algo::BicubicSpline, &opts(Algo::BicubicSpline, Some(0.3)), (2, 2));
        let raw = Plane::new(&p, w, h, Algo::BicubicSpline, &opts(Algo::BicubicSpline, None), (2, 2));
        let mut undershoot = false;
        for k in 0..60 {
            let x = 4.0 + k as f64 * 0.1;
            assert!(pl.sample(x, 7.3).unwrap() >= -1e-7, "x {x}");
            undershoot |= raw.sample(x, 7.3).unwrap() < -1e-3;
        }
        assert!(undershoot, "unclamped Keys should ring");
    }

    #[test]
    fn lanczos_clamp_formula_cases() {
        // r ≥ 1: negatives dropped
        assert!((lanczos_clamp(1.0, 2.0, 1.5, 0.5, Some(0.3)) - 1.0 / 1.5).abs() < 1e-12);
        // r ≤ c: unmodified
        assert!((lanczos_clamp(1.0, 0.2, 1.2, 0.2, Some(0.3)) - 0.8).abs() < 1e-12);
        // c < r < 1: k = 1 − ((r − c)/(1 − c))²
        let (r, c) = (0.65f64, 0.3f64);
        let k = 1.0 - ((r - c) / (1.0 - c)).powi(2);
        let v = lanczos_clamp(1.0, r, 1.2, 0.2, Some(c as f32));
        assert!((v - (1.0 - k * r) / (1.2 - k * 0.2)).abs() < 1e-6);
        // clamp None: always unmodified
        assert!((lanczos_clamp(1.0, 2.0, 1.5, 0.5, None) - (-1.0)).abs() < 1e-12);
    }

    #[test]
    fn lanczos_clamped_spike_no_undershoot() {
        let (w, h) = (17, 17);
        let p = spike(w, h, 0.0, 1.0);
        let pl = Plane::new(&p, w, h, Algo::Lanczos3, &opts(Algo::Lanczos3, Some(0.3)), (2, 2));
        for k in 0..80 { let x = 4.0 + k as f64 * 0.1; assert!(pl.sample(x, 8.4).unwrap() >= -1e-7, "x {x}"); }
    }

    #[test]
    fn quintic_floor_removes_ring() {
        let (w, h) = (21, 21);
        let p = spike(w, h, 0.2, 1.0);
        let raw = Plane::new(&p, w, h, Algo::CardinalQuinticBSpline, &opts(Algo::CardinalQuinticBSpline, None), (2, 2));
        let cl = Plane::new(&p, w, h, Algo::CardinalQuinticBSpline, &opts(Algo::CardinalQuinticBSpline, Some(0.3)), (2, 2));
        let (mut lo_raw, mut lo_cl) = (1f32, 1f32);
        for k in 0..100 {
            let x = 5.0 + k as f64 * 0.1;
            lo_raw = lo_raw.min(raw.sample(x, 10.5).unwrap());
            lo_cl = lo_cl.min(cl.sample(x, 10.5).unwrap());
        }
        assert!(lo_raw < 0.19 && lo_cl >= 0.2 - 1e-6, "raw {lo_raw} clamped {lo_cl}");
    }

    #[test]
    fn quintic_ceiling_keeps_sampled_peak() {
        // a well-sampled Gaussian: the ceiling must not pull the peak below the bilinear value (sign of q terms)
        let (w, h) = (21, 21);
        let g = |x: f64, y: f64| 0.1 + 0.8 * (-((x - 10.3).powi(2) + (y - 9.8).powi(2)) / (2.0 * 1.5f64.powi(2))).exp();
        let p: Vec<f32> = (0..w * h).map(|i| g((i % w) as f64, (i / w) as f64) as f32).collect();
        let cl = Plane::new(&p, w, h, Algo::CardinalQuinticBSpline, &opts(Algo::CardinalQuinticBSpline, Some(0.3)), (2, 2));
        let bl = Plane::new(&p, w, h, Algo::Bilinear, &opts(Algo::Bilinear, None), (2, 2));
        for (x, y) in [(10.3, 9.8), (10.5, 9.5), (9.7, 10.2)] {
            let (q, b, t) = (cl.sample(x, y).unwrap(), bl.sample(x, y).unwrap(), g(x, y) as f32);
            assert!(q >= b - 1e-6 && (q - t).abs() < 0.01, "({x},{y}) quintic {q} bilinear {b} true {t}");
        }
    }

    #[test]
    fn auto_rule_thresholds() {
        let o = InterpOpts::default();
        assert_eq!(resolve_auto(&o, 1.33, 1.33, false).0, Algo::BicubicSpline);
        assert_eq!(resolve_auto(&o, 2.0, 2.0, false), (Algo::MitchellNetravali, 3, 3));
        assert_eq!(resolve_auto(&o, 0.5, 0.5, false), (Algo::BicubicSpline, 2, 2));
        assert_eq!(resolve_auto(&o, 1.0, 4.0, false), (Algo::MitchellNetravali, 2, 6));
        let l = InterpOpts { algo: Algo::Lanczos3, ..o };
        assert_eq!(resolve_auto(&l, 4.0, 4.0, false).0, Algo::Lanczos3);
    }

    #[test]
    fn auto_registration_rule() {
        let o = InterpOpts::default();
        // jac = reference → target; target→reference scale k means 1/k target px per reference px
        let j = |k: f64| [1.0 / k, 0.0, 0.0, 1.0 / k];
        assert_eq!(resolve_auto_registration(&o, j(1.0)), (Algo::Lanczos3, 2, 2));
        assert_eq!(resolve_auto_registration(&o, j(0.4)).0, Algo::MitchellNetravali);
        assert_eq!(resolve_auto_registration(&o, j(0.2)).0, Algo::CubicBSplineFilter);
        // rotation does not change the scale
        let (s, c) = 0.7f64.sin_cos();
        assert_eq!(resolve_auto_registration(&o, [c, -s, s, c]).0, Algo::Lanczos3);
        assert_eq!(resolve_auto_registration(&InterpOpts { algo: Algo::Lanczos5, ..o }, j(0.2)).0, Algo::Lanczos5);
        assert_eq!(resolve_auto_registration(&o, [f64::NAN; 4]), (Algo::Lanczos3, 2, 2));
    }

    #[test]
    fn lanczos5_partition_of_unity() {
        // moment-corrected Lanczos-5 reproduces a constant and a linear ramp at 51 phases (doc §3.2)
        let (w, h) = (30, 30);
        let c = vec![0.37f32; w * h];
        let r: Vec<f32> = (0..w * h).map(|i| 0.1 + 0.02 * (i % w) as f32 + 0.005 * (i / w) as f32).collect();
        let pc = Plane::new(&c, w, h, Algo::Lanczos5, &opts(Algo::Lanczos5, None), (2, 2));
        let pr = Plane::new(&r, w, h, Algo::Lanczos5, &opts(Algo::Lanczos5, None), (2, 2));
        for k in 0..51 {
            let (x, y) = (12.0 + k as f64 / 50.0, 14.0 + k as f64 / 70.0);
            assert!((pc.sample(x, y).unwrap() - 0.37).abs() < 1e-6, "const at {x}");
            let t = 0.1 + 0.02 * x + 0.005 * y;
            assert!((pr.sample(x, y).unwrap() as f64 - t).abs() < 1e-5, "ramp at {x}");
        }
    }

    #[test]
    fn nan_in_footprint_is_none() {
        let (w, h) = (12, 12);
        let mut p = vec![0.5f32; w * h];
        p[6 * w + 6] = f32::NAN;
        for a in ALL {
            let pl = Plane::new(&p, w, h, a, &opts(a, Some(0.3)), (2, 2));
            assert!(pl.sample(6.2, 5.9).is_none(), "{a:?}");
            assert!(pl.sample(-0.7, 3.0).is_none(), "{a:?} outside");
            // quintic (global prefilter) and Lanczos-5 (10×10, mirrored on a 12×12 image) reach the NaN from anywhere
            if !matches!(a, Algo::CardinalQuinticBSpline | Algo::Lanczos5) { assert!(pl.sample(1.0, 1.0).is_some(), "{a:?} far from NaN"); }
        }
    }

    #[test]
    fn all_algos_finite_on_tiny_images() {
        for (w, h) in [(1, 1), (2, 1), (1, 3), (3, 2)] {
            let p: Vec<f32> = (0..w * h).map(|i| 0.3 + 0.1 * i as f32).collect();
            for a in ALL {
                let pl = Plane::new(&p, w, h, a, &opts(a, Some(0.3)), (5, 5));
                assert!(pl.sample(0.2, 0.1).is_some_and(f32::is_finite), "{a:?} {w}x{h}");
            }
        }
        let pl = Plane::new(&[], 0, 0, Algo::Auto, &InterpOpts::default(), (0, 0));
        assert!(pl.sample(0.0, 0.0).is_none());
    }

    #[test]
    fn gamma_roundtrip() {
        let mut img = Image::new(8, 6, 3);
        img.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i % 23) as f32 / 23.0);
        let o = InterpOpts { gamma: true, algo: Algo::BicubicSpline, ..Default::default() };
        let out = transform(&img, 8, 6, &|u, v| (u, v), Algo::BicubicSpline, &o, (2, 2), None);
        for (a, b) in out.data.iter().zip(&img.data) { assert!((a - b).abs() < 1e-5, "{a} {b}"); }
    }

    #[test]
    fn transform_fill_and_nan() {
        let img = Image::new(4, 4, 1);
        let o = transform(&img, 3, 1, &|u, _| (u * 4.0 - 4.0, 1.0), Algo::Bilinear, &InterpOpts::default(), (2, 2), Some([0.7, 0.0, 0.0]));
        assert_eq!(o.data, vec![0.7, 0.0, 0.7]);
        let o = transform(&img, 1, 1, &|_, _| (9.0, 9.0), Algo::Bilinear, &InterpOpts::default(), (2, 2), None);
        assert!(o.data[0].is_nan());
    }
}
