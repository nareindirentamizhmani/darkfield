//! Noise reduction: MultiscaleLinearTransform, starlet algorithm (MLT doc §2.1–2.5 + [oracle]).
//! Starlet = à trous with the linear-interpolation kernel [1/4,1/2,1/4] (separable), holes 2^j, half-sample
//! symmetric borders. Per detail layer: NR (soft threshold at t·σ_j, σ_j = k-sigma noise of that layer), then bias
//! weight. A linear mask scales only the NR change. Output clamped to [0,1]. See SPEC.md "Noise reduction".
use crate::{progress::Progress, Image};
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer { pub enabled: bool, pub bias: f32, pub nr: bool, pub threshold: f32, pub amount: f32, pub iterations: usize }

impl Default for Layer {
    /// PixInsight defaults `[true, true, 0, false, 3, 1, 1]`.
    fn default() -> Self { Self { enabled: true, bias: 0.0, nr: false, threshold: 3.0, amount: 1.0, iterations: 1 } }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearMask { pub amplification: f32, pub smoothness: f32, pub inverted: bool }

impl Default for LinearMask {
    /// PixInsight defaults: amplification 100, smoothness 1, inverted.
    fn default() -> Self { Self { amplification: 100.0, smoothness: 1.0, inverted: true } }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Params { pub layers: Vec<Layer>, /* detail layers, scale 2^j */ pub residual: bool, pub linear_mask: Option<LinearMask> }

impl Default for Params {
    /// PixInsight default: 4 detail layers + residual, nothing changed (identity).
    fn default() -> Self { Self { layers: vec![Layer::default(); 4], residual: true, linear_mask: None } }
}

impl Params {
    /// Beginner preset: strength 0..=1 → sensible per-layer thresholds/amounts (design choice; document it).
    /// 4 layers, thresholds 2·s·[3, 2, 1, 0.5] σ (fine scales carry most noise), amount 1, 1 iteration, no mask.
    /// s = 0 is the identity.
    pub fn preset(strength: f32) -> Self {
        let s = strength.clamp(0.0, 1.0);
        // Fixed thresholds (the usual 3/2/1/0.5 σ ladder); strength = how much of the sub-threshold grain is removed.
        // Thresholds scaled by strength removed ~98 % of the grain already at 0.5 (plastic look; click-through 2026-11-29).
        let layers = [3.0, 2.0, 1.0, 0.5].iter()
            .map(|&t| Layer { nr: s > 0.0, threshold: t, amount: s, ..Layer::default() }).collect();
        Self { layers, ..Self::default() }
    }
}

/// Half-sample symmetric index ([oracle]: x = −1 reads 0, x = w reads w−1), valid for any offset.
pub(crate) fn mirror(i: isize, n: usize) -> usize {
    let p = 2 * n as isize;
    let i = i.rem_euclid(p);
    (if i >= n as isize { p - 1 - i } else { i }) as usize
}

/// Separable convolution with `taps` (offset, weight) on rows then columns, mirrored borders.
/// NaN samples carry no weight (normalised convolution), so no-data never spreads past the kernel footprint.
fn sep_conv(p: &[f32], w: usize, h: usize, taps: &[(isize, f32)]) -> Vec<f32> {
    let pass = |src: &[f32], out: &mut [f32], horiz: bool| {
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
    };
    let mut t = vec![0.0; w * h];
    pass(p, &mut t, true);
    let mut out = vec![0.0; w * h];
    pass(&t, &mut out, false);
    out
}

/// Starlet (à trous) decomposition: returns `n` detail layers + residual, per channel plane.
/// Layer j = c_j − c_{j+1}, c_{j+1} = c_j ⊛ [1/4,1/2,1/4] with holes 2^j ([oracle], exact); Σ layers + residual = input.
pub fn starlet(p: &[f32], w: usize, h: usize, n: usize) -> (Vec<Vec<f32>>, Vec<f32>) {
    let mut c = p.to_vec();
    let mut layers = Vec::with_capacity(n);
    for j in 0..n {
        let s = 1isize << j;
        let next = sep_conv(&c, w, h, &[(-s, 0.25), (0, 0.5), (s, 0.25)]);
        layers.push(c.iter().zip(&next).map(|(a, b)| a - b).collect());
        c = next;
    }
    (layers, c)
}

/// Noise σ of a detail layer: k-sigma clipping about zero, k = 3, sample σ (n−1), stop when σ changes ≤ 1 %, at
/// most 10 estimates. [oracle] on noise-dominated layers (~1e-6 relative); on structure-rich layers PixInsight's
/// clipping differs (its σ falls between our iterates) — up to 1e-3 px on layer 4. See SPEC.md "Noise reduction".
pub(crate) fn layer_sigma(c: &[f32]) -> f32 {
    let v: Vec<f64> = c.iter().filter(|x| x.is_finite()).map(|&x| x as f64).collect();
    let sd = |lim: f64| {
        let (s, n) = v.iter().filter(|x| x.abs() < lim).fold((0.0, 0usize), |(s, n), x| (s + x * x, n + 1));
        if n < 2 { 0.0 } else { (s / (n - 1) as f64).sqrt() }
    };
    let mut prev = sd(f64::INFINITY);
    for _ in 1..10 {
        let cur = sd(3.0 * prev);
        if (cur - prev).abs() <= 0.01 * prev { return cur as f32; }
        prev = cur;
    }
    prev as f32
}

/// Bias → layer weight ([oracle], exact): 1 + 10b for b ≥ 0, 1 / (1 − 10b) for b < 0.
fn bias_weight(b: f32) -> f32 { if b >= 0.0 { 1.0 + 10.0 * b } else { 1.0 / (1.0 - 10.0 * b) } }

/// Median averaging the two middle values (even n), NaN ignored. O(n) selection (no full sort).
fn median_avg(v: &[f32]) -> f32 {
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let n = s.len();
    if n == 0 { return f32::NAN; }
    let (lo, m, _) = s.select_nth_unstable_by(n / 2, f32::total_cmp);
    let m = *m;
    if n % 2 == 1 { m } else { 0.5 * (lo.iter().copied().fold(f32::MIN, f32::max) + m) }
}

/// 1.4826 · MAD about the (averaged) median, finite values only ([oracle] P07a: MMT "MAD units" are this, to 1e-7).
pub(crate) fn mad_sigma(v: &[f32]) -> f32 {
    let med = median_avg(v);
    let dev: Vec<f32> = v.iter().map(|x| (x - med).abs()).collect();
    1.4826 * median_avg(&dev)
}

/// Linear mask of one plane ([oracle], exact): A = min(1, amp·(I − min)/(max − min)); Gaussian blur σ = smoothness
/// (radius ⌈3σ⌉, mirrored); lo = median(A) − 1.4826·MAD(A); M = clamp((A − lo)/(max(A) − lo)); inverted → 1 − M.
/// The upper bound is the blurred maximum, not 1 ([oracle] P07a: MLT and MMT previews with amp 2, smoothness 1
/// and 2.5, 3.6e-7); it only differs from 1 when the blur pulls the saturated peak below 1.
pub fn linear_mask(p: &[f32], w: usize, h: usize, m: &LinearMask) -> Vec<f32> {
    let (lo, hi) = p.iter().filter(|x| x.is_finite()).fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    let span = if hi > lo { hi - lo } else { 1.0 };
    // NaN stays NaN (f32::min would turn it into 1) so it carries no weight in the blur or the median
    let mut a: Vec<f32> = p.iter().map(|&x| if x.is_finite() { (m.amplification * (x - lo) / span).min(1.0) } else { f32::NAN }).collect();
    if m.smoothness > 0.0 {
        let r = (3.0 * m.smoothness).ceil().max(1.0) as isize;
        let taps: Vec<(isize, f32)> = (-r..=r).map(|d| (d, (-(d * d) as f32 / (2.0 * m.smoothness * m.smoothness)).exp())).collect();
        a = sep_conv(&a, w, h, &taps);
    }
    let med = median_avg(&a);
    let dev: Vec<f32> = a.iter().map(|x| (x - med).abs()).collect();
    let low = med - 1.4826 * median_avg(&dev);
    let top = a.iter().copied().filter(|x| x.is_finite()).fold(f32::MIN, f32::max).min(1.0);
    a.iter().map(|&x| {
        let v = if low >= top { 1.0 } else { ((x - low) / (top - low)).clamp(0.0, 1.0) };
        if m.inverted { 1.0 - v } else { v }
    }).collect()
}

/// `step`: (plane index, plane count) for the progress fraction (layers within planes).
fn apply_plane(p: &[f32], w: usize, h: usize, prm: &Params, pr: &Progress, step: (usize, usize)) -> Result<Vec<f32>, String> {
    pr.check()?;
    let (layers, res) = starlet(p, w, h, prm.layers.len());
    let n = prm.layers.len();
    let mut out = if prm.residual { res } else { vec![0.0; w * h] };
    let mut delta = vec![0.0f32; w * h]; // NR change only: the linear mask scales this, not bias or disabled layers
    for (j, (c, l)) in layers.into_iter().zip(&prm.layers).enumerate() {
        pr.check()?;
        pr.set((step.0 * n + j) as f32 / (step.1 * n) as f32, &format!("layer {}/{n}, channel {}/{}", j + 1, step.0 + 1, step.1));
        if !l.enabled { continue; }
        let wt = bias_weight(l.bias);
        let mut d = c.clone();
        if l.nr {
            for _ in 0..l.iterations {
                pr.check()?;
                // soft threshold (doc §2.4) re-estimating σ each iteration ([oracle]); amount scales the shrink
                // t is finite ≥ 0 (validated threshold × finite σ); the guard keeps clamp panic-free regardless
                let t = l.threshold * layer_sigma(&d);
                if !(t > 0.0 && t.is_finite()) { continue; }
                d.par_iter_mut().for_each(|x| *x -= l.amount * x.clamp(-t, t));
            }
        }
        out.par_iter_mut().zip(c.par_iter()).for_each(|(o, v)| *o += wt * v);
        delta.par_iter_mut().zip(c.par_iter().zip(d.par_iter())).for_each(|(o, (v, nv))| *o += wt * (nv - v));
    }
    pr.check()?;
    let mask = prm.linear_mask.map(|m| linear_mask(p, w, h, &m));
    pr.check()?;
    out.par_iter_mut().enumerate().for_each(|(i, o)| {
        let k = mask.as_ref().map_or(1.0, |m| m[i]);
        // [oracle]: input is not clipped, output is clamped to [0,1]; NaN propagates through clamp
        *o = if p[i].is_finite() { (*o + k * delta[i]).clamp(0.0, 1.0) } else { f32::NAN };
    });
    Ok(out)
}

/// Each channel independently ([oracle]: PixInsight's default RGB result equals per-channel mono runs).
pub fn apply(img: &Image, p: &Params) -> Result<Image, String> { apply_with(img, p, Progress::none()) }

/// [`apply`] with cancellation (per layer and NR iteration) and a fraction over channels × layers.
pub fn apply_with(img: &Image, p: &Params, progress: &Progress) -> Result<Image, String> {
    // Ranges = what PixInsight 1.9.6 accepts for the PJSR parameters ([oracle], set-and-read-back), NaN/∞ rejected.
    if img.width == 0 || img.height == 0 { return Err("empty image".into()); }
    if p.layers.is_empty() || p.layers.len() > 16 { return Err("1 to 16 detail layers".into()); }
    let r = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
    if !p.layers.iter().all(|l| r(l.bias, -1.0, 15.0) && r(l.threshold, 0.0, 40.0) && r(l.amount, 0.0, 1.0) && (1..=64).contains(&l.iterations)) {
        return Err("bias in [−1,15], threshold in [0,40], amount in [0,1], iterations in 1..=64".into());
    }
    if let Some(m) = p.linear_mask {
        if !r(m.amplification, 1.0, 1000.0) || !r(m.smoothness, 0.0, 10.0) {
            return Err("mask amplification in [1,1000], smoothness in [0,10]".into());
        }
    }
    let (w, h) = (img.width, img.height);
    let mut out = img.clone();
    for c in 0..img.channels {
        let o = apply_plane(img.plane(c), w, h, p, progress, (c, img.channels))?;
        out.data[c * w * h..(c + 1) * w * h].copy_from_slice(&o);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// MultiscaleMedianTransform (MMT doc §1–2.6 + [oracle] P07a, research/oracle/mmt.md)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MedianTransform { Median, MedianWavelet }

/// One MMT detail layer. PixInsight default row `[true, true, 0, false, 1, 1, 0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MmtLayer { pub enabled: bool, pub bias: f32, pub nr: bool, pub threshold: f32, pub amount: f32, pub adaptive: f32 }

impl Default for MmtLayer {
    fn default() -> Self { Self { enabled: true, bias: 0.0, nr: false, threshold: 1.0, amount: 1.0, adaptive: 0.0 } }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MmtParams {
    pub transform: MedianTransform,
    pub layers: Vec<MmtLayer>,
    pub residual: bool,
    pub residual_bias: f32,
    pub median_wavelet_threshold: f32,
    /// 0 = dyadic scales 1, 2, 4, 8…; Δ > 0 = linear scales Δ, 2Δ, 3Δ… ([oracle]).
    pub scale_delta: usize,
    pub linear_mask: Option<LinearMask>,
    pub low_range: f32,
    pub high_range: f32,
}

impl Default for MmtParams {
    /// PixInsight default: median transform, 4 detail layers + residual, nothing changed (identity).
    fn default() -> Self {
        Self { transform: MedianTransform::Median, layers: vec![MmtLayer::default(); 4], residual: true, residual_bias: 0.0,
            median_wavelet_threshold: 5.0, scale_delta: 0, linear_mask: None, low_range: 0.0, high_range: 0.0 }
    }
}

impl MmtParams {
    /// Beginner preset (design choice, mirrors MLT's): strength 0..=1 attenuates the sub-threshold coefficients of
    /// layers 1–4 at the usual 3/2/1/0.5 MAD ladder by `strength`; significant structure (stars) is kept whole,
    /// which is what makes the median transform ringing-free. s = 0 is the identity.
    pub fn preset(strength: f32) -> Self {
        let s = strength.clamp(0.0, 1.0);
        let layers = [3.0, 2.0, 1.0, 0.5].iter().map(|&t| MmtLayer { nr: s > 0.0, threshold: t, amount: s, ..MmtLayer::default() }).collect();
        Self { layers, ..Self::default() }
    }
}

/// Scale (structuring-element size) of layer j ([oracle]): dyadic 2^j, or linear (j+1)·Δ.
fn mmt_scale(j: usize, delta: usize) -> usize { if delta == 0 { 1 << j } else { (j + 1) * delta } }

/// Row half-widths of the disc x² + y² ≤ k.
fn disc_rows(k: usize) -> Vec<isize> {
    let r = (k as f64).sqrt() as isize;
    (-r..=r).map(|dy| ((k as isize - dy * dy) as f64).sqrt().floor() as isize).collect()
}

/// One median smoothing step at scale s ([oracle], ≤ 1.3e-7 for s ≤ 4): the mean of the medians over two discs,
/// x² + y² ≤ s² and x² + y² ≤ s² + s (radius s + ½), half-sample symmetric borders. This is PixInsight's
/// "multiway circular structuring element". NaN carries no weight.
/// ponytail: exact selection for s ≤ 4; beyond that a sliding (Huang) histogram over 4096 equal-population bins
/// (global quantiles) with in-bin rank interpolation — O(s) per pixel, approximate within one bin. PixInsight
/// itself diverges from the disc model at s = 8 by ~1e-3 ([oracle]). Exact two-tier recheck if parity is ever found.
fn median_step(c: &[f32], w: usize, h: usize, s: usize, pr: &Progress) -> Result<Vec<f32>, String> {
    let (k1, k2) = (s * s, s * s + s);
    let (d1, d2) = (disc_rows(k1), disc_rows(k2));
    let mut out = vec![0.0f32; w * h];
    let at = |x: isize, y: isize| c[mirror(y, h) * w + mirror(x, w)];
    if s <= 4 {
        let r2 = (d2.len() / 2) as isize;
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
            if cancelled.load(std::sync::atomic::Ordering::Relaxed) || pr.cancelled() { cancelled.store(true, std::sync::atomic::Ordering::Relaxed); return; }
            let (mut a, mut b) = (Vec::with_capacity(d1.len() * d1.len()), Vec::with_capacity(d2.len() * d2.len()));
            for x in 0..w {
                a.clear(); b.clear();
                for (i, &hw) in d2.iter().enumerate() {
                    let dy = i as isize - r2;
                    let r1 = (d1.len() / 2) as isize;
                    let inner = if dy.abs() <= r1 { d1[(dy + r1) as usize] } else { -1 };
                    for dx in -hw..=hw {
                        let v = at(x as isize + dx, y as isize + dy);
                        if !v.is_finite() { continue; }
                        b.push(v);
                        if dx.abs() <= inner { a.push(v); }
                    }
                }
                o[x] = 0.5 * (sel_median(&mut a) + sel_median(&mut b));
            }
        });
        pr.check()?;
        return Ok(out);
    }
    // Equal-population bins: edges at 4096 global quantiles, so dense levels (the sky of linear data) get fine bins
    // however far a saturated star stretches the range; in-bin rank interpolation between the edges.
    let mut smp: Vec<f32> = c.iter().copied().filter(|x| x.is_finite()).step_by((c.len() / (1 << 20)).max(1)).collect();
    if smp.is_empty() { return Ok(c.to_vec()); }
    smp.sort_unstable_by(f32::total_cmp);
    let edges: Vec<f32> = (0..=NB).map(|k| smp[(k * (smp.len() - 1)) / NB]).collect();
    let bins: Vec<u16> = c.par_iter().map(|&v| if v.is_finite() {
        (edges[1..NB].partition_point(|&e| e <= v)) as u16
    } else { u16::MAX }).collect();
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) || pr.cancelled() { cancelled.store(true, std::sync::atomic::Ordering::Relaxed); return; }
        let mut m1 = SlideMedian::new(&d1, y, w, h, &bins);
        let mut m2 = SlideMedian::new(&d2, y, w, h, &bins);
        let val = |m: &mut SlideMedian| m.median().map_or(f32::NAN, |b| {
            let (i, f) = ((b as usize).min(NB - 1), b.fract());
            edges[i] + f * (edges[i + 1] - edges[i])
        });
        for x in 0..w {
            if x > 0 { m1.advance(&d1, x, y, w, h, &bins); m2.advance(&d2, x, y, w, h, &bins); }
            o[x] = 0.5 * (val(&mut m1) + val(&mut m2));
        }
    });
    pr.check()?;
    Ok(out)
}

