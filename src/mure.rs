//! MureDenoise (doc: /Applications/PixInsight/doc/scripts/MureDenoise; P07 §2.3, §4.2) and MureDenoiseDetectorSettings.
//! Mixed Poisson–Gaussian hypothesis y ~ νP(αηx/ν)/(αη) + N(δ, νσ²/η) (doc §1.1). The image is mapped to "counts"
//! z = (y − δ)·αη/ν (Poisson intensity αηx/ν plus white Gaussian variance α²ησ²/ν) and denoised by interscale
//! PURE-LET in the unnormalised 2-D Haar domain (Luisier, Vonesch, Blu & Unser, Signal Processing 90:415–427, 2010,
//! §2–§3: sums/differences, eq. 4 risk, eq. 9 LET0 with T² = 6|s|, eq. 10 interscale predictor s₋₁ − s₊₁, eq. 11
//! classifier), extended to the Gaussian component with Stein's lemma (design: derivation in SPEC.md "MURE denoise";
//! Luisier, Blu & Unser, IEEE TIP 20(3), 2011 is the published mixed-noise version, on a different transform).
//! Cycle spinning averages over 2-D shifts (doc §1.4). Registration correlation: per-scale C(κ, ι, η) (doc §1.2).
use crate::{interp::{self, Algo}, mask, median, progress::Progress, Image};
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detector { pub gain: f32 /*e-/DN*/, pub sigma: f32 /*DN*/, pub offset: f32 /*DN*/ }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MureParams { pub detector: Detector, pub combination: usize /*1*/, pub interp: Algo, pub variance_scale: f32 /*1*/,
    pub cycle_spins: usize /*8*/, pub gradient_classifier: bool }

impl Default for MureParams {
    /// Doc §2.1 defaults (combination 1, Nearest, variance scale 1, 8 cycle spins, classifier off); gain 1 e⁻/DN and
    /// zero Gaussian noise are placeholders the caller must replace (the script has no defaults for them).
    fn default() -> Self {
        Self { detector: Detector { gain: 1.0, sigma: 0.0, offset: 0.0 }, combination: 1, interp: Algo::Nearest,
               variance_scale: 1.0, cycle_spins: 8, gradient_classifier: false }
    }
}

impl MureParams {
    /// Fills gain (`EGAIN` / `adc_step`, see `adc_step`), combination count (`NCOMBINE`) and interpolation (`REGINTRP`,
    /// P09) from header keywords; missing keywords keep the current values. DarkField's batch masters carry NCOMBINE and
    /// REGINTRP but not EGAIN, so the caller reads EGAIN and the ADC step from a raw light when needed.
    pub fn with_keywords(mut self, img: &Image, adc_step: u32) -> Self {
        if let Some(g) = img.keyword("EGAIN").and_then(|v| v.trim().parse::<f32>().ok()).filter(|g| *g > 0.0) { self.detector.gain = g / adc_step.max(1) as f32; }
        if let Some(n) = img.keyword("NCOMBINE").and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n > 0) { self.combination = n; }
        if let Some(a) = img.keyword("REGINTRP").and_then(interp_from_keyword) { self.interp = a; }
        self
    }
}

/// ADC step of integer data stored at 16 bits: the largest of 16, 8, 4, 2 that divides every sampled raw DN
/// (a 12-bit camera writes values ×16). EGAIN is e⁻ per native ADC unit, so the gain in DarkField's 16-bit DN is
/// EGAIN / step (found on the user's M101 ASI frames: every DN a multiple of 16; with raw EGAIN the method noise
/// misses the signal dependence by 10 %, with EGAIN/16 it tracks it within 5 %). Use on a raw (uncalibrated) frame.
pub fn adc_step(raw: &Image, dn_scale: f32) -> u32 {
    let q: Vec<u32> = raw.data.iter().step_by(7).take(200_000).filter(|v| v.is_finite() && **v > 0.0).map(|v| (v * dn_scale).round() as u32).collect();
    if q.is_empty() { return 1; }
    [16u32, 8, 4, 2].into_iter().find(|s| q.iter().all(|v| v % s == 0)).unwrap_or(1)
}

/// `REGINTRP` value → kernel. The batch writes `stack::Interp`'s Debug name, upper case, cut to 8 characters (P09).
/// AUTO → Lanczos-3: StarAlignment's Auto picks Lanczos-3 for same-scale frames (interp::resolve_auto_registration,
/// r ≤ 2), which is the only case MURE supports (doc: no up/down-sampling). Kernels beyond the doc's six get their own
/// Monte-Carlo S(κ) (design choice; the script only lists Nearest … Lanczos-5).
pub fn interp_from_keyword(v: &str) -> Option<Algo> {
    Some(match v.trim().trim_matches('\'').trim().to_ascii_uppercase().as_str() {
        "NEAREST" => Algo::Nearest, "BILINEAR" => Algo::Bilinear, "BICUBIC" => Algo::BicubicSpline,
        "LANCZOS3" | "AUTO" => Algo::Lanczos3, "LANCZOS4" => Algo::Lanczos4, "LANCZOS5" => Algo::Lanczos5,
        "BICUBICB" => Algo::BicubicBSpline, "MITCHELL" => Algo::MitchellNetravali, "CATMULLR" => Algo::CatmullRom,
        "CUBICBSP" => Algo::CubicBSplineFilter, "CARDINAL" => Algo::CardinalQuinticBSpline,
        _ => return None,
    })
}

