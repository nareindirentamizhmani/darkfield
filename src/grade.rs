//! Frame grading: star count, FWHM, eccentricity, noise, flux scale, weight.
//! DarkField design (see SPEC.md "Frame grading"); weighting rationale from the official
//! ImageWeighting doc (weighted mean, inverse-variance-optimal weights).
use crate::{median, median_sigma, stack::{detect_stars, Star}, Image};
use rayon::prelude::*;

/// Per-frame measurements.
#[derive(Clone, Debug, PartialEq)]
pub struct Grade {
    /// Stars above detection threshold (before any truncation).
    pub stars: usize,
    /// Median FWHM in pixels over measured, unsaturated stars.
    pub fwhm: f32,
    /// Median eccentricity sqrt(1 − b²/a²) from the full second-moment covariance.
    pub eccentricity: f32,
    /// Background noise σ (1.4826·MAD of the luminance).
    pub noise: f32,
    /// Median background level.
    pub background: f32,
    /// Mean star flux over the measured stars.
    pub star_flux: f32,
}

/// Second-moment shape of one star: returns (fwhm, eccentricity, flux) or None if unusable.
/// Window scales with the star (r = 3× the half-max radius ≈ 3.5σ, ≥ 3 px) so large stars
/// aren't truncated. Background is the local annulus median (r..r+3) and is subtracted
/// *without* clipping: clipping noise at 0 gives it a positive mean that inflates the moments.
fn measure_star(lum: &[f32], w: usize, h: usize, s: &Star, _bg: f32, sat: f32) -> Option<(f32, f32, f32)> {
    let (cx, cy) = (s.x.round() as i64, s.y.round() as i64);
    let at = |x: i64, y: i64| -> Option<f32> {
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 { None } else { Some(lum[y as usize * w + x as usize]) }
    };
    let peak = at(cx, cy)?;
    if peak >= sat { return None; } // saturated: shape is flattened
    // local background from a wide annulus, then half-max radius along the row
    let ann = |r0: i64, r1: i64| -> Vec<f32> {
        (-r1..=r1).flat_map(|dy| (-r1..=r1).map(move |dx| (dx, dy)))
            .filter(|(dx, dy)| { let d = dx * dx + dy * dy; d > r0 * r0 && d <= r1 * r1 })
            .filter_map(|(dx, dy)| at(cx + dx, cy + dy)).filter(|v| v.is_finite()).collect()
    };
    let bg0 = median(&ann(12, 16));
    let half = bg0 + 0.5 * (peak - bg0);
    let mut hr = 1;
    while hr < 50 && at(cx + hr, cy).is_some_and(|v| v > half) { hr += 1; }
    let r = (3 * hr).max(3);
    let bg = median(&ann(r, r + 3));
    if !bg.is_finite() { return None; }
    let (mut sw, mut mx, mut my) = (0.0f64, 0.0f64, 0.0f64);
    let mut pts = Vec::new();
    for dy in -r..=r { for dx in -r..=r {
        if dx * dx + dy * dy > r * r { continue; }
        let v = at(cx + dx, cy + dy)?; // star too close to the edge → skip
        if !v.is_finite() { return None; }
        let u = (v - bg) as f64;
        sw += u; mx += u * dx as f64; my += u * dy as f64;
        pts.push((dx as f64, dy as f64, u));
    }}
    if sw <= 0.0 { return None; }
    let (mx, my) = (mx / sw, my / sw);
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for (x, y, u) in pts { let (x, y) = (x - mx, y - my); sxx += u * x * x; syy += u * y * y; sxy += u * x * y; }
    let (sxx, syy, sxy) = (sxx / sw, syy / sw, sxy / sw);
    let tr = sxx + syy;
    let det = sxx * syy - sxy * sxy;
    if !(tr > 0.0) { return None; }
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let (l1, l2) = (tr / 2.0 + disc, (tr / 2.0 - disc).max(1e-12));
    let fwhm = 2.354_82 * (l1 * l2).sqrt().sqrt(); // Gaussian FWHM from geometric-mean σ
    let ecc = (1.0 - l2 / l1).max(0.0).sqrt();
    Some((fwhm as f32, ecc as f32, sw as f32))
}

