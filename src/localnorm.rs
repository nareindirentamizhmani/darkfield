//! Local normalisation (LocalNormalization doc eq. 4): I' = k·(I − l_t(x,y)) + l_r(x,y).
//! l_t, l_r are smooth local background models of the target and reference at `scale` px; k is the global
//! relative scale from matched star fluxes. The background estimator is a design choice (the doc names
//! the parameters but not the estimator): clipped, median-filtered, per-cell medians at `scale`,
//! bilinearly interpolated. See SPEC.md "Local normalisation".
use crate::{grade, median, Image};
use rayon::prelude::*;

#[derive(Clone, Debug)]
pub struct Params {
    /// Background cell size in px (doc: 32…8192, default 1024).
    pub scale: usize,
    /// Pixels ≤ low or ≥ high are excluded from the background (doc defaults 0 and 0.85).
    pub clip_low: f32,
    pub clip_high: f32,
    /// Median filter radius for hot pixels before modelling (doc default 2; 0 = off).
    pub hot_radius: usize,
    /// Outlier thresholds in noise σ (doc eq. 17–20; defaults 3.2 target, 3 reference).
    pub target_k: f32,
    pub reference_k: f32,
    /// Only the additive part, k = 1 (doc "No scale component").
    pub no_scale: bool,
}

impl Default for Params {
    fn default() -> Self { Self { scale: 1024, clip_low: 0.0, clip_high: 0.85, hot_radius: 2, target_k: 3.2, reference_k: 3.0, no_scale: false } }
}

/// The doc's allowed scales.
pub const SCALES: [usize; 15] = [32, 64, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192];

fn median_filter(p: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 { return p.to_vec(); }
    let r = r as isize;
    (0..w * h).into_par_iter().map(|i| {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        let mut v: Vec<f32> = (-r..=r).flat_map(|j| (-r..=r).map(move |k| (x + k, y + j)))
            .filter(|&(a, b)| a >= 0 && b >= 0 && (a as usize) < w && (b as usize) < h)
            .map(|(a, b)| p[b as usize * w + a as usize]).filter(|v| v.is_finite()).collect();
        if v.is_empty() { return f32::NAN; }
        let k = v.len() / 2;
        *v.select_nth_unstable_by(k, f32::total_cmp).1
    }).collect()
}

/// Local background of one plane: median of usable pixels per cell of ≈`scale` px (at least one cell per axis),
/// bilinear between cell centres, extrapolated linearly beyond the outer centres. `usable[i] == false` excludes a pixel.
/// Cells with < 16 usable pixels take the median of their non-empty neighbours (else the global cell median).
pub fn background(p: &[f32], usable: &[bool], w: usize, h: usize, scale: usize) -> Vec<f32> {
    let nx = (w as f32 / scale as f32).round().max(1.0) as usize;
    let ny = (h as f32 / scale as f32).round().max(1.0) as usize;
    let (cw, ch) = (w as f32 / nx as f32, h as f32 / ny as f32);
    let cells: Vec<f32> = (0..nx * ny).into_par_iter().map(|c| {
        let (cx, cy) = (c % nx, c / nx);
        let (x0, x1) = ((cx as f32 * cw) as usize, (((cx + 1) as f32 * cw) as usize).min(w));
        let (y0, y1) = ((cy as f32 * ch) as usize, (((cy + 1) as f32 * ch) as usize).min(h));
        let v: Vec<f32> = (y0..y1).flat_map(|y| (x0..x1).map(move |x| y * w + x)).filter(|&i| usable[i] && p[i].is_finite()).map(|i| p[i]).collect();
        if v.len() < 16 { f32::NAN } else { median(&v) }
    }).collect();
    let good: Vec<f32> = cells.iter().copied().filter(|v| v.is_finite()).collect();
    let global = if good.is_empty() { median(p) } else { median(&good) };
    let cells: Vec<f32> = (0..nx * ny).map(|c| {
        if cells[c].is_finite() { return cells[c]; }
        let (cx, cy) = ((c % nx) as isize, (c / nx) as isize);
        let nb: Vec<f32> = (-1..=1).flat_map(|j| (-1..=1).map(move |i| (cx + i, cy + j)))
            .filter(|&(a, b)| a >= 0 && b >= 0 && (a as usize) < nx && (b as usize) < ny)
            .map(|(a, b)| cells[b as usize * nx + a as usize]).filter(|v| v.is_finite()).collect();
        if nb.is_empty() { global } else { median(&nb) }
    }).collect();
    (0..w * h).into_par_iter().map(|i| {
        let (x, y) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
        // linear extrapolation beyond the outer centres (clamping would flatten edge gradients)
        let fx = x / cw - 0.5;
        let fy = y / ch - 0.5;
        let ix = (fx.floor().max(0.0) as usize).min(nx.saturating_sub(2));
        let iy = (fy.floor().max(0.0) as usize).min(ny.saturating_sub(2));
        let (ix1, iy1) = ((ix + 1).min(nx - 1), (iy + 1).min(ny - 1));
        let (fx, fy) = (if nx == 1 { 0.0 } else { fx }, if ny == 1 { 0.0 } else { fy });
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let g = |a: usize, b: usize| cells[b * nx + a];
        let top = g(ix, iy) * (1.0 - tx) + g(ix1, iy) * tx;
        let bot = g(ix, iy1) * (1.0 - tx) + g(ix1, iy1) * tx;
        top * (1.0 - ty) + bot * ty
    }).collect()
}