/// S(κ, ι) for κ = 0..max_scale (doc §1.2 and Fig. 1, κ = 0 is the pixel): variance of the 2^κ×2^κ block sums
/// (Haar scaling coefficients at scale κ) of white unit noise resampled at a uniform random sub-pixel offset with
/// `algo`, over the unresampled value 4^κ. Doc: "numerical integration over the unit pixel domain on Gaussian
/// variates"; design: a stratified 8×8 grid of offsets on 448² of N(0,1), fixed seed, so the table is deterministic. Bilinear
/// has the closed form ((2^κ − 1/3)/2^κ)²: 4/9, (5/6)², (11/12)², matching the doc's figure (0.44, 0.70, 0.84).
/// Measured for κ ≤ 4; beyond, the deficit 1 − S halves per scale (as it does analytically for Bilinear). Interpolation
/// clamping is off (meaningless on zero-mean noise). Nearest is exactly 1 (doc). Returns max_scale + 1 values.
pub fn variance_scaling(algo: Algo, max_scale: usize) -> Vec<f32> {
    if algo == Algo::Nearest { return vec![1.0; max_scale + 1]; }
    const N: usize = 448; // 7·64: whole blocks up to scale 6
    const MEAS: usize = 4; // ≥ 784 blocks per offset
    const B: usize = 8; // margin ≥ the widest kernel (Lanczos-5: 5 px)
    let w = N + 2 * B;
    let mut rng = crate::synth::Rng::new(0x5EED_3C);
    let noise: Vec<f32> = (0..w * w).map(|_| rng.normal() as f32).collect();
    // offsets on a stratified 8×8 grid (cell centres): the integral over the unit pixel, not a random sample of it
    let offs: Vec<(f64, f64)> = (0..64).map(|i| (((i % 8) as f64 + 0.5) / 8.0, ((i / 8) as f64 + 0.5) / 8.0)).collect();
    let opts = interp::InterpOpts { clamp: None, ..Default::default() };
    let plane = interp::Plane::new(&noise, w, w, algo, &opts, (2, 2));
    let sums: Vec<[f64; MEAS + 1]> = offs.par_iter().map(|&(dx, dy)| {
        let mut s: Vec<f32> = (0..N * N).map(|i| plane.sample((i % N + B) as f64 + dx, (i / N + B) as f64 + dy).unwrap_or(0.0)).collect();
        let (mut n, mut out) = (N, [0.0; MEAS + 1]);
        for (k, o) in out.iter_mut().enumerate() {
            if k > 0 { s = haar(&s, n, n).0; n /= 2; }
            *o = s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64;
        }
        out
    }).collect();
    // ratio estimator: the same block sums of the unresampled field (Nearest at offset 0) replace the expected 4^κ,
    // which cancels this one noise realisation's own sample variance at coarse κ (784 blocks at κ = 4)
    let refv: [f64; MEAS + 1] = {
        let mut s: Vec<f32> = (0..N * N).map(|i| noise[(i / N + B) * w + i % N + B]).collect();
        let (mut n, mut out) = (N, [0.0; MEAS + 1]);
        for (k, o) in out.iter_mut().enumerate() {
            if k > 0 { s = haar(&s, n, n).0; n /= 2; }
            *o = s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64;
        }
        out
    };
    let sk = |k: usize| sums.iter().map(|r| r[k]).sum::<f64>() / sums.len() as f64 / refv[k];
    (0..=max_scale).map(|k| (if k <= MEAS { sk(k) } else { 1.0 - (1.0 - sk(MEAS)) / 2f64.powi((k - MEAS) as i32) }).min(1.0) as f32).collect()
}

/// One unnormalised 2-D Haar level of an even w×h plane (Signal Processing 2010 §2.2, separable):
/// s = a+b+c+d, HL = (a+c)−(b+d) (along x), LH = (a+b)−(c+d) (along y), HH = (a+d)−(b+c).
fn haar(s: &[f32], w: usize, h: usize) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
    let (w2, h2) = (w / 2, h / 2);
    let mut o = [vec![0.0f32; w2 * h2], vec![0.0; w2 * h2], vec![0.0; w2 * h2], vec![0.0; w2 * h2]];
    let [s2, hl, lh, hh] = &mut o;
    s2.par_chunks_mut(w2).zip(hl.par_chunks_mut(w2)).zip(lh.par_chunks_mut(w2)).zip(hh.par_chunks_mut(w2)).enumerate()
        .for_each(|(y, (((r0, r1), r2), r3))| for x in 0..w2 {
            let i = 2 * y * w + 2 * x;
            let (a, b, c, d) = (s[i], s[i + 1], s[i + w], s[i + w + 1]);
            r0[x] = a + b + c + d; r1[x] = (a + c) - (b + d); r2[x] = (a + b) - (c + d); r3[x] = (a + d) - (b + c);
        });
    let [a, b, c, d] = o;
    (a, b, c, d)
}

fn ihaar(s2: &[f32], hl: &[f32], lh: &[f32], hh: &[f32], w2: usize, h2: usize) -> Vec<f32> {
    let w = 2 * w2;
    let mut s = vec![0.0f32; w * 2 * h2];
    s.par_chunks_mut(2 * w).enumerate().for_each(|(y, rows)| for x in 0..w2 {
        let i = y * w2 + x;
        let (q, u, v, t) = (s2[i], hl[i], lh[i], hh[i]);
        rows[2 * x] = 0.25 * (q + u + v + t);
        rows[2 * x + 1] = 0.25 * (q - u + v - t);
        rows[w + 2 * x] = 0.25 * (q + u - v - t);
        rows[w + 2 * x + 1] = 0.25 * (q - u - v + t);
    });
    s
}

const K: usize = 6;

/// LET basis at (d, s) with fixed predictor `dt` and classifier input `p`; values and ∂/∂d, ∂/∂s.
/// θ₁ = d, θ₂ = d(1 − e^{−d²/2T²}) with T² = 6(|s| + v) (paper eq. 9, T² = 6|s|, plus the Gaussian variance v of the
/// coefficient: design), θ₃ = d̃ (eq. 10). Classifier (eq. 11): w = e^{−p²/(12(|s|+v))} splits each into w·θ, (1−w)·θ.
#[inline]
fn basis(d: f64, s: f64, dt: f64, p: f64, v: f64, cls: bool) -> ([f64; K], [f64; K], [f64; K]) {
    let sg = if s >= 0.0 { 1.0 } else { -1.0 };
    let t2 = 6.0 * (s.abs() + v) + 1e-12;
    let e = (-d * d / (2.0 * t2)).exp();
    let b = [d, d * (1.0 - e), dt];
    let bd = [1.0, 1.0 - e + e * d * d / t2, 0.0];
    let bs = [0.0, -3.0 * sg * d * d * d * e / (t2 * t2), 0.0];
    let (mut val, mut dd, mut ds) = ([0.0; K], [0.0; K], [0.0; K]);
    if !cls {
        val[..3].copy_from_slice(&b); dd[..3].copy_from_slice(&bd); ds[..3].copy_from_slice(&bs);
    } else {
        let q = 2.0 * t2;
        let w = (-p * p / q).exp();
        let dw = w * p * p / (q * q) * 12.0 * sg;
        for i in 0..3 {
            val[i] = w * b[i]; val[3 + i] = (1.0 - w) * b[i];
            dd[i] = w * bd[i]; dd[3 + i] = (1.0 - w) * bd[i];
            ds[i] = dw * b[i] + w * bs[i]; ds[3 + i] = -dw * b[i] + (1.0 - w) * bs[i];
        }
    }
    (val, dd, ds)
}

