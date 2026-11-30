//! Pixel-stack integration: normalisation, rejection, combination, rejection maps. See SPEC.md "Integration".
//! Rules are from the ImageIntegration reference doc; the ones marked [oracle] were confirmed against
//! PixInsight 1.9.6 as a black box (research/oracle/integration.md, tests/oracle_integration.rs).
use crate::Image;
use rayon::prelude::*;

/// Pixel combination. Codes as in PixInsight (prototype constants): Average 0, Median 1, Minimum 2, Maximum 3,
/// BiweightLocation 4 [oracle].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Combine { Mean, Median, Biweight, Minimum, Maximum }

/// Output normalisation, relative to frame 0. Location = median of the non-zero samples, scale = `ScaleEstimator`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Normalize { None, Additive, Multiplicative, AdditiveScaling, MultiplicativeScaling }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reject {
    None,
    /// Drop the `low` smallest and `high` largest values.
    MinMax { low: usize, high: usize },
    /// Drop x where (m − x)/m > low or (x − m)/m > high, m = median.
    Percentile { low: f32, high: f32 },
    Sigma { low: f32, high: f32 },
    Winsorized { low: f32, high: f32 },
    LinearFit { low: f32, high: f32 },
    /// Generalized ESD: at most `fraction`·N outliers, significance `alpha`.
    Esd { fraction: f32, alpha: f32 },
}

/// Per-frame scale for the "with scaling" normalisations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScaleEstimator {
    /// Mean |x − median| (DarkField's earlier estimator).
    AvgDev,
    /// Median |x − median|.
    Mad,
    /// Two-sided biweight midvariance: σ below and σ above the median, each from that side mirrored about the
    /// median; the frame factor averages the two ratios [oracle exact, ≤ 1.2e-8].
    Bwmv,
}

/// Which values rejection judges (PixInsight `rejectionNormalization`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RejectNorm {
    /// Use the `reject_normalized` bool (output-normalised keys when true, raw when false).
    Legacy,
    /// Raw values [oracle exact].
    None,
    /// (x − m_k)·s_0/s_k + m_0 with the two-sided BWMV scale. PixInsight's "scale + zero offset" is not reproduced.
    Scale,
    /// x·m_0/m_k [oracle exact].
    EqualizeFluxes,
}

/// Large-scale rejection on one side: (protected starlet layers ≥ 1, growth in px ≥ 1).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LargeScale { pub low: Option<(usize, usize)>, pub high: Option<(usize, usize)> }

/// PixInsight `biweight*` parameters (defaults 6, 0.5, 0.1, 2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiweightParams { pub cutoff: f32, pub epsilon: f32, pub guard: f32, pub guard_samples: usize }
impl Default for BiweightParams {
    fn default() -> Self { Self { cutoff: 6.0, epsilon: 0.5, guard: 0.1, guard_samples: 2 } }
}

/// What to do when the integrated result leaves [0, 1].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutOfRange {
    /// PixInsight's default: whole image rescaled from [min, max] to [0, 1] [oracle exact]. One bad pixel moves the
    /// whole master's background level.
    RescaleMinMax,
    /// Clamp to [0, 1] (PixInsight truncateOnOutOfRange) [oracle exact].
    Truncate,
    /// "Keep background level" (design choice): < 1e-4 of pixels out → clamp them; otherwise low side adds a
    /// recorded pedestal = −(0.01 % quantile), high side divides by the max.
    RescaleRobust,
}

#[derive(Clone, Debug)]
pub struct Params {
    pub combine: Combine,
    pub normalize: Normalize,
    pub reject: Reject,
    pub clip_low: bool,
    pub clip_high: bool,
    /// Range rejection before the main algorithm on raw values: x ≤ low / x ≥ high are dropped [oracle].
    pub range_low: Option<f32>,
    pub range_high: Option<f32>,
    /// With `reject_norm: Legacy`: reject on the output-normalised values (true) or raw values (false).
    pub reject_normalized: bool,
    /// Winsorized: samples beyond this many σ become the median while σ is estimated, first pass only (doc). 0 = off.
    pub winsorization_cutoff: f32,
    /// ESD: low-side critical values are multiplied by this (design choice; 1 = textbook ESD).
    pub esd_low_relaxation: f32,
    pub scale_estimator: ScaleEstimator,
    pub reject_norm: RejectNorm,
    pub large_scale: Option<LargeScale>,
    pub biweight: BiweightParams,
    pub out_of_range: OutOfRange,
    /// FastIntegration: reject within consecutive batches of this many frames when N exceeds it (None = whole stack).
    pub batch: Option<usize>,
}

impl Default for Params {
    /// PixInsight 1.9.6 ImageIntegration defaults (research/oracle/process-parameters.md), except: additive
    /// normalisation (DarkField's batch scales frames by transparency beforehand), and out-of-range
    /// `RescaleRobust` (user ruling: one pixel must not move the master's background level).
    fn default() -> Self {
        Self { combine: Combine::Mean, normalize: Normalize::Additive, reject: Reject::Winsorized { low: 4.0, high: 3.0 },
               clip_low: true, clip_high: true, range_low: Some(0.0), range_high: None, reject_normalized: true,
               winsorization_cutoff: 5.0, esd_low_relaxation: 1.0, scale_estimator: ScaleEstimator::Bwmv,
               reject_norm: RejectNorm::Legacy, large_scale: None, biweight: BiweightParams::default(),
               out_of_range: OutOfRange::RescaleRobust, batch: None }
    }
}

/// Facts about one integration, for logs and downstream tools (P06 drizzle reads `rescale`/`pedestal_added`).
#[derive(Clone, Debug, Default)]
pub struct IntegrationStats {
    /// (lo, hi) linearly mapped to [0, 1] by the out-of-range step; None = no rescale.
    pub rescale: Option<(f32, f32)>,
    /// Per frame, per channel: location (median of non-zero samples) and scale estimate.
    pub per_frame_location: Vec<Vec<f32>>,
    pub per_frame_scale: Vec<Vec<f32>>,
    /// Result range before the out-of-range step.
    pub out_min: f32,
    pub out_max: f32,
    pub pedestal_added: f32,
    /// Per channel, mean rejected fraction × 100.
    pub rejected_low_pct: Vec<f32>,
    pub rejected_high_pct: Vec<f32>,
}

pub struct Output {
    pub image: Image,
    /// Fraction of frames rejected low / high at each pixel (PixInsight's rejection_low/high maps) [oracle].
    pub reject_low: Image,
    pub reject_high: Image,
    pub stats: IntegrationStats,
}

fn avg_dev(p: &[f32], m: f32) -> f32 {
    let (s, n) = p.iter().filter(|v| v.is_finite() && **v != 0.0).fold((0f64, 0usize), |a, v| (a.0 + (v - m).abs() as f64, a.1 + 1));
    if n == 0 { 0.0 } else { (s / n as f64) as f32 }
}

/// Frame location: median of the non-zero samples (PixInsight ignores exact zeros here) [oracle].
fn location(p: &[f32]) -> f32 {
    let nz: Vec<f32> = p.iter().copied().filter(|v| v.is_finite() && *v != 0.0).collect();
    if nz.is_empty() { 0.0 } else { med(&nz) }
}

/// Biweight midvariance (Beers, Flynn & Gebhardt 1990): Y = (X − M)/(9·MAD), BWMV = N·Σ(X−M)²(1−Y²)⁴ / [Σ(1−Y²)(1−5Y²)]²
/// over |Y| < 1, M = median. Non-finite samples are ignored; 0 for < 2 samples or MAD = 0.
pub fn biweight_midvariance(v: &[f32]) -> f32 {
    let x: Vec<f32> = v.iter().copied().filter(|a| a.is_finite()).collect();
    if x.len() < 2 { return 0.0; }
    let m = crate::median(&x);
    let (n, num, den) = bw_sums(&x, m, 1.0);
    if den == 0.0 { 0.0 } else { (n * num / (den * den)) as f32 }
}