/// Saturation level: near the data ceiling (full scale 1.0), not near the brightest pixel present —
/// otherwise the brightest real star is always discarded.
/// Per-pixel noise σ from horizontal neighbour differences (same-colour stride on a mosaic):
/// σ = 1.4826·MAD(Δ)/√2. Smooth gradients and nebulosity cancel in Δ; the MAD ignores stars.
pub fn pixel_noise(lum: &[f32], w: usize, step: usize) -> f32 {
    let d: Vec<f32> = lum.chunks(w).flat_map(|row| row.windows(step + 1).map(move |p| p[step] - p[0]))
        .filter(|v| v.is_finite()).step_by(3).collect();
    if d.is_empty() { return f32::NAN; }
    let m = median(&d);
    let dev: Vec<f32> = d.iter().map(|v| (v - m).abs()).collect();
    1.4826 * median(&dev) / std::f32::consts::SQRT_2
}

fn saturation(_lum: &[f32]) -> f32 { 0.98 }

/// Grade one frame. `max_stars` bounds the stars measured (brightest first);
/// the star count is taken before that bound.
pub fn grade(img: &Image, max_stars: usize) -> Grade {
    let (w, h) = (img.width, img.height);
    let lum = img.luminance();
    let bg = median(&lum);
    let noise = pixel_noise(&lum, w, if img.cfa.is_some() { 2 } else { 1 });
    let all = detect_stars(img, usize::MAX);
    let sat = saturation(&lum);
    let measured: Vec<(f32, f32, f32)> = all.par_iter().take(max_stars)
        .filter_map(|s| measure_star(&lum, w, h, s, bg, sat)).collect();
    let pick = |f: fn(&(f32, f32, f32)) -> f32| if measured.is_empty() { f32::NAN } else { median(&measured.iter().map(f).collect::<Vec<_>>()) };
    Grade {
        stars: all.len(),
        fwhm: pick(|m| m.0),
        eccentricity: pick(|m| m.1),
        noise,
        background: bg,
        star_flux: if measured.is_empty() { f32::NAN } else { measured.iter().map(|m| m.2).sum::<f32>() / measured.len() as f32 },
    }
}

/// Relative transparency vs the reference: median ratio of matched-star fluxes
/// (matched within 2 px after `to_ref` maps frame → reference coordinates). Needs ≥ 5 matches.
pub fn flux_scale(frame: &Image, reference: &Image, to_ref: impl Fn(f32, f32) -> (f32, f32)) -> Option<f32> {
    let measure = |img: &Image| {
        let lum = img.luminance();
        let (bg, _) = median_sigma(&lum);
        let sat = saturation(&lum);
        detect_stars(img, 100).into_iter()
            .filter_map(|s| measure_star(&lum, img.width, img.height, &s, bg, sat).map(|m| (s.x, s.y, m.2)))
            .collect::<Vec<_>>()
    };
    let (fs, rs) = (measure(frame), measure(reference));
    let ratios: Vec<f32> = fs.iter().filter_map(|&(x, y, f)| {
        let (u, v) = to_ref(x, y);
        rs.iter().find(|r| (r.0 - u).hypot(r.1 - v) < 2.0).map(|r| f / r.2)
    }).collect();
    (ratios.len() >= 5).then(|| median(&ratios))
}

/// Integration weight. A frame rescaled by 1/s to the reference transparency has noise σ/s,
/// so the inverse-variance weight is s²/σ² (ImageWeighting doc: inverse-variance weights are
/// optimal for a weighted mean).
pub fn weight(scale: f32, noise: f32) -> f32 {
    if !(noise > 0.0) || !(scale > 0.0) { 0.0 } else { scale * scale / (noise * noise) }
}