/// Solves Ma = c (K' ≤ 6) after diagonal equilibration (θ₁ = d and θ₂ ≈ d for large d are nearly collinear), with a
/// relative ridge 1e-9 so flat subbands stay finite; Gaussian elimination with partial pivoting.
fn solve(m: &[[f64; K]; K], c: &[f64; K], k: usize) -> [f64; K] {
    let sc: Vec<f64> = (0..k).map(|i| if m[i][i] > 0.0 { 1.0 / m[i][i].sqrt() } else { 0.0 }).collect();
    let mut a = [[0.0; K + 1]; K];
    for i in 0..k { for j in 0..k { a[i][j] = m[i][j] * sc[i] * sc[j] + if i == j { 1e-9 } else { 0.0 }; } a[i][K] = c[i] * sc[i]; }
    for col in 0..k {
        let piv = (col..k).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs())).unwrap();
        a.swap(col, piv);
        if a[col][col].abs() < 1e-300 { continue; }
        for r in 0..k {
            if r == col { continue; }
            let f = a[r][col] / a[col][col];
            if f != 0.0 { for j in col..=K { a[r][j] -= f * a[col][j]; } }
        }
    }
    let mut x = [0.0; K];
    for i in 0..k { x[i] = if a[i][i].abs() < 1e-300 { 0.0 } else { a[i][K] / a[i][i] * sc[i] }; }
    x
}

type Terms = ([[f64; K]; K], [f64; K], f64);

/// PURE-LET system of one subband: M = Σθθᵀ, c = Σ E{δθ} estimate, base = Σ(d² − s − v) (scaled units; see `shrink`).
fn let_terms(d: &[f32], s: &[f32], dt: &[f32], p: &[f32], c: f64, v: f64, cls: bool) -> Terms {
    let k = if cls { 6 } else { 3 };
    let at = |i: usize| (d[i] as f64 / c, s[i] as f64 / c, dt[i] as f64 / c, if cls { p[i] as f64 / c } else { 0.0 });
    let zero = || ([[0.0; K]; K], [0.0; K], 0.0);
    (0..d.len()).into_par_iter().with_min_len(4096).fold(zero, |mut acc, i| {
        let (dd, ss, tt, pp) = at(i);
        let (b, _, _) = basis(dd, ss, tt, pp, v, cls);
        let (bm, dm, sm) = basis(dd - 1.0, ss - 1.0, tt, pp, v, cls);
        let (bp, dp, sp) = basis(dd + 1.0, ss - 1.0, tt, pp, v, cls);
        for x in 0..k {
            for y in 0..k { acc.0[x][y] += b[x] * b[y]; }
            acc.1[x] += 0.5 * (dd * (bm[x] + bp[x]) + ss * (bm[x] - bp[x])) - 0.5 * v * (dm[x] + sm[x] + dp[x] - sp[x]);
        }
        acc.2 += dd * dd - ss - v;
        acc
    }).reduce(zero, |mut a, b| {
        for x in 0..K { for y in 0..K { a.0[x][y] += b.0[x][y]; } a.1[x] += b.1[x]; }
        a.2 += b.2;
        a
    })
}

/// Denoises one Haar subband in place by PURE-LET; returns the subband's risk estimate Σ(θ − δ)² (scaled units).
/// Coefficients are scaled by 1/c (registration correlation, so variance ≈ mean again); `v` = Gaussian variance of a
/// coefficient in scaled units. Risk (mixed extension of paper eq. 4, Stein's lemma on the Gaussian part):
/// E{δθ} = ½E{d(θ⁻+θ⁺) + s(θ⁻−θ⁺)} − ½v·E{∂_dθ⁻ + ∂_sθ⁻ + ∂_dθ⁺ − ∂_sθ⁺}, θ∓ = θ(d∓1, s−1); ‖δ‖² ≈ Σ(d² − s − v).
fn shrink(d: &mut [f32], s: &[f32], dt: &[f32], p: &[f32], c: f64, v: f64, cls: bool) -> f64 {
    let k = if cls { 6 } else { 3 };
    let (m, cv, base) = let_terms(d, s, dt, p, c, v, cls);
    let a = solve(&m, &cv, k);
    let d0 = d.to_vec();
    let at = |i: usize| (d0[i] as f64 / c, s[i] as f64 / c, dt[i] as f64 / c, if cls { p[i] as f64 / c } else { 0.0 });
    d.par_iter_mut().enumerate().for_each(|(i, o)| {
        let (dd, ss, tt, pp) = at(i);
        let (b, _, _) = basis(dd, ss, tt, pp, v, cls);
        *o = ((0..k).map(|x| a[x] * b[x]).sum::<f64>() * c) as f32;
    });
    // ε = aᵀMa − 2aᵀc + Σ(d² − s − v) (computed in full: the ridge makes aᵀMa ≠ aᵀc); back to unscaled units (×c²)
    let ama: f64 = (0..k).map(|x| (0..k).map(|y| a[x] * m[x][y] * a[y]).sum::<f64>()).sum();
    (ama - 2.0 * (0..k).map(|x| a[x] * cv[x]).sum::<f64>() + base) * c * c
}

/// Interscale predictor d̃ (paper eq. 10, Fig. 2: centred gradient z⁻¹ − z of the same-scale lowpass). Borders reflect
/// without repeating the edge (−1 → 1), so d̃ never reads the coefficient's own s (PURE needs d̃ independent of it).
fn predictor(s: &[f32], w: usize, h: usize, band: usize) -> Vec<f32> {
    let r = |i: isize, n: usize| { let n = n as isize; (if i < 0 { -i } else if i >= n { 2 * n - 2 - i } else { i }).clamp(0, n - 1) as usize };
    let at = |x: isize, y: isize| s[r(y, h) * w + r(x, w)];
    (0..w * h).into_par_iter().map(|i| {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        match band {
            0 => at(x - 1, y) - at(x + 1, y),
            1 => at(x, y - 1) - at(x, y + 1),
            _ => at(x - 1, y - 1) - at(x + 1, y - 1) - at(x - 1, y + 1) + at(x + 1, y + 1),
        }
    }).collect()
}

/// Classifier input p = Gaussian(σ = 1, radius 3) average of |d̃| (paper §3.2.3). The offsets whose d̃ contains this
/// coefficient's own s (±1 along the band's direction; the four diagonals for HH) are left out of the kernel, so p is
/// independent of s and the PURE perturbation θ(d ± 1, s − 1) stays exact (design: the paper's kernel includes them,
/// which biased the risk estimate by −65 % in `mure_risk_unbiased_over_realisations`).
fn classifier_input(dt: &[f32], w: usize, h: usize, band: usize) -> Vec<f32> {
    let skip = |i: isize, j: isize| match band { 0 => j == 0 && i.abs() == 1, 1 => i == 0 && j.abs() == 1, _ => i.abs() == 1 && j.abs() == 1 };
    let taps: Vec<(isize, isize, f32)> = (-3..=3isize).flat_map(|j| (-3..=3isize).map(move |i| (i, j)))
        .filter(|&(i, j)| !skip(i, j)).map(|(i, j)| (i, j, (-((i * i + j * j) as f32) / 2.0).exp())).collect();
    let r = |i: isize, n: usize| { let n = n as isize; (if i < 0 { -i } else if i >= n { 2 * n - 2 - i } else { i }).clamp(0, n - 1) as usize };
    let norm: f32 = taps.iter().map(|t| t.2).sum();
    (0..w * h).into_par_iter().map(|k| {
        let (x, y) = ((k % w) as isize, (k / w) as isize);
        taps.iter().map(|&(i, j, f)| f * dt[r(y + j, h) * w + r(x + i, w)].abs()).sum::<f32>() / norm
    }).collect()
}