/// (N, Σ(x−m)²(1−y²)⁴, Σ(1−y²)(1−5y²)) with y = (x − m)/(9·MAD about m); `mirror` weights every term (2 for a side
/// mirrored about m, which has the same MAD and twice each sum).
fn bw_sums(x: &[f32], m: f32, mirror: f64) -> (f64, f64, f64) {
    let mut dev: Vec<f32> = x.iter().map(|a| (a - m).abs()).collect();
    let k = dev.len() / 2;
    let mad = if dev.is_empty() { 0.0 } else if dev.len() % 2 == 1 { *dev.select_nth_unstable_by(k, f32::total_cmp).1 } else {
        let hi = *dev.select_nth_unstable_by(k, f32::total_cmp).1;
        let lo = dev[..k].iter().copied().fold(f32::MIN, f32::max);
        0.5 * (lo + hi)
    } as f64;
    if !(mad > 0.0) { return (x.len() as f64 * mirror, 0.0, 0.0); }
    let (mut num, mut den) = (0f64, 0f64);
    for &a in x {
        let d = (a - m) as f64;
        let y = d / (9.0 * mad);
        if y.abs() < 1.0 { let y2 = y * y; num += d * d * (1.0 - y2).powi(4); den += (1.0 - y2) * (1.0 - 5.0 * y2); }
    }
    (x.len() as f64 * mirror, num * mirror, den * mirror)
}

/// √BWMV of one side of `x` about `m`, mirrored (so the side's own median is m).
fn side_sigma(x: &[f32], m: f32, low: bool) -> f32 {
    let s: Vec<f32> = x.iter().copied().filter(|&a| if low { a <= m } else { a >= m }).collect();
    let (n, num, den) = bw_sums(&s, m, 2.0);
    if den == 0.0 { 0.0 } else { ((n * num).sqrt() / den.abs()) as f32 }
}

/// Per frame and channel: (location, scale, low σ, high σ). Low/high σ are only set for `Bwmv`.
type FrameStat = (f32, f32, f32, f32);

fn frame_stats(frames: &[Image], est: ScaleEstimator) -> Vec<Vec<FrameStat>> {
    let ch = frames[0].channels;
    frames.par_iter().map(|f| (0..ch).map(|c| {
        let p = f.plane(c);
        let m = location(p);
        match est {
            ScaleEstimator::AvgDev => (m, avg_dev(p, m), 0.0, 0.0),
            ScaleEstimator::Mad => {
                let d: Vec<f32> = p.iter().filter(|v| v.is_finite() && **v != 0.0).map(|v| (v - m).abs()).collect();
                (m, if d.is_empty() { 0.0 } else { med(&d) }, 0.0, 0.0)
            }
            ScaleEstimator::Bwmv => {
                let nz: Vec<f32> = p.iter().copied().filter(|v| v.is_finite() && *v != 0.0).collect();
                let (lo, hi) = (side_sigma(&nz, m, true), side_sigma(&nz, m, false));
                (m, 0.5 * (lo + hi), lo, hi)
            }
        }
    }).collect()).collect()
}

fn ratio(a: f32, b: f32) -> f32 { if b.abs() > 1e-20 && a.is_finite() { a / b } else { 1.0 } }

/// Scale factor s_0/s_k; the two-sided form averages the low and high ratios [oracle].
fn scale_factor(r: &FrameStat, k: &FrameStat, est: ScaleEstimator) -> f32 {
    match est {
        ScaleEstimator::Bwmv => 0.5 * (ratio(r.2, k.2) + ratio(r.3, k.3)),
        _ => ratio(r.1, k.1),
    }
}

/// (off, fac, add) per frame and channel for normalisation `n`: x' = (x − off)·fac + add.
fn coeffs(st: &[Vec<FrameStat>], n: Normalize, est: ScaleEstimator) -> Vec<Vec<(f32, f32, f32)>> {
    st.iter().map(|fs| fs.iter().enumerate().map(|(c, s)| {
        let r = &st[0][c];
        match n {
            Normalize::None => (0.0, 1.0, 0.0),
            Normalize::Additive => (s.0, 1.0, r.0),                                       // [oracle] exact
            Normalize::Multiplicative => (0.0, ratio(r.0, s.0), 0.0),                     // [oracle] exact
            Normalize::AdditiveScaling => (s.0, scale_factor(r, s, est), r.0),            // [oracle] exact with Bwmv
            Normalize::MultiplicativeScaling => (0.0, ratio(r.0, s.0) * scale_factor(r, s, est), 0.0), // [oracle] exact with Bwmv
        }
    }).collect()).collect()
}

/// Per frame and channel (off, fac, add): x' = (x − off)·fac + add, for the output normalisation of `p`.
/// For P06 drizzle (RECONCILE row 24); `integrate` shares the stats pass instead of calling this.
#[allow(dead_code)]
pub(crate) fn normalization(frames: &[Image], p: &Params) -> Vec<Vec<(f32, f32, f32)>> {
    if frames.is_empty() { return vec![]; }
    coeffs(&frame_stats(frames, p.scale_estimator), p.normalize, p.scale_estimator)
}

/// The same (off, fac, add) triples from the streaming path's per-frame statistics (`frame_stats_for`), so P06 drizzle
/// normalises exactly as `integrate_stream` does without reloading frames. Reference = `stats[0]`.
pub(crate) fn normalization_from_stats(stats: &[FrameStats], p: &Params) -> Vec<Vec<(f32, f32, f32)>> {
    coeffs(stats, p.normalize, p.scale_estimator)
}

