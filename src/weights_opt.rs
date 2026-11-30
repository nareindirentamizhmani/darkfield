//! Weights optimiser: gradient descent on per-frame integration weights, judged on the integrated image.
//! Follows the WeightsOptimizer script doc §2.2 (finite-difference gradient, clip to w_min, normalise so the
//! best frame is 1, halve the learning rate on no improvement, stop on |ΔC|/C < threshold). Defaults are
//! DarkField design choices (the doc shows them only in screenshots). See SPEC.md "Weights optimiser".
use crate::integrate::{integrate, Params};
use crate::progress::Progress;
use crate::Image;

/// What the optimiser maximises. `Fwhm` is minimised (sharper is better).
#[derive(Clone, Copy)]
pub enum Objective {
    /// ImageWeighting doc §2.8 SNR = s²/σ²: s = mean of the low/high SDs about the median, each from three passes
    /// (all pixels, then twice rejecting > 4·SD from the median); σ = `grade::pixel_noise` (design choice: the doc
    /// uses MRS noise).
    Snr,
    /// Median star FWHM from `grade::grade` (lower is better).
    Fwhm,
    /// Any score, higher is better.
    Custom(fn(&Image) -> f32),
}

#[derive(Clone, Debug)]
pub struct OptParams {
    /// Finite-difference step on each weight (doc range 0.001–0.1).
    pub step: f32,
    pub learning_rate: f32,
    pub max_halvings: usize,
    /// Stop when the relative objective change is below this.
    pub threshold: f32,
    /// Lower bound for every weight (PJSR ImageIntegration `minWeight` 0.005).
    pub min_weight: f32,
    /// (x, y, w, h) subregion integrated per evaluation; None = whole frame.
    pub roi: Option<(usize, usize, usize, usize)>,
    pub max_iter: usize,
}

impl Default for OptParams {
    fn default() -> Self { Self { step: 0.01, learning_rate: 0.5, max_halvings: 8, threshold: 1e-4, min_weight: 0.005, roi: None, max_iter: 50 } }
}

pub struct OptResult {
    /// Best weights found, normalised so the largest is 1.
    pub weights: Vec<f32>,
    /// (weights, objective) per accepted step, starting with the normalised start.
    pub history: Vec<(Vec<f32>, f32)>,
}

fn crop(f: &Image, (x0, y0, w, h): (usize, usize, usize, usize)) -> Image {
    let mut o = Image::new(w, h, f.channels);
    for c in 0..f.channels {
        for y in 0..h { for x in 0..w { o.data[c * w * h + y * w + x] = f.data[c * f.width * f.height + (y0 + y) * f.width + x0 + x]; } }
    }
    o.cfa = f.cfa.clone();
    o
}

/// Robust SD on one side of the median (ImageWeighting doc §2.8 three-pass rule), RMS of deviations.
fn side_sd(v: &[f32], m: f32, low: bool) -> f32 {
    let side: Vec<f32> = v.iter().copied().filter(|x| x.is_finite() && if low { *x <= m } else { *x >= m }).collect();
    let rms = |lim: f32| {
        let (s, n) = side.iter().filter(|x| (*x - m).abs() <= lim).fold((0f64, 0usize), |a, x| (a.0 + ((x - m) as f64).powi(2), a.1 + 1));
        if n == 0 { 0.0 } else { (s / n as f64).sqrt() as f32 }
    };
    let mut s = rms(f32::INFINITY);
    for _ in 0..2 { s = rms(4.0 * s); }
    s
}

/// ImageWeighting SNR of an image (luminance), s²/σ².
pub fn snr(img: &Image) -> f32 {
    let lum = img.luminance();
    let m = crate::median(&lum);
    let s = 0.5 * (side_sd(&lum, m, true) + side_sd(&lum, m, false));
    let n = crate::grade::pixel_noise(&lum, img.width, if img.cfa.is_some() { 2 } else { 1 });
    if n > 0.0 && s.is_finite() { s * s / (n * n) } else { 0.0 }
}

fn normalise(w: &mut [f32], min: f32) {
    w.iter_mut().for_each(|x| *x = x.max(min));
    let mx = w.iter().copied().fold(0.0, f32::max);
    if mx > 0.0 { w.iter_mut().for_each(|x| *x = (*x / mx).max(min)); }
}