/// PURE-LET on a plane whose sides are multiples of 2^levels, in counts. `g2` = per-pixel Gaussian variance,
/// `cs[κ]` = combination variance scaling C at scale κ (κ = 0 pixels). Returns (estimate, total risk estimate Σ over pixels of squared error).
fn denoise_counts(z: &[f32], w: usize, h: usize, g2: f64, cs: &[f32], levels: usize, cls: bool, progress: &Progress) -> Result<(Vec<f32>, f64), String> {
    let (mut s, mut cw, mut ch) = (z.to_vec(), w, h);
    let mut details = Vec::with_capacity(levels);
    let mut risk = 0.0;
    for j in 1..=levels {
        progress.check()?;
        let (s2, mut hl, mut lh, mut hh) = haar(&s, cw, ch);
        let (w2, h2) = (cw / 2, ch / 2);
        let n = 4f64.powi(j as i32); // pixels per scaling coefficient
        // level j is built from s^{j−1}, whose elements carry the variance scaling S(κ = j − 1) (doc Fig. 1, κ from 0)
        let c = cs.get(j - 1).copied().unwrap_or(1.0).clamp(1e-3, 1.0) as f64;
        let wgt = 1.0 / n; // orthogonality: pixel-domain squared error = Σ_j 4^{−j}‖err_j‖² + 4^{−J}‖err_s‖²
        for (band, d) in [&mut hl, &mut lh, &mut hh].into_iter().enumerate() {
            let dt = predictor(&s2, w2, h2, band);
            let p = if cls { classifier_input(&dt, w2, h2, band) } else { vec![] };
            risk += wgt * shrink(d, &s2, &dt, &p, c, n * g2 / c, cls);
        }
        details.push((hl, lh, hh, w2, h2));
        s = s2;
        (cw, ch) = (w2, h2);
    }
    // lowpass residual is kept (paper §2.3): its error is its noise, E = c·(intensity + n·g²) per coefficient
    let n = 4f64.powi(levels as i32);
    let cj = cs.get(levels).copied().unwrap_or(1.0).clamp(1e-3, 1.0) as f64;
    risk += s.iter().map(|&v| cj * (v as f64 + n * g2)).sum::<f64>() / n;
    for (hl, lh, hh, w2, h2) in details.into_iter().rev() { s = ihaar(&s, &hl, &lh, &hh, w2, h2); }
    Ok((s, risk))
}

/// Number of Haar levels: coarsest band ≥ 8 px, at most 7 (design choice).
fn levels_for(w: usize, h: usize) -> usize { (((w.min(h) / 8).max(2) as f64).log2().floor() as usize).clamp(1, 7) }

/// 2-D cycle-spin shifts (design: §4.2's (i mod 2^J, ⌊i/2^J⌋) only shifts x for 8 spins): the four 1-px phases, then
/// the same at diagonal offsets 2, 4, … so each group of four covers both parities in x and y.
fn spin(i: usize, period: usize) -> (usize, usize) {
    let q = 2 * (i / 4);
    (((i & 1) + q) % period, ((i >> 1 & 1) + q) % period)
}

/// Returns (denoised image, method-noise σ in DN = SD of input − output, doc §1.7).
/// `dn_scale`: DN per unit of the [0,1] image (65535 for 16-bit data) — DarkField stores normalised floats.
pub fn denoise(img: &Image, flat: Option<&Image>, dn_scale: f32, p: &MureParams) -> Result<(Image, f32), String> {
    denoise_with(img, flat, dn_scale, p, Progress::none())
}

pub fn denoise_with(img: &Image, flat: Option<&Image>, dn_scale: f32, p: &MureParams, progress: &Progress) -> Result<(Image, f32), String> {
    let (w, h) = (img.width, img.height);
    if img.channels != 1 || img.cfa.is_some() { return Err("MURE denoise is mono only; run it per channel on a mono-camera stack (not OSC)".into()); }
    if w < 256 || h < 256 { return Err("MURE denoise needs an image of at least 256×256 pixels".into()); }
    if img.data.len() != w * h { return Err("image data size mismatch".into()); }
    let d = &p.detector;
    if !(d.gain > 0.0 && d.gain.is_finite()) { return Err("detector gain must be > 0 e-/DN".into()); }
    if !(d.sigma >= 0.0 && d.sigma.is_finite()) || !d.offset.is_finite() { return Err("detector Gaussian noise must be ≥ 0 and offset finite".into()); }
    if p.combination == 0 || p.cycle_spins == 0 || !(p.variance_scale > 0.0 && p.variance_scale.is_finite()) || !(dn_scale > 0.0 && dn_scale.is_finite()) {
        return Err("combination count and cycle spins must be ≥ 1; variance scale and DN scale > 0".into());
    }
    if img.data.iter().any(|v| !v.is_finite()) { return Err("MURE denoise needs an image without NaN/no-data pixels (crop the stack first)".into()); }
    // flatfield compensation (doc §1.4): multiply by the smoothed flat, denoise, divide. Smoothing σ = 16 px (design).
    let fl = match flat {
        Some(f) => {
            if (f.width, f.height, f.channels) != (w, h, 1) { return Err("flatfield must be mono and the same size as the image".into()); }
            let sm = mask::gaussian_blur(&f.data, w, h, 16.0);
            let mean = sm.iter().filter(|v| v.is_finite()).map(|&v| v as f64).sum::<f64>() / (w * h) as f64;
            if !(mean > 0.0) { return Err("flatfield must be positive (bias- or dark-subtracted)".into()); }
            let sm: Vec<f32> = sm.iter().map(|&v| if v.is_finite() && v > 0.0 { (v as f64 / mean) as f32 } else { 1.0 }).collect();
            Some(sm)
        }
        None => None,
    };
    let eta = p.combination as f64;
    let nu = p.variance_scale as f64;
    let (alpha, sig) = (d.gain as f64, d.sigma as f64);
    let delta = d.offset as f64 + img.pedestal as f64 * dn_scale as f64;
    let k = alpha * eta / nu; // DN → counts
    let g2 = alpha * alpha * eta * sig * sig / nu;
    let levels = levels_for(w, h);
    // C(κ, ι, η) = (1 + (η − 1)·S(κ, ι))/η (doc §1.2)
    let cs: Vec<f32> = if p.combination > 1 && p.interp != Algo::Nearest {
        variance_scaling(p.interp, levels).iter().map(|&s| ((1.0 + (eta - 1.0) * s as f64) / eta) as f32).collect()
    } else { vec![1.0; levels + 1] };
    let z: Vec<f32> = img.data.iter().enumerate()
        .map(|(i, &v)| ((v as f64 * dn_scale as f64 - delta) * fl.as_ref().map_or(1.0, |f| f[i] as f64) * k) as f32).collect();
    let per = 1usize << levels;
    let mut acc = vec![0.0f64; w * h];
    for i in 0..p.cycle_spins {
        progress.check()?;
        progress.set(i as f32 / p.cycle_spins as f32, &format!("MURE cycle spin {}/{}", i + 1, p.cycle_spins));
        let (ox, oy) = spin(i, per);
        let (pw, ph) = ((w + ox).div_ceil(per) * per, (h + oy).div_ceil(per) * per);
        let pad: Vec<f32> = (0..pw * ph).into_par_iter()
            .map(|j| z[crate::denoise::mirror((j / pw) as isize - oy as isize, h) * w + crate::denoise::mirror((j % pw) as isize - ox as isize, w)]).collect();
        let (out, _) = denoise_counts(&pad, pw, ph, g2, &cs, levels, p.gradient_classifier, progress)?;
        acc.par_chunks_mut(w).enumerate().for_each(|(y, r)| for (x, a) in r.iter_mut().enumerate() { *a += out[(y + oy) * pw + x + ox] as f64; });
    }
    let n = p.cycle_spins as f64;
    let mut o = img.clone();
    o.data.par_iter_mut().zip(&acc).enumerate().for_each(|(i, (v, &a))| {
        *v = ((a / n / k / fl.as_ref().map_or(1.0, |f| f[i] as f64) + delta) / dn_scale as f64) as f32;
    });
    let diff: Vec<f64> = img.data.iter().zip(&o.data).map(|(a, b)| (a - b) as f64 * dn_scale as f64).collect();
    let mean = diff.iter().sum::<f64>() / diff.len() as f64;
    let mn = (diff.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / diff.len() as f64).sqrt() as f32;
    progress.set(1.0, "MURE done");
    Ok((o, mn))
}