fn sd1(v: &[f32]) -> f32 {
    let n = v.len();
    if n < 2 { return 0.0; }
    let mean = v.iter().map(|&x| x as f64).sum::<f64>() / n as f64;
    (v.iter().map(|&x| (x as f64 - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt() as f32
}

/// Even-length median = mean of the middle pair [oracle: median combination].
fn med(v: &[f32]) -> f32 {
    let mut s = v.to_vec();
    s.sort_unstable_by(f32::total_cmp);
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) * 0.5 }
}

/// Removes rejected samples from `v` ((key, payload) pairs, rejection judged on key); returns (low count, high count).
/// `wcut`: Winsorization cutoff; `relax`: ESD low-side relaxation.
fn reject(v: &mut Vec<(f32, f32)>, r: Reject, cl: bool, ch: bool, wcut: f32, relax: f32) -> (usize, usize) {
    let (mut lo, mut hi) = (0usize, 0usize);
    let vals = |v: &[(f32, f32)]| v.iter().map(|p| p.0).collect::<Vec<f32>>();
    // drop x < a (low) and x > b (high); true if anything went
    let mut cut = |v: &mut Vec<(f32, f32)>, a: f32, b: f32| -> bool {
        let before = v.len();
        v.retain(|p| {
            let (l, h) = (cl && p.0 < a, ch && p.0 > b);
            lo += l as usize; hi += h as usize;
            !(l || h)
        });
        v.len() != before
    };
    match r {
        Reject::None => {}
        // [oracle] exact
        Reject::MinMax { low, high } => {
            v.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let l = if cl { low.min(v.len()) } else { 0 };
            let h = if ch { high.min(v.len() - l) } else { 0 };
            v.truncate(v.len() - h);
            v.drain(..l);
            lo += l; hi += h;
        }
        // [oracle] exact
        Reject::Percentile { low, high } => {
            let m = med(&vals(v));
            cut(v, m - low * m, m + high * m);
        }
        // [oracle] exact: median centre, sample SD (N−1), repeat while rejecting and N > 2 (a 5-frame stack showed
        // PixInsight keeps iterating at N = 3; N > 3 mismatched 2490 of 3072 pixels, N > 2 none).
        Reject::Sigma { low, high } => {
            while v.len() > 2 {
                let x = vals(v);
                let (m, s) = (med(&x), sd1(&x));
                if !cut(v, m - low * s, m + high * s) { break; }
            }
        }
        // FastIntegration doc pseudocode (eq. 16/18): t is Winsorized cumulatively; on the first outer pass only,
        // samples beyond `cut`·σ become the median first. Sample SD (N−1) [oracle: best of the variants tried].
        // PixInsight 1.9.6 differs near the boundary (1–3 probe steps of 0.0015; see SPEC).
        Reject::Winsorized { low, high } => {
            let mut c = wcut;
            while v.len() > 3 {
                let x = vals(v);
                let (mut m, mut s) = (med(&x), sd1(&x));
                let mut t = x.clone();
                for _ in 0..50 {
                    if !(s > 1e-12) { break; }
                    let (a, b) = (m - 1.5 * s, m + 1.5 * s);
                    for y in t.iter_mut() {
                        if c > 0.0 && (*y > m + c * s || *y < m - c * s) { *y = m; }
                        *y = y.clamp(a, b);
                    }
                    let s0 = s;
                    m = med(&t);
                    s = 1.134 * sd1(&t);
                    if ((s - s0) / s0).abs() <= 5e-4 { break; }
                }
                c = 0.0;
                if !cut(v, m - low * s, m + high * s) { break; }
            }
        }
        // ImageIntegration doc algorithm (L1 line through the sorted stack); differs from PixInsight 1.9.6 (see SPEC).
        Reject::LinearFit { low, high } => {
            while v.len() > 3 {
                v.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let (a, b, s) = l1_line(&vals(v));
                let before = v.len();
                let mut i = 0;
                v.retain(|p| {
                    let f = a * i as f32 + b;
                    i += 1;
                    let (l, h) = (cl && p.0 < f - low * s, ch && p.0 > f + high * s);
                    lo += l as usize; hi += h as usize;
                    !(l || h)
                });
                if v.len() == before { break; }
            }
        }
        // Textbook generalized ESD (Rosner 1983) on mean/SD; differs from PixInsight 1.9.6 (see SPEC).
        Reject::Esd { fraction, alpha } => {
            let n = v.len();
            if n < 4 { return (0, 0); }
            let r = ((fraction * n as f32) as usize).clamp(1, n - 3);
            let mut work = vals(v);
            let mut removed = vec![];
            let mut last = 0;
            for i in 1..=r {
                let mean = work.iter().sum::<f32>() / work.len() as f32;
                let s = sd1(&work);
                if !(s > 0.0) { break; }
                let j = (0..work.len()).max_by(|&a, &b| (work[a] - mean).abs().total_cmp(&(work[b] - mean).abs())).unwrap();
                let x = work.remove(j);
                let p = 1.0 - alpha as f64 / (2.0 * (n - i + 1) as f64);
                let t = t_inv(p, (n - i - 1) as f64);
                let lam = (n - i) as f64 * t / (((n - i - 1) as f64 + t * t) * (n - i + 1) as f64).sqrt();
                // design choice: the low side's critical value is relaxed by `relax` (no effect observed in 1.9.6 at 1/2/4)
                let lam = if x < mean { lam * relax.max(1.0) as f64 } else { lam };
                if ((x - mean).abs() / s) as f64 > lam { last = i; }
                removed.push((x, x < mean));
            }
            for (x, below) in removed.into_iter().take(last) {
                if (below && !cl) || (!below && !ch) { continue; }
                if let Some(k) = v.iter().position(|q| q.0 == x) { v.remove(k); }
                if below { lo += 1 } else { hi += 1 }
            }
        }
    }
    (lo, hi)
}

/// Line y = a·i + b minimising mean |y − line|, and that mean. An L1 optimum passes through two of the points;
/// O(n³) is fine for stacks of tens of frames.
fn l1_line(y: &[f32]) -> (f32, f32, f32) {
    let n = y.len();
    let mut best = (f32::MAX, 0.0, y[0]);
    for i in 0..n {
        for j in i + 1..n {
            let a = (y[j] - y[i]) / (j - i) as f32;
            let b = y[i] - a * i as f32;
            let d: f32 = y.iter().enumerate().map(|(k, v)| (v - (a * k as f32 + b)).abs()).sum();
            if d < best.0 { best = (d, a, b); }
        }
    }
    (best.1, best.2, best.0 / n as f32)
}

/// Student-t inverse CDF by bisection on the regularized incomplete beta.
fn t_inv(p: f64, nu: f64) -> f64 {
    let cdf = |t: f64| { let q = 0.5 * ibeta(nu / 2.0, 0.5, nu / (nu + t * t)); if t > 0.0 { 1.0 - q } else { q } };
    let (mut lo, mut hi) = (-100.0, 100.0);
    for _ in 0..100 { let m = 0.5 * (lo + hi); if cdf(m) < p { lo = m } else { hi = m } }
    0.5 * (lo + hi)
}

fn ln_gamma(x: f64) -> f64 {
    // Lanczos approximation, g = 7
    const C: [f64; 9] = [0.999_999_999_999_809_9, 676.520_368_121_885_1, -1_259.139_216_722_402_8, 771.323_428_777_653_1,
        -176.615_029_162_140_6, 12.507_343_278_686_905, -0.138_571_095_265_720_12, 9.984_369_578_019_572e-6, 1.505_632_735_149_311_6e-7];
    if x < 0.5 { return (std::f64::consts::PI / (std::f64::consts::PI * x).sin()).ln() - ln_gamma(1.0 - x); }
    let x = x - 1.0;
    let t = x + 7.5;
    let a = C[1..].iter().enumerate().fold(C[0], |a, (i, c)| a + c / (x + i as f64 + 1.0));
    0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + a.ln()
}

/// Regularized incomplete beta I_x(a, b) (continued fraction, Numerical Recipes form).
fn ibeta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 { return 0.0; }
    if x >= 1.0 { return 1.0; }
    let cf = |a: f64, b: f64, x: f64| {
        let fix = |d: f64| if d.abs() < 1e-30 { 1e-30 } else { d };
        let (qab, qap, qam) = (a + b, a + 1.0, a - 1.0);
        let mut c = 1.0;
        let mut d = 1.0 / fix(1.0 - qab * x / qap);
        let mut h = d;
        for m in 1..300 {
            let (m, m2) = (m as f64, 2.0 * m as f64);
            let aa = m * (b - m) * x / ((qam + m2) * (a + m2));
            d = 1.0 / fix(1.0 + aa * d); c = fix(1.0 + aa / c); h *= d * c;
            let aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2));
            d = 1.0 / fix(1.0 + aa * d); c = fix(1.0 + aa / c);
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() < 1e-12 { break; }
        }
        h
    };
    let bt = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if x < (a + 1.0) / (a + b + 2.0) { bt * cf(a, b, x) / a } else { 1.0 - bt * cf(b, a, 1.0 - x) / b }
}

/// Weighted mean of (value, weight) pairs; NaN when the weights sum to 0.
fn wmean(v: &[(f32, f32)]) -> f32 {
    let ws: f64 = v.iter().map(|q| q.1 as f64).sum();
    (v.iter().map(|q| q.0 as f64 * q.1 as f64).sum::<f64>() / ws) as f32
}

