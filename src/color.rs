//! Colour saturation (CurvesTransformation doc, "Saturation component" + ColorSaturation; design choices labelled).
//! The doc's goal: change saturation "with full preservation of the luminance and no hue changes", working in the
//! image's RGB working space. Here: scale CIE L*a*b* chroma (a*, b*) and keep L* — luminance and hue angle are
//! preserved by construction. The working space is PixInsight's default RGBWorkingSpace (process-parameters.md):
//! sRGB gamma, chromaticities and luminance weights listed below, D50 white. See SPEC.md "Colour saturation".
use crate::Image;
use rayon::prelude::*;

/// RGBWorkingSpace defaults: x, y chromaticities and Y luminance weights of R, G, B (doc/[oracle] parameter dump).
const XY: [(f64, f64); 3] = [(0.648431, 0.330856), (0.321152, 0.597871), (0.155886, 0.066044)];
const Y: [f64; 3] = [0.222491, 0.716888, 0.060621];

fn rgb_to_xyz_matrix() -> [[f64; 3]; 3] {
    // column j = Y_j / y_j · (x_j, y_j, 1 − x_j − y_j)
    let mut m = [[0.0; 3]; 3];
    for j in 0..3 {
        let (x, y) = XY[j];
        let k = Y[j] / y;
        m[0][j] = k * x;
        m[1][j] = k * y;
        m[2][j] = k * (1.0 - x - y);
    }
    m
}

fn inv3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let d = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let c = |r0: usize, r1: usize, c0: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    [[c(1, 2, 1, 2) / d, -c(0, 2, 1, 2) / d, c(0, 1, 1, 2) / d],
     [-c(1, 2, 0, 2) / d, c(0, 2, 0, 2) / d, -c(0, 1, 0, 2) / d],
     [c(1, 2, 0, 1) / d, -c(0, 2, 0, 1) / d, c(0, 1, 0, 1) / d]]
}

pub(crate) fn srgb_to_linear(v: f64) -> f64 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
pub(crate) fn linear_to_srgb(v: f64) -> f64 { if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 } }
fn f(t: f64) -> f64 { if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 } }
fn finv(t: f64) -> f64 { let t3 = t * t * t; if t3 > 216.0 / 24389.0 { t3 } else { (116.0 * t - 16.0) * 27.0 / 24389.0 } }

fn lab_consts() -> &'static ([[f64; 3]; 3], [[f64; 3]; 3], [f64; 3]) {
    static C: std::sync::OnceLock<([[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let m = rgb_to_xyz_matrix();
        let w = [m[0][0] + m[0][1] + m[0][2], m[1][0] + m[1][1] + m[1][2], m[2][0] + m[2][1] + m[2][2]];
        (m, inv3(m), w)
    })
}

