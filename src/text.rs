//! Text and leader burn-in (#44) with `ab_glyph`. Font: Ubuntu Light as bundled by egui (Ubuntu Font Licence, assets/fonts/UFL.txt).
use crate::Image;
use ab_glyph::{Font, FontRef, ScaleFont, point};
use std::sync::OnceLock;

fn font() -> &'static FontRef<'static> {
    static F: OnceLock<FontRef<'static>> = OnceLock::new();
    F.get_or_init(|| FontRef::try_from_slice(include_bytes!("../assets/fonts/Ubuntu-Light.ttf")).expect("bundled font"))
}

/// Rasterise `text` with its top-left at (0,0): (width, height, coverage samples (x, y, cov 0..1)).
pub fn layout(text: &str, px: f32) -> (f32, f32, Vec<(f32, f32, f32)>) {
    let sf = font().as_scaled(px.clamp(1.0, 2000.0));
    let (mut x, mut prev, mut out) = (0.0f32, None, vec![]);
    for ch in text.chars().filter(|c| !c.is_control()) {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(sf.scale(), point(x, sf.ascent()));
        if let Some(o) = font().outline_glyph(g) {
            let b = o.px_bounds();
            o.draw(|gx, gy, c| out.push((b.min.x + gx as f32, b.min.y + gy as f32, c)));
        }
        x += sf.h_advance(id);
        prev = Some(id);
    }
    (x, sf.height(), out)
}

/// Alpha-blend `rgba` over `dst` (planar, `ch` channels, 1 or 3+) at pixel (x,y) with extra coverage `cov`.
fn blend(dst: &mut [f32], w: usize, h: usize, ch: usize, x: i64, y: i64, rgba: [f32; 4], cov: f32) {
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        return;
    }
    let a = (rgba[3] * cov).clamp(0.0, 1.0);
    let i = y as usize * w + x as usize;
    for c in 0..ch {
        let v = &mut dst[c * w * h + i];
        let src = if ch == 1 { (rgba[0] + rgba[1] + rgba[2]) / 3.0 } else { rgba[c.min(2)] };
        *v += (src - *v) * a;
    }
}

/// Draw text with its top-left at `at` (sub-pixel). `rgba` in 0..1.
pub fn draw(dst: &mut [f32], w: usize, h: usize, ch: usize, text: &str, at: (f32, f32), px: f32, rgba: [f32; 4]) {
    let (_, _, cov) = layout(text, px);
    let (ox, oy) = (at.0.floor(), at.1.floor());
    // sub-pixel offset is dropped: glyph rasterisation is already anti-aliased. ponytail: integer origin; add bilinear shift if kerning jitter shows
    for (x, y, c) in cov {
        blend(dst, w, h, ch, (x + ox) as i64, (y + oy) as i64, rgba, c);
    }
}

/// Anti-aliased 1-px line (distance-to-segment coverage).
fn line(dst: &mut [f32], w: usize, h: usize, ch: usize, a: (f32, f32), b: (f32, f32), rgba: [f32; 4]) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = (dx * dx + dy * dy).max(1e-6);
    let (x0, x1) = ((a.0.min(b.0) - 2.0).floor().max(0.0) as i64, (a.0.max(b.0) + 2.0).ceil().min(w as f32 - 1.0) as i64);
    let (y0, y1) = ((a.1.min(b.1) - 2.0).floor().max(0.0) as i64, (a.1.max(b.1) + 2.0).ceil().min(h as f32 - 1.0) as i64);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
            let t = ((px * dx + py * dy) / l2).clamp(0.0, 1.0);
            let d = ((px - t * dx).powi(2) + (py - t * dy).powi(2)).sqrt();
            let c = (1.0 - (d - 0.5)).clamp(0.0, 1.0);
            if c > 0.0 {
                blend(dst, w, h, ch, x, y, rgba, c);
            }
        }
    }
}