/// σ = √BWMV of `x` about centre `m` (0 when MAD = 0).
fn bw_sigma(x: &[f32], m: f32) -> f32 {
    let (n, num, den) = bw_sums(x, m, 1.0);
    if den == 0.0 { 0.0 } else { ((n * num).sqrt() / den.abs()) as f32 }
}

/// Biweight location combination of (value, weight) pairs. Reproduces most of PixInsight 1.9.6's BiweightLocation
/// (18 of 1536 pixels differ on the oracle stack, the rest ≤ 1e-6): start at the median; repeat ≤ 50 times:
/// σ = √BWMV about the current centre, centre = weighted mean of the samples within `cutoff`·σ, until it moves
/// < 1e-9. Guard: if more than max(`guard_samples`, ⌊`guard`·N⌋) samples fall outside, the plain weighted mean is
/// used [oracle, partial]. `epsilon` had no observable effect (0.01 / 0.5 / 5) and is unused.
pub fn biweight_location(v: &[(f32, f32)], p: &BiweightParams) -> f32 {
    let v: Vec<(f32, f32)> = v.iter().copied().filter(|q| q.0.is_finite() && q.1 > 0.0).collect();
    if v.is_empty() { return f32::NAN; }
    let x: Vec<f32> = v.iter().map(|q| q.0).collect();
    let mut m = med(&x);
    let mut keep = v.len();
    for _ in 0..50 {
        let s = bw_sigma(&x, m);
        if !(s > 0.0) { break; }
        let inside: Vec<(f32, f32)> = v.iter().copied().filter(|q| (q.0 - m).abs() < p.cutoff * s).collect();
        if inside.is_empty() { break; }
        keep = inside.len();
        let mn = wmean(&inside);
        let done = (mn - m).abs() < 1e-9;
        m = mn;
        if done { break; }
    }
    let cap = p.guard_samples.max((p.guard * v.len() as f32) as usize);
    if v.len() - keep > cap { wmean(&v) } else { m }
}

/// Fixed-size bitset for large-scale marks (one bit per sample: 20 frames × 16 MP × 3 ch ≈ 120 MB per side).
struct Bits(Vec<u64>);
impl Bits {
    fn new(n: usize) -> Self { Bits(vec![0; n.div_ceil(64)]) }
    fn set(&mut self, i: usize) { self.0[i >> 6] |= 1 << (i & 63); }
    fn get(&self, i: usize) -> bool { self.0[i >> 6] >> (i & 63) & 1 == 1 }
}

/// Large-scale growth of one frame's rejection plane [oracle: 6 of 6 L4 footprints]: smooth the 0/1 mask to
/// starlet scale `layers` (à trous B3 1-2-1 with holes 2^j, `denoise::starlet` residual), keep pixels ≥ 1/3 (so
/// structures smaller than the protected scales vanish), then dilate by the disc dx² + dy² ≤ g(g + 1).
fn large_scale_plane(mask: &[f32], w: usize, h: usize, layers: usize, growth: usize) -> Vec<bool> {
    let (_, c) = crate::denoise::starlet(mask, w, h, layers.max(1));
    let g = growth as isize;
    let r2 = g * (g + 1);
    let mut out = vec![false; w * h];
    // ponytail: scatter dilation, O(marked · g²); use a distance transform if growth ever gets large
    for (i, _) in c.iter().enumerate().filter(|(i, v)| **v >= 1.0 / 3.0 && mask[*i] > 0.0) {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        for dy in -g..=g {
            for dx in -g..=g {
                let (u, t) = (x + dx, y + dy);
                if dx * dx + dy * dy <= r2 && u >= 0 && t >= 0 && (u as usize) < w && (t as usize) < h { out[t as usize * w + u as usize] = true; }
            }
        }
    }
    out
}

/// One pixel stack's result: (value, #low, #high, rejected (frame, is_high) when tracked).
type Px = (f32, usize, usize, Vec<(u32, bool)>);

/// Whole-frame statistics for normalisation: per channel (location, scale, low σ, high σ). Computed once per frame
/// (e.g. right after alignment) so `integrate_stream` never needs a whole frame in memory.
pub type FrameStats = Vec<(f32, f32, f32, f32)>;

/// Statistics of one frame as `integrate` uses them: scale estimates only when `p` needs a scale.
pub fn frame_stats_for(f: &Image, p: &Params) -> FrameStats {
    if needs_scale(p) { frame_stats(std::slice::from_ref(f), p.scale_estimator).remove(0) }
    else { (0..f.channels).map(|c| (location(f.plane(c)), f32::NAN, 0.0, 0.0)).collect() }
}

fn needs_scale(p: &Params) -> bool {
    matches!(p.normalize, Normalize::AdditiveScaling | Normalize::MultiplicativeScaling) || p.reject_norm == RejectNorm::Scale
}

/// Row-strip access to N frames of one geometry: planar samples of rows `y0..y1` of every channel
/// (channel-major: c·(y1−y0)·w + (y−y0)·w + x).
pub trait RowSource: Sync {
    fn rows(&self, frame: usize, y0: usize, y1: usize) -> Result<Vec<f32>, String>;
}

struct InMemory<'a>(&'a [Image]);
impl RowSource for InMemory<'_> {
    fn rows(&self, k: usize, y0: usize, y1: usize) -> Result<Vec<f32>, String> {
        let f = &self.0[k];
        Ok((0..f.channels).flat_map(|c| f.plane(c)[y0 * f.width..y1 * f.width].iter().copied()).collect())
    }
}

/// Integrate `frames` (same geometry). `weights` apply to the final combination only; rejection is unweighted.
/// NaN samples and zero-weight frames are skipped.
pub fn integrate(frames: &[Image], weights: Option<&[f32]>, p: &Params) -> Result<Output, String> {
    let f0 = frames.first().ok_or("no frames")?;
    if frames.iter().any(|g| (g.width, g.height, g.channels) != (f0.width, f0.height, f0.channels)) {
        return Err("frames differ in geometry".into());
    }
    let st: Vec<FrameStats> = frames.par_iter().map(|f| frame_stats_for(f, p)).collect();
    let mut o = integrate_stream(&InMemory(frames), (f0.width, f0.height, f0.channels), &st, weights, p, f0.height.max(1), crate::progress::Progress::none())?;
    o.image.keywords = f0.keywords.clone();
    o.image.cfa = f0.cfa.clone();
    Ok(o)
}