/// MureDenoiseDetectorSettings (doc §1.1). Flats and darks (or biases) are raw, normalised frames; `dn_scale` as in
/// `denoise`. Central 50 % area (sides × √½), local 8×8 windows (design). Gain = median local mean of (F₁+F₂) over
/// [median local var of (F₁−F₂) − 2·median local var of (D₁−D₂)] (photon transfer, Janesick 2007: var(F₁−F₂) =
/// 2S/α + 2σ_f² + 2σ_d², with σ_f ≈ σ_d; design), F = flat − dark. Gaussian noise = median local SD of (D₁−D₂)/√2.
/// "Normalised": a median of 64-sample SDs is ≈ 0.9947 σ (χ²₆₃ median), divided out. Offset 0 when `calibrated`,
/// else the darks' median. Second value: flat exposure, median of the mean bias-subtracted flat over `dn_scale`.
pub fn detector_settings(flat1: &Image, flat2: &Image, dark1: &Image, dark2: &Image, dn_scale: f32, calibrated: bool) -> Result<(Detector, f32), String> {
    let (w, h) = (flat1.width, flat1.height);
    for f in [flat1, flat2, dark1, dark2] {
        if (f.width, f.height, f.channels) != (w, h, 1) { return Err("detector settings need four mono frames of the same size".into()); }
        if f.data.iter().any(|v| !v.is_finite()) { return Err("calibration frames contain NaN".into()); }
    }
    if !(dn_scale > 0.0) { return Err("DN scale must be > 0".into()); }
    let (cw, chh) = ((w as f64 * 0.5f64.sqrt()) as usize / 8 * 8, (h as f64 * 0.5f64.sqrt()) as usize / 8 * 8);
    if cw < 16 || chh < 16 { return Err("calibration frames are too small (need ≥ 32×32)".into()); }
    let (x0, y0) = ((w - cw) / 2, (h - chh) / 2);
    let crop = |f: &Image| -> Vec<f64> { (0..cw * chh).map(|i| f.data[(y0 + i / cw) * w + x0 + i % cw] as f64 * dn_scale as f64).collect() };
    let (f1, f2, d1, d2) = (crop(flat1), crop(flat2), crop(dark1), crop(dark2));
    let med = |v: &[f64]| median(&v.iter().map(|&x| x as f32).collect::<Vec<_>>()) as f64;
    let agree = |a: f64, b: f64| (a - b).abs() <= 0.1 * a.abs().max(b.abs());
    let (md1, md2) = (med(&d1), med(&d2));
    if !agree(med(&f1), med(&f2)) { return Err("flat medians differ by more than 10 % (doc)".into()); }
    if !agree(md1, md2) && (md1 - md2).abs() > 1.0 { return Err("bias/dark medians differ by more than 10 % (doc)".into()); }
    let fa: Vec<f64> = f1.iter().zip(&d1).map(|(a, b)| a - b).collect();
    let fb: Vec<f64> = f2.iter().zip(&d2).map(|(a, b)| a - b).collect();
    let sum: Vec<f64> = fa.iter().zip(&fb).map(|(a, b)| a + b).collect();
    let dif: Vec<f64> = fa.iter().zip(&fb).map(|(a, b)| a - b).collect();
    let ddf: Vec<f64> = d1.iter().zip(&d2).map(|(a, b)| a - b).collect();
    let local = |v: &[f64], sd: bool| -> f64 {
        let m: Vec<f32> = (0..(cw / 8) * (chh / 8)).map(|b| {
            let (bx, by) = ((b % (cw / 8)) * 8, (b / (cw / 8)) * 8);
            let px = (0..64).map(|k| v[(by + k / 8) * cw + bx + k % 8]);
            let mean = px.clone().sum::<f64>() / 64.0;
            (if sd { (px.map(|x| (x - mean).powi(2)).sum::<f64>() / 63.0).sqrt() } else { mean }) as f32
        }).collect();
        median(&m) as f64
    };
    const SD_NORM: f64 = 0.99472; // median of χ_63/√63
    let s_sum = local(&sum, false);
    let var_d = (local(&dif, true) / SD_NORM).powi(2);
    let var_b = (local(&ddf, true) / SD_NORM).powi(2);
    let denom = var_d - 2.0 * var_b;
    if !(s_sum > 0.0) || !(denom > 0.0) { return Err("flats show no shot noise above the read noise; check the frames (flat must be exposed, darks match)".into()); }
    let gain = s_sum / denom;
    let sigma = (var_b / 2.0).sqrt();
    let offset = if calibrated { 0.0 } else { 0.5 * (md1 + md2) };
    let mean_flat: Vec<f64> = fa.iter().zip(&fb).map(|(a, b)| 0.5 * (a + b)).collect();
    Ok((Detector { gain: gain as f32, sigma: sigma as f32, offset: offset as f32 }, (med(&mean_flat) / dn_scale as f64) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::Rng;

    /// Smooth "galaxy" (exponential disk + core) on a sky, in DN.
    fn galaxy(w: usize, h: usize, sky: f64, peak: f64) -> Vec<f64> {
        (0..w * h).map(|i| {
            let (x, y) = ((i % w) as f64 - w as f64 * 0.45, (i / w) as f64 - h as f64 * 0.55);
            let r = (x * x + 2.0 * y * y).sqrt();
            sky + peak * (-r / 18.0).exp() + 0.3 * peak * (-(x - 60.0).powi(2) / 50.0 - (y + 40.0).powi(2) / 50.0).exp()
        }).collect()
    }

    /// y = P(αx)/α + N(0, σ²), in DN (doc §1.1 with η = ν = 1, δ = 0).
    fn noisy(x: &[f64], alpha: f64, sigma: f64, seed: u64) -> Vec<f64> {
        let mut r = Rng::new(seed);
        x.iter().map(|&v| r.poisson(alpha * v) / alpha + sigma * r.normal()).collect()
    }

    fn img(v: &[f64], w: usize, h: usize, scale: f64) -> Image {
        Image { data: v.iter().map(|&x| (x / scale) as f32).collect(), ..Image::new(w, h, 1) }
    }

    fn mse(a: &[f64], b: &[f64]) -> f64 { a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / a.len() as f64 }

    #[test]
    fn mure_hypothesis_known_truth() {
        // M101's EGAIN, σ = 3 DN, low counts (sky 20 DN) so the Poisson part dominates the faint areas
        let (w, h, a, s) = (256, 256, 1.76, 3.0);
        let x = galaxy(w, h, 20.0, 400.0);
        // single spin, power-of-two size: PURE is unbiased for that one estimate, but one draw scatters by ±30 % (the
        // ‖δ‖² ≈ Σ(d² − s − v) term carries the noise's own variance), so compare means over 40 independent draws.
        let lv = levels_for(w, h);
        let (mut m_in, mut m_out, mut risk_dn) = (0.0, 0.0, 0.0);
        const R: u64 = 40;
        for seed in 0..R {
            let y = noisy(&x, a, s, 7 + seed);
            let z: Vec<f32> = y.iter().map(|v| (v * a) as f32).collect();
            let (out, risk) = denoise_counts(&z, w, h, a * a * s * s, &vec![1.0; lv + 1], lv, false, Progress::none()).unwrap();
            m_in += mse(&y, &x) / R as f64;
            m_out += mse(&out.iter().map(|&v| v as f64 / a).collect::<Vec<_>>(), &x) / R as f64;
            risk_dn += risk / (w * h) as f64 / (a * a) / R as f64;
        }
        eprintln!("MSE in {m_in:.3}, out {m_out:.3}, PURE {risk_dn:.3} DN² (means of {R})");
        assert!(m_out < 0.5 * m_in, "MSE {m_out} vs input {m_in}");
        assert!((risk_dn - m_out).abs() < 0.1 * m_out, "risk {risk_dn} vs true {m_out}");
        let y = noisy(&x, a, s, 7);
        // full API (8 spins) does at least as well
        let p = MureParams { detector: Detector { gain: a as f32, sigma: s as f32, offset: 0.0 }, ..Default::default() };
        let (o, mn) = denoise(&img(&y, w, h, 65535.0), None, 65535.0, &p).unwrap();
        let m8 = mse(&o.data.iter().map(|&v| v as f64 * 65535.0).collect::<Vec<_>>(), &x);
        eprintln!("8 spins MSE {m8:.3}, method noise {mn:.2} DN");
        assert!(m8 < m_out && m8 < 0.5 * mse(&y, &x) && mn > 0.0);
    }

    #[test]
    fn mure_risk_unbiased_over_realisations() {
        // PURE is unbiased for fixed LET weights (with data-fitted weights it is optimistic by ~2K·var per subband,
        // which matters only at coarse scales with few coefficients). Weights from one draw, then risk vs true error
        // over 200 fresh draws, gradient classifier on, Poisson + Gaussian at low counts (sky 5 e⁻, σ = 2 e⁻).
        const DRAWS: u64 = 200;
        let (w, h, sg) = (256, 256, 2.0);
        let x = galaxy(w, h, 5.0, 60.0);
        let xf: Vec<f32> = x.iter().map(|&v| v as f32).collect();
        let (xs1, xh1, xv1, xd1) = haar(&xf, w, h);
        let (_, xh2, _, _) = haar(&xs1, w / 2, h / 2);
        let truth = [xh1, xv1, xd1, xh2];
        // bands: level 1 HL/LH/HH and level 2 HL
        let bands = |seed: u64| {
            let z: Vec<f32> = noisy(&x, 1.0, sg, seed).iter().map(|&v| v as f32).collect();
            let (s1, hl, lh, hh) = haar(&z, w, h);
            let (s2, hl2, _, _) = haar(&s1, w / 2, h / 2);
            [(hl, s1.clone(), 0, w / 2, 4.0 * sg * sg), (lh, s1.clone(), 1, w / 2, 4.0 * sg * sg), (hh, s1, 2, w / 2, 4.0 * sg * sg), (hl2, s2, 0, w / 4, 16.0 * sg * sg)]
        };
        let fixed: Vec<[f64; K]> = bands(999).iter().map(|(d, s, b, n, v)| {
            let dt = predictor(s, *n, *n, *b);
            let (m, c, _) = let_terms(d, s, &dt, &classifier_input(&dt, *n, *n, *b), 1.0, *v, true);
            solve(&m, &c, 6)
        }).collect();
        let (mut est, mut tru, mut sq) = ([0.0f64; 4], [0.0f64; 4], [0.0f64; 4]);
        for seed in 0..DRAWS {
            for (bi, (d, s, b, n, v)) in bands(200 + seed).into_iter().enumerate() {
                let (a, dt) = (fixed[bi], predictor(&s, n, n, b));
                let p = classifier_input(&dt, n, n, b);
                // θ-dependent part only: E{Σ(d² − s − v)} = ‖δ‖² exactly (paper Thm 1 (I)) and carries most of the draw-to-draw scatter
                let (m, c, _) = let_terms(&d, &s, &dt, &p, 1.0, v, true);
                let e1 = (0..6).map(|i| (0..6).map(|j| a[i] * m[i][j] * a[j]).sum::<f64>() - 2.0 * a[i] * c[i]).sum::<f64>();
                let t1 = (0..d.len()).map(|i| {
                    let (bv, _, _) = basis(d[i] as f64, s[i] as f64, dt[i] as f64, p[i] as f64, v, true);
                    let (th, de) = ((0..6).map(|k| a[k] * bv[k]).sum::<f64>(), truth[bi][i] as f64);
                    th * th - 2.0 * th * de
                }).sum::<f64>();
                est[bi] += e1; tru[bi] += t1; sq[bi] += (e1 - t1).powi(2);
            }
        }
        for bi in 0..4 {
            // per-draw differences are zero-mean if PURE is unbiased: |mean| within 3 standard errors
            let (md, sd) = ((est[bi] - tru[bi]) / DRAWS as f64, (sq[bi] / DRAWS as f64 - ((est[bi] - tru[bi]) / DRAWS as f64).powi(2)).sqrt());
            let se = sd / (DRAWS as f64).sqrt();
            eprintln!("band {bi}: PURE − true = {md:.1} ± {se:.1} (θ-part true {:.1})", tru[bi] / DRAWS as f64);
            assert!(md.abs() < 3.0 * se, "band {bi}");
        }
    }

    #[test]
    fn mure_variance_scale_monotone() {
        let (w, h) = (256, 256);
        let x = galaxy(w, h, 30.0, 300.0);
        let y = img(&noisy(&x, 1.76, 3.0, 3), w, h, 65535.0);
        let mn: Vec<f32> = [0.5f32, 1.0, 2.0].iter().map(|&v| {
            let p = MureParams { detector: Detector { gain: 1.76, sigma: 3.0, offset: 0.0 }, variance_scale: v, cycle_spins: 2, ..Default::default() };
            denoise(&y, None, 65535.0, &p).unwrap().1
        }).collect();
        assert!(mn[0] < mn[1] && mn[1] < mn[2], "{mn:?}");
        // combination with a correlating kernel scales variance down → less is removed than for Nearest
        let base = MureParams { detector: Detector { gain: 1.76, sigma: 3.0, offset: 0.0 }, combination: 8, cycle_spins: 2, ..Default::default() };
        let nn = denoise(&y, None, 65535.0, &base).unwrap().1;
        let l3 = denoise(&y, None, 65535.0, &MureParams { interp: Algo::Lanczos3, ..base }).unwrap().1;
        assert!(l3 < nn, "{l3} vs {nn}");
    }

    #[test]
    fn mure_rejects_small_and_rgb() {
        let p = MureParams::default();
        assert!(denoise(&Image::new(256, 256, 3), None, 65535.0, &p).unwrap_err().contains("mono only"));
        assert!(denoise(&Image::new(255, 300, 1), None, 65535.0, &p).is_err());
        assert!(denoise(&Image::new(1, 1, 1), None, 65535.0, &p).is_err());
        assert!(denoise(&Image::new(0, 0, 1), None, 65535.0, &p).is_err());
        let mut n = Image::new(256, 256, 1);
        n.data[5] = f32::NAN;
        assert!(denoise(&n, None, 65535.0, &p).is_err());
        let z = Image::new(256, 256, 1);
        for bad in [MureParams { cycle_spins: 0, ..p }, MureParams { combination: 0, ..p }, MureParams { variance_scale: -1.0, ..p },
                    MureParams { detector: Detector { gain: 0.0, sigma: 1.0, offset: 0.0 }, ..p },
                    MureParams { detector: Detector { gain: 1.0, sigma: f32::NAN, offset: 0.0 }, ..p }] {
            assert!(denoise(&z, None, 65535.0, &bad).is_err(), "{bad:?}");
        }
        assert!(denoise(&z, Some(&Image::new(128, 128, 1)), 65535.0, &p).is_err());
        // all-zero image is a valid (degenerate) input
        let (o, _) = denoise(&z, None, 65535.0, &MureParams { cycle_spins: 1, ..p }).unwrap();
        assert!(o.data.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn mure_cycle_spin_reduces_blocking() {
        // Blocking = Haar grid artefacts: energy of the difference across even/odd pixel boundaries vs within.
        let (w, h) = (256, 256);
        let x = galaxy(w, h, 20.0, 200.0);
        let y = img(&noisy(&x, 1.0, 2.0, 11), w, h, 65535.0);
        let blk = |o: &Image| {
            let v: Vec<f64> = o.data.iter().map(|&q| q as f64 * 65535.0).collect();
            let (mut even, mut odd) = (0.0, 0.0);
            for yy in 0..h { for xx in 0..w - 1 {
                let d = (v[yy * w + xx + 1] - v[yy * w + xx]).powi(2);
                if xx % 2 == 1 { even += d } else { odd += d }
            } }
            even / odd
        };
        let p = MureParams { detector: Detector { gain: 1.0, sigma: 2.0, offset: 0.0 }, cycle_spins: 1, ..Default::default() };
        let b1 = blk(&denoise(&y, None, 65535.0, &p).unwrap().0);
        let b8 = blk(&denoise(&y, None, 65535.0, &MureParams { cycle_spins: 8, ..p }).unwrap().0);
        eprintln!("block-boundary/inner gradient energy: 1 spin {b1:.3}, 8 spins {b8:.3}");
        assert!((b8 - 1.0).abs() < (b1 - 1.0).abs());
    }

    #[test]
    fn mure_flatfield_and_offset_roundtrip() {
        // offset δ and a vignetting flat: an image denoised with compensation keeps its mean level per region
        let (w, h) = (256, 256);
        let flat: Vec<f64> = (0..w * h).map(|i| { let (x, y) = ((i % w) as f64 - 128.0, (i / w) as f64 - 128.0); 1.0 - 0.4 * (x * x + y * y) / (128.0 * 128.0 * 2.0) }).collect();
        let x: Vec<f64> = galaxy(w, h, 50.0, 300.0).iter().zip(&flat).map(|(v, f)| v / f).collect();
        let y: Vec<f64> = noisy(&x.iter().zip(&flat).map(|(v, f)| v * f).collect::<Vec<_>>(), 1.5, 3.0, 5).iter().zip(&flat).map(|(v, f)| v / f + 100.0).collect();
        let p = MureParams { detector: Detector { gain: 1.5, sigma: 3.0, offset: 100.0 }, cycle_spins: 2, ..Default::default() };
        let (o, _) = denoise(&img(&y, w, h, 65535.0), Some(&img(&flat, w, h, 1.0)), 65535.0, &p).unwrap();
        let ov: Vec<f64> = o.data.iter().map(|&v| v as f64 * 65535.0 - 100.0).collect();
        let yv: Vec<f64> = y.iter().map(|v| v - 100.0).collect();
        let m = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        assert!((m(&ov) - m(&x)).abs() < 0.01 * m(&x));
        assert!(mse(&ov, &x) < 0.5 * mse(&yv, &x));
    }

    #[test]
    fn detector_settings_recovers_gain_and_noise() {
        let (w, h, a, s, bias) = (512, 512, 1.76f64, 3.0f64, 500.0f64);
        let mut r = Rng::new(42);
        // vignetted flat at ~20000 DN, darks = bias + read noise
        let lvl: Vec<f64> = (0..w * h).map(|i| { let (x, y) = ((i % w) as f64 - 256.0, (i / w) as f64 - 256.0); 20000.0 * (1.0 - 0.3 * (x * x + y * y) / 131072.0) }).collect();
        let mut fr = |sig: bool| -> Image {
            let v: Vec<f64> = lvl.iter().map(|&l| bias + if sig { r.poisson(a * l) / a } else { 0.0 } + s * r.normal()).collect();
            img(&v, w, h, 65535.0)
        };
        let (f1, f2, d1, d2) = (fr(true), fr(true), fr(false), fr(false));
        let (d, frac) = detector_settings(&f1, &f2, &d1, &d2, 65535.0, false).unwrap();
        eprintln!("{d:?} exposure {frac}");
        assert!((d.gain as f64 - a).abs() < 0.05 * a, "{d:?}");
        assert!((d.sigma as f64 - s).abs() < 0.05 * s, "{d:?}");
        assert!((d.offset as f64 - bias).abs() < 1.0 && (frac - 0.28).abs() < 0.05);
        assert_eq!(detector_settings(&f1, &f2, &d1, &d2, 65535.0, true).unwrap().0.offset, 0.0);
        assert!(detector_settings(&f1, &d1, &d1, &d2, 65535.0, true).is_err()); // medians differ
        assert!(detector_settings(&f1, &f2, &d1, &Image::new(8, 8, 1), 65535.0, true).is_err());
        assert!(detector_settings(&Image::new(1, 1, 1), &Image::new(1, 1, 1), &Image::new(1, 1, 1), &Image::new(1, 1, 1), 65535.0, true).is_err());
    }

    #[test]
    fn variance_scaling_sane() {
        assert_eq!(variance_scaling(Algo::Nearest, 4), vec![1.0; 5]);
        // Bilinear closed form: per axis, a block of n = 2^κ resampled pixels sums n − 1 inputs with weight 1 and two
        // with (1−t), t, so its variance is (n − 1 + 2/3)/n on average; the 2-D value is its square
        let bl = variance_scaling(Algo::Bilinear, 6);
        for k in 0..=4 { let n = 2f64.powi(k as i32); let e = ((n - 1.0 + 2.0 / 3.0) / n).powi(2);
            eprintln!("bilinear κ {k}: {} vs closed form {e:.4}", bl[k]); assert!((bl[k] as f64 - e).abs() < 0.015, "κ {k}: {} vs {e}", bl[k]); }
        for a in [Algo::Bilinear, Algo::BicubicSpline, Algo::Lanczos3, Algo::Lanczos4, Algo::Lanczos5] {
            let s = variance_scaling(a, 7);
            eprintln!("{a:?}: {s:?}");
            assert!(s.windows(2).all(|p| p[1] >= p[0] - 0.02), "{a:?} {s:?}");
            assert!(s[0] < 0.9 && s[0] > 0.4 && s[7] > 0.97 && s[7] <= 1.0, "{a:?} {s:?}");
        }
        // harness check: bilinear per-pixel variance at uniform offsets averages E[(1−t)²+t²]² = 4/9
        let mut r = Rng::new(1);
        let n: Vec<f32> = (0..64 * 64).map(|_| r.normal() as f32).collect();
        let o = interp::InterpOpts { clamp: None, ..Default::default() };
        let pl = interp::Plane::new(&n, 64, 64, Algo::Bilinear, &o, (2, 2));
        let (mut acc, mut cnt) = (0.0f64, 0usize);
        for _ in 0..40_000 {
            let (x, y) = (8.0 + (r.uniform() * 48.0).floor(), 8.0 + (r.uniform() * 48.0).floor());
            let v = pl.sample(x + r.uniform(), y + r.uniform()).unwrap() as f64;
            acc += v * v; cnt += 1;
        }
        let var = acc / cnt as f64;
        assert!((var - 4.0 / 9.0).abs() < 0.02, "{var}"); // 40k draws of a pixel-variance ~0.44 ± 0.003
    }

    #[test]
    fn regintrp_keyword_roundtrip() {
        use crate::stack::Interp;
        let all = [Interp::Bilinear, Interp::Bicubic, Interp::Lanczos3, Interp::Nearest, Interp::BicubicBSpline, Interp::Lanczos4,
                   Interp::Lanczos5, Interp::MitchellNetravali, Interp::CatmullRomFilter, Interp::CubicBSplineFilter, Interp::CardinalQuintic, Interp::Auto];
        for i in all {
            let kw: String = format!("{i:?}").to_uppercase().chars().take(8).collect(); // batch.rs REGINTRP expression
            let a = interp_from_keyword(&kw).unwrap_or_else(|| panic!("{kw}"));
            assert_eq!(a, if i == Interp::Auto { Algo::Lanczos3 } else { i.algo() }, "{kw}");
        }
        assert_eq!(interp_from_keyword("'LANCZOS3'"), Some(Algo::Lanczos3));
        assert_eq!(interp_from_keyword("cubic"), None);
        let mut m = Image::new(4, 4, 1);
        m.keywords = vec![("EGAIN".into(), "1.75987".into()), ("NCOMBINE".into(), "12".into()), ("REGINTRP".into(), "LANCZOS4".into())];
        let p = MureParams::default().with_keywords(&m, 16);
        assert_eq!((p.detector.gain, p.combination, p.interp), (1.75987 / 16.0, 12, Algo::Lanczos4));
    }

    #[test]
    fn adc_step_detects_scaling() {
        let mut i = Image::new(64, 64, 1);
        i.data.iter_mut().enumerate().for_each(|(k, v)| *v = ((k * 37 % 4000) * 16) as f32 / 65535.0);
        assert_eq!(adc_step(&i, 65535.0), 16);
        i.data[7] = 3.0 / 65535.0;
        assert_eq!(adc_step(&i, 65535.0), 1);
        assert_eq!(adc_step(&Image::new(0, 0, 1), 65535.0), 1);
    }

    #[test]
    fn mure_cancel() {
        let pr = Progress::new();
        pr.cancel();
        let p = MureParams { detector: Detector { gain: 1.0, sigma: 1.0, offset: 0.0 }, ..Default::default() };
        assert!(denoise_with(&Image::new(256, 256, 1), None, 65535.0, &p, &pr).is_err());
    }
}
