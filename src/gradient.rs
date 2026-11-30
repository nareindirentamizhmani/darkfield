//! Automatic background (gradient) extraction. DarkField design — see SPEC.md "Gradient removal".
//! Grid of box-median samples → robust rejection on residuals → least-squares 2-D polynomial
//! surface → subtract or divide.
use crate::{edit::Rect, median, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Correction { Subtract, Divide }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientParams {
    /// Polynomial degree (0–6). Default 2: users lower ABE's default 4 to 1–2 (observed in tutorials).
    pub degree: usize,
    /// Sample boxes across the longer side.
    pub grid: usize,
    /// Residual rejection thresholds in robust σ (bright objects only add light → stricter above).
    pub k_high: f32,
    pub k_low: f32,
    pub correction: Correction,
}

impl Default for GradientParams {
    fn default() -> Self { Self { degree: 2, grid: 24, k_high: 2.0, k_low: 4.0, correction: Correction::Subtract } }
}

/// One sample box: centre in normalised [-1,1] coords and per-channel box medians.
#[derive(Clone, Debug)]
struct Sample { u: f64, v: f64, val: Vec<f64> }

/// Fitted background model per channel (polynomial coefficients over normalised coords).
#[derive(Clone, Debug)]
pub struct Model { pub degree: usize, coeffs: Vec<Vec<f64>>, pub samples_used: usize, pub samples_total: usize }

fn terms(degree: usize) -> Vec<(i32, i32)> {
    (0..=degree as i32).flat_map(|t| (0..=t).map(move |j| (t - j, j))).collect()
}

impl Model {
    pub fn eval(&self, c: usize, u: f64, v: f64) -> f64 {
        terms(self.degree).iter().zip(&self.coeffs[c]).map(|(&(i, j), a)| a * u.powi(i) * v.powi(j)).sum()
    }
    /// Render the model as an image.
    pub fn render(&self, w: usize, h: usize) -> Image {
        let mut out = Image::new(w, h, self.coeffs.len());
        out.data.par_chunks_mut(w).enumerate().for_each(|(row, line)| {
            let (c, y) = (row / h, row % h);
            let v = norm(y, h);
            for (x, o) in line.iter_mut().enumerate() { *o = self.eval(c, norm(x, w), v) as f32; }
        });
        out
    }
}

fn norm(p: usize, n: usize) -> f64 { if n <= 1 { 0.0 } else { 2.0 * p as f64 / (n - 1) as f64 - 1.0 } }

/// Least squares via normal equations, solved with partial-pivot Gaussian elimination (f64).
fn lstsq(rows: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let m = rows[0].len();
    let mut a = vec![vec![0.0; m + 1]; m];
    for (r, &yy) in rows.iter().zip(y) {
        for i in 0..m {
            for j in 0..m { a[i][j] += r[i] * r[j]; }
            a[i][m] += r[i] * yy;
        }
    }
    for col in 0..m {
        let piv = (col..m).max_by(|&p, &q| a[p][col].abs().total_cmp(&a[q][col].abs()))?;
        if a[piv][col].abs() < 1e-12 { return None; }
        a.swap(col, piv);
        for r in 0..m {
            if r != col {
                let f = a[r][col] / a[col][col];
                for k in col..=m { a[r][k] -= f * a[col][k]; }
            }
        }
    }
    Some((0..m).map(|i| a[i][m] / a[i][i]).collect())
}

fn fit(samples: &[&Sample], degree: usize, channels: usize) -> Option<Vec<Vec<f64>>> {
    let t = terms(degree);
    let rows: Vec<Vec<f64>> = samples.iter().map(|s| t.iter().map(|&(i, j)| s.u.powi(i) * s.v.powi(j)).collect()).collect();
    (0..channels).map(|c| lstsq(&rows, &samples.iter().map(|s| s.val[c]).collect::<Vec<_>>())).collect()
}

/// Grid of box medians. Skips boxes overlapping `protect`, and boxes with < half valid pixels
/// (NaN, or exactly 0 — e.g. registration borders).
fn sample_grid(img: &Image, grid: usize, protect: &[Rect]) -> Vec<Sample> {
    let (w, h) = (img.width, img.height);
    let bs = (w.max(h) / grid.max(1)).max(3);
    let (nx, ny) = (w / bs, h / bs);
    let n = w * h;
    let boxes: Vec<(usize, usize)> = (0..ny).flat_map(|by| (0..nx).map(move |bx| (bx, by))).collect();
    boxes.into_par_iter().filter_map(|(bx, by)| {
        let r = Rect { x: bx * bs, y: by * bs, w: bs, h: bs };
        if protect.iter().any(|p| r.x < p.x + p.w && p.x < r.x + r.w && r.y < p.y + p.h && p.y < r.y + r.h) { return None; }
        let mut val = Vec::with_capacity(img.channels);
        for c in 0..img.channels {
            let px: Vec<f32> = (r.y..r.y + r.h).flat_map(|y| (r.x..r.x + r.w).map(move |x| y * w + x))
                .map(|i| img.data[c * n + i]).filter(|v| v.is_finite() && *v != 0.0).collect();
            if px.len() * 2 < bs * bs { return None; }
            val.push(median(&px) as f64);
        }
        Some(Sample { u: norm(r.x + bs / 2, w), v: norm(r.y + bs / 2, h), val })
    }).collect()
}

fn min_samples(d: usize) -> usize { (terms(d).len() * 3).max(6) }

/// Fit the background model. Rejection is on residuals from the current fit (not a global
/// median, which would discard the bright side of the gradient itself): start with a plane,
/// reject, then raise the degree one step per pass up to the target, repeating until the
/// accepted set is stable. One accepted set is shared by all channels (a nebula rejected in
/// one channel must not leak into another's fit).
pub fn fit_background(img: &Image, p: &GradientParams, protect: &[Rect]) -> R<Model> {
    if img.cfa.is_some() { return Err("debayer the mosaic before gradient removal".into()); }
    if p.degree > 6 { return Err("degree must be 0–6".into()); }
    let samples = sample_grid(img, p.grid, protect);
    let total = samples.len();
    if total < min_samples(0) { return Err(format!("too few background samples ({total}); use a finer grid or less protection")); }
    let ch = img.channels;
    let mut keep = vec![true; total];
    let mut degree = p.degree.min(1);
    let mut stable_at_target = false;
    for _ in 0..20 {
        let used: Vec<&Sample> = samples.iter().zip(&keep).filter(|(_, k)| **k).map(|(s, _)| s).collect();
        if used.len() < min_samples(0) { return Err("too many samples rejected; protect the object or lower the grid".into()); }
        let mut d = degree;
        while d > 0 && used.len() < min_samples(d) { d -= 1; } // cap by surviving samples
        let coeffs = fit(&used, d, ch).ok_or("background fit is singular")?;
        let m = Model { degree: d, coeffs, samples_used: used.len(), samples_total: total };
        if stable_at_target { return Ok(m); }
        // residual per sample = mean over channels of (value − model)
        let res: Vec<f64> = samples.iter().map(|s| (0..ch).map(|c| s.val[c] - m.eval(c, s.u, s.v)).sum::<f64>() / ch as f64).collect();
        let kept: Vec<f32> = res.iter().zip(&keep).filter(|(_, k)| **k).map(|(r, _)| *r as f32).collect();
        let (rm, rs) = crate::median_sigma(&kept);
        let (rm, rs) = (rm as f64, (rs as f64).max(1e-9));
        let new_keep: Vec<bool> = res.iter().map(|r| *r <= rm + p.k_high as f64 * rs && *r >= rm - p.k_low as f64 * rs).collect();
        let changed = new_keep != keep;
        keep = new_keep;
        if degree < p.degree { degree += 1; } else if !changed { stable_at_target = true; }
    }
    // Did not converge in 20 passes: fit with the last accepted set.
    let used: Vec<&Sample> = samples.iter().zip(&keep).filter(|(_, k)| **k).map(|(s, _)| s).collect();
    let mut d = degree;
    while d > 0 && used.len() < min_samples(d) { d -= 1; }
    let coeffs = fit(&used, d, ch).ok_or("background fit is singular")?;
    Ok(Model { degree: d, coeffs, samples_used: used.len(), samples_total: total })
}

/// Remove the gradient. Subtract: img − model + median(model). Divide: img / model × median(model).
/// Returns the corrected image, the rendered background model, and the model.
pub fn remove_gradient(img: &Image, p: &GradientParams, protect: &[Rect]) -> R<(Image, Image, Model)> {
    let model = fit_background(img, p, protect)?;
    let bg = model.render(img.width, img.height);
    let n = img.width * img.height;
    let mut out = img.clone();
    for c in 0..img.channels {
        let plane = &bg.data[c * n..(c + 1) * n];
        let mm = median(plane);
        if p.correction == Correction::Divide && !(mm > 1e-6) { return Err("background model is not positive; use subtraction".into()); }
        out.data[c * n..(c + 1) * n].par_iter_mut().zip(plane.par_iter()).for_each(|(v, &m)| {
            if !v.is_finite() { return; }
            *v = match p.correction {
                Correction::Subtract => *v - m + mm,
                Correction::Divide => if m > 1e-6 { *v / m * mm } else { f32::NAN },
            };
        });
    }
    Ok((out, bg, model))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: u32) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 }
    }

    fn field(w: usize, h: usize, c: usize, bg: impl Fn(usize, f32, f32) -> f32, stars: usize) -> Image {
        let mut img = Image::new(w, h, c);
        let mut r = lcg(5);
        for ch in 0..c { for y in 0..h { for x in 0..w {
            img.data[ch * w * h + y * w + x] = bg(ch, x as f32 / w as f32, y as f32 / h as f32) + 0.001 * r();
        }}}
        let mut s = lcg(9);
        for _ in 0..stars {
            let (sx, sy, a) = (s() * w as f32, s() * h as f32, 0.2 + 0.5 * s());
            for y in (sy as i32 - 5).max(0)..(sy as i32 + 6).min(h as i32) { for x in (sx as i32 - 5).max(0)..(sx as i32 + 6).min(w as i32) {
                let d2 = (x as f32 - sx).powi(2) + (y as f32 - sy).powi(2);
                for ch in 0..c { img.data[ch * w * h + y as usize * w + x as usize] += a * (-d2 / 3.0).exp(); }
            }}
        }
        img
    }

    /// Background flatness: max of |left − right| and |top − bottom| edge-strip medians.
    fn spread(img: &Image, c: usize) -> f32 {
        let (w, h, n) = (img.width, img.height, img.width * img.height);
        let strip = |f: &dyn Fn(usize, usize) -> bool| median(&(0..n).filter(|i| f(i % w, i / w)).map(|i| img.data[c * n + i]).collect::<Vec<_>>());
        let (l, r) = (strip(&|x, _| x < w / 8), strip(&|x, _| x >= w - w / 8));
        let (t, b) = (strip(&|_, y| y < h / 8), strip(&|_, y| y >= h - h / 8));
        (l - r).abs().max((t - b).abs())
    }

    #[test]
    fn strong_plane_with_stars_is_removed() {
        let img = field(300, 200, 1, |_, x, y| 0.05 + 0.2 * x + 0.05 * y, 120);
        let before = spread(&img, 0);
        let (out, _, m) = remove_gradient(&img, &GradientParams { degree: 1, ..Default::default() }, &[]).unwrap();
        let after = spread(&out, 0);
        assert!(before > 0.15 && after < 0.003, "before {before} after {after} (used {}/{})", m.samples_used, m.samples_total);
    }

    #[test]
    fn quadratic_with_large_blob_keeps_blob() {
        let (w, h) = (300, 200);
        // blob covering ~15% of the frame, height 0.1 over background
        let blob = |x: f32, y: f32| { let d2 = ((x - 0.5) * 3.0).powi(2) + ((y - 0.5) * 2.0).powi(2); 0.1 * (-d2 * 4.0).exp() };
        let img = field(w, h, 1, |_, x, y| 0.08 + 0.1 * (x - 0.3).powi(2) + 0.06 * (y - 0.6).powi(2) + blob(x, y), 60);
        let (out, _, _) = remove_gradient(&img, &GradientParams::default(), &[]).unwrap();
        assert!(spread(&out, 0) < 0.004, "background not flat: {}", spread(&out, 0));
        let at = |im: &Image, fx: f32, fy: f32| { let (x, y) = ((fx * w as f32) as usize, (fy * h as f32) as usize); median(&(0..25).map(|k| im.data[(y + k / 5) * w + x + k % 5]).collect::<Vec<_>>()) };
        let height = at(&out, 0.5, 0.5) - at(&out, 0.08, 0.08);
        assert!((height - 0.1).abs() < 0.015, "blob height {height}");
    }

    #[test]
    fn divide_mode_flattens_vignetting() {
        let img = field(240, 180, 1, |_, x, y| 0.1 * (1.0 - 0.5 * ((x - 0.5).powi(2) + (y - 0.5).powi(2))), 40);
        let p = GradientParams { correction: Correction::Divide, ..Default::default() };
        let (out, _, _) = remove_gradient(&img, &p, &[]).unwrap();
        assert!(spread(&out, 0) < 0.002, "{}", spread(&out, 0));
    }

    #[test]
    fn rgb_shared_samples_keep_channel_levels() {
        let img = field(240, 160, 3, |c, x, _| [0.10, 0.08, 0.06][c] + 0.05 * x, 50);
        let (out, bg, _) = remove_gradient(&img, &GradientParams { degree: 1, ..Default::default() }, &[]).unwrap();
        for c in 0..3 {
            assert!(spread(&out, c) < 0.003, "c{c} {}", spread(&out, c));
            assert!((median(out.plane(c)) - median(img.plane(c))).abs() < 0.01);
        }
        assert_eq!(bg.channels, 3);
    }

    #[test]
    fn nan_patch_zero_border_tiny_and_protect() {
        let mut img = field(240, 160, 1, |_, x, _| 0.1 + 0.1 * x, 30);
        let w = img.width;
        for y in 0..160 { for x in 0..12 { img.data[y * w + x] = 0.0; } } // registration border
        for y in 60..90 { for x in 100..140 { img.data[y * w + x] = f32::NAN; } }
        let (out, _, _) = remove_gradient(&img, &GradientParams { degree: 1, ..Default::default() }, &[Rect { x: 150, y: 20, w: 60, h: 60 }]).unwrap();
        assert!(out.data[70 * w + 120].is_nan(), "NaN stays NaN");
        let right: Vec<f32> = (0..160).map(|y| out.data[y * w + 230]).collect();
        let left: Vec<f32> = (0..160).map(|y| out.data[y * w + 20]).collect();
        assert!((median(&right) - median(&left)).abs() < 0.005);
        assert!(remove_gradient(&Image::new(8, 8, 1), &GradientParams::default(), &[]).is_err());
        let mut m = Image::new(64, 64, 1);
        m.cfa = Some(crate::Cfa::bayer("RGGB").unwrap());
        assert!(remove_gradient(&m, &GradientParams::default(), &[]).is_err());
    }
}