/// Streaming integration (M7): pixel stacks are read `strip_rows` rows at a time from `src`, so peak memory is
/// N·strip·w·ch·4 B plus the output, not N whole frames. `stats` are the frames' whole-image statistics
/// (`frame_stats_for`). Results are identical to `integrate` for any strip height. With `p.batch = Some(b)` and
/// N > b, FastIntegration: each pixel stack is rejected in consecutive batches of b frames and the survivors of all
/// batches are combined (FastIntegration doc; design choice: batches follow frame order).
pub fn integrate_stream(src: &dyn RowSource, (w0, h0, ch): (usize, usize, usize), stats: &[FrameStats], weights: Option<&[f32]>,
                        p: &Params, strip_rows: usize, progress: &crate::progress::Progress) -> Result<Output, String> {
    let n = stats.len();
    if n == 0 { return Err("no frames".into()); }
    if stats.iter().any(|s| s.len() != ch) { return Err("frame statistics do not match the channel count".into()); }
    let ones = vec![1.0; n];
    let w = weights.unwrap_or(&ones);
    if w.len() != n { return Err("one weight per frame".into()); }
    if w.iter().any(|x| !x.is_finite() || *x < 0.0) { return Err("weights must be finite and ≥ 0".into()); }
    let scaling = needs_scale(p);
    let st: Vec<Vec<FrameStat>> = stats.to_vec();
    let nrm = coeffs(&st, p.normalize, p.scale_estimator);
    let rn = match p.reject_norm {
        RejectNorm::Legacy if p.reject_normalized => None,
        RejectNorm::Legacy | RejectNorm::None => Some(coeffs(&st, Normalize::None, p.scale_estimator)),
        RejectNorm::EqualizeFluxes => Some(coeffs(&st, Normalize::Multiplicative, p.scale_estimator)),
        RejectNorm::Scale => Some(coeffs(&st, Normalize::AdditiveScaling, p.scale_estimator)),
    };
    let np = w0 * h0;
    let nf = n as f32;
    let ls = p.large_scale.filter(|l| l.low.is_some() || l.high.is_some());
    let batch = p.batch.filter(|b| *b >= 2 && n > *b).unwrap_or(n);
    // One pixel stack. `xs[k]` = frame k's sample, `i` = global index (c·np + y·w + x).
    let pixel = |xs: &[f32], i: usize, forced: Option<&[(Bits, Bits)]>, track: bool| -> Px {
        let c = i / np;
        let (mut lo, mut hi) = (0usize, 0usize);
        let mut rej = vec![];
        let mut all: Vec<f32> = Vec::with_capacity(n);
        let mut kept: Vec<(f32, f32)> = Vec::with_capacity(n);
        for b0 in (0..n).step_by(batch) {
            let mut v: Vec<(f32, f32)> = Vec::with_capacity(batch);
            // (normalised value, weight, frame index)
            let mut outv: Vec<(f32, f32, usize)> = Vec::with_capacity(batch);
            for k in b0..(b0 + batch).min(n) {
                let x = xs[k];
                if !x.is_finite() || w[k] <= 0.0 { continue; }
                let (off, fac, add) = nrm[k][c];
                let y = (x - off) * fac + add;
                all.push(y);
                // range rejection on raw values, counted in the maps [oracle]
                if p.range_low.is_some_and(|t| x <= t) { lo += 1; if track { rej.push((k as u32, false)); } continue; }
                if p.range_high.is_some_and(|t| x >= t) { hi += 1; if track { rej.push((k as u32, true)); } continue; }
                let key = match &rn { None => y, Some(r) => { let (o, f, a) = r[k][c]; (x - o) * f + a } };
                // payload = sample index into `outv`, so rejection can run on raw or normalised keys
                outv.push((y, w[k], k));
                v.push((key, (outv.len() - 1) as f32));
            }
            let before: Vec<(f32, usize)> = if track { v.iter().map(|q| (q.0, q.1 as usize)).collect() } else { vec![] };
            let (l, h) = reject(&mut v, p.reject, p.clip_low, p.clip_high, p.winsorization_cutoff, p.esd_low_relaxation);
            lo += l; hi += h;
            if track && l + h > 0 {
                // side of a rejected sample: above the smallest survivor = high (all algorithms here cut the tails)
                let kmin = v.iter().map(|q| q.0).fold(f32::INFINITY, f32::min);
                for (key, j) in before {
                    if !v.iter().any(|q| q.1 as usize == j) { rej.push((outv[j].2 as u32, key >= kmin)); }
                }
            }
            if let Some(fm) = forced {
                v.retain(|q| {
                    let k = outv[q.1 as usize].2;
                    let (l, h) = (fm[k].0.get(i), fm[k].1.get(i));
                    lo += l as usize; hi += (h && !l) as usize;
                    !(l || h)
                });
            }
            kept.extend(v.iter().map(|q| { let o = outv[q.1 as usize]; (o.0, o.1) }));
        }
        let v = kept;
        let out = if v.is_empty() {
            // all rejected: median of all normalised samples [oracle]
            if all.is_empty() { f32::NAN } else { med(&all) }
        } else {
            match p.combine {
                Combine::Median => med(&vals_of(&v)),
                Combine::Mean => wmean(&v),
                Combine::Minimum => v.iter().map(|q| q.0).fold(f32::INFINITY, f32::min),   // [oracle] exact
                Combine::Maximum => v.iter().map(|q| q.0).fold(f32::NEG_INFINITY, f32::max), // [oracle] exact
                Combine::Biweight => biweight_location(&v, &p.biweight),
            }
        };
        (out, lo, hi, rej)
    };
    let strip = strip_rows.clamp(1, h0.max(1));
    // One pass over all strips; `f` gets (global pixel index, the N samples) and returns a value per pixel.
    let pass = |f: &(dyn Fn(usize, &[f32]) -> (Px, bool) + Sync), out: &mut Vec<(f32, u32, u32)>, rej: &mut Vec<(u32, u32, bool)>| -> Result<(), String> {
        for y0 in (0..h0).step_by(strip) {
            progress.check()?;
            progress.set(y0 as f32 / h0.max(1) as f32, "integrating");
            let y1 = (y0 + strip).min(h0);
            let sw = (y1 - y0) * w0;
            let bufs: Vec<Vec<f32>> = (0..n).into_par_iter().map(|k| src.rows(k, y0, y1)).collect::<Result<_, _>>()?;
            if bufs.iter().any(|b| b.len() != sw * ch) { return Err("row source returned the wrong strip size".into()); }
            let res: Vec<((f32, u32, u32), Vec<(u32, u32, bool)>)> = (0..sw * ch).into_par_iter().map(|j| {
                let (c, r) = (j / sw, j % sw);
                let i = c * np + y0 * w0 + r;
                let xs: Vec<f32> = bufs.iter().map(|b| b[j]).collect();
                let (q, keep_rej) = f(i, &xs);
                let rl = if keep_rej { q.3.iter().map(|&(k, h)| (i as u32, k, h)).collect() } else { vec![] };
                ((q.0, q.1 as u32, q.2 as u32), rl)
            }).collect();
            for (j, (q, r)) in res.into_iter().enumerate() {
                let (c, rr) = (j / sw, j % sw);
                out[c * np + y0 * w0 + rr] = q;
                rej.extend(r);
            }
        }
        Ok(())
    };
    let mut px = vec![(f32::NAN, 0u32, 0u32); np * ch];
    if let Some(l) = ls {
        // pass 1 lists every rejected sample (pixel, frame, high) — a few % of the samples
        let mut rej = vec![];
        pass(&|i, xs| (pixel(xs, i, None, true), true), &mut px, &mut rej)?;
        // grow each frame's rejected structures, then re-run every stack with those samples forced out
        let marks: Vec<(Bits, Bits)> = (0..n).into_par_iter().map(|k| {
            let mut m = (Bits::new(np * ch), Bits::new(np * ch));
            for (high, spec) in [(false, l.low), (true, l.high)] {
                let Some((layers, growth)) = spec else { continue };
                for c in 0..ch {
                    let mut plane = vec![0f32; np];
                    let mut any = false;
                    for &(i, kk, h) in &rej {
                        let i = i as usize;
                        if kk as usize == k && h == high && i / np == c { plane[i - c * np] = 1.0; any = true; }
                    }
                    if !any { continue; }
                    for (j, on) in large_scale_plane(&plane, w0, h0, layers, growth).into_iter().enumerate() {
                        if on { if high { m.1.set(c * np + j) } else { m.0.set(c * np + j) } }
                    }
                }
            }
            m
        }).collect();
        drop(rej);
        pass(&|i, xs| (pixel(xs, i, Some(&marks), false), false), &mut px, &mut vec![])?;
    } else {
        pass(&|i, xs| (pixel(xs, i, None, false), false), &mut px, &mut vec![])?;
    }
    let mut image = Image::new(w0, h0, ch);
    let mut reject_low = Image::new(w0, h0, ch);
    let mut reject_high = reject_low.clone();
    for (i, (o, l, h)) in px.into_iter().enumerate() { image.data[i] = o; reject_low.data[i] = l as f32 / nf; reject_high.data[i] = h as f32 / nf; }
    let pct = |m: &Image| (0..m.channels).map(|c| m.plane(c).iter().sum::<f32>() / np.max(1) as f32 * 100.0).collect();
    let mut stats = IntegrationStats {
        per_frame_location: st.iter().map(|f| f.iter().map(|s| s.0).collect()).collect(),
        per_frame_scale: if scaling { st.iter().map(|f| f.iter().map(|s| s.1).collect()).collect() } else { vec![] },
        rejected_low_pct: pct(&reject_low), rejected_high_pct: pct(&reject_high),
        ..Default::default()
    };
    out_of_range(&mut image, p.out_of_range, &mut stats);
    Ok(Output { image, reject_low, reject_high, stats })
}