/// Reject frames far from the set's median: FWHM > m + kσ, eccentricity > m + kσ (and > 0.5),
/// stars < m − kσ (robust σ); unmeasurable frames always. Needs ≥ 8 frames (a robust spread
/// from fewer is unstable); never rejects all.
pub fn reject_outliers(grades: &[Grade], k: f32) -> Vec<(usize, String)> {
    if grades.len() < 8 { return grades.iter().enumerate().filter(|(_, g)| !g.fwhm.is_finite()).map(|(i, _)| (i, "no measurable stars".to_string())).take(grades.len().saturating_sub(1)).collect(); }
    let col = |f: fn(&Grade) -> f32| -> Vec<f32> { grades.iter().map(f).filter(|v| v.is_finite()).collect() };
    let (fw, ec, st) = (col(|g| g.fwhm), col(|g| g.eccentricity), col(|g| g.stars as f32));
    let lim = |v: &[f32]| { let (m, s) = median_sigma(v); (m, s.max(0.02 * m.abs()).max(1e-6)) };
    let ((fm, fs), (em, es), (sm, ss)) = (lim(&fw), lim(&ec), lim(&st));
    let mut out = vec![];
    for (i, g) in grades.iter().enumerate() {
        let r = if !g.fwhm.is_finite() { Some("no measurable stars".to_string()) }
            else if g.fwhm > fm + k * fs { Some(format!("FWHM {:.2} px vs median {:.2}", g.fwhm, fm)) }
            else if g.eccentricity > em + k * es && g.eccentricity > 0.5 { Some(format!("eccentricity {:.2} vs median {:.2}", g.eccentricity, em)) }
            else if (g.stars as f32) < sm - k * ss { Some(format!("{} stars vs median {:.0}", g.stars, sm)) }
            else { None };
        if let Some(r) = r { out.push((i, r)); }
    }
    if out.len() == grades.len() { out.clear(); }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn lcg(seed: u32) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 }
    }

    /// Star field with Gaussian PSF (σx, σy, rotation θ), amplitude scale `t`, noise σn.
    pub(crate) fn field(sx: f32, sy: f32, th: f32, t: f32, sn: f32, seed: u32) -> Image {
        let (w, h) = (256, 256);
        let mut img = Image::new(w, h, 1);
        let mut n = lcg(seed);
        let mut g = move || ((0..6).map(|_| n()).sum::<f32>() - 3.0) / 0.7071;
        img.data.iter_mut().for_each(|v| *v = 0.1 + sn * g());
        let mut s = lcg(42);
        let (c, si) = (th.cos(), th.sin());
        // jittered 6×6 grid: ≥ 30 px separation so large-σ stars don't blend
        for k in 0..36 {
            let (gx, gy) = ((k % 6) as f32, (k / 6) as f32);
            let (x0, y0, a) = (28.0 + 40.0 * gx + 6.0 * (s() - 0.5), 28.0 + 40.0 * gy + 6.0 * (s() - 0.5), t * (0.1 + 0.3 * s()));
            for y in (y0 as i32 - 20).max(0)..(y0 as i32 + 21).min(h as i32) { for x in (x0 as i32 - 20).max(0)..(x0 as i32 + 21).min(w as i32) {
                let (dx, dy) = (x as f32 - x0, y as f32 - y0);
                let (u, v) = (c * dx + si * dy, -si * dx + c * dy);
                img.data[y as usize * w + x as usize] += a * (-(u * u / (2.0 * sx * sx) + v * v / (2.0 * sy * sy))).exp();
            }}
        }
        img
    }

    #[test]
    fn fwhm_tracks_sigma_including_large_stars() {
        for s in [1.5f32, 2.5, 4.0] {
            let g = grade(&field(s, s, 0.0, 1.0, 0.0005, 1), 30);
            let want = 2.354_82 * s;
            assert!((g.fwhm - want).abs() / want < 0.08, "σ={s}: fwhm {} want {want}", g.fwhm);
            assert!(g.eccentricity < 0.3, "round star ecc {}", g.eccentricity);
            assert!(g.stars >= 34, "stars {}", g.stars);
        }
    }

    #[test]
    fn isolated_star_fwhm_accurate_to_large_sigma() {
        for sg in [2.5f32, 4.0, 6.0] {
            let (w, h) = (128, 128);
            let mut img = Image::new(w, h, 1);
            let mut n = lcg(7);
            let mut g = move || ((0..6).map(|_| n()).sum::<f32>() - 3.0) / 0.7071;
            img.data.iter_mut().for_each(|v| *v = 0.1 + 0.0005 * g());
            for y in 0..h { for x in 0..w { let d2 = (x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2); img.data[y * w + x] += 0.3 * (-d2 / (2.0 * sg * sg)).exp(); } }
            let gr = grade(&img, 5);
            let want = 2.354_82 * sg;
            assert!((gr.fwhm - want).abs() / want < 0.03, "isolated σ={sg}: fwhm {} want {want}", gr.fwhm);
        }
    }

    #[test]
    fn noise_ignores_gradient_and_nebula() {
        // same gradient + nebula, noise σ vs 2σ: measured noise must differ by ~2×
        let mk = |sn: f32, seed: u32| {
            let mut i = field(2.0, 2.0, 0.0, 1.0, sn, seed);
            for y in 0..256 { for x in 0..256 {
                let d2 = (x as f32 - 128.0).powi(2) + (y as f32 - 128.0).powi(2);
                i.data[y * 256 + x] += 0.1 * x as f32 / 256.0 + 0.05 * (-d2 / 3000.0).exp();
            }}
            i
        };
        let (a, b) = (grade(&mk(0.001, 8), 30), grade(&mk(0.002, 9), 30));
        assert!((b.noise / a.noise - 2.0).abs() < 0.15, "noise ratio {} ({} vs {})", b.noise / a.noise, b.noise, a.noise);
    }

    #[test]
    fn diagonal_elongation_detected() {
        let g = grade(&field(3.0, 1.8, 0.785, 1.0, 0.0005, 2), 30);
        let want = (1.0f32 - (1.8f32 / 3.0).powi(2)).sqrt(); // 0.8
        assert!((g.eccentricity - want).abs() < 0.08, "ecc {} want {want}", g.eccentricity);
    }

    #[test]
    fn transparency_and_noise_weights() {
        let r = field(2.0, 2.0, 0.0, 1.0, 0.001, 3);
        let half = field(2.0, 2.0, 0.0, 0.5, 0.001, 4); // thin cloud
        let s = flux_scale(&half, &r, |x, y| (x, y)).unwrap();
        assert!((s - 0.5).abs() < 0.05, "scale {s}");
        let noisy = field(2.0, 2.0, 0.0, 1.0, 0.002, 5);
        let (gr, gn) = (grade(&r, 30), grade(&noisy, 30));
        assert!((gn.noise / gr.noise - 2.0).abs() < 0.15, "noise ratio {}", gn.noise / gr.noise);
        let gh = grade(&half, 30);
        let wr = weight(1.0, gr.noise);
        assert!((weight(s, gh.noise) / wr - 0.25).abs() < 0.05, "cloudy weight {}", weight(s, gh.noise) / wr);
        assert!((weight(1.0, gn.noise) / wr - 0.25).abs() < 0.06);
    }

    #[test]
    fn outlier_rejection_reasons_and_never_all() {
        let ok = Grade { stars: 100, fwhm: 3.0, eccentricity: 0.3, noise: 0.01, background: 0.1, star_flux: 1.0 };
        let mut gs: Vec<Grade> = (0..8).map(|i| Grade { fwhm: 3.0 + 0.05 * i as f32, stars: 100 + i, ..ok.clone() }).collect();
        gs.push(Grade { fwhm: 6.0, ..ok.clone() });
        gs.push(Grade { stars: 20, ..ok.clone() });
        let r = reject_outliers(&gs, 3.0);
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), vec![8, 9]);
        assert!(r[0].1.contains("FWHM") && r[1].1.contains("stars"));
        let bad = vec![Grade { fwhm: f32::NAN, ..ok.clone() }; 9];
        assert!(reject_outliers(&bad, 3.0).is_empty());
        assert!(reject_outliers(&gs[..5], 3.0).is_empty(), "too few frames: no statistical rejection");
    }
}