/// Working-space (sRGB-gamma) RGB to CIE L*a*b* (L* 0–100), relative to the working space's own white.
pub(crate) fn rgb_to_lab(r: f32, g: f32, b: f32) -> [f64; 3] {
    let (m, _, w) = lab_consts();
    let c = [srgb_to_linear(r as f64), srgb_to_linear(g as f64), srgb_to_linear(b as f64)];
    let xyz: Vec<f64> = (0..3).map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2]).collect();
    let (fx, fy, fz) = (f(xyz[0] / w[0]), f(xyz[1] / w[1]), f(xyz[2] / w[2]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Inverse of [`rgb_to_lab`], clipped to [0,1].
pub(crate) fn lab_to_rgb(l: f64, a: f64, b: f64) -> [f32; 3] {
    let (_, mi, w) = lab_consts();
    let fy = (l + 16.0) / 116.0;
    let xyz = [finv(fy + a / 500.0) * w[0], finv(fy) * w[1], finv(fy - b / 200.0) * w[2]];
    let o: Vec<f32> = (0..3).map(|i| linear_to_srgb((mi[i][0] * xyz[0] + mi[i][1] * xyz[1] + mi[i][2] * xyz[2]).max(0.0)).clamp(0.0, 1.0) as f32).collect();
    [o[0], o[1], o[2]]
}

/// Increase (amount > 0) or decrease (< 0) colour saturation. `amount` = relative chroma change (0.5 = +50 %).
/// `hue_weight(h)` (h in [0,1) = a*b* hue angle / 360°) scales the change per hue; `None` = uniform.
/// Applied in the RGB working space with luminance (L*) and hue angle unchanged; out-of-gamut results are clipped to [0,1].
/// `protect_dark` (CIE L*, 0–100): the change fades linearly to zero below this lightness, so dark sky noise is not
/// coloured (the role a luminance mask plays in PixInsight workflows; design choice). 0 = off.
pub fn saturation(img: &Image, amount: f32, hue_weight: Option<&(dyn Fn(f32) -> f32 + Sync)>, protect_dark: f32) -> Result<Image, String> {
    if img.channels != 3 { return Err("saturation needs an RGB image".into()); }
    if !amount.is_finite() || amount < -1.0 { return Err("amount must be ≥ −1".into()); }
    let n = img.width * img.height;
    let mut out = img.clone();
    let (r, rest) = out.data.split_at_mut(n);
    let (g, b) = rest.split_at_mut(n);
    r.par_iter_mut().zip(g.par_iter_mut()).zip(b.par_iter_mut()).for_each(|((r, g), b)| {
        if !(r.is_finite() && g.is_finite() && b.is_finite()) { return; }
        let [l, a, bb] = rgb_to_lab(*r, *g, *b);
        let k = 1.0 + amount as f64 * hue_weight.map_or(1.0, |hw| {
            let h = bb.atan2(a).to_degrees().rem_euclid(360.0) / 360.0;
            hw(h as f32) as f64
        }) * if protect_dark > 0.0 { (l / protect_dark as f64).clamp(0.0, 1.0) } else { 1.0 };
        let (a, bb) = (a * k.max(0.0), bb * k.max(0.0));
        let o = lab_to_rgb(l, a, bb);
        (*r, *g, *b) = (o[0], o[1], o[2]);
    });
    Ok(out)
}

/// Star-align each of `others` to `reference` (Similarity model; design choice, shared by `combine` and the narrowband
/// tools). Offsets under 0.05 px are not resampled. Pixels outside a frame after the shift stay NaN. One log line per image.
pub(crate) fn align_to(reference: &Image, others: &[(&str, &Image)]) -> Result<(Vec<Image>, Vec<String>), String> {
    use crate::stack;
    let p = stack::RegParams { model: stack::Model::Similarity, ..Default::default() };
    let refs = stack::detect_stars(reference, p.stars());
    let mut log = vec![];
    let mut out = vec![];
    for (n, i) in others {
        let reg = stack::register(&refs, &stack::detect_stars(i, p.stars()), &p).map_err(|e| format!("could not align {n} to the reference: {e}"))?;
        let (dx, dy, rot, sc) = reg.transform.describe(i.width, i.height);
        let moved = dx.abs() > 0.05 || dy.abs() > 0.05 || rot.abs() > 0.002 || (sc - 1.0).abs() > 1e-4;
        log.push(format!("{n} → R: dx {dx:.2} dy {dy:.2} rot {rot:.3}° scale {sc:.5}, {} stars, rms {:.2} px{}", reg.matches, reg.rms, if moved { "" } else { " (already aligned)" }));
        out.push(if moved { stack::warp(i, &reg.transform, p.interp) } else { (*i).clone() });
    }
    Ok((out, log))
}

/// Combine mono R, G, B masters into one RGB image (PixInsight ChannelCombination; the doc's RGB case).
/// Each channel is star-aligned to `r` first (design choice: ChannelCombination expects pre-registered inputs;
/// DarkField aligns them so masters from separate runs still line up). Offsets under 0.05 px are not resampled.
/// `ha`: optional Ha master and weight k; red becomes R + k·(Ha − median(Ha)) (design choice: adds the Ha signal
/// above its background, so the sky colour is unchanged). Pixels outside a channel's frame after alignment are 0.
/// Returns the image and a log line per aligned channel.
pub fn combine(r: &Image, g: &Image, b: &Image, ha: Option<(&Image, f32)>) -> Result<(Image, Vec<String>), String> {
    let all = [Some(r), Some(g), Some(b), ha.map(|h| h.0)];
    for (n, i) in ["R", "G", "B", "Ha"].iter().zip(all) {
        let Some(i) = i else { continue };
        if i.channels != 1 { return Err(format!("{n} must be a mono (one-channel) image")); }
        if (i.width, i.height) != (r.width, r.height) { return Err(format!("{n} is {}×{}, R is {}×{}: sizes must match", i.width, i.height, r.width, r.height)); }
    }
    if let Some((_, k)) = ha { if !(k.is_finite() && (0.0..=5.0).contains(&k)) { return Err("Ha weight must be 0–5".into()); } }
    let mut named = vec![("G", g), ("B", b)];
    let want_ha = matches!(ha, Some((_, k)) if k > 0.0);
    if let (true, Some((h, _))) = (want_ha, ha) { named.push(("Ha", h)); }
    let (mut aligned, mut log) = align_to(r, &named)?;
    let ha = if want_ha { Some((aligned.pop().unwrap(), ha.unwrap().1)) } else { None };
    let b = aligned.pop().unwrap();
    let g = aligned.pop().unwrap();
    let n = r.width * r.height;
    let mut out = Image::new(r.width, r.height, 3);
    out.keywords = r.keywords.iter().filter(|(k, _)| k != "FILTER").cloned().collect();
    out.data[..n].copy_from_slice(&r.data);
    out.data[n..2 * n].copy_from_slice(&g.data);
    out.data[2 * n..].copy_from_slice(&b.data);
    if let Some((h, k)) = &ha {
        let k = *k;
        let fin: Vec<f32> = h.data.iter().copied().filter(|v| v.is_finite()).collect();
        let m = crate::median(&fin);
        // no Ha data (shifted border, all-rejected pixel) → red unchanged, not darkened
        out.data[..n].par_iter_mut().zip(&h.data).for_each(|(v, &hv)| if hv.is_finite() { *v = (*v + k * (hv - m)).clamp(0.0, 1.0) });
    }
    // Crop to the largest rectangle with data in every channel (and Ha): shifted frames and stacking edges leave
    // no-data borders, which would show as one-colour fringes (design choice; geometry's auto-crop with a 2 px inset, counting
    // only edge-connected no-data so an interior hole in one channel doesn't split the crop).
    // Ha's coverage counts too: where it is missing, red has no Ha added.
    if let Some((h, _)) = &ha { out.channels = 4; out.data.extend_from_slice(&h.data); }
    let bounds = crate::geometry::auto_crop_bounds_edge(&out);
    out.channels = 3;
    out.data.truncate(3 * n);
    if let Some(c) = bounds {
        if c.w < 16 || c.h < 16 { return Err("channels barely overlap after alignment".into()); }
        log.push(format!("cropped to the area all channels cover: {}×{} at ({}, {})", c.w, c.h, c.x, c.y));
        out = crate::edit::crop(&out, c)?;
    }
    out.data.iter_mut().for_each(|v| if !v.is_finite() { *v = 0.0 }); // isolated holes inside the frame
    Ok((out, log))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(r: f32, g: f32, b: f32) -> Image { let mut i = Image::new(1, 1, 3); i.data = vec![r, g, b]; i }

    #[test]
    fn neutral_and_zero_amount_unchanged_and_roundtrip() {
        // the matrix maps RGB white to its own white, so grey has a* = b* = 0 and stays grey
        for v in [0.0f32, 0.1, 0.5, 1.0] {
            let o = saturation(&px(v, v, v), 1.0, None, 0.0).unwrap();
            assert!(o.data.iter().all(|x| (x - v).abs() < 1e-4), "{v} → {:?}", o.data);
        }
        let i = px(0.6, 0.3, 0.2);
        let o = saturation(&i, 0.0, None, 0.0).unwrap();
        assert!(o.data.iter().zip(&i.data).all(|(a, b)| (a - b).abs() < 1e-4), "{:?}", o.data);
    }

    #[test]
    fn boosts_chroma_keeps_luminance_and_hue_order() {
        let i = px(0.55, 0.35, 0.33); // dull red
        let o = saturation(&i, 0.8, None, 0.0).unwrap();
        let spread = |d: &[f32]| d.iter().cloned().fold(f32::MIN, f32::max) - d.iter().cloned().fold(f32::MAX, f32::min);
        assert!(spread(&o.data) > 1.4 * spread(&i.data), "{:?}", o.data);
        assert!(o.data[0] > o.data[1] && o.data[0] > o.data[2], "still red: {:?}", o.data);
        let lum = |d: &[f32]| { let c: Vec<f64> = d.iter().map(|&v| srgb_to_linear(v as f64)).collect(); Y[0] * c[0] + Y[1] * c[1] + Y[2] * c[2] };
        assert!((lum(&o.data) - lum(&i.data)).abs() < 2e-3, "{} vs {}", lum(&o.data), lum(&i.data));
        // −1 removes colour entirely
        let gray = saturation(&i, -1.0, None, 0.0).unwrap();
        assert!(spread(&gray.data) < 2e-3, "{:?}", gray.data);
        // hue weight 0 everywhere = no change
        let z = |_: f32| 0.0f32;
        let o = saturation(&i, 0.8, Some(&z), 0.0).unwrap();
        assert!(o.data.iter().zip(&i.data).all(|(a, b)| (a - b).abs() < 1e-4));
        assert!(saturation(&Image::new(1, 1, 1), 0.5, None, 0.0).is_err());
        // protect_dark: a dark reddish sky pixel (L* ≈ 9) is untouched at threshold 25 → scaled by L*/25, here ~1/3
        let sky = px(0.06, 0.04, 0.04);
        let full = saturation(&sky, 2.0, None, 0.0).unwrap();
        let prot = saturation(&sky, 2.0, None, 25.0).unwrap();
        assert!(spread(&prot.data) < spread(&full.data) * 0.6, "{:?} vs {:?}", prot.data, full.data);
    }

    #[test]
    fn combine_aligns_channels_and_adds_ha() {
        let (w, h) = (128, 96);
        let mut s = 7u32;
        let mut rnd = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 };
        let stars: Vec<(f32, f32)> = (0..40).map(|_| (10.0 + rnd() * 108.0, 10.0 + rnd() * 76.0)).collect();
        let field = |dx: f32, dy: f32, bg: f32| { let mut i = Image::new(w, h, 1);
            // sky noise: a noiseless constant background reads as a fill border to auto_crop_bounds (real stacks are noisy)
            for y in 0..h { for x in 0..w { let mut v = bg + 0.002 * (((x * 7919 + y * 104729) % 1000) as f32 / 1000.0);
                for &(sx, sy) in &stars { let d2 = (x as f32 - sx - dx).powi(2) + (y as f32 - sy - dy).powi(2); v += 0.5 * (-d2 / 3.0).exp(); }
                i.data[y * w + x] = v; } } i };
        let (r, g, b) = (field(0.0, 0.0, 0.1), field(4.0, -3.0, 0.2), field(-2.5, 1.5, 0.3));
        let ha = field(1.0, 1.0, 0.05);
        let (o, log) = combine(&r, &g, &b, Some((&ha, 0.5))).unwrap();
        assert_eq!(o.channels, 3);
        assert_eq!(log.len(), 4, "{log:?}");
        // cropped to the shared area (geometry auto-crop, edge no-data only: maximal rectangle, 2 px inset; the old edge peel gave (5, 6))
        let (cx, cy) = (7usize, 7usize);
        assert!(log[3].contains(&format!("{}×{} at ({cx}, {cy})", o.width, o.height)), "{log:?}");
        assert!(o.data.iter().all(|v| v.is_finite() && *v > 0.0));
        let (ow, n) = (o.width, o.width * o.height);
        let star = stars.iter().find(|s| s.0 > 20.0 && s.0 < 100.0 && s.1 > 20.0 && s.1 < 75.0).unwrap();
        let (sx, sy) = (star.0.round() as usize, star.1.round() as usize);
        let at = |c: usize| o.data[c * n + (sy - cy) * ow + sx - cx];
        // the star sits at the same place in every channel
        for c in 1..3 { assert!(at(c) > [0.1f32, 0.2, 0.3][c] + 0.3, "channel {c} star missing: {} ({log:?})", at(c)); }
        // Ha adds above its own background: red sky stays ~0.1, red star gains
        assert!((crate::median(&o.data[..n]) - 0.1).abs() < 0.01);
        assert!(at(0) > r.data[sy * w + sx] + 0.1);
        // Ha with no data (NaN) in an interior hole leaves red untouched instead of darkening it
        let mut hn = ha.clone(); let hole = 40 * w + 60; hn.data[hole] = f32::NAN;
        let (o2, l2) = combine(&r, &g, &b, Some((&hn, 0.5))).unwrap();
        assert_eq!(o2.data[(40 - cy) * o2.width + 60 - cx], r.data[hole], "{l2:?}");
        assert!(combine(&r, &g, &Image::new(w, h, 3), None).is_err());
        assert!(combine(&r, &g, &Image::new(w - 1, h, 1), None).is_err());
    }

    /// Auto-crop on single masters (local copies): how much each keeps, public rule vs edge-only. `DARKFIELD_MASTERS_DIRS=a:b cargo test … realdata_p02_strict`
    #[test]
    #[ignore]
    fn realdata_p02_strict_autocrop_masters() {
        let Ok(dirs) = std::env::var("DARKFIELD_MASTERS_DIRS") else { eprintln!("set DARKFIELD_MASTERS_DIRS; skipped"); return };
        for d in dirs.split(':') {
            for e in std::fs::read_dir(d).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "xisf")) {
                let img = crate::io::load(&e.path()).unwrap();
                let pct = |r: Option<crate::edit::Rect>| r.map_or(100.0, |r| 100.0 * (r.w * r.h) as f64 / (img.width * img.height) as f64);
                eprintln!("{:50} auto_crop_bounds {:6.2} %  edge-only {:6.2} %", e.file_name().to_string_lossy(),
                          pct(crate::geometry::auto_crop_bounds(&img)), pct(crate::geometry::auto_crop_bounds_edge(&img)));
            }
        }
    }

    /// Display-referred 8-bit images (exact zeros in dark sky): what auto-crop does to the user's JPEGs.
    #[test]
    #[ignore]
    fn realdata_p02_autocrop_jpeg() {
        for f in ["RosetteNebulaPost.jpg", "Rosette.jpg", "Rosette2.jpg"] {
            let Ok(img) = crate::io::load(&crate::testdata::path("RosetteNebula").join(f)) else { continue };
            let r = crate::geometry::auto_crop_bounds(&img);
            eprintln!("{f} {}×{}: {r:?} keeps {:.2} %", img.width, img.height, r.map_or(100.0, |r| 100.0 * (r.w * r.h) as f64 / (img.width * img.height) as f64));
        }
    }

    /// Real data, read-only: `DARKFIELD_M101_MASTERS=<batch masters dir> cargo test --release --lib -- --ignored realdata_p02_combine --nocapture`
    #[test]
    #[ignore]
    fn realdata_p02_combine_crop_m101() {
        let Ok(d) = std::env::var("DARKFIELD_M101_MASTERS") else { eprintln!("set DARKFIELD_M101_MASTERS; skipped"); return };
        let l = |f: &str| crate::io::load(&std::path::Path::new(&d).join(format!("MasterLight_M_101_{f}_300s_g90.xisf"))).unwrap();
        let (r, g, b, ha) = (l("Red"), l("Green"), l("Blue"), l("Ha"));
        for h in [None, Some((&ha, 0.5))] {
            let t = std::time::Instant::now();
            let (o, log) = combine(&r, &g, &b, h).unwrap();
            eprintln!("{}×{} → {}×{} ({:.2} % kept) in {:?}; {log:?}", r.width, r.height, o.width, o.height,
                      100.0 * (o.width * o.height) as f64 / (r.width * r.height) as f64, t.elapsed());
            assert!(crate::geometry::auto_crop_bounds_edge(&o).is_none(), "edge no-data left inside the crop");
            eprintln!("  auto_crop_bounds of the result: {:?}", crate::geometry::auto_crop_bounds(&o));
        }
    }
}