/// Final out-of-range step; fills `out_min`, `out_max`, `rescale`, `pedestal_added` (and `image.pedestal`).
fn out_of_range(image: &mut Image, mode: OutOfRange, st: &mut IntegrationStats) {
    let (lo, hi) = image.data.iter().filter(|v| v.is_finite()).fold((f32::MAX, f32::MIN), |a, &v| (a.0.min(v), a.1.max(v)));
    (st.out_min, st.out_max) = if lo <= hi { (lo, hi) } else { (f32::NAN, f32::NAN) };
    if !(lo < 0.0 || hi > 1.0) || !(hi > lo) { return; }
    match mode {
        // whole image (all channels) [min, max] → [0, 1] [oracle]
        OutOfRange::RescaleMinMax => {
            image.data.iter_mut().for_each(|v| *v = (*v - lo) / (hi - lo));
            st.rescale = Some((lo, hi));
        }
        OutOfRange::Truncate => image.data.iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0)),
        // design choice mirroring the calibration auto-pedestal (same 1e-4 fraction and 0.01 % quantile)
        OutOfRange::RescaleRobust => {
            let mut fin: Vec<f32> = image.data.iter().copied().filter(|v| v.is_finite()).collect();
            let limit = 1e-4 * fin.len() as f32;
            let mut ped = 0.0;
            if fin.iter().filter(|v| **v < 0.0).count() as f32 > limit {
                let k = ((fin.len() as f32 * 1e-4) as usize).min(fin.len() - 1);
                ped = (-*fin.select_nth_unstable_by(k, f32::total_cmp).1).max(0.0);
            }
            let top = if image.data.iter().filter(|v| **v + ped > 1.0).count() as f32 > limit { hi + ped } else { 1.0 };
            image.data.iter_mut().for_each(|v| *v = ((*v + ped) / top).clamp(0.0, 1.0));
            if top != 1.0 { st.rescale = Some((-ped, top - ped)); }
            st.pedestal_added = ped / top;
            image.pedestal = st.pedestal_added;
        }
    }
}

fn vals_of(v: &[(f32, f32)]) -> Vec<f32> { v.iter().map(|p| p.0).collect() }

#[cfg(test)]
mod tests {
    use super::*;

    /// Each inner slice is one pixel's values across frames; frames are P×1 images.
    fn stack(px: &[&[f32]]) -> Vec<Image> {
        (0..px[0].len()).map(|k| { let mut im = Image::new(px.len(), 1, 1); for (i, v) in px.iter().enumerate() { im.data[i] = v[k]; } im }).collect()
    }
    fn raw() -> Params { Params { normalize: Normalize::None, reject: Reject::None, range_low: None, out_of_range: OutOfRange::RescaleMinMax, ..Default::default() } }

    #[test]
    fn rejection_algorithms() {
        let f = stack(&[&[0.2, 0.21, 0.19, 0.2, 0.9, 0.2, 0.18, 0.22, 0.2]]);
        let run = |r: Reject| integrate(&f, None, &Params { reject: r, ..raw() }).unwrap();
        // one outlier in 9 inflates the SD enough that 3σ keeps it (same as PixInsight's sigma clipping)
        assert_eq!(run(Reject::Sigma { low: 4.0, high: 3.0 }).reject_high.data[0], 0.0);
        let o = run(Reject::Sigma { low: 2.0, high: 2.0 });
        assert!((o.image.data[0] - 0.2).abs() < 1e-6 && (o.reject_high.data[0] - 1.0 / 9.0).abs() < 1e-6);
        let o = run(Reject::MinMax { low: 1, high: 2 });
        assert!((o.reject_low.data[0] - 1.0 / 9.0).abs() < 1e-6 && (o.reject_high.data[0] - 2.0 / 9.0).abs() < 1e-6);
        let o = run(Reject::Percentile { low: 0.2, high: 0.15 });
        assert!((o.reject_high.data[0] - 1.0 / 9.0).abs() < 1e-6, "only 0.9 is > 15% above the median");
        for r in [Reject::Winsorized { low: 4.0, high: 3.0 }, Reject::LinearFit { low: 5.0, high: 4.0 }, Reject::Esd { fraction: 0.3, alpha: 0.05 }] {
            let o = run(r);
            assert!(o.reject_high.data[0] > 0.0 && (o.image.data[0] - 0.2).abs() < 0.01, "{r:?}");
        }
        assert_eq!(integrate(&f, None, &Params { combine: Combine::Median, ..raw() }).unwrap().image.data[0], 0.2);
        let o = integrate(&f, None, &Params { reject: Reject::Sigma { low: 4.0, high: 3.0 }, clip_high: false, ..raw() }).unwrap();
        assert_eq!(o.reject_high.data[0], 0.0);
        // range: all rejected → median of the (normalised) samples, counted low
        let o = integrate(&stack(&[&[0.0, 0.0, 0.0]]), None, &Params { range_low: Some(0.0), ..raw() }).unwrap();
        assert_eq!((o.image.data[0], o.reject_low.data[0]), (0.0, 1.0));
        // weights only in the final mean
        let o = integrate(&stack(&[&[0.1, 0.3]]), Some(&[3.0, 1.0]), &raw()).unwrap();
        assert!((o.image.data[0] - 0.15).abs() < 1e-6);
    }

    #[test]
    fn normalization_modes() {
        let mk = |off: f32, sc: f32| { let mut im = Image::new(64, 1, 1); for (i, v) in im.data.iter_mut().enumerate() { *v = off + sc * (i % 7) as f32 * 0.01; } im };
        let close = |o: &Output, r: &Image| o.image.data.iter().zip(&r.data).all(|(a, b)| (a - b).abs() < 1e-5);
        let (a, b, c) = (mk(0.1, 1.0), mk(0.3, 1.0), mk(0.1, 2.0));
        assert!(close(&integrate(&[a.clone(), b], None, &Params { normalize: Normalize::Additive, ..raw() }).unwrap(), &a));
        assert!(close(&integrate(&[a.clone(), c], None, &Params { normalize: Normalize::AdditiveScaling, ..raw() }).unwrap(), &a));
        let m = { let mut x = a.clone(); x.data.iter_mut().for_each(|v| *v *= 3.0); x };
        assert!(close(&integrate(&[a.clone(), m], None, &Params { normalize: Normalize::Multiplicative, ..raw() }).unwrap(), &a));
    }

    #[test]
    fn t_quantile() {
        assert!((t_inv(0.975, 10.0) - 2.228).abs() < 1e-3);
        assert!((t_inv(0.995, 3.0) - 5.841).abs() < 1e-3);
    }