/// Locally normalise `target` to `reference` (registered, same geometry). Returns the normalised image and the
/// relative flux k (target / reference); the target's signal is divided by k.
pub fn normalize(target: &Image, reference: &Image, p: &Params) -> Result<(Image, f32), String> {
    if (target.width, target.height, target.channels) != (reference.width, reference.height, reference.channels) {
        return Err("target and reference geometry differ (register first)".into());
    }
    if p.scale < 8 { return Err("scale too small".into()); }
    let (w, h) = (target.width, target.height);
    let k = if p.no_scale { 1.0 } else {
        grade::flux_scale(target, reference, |x, y| (x, y)).ok_or("too few matched stars for the relative scale (use no-scale)")?
    };
    let mut out = target.clone();
    for c in 0..target.channels {
        let (t, r) = (median_filter(target.plane(c), w, h, p.hot_radius), median_filter(reference.plane(c), w, h, p.hot_radius));
        let inrange = |v: f32| v.is_finite() && v > p.clip_low && v < p.clip_high;
        let base: Vec<bool> = (0..w * h).map(|i| inrange(t[i]) && inrange(r[i])).collect();
        // first-pass backgrounds and noise, then drop structures (doc eq. 17–20) from both models
        let (bt, br) = (background(&t, &base, w, h, p.scale), background(&r, &base, w, h, p.scale));
        let noise = |x: &[f32], b: &[f32]| {
            let d: Vec<f32> = (0..w * h).filter(|&i| base[i]).map(|i| x[i] - b[i]).collect();
            crate::median_sigma(&d).1
        };
        let (ts, rs) = (noise(&t, &bt) * p.target_k, noise(&r, &br) * p.reference_k);
        // design choice: any pixel above either threshold (a star or trail in one or both frames) is excluded,
        // so both models come from the same background pixels
        let usable: Vec<bool> = (0..w * h).map(|i| base[i] && t[i] - bt[i] <= ts && r[i] - br[i] <= rs).collect();
        let (lt, lr) = (background(&t, &usable, w, h, p.scale), background(&r, &usable, w, h, p.scale));
        let src = target.plane(c);
        let o = &mut out.data[c * w * h..(c + 1) * w * h];
        for i in 0..w * h { o[i] = (src[i] - lt[i]) / k + lr[i]; }
    }
    out.pedestal = reference.pedestal;
    Ok((out, k))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(w: usize, h: usize, seed: u32, grad: impl Fn(f32, f32) -> f32, flux: f32) -> Image {
        let mut s = seed;
        let mut rnd = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 };
        let mut img = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { img.data[y * w + x] = grad(x as f32 / w as f32, y as f32 / h as f32) + 0.003 * (rnd() - 0.5); } }
        // the same star field in every frame
        let mut s2 = 99u32;
        let mut r2 = move || { s2 = s2.wrapping_mul(1664525).wrapping_add(1013904223); (s2 >> 8) as f32 / (1 << 24) as f32 };
        for _ in 0..60 {
            let (x0, y0, a) = (8.0 + r2() * (w - 16) as f32, 8.0 + r2() * (h - 16) as f32, 0.05 + 0.3 * r2());
            for y in (y0 as usize - 6)..(y0 as usize + 7) { for x in (x0 as usize - 6)..(x0 as usize + 7) {
                img.data[y * w + x] += flux * a * (-((x as f32 - x0).powi(2) + (y as f32 - y0).powi(2)) / 4.5).exp();
            }}
        }
        img
    }

    #[test]
    fn removes_relative_gradient_and_scale() {
        let (w, h) = (256, 192);
        let r = field(w, h, 1, |u, _| 0.10 + 0.02 * u, 1.0);
        let t = field(w, h, 2, |u, v| 0.15 + 0.06 * v - 0.03 * u, 0.6); // different gradient, 60 % transparency
        let (n, k) = normalize(&t, &r, &Params { scale: 64, ..Default::default() }).unwrap();
        assert!((k - 0.6).abs() < 0.05, "k {k}");
        let patch = |im: &Image, x0: usize, y0: usize| median(&(y0..y0 + 24).flat_map(|y| (x0..x0 + 24).map(move |x| im.data[y * w + x])).collect::<Vec<_>>());
        for (x0, y0) in [(4, 4), (w - 28, 4), (4, h - 28), (w - 28, h - 28), (116, 84)] {
            let d = patch(&n, x0, y0) - patch(&r, x0, y0);
            assert!(d.abs() < 0.004, "patch ({x0},{y0}) residual {d}");
        }
        let ns = Params { scale: 64, no_scale: true, ..Default::default() };
        assert_eq!(normalize(&t, &r, &ns).unwrap().1, 1.0);
        assert!(normalize(&Image::new(10, 10, 1), &r, &ns).is_err());
    }

    #[test]
    fn background_ignores_excluded_and_fills_holes() {
        let (w, h) = (64, 64);
        let p: Vec<f32> = (0..w * h).map(|i| if i % w < 32 { 0.1 } else { 0.3 }).collect();
        let mut usable = vec![true; w * h];
        for y in 0..32 { for x in 0..32 { usable[y * w + x] = false; } } // a whole empty cell
        let b = background(&p, &usable, w, h, 32);
        assert!(b.iter().all(|v| v.is_finite()));
        // cell centres (15.5, 47.5) and (47.5, 47.5): the empty top-left cell was filled, the bottom row is exact
        assert!((b[47 * w + 15] - 0.1).abs() < 0.01 && (b[47 * w + 47] - 0.3).abs() < 0.01, "{} {}", b[47 * w + 15], b[47 * w + 47]);
    }
}
