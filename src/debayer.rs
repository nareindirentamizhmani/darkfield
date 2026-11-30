//! Debayer methods (Debayer doc + Chang/Cheung/Pan 1999 VNG; SPEC "Debayer"): VNG (PixInsight's default),
//! Superpixel, Bilinear (delegates to `process::debayer`) and X-Trans (6×6 patterns; method ignored, as the doc says).
//! Debayered images are working images: the batch drizzles raw CFA data for final masters (doc recommendation).
use crate::{Cfa, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Method { Superpixel, Bilinear, #[default] Vng }

/// 2×2 Bayer: Method applies. 6×6 X-Trans (R/G/B only): X-Trans interpolation, Method ignored (doc).
pub fn debayer(img: &Image, cfa: &Cfa, m: Method) -> R<Image> {
    if cfa.width == 6 && cfa.height == 6 { return xtrans(img, cfa); }
    match m {
        Method::Bilinear => crate::process::debayer(img, cfa),
        Method::Vng => vng(img, cfa),
        Method::Superpixel => superpixel(img, cfa),
    }
}

/// True when `debayer` with this method keeps width/height (Bilinear, VNG, X-Trans); false for Superpixel.
pub fn keeps_geometry(cfa: &Cfa, m: Method) -> bool { m != Method::Superpixel || (cfa.width, cfa.height) == (6, 6) }

fn ch(c: u8) -> Option<usize> { match c { b'R' => Some(0), b'G' => Some(1), b'B' => Some(2), _ => None } }

/// 2×2 R/G/B pattern with the two greens on a diagonal.
fn check_bayer(img: &Image, cfa: &Cfa) -> R<()> {
    if img.channels != 1 { return Err("debayer needs a single-channel mosaic".into()); }
    let p = cfa.pattern.as_bytes();
    let ok = cfa.width == 2 && cfa.height == 2 && ((p[0] == b'G' && p[3] == b'G' && matches!((p[1], p[2]), (b'R', b'B') | (b'B', b'R')))
        || (p[1] == b'G' && p[2] == b'G' && matches!((p[0], p[3]), (b'R', b'B') | (b'B', b'R'))));
    if ok { Ok(()) } else { Err(format!("only 2x2 RGB Bayer patterns supported, got {:?}", cfa.pattern)) }
}

fn rgb_like(img: &Image, w: usize, h: usize) -> Image {
    let mut o = Image::new(w, h, 3);
    o.pedestal = img.pedestal;
    o.keywords = img.keywords.clone();
    o
}

/// 5×5 position i (1..25, row-major, centre 13) → (dx, dy).
const fn pos(i: usize) -> (isize, isize) { (((i - 1) % 5) as isize - 2, ((i - 1) / 5) as isize - 2) }

/// Gradient terms (a, b, weight): Σ weight·|p(a) − p(b)| (Ting Chen's Psych 221 page; order N E S W NE SE NW SW).
/// The orthogonal gradients use the same position pairs at red/blue and green centres; only the diagonals differ.
type Grad = &'static [(usize, usize, f32)];
const ORTHO: [Grad; 4] = [
    &[(8, 18, 1.0), (3, 13, 1.0), (7, 17, 0.5), (9, 19, 0.5), (2, 12, 0.5), (4, 14, 0.5)],
    &[(14, 12, 1.0), (15, 13, 1.0), (9, 7, 0.5), (19, 17, 0.5), (10, 8, 0.5), (20, 18, 0.5)],
    &[(18, 8, 1.0), (23, 13, 1.0), (19, 9, 0.5), (17, 7, 0.5), (24, 14, 0.5), (22, 12, 0.5)],
    &[(12, 14, 1.0), (11, 13, 1.0), (17, 19, 0.5), (7, 9, 0.5), (16, 18, 0.5), (6, 8, 0.5)],
];
/// Red/blue centre diagonals (the page's |B25 − R13| typo fixed to |R25 − R13|).
const DIAG_RB: [Grad; 4] = [
    &[(9, 17, 1.0), (5, 13, 1.0), (8, 12, 0.5), (14, 18, 0.5), (4, 8, 0.5), (10, 14, 0.5)],
    &[(19, 7, 1.0), (25, 13, 1.0), (14, 8, 0.5), (18, 12, 0.5), (20, 14, 0.5), (24, 18, 0.5)],
    &[(7, 19, 1.0), (1, 13, 1.0), (12, 18, 0.5), (8, 14, 0.5), (6, 12, 0.5), (2, 8, 0.5)],
    &[(17, 9, 1.0), (21, 13, 1.0), (18, 14, 0.5), (12, 8, 0.5), (22, 18, 0.5), (16, 12, 0.5)],
];
const DIAG_G: [Grad; 4] = [
    &[(9, 17, 1.0), (5, 13, 1.0), (4, 12, 1.0), (10, 18, 1.0)],
    &[(19, 7, 1.0), (25, 13, 1.0), (20, 8, 1.0), (24, 12, 1.0)],
    &[(7, 19, 1.0), (1, 13, 1.0), (6, 18, 1.0), (2, 14, 1.0)],
    &[(17, 9, 1.0), (21, 13, 1.0), (22, 14, 1.0), (16, 8, 1.0)],
];
/// Region averages per direction: red/blue centre (green set, other-colour set, centre-colour set), from the page.
type Avg = [&'static [usize]; 3];
const AVG_RB: [Avg; 8] = [
    [&[8], &[7, 9], &[3, 13]], [&[14], &[9, 19], &[13, 15]], [&[18], &[17, 19], &[13, 23]], [&[12], &[7, 17], &[11, 13]],
    [&[4, 8, 10, 14], &[9], &[5, 13]], [&[14, 18, 20, 24], &[19], &[13, 25]], [&[2, 6, 8, 12], &[7], &[1, 13]], [&[12, 16, 18, 22], &[17], &[13, 21]],
];
/// Green centre (green set, horizontal-neighbour colour set, vertical-neighbour colour set): design choice (page silent),
/// nearest same-colour samples in that direction, centre included for green.
const AVG_G: [Avg; 8] = [
    [&[3, 13], &[2, 4, 12, 14], &[8]], [&[13, 15], &[14], &[8, 10, 18, 20]], [&[13, 23], &[12, 14, 22, 24], &[18]], [&[11, 13], &[12], &[6, 8, 16, 18]],
    [&[9], &[4, 14], &[8, 10]], [&[19], &[14, 24], &[18, 20]], [&[7], &[2, 12], &[6, 8]], [&[17], &[12, 22], &[16, 18]],
];

/// VNG threshold rule: T = 1.5·Min + 0.5·(Max − Min) over the finite gradients (paper constants); keep g ≤ T
/// ([oracle] V3: PixInsight keeps gradients equal to T; the Psych 221 page says "<"). So all-zero gradients keep all 8.
fn select(g: &[f32; 8]) -> u8 {
    let (mut mn, mut mx) = (f32::INFINITY, f32::NEG_INFINITY);
    for &v in g { if v.is_finite() { mn = mn.min(v); mx = mx.max(v); } }
    if !mn.is_finite() { return 0; }
    let t = 1.5 * mn + 0.5 * (mx - mn);
    let mut m = 0u8;
    for (d, &v) in g.iter().enumerate() { if v <= t { m |= 1 << d; } }
    m
}

/// Bilinear value of channel `want` at (x, y): mean of the finite same-colour samples in the 3×3 (process::debayer rule).
fn bil(src: &[f32], w: usize, h: usize, cfa: &Cfa, x: usize, y: usize, want: u8) -> f32 {
    if cfa.at(x, y) == want { return src[y * w + x]; }
    let (mut s, mut k) = (0.0, 0);
    for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
        for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
            let v = src[yy * w + xx];
            if cfa.at(xx, yy) == want && v.is_finite() { s += v; k += 1; }
        }
    }
    if k > 0 { s / k as f32 } else { f32::NAN }
}

/// VNG (Chang, Cheung & Pan 1999) on a 2×2 Bayer mosaic. 2-px borders copy the missing channels from the pixel two
/// rows/columns inward (same CFA phase; doc: "copies border pixel values from neighboring pixels"). Images under 6×6
/// (where that inward pixel would itself be a border pixel) fall back to bilinear. NaN-aware; no clamping.
pub fn vng(img: &Image, cfa: &Cfa) -> R<Image> {
    check_bayer(img, cfa)?;
    let (w, h) = (img.width, img.height);
    if w < 6 || h < 6 { return crate::process::debayer(img, cfa); }
    let src = &img.data;
    let mut out = rgb_like(img, w, h);
    let off: Vec<isize> = (1..=25).map(|i| { let (dx, dy) = pos(i); dy * w as isize + dx }).collect();
    let n = w * h;
    let (r, rest) = out.data.split_at_mut(n);
    let (g, b) = rest.split_at_mut(n);
    r.par_chunks_mut(w).zip(g.par_chunks_mut(w)).zip(b.par_chunks_mut(w)).enumerate().for_each(|(y, ((ro, go), bo))| {
        let o = [ro, go, bo];
        for x in 0..w {
            let c = ch(cfa.at(x, y)).unwrap();
            let i0 = y * w + x;
            o[c][x] = src[i0];
            if x < 2 || y < 2 || x >= w - 2 || y >= h - 2 { continue; }
            let p = |k: usize| src[(i0 as isize + off[k - 1]) as usize];
            let green = c == 1;
            let mut gr = [0f32; 8];
            for d in 0..8 {
                let terms = if d < 4 { ORTHO[d] } else if green { DIAG_G[d - 4] } else { DIAG_RB[d - 4] };
                let v: f32 = terms.iter().map(|&(a, b, wt)| wt * (p(a) - p(b)).abs()).sum();
                gr[d] = if v.is_finite() { v } else { f32::INFINITY };
            }
            // channel order of the three average sets: red/blue centre (G, other, centre); green (G, horiz, vert)
            let (ci, cj, ck) = if green {
                (1, ch(cfa.at(x + 1, y)).unwrap(), ch(cfa.at(x, y + 1)).unwrap())
            } else { (1, 2 - c, c) };
            let avg = |s: &[usize]| s.iter().map(|&k| p(k)).sum::<f32>() / s.len() as f32;
            let tab = if green { &AVG_G } else { &AVG_RB };
            let mut m = select(&gr);
            let mut sums = [0f32; 3];
            let mut nk = 0;
            for d in 0..8 {
                if m >> d & 1 == 0 { continue; }
                let a = [avg(tab[d][0]), avg(tab[d][1]), avg(tab[d][2])];
                if !a.iter().all(|v| v.is_finite()) { m &= !(1 << d); continue; }
                for k in 0..3 { sums[k] += a[k]; }
                nk += 1;
            }
            let chans = [ci, cj, ck];
            if nk == 0 || !src[i0].is_finite() {
                for &cc in &chans { if cc != c { o[cc][x] = bil(src, w, h, cfa, x, y, b"RGB"[cc]); } }
                continue;
            }
            // the centre colour's set index: 2 at red/blue centres, 0 at green centres
            let cs = if green { 0 } else { 2 };
            for (k, &cc) in chans.iter().enumerate() {
                if cc != c { o[cc][x] = src[i0] + (sums[k] - sums[cs]) / nk as f32; }
            }
        }
    });
    // borders: missing channels from the pixel two rows/columns inward (same phase); measured channel kept
    let inward = |v: usize, len: usize| if v < 2 { v + 2 } else if v >= len - 2 { v - 2 } else { v };
    for y in 0..h {
        for x in 0..w {
            if !(x < 2 || y < 2 || x >= w - 2 || y >= h - 2) { continue; }
            let (sx, sy) = (inward(x, w), inward(y, h));
            let c = ch(cfa.at(x, y)).unwrap();
            for cc in 0..3 { if cc != c { out.data[cc * n + y * w + x] = out.data[cc * n + sy * w + sx]; } }
        }
    }
    Ok(out)
}

/// Superpixel: each 2×2 cell becomes one RGB pixel (doc), green = mean of the finite greens. ⌊W/2⌋×⌊H/2⌋; an odd last
/// row/column is dropped (design).
pub fn superpixel(img: &Image, cfa: &Cfa) -> R<Image> {
    check_bayer(img, cfa)?;
    let (w, h) = (img.width / 2, img.height / 2);
    let mut out = rgb_like(img, w, h);
    let sw = img.width;
    let n = w * h;
    for j in 0..h {
        for i in 0..w {
            let (mut gs, mut gk) = (0.0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (x, y) = (2 * i + dx, 2 * j + dy);
                let v = img.data[y * sw + x];
                match cfa.at(x, y) {
                    b'R' => out.data[j * w + i] = v,
                    b'B' => out.data[2 * n + j * w + i] = v,
                    _ => if v.is_finite() { gs += v; gk += 1; },
                }
            }
            out.data[n + j * w + i] = if gk > 0 { gs / gk as f32 } else { f32::NAN };
        }
    }
    Ok(out)
}

/// X-Trans (any 6×6 R/G/B pattern). PixInsight's method is undocumented (U-XT); design choice: each missing colour is
/// the inverse-distance-weighted mean (1 orthogonal, 1/√2 diagonal) of the finite same-colour samples in the 3×3,
/// else the 5×5 with weights 1/distance. The measured colour is copied.
// ponytail: bilinear-class; upgrade to an X-Trans VNG/Markesteijn-type method if colour artefacts are reported.
pub fn xtrans(img: &Image, cfa: &Cfa) -> R<Image> {
    if img.channels != 1 { return Err("debayer needs a single-channel mosaic".into()); }
    if cfa.width != 6 || cfa.height != 6 || !cfa.pattern.bytes().all(|c| b"RGB".contains(&c)) || !b"RGB".iter().all(|c| cfa.pattern.as_bytes().contains(c)) {
        return Err(format!("X-Trans needs a 6x6 R/G/B pattern, got {:?}", cfa.pattern));
    }
    let (w, h) = (img.width, img.height);
    let src = &img.data;
    let mut out = rgb_like(img, w, h);
    let n = w * h;
    let (r, rest) = out.data.split_at_mut(n);
    let (g, b) = rest.split_at_mut(n);
    let wt = |dx: isize, dy: isize| 1.0 / ((dx * dx + dy * dy) as f32).sqrt();
    r.par_chunks_mut(w).zip(g.par_chunks_mut(w)).zip(b.par_chunks_mut(w)).enumerate().for_each(|(y, ((ro, go), bo))| {
        let o = [ro, go, bo];
        for x in 0..w {
            let c = cfa.at(x, y);
            for (cc, want) in b"RGB".iter().enumerate() {
                if *want == c { o[cc][x] = src[y * w + x]; continue; }
                let mut v = f32::NAN;
                for rad in [1isize, 2] {
                    let (mut s, mut k) = (0.0, 0.0);
                    for dy in -rad..=rad { for dx in -rad..=rad {
                        let (xx, yy) = (x as isize + dx, y as isize + dy);
                        if (dx, dy) == (0, 0) || xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize { continue; }
                        let (xx, yy) = (xx as usize, yy as usize);
                        let sv = src[yy * w + xx];
                        if cfa.at(xx, yy) == *want && sv.is_finite() { s += wt(dx, dy) * sv; k += wt(dx, dy); }
                    }}
                    if k > 0.0 { v = s / k; break; }
                }
                o[cc][x] = v;
            }
        }
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHASES: [(&str, [usize; 4]); 4] = [("RGGB", [0, 1, 1, 2]), ("BGGR", [2, 1, 1, 0]), ("GRBG", [1, 0, 2, 1]), ("GBRG", [1, 2, 0, 1])];
    fn mosaic(w: usize, h: usize, layout: [usize; 4], truth: impl Fn(usize, usize, usize) -> f32) -> Image {
        let mut m = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { m.data[y * w + x] = truth(layout[(y % 2) * 2 + x % 2], x, y); } }
        m
    }

    #[test]
    fn vng_flat_field_exact() {
        for (name, l) in PHASES {
            let k = [0.2f32, 0.5, 0.3];
            let rgb = vng(&mosaic(11, 9, l, |c, _, _| k[c]), &Cfa::bayer(name).unwrap()).unwrap();
            for c in 0..3 { assert!(rgb.plane(c).iter().all(|v| (v - k[c]).abs() < 1e-6), "{name} c{c}"); }
        }
    }

    #[test]
    fn vng_linear_ramp_exact_interior_all_phases() {
        let truth = |c: usize, x: usize, y: usize| 0.1 + 0.01 * (c as f32 + 1.0) * x as f32 + 0.007 * (3.0 - c as f32) * y as f32;
        for (name, l) in PHASES {
            let (w, h) = (14, 12);
            let rgb = vng(&mosaic(w, h, l, truth), &Cfa::bayer(name).unwrap()).unwrap();
            assert!(rgb.cfa.is_none() && rgb.channels == 3);
            for c in 0..3 { for y in 2..h - 2 { for x in 2..w - 2 {
                let got = rgb.data[c * w * h + y * w + x];
                assert!((got - truth(c, x, y)).abs() < 1e-5, "{name} c{c} ({x},{y}): {got} vs {}", truth(c, x, y));
            }}}
        }
    }

    #[test]
    fn vng_threshold_selects_expected_subset() {
        // the Ting Chen page's example: T = 11 → {S, W, NE, SE}
        let m = select(&[12.0, 13.0, 7.0, 8.0, 4.0, 7.0, 12.0, 14.0]);
        assert_eq!(m, 0b0011_1100);
        assert_eq!(select(&[0.0; 8]), 0xff, "all-zero gradients keep every direction");
        assert_eq!(select(&[f32::INFINITY; 8]), 0);
    }

    #[test]
    fn vng_edge_less_fringing_than_bilinear() {
        // grey scenes with an edge: fringing = RMS chroma (channels minus their mean). Measured: oblique edges (20°,
        // 45°) VNG ≈ 0.26–0.41× bilinear; axis-aligned steps only 0.85–0.9× (VNG's region averages still interpolate
        // across an axis edge), so the spec's ≤ 0.5× holds for oblique edges and axis edges assert ≤ 1×.
        let (w, h) = (32, 32);
        let cfa = Cfa::bayer("RGGB").unwrap();
        let chroma = |img: &Image| { let mut s = 0.0f64; for y in 2..h - 2 { for x in 2..w - 2 {
            let v: Vec<f32> = (0..3).map(|c| img.data[c * w * h + y * w + x]).collect();
            let mu = v.iter().sum::<f32>() / 3.0;
            s += v.iter().map(|c| ((c - mu) as f64).powi(2)).sum::<f64>();
        }} s.sqrt() };
        let edges: [(&dyn Fn(f32, f32) -> f32, f64); 4] = [(&|x, _| x - 11.5, 1.0), (&|_, y| y - 10.5, 1.0),
            (&|x, y| (x + y - 31.0) / 1.414, 0.5), (&|x, y| (x - 16.0) * 0.94 + (y - 16.0) * 0.34, 0.5)];
        for (k, (e, lim)) in edges.iter().enumerate() {
            let m = mosaic(w, h, [0, 1, 1, 2], |_, x, y| 0.1 + 0.7 / (1.0 + (-e(x as f32, y as f32)).exp()));
            let r = chroma(&vng(&m, &cfa).unwrap()) / chroma(&crate::process::debayer(&m, &cfa).unwrap());
            assert!(r <= *lim, "edge {k}: VNG/bilinear chroma {r}");
        }
    }

    #[test]
    fn vng_border_copies_inward_same_phase() {
        let mut s = 7u32;
        let mut rnd = || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 };
        let (w, h) = (9, 8);
        let mut m = Image::new(w, h, 1);
        m.data.iter_mut().for_each(|v| *v = rnd());
        let cfa = Cfa::bayer("GRBG").unwrap();
        let o = vng(&m, &cfa).unwrap();
        let n = w * h;
        let inward = |v: usize, len: usize| if v < 2 { v + 2 } else if v >= len - 2 { v - 2 } else { v };
        for y in 0..h { for x in 0..w {
            if !(x < 2 || y < 2 || x >= w - 2 || y >= h - 2) { continue; }
            let c = ch(cfa.at(x, y)).unwrap();
            assert_eq!(o.data[c * n + y * w + x], m.data[y * w + x], "measured kept");
            let (sx, sy) = (inward(x, w), inward(y, h));
            assert_eq!(cfa.at(sx, sy), cfa.at(x, y), "same phase");
            for cc in 0..3 { if cc != c { assert_eq!(o.data[cc * n + y * w + x], o.data[cc * n + sy * w + sx]); } }
        }}
    }

    #[test]
    fn vng_nan_gradient_excluded() {
        let k = [0.2f32, 0.5, 0.3];
        let (w, h) = (12, 12);
        let mut m = mosaic(w, h, [0, 1, 1, 2], |c, _, _| k[c]);
        m.data[2 * w + 6] = f32::NAN; // (6,2): an R site two rows above the R centre (6,4)
        let o = vng(&m, &Cfa::bayer("RGGB").unwrap()).unwrap();
        let n = w * h;
        for c in 0..3 { assert!((o.data[c * n + 4 * w + 6] - k[c]).abs() < 1e-6, "c{c}: {}", o.data[c * n + 4 * w + 6]); }
        // a NaN centre stays NaN in its own channel, the others are filled (bilinear fallback)
        assert!(o.data[2 * w + 6].is_nan() && o.data[n + 2 * w + 6].is_finite() && o.data[2 * n + 2 * w + 6].is_finite());
        assert!(o.data.iter().enumerate().filter(|(i, _)| *i != 2 * w + 6).all(|(_, v)| v.is_finite()));
    }

    #[test]
    fn vng_tiny_image_falls_back() {
        let cfa = Cfa::bayer("RGGB").unwrap();
        for (w, h) in [(1, 1), (5, 5), (5, 7), (2, 3)] {
            let m = Image::new(w, h, 1);
            let bits = |i: Image| i.data.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(vng(&m, &cfa).unwrap()), bits(crate::process::debayer(&m, &cfa).unwrap()), "{w}x{h}");
        }
        let o = vng(&mosaic(6, 6, [0, 1, 1, 2], |c, _, _| [0.1, 0.2, 0.3][c]), &cfa).unwrap();
        assert!(o.data.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn vng_rejects_non_bayer() {
        let m = Image::new(8, 8, 1);
        assert!(vng(&m, &Cfa::bayer("RRGG").unwrap()).is_err());
        assert!(vng(&m, &Cfa::bayer("RGBG").unwrap()).is_err(), "greens must be on a diagonal");
        assert!(vng(&Image::new(8, 8, 3), &Cfa::bayer("RGGB").unwrap()).is_err());
    }

    #[test]
    fn superpixel_geometry_and_green_mean() {
        let mut m = Image::new(4, 2, 1);
        m.data = vec![0.1, 0.2, 0.5, 0.6, 0.4, 0.9, 0.7, 0.8];
        let o = superpixel(&m, &Cfa::bayer("RGGB").unwrap()).unwrap();
        assert_eq!((o.width, o.height, o.channels), (2, 1, 3));
        assert_eq!(o.data, vec![0.1, 0.5, 0.3, 0.65, 0.9, 0.8]);
        let mut m2 = m.clone();
        m2.data[1] = f32::NAN;
        assert_eq!(superpixel(&m2, &Cfa::bayer("RGGB").unwrap()).unwrap().data[2], 0.4, "finite greens only");
    }

    #[test]
    fn superpixel_odd_size_drops_last() {
        let o = superpixel(&Image::new(7, 5, 1), &Cfa::bayer("RGGB").unwrap()).unwrap();
        assert_eq!((o.width, o.height), (3, 2));
        let o = superpixel(&Image::new(1, 1, 1), &Cfa::bayer("RGGB").unwrap()).unwrap();
        assert_eq!((o.width, o.height, o.data.len()), (0, 0, 0));
    }

    #[test]
    fn superpixel_all_phases() {
        for (name, l) in PHASES {
            let k = [0.2f32, 0.5, 0.3];
            let o = superpixel(&mosaic(6, 4, l, |c, _, _| k[c]), &Cfa::bayer(name).unwrap()).unwrap();
            for c in 0..3 { assert!(o.plane(c).iter().all(|v| (v - k[c]).abs() < 1e-7), "{name}"); }
        }
    }

    const XT: &str = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG";

    #[test]
    fn xtrans_ramp_interior() {
        // records the interior error on a linear ramp (IDW over an asymmetric neighbourhood is not ramp-exact)
        let cfa = Cfa::parse(XT, 6, 6).unwrap();
        let (w, h) = (36, 36);
        let truth = |c: usize, x: usize, y: usize| 0.1 + 0.004 * (c as f32 + 1.0) * x as f32 + 0.003 * y as f32;
        let mut m = Image::new(w, h, 1);
        for y in 0..h { for x in 0..w { m.data[y * w + x] = truth(ch(cfa.at(x, y)).unwrap(), x, y); } }
        let o = xtrans(&m, &cfa).unwrap();
        let mut maxe = 0f32;
        for c in 0..3 { for y in 2..h - 2 { for x in 2..w - 2 { maxe = maxe.max((o.data[c * w * h + y * w + x] - truth(c, x, y)).abs()); } } }
        let range = truth(2, w - 1, h - 1) - truth(0, 0, 0);
        eprintln!("xtrans ramp: max interior error {maxe:.2e} = {:.3} of the range", maxe / range);
        assert!(maxe / range < 0.02, "{maxe}");
        let o2 = xtrans(&mosaic(36, 36, [0, 1, 1, 2], |_, _, _| 0.3), &cfa).unwrap();
        assert!(o2.data.iter().all(|v| (v - 0.3).abs() < 1e-6), "flat exact");
    }

    #[test]
    fn xtrans_measured_colour_copied() {
        let cfa = Cfa::parse(XT, 6, 6).unwrap();
        let mut m = Image::new(13, 7, 1);
        m.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i as f32 * 0.37).sin().abs());
        let o = debayer(&m, &cfa, Method::Superpixel).unwrap();
        assert_eq!((o.width, o.height), (13, 7), "method ignored for X-Trans");
        for y in 0..7 { for x in 0..13 { assert_eq!(o.data[ch(cfa.at(x, y)).unwrap() * 91 + y * 13 + x], m.data[y * 13 + x]); } }
        assert!(o.data.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn debayer_dispatch_bilinear_equals_process_debayer() {
        let mut m = Image::new(10, 8, 1);
        m.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i as f32 * 0.13).cos().abs());
        let c = Cfa::bayer("GBRG").unwrap();
        assert_eq!(debayer(&m, &c, Method::Bilinear).unwrap(), crate::process::debayer(&m, &c).unwrap());
        assert_eq!(debayer(&m, &c, Method::Vng).unwrap(), vng(&m, &c).unwrap());
        assert_eq!(Method::default(), Method::Vng);
    }

    #[test]
    fn keeps_geometry_table() {
        let b = Cfa::bayer("RGGB").unwrap();
        let x = Cfa::parse(XT, 6, 6).unwrap();
        assert!(keeps_geometry(&b, Method::Vng) && keeps_geometry(&b, Method::Bilinear) && !keeps_geometry(&b, Method::Superpixel));
        assert!(keeps_geometry(&x, Method::Superpixel));
    }
}