/// Median of finite values (odd n for full discs; lower-middle for even), NaN when empty.
fn sel_median(v: &mut [f32]) -> f32 {
    if v.is_empty() { return f32::NAN; }
    let k = (v.len() - 1) / 2;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

const NB: usize = 4096;

/// Sliding-window histogram median (Huang 1979) over a disc moving along one row.
struct SlideMedian { hist: Vec<u32>, n: u32, bin: usize, below: u32 }

impl SlideMedian {
    fn new(d: &[isize], y: usize, w: usize, h: usize, bins: &[u16]) -> Self {
        let mut m = Self { hist: vec![0; NB], n: 0, bin: 0, below: 0 };
        let r = (d.len() / 2) as isize;
        for (i, &hw) in d.iter().enumerate() {
            let yy = mirror(y as isize + i as isize - r, h);
            for dx in -hw..=hw { m.add(bins[yy * w + mirror(dx, w)]); }
        }
        m
    }
    fn add(&mut self, b: u16) { if b != u16::MAX { self.hist[b as usize] += 1; self.n += 1; if (b as usize) < self.bin { self.below += 1; } } }
    fn sub(&mut self, b: u16) { if b != u16::MAX { self.hist[b as usize] -= 1; self.n -= 1; if (b as usize) < self.bin { self.below -= 1; } } }
    /// Move the window from x − 1 to x: drop each row's left end, add its new right end.
    fn advance(&mut self, d: &[isize], x: usize, y: usize, w: usize, h: usize, bins: &[u16]) {
        let r = (d.len() / 2) as isize;
        for (i, &hw) in d.iter().enumerate() {
            let row = mirror(y as isize + i as isize - r, h) * w;
            self.sub(bins[row + mirror(x as isize - 1 - hw, w)]);
            self.add(bins[row + mirror(x as isize + hw, w)]);
        }
    }
    /// Median position in bin units (bin + in-bin rank fraction), None when the window is empty.
    fn median(&mut self) -> Option<f32> {
        if self.n == 0 { return None; }
        let t = (self.n - 1) / 2;
        while self.below > t { self.bin -= 1; self.below -= self.hist[self.bin]; }
        while self.below + self.hist[self.bin] <= t { self.below += self.hist[self.bin]; self.bin += 1; }
        Some(self.bin as f32 + (t - self.below) as f32 / self.hist[self.bin] as f32 + 0.5 / self.hist[self.bin] as f32)
    }
}

/// Median-wavelet step at scale s ([oracle] exact on layers 1–2): the median detail d = c − med_s(c) is split at
/// k·σ (σ = 1.4826·MAD of d); the significant part stays in the layer and the rest of c is smoothed linearly by a
/// separable truncated Gaussian of radius s with weights 0.01^((x/s)²). Returns c_{j+1}.
fn median_wavelet_step(c: &[f32], w: usize, h: usize, s: usize, k: f32, pr: &Progress) -> Result<Vec<f32>, String> {
    let m = median_step(c, w, h, s, pr)?;
    let d: Vec<f32> = c.iter().zip(&m).map(|(a, b)| a - b).collect();
    let t = k * mad_sigma(&d);
    let r: Vec<f32> = c.iter().zip(&d).map(|(&a, &dd)| if dd.abs() > t { a - dd } else { a }).collect();
    let si = s as isize;
    let taps: Vec<(isize, f32)> = (-si..=si).map(|x| (x, 0.01f32.powf((x as f32 / s as f32).powi(2)))).collect();
    let sum: f32 = taps.iter().map(|t| t.1).sum();
    let taps: Vec<(isize, f32)> = taps.into_iter().map(|(x, v)| (x, v / sum)).collect();
    pr.check()?;
    Ok(sep_conv(&r, w, h, &taps))
}

/// Layers + residual (Σ = input). Layer j = c_j − c_{j+1} at scale 2^j (dyadic, `scale_delta` 0) or (j+1)·Δ.
pub fn median_transform(p: &[f32], w: usize, h: usize, n: usize, t: MedianTransform, mw_threshold: f32, scale_delta: usize) -> (Vec<Vec<f32>>, Vec<f32>) {
    median_transform_with(p, w, h, n, t, mw_threshold, scale_delta, Progress::none()).expect("Progress::none never cancels")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn median_transform_with(p: &[f32], w: usize, h: usize, n: usize, t: MedianTransform, mw_threshold: f32, scale_delta: usize,
    pr: &Progress) -> Result<(Vec<Vec<f32>>, Vec<f32>), String> {
    if w == 0 || h == 0 || p.len() != w * h { return Ok((vec![vec![0.0; p.len()]; n], p.to_vec())); }
    let mut c = p.to_vec();
    let mut layers = Vec::with_capacity(n);
    for j in 0..n {
        // design choice: an element wider than the image adds nothing but cost (mirrored borders), so cap it
        let s = mmt_scale(j, scale_delta).min(w.max(h));
        let next = match t {
            MedianTransform::Median => median_step(&c, w, h, s, pr)?,
            MedianTransform::MedianWavelet => median_wavelet_step(&c, w, h, s, mw_threshold, pr)?,
        };
        layers.push(c.iter().zip(&next).map(|(a, b)| a - b).collect());
        c = next;
    }
    Ok((layers, c))
}

/// Local adaptive NR (LANR) — design choice: the doc gives only "a noise value in MAD units applied before
/// thresholding to remove isolated outliers"; the oracle response was not recovered in 3 rounds.
/// Coefficients above the threshold whose 3×3 neighbourhood median of |w| is below `adaptive`·σ are isolated
/// outliers and are attenuated like noise.
fn lanr(d: &[f32], w: usize, h: usize, lim: f32) -> Vec<bool> {
    let a: Vec<f32> = d.iter().map(|x| x.abs()).collect();
    (0..w * h).into_par_iter().map(|i| {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        let mut v = [0.0f32; 9];
        let mut k = 0;
        for dy in -1..=1 { for dx in -1..=1 { v[k] = a[mirror(y + dy, h) * w + mirror(x + dx, w)]; k += 1; } }
        v.sort_unstable_by(f32::total_cmp);
        v[4] < lim
    }).collect()
}

fn mmt_plane(p: &[f32], w: usize, h: usize, prm: &MmtParams, pr: &Progress, step: (usize, usize)) -> Result<Vec<f32>, String> {
    let n = prm.layers.len();
    pr.set(step.0 as f32 / step.1 as f32, &format!("median transform, channel {}/{}", step.0 + 1, step.1));
    let (layers, res) = median_transform_with(p, w, h, n, prm.transform, prm.median_wavelet_threshold, prm.scale_delta, pr)?;
    let mut out = if prm.residual { res.iter().map(|v| bias_weight(prm.residual_bias) * v).collect() } else { vec![0.0; w * h] };
    let mut delta = vec![0.0f32; w * h]; // NR change only: the linear mask scales this ([oracle] as MLT)
    for (j, (c, l)) in layers.into_iter().zip(&prm.layers).enumerate() {
        pr.check()?;
        pr.set((step.0 * n + j) as f32 / (step.1 * n) as f32, &format!("layer {}/{n}, channel {}/{}", j + 1, step.0 + 1, step.1));
        if !l.enabled { continue; }
        let wt = bias_weight(l.bias);
        if l.nr {
            // [oracle] exact: hard threshold, |w| < T·1.4826·MAD(w) → w·(1 − amount) (doc §2.4)
            let sg = mad_sigma(&c);
            let t = l.threshold * sg;
            let out_lier = if l.adaptive > 0.0 { Some(lanr(&c, w, h, l.adaptive * sg)) } else { None };
            delta.par_iter_mut().enumerate().for_each(|(i, o)| {
                let v = c[i];
                if v.abs() < t || out_lier.as_ref().is_some_and(|m| m[i]) { *o -= wt * l.amount * v; }
            });
        }
        out.par_iter_mut().zip(c.par_iter()).for_each(|(o, v)| *o += wt * v);
    }
    pr.check()?;
    let mask = prm.linear_mask.map(|m| linear_mask(p, w, h, &m));
    out.par_iter_mut().enumerate().for_each(|(i, o)| {
        let k = mask.as_ref().map_or(1.0, |m| m[i]);
        *o = if p[i].is_finite() { *o + k * delta[i] } else { f32::NAN };
    });
    Ok(out)
}

/// MultiscaleMedianTransform, each channel independently (RGB/K target, as MLT [oracle]).
pub fn apply_mmt(img: &Image, p: &MmtParams) -> Result<Image, String> { apply_mmt_with(img, p, Progress::none()) }

/// [`apply_mmt`] with cancellation and a progress fraction over channels × layers.
pub fn apply_mmt_with(img: &Image, p: &MmtParams, progress: &Progress) -> Result<Image, String> {
    // Ranges: PixInsight 1.9.6 PJSR set-and-read-back ([oracle] where probed; threshold max shared with MLT).
    if img.width == 0 || img.height == 0 { return Err("empty image".into()); }
    if p.layers.is_empty() || p.layers.len() > 16 { return Err("1 to 16 detail layers".into()); }
    let r = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
    if !p.layers.iter().all(|l| r(l.bias, -1.0, 15.0) && r(l.threshold, 0.0, 40.0) && r(l.amount, 0.0, 1.0) && r(l.adaptive, 0.0, 20.0)) {
        return Err("bias in [−1,15], threshold in [0,40], amount in [0,1], adaptive in [0,20]".into());
    }
    if !r(p.residual_bias, -1.0, 15.0) { return Err("residual bias in [−1,15]".into()); }
    if !r(p.median_wavelet_threshold, 0.0, 10.0) { return Err("median-wavelet threshold in [0,10]".into()); }
    if p.scale_delta > 32 { return Err("scale delta in 0..=32".into()); }
    if !r(p.low_range, 0.0, 1.0) || !r(p.high_range, 0.0, 1.0) { return Err("low/high range in [0,1]".into()); }
    if let Some(m) = p.linear_mask {
        if !r(m.amplification, 1.0, 1000.0) || !r(m.smoothness, 0.0, 10.0) { return Err("mask amplification in [1,1000], smoothness in [0,10]".into()); }
    }
    let (w, h) = (img.width, img.height);
    let mut out = img.clone();
    for c in 0..img.channels {
        let o = mmt_plane(img.plane(c), w, h, p, progress, (c, img.channels))?;
        out.data[c * w * h..(c + 1) * w * h].copy_from_slice(&o);
    }
    // Dynamic range extension ([oracle] exact): lo = min(0, max(min, −low)), hi = max(1, min(max, 1 + high)),
    // v → (v − lo)/(hi − lo); then the output is clamped to [0,1] as MLT. Extremes over all channels (design choice).
    let (mn, mx) = out.data.iter().filter(|x| x.is_finite()).fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    let (lo, hi) = if p.low_range > 0.0 || p.high_range > 0.0 { (mn.max(-p.low_range).min(0.0), mx.min(1.0 + p.high_range).max(1.0)) } else { (0.0, 1.0) };
    out.data.par_iter_mut().for_each(|v| *v = ((*v - lo) / (hi - lo)).clamp(0.0, 1.0));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy(w: usize, h: usize, base: f32, sigma: f32, seed: u32) -> Vec<f32> {
        let mut s = seed;
        let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 };
        (0..w * h).map(|_| base + sigma * (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos()).collect()
    }
    fn mono(w: usize, h: usize, data: Vec<f32>) -> Image { let mut m = Image::new(w, h, 1); m.data = data; m }
    fn sd(v: &[f32]) -> f32 { let m = v.iter().sum::<f32>() / v.len() as f32; (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt() }

    #[test]
    fn starlet_reconstructs_and_nan_stays_local() {
        let (w, h) = (64, 48);
        let mut p = noisy(w, h, 0.3, 0.05, 1);
        let (l, r) = starlet(&p, w, h, 5);
        for i in 0..w * h { assert!((l.iter().map(|x| x[i]).sum::<f32>() + r[i] - p[i]).abs() < 1e-5); }
        p[20 * w + 30] = f32::NAN;
        let o = apply(&mono(w, h, p.clone()), &Params::preset(0.5)).unwrap();
        assert!(o.data[20 * w + 30].is_nan());
        assert_eq!(o.data.iter().filter(|x| x.is_nan()).count(), 1);
    }

    #[test]
    fn disabled_layers_leave_residual_and_bias_boosts() {
        let (w, h) = (64, 48);
        let p = noisy(w, h, 0.4, 0.02, 2);
        let (l, r) = starlet(&p, w, h, 4);
        let off = Params { layers: vec![Layer { enabled: false, ..Layer::default() }; 4], ..Params::default() };
        let o = apply(&mono(w, h, p.clone()), &off).unwrap();
        assert!(o.data.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-6));
        let mut b = Params::default();
        b.layers[0].bias = 0.1;
        let o = apply(&mono(w, h, p.clone()), &b).unwrap();
        let l0b: Vec<f32> = (0..w * h).map(|i| o.data[i] - p[i] + l[0][i]).collect();
        assert!(sd(&l0b) > 1.9 * sd(&l[0]), "bias 0.1 doubles layer 1");
        assert_eq!(apply(&mono(w, h, p.clone()), &Params::default()).unwrap().data.iter().zip(&p).filter(|(a, b)| (*a - *b).abs() > 1e-6).count(), 0);
    }

    #[test]
    fn preset_identity_and_strength() {
        let (w, h) = (128, 128);
        let p = noisy(w, h, 0.2, 0.01, 3);
        let id = apply(&mono(w, h, p.clone()), &Params::preset(0.0)).unwrap();
        assert!(id.data.iter().zip(&p).all(|(a, b)| (a - b).abs() < 1e-6));
        let mut img = p.clone();
        let (cx, cy) = (64.0, 64.0);
        let mut star = img.clone();
        for y in 0..h { for x in 0..w {
            star[y * w + x] += 0.6 * (-((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)) / (2.0 * 2.0 * 2.0)).exp();
        }}
        let o = apply(&mono(w, h, img.clone()), &Params::preset(0.5)).unwrap();
        let flat = |v: &[f32]| sd(&(10..40).flat_map(|y| (10..40).map(move |x| v[y * w + x])).collect::<Vec<_>>());
        assert!(flat(&o.data) < 0.7 * flat(&img), "noise {} → {}", flat(&img), flat(&o.data));
        img = star;
        let o = apply(&mono(w, h, img.clone()), &Params::preset(0.5)).unwrap();
        let (i0, o0) = (img[64 * w + 64] - 0.2, o.data[64 * w + 64] - 0.2);
        assert!(o0 >= 0.9 * i0, "star peak {i0} → {o0}");
    }

    #[test]
    fn linear_mask_protects_bright() {
        let (w, h) = (64, 64);
        let p: Vec<f32> = noisy(w, h, 0.0, 0.01, 4).iter().enumerate().map(|(i, n)| if i % w < 32 { 0.1 + n } else { 0.8 + n }).collect();
        let mut prm = Params::preset(1.0);
        prm.linear_mask = Some(LinearMask { amplification: 2.0, smoothness: 1.0, inverted: true });
        let o = apply(&mono(w, h, p.clone()), &prm).unwrap();
        let ch = |x0: usize| (8..56).flat_map(|y| (x0..x0 + 16).map(move |x| y * w + x)).map(|i| (o.data[i] - p[i]).abs()).sum::<f32>();
        assert!(ch(48) < 0.05 * ch(4), "bright side changed {} vs dark {}", ch(48), ch(4));
    }

    #[test]
    fn amount_iterations_negative_bias() {
        let (w, h) = (64, 64);
        let p = noisy(w, h, 0.3, 0.02, 6);
        let run = |l: Layer| { let mut q = Params::default(); q.layers[0] = l; apply(&mono(w, h, p.clone()), &q).unwrap().data };
        let nr = Layer { nr: true, threshold: 1.0, ..Layer::default() };
        let (full, half, two) = (run(nr), run(Layer { amount: 0.5, ..nr }), run(Layer { iterations: 2, ..nr }));
        // amount 0.5 is exactly halfway between input and full NR (linear in amount, no clamping at 0.3 ± noise)
        assert!((0..w * h).all(|i| (half[i] - 0.5 * (p[i] + full[i])).abs() < 1e-5));
        assert!(sd(&two) < sd(&full) && sd(&full) < sd(&p));
        let neg = run(Layer { bias: -0.05, ..Layer::default() });
        assert!(sd(&neg) < sd(&p), "negative bias damps layer 1");
    }

    #[test]
    fn invalid_params_err_and_tiny_ok() {
        let im = mono(8, 8, vec![0.5; 64]);
        let bad = |f: &dyn Fn(&mut Params)| { let mut q = Params::preset(0.5); f(&mut q); apply(&im, &q).is_err() };
        assert!(bad(&|q| q.layers[0].threshold = f32::INFINITY));
        assert!(bad(&|q| q.layers[0].threshold = f32::NAN));
        assert!(bad(&|q| q.layers[0].bias = f32::NAN));
        assert!(bad(&|q| q.layers[0].bias = 20.0));
        assert!(bad(&|q| q.layers[0].amount = 1.5));
        assert!(bad(&|q| q.layers[0].iterations = 0));
        assert!(bad(&|q| q.layers[0].iterations = 65));
        assert!(bad(&|q| q.layers.clear()));
        assert!(bad(&|q| q.linear_mask = Some(LinearMask { amplification: 0.0, ..LinearMask::default() })));
        assert!(bad(&|q| q.linear_mask = Some(LinearMask { smoothness: 1e9, ..LinearMask::default() })));
        assert!(apply(&Image::new(0, 5, 1), &Params::default()).is_err());
        // flat image: σ = 0 on every layer, must not panic
        assert!(apply(&im, &Params::preset(1.0)).unwrap().data.iter().all(|&v| (v - 0.5).abs() < 1e-6));
        let mut q = Params::preset(1.0);
        q.layers.push(Layer::default());
        q.linear_mask = Some(LinearMask::default());
        let t = apply(&mono(3, 2, vec![0.1, 0.4, 0.2, 0.9, 0.3, 0.5]), &q).unwrap();
        assert!(t.data.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn performance_2000x1500() {
        let (w, h) = (2000, 1500);
        let img = mono(w, h, noisy(w, h, 0.2, 0.01, 5));
        let mut p = Params::preset(0.5);
        p.layers.push(Layer::default());
        let t = std::time::Instant::now();
        apply(&img, &p).unwrap();
        assert!(t.elapsed().as_secs_f32() < 2.0, "{:?}", t.elapsed());
    }

    // Latency bound only holds in the optimised build (debug: ~0.4 s). Runs in release only.
    #[test]
    #[cfg_attr(debug_assertions, ignore = "200 ms bound is for release builds; run with --release")]
    fn denoise_with_cancels_within_200ms() {
        let (w, h) = (2000, 2000);
        let img = mono(w, h, noisy(w, h, 0.2, 0.01, 9));
        let l = Layer { nr: true, iterations: 64, ..Layer::default() };
        let p = Params { layers: vec![l; 8], residual: true, linear_mask: Some(LinearMask::default()) };
        let pr = crate::progress::Progress::new();
        let c = pr.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(50)); c.cancel(); std::time::Instant::now() });
        let r = apply_with(&img, &p, &pr);
        let end = std::time::Instant::now();
        let at = t.join().unwrap();
        assert_eq!(r.err().as_deref(), Some("cancelled"));
        assert!(end.duration_since(at).as_millis() < 200, "{:?}", end.duration_since(at));
    }

    // ---- MMT ----
    fn brute_step(c: &[f32], w: usize, h: usize, s: usize) -> Vec<f32> {
        let med = |k: usize, x: usize, y: usize| {
            let r = s as isize + 1;
            let mut v: Vec<f32> = (-r..=r).flat_map(|dy| (-r..=r).map(move |dx| (dx, dy)))
                .filter(|(dx, dy)| (dx * dx + dy * dy) as usize <= k)
                .map(|(dx, dy)| c[mirror(y as isize + dy, h) * w + mirror(x as isize + dx, w)]).collect();
            v.sort_by(f32::total_cmp);
            v[(v.len() - 1) / 2]
        };
        (0..w * h).map(|i| 0.5 * (med(s * s, i % w, i / w) + med(s * s + s, i % w, i / w))).collect()
    }

    #[test]
    fn mmt_layers_sum_to_input_and_small_scales_exact() {
        let (w, h) = (40, 33);
        let p = noisy(w, h, 0.3, 0.05, 21);
        for t in [MedianTransform::Median, MedianTransform::MedianWavelet] {
            let (l, r) = median_transform(&p, w, h, 5, t, 5.0, 0);
            for i in 0..w * h { assert!((l.iter().map(|x| x[i]).sum::<f32>() + r[i] - p[i]).abs() < 1e-6); }
        }
        let (l, _) = median_transform(&p, w, h, 1, MedianTransform::Median, 5.0, 3);
        let b = brute_step(&p, w, h, 3);
        assert!((0..w * h).all(|i| (p[i] - l[0][i] - b[i]).abs() < 1e-7));
    }

    #[test]
    fn mmt_histogram_median_accurate_on_linear_sky() {
        // linear data: sky 0.002 ± 0.0002 with one saturated pixel stretching the range to 1
        let (w, h) = (96, 80);
        let mut p = noisy(w, h, 0.002, 0.0002, 22);
        p[40 * w + 50] = 1.0;
        let fast = median_step(&p, w, h, 8, Progress::none()).unwrap();
        let exact = brute_step(&p, w, h, 8);
        let e = fast.iter().zip(&exact).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(e < 2e-6, "max error {e} vs sky σ 2e-4");
    }

    #[test]
    fn mmt_ringing_free_sharpen() {
        let (w, h) = (48, 16);
        let p: Vec<f32> = (0..w * h).map(|i| if i % w < 24 { 0.2 } else { 0.6 }).collect();
        let mut q = MmtParams::default();
        q.layers[1].bias = 0.5;
        let o = apply_mmt(&mono(w, h, p.clone()), &q).unwrap();
        assert!(o.data.iter().all(|&v| (0.2 - 1e-6..=0.6 + 1e-6).contains(&v)), "a median transform has no ringing at a step");
    }

    #[test]
    fn mmt_nr_reduces_noise_keeps_star() {
        let (w, h) = (128, 128);
        let mut img = noisy(w, h, 0.2, 0.01, 23);
        for y in 0..h { for x in 0..w {
            img[y * w + x] += 0.6 * (-((x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2)) / 8.0).exp();
        }}
        let o = apply_mmt(&mono(w, h, img.clone()), &MmtParams::preset(0.5)).unwrap();
        let flat = |v: &[f32]| sd(&(10..40).flat_map(|y| (10..40).map(move |x| v[y * w + x])).collect::<Vec<_>>());
        assert!(flat(&o.data) < 0.7 * flat(&img), "noise {} → {}", flat(&img), flat(&o.data));
        let (i0, o0) = (img[64 * w + 64] - 0.2, o.data[64 * w + 64] - 0.2);
        assert!(o0 >= 0.9 * i0, "star peak {i0} → {o0}");
        let id = apply_mmt(&mono(w, h, img.clone()), &MmtParams::preset(0.0)).unwrap();
        assert!(id.data.iter().zip(&img).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn mmt_median_wavelet_hybrid_switches() {
        // a bright star goes to the median (significant) part of layer 1; flat noise is smoothed linearly
        let (w, h) = (64, 64);
        let mut p = noisy(w, h, 0.3, 0.01, 24);
        p[32 * w + 32] += 0.5;
        let (lm, _) = median_transform(&p, w, h, 1, MedianTransform::Median, 5.0, 0);
        let (lw, _) = median_transform(&p, w, h, 1, MedianTransform::MedianWavelet, 5.0, 0);
        assert!((lw[0][32 * w + 32] - lm[0][32 * w + 32]).abs() < 0.02 * lm[0][32 * w + 32], "star keeps its median detail");
        assert!(sd(&lw[0][..16 * w]) < 0.5 * sd(&lm[0][..16 * w]), "noise is mostly not in the hybrid's layer 1");
    }

    #[test]
    fn mmt_edge_cases() {
        let im = mono(8, 8, vec![0.5; 64]);
        let bad = |f: &dyn Fn(&mut MmtParams)| { let mut q = MmtParams::preset(0.5); f(&mut q); apply_mmt(&im, &q).is_err() };
        assert!(bad(&|q| q.layers[0].threshold = f32::NAN));
        assert!(bad(&|q| q.layers[0].amount = 2.0));
        assert!(bad(&|q| q.layers[0].adaptive = -1.0));
        assert!(bad(&|q| q.layers.clear()));
        assert!(bad(&|q| q.median_wavelet_threshold = 15.0));
        assert!(bad(&|q| q.low_range = 2.0));
        assert!(bad(&|q| q.scale_delta = 33));
        assert!(apply_mmt(&Image::new(0, 3, 1), &MmtParams::default()).is_err());
        assert!(apply_mmt(&im, &MmtParams::preset(1.0)).unwrap().data.iter().all(|&v| (v - 0.5).abs() < 1e-6));
        let mut q = MmtParams::preset(1.0);
        q.layers = vec![MmtLayer { nr: true, adaptive: 1.0, ..MmtLayer::default() }; 16];
        q.transform = MedianTransform::MedianWavelet;
        q.linear_mask = Some(LinearMask::default());
        assert!(apply_mmt(&mono(1, 1, vec![0.3]), &q).unwrap().data[0].is_finite());
        let mut p = noisy(32, 32, 0.3, 0.02, 25);
        p[100] = f32::NAN;
        let mut rgb = Image::new(32, 32, 3);
        rgb.data = [p.clone(), p.clone(), p].concat();
        let o = apply_mmt(&rgb, &MmtParams::preset(0.5)).unwrap();
        assert_eq!(o.data.iter().filter(|v| v.is_nan()).count(), 3);
        assert_eq!(median_transform(&[], 0, 0, 3, MedianTransform::Median, 5.0, 0).0.len(), 3);
    }

    #[test]
    fn mmt_cancels() {
        let (w, h) = (1500, 1500);
        let img = mono(w, h, noisy(w, h, 0.2, 0.01, 26));
        let mut q = MmtParams::preset(0.5);
        q.layers = vec![MmtLayer::default(); 9];
        let pr = Progress::new();
        let c = pr.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(50)); c.cancel(); std::time::Instant::now() });
        let r = apply_mmt_with(&img, &q, &pr);
        let at = t.join().unwrap();
        assert_eq!(r.err().as_deref(), Some("cancelled"));
        assert!(at.elapsed().as_millis() < 500, "{:?}", at.elapsed());
    }
}