/// Gradient ascent on the objective over frame weights. `ip` is used as given (rejection etc. per evaluation).
pub fn optimize(frames: &[Image], start: &[f32], ip: &Params, obj: Objective, p: &OptParams, progress: &Progress) -> Result<OptResult, String> {
    if frames.is_empty() { return Err("no frames".into()); }
    if start.len() != frames.len() { return Err("one start weight per frame".into()); }
    if !(p.step > 0.0 && p.learning_rate > 0.0 && p.min_weight > 0.0 && p.min_weight <= 1.0) { return Err("invalid optimiser parameters".into()); }
    let sub: Vec<Image> = match p.roi {
        Some(r @ (x, y, w, h)) => {
            if w == 0 || h == 0 || frames.iter().any(|f| x + w > f.width || y + h > f.height) { return Err("ROI outside the frames".into()); }
            frames.iter().map(|f| crop(f, r)).collect()
        }
        None => frames.to_vec(),
    };
    let score = |w: &[f32]| -> Result<f32, String> {
        progress.check()?;
        let img = integrate(&sub, Some(w), ip)?.image;
        let v = match obj {
            Objective::Snr => snr(&img),
            Objective::Fwhm => -crate::grade::grade(&img, 200).fwhm,
            Objective::Custom(f) => f(&img),
        };
        Ok(if v.is_finite() { v } else { f32::MIN })
    };
    let mut w = start.to_vec();
    normalise(&mut w, p.min_weight);
    let mut c = score(&w)?;
    let mut history = vec![(w.clone(), c)];
    let mut lr = p.learning_rate;
    let mut halvings = 0;
    for it in 0..p.max_iter {
        progress.set(it as f32 / p.max_iter as f32, "optimising weights");
        // finite-difference gradient (forward), relative to |C| so the step size is objective-independent
        let scale = c.abs().max(1e-12);
        let mut g = vec![0f32; w.len()];
        for k in 0..w.len() {
            let mut t = w.clone();
            t[k] += p.step;
            g[k] = (score(&t)? - c) / (p.step * scale);
        }
        let gmax = g.iter().fold(0f32, |a, x| a.max(x.abs()));
        if gmax == 0.0 { break; }
        // halve the learning rate until a step improves the objective, at most `max_halvings` times in a row
        loop {
            let mut t: Vec<f32> = w.iter().zip(&g).map(|(a, d)| a + lr * d / gmax).collect();
            normalise(&mut t, p.min_weight);
            let ct = score(&t)?;
            if ct > c {
                let rel = ((ct - c) / scale).abs();
                w = t; c = ct; halvings = 0;
                history.push((w.clone(), c));
                if rel < p.threshold { return Ok(OptResult { weights: w, history }); }
                break;
            }
            halvings += 1;
            lr *= 0.5;
            if halvings > p.max_halvings { return Ok(OptResult { weights: w, history }); }
        }
    }
    Ok(OptResult { weights: w, history })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrate::{Normalize, OutOfRange, Reject};

    #[test]
    fn weights_opt_downweights_noisy_frame() {
        // 8 frames of one scene (smooth signal so s ≫ σ), frame 3 with 3× noise
        let (w, h) = (128, 128);
        let mut s = 12345u32;
        let mut g = || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); let u = (s >> 8) as f32 / (1 << 24) as f32; s = s.wrapping_mul(1664525).wrapping_add(1013904223); let v = (s >> 8) as f32 / (1 << 24) as f32; (-2.0 * u.max(1e-12).ln()).sqrt() * (std::f32::consts::TAU * v).cos() };
        let frames: Vec<Image> = (0..8).map(|k| {
            let mut im = Image::new(w, h, 1);
            let sd = if k == 3 { 0.03 } else { 0.01 };
            for (i, v) in im.data.iter_mut().enumerate() { let (x, y) = ((i % w) as f32, (i / w) as f32); *v = 0.2 + 0.1 * (x / 8.0).sin() * (y / 9.0).cos() + sd * g(); }
            im
        }).collect();
        let ip = crate::integrate::Params { normalize: Normalize::None, reject: Reject::None, range_low: None, out_of_range: OutOfRange::Truncate, ..Default::default() };
        let eq = vec![1.0; 8];
        let r = optimize(&frames, &eq, &ip, Objective::Snr, &OptParams { step: 0.05, ..Default::default() }, Progress::none()).unwrap();
        assert!(r.weights[3] < 0.2 * r.weights.iter().copied().fold(0.0, f32::max), "{:?}", r.weights);
        let s_eq = snr(&integrate(&frames, Some(&eq), &ip).unwrap().image);
        let s_opt = snr(&integrate(&frames, Some(&r.weights), &ip).unwrap().image);
        assert!(s_opt >= s_eq, "{s_opt} < {s_eq}");
        // guards
        assert!(optimize(&[], &[], &ip, Objective::Snr, &OptParams::default(), Progress::none()).is_err());
        assert!(optimize(&frames, &eq, &ip, Objective::Snr, &OptParams { roi: Some((120, 120, 20, 20)), ..Default::default() }, Progress::none()).is_err());
        let pr = Progress::new();
        pr.cancel();
        assert!(optimize(&frames, &eq, &ip, Objective::Snr, &OptParams::default(), &pr).is_err());
    }
}