/// Burn `text` (top-left at `at`) with an optional leader to a point, size `px`, colour+opacity `rgba`, optional 1-px black shadow at (+1,+1).
/// Mono images become RGB only when the colour is not grey. Input is not modified.
pub fn burn(img: &Image, text: &str, at: (f32, f32), leader: Option<(f32, f32)>, px: f32, rgba: [u8; 4], shadow: bool) -> Result<Image, String> {
    if img.width == 0 || img.height == 0 || img.channels == 0 {
        return Err("empty image".into());
    }
    if !(px.is_finite() && px > 0.0) || !at.0.is_finite() || !at.1.is_finite() || leader.is_some_and(|l| !l.0.is_finite() || !l.1.is_finite()) {
        return Err("invalid text size or position".into());
    }
    let mut out = img.clone();
    let (w, h) = (out.width, out.height);
    if out.channels == 1 && !(rgba[0] == rgba[1] && rgba[1] == rgba[2]) {
        let p = out.data.clone();
        out.data = [p.clone(), p.clone(), p].concat();
        out.channels = 3;
    }
    let ch = out.channels;
    let col = [rgba[0] as f32 / 255.0, rgba[1] as f32 / 255.0, rgba[2] as f32 / 255.0, rgba[3] as f32 / 255.0];
    let blk = [0.0, 0.0, 0.0, col[3]];
    let (tw, th, _) = layout(text, px);
    let (bx0, by0, bx1, by1) = (at.0, at.1, at.0 + tw, at.1 + th);
    // leader starts at the midpoint of the box edge nearest the target
    let seg = leader.map(|p| {
        let cands = [((bx0 + bx1) / 2.0, by0), ((bx0 + bx1) / 2.0, by1), (bx0, (by0 + by1) / 2.0), (bx1, (by0 + by1) / 2.0)];
        let s = cands.into_iter().min_by(|a, b| ((a.0 - p.0).hypot(a.1 - p.1)).total_cmp(&(b.0 - p.0).hypot(b.1 - p.1))).unwrap();
        (s, p)
    });
    let d = &mut out.data;
    if shadow {
        if let Some((s, p)) = seg {
            line(d, w, h, ch, (s.0 + 1.0, s.1 + 1.0), (p.0 + 1.0, p.1 + 1.0), blk);
        }
        draw(d, w, h, ch, text, (at.0 + 1.0, at.1 + 1.0), px, blk);
    }
    if let Some((s, p)) = seg {
        line(d, w, h, ch, s, p, col);
    }
    draw(d, w, h, ch, text, at, px, col);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn black(w: usize, h: usize, ch: usize) -> Image {
        Image::new(w, h, ch)
    }
    fn bbox(img: &Image, thr: f32) -> Option<(usize, usize, usize, usize)> {
        let mut b: Option<(usize, usize, usize, usize)> = None;
        for y in 0..img.height {
            for x in 0..img.width {
                if img.data[y * img.width + x] > thr {
                    b = Some(b.map_or((x, y, x, y), |q| (q.0.min(x), q.1.min(y), q.2.max(x), q.3.max(y))));
                }
            }
        }
        b
    }

    #[test]
    fn layout_scales_with_size_and_handles_empty() {
        let (w1, h1, c1) = layout("Hello", 12.0);
        let (w2, h2, _) = layout("Hello", 24.0);
        assert!(w1 > 10.0 && !c1.is_empty());
        assert!((w2 / w1 - 2.0).abs() < 0.1 && (h2 / h1 - 2.0).abs() < 0.1);
        assert_eq!(layout("", 12.0).2.len(), 0);
    }

    #[test]
    fn burn_anchor_is_top_left_and_input_untouched() {
        let img = black(256, 256, 1);
        let out = burn(&img, "X", (100.0, 100.0), None, 12.0, [255; 4], false).unwrap();
        let b = bbox(&out, 0.0).unwrap();
        assert!(b.0 >= 100 && b.1 >= 100 && b.2 < 112 && b.3 < 116, "{b:?}");
        assert!(img.data.iter().all(|&v| v == 0.0));
        assert_eq!(out.channels, 1);
    }

    #[test]
    fn burn_shadow_and_opacity() {
        let mut img = black(64, 64, 1);
        img.data.iter_mut().for_each(|v| *v = 0.5);
        let full = burn(&img, "I", (10.0, 10.0), None, 20.0, [255, 255, 255, 255], false).unwrap();
        let half = burn(&img, "I", (10.0, 10.0), None, 20.0, [255, 255, 255, 128], false).unwrap();
        let i = (0..full.data.len()).max_by(|&a, &b| full.data[a].total_cmp(&full.data[b])).unwrap();
        assert!(full.data[i] > 0.7, "{}", full.data[i]);
        let want = 0.5 + (full.data[i] - 0.5) * 128.0 / 255.0;
        assert!((half.data[i] - want).abs() < 1.0 / 255.0, "{} vs {want}", half.data[i]);
        // shadow: black pixels at (+1,+1) of the ink, on a white background
        let mut wht = black(64, 64, 1);
        wht.data.iter_mut().for_each(|v| *v = 1.0);
        let sh = burn(&wht, "I", (10.0, 10.0), None, 20.0, [255, 255, 255, 255], true).unwrap();
        assert!(sh.data.iter().any(|&v| v < 0.6), "shadow darkens the background");
    }

    #[test]
    fn burn_colour_promotes_mono_and_grey_keeps_it() {
        let img = black(32, 32, 1);
        let c = burn(&img, "A", (2.0, 2.0), None, 16.0, [255, 0, 0, 255], false).unwrap();
        assert_eq!(c.channels, 3);
        assert!(c.plane(0).iter().any(|&v| v > 0.9) && c.plane(1).iter().all(|&v| v == 0.0));
    }

    #[test]
    fn leader_draws_to_target_and_edge_cases_dont_panic() {
        let img = black(100, 100, 3);
        let out = burn(&img, "Hi", (10.0, 10.0), Some((80.0, 80.0)), 12.0, [255; 4], true).unwrap();
        assert!(out.plane(0)[80 * 100 + 80] > 0.3);
        assert!(burn(&black(1, 1, 3), "x", (0.0, 0.0), Some((5.0, 5.0)), 12.0, [255; 4], true).is_ok());
        assert!(burn(&img, "x", (-50.0, 500.0), None, 12.0, [255; 4], false).is_ok());
        assert!(burn(&img, "", (1.0, 1.0), None, 12.0, [255; 4], true).is_ok());
        assert!(burn(&img, "x", (f32::NAN, 0.0), None, 12.0, [255; 4], false).is_err());
        assert!(burn(&img, "x", (0.0, 0.0), None, 0.0, [255; 4], false).is_err());
        assert!(burn(&Image::new(0, 0, 1), "x", (0.0, 0.0), None, 12.0, [255; 4], false).is_err());
    }
}