    struct Rng(u32);
    impl Rng {
        fn u(&mut self) -> f32 { self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223); (self.0 >> 8) as f32 / (1 << 24) as f32 }
        fn g(&mut self) -> f32 { (-2.0 * self.u().max(1e-12).ln()).sqrt() * (std::f32::consts::TAU * self.u()).cos() }
    }

    #[test]
    fn winsor_cutoff_replaces_extremes_with_median() {
        // 40 frames: a lone outlier can sit ≥ 5 sample-SDs out only when N > ~26 (√N bound)
        let mut r = Rng(1);
        let mut v: Vec<f32> = (0..39).map(|_| 0.2 + 0.01 * r.g()).collect();
        let clean_sd = sd1(&v);
        v.push(1.4);
        let f = stack(&[&v]);
        let run = |c: f32| integrate(&f, None, &Params { reject: Reject::Winsorized { low: 4.0, high: 3.0 }, winsorization_cutoff: c, ..raw() }).unwrap();
        let (with, without) = (run(5.0), run(0.0));
        assert!((with.reject_high.data[0] * 40.0).round() >= 1.0 && (without.reject_high.data[0] * 40.0).round() >= 1.0);
        let mean_clean = v[..39].iter().sum::<f32>() / 39.0;
        assert!((with.image.data[0] - mean_clean).abs() < 0.2 * clean_sd, "{} vs {mean_clean}", with.image.data[0]);
    }

    #[test]
    fn winsor_cutoff_zero_follows_pseudocode() {
        // on outlier-free Gaussian stacks the cutoff never fires: identical results
        let mut r = Rng(2);
        let px: Vec<Vec<f32>> = (0..50).map(|_| (0..15).map(|_| 0.3 + 0.02 * r.g()).collect()).collect();
        let refs: Vec<&[f32]> = px.iter().map(|v| v.as_slice()).collect();
        let f = stack(&refs);
        let run = |c: f32| integrate(&f, None, &Params { reject: Reject::Winsorized { low: 4.0, high: 3.0 }, winsorization_cutoff: c, ..raw() }).unwrap();
        assert_eq!(run(0.0).image.data, run(5.0).image.data);
    }

    #[test]
    fn bwmv_matches_reference_values() {
        // hand value (Python, double): [1,2,3,4,100] → 2.028911913282182
        assert!((biweight_midvariance(&[1.0, 2.0, 3.0, 4.0, 100.0]) - 2.028_912).abs() < 1e-5);
        let mut r = Rng(3);
        let v: Vec<f32> = (0..100_000).map(|_| r.g()).collect();
        // c = 9 BWMV of N(0,1) is ≈ 1.02 (also in double precision)
        assert!((biweight_midvariance(&v) - 1.0).abs() < 0.03, "{}", biweight_midvariance(&v));
        assert_eq!(biweight_midvariance(&[]), 0.0);
        assert_eq!(biweight_midvariance(&[0.5; 7]), 0.0);
    }

    #[test]
    fn biweight_rejects_trail() {
        let mut r = Rng(4);
        let px: Vec<Vec<f32>> = (0..64).map(|_| { let mut v: Vec<f32> = (0..9).map(|_| 0.2 + 0.01 * r.g()).collect(); v[4] = 0.8; v }).collect();
        let refs: Vec<&[f32]> = px.iter().map(|v| v.as_slice()).collect();
        let f = stack(&refs);
        let bw = integrate(&f, None, &Params { combine: Combine::Biweight, ..raw() }).unwrap();
        let mean = integrate(&f, None, &raw()).unwrap();
        // the guard falls back to the plain mean when > 2 of 9 samples leave the window (PixInsight does the same)
        let mut good = 0;
        for (i, v) in px.iter().enumerate() {
            let clean = (v.iter().sum::<f32>() - 0.8) / 8.0;
            good += ((bw.image.data[i] - clean).abs() < 0.005) as usize;
            assert!((mean.image.data[i] - clean).abs() > 0.05);
        }
        assert!(good >= 58, "{good} of 64");
        assert!(biweight_location(&[], &BiweightParams::default()).is_nan());
        assert_eq!(biweight_location(&[(0.3, 1.0)], &BiweightParams::default()), 0.3);
    }

    #[test]
    fn minmax_combination() {
        let f = stack(&[&[0.2, 0.5, 0.1, f32::NAN]]);
        assert_eq!(integrate(&f, None, &Params { combine: Combine::Minimum, ..raw() }).unwrap().image.data[0], 0.1);
        assert_eq!(integrate(&f, None, &Params { combine: Combine::Maximum, ..raw() }).unwrap().image.data[0], 0.5);
    }

    #[test]
    fn scale_norm_recovers_known_scales() {
        let mut r = Rng(5);
        let base: Vec<f32> = (0..4096).map(|_| 0.2 + 0.02 * r.g()).collect();
        let m = location(&base);
        let mk = |k: f32, d: f32| { let mut im = Image::new(64, 64, 1); for (o, b) in im.data.iter_mut().zip(&base) { *o = m + d + k * (b - m); } im };
        let fr = vec![mk(1.0, 0.0), mk(1.3, 0.05), mk(0.7, 0.1), mk(2.0, 0.02)];
        let p = Params { normalize: Normalize::AdditiveScaling, ..raw() };
        let n = normalization(&fr, &p);
        for (k, f) in fr.iter().enumerate() {
            let (o, s, a) = n[k][0];
            assert!(f.data.iter().zip(&fr[0].data).all(|(x, y)| ((x - o) * s + a - y).abs() < 1e-5), "frame {k}");
        }
        // multiplicative with scaling is x·(m_0/m_k)·(s_0/s_k) [oracle]: for y = k·x that is x_0/k (not x_0)
        let fz: Vec<Image> = [1.0f32, 1.3, 0.6].iter().map(|k| { let mut im = Image::new(64, 64, 1); for (o, b) in im.data.iter_mut().zip(&base) { *o = k * b; } im }).collect();
        let o = integrate(&fz, None, &Params { normalize: Normalize::MultiplicativeScaling, ..raw() }).unwrap();
        let g = (1.0 + 1.0 / 1.3 + 1.0 / 0.6) / 3.0;
        assert!(o.image.data.iter().zip(&fz[0].data).all(|(a, b)| (a - g * b).abs() < 1e-5));
        assert_eq!(o.stats.per_frame_scale.len(), 3);
    }

    #[test]
    fn reject_norm_modes() {
        // frame 4 is high in pixel 0 only on raw values; flux-equalised it is in line
        let f = stack(&[&[0.2, 0.2, 0.2, 0.2, 0.4], &[0.2, 0.2, 0.2, 0.2, 0.4]]);
        let none = integrate(&f, None, &Params { normalize: Normalize::Multiplicative, reject: Reject::Sigma { low: 1.0, high: 1.0 }, reject_norm: RejectNorm::None, ..raw() }).unwrap();
        let eq = integrate(&f, None, &Params { normalize: Normalize::Multiplicative, reject: Reject::Sigma { low: 1.0, high: 1.0 }, reject_norm: RejectNorm::EqualizeFluxes, ..raw() }).unwrap();
        assert!((none.reject_high.data[0] - 0.2).abs() < 1e-6);
        assert_eq!(eq.reject_high.data[0], 0.0);
    }

    #[test]
    fn large_scale_rejects_trail_keeps_hotspots() {
        let (w, h, n) = (64, 48, 11);
        let mut r = Rng(6);
        let fr: Vec<Image> = (0..n).map(|k| {
            let mut im = Image::new(w, h, 1);
            im.data.iter_mut().for_each(|v| *v = 0.2 + 0.01 * r.g());
            if k == 5 { for y in 20..24 { for x in 5..60 { im.data[y * w + x] += 0.15; } } }
            if k == 2 { for y in 9..12 { for x in 9..12 { im.data[y * w + x] += 0.15; } } }
            im
        }).collect();
        let base = Params { reject: Reject::Sigma { low: 4.0, high: 3.0 }, ..raw() };
        let off = integrate(&fr, None, &base).unwrap();
        let on = integrate(&fr, None, &Params { large_scale: Some(LargeScale { low: None, high: Some((3, 2)) }), ..base }).unwrap();
        let cnt = |o: &Output, f: &dyn Fn(usize, usize) -> bool| (0..w * h).filter(|&i| o.reject_high.data[i] > 0.0 && f(i % w, i / w)).count();
        let edge = |_x: usize, y: usize| (17..20).contains(&y) || (24..27).contains(&y);
        let ring = |x: usize, y: usize| (6..15).contains(&x) && (6..15).contains(&y) && !((9..12).contains(&x) && (9..12).contains(&y));
        assert!(cnt(&on, &edge) > cnt(&off, &edge) + 100, "trail grown: {} vs {}", cnt(&on, &edge), cnt(&off, &edge));
        assert_eq!(cnt(&on, &ring), cnt(&off, &ring), "3×3 hot spot not grown at 3 protected layers");
    }

    #[test]
    fn out_of_range_modes() {
        // 128×128 so one pixel is below the 1e-4 fraction
        let (w, n) = (128usize, 11usize);
        let mk = |seed: u32, plant: Option<f32>| -> Vec<Image> {
            let mut r = Rng(seed);
            (0..n).map(|k| {
                let mut im = Image::new(w, w, 1);
                im.data.iter_mut().for_each(|v| *v = 0.004 + 0.01 * k as f32 + 0.001 * r.g());
                if k == 3 { if let Some(p) = plant { im.data[100] = p; } }
                im
            }).collect()
        };
        let p = Params { normalize: Normalize::Additive, reject: Reject::None, range_low: None, ..Default::default() };
        let medn = |o: &Output| crate::median(&o.image.data);
        let c = integrate(&mk(7, None), None, &p).unwrap();
        for plant in [-0.5f32, 30.0] {
            let f = mk(7, Some(plant));
            let rb = integrate(&f, None, &p).unwrap();
            assert!((medn(&rb) - medn(&c)).abs() < 1e-6, "robust {plant}: {} vs {}", medn(&rb), medn(&c));
            let mm = integrate(&f, None, &Params { out_of_range: OutOfRange::RescaleMinMax, ..p.clone() }).unwrap();
            assert!((medn(&mm) - medn(&c)).abs() > 1e-4, "minmax moves the background");
            assert!(mm.stats.rescale.is_some());
            let t = integrate(&f, None, &Params { out_of_range: OutOfRange::Truncate, ..p.clone() }).unwrap();
            assert!(t.image.data.iter().all(|v| (0.0..=1.0).contains(v)) && (medn(&t) - medn(&c)).abs() < 1e-6);
        }
        // 2 % negative pixels → pedestal = −(0.01 % quantile), recorded
        let mut f = mk(8, None);
        for im in f.iter_mut() { for i in 0..(w * w / 50) { im.data[i * 50] = -0.05 - 0.0001 * (i % 7) as f32; } }
        let o = integrate(&f, None, &p).unwrap();
        assert!(o.stats.out_min < 0.0 && o.stats.pedestal_added > 0.0 && o.stats.rescale.is_none());
        assert!((o.stats.pedestal_added + o.stats.out_min).abs() < 1e-3, "{} vs {}", o.stats.pedestal_added, o.stats.out_min);
        assert_eq!(o.image.pedestal, o.stats.pedestal_added);
    }

    #[test]
    fn edge_cases() {
        let one = stack(&[&[0.3]]);
        assert_eq!(integrate(&one, None, &Params::default()).unwrap().image.data[0], 0.3);
        let nan = stack(&[&[f32::NAN, f32::NAN, f32::NAN]]);
        for c in [Combine::Mean, Combine::Median, Combine::Biweight, Combine::Minimum, Combine::Maximum] {
            assert!(integrate(&nan, None, &Params { combine: c, ..Default::default() }).unwrap().image.data[0].is_nan());
        }
        assert!(integrate(&stack(&[&[0.1, 0.2]]), Some(&[0.0, 0.0]), &Params::default()).unwrap().image.data[0].is_nan());
        assert!(integrate(&stack(&[&[0.1, 0.2]]), Some(&[f32::NAN, 1.0]), &Params::default()).is_err());
        assert!(integrate(&[], None, &Params::default()).is_err());
        assert!(normalization(&[], &Params::default()).is_empty());
        let two = stack(&[&[0.1, 0.2]]);
        for r in [Reject::Winsorized { low: 4.0, high: 3.0 }, Reject::Esd { fraction: 0.3, alpha: 0.05 }, Reject::LinearFit { low: 5.0, high: 4.0 }] {
            assert!((integrate(&two, None, &Params { reject: r, ..raw() }).unwrap().image.data[0] - 0.15).abs() < 1e-6);
        }
    }

    #[test]
    fn stream_strips_equal_in_memory() {
        let (w, h, n) = (37, 29, 9);
        let mut r = Rng(9);
        let fr: Vec<Image> = (0..n).map(|k| {
            let mut im = Image::new(w, h, 3);
            im.data.iter_mut().for_each(|v| *v = 0.1 + 0.01 * k as f32 + 0.01 * r.g());
            if k == 4 { for x in 3..30 { im.data[10 * w + x] += 0.3; } }
            im
        }).collect();
        for p in [Params::default(), Params { normalize: Normalize::AdditiveScaling, large_scale: Some(LargeScale { low: None, high: Some((1, 2)) }), ..Default::default() },
                  Params { combine: Combine::Biweight, ..Default::default() }] {
            let a = integrate(&fr, None, &p).unwrap();
            let st: Vec<FrameStats> = fr.iter().map(|f| frame_stats_for(f, &p)).collect();
            for strip in [1, 4, 100] {
                let b = integrate_stream(&InMemory(&fr), (w, h, 3), &st, None, &p, strip, crate::progress::Progress::none()).unwrap();
                assert_eq!(a.image.data, b.image.data, "strip {strip}");
                assert_eq!(a.reject_high.data, b.reject_high.data);
            }
        }
        let pr = crate::progress::Progress::new();
        pr.cancel();
        let st: Vec<FrameStats> = fr.iter().map(|f| frame_stats_for(f, &Params::default())).collect();
        assert!(integrate_stream(&InMemory(&fr), (w, h, 3), &st, None, &Params::default(), 4, &pr).is_err());
        assert!(integrate_stream(&InMemory(&fr), (w, h, 3), &st[..0], None, &Params::default(), 4, crate::progress::Progress::none()).is_err());
    }

    #[test]
    fn fast_integration_batches_equal_full_on_clean_data() {
        let (w, n) = (16usize, 200usize);
        let mut r = Rng(10);
        let fr: Vec<Image> = (0..n).map(|_| { let mut im = Image::new(w, w, 1); im.data.iter_mut().for_each(|v| *v = 0.2 + 0.001 * r.g()); im }).collect();
        let p = Params { reject: Reject::Sigma { low: 6.0, high: 6.0 }, ..raw() };
        let full = integrate(&fr, None, &p).unwrap();
        let fast = integrate(&fr, None, &Params { batch: Some(50), ..p.clone() }).unwrap();
        let d = full.image.data.iter().zip(&fast.image.data).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(d < 1e-5, "{d}");
        // an outlier is still rejected inside its batch
        let mut fr2 = fr.clone();
        fr2[120].data[5] = 0.9;
        let o = integrate(&fr2, None, &Params { batch: Some(50), ..p }).unwrap();
        assert!((o.image.data[5] - full.image.data[5]).abs() < 1e-3 && o.reject_high.data[5] > 0.0);
    }
}
