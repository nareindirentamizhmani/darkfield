//! Geometry tools: FastRotation, Rotation, Resample, IntegerResample, DynamicCrop, auto-crop of stack edges.
//! Pixel centres at integers; the image centre is ((W−1)/2, (H−1)/2), i.e. W/2 in pixel-corner terms (U4).
//! Every op strips the FITS WCS keywords (RECONCILE row 45): P10 later re-derives them through the `*_transform`
//! OLD→NEW maps below. Interpolating ops refuse CFA mosaics ("debayer first") and clip to [0,1] (doc §5.3).
use crate::edit::Rect;
use crate::interp::{self, Algo, InterpOpts};
use crate::progress::Progress;
use crate::stack::Transform;
use crate::{Cfa, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FastRot { R180, R90Cw, R90Ccw, MirrorH, MirrorV }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResampleSize { Relative { x: f64, y: f64 }, Pixels { w: usize, h: usize, keep: KeepAspect }, Area { pixels: usize } }
/// Which absolute dimension is forced; `Width`/`Height` derive the other from the aspect ratio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeepAspect { Both, Width, Height }

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum BinMode { #[default] Average, Median, Max, Min }

/// DynamicCrop rectangle in absolute source pixels (the GUI converts from relative: cx = centerX·W, w = width·W, as
/// PixInsight does): centre, size, rotation (CCW positive on screen; clockwise = negative) and output scale.
/// Output = round(w·scale_x) × round(h·scale_y). An unrotated, unscaled box crops [⌊cx − w/2⌋, +w) losslessly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropBox { pub cx: f64, pub cy: f64, pub w: f64, pub h: f64, pub angle_deg: f64, pub scale_x: f64, pub scale_y: f64 }

// ---------------- keywords ----------------

/// Linear WCS and SIP keys (FITS WCS papers I/II; SIP convention). Stripped until P10 transforms them.
fn is_wcs_key(k: &str) -> bool {
    let k = k.to_ascii_uppercase();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    ["CTYPE", "CRPIX", "CRVAL", "CDELT", "CROTA", "CUNIT"].iter().any(|p| k.starts_with(p))
        || ["CD", "PC", "A_", "B_", "AP_", "BP_"].iter().any(|p| k.strip_prefix(p).is_some_and(|r| digits(r) || r.ends_with("ORDER")))
}

fn finish(mut out: Image, src: &Image) -> Image {
    out.pedestal = src.pedestal;
    out.keywords = src.keywords.iter().filter(|(k, _)| !is_wcs_key(k)).cloned().collect();
    out
}

fn clip01(img: &mut Image) { img.data.par_iter_mut().for_each(|v| if v.is_finite() { *v = v.clamp(0.0, 1.0) }); }

fn check_img(img: &Image) -> R<()> {
    if img.width == 0 || img.height == 0 || img.channels == 0 || img.data.len() != img.width * img.height * img.channels {
        return Err("empty or malformed image".into());
    }
    Ok(())
}
fn no_cfa(img: &Image) -> R<()> { if img.cfa.is_some() { Err("debayer first: interpolation would mix CFA colours".into()) } else { Ok(()) } }

// ---------------- FastRotation ----------------

/// Output size and OLD pixel for NEW pixel (u, v) of a fast rotation.
fn fast_src(w: usize, h: usize, m: FastRot, u: usize, v: usize) -> (usize, usize) {
    match m {
        FastRot::R180 => (w - 1 - u, h - 1 - v),
        FastRot::R90Cw => (v, h - 1 - u), // the left side becomes the top (doc)
        FastRot::R90Ccw => (w - 1 - v, u),
        FastRot::MirrorH => (w - 1 - u, v),
        FastRot::MirrorV => (u, h - 1 - v),
    }
}
fn fast_dims(w: usize, h: usize, m: FastRot) -> (usize, usize) {
    if matches!(m, FastRot::R90Cw | FastRot::R90Ccw) { (h, w) } else { (w, h) }
}

/// Lossless 90°/180°/mirror. Swaps dimensions for 90°; re-anchors (and transposes) the CFA pattern.
pub fn fast_rotate(img: &Image, m: FastRot) -> Image {
    let (w, h) = (img.width, img.height);
    let (ow, oh) = fast_dims(w, h, m);
    let mut out = Image::new(ow, oh, img.channels);
    if w * h > 0 {
        out.data.par_chunks_mut(ow).enumerate().for_each(|(row, line)| {
            let (c, v) = (row / oh, row % oh);
            let p = img.plane(c);
            for (u, o) in line.iter_mut().enumerate() { let (x, y) = fast_src(w, h, m, u, v); *o = p[y * w + x]; }
        });
    }
    out.cfa = img.cfa.as_ref().map(|c| {
        let (pw, ph) = fast_dims(c.width, c.height, m);
        let pat: String = (0..ph).flat_map(|v| (0..pw).map(move |u| (u, v)))
            .map(|(u, v)| { let (x, y) = fast_src(w, h, m, u, v); c.at(x, y) as char }).collect();
        Cfa::parse(&pat, pw, ph).expect("permuted pattern is valid")
    });
    finish(out, img)
}

/// OLD→NEW pixel map of `fast_rotate`.
pub fn fast_rotate_transform(w: usize, h: usize, m: FastRot) -> Transform {
    let (w1, h1) = (w as f64 - 1.0, h as f64 - 1.0);
    let t = match m {
        FastRot::R180 => [-1.0, 0.0, w1, 0.0, -1.0, h1],
        FastRot::R90Cw => [0.0, -1.0, h1, 1.0, 0.0, 0.0],
        FastRot::R90Ccw => [0.0, 1.0, 0.0, -1.0, 0.0, w1],
        FastRot::MirrorH => [-1.0, 0.0, w1, 0.0, 1.0, 0.0],
        FastRot::MirrorV => [1.0, 0.0, 0.0, 0.0, -1.0, h1],
    };
    affine(t)
}

fn affine(t: [f64; 6]) -> Transform { Transform { h: [t[0], t[1], t[2], t[3], t[4], t[5], 0.0, 0.0, 1.0] } }

// ---------------- Rotation ----------------

fn exact_quarter(angle_deg: f64) -> Option<i64> {
    let q = angle_deg / 90.0;
    ((q - q.round()).abs() < 1e-9).then(|| (q.round() as i64).rem_euclid(4))
}

/// Canvas of the rotated image (U2 [oracle], 8/8 sizes): round((W−1)|cos θ| + (H−1)|sin θ|) + 1, i.e. the rotated
/// pixel-centre extent plus one pixel (the corner half-pixels may be trimmed).
fn rotated_canvas(w: usize, h: usize, th: f64) -> (usize, usize) {
    let (c, s) = (th.cos().abs(), th.sin().abs());
    let (w1, h1) = (w as f64 - 1.0, h as f64 - 1.0);
    ((w1 * c + h1 * s).round() as usize + 1, (w1 * s + h1 * c).round() as usize + 1)
}

/// OLD→NEW map of `rotate` and the output size. CCW on screen (y down) is positive unless `clockwise`.
pub fn rotate_transform(w: usize, h: usize, angle_deg: f64, clockwise: bool) -> (Transform, usize, usize) {
    let th = if clockwise { -angle_deg } else { angle_deg }.to_radians();
    let (ow, oh) = rotated_canvas(w, h, th);
    let (c, s) = (th.cos(), th.sin());
    let (cx, cy) = ((w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0);
    let (ox, oy) = ((ow as f64 - 1.0) / 2.0, (oh as f64 - 1.0) / 2.0);
    // new = R·(old − c) + o, R = [c s; −s c] (CCW with y down)
    (affine([c, s, ox - c * cx - s * cy, -s, c, oy + s * cx - c * cy]), ow, oh)
}

/// Inverse (NEW→OLD) of an affine `Transform`, as a closure for `interp::transform` (whose domain test fills
/// everything outside 0 ≤ x < W, 0 ≤ y < H, as PixInsight does).
fn inverse_map(t: &Transform) -> impl Fn(f64, f64) -> (f64, f64) + Sync {
    let [a, b, c, d, e, f, ..] = t.h;
    let det = a * e - b * d;
    // snap float noise (cos 90° ≈ 6e-17) onto the grid so exact-edge pixels are not filled (design choice; PixInsight
    // fills column 0 of a 90° rotation with optimizeFast off, rung G2)
    let snap = |v: f64| if (v - v.round()).abs() < 1e-9 { v.round() } else { v };
    move |u, v| { let (x, y) = (u - c, v - f); (snap((e * x - b * y) / det), snap((-d * x + a * y) / det)) }
}

/// Rotation about the image centre; the canvas grows so no pixel is lost; uncovered area = `fill`.
/// `optimize_fast`: exact multiples of 90° go through `fast_rotate` (lossless).
pub fn rotate(img: &Image, angle_deg: f64, clockwise: bool, opts: &InterpOpts, optimize_fast: bool, fill: [f32; 3]) -> R<Image> {
    rotate_with(img, angle_deg, clockwise, opts, optimize_fast, fill, Progress::none())
}

pub fn rotate_with(img: &Image, angle_deg: f64, clockwise: bool, opts: &InterpOpts, optimize_fast: bool, fill: [f32; 3],
                   progress: &Progress) -> R<Image> {
    check_img(img)?;
    if !angle_deg.is_finite() { return Err("rotation angle must be finite".into()); }
    let ccw = if clockwise { -angle_deg } else { angle_deg };
    if let Some(q) = exact_quarter(ccw) && (optimize_fast || q == 0) {
        return Ok(match q { 0 => finish(img.clone(), img), 1 => fast_rotate(img, FastRot::R90Ccw), 2 => fast_rotate(img, FastRot::R180), _ => fast_rotate(img, FastRot::R90Cw) });
    }
    no_cfa(img)?;
    let (t, ow, oh) = rotate_transform(img.width, img.height, ccw, false);
    let (algo, rx, ry) = interp::resolve_auto(opts, 1.0, 1.0, true);
    let mut out = interp::transform_with(img, ow, oh, &inverse_map(&t), algo, opts, (rx, ry), Some(fill), progress)?;
    clip01(&mut out);
    Ok(finish(out, img))
}

// ---------------- Resample ----------------

/// Output size (U5: round to nearest, at least 1 px).
pub fn resample_dims(w: usize, h: usize, size: ResampleSize) -> R<(usize, usize)> {
    let r = |v: f64| -> R<usize> {
        if v.is_finite() && v >= 0.5 && v < 1e6 { Ok(v.round() as usize) } else { Err(format!("invalid output size {v}")) }
    };
    let (wf, hf) = (w as f64, h as f64);
    match size {
        ResampleSize::Relative { x, y } => Ok((r(wf * x)?, r(hf * y)?)),
        ResampleSize::Pixels { w: ow, h: oh, keep } => match keep {
            KeepAspect::Both => Ok((r(ow as f64)?, r(oh as f64)?)),
            KeepAspect::Width => Ok((r(ow as f64)?, r(hf * ow as f64 / wf)?)),
            KeepAspect::Height => Ok((r(wf * oh as f64 / hf)?, r(oh as f64)?)),
        },
        ResampleSize::Area { pixels } => { let k = (pixels as f64 / (wf * hf)).sqrt(); Ok((r(wf * k)?, r(hf * k)?)) }
    }
}

/// OLD→NEW map of `resample`: [oracle] PixInsight scales pixel indices from pixel 0 (x′ = x·W′/W), not pixel areas,
/// so the last output columns replicate the edge on enlargement.
pub fn resample_transform(w: usize, h: usize, out_w: usize, out_h: usize) -> Transform {
    affine([out_w as f64 / w as f64, 0.0, 0.0, 0.0, out_h as f64 / h as f64, 0.0])
}

pub fn resample(img: &Image, size: ResampleSize, opts: &InterpOpts) -> R<Image> { resample_with(img, size, opts, Progress::none()) }

pub fn resample_with(img: &Image, size: ResampleSize, opts: &InterpOpts, progress: &Progress) -> R<Image> {
    check_img(img)?;
    let (ow, oh) = resample_dims(img.width, img.height, size)?;
    if (ow, oh) == (img.width, img.height) { return Ok(finish(img.clone(), img)); }
    no_cfa(img)?;
    let t = resample_transform(img.width, img.height, ow, oh);
    let (algo, rx, ry) = interp::resolve_auto(opts, img.width as f64 / ow as f64, img.height as f64 / oh as f64, false);
    // scaled filters need the reduction radius even when chosen explicitly (eq. 16 applies to every cubic filter)
    let mut out = interp::transform_with(img, ow, oh, &inverse_map(&t), algo, opts, (rx, ry), Some([0.0; 3]), progress)?;
    clip01(&mut out);
    Ok(finish(out, img))
}

// ---------------- IntegerResample ----------------

/// Binning (factor −2..−256: ⌊W/n⌋×⌊H/n⌋, partial edge blocks dropped) or pixel replication (2..256).
/// NaN is ignored inside a block; an all-NaN block stays NaN (design choice). Median of an even count = mean of the two
/// middle values (design choice, U6). `gamma`: bin in linear light (sRGB decode/encode).
pub fn integer_resample(img: &Image, factor: i32, mode: BinMode, gamma: bool) -> R<Image> {
    check_img(img)?;
    let n = factor.unsigned_abs() as usize;
    if !(2..=256).contains(&n) { return Err(format!("integer resample factor must be 2–256 or −2…−256, got {factor}")); }
    let (w, h) = (img.width, img.height);
    if factor > 0 {
        let (ow, oh) = (w * n, h * n);
        let mut out = Image::new(ow, oh, img.channels);
        out.data.par_chunks_mut(ow).enumerate().for_each(|(row, line)| {
            let (c, v) = (row / oh, row % oh);
            let src = &img.plane(c)[(v / n) * w..][..w];
            for (u, o) in line.iter_mut().enumerate() { *o = src[u / n]; }
        });
        out.cfa = img.cfa.as_ref().map(|c| {
            let (pw, ph) = (c.width * n, c.height * n);
            let pat: String = (0..ph).flat_map(|y| (0..pw).map(move |x| (x, y))).map(|(x, y)| c.at(x / n, y / n) as char).collect();
            Cfa::parse(&pat, pw, ph).expect("scaled pattern is valid")
        });
        return Ok(finish(out, img));
    }
    if img.cfa.is_some() { return Err("debayer first: binning a CFA mosaic mixes colours".into()); }
    let (ow, oh) = (w / n, h / n);
    if ow == 0 || oh == 0 { return Err(format!("image {w}×{h} is smaller than the {n}× bin")); }
    let mut out = Image::new(ow, oh, img.channels);
    let enc = |v: f32| if gamma { crate::color::srgb_to_linear(v as f64) as f32 } else { v };
    let dec = |v: f32| if gamma && v.is_finite() { crate::color::linear_to_srgb(v as f64) as f32 } else { v };
    out.data.par_chunks_mut(ow).enumerate().for_each(|(row, line)| {
        let (c, v) = (row / oh, row % oh);
        let p = img.plane(c);
        let mut buf = Vec::with_capacity(n * n);
        for (u, o) in line.iter_mut().enumerate() {
            buf.clear();
            for y in v * n..(v + 1) * n { buf.extend(p[y * w + u * n..][..n].iter().map(|&s| enc(s)).filter(|s| !s.is_nan())); }
            *o = dec(if buf.is_empty() { f32::NAN } else {
                match mode {
                    BinMode::Average => (buf.iter().map(|&s| s as f64).sum::<f64>() / buf.len() as f64) as f32,
                    BinMode::Max => buf.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                    BinMode::Min => buf.iter().copied().fold(f32::INFINITY, f32::min),
                    BinMode::Median => {
                        buf.sort_unstable_by(|a, b| a.total_cmp(b));
                        let k = buf.len() / 2;
                        if buf.len() % 2 == 1 { buf[k] } else { 0.5 * (buf[k - 1] + buf[k]) }
                    }
                }
            });
        }
    });
    Ok(finish(out, img))
}

// ---------------- DynamicCrop ----------------

fn crop_dims(b: &CropBox) -> R<(usize, usize)> {
    let ok = |v: f64| v.is_finite() && v > 0.0;
    if !(ok(b.w) && ok(b.h) && ok(b.scale_x) && ok(b.scale_y) && b.cx.is_finite() && b.cy.is_finite() && b.angle_deg.is_finite()) {
        return Err("invalid crop rectangle".into());
    }
    let (w, h) = ((b.w * b.scale_x).round(), (b.h * b.scale_y).round());
    if !(w >= 1.0 && h >= 1.0 && w < 1e6 && h < 1e6) { return Err("crop output size must be 1 px to 1e6 px".into()); }
    Ok((w as usize, h as usize))
}

/// OLD→NEW map of `dynamic_crop`. [oracle, rung D2] With output size (W′, H′) = round(size·scale), PixInsight samples
/// out(u, v) at centre + R(θ)ᵀ·((u − W′/2)/sx, (v − H′/2)/sy) in pixel-centre coords, sx = W′/w, sy = H′/h: the image
/// turns by −θ about the rectangle centre so the rectangle's sides become the result's sides (doc).
pub fn crop_box_transform(b: &CropBox) -> Transform {
    let (ow, oh) = crop_dims(b).unwrap_or((1, 1));
    let th = b.angle_deg.to_radians();
    let (c, s) = (th.cos(), th.sin());
    let (sx, sy) = (ow as f64 / b.w, oh as f64 / b.h);
    // inverse: x = cx + (c·du + s·dv), y = cy + (−s·du + c·dv), du = (u − ow/2)/sx … ⇒ forward below
    let a = [sx * c, -sx * s, sy * s, sy * c];
    let tx = ow as f64 / 2.0 - (a[0] * b.cx + a[1] * b.cy);
    let ty = oh as f64 / 2.0 - (a[2] * b.cx + a[3] * b.cy);
    affine([a[0], a[1], tx, a[2], a[3], ty])
}

pub fn dynamic_crop(img: &Image, b: &CropBox, opts: &InterpOpts, optimize_fast: bool, fill: [f32; 3]) -> R<Image> {
    dynamic_crop_with(img, b, opts, optimize_fast, fill, Progress::none())
}

pub fn dynamic_crop_with(img: &Image, b: &CropBox, opts: &InterpOpts, optimize_fast: bool, fill: [f32; 3], progress: &Progress) -> R<Image> {
    check_img(img)?;
    let (ow, oh) = crop_dims(b)?;
    let t = crop_box_transform(b);
    let map = inverse_map(&t);
    let unscaled = (ow as f64 - b.w).abs() < 1e-9 && (oh as f64 - b.h).abs() < 1e-9;
    let q = exact_quarter(b.angle_deg);
    let (x0, y0) = map(0.0, 0.0);
    let on_grid = (x0 - x0.round()).abs() < 1e-6 && (y0 - y0.round()).abs() < 1e-6;
    // lossless: unrotated and unscaled = edit::crop at the floored top-left ([oracle] D2: a fractional centre is
    // floored, not interpolated); exact quarter turns at grid positions = pixel permutation
    if unscaled && q == Some(0) {
        let (x, y) = ((x0 + 1e-9).floor() as i64, (y0 + 1e-9).floor() as i64);
        if x >= 0 && y >= 0 && x as usize + ow <= img.width && y as usize + oh <= img.height {
            return Ok(finish(crate::edit::crop(img, Rect { x: x as usize, y: y as usize, w: ow, h: oh })?, img));
        }
    }
    no_cfa(img)?;
    if unscaled && on_grid && q.is_some() && optimize_fast {
        return Ok(finish(interp::transform_with(img, ow, oh, &map, Algo::Nearest, opts, (2, 2), Some(fill), progress)?, img));
    }
    let rotated = q != Some(0);
    let (algo, rx, ry) = interp::resolve_auto(opts, 1.0 / b.scale_x, 1.0 / b.scale_y, rotated);
    let mut out = interp::transform_with(img, ow, oh, &map, algo, opts, (rx, ry), Some(fill), progress)?;
    clip01(&mut out);
    Ok(finish(out, img))
}

// ---------------- Auto-crop ----------------

/// Largest axis-aligned rectangle with only data pixels in every channel, shrunk by 2 px on each side that does not
/// touch the image edge (removes the partial-coverage ramp; design choice). None when there is no no-data pixel.
/// Every no-data pixel counts (scattered zeros in a dark stacking wedge are what stop the crop on the Rosette stack), unless
/// that keeps under 90 % of the area the edge-connected rule keeps: then isolated interior no-data is ignored (design
/// choice; two CR2 stack masters kept 59 % strict vs 91 % edge-only, split by interior zero pixels).
pub fn auto_crop_bounds(img: &Image) -> Option<Rect> { auto_crop_bounds_inset(img, 2) }

/// Only no-data 4-connected to the image edge counts, so an isolated interior hole doesn't split the crop (design choice;
/// `color::combine` always uses it, `auto_crop_bounds` falls back to it when the strict rule costs > 10 % of the area).
pub(crate) fn auto_crop_bounds_edge(img: &Image) -> Option<Rect> { bounds(img, 2, true) }

pub(crate) fn auto_crop_bounds_inset(img: &Image, inset: usize) -> Option<Rect> {
    let strict = bounds(img, inset, false)?;
    let area = |r: &Rect| r.w * r.h;
    // edge-only None = no ragged edge at all, so compare against keeping the whole frame
    let edge = bounds(img, inset, true);
    let alt = edge.map_or(img.width * img.height, |e| area(&e));
    if area(&strict) * 10 < alt * 9 { edge } else { Some(strict) }
}

fn bounds(img: &Image, inset: usize, edge_only: bool) -> Option<Rect> {
    let (w, h) = (img.width, img.height);
    if check_img(img).is_err() { return None; }
    let mut bad = vec![false; w * h];
    for c in 0..img.channels {
        crate::deconv::nodata_mask(img.plane(c), w, h).iter().zip(bad.iter_mut()).for_each(|(&m, b)| *b |= m);
    }
    let bad = if edge_only { edge_connected(&bad, w, h) } else { bad };
    if !bad.contains(&true) { return None; }
    let r = largest_rect(&bad, w, h)?;
    let (l, t) = (if r.x > 0 { inset } else { 0 }, if r.y > 0 { inset } else { 0 });
    let (rr, bb) = (if r.x + r.w < w { inset } else { 0 }, if r.y + r.h < h { inset } else { 0 });
    (r.w > l + rr && r.h > t + bb).then(|| Rect { x: r.x + l, y: r.y + t, w: r.w - l - rr, h: r.h - t - bb }).or(Some(r))
}

/// `bad` pixels 4-connected to the image border (flood fill from the edge).
fn edge_connected(bad: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    let mut st: Vec<usize> = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, y * w + w - 1])).filter(|&i| bad[i]).collect();
    while let Some(i) = st.pop() {
        if out[i] { continue; }
        out[i] = true;
        let (x, y) = (i % w, i / w);
        if x > 0 && bad[i - 1] && !out[i - 1] { st.push(i - 1); }
        if x + 1 < w && bad[i + 1] && !out[i + 1] { st.push(i + 1); }
        if y > 0 && bad[i - w] && !out[i - w] { st.push(i - w); }
        if y + 1 < h && bad[i + w] && !out[i + w] { st.push(i + w); }
    }
    out
}

/// Maximal all-false rectangle: per-row column heights + max-area histogram (monotonic stack), O(W·H).
pub(crate) fn largest_rect(bad: &[bool], w: usize, h: usize) -> Option<Rect> {
    let mut hts = vec![0usize; w];
    let mut best: Option<(usize, Rect)> = None;
    let mut st: Vec<usize> = Vec::with_capacity(w + 1);
    for y in 0..h {
        for x in 0..w { hts[x] = if bad[y * w + x] { 0 } else { hts[x] + 1 }; }
        st.clear();
        for x in 0..=w {
            let cur = if x < w { hts[x] } else { 0 };
            while let Some(&top) = st.last() {
                if hts[top] < cur { break; }
                st.pop();
                let ht = hts[top];
                let left = st.last().map_or(0, |&l| l + 1);
                let area = ht * (x - left);
                if area > 0 && best.is_none_or(|(a, _)| area > a) {
                    best = Some((area, Rect { x: left, y: y + 1 - ht, w: x - left, h: ht }));
                }
            }
            st.push(x);
        }
    }
    best.map(|b| b.1)
}

pub fn auto_crop(img: &Image) -> R<(Image, Rect)> {
    check_img(img)?;
    let r = auto_crop_bounds(img).ok_or("no ragged edges found (no NaN, ≤ 0 or fill border)")?;
    Ok((finish(crate::edit::crop(img, r)?, img), r))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: usize, h: usize, ch: usize) -> Image {
        let mut m = Image::new(w, h, ch);
        m.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i as f32 + 1.0) / (w * h * ch + 1) as f32);
        m
    }
    fn blob(w: usize, h: usize, cx: f64, cy: f64, s: f64) -> Image {
        let mut m = Image::new(w, h, 1);
        m.data.iter_mut().enumerate().for_each(|(i, v)| {
            let (x, y) = ((i % w) as f64, (i / w) as f64);
            *v = (0.05 + 0.8 * (-((x - cx).powi(2) + (y - cy).powi(2)) / (2.0 * s * s)).exp()) as f32;
        });
        m
    }
    fn lin() -> InterpOpts { InterpOpts { algo: Algo::Bilinear, ..Default::default() } }
    /// Whole-image intensity centroid above the 0.05 background (single-blob test images).
    fn argmax(m: &Image) -> (f64, f64) {
        let (mut s, mut sx, mut sy) = (0.0, 0.0, 0.0);
        for (i, &v) in m.data.iter().enumerate() {
            let v = (v - 0.05).max(0.0) as f64;
            s += v; sx += v * (i % m.width) as f64; sy += v * (i / m.width) as f64;
        }
        (sx / s, sy / s)
    }

    #[test]
    fn fast_rotate_four_times_identity() {
        let m = numbered(5, 3, 2);
        let mut r = m.clone();
        for _ in 0..4 { r = fast_rotate(&r, FastRot::R90Cw); }
        assert_eq!(r.data, m.data);
        let r = fast_rotate(&fast_rotate(&m, FastRot::R90Ccw), FastRot::R90Cw);
        assert_eq!(r.data, m.data);
        assert_eq!(fast_rotate(&fast_rotate(&m, FastRot::R180), FastRot::R180).data, m.data);
    }

    #[test]
    fn mirror_twice_identity() {
        let m = numbered(4, 3, 1);
        for f in [FastRot::MirrorH, FastRot::MirrorV] { assert_eq!(fast_rotate(&fast_rotate(&m, f), f).data, m.data); }
    }

    #[test]
    fn r90cw_left_becomes_top() {
        let m = numbered(4, 3, 1);
        let r = fast_rotate(&m, FastRot::R90Cw);
        assert_eq!((r.width, r.height), (3, 4));
        // left column read bottom→top = top row left→right
        let left: Vec<f32> = (0..3).rev().map(|y| m.data[y * 4]).collect();
        assert_eq!(&r.data[..3], &left[..]);
    }

    #[test]
    fn fast_rotate_cfa_reanchored() {
        let mut m = numbered(4, 6, 1);
        m.cfa = Some(Cfa::bayer("RGGB").unwrap());
        for f in [FastRot::R180, FastRot::R90Cw, FastRot::R90Ccw, FastRot::MirrorH, FastRot::MirrorV] {
            let r = fast_rotate(&m, f);
            let c = r.cfa.as_ref().unwrap();
            for v in 0..r.height { for u in 0..r.width {
                let (x, y) = fast_src(4, 6, f, u, v);
                assert_eq!(c.at(u, v), m.cfa.as_ref().unwrap().at(x, y), "{f:?}");
            } }
        }
        assert_eq!(fast_rotate(&m, FastRot::MirrorH).cfa.unwrap().pattern, "GRBG");
    }

    #[test]
    fn transforms_map_old_to_new() {
        // each *_transform sends an old pixel to where the op puts it
        let m = numbered(7, 5, 1);
        for f in [FastRot::R180, FastRot::R90Cw, FastRot::R90Ccw, FastRot::MirrorH, FastRot::MirrorV] {
            let r = fast_rotate(&m, f);
            let (u, v) = fast_rotate_transform(7, 5, f).apply(2.0, 3.0);
            assert_eq!(r.data[v.round() as usize * r.width + u.round() as usize], m.data[3 * 7 + 2], "{f:?}");
        }
        let b = blob(41, 33, 14.0, 12.0, 1.6);
        let (t, _, _) = rotate_transform(41, 33, 23.0, false);
        let r = rotate(&b, 23.0, false, &lin(), true, [0.0; 3]).unwrap();
        let (u, v) = t.apply(14.0, 12.0);
        let (mx, my) = argmax(&r);
        assert!((mx - u as f64).hypot(my - v as f64) < 0.1, "rotate: predicted ({u},{v}) got ({mx},{my})");
        let t = resample_transform(41, 33, 82, 66);
        let r = resample(&b, ResampleSize::Relative { x: 2.0, y: 2.0 }, &lin()).unwrap();
        let (u, v) = t.apply(14.0, 12.0);
        let (mx, my) = argmax(&r);
        assert!((mx - u as f64).hypot(my - v as f64) < 0.1, "resample: ({u},{v}) vs ({mx},{my})");
    }

    #[test]
    fn rotate_canvas_contains_all_pixels() {
        let b = blob(40, 30, 19.5, 14.5, 3.0);
        let r = rotate(&b, 33.0, false, &InterpOpts::default(), true, [0.05; 3]).unwrap();
        let (c, s) = (33f64.to_radians().cos(), 33f64.to_radians().sin());
        assert_eq!((r.width, r.height), ((40.0 * c + 30.0 * s).ceil() as usize, (40.0 * s + 30.0 * c).ceil() as usize));
        let sum = |m: &Image| m.data.iter().map(|v| (*v - 0.05) as f64).sum::<f64>();
        assert!((sum(&r) / sum(&b) - 1.0).abs() < 0.01, "{} vs {}", sum(&r), sum(&b));
    }

    #[test]
    fn rotate_90_equals_fast() {
        let m = numbered(6, 4, 1);
        let fast = rotate(&m, 90.0, true, &InterpOpts::default(), true, [0.0; 3]).unwrap();
        assert_eq!(fast.data, fast_rotate(&m, FastRot::R90Cw).data);
        let slow = rotate(&m, 90.0, true, &InterpOpts::default(), false, [0.0; 3]).unwrap();
        assert_eq!((slow.width, slow.height), (4, 6));
        for (a, b) in slow.data.iter().zip(&fast.data) { assert!((a - b).abs() < 1e-5); }
        let ccw = rotate(&m, 270.0, false, &InterpOpts::default(), true, [0.0; 3]).unwrap();
        assert_eq!(ccw.data, fast.data);
    }

    #[test]
    fn integer_resample_up_down_lossless() {
        let m = numbered(7, 5, 3);
        for n in [2, 3] {
            let up = integer_resample(&m, n, BinMode::Average, false).unwrap();
            assert_eq!((up.width, up.height), (7 * n as usize, 5 * n as usize));
            for mode in [BinMode::Average, BinMode::Median, BinMode::Max, BinMode::Min] {
                let d = integer_resample(&up, -n, mode, false).unwrap();
                for (a, b) in d.data.iter().zip(&m.data) { assert!((a - b).abs() < 1e-7, "{mode:?}"); }
            }
        }
    }

    #[test]
    fn bin_average_preserves_mean() {
        let m = numbered(8, 6, 1);
        let d = integer_resample(&m, -2, BinMode::Average, false).unwrap();
        let mean = |v: &[f32]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
        assert!((mean(&d.data) - mean(&m.data)).abs() < 1e-7);
    }

    #[test]
    fn bin_discards_partial_blocks_and_median_rule() {
        let m = numbered(7, 5, 1);
        let d = integer_resample(&m, -2, BinMode::Median, false).unwrap();
        assert_eq!((d.width, d.height), (3, 2));
        let blk = [m.data[0], m.data[1], m.data[7], m.data[8]];
        assert!((d.data[0] - 0.5 * (blk[1] + blk[2])).abs() < 1e-7);
        assert_eq!(integer_resample(&m, -3, BinMode::Max, false).unwrap().data, vec![m.data[2 * 7 + 2], m.data[2 * 7 + 5]]);
    }

    #[test]
    fn resample_half_then_double_close() {
        let b = blob(64, 48, 31.0, 23.0, 6.0);
        let h = resample(&b, ResampleSize::Relative { x: 0.5, y: 0.5 }, &InterpOpts::default()).unwrap();
        assert_eq!((h.width, h.height), (32, 24));
        let d = resample(&h, ResampleSize::Pixels { w: 64, h: 0, keep: KeepAspect::Width }, &InterpOpts::default()).unwrap();
        assert_eq!((d.width, d.height), (64, 48));
        let rms = (d.data.iter().zip(&b.data).map(|(a, b)| ((a - b) as f64).powi(2)).sum::<f64>() / b.data.len() as f64).sqrt();
        assert!(rms < 0.01, "rms {rms}");
        assert_eq!(resample_dims(63, 47, ResampleSize::Relative { x: 0.37, y: 0.37 }).unwrap(), (23, 17));
        assert_eq!(resample_dims(100, 50, ResampleSize::Area { pixels: 1250 }).unwrap(), (50, 25));
    }

    #[test]
    fn dynamic_crop_unrotated_equals_crop() {
        let mut m = numbered(9, 7, 2);
        m.keywords = vec![("CRPIX1".into(), "4".into()), ("OBJECT".into(), "M1".into())];
        let b = CropBox { cx: 4.5, cy: 4.0, w: 5.0, h: 4.0, angle_deg: 0.0, scale_x: 1.0, scale_y: 1.0 };
        let r = dynamic_crop(&m, &b, &InterpOpts::default(), true, [0.0; 3]).unwrap();
        let c = crate::edit::crop(&m, Rect { x: 2, y: 2, w: 5, h: 4 }).unwrap();
        assert_eq!(r.data, c.data);
        assert_eq!(r.keywords, vec![("OBJECT".to_string(), "M1".to_string())]);
        assert_eq!(crop_box_transform(&b).apply(2.0, 2.0), (0.0, 0.0));
    }

    #[test]
    fn dynamic_crop_rotated_star_position() {
        let b = blob(61, 51, 36.0, 20.0, 1.8);
        for (ang, sc) in [(10.0, 1.0), (-25.0, 2.0), (40.0, 0.7)] {
            let bx = CropBox { cx: 30.3, cy: 25.6, w: 40.0, h: 34.0, angle_deg: ang, scale_x: sc, scale_y: sc };
            let r = dynamic_crop(&b, &bx, &lin(), true, [0.05; 3]).unwrap();
            let (u, v) = crop_box_transform(&bx).apply(36.0, 20.0);
            let (mx, my) = argmax(&r);
            assert!((mx - u as f64).hypot(my - v as f64) < 0.05 * sc.max(1.0) + 0.03, "{ang} {sc}: ({u},{v}) vs ({mx},{my})");
        }
    }

    #[test]
    fn dynamic_crop_fill_outside() {
        let m = numbered(10, 8, 3);
        let b = CropBox { cx: 1.0, cy: 1.0, w: 6.0, h: 6.0, angle_deg: 10.0, scale_x: 1.0, scale_y: 1.0 };
        let r = dynamic_crop(&m, &b, &InterpOpts::default(), true, [0.2, 0.4, 0.6]).unwrap();
        let n = r.width * r.height;
        assert_eq!([r.data[0], r.data[n], r.data[2 * n]], [0.2, 0.4, 0.6]);
    }

    fn brute(bad: &[bool], w: usize, h: usize) -> usize {
        let mut best = 0;
        for y0 in 0..h { for x0 in 0..w { for y1 in y0..h { for x1 in x0..w {
            let a = (x1 - x0 + 1) * (y1 - y0 + 1);
            if a <= best { continue; }
            if (y0..=y1).all(|y| (x0..=x1).all(|x| !bad[y * w + x])) { best = a; }
        } } } }
        best
    }

    #[test]
    fn auto_crop_matches_bruteforce() {
        let (w, h) = (32, 24);
        let mut s = 7u32;
        let mut rnd = |m: u32| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) % m };
        for case in 0..10 {
            // ragged registration-like border: per row/column random depth, plus a concave notch and holes
            let (l, r, t, b) = (rnd(5), rnd(5), rnd(4), rnd(4));
            let mut bad = vec![false; w * h];
            for y in 0..h { let (dl, dr) = (l + rnd(3), r + rnd(3)); for x in 0..w { if (x as u32) < dl || (x as u32) >= w as u32 - dr { bad[y * w + x] = true; } } }
            for x in 0..w { let (dt, db) = (t + rnd(2), b + rnd(2)); for y in 0..h { if (y as u32) < dt || (y as u32) >= h as u32 - db { bad[y * w + x] = true; } } }
            for _ in 0..case { bad[rnd(h as u32) as usize * w + rnd(w as u32) as usize] = true; }
            let r = largest_rect(&bad, w, h).unwrap();
            assert_eq!(r.w * r.h, brute(&bad, w, h), "case {case}");
            assert!((r.y..r.y + r.h).all(|y| (r.x..r.x + r.w).all(|x| !bad[y * w + x])));
        }
    }

    #[test]
    fn auto_crop_on_nan_border_and_none_when_clean() {
        let mut m = blob(40, 30, 20.0, 15.0, 4.0);
        assert!(auto_crop_bounds(&m).is_none());
        for y in 0..30 { for x in 0..40 { if x < 3 || y > 26 || (x > 35 && y < 5) { m.data[y * 40 + x] = f32::NAN; } } }
        let (c, r) = auto_crop(&m).unwrap();
        assert!(c.data.iter().all(|v| v.is_finite()));
        assert_eq!(auto_crop_bounds_inset(&m, 0).unwrap(), Rect { x: 3, y: 0, w: 33, h: 27 });
        assert_eq!(r, Rect { x: 5, y: 0, w: 29, h: 25 });
        // edge-only variant (combine): an interior hole doesn't split the crop, and alone isn't an edge to crop
        m.data[15 * 40 + 20] = f32::NAN;
        assert_eq!(auto_crop_bounds_edge(&m).unwrap(), r);
        assert_ne!(bounds(&m, 2, false).unwrap(), r);
        // the hole costs the strict rect more than 10 %, so the public bounds fall back to edge-only
        assert_eq!(auto_crop_bounds(&m).unwrap(), r);
        let mut c = blob(40, 30, 20.0, 15.0, 4.0);
        c.data[15 * 40 + 20] = f32::NAN;
        assert!(auto_crop_bounds_edge(&c).is_none());
        assert!(auto_crop_bounds(&c).is_none(), "a clean frame with one interior hole must not lose half its area");
    }

    #[test]
    fn auto_crop_detects_fill_constant() {
        let mut m = blob(50, 40, 25.0, 20.0, 5.0);
        let mut s = 3u32;
        m.data.iter_mut().for_each(|v| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); *v += 0.01 * ((s >> 8) as f32 / 16777216.0) });
        for y in 0..40 { for x in 0..50 { if x >= 44 || y < 6 { m.data[y * 50 + x] = 1.56e-4; } } }
        assert_eq!(auto_crop_bounds_inset(&m, 0).unwrap(), Rect { x: 0, y: 6, w: 44, h: 34 });
    }

    #[test]
    fn cfa_interpolating_op_errors() {
        let mut m = numbered(8, 8, 1);
        m.cfa = Some(Cfa::bayer("RGGB").unwrap());
        assert!(rotate(&m, 3.0, false, &InterpOpts::default(), true, [0.0; 3]).unwrap_err().contains("debayer"));
        assert!(resample(&m, ResampleSize::Relative { x: 0.5, y: 0.5 }, &InterpOpts::default()).is_err());
        assert!(integer_resample(&m, -2, BinMode::Average, false).is_err());
        let b = CropBox { cx: 4.2, cy: 4.0, w: 4.0, h: 4.0, angle_deg: 10.0, scale_x: 1.0, scale_y: 1.0 };
        assert!(dynamic_crop(&m, &b, &InterpOpts::default(), true, [0.0; 3]).is_err());
        // lossless paths are fine; the unrotated crop floors cx − w/2 = 2.2 → 2 (even: pattern unchanged)
        assert!(rotate(&m, 90.0, false, &InterpOpts::default(), true, [0.0; 3]).is_ok());
        let b = CropBox { angle_deg: 0.0, ..b };
        assert_eq!(dynamic_crop(&m, &b, &InterpOpts::default(), true, [0.0; 3]).unwrap().cfa.unwrap().pattern, "RGGB");
        let b = CropBox { cx: 5.0, ..b };
        assert_eq!(dynamic_crop(&m, &b, &InterpOpts::default(), true, [0.0; 3]).unwrap().cfa.unwrap().pattern, "GRBG");
        let up = integer_resample(&m, 2, BinMode::Average, false).unwrap().cfa.unwrap();
        assert_eq!((up.width, up.pattern.as_str()), (4, "RRGGRRGGGGBBGGBB"));
    }

    #[test]
    fn bad_inputs_error() {
        let m = numbered(5, 5, 1);
        assert!(integer_resample(&m, 1, BinMode::Average, false).is_err());
        assert!(integer_resample(&m, 0, BinMode::Average, false).is_err());
        assert!(integer_resample(&m, -6, BinMode::Average, false).is_err());
        assert!(rotate(&m, f64::NAN, false, &InterpOpts::default(), true, [0.0; 3]).is_err());
        assert!(resample(&m, ResampleSize::Relative { x: 0.0, y: 1.0 }, &InterpOpts::default()).is_err());
        assert!(resample(&m, ResampleSize::Pixels { w: 0, h: 3, keep: KeepAspect::Both }, &InterpOpts::default()).is_err());
        let b = CropBox { cx: 2.0, cy: 2.0, w: 0.0, h: 2.0, angle_deg: 0.0, scale_x: 1.0, scale_y: 1.0 };
        assert!(dynamic_crop(&m, &b, &InterpOpts::default(), true, [0.0; 3]).is_err());
        assert!(rotate(&Image::new(0, 0, 1), 3.0, false, &InterpOpts::default(), true, [0.0; 3]).is_err());
        assert!(auto_crop_bounds(&Image::new(0, 0, 1)).is_none());
        // 1×1 works everywhere
        let one = numbered(1, 1, 3);
        assert_eq!(rotate(&one, 3.0, false, &InterpOpts::default(), true, [0.0; 3]).unwrap().data, one.data);
        assert_eq!(resample(&one, ResampleSize::Relative { x: 3.0, y: 2.0 }, &InterpOpts::default()).unwrap().width, 3);
        assert_eq!(integer_resample(&one, 4, BinMode::Median, true).unwrap().width, 4);
        assert_eq!(fast_rotate(&one, FastRot::R90Cw).data, one.data);
    }

    #[test]
    fn wcs_keywords_dropped() {
        let mut m = numbered(6, 6, 1);
        m.keywords = ["CTYPE1", "CRPIX2", "CRVAL1", "CD1_1", "PC2_1", "CDELT1", "CROTA2", "A_ORDER", "B_0_2", "OBJECT", "CDATE"]
            .iter().map(|k| (k.to_string(), "1".to_string())).collect();
        let keep = |im: &Image| im.keywords.iter().map(|k| k.0.clone()).collect::<Vec<_>>();
        let want = vec!["OBJECT".to_string(), "CDATE".to_string()];
        let o = InterpOpts::default();
        assert_eq!(keep(&fast_rotate(&m, FastRot::R180)), want);
        assert_eq!(keep(&rotate(&m, 5.0, false, &o, true, [0.0; 3]).unwrap()), want);
        assert_eq!(keep(&rotate(&m, 0.0, false, &o, true, [0.0; 3]).unwrap()), want);
        assert_eq!(keep(&resample(&m, ResampleSize::Relative { x: 0.5, y: 0.5 }, &o).unwrap()), want);
        assert_eq!(keep(&integer_resample(&m, -2, BinMode::Average, false).unwrap()), want);
        let b = CropBox { cx: 3.0, cy: 3.0, w: 2.0, h: 2.0, angle_deg: 0.0, scale_x: 1.0, scale_y: 1.0 };
        assert_eq!(keep(&dynamic_crop(&m, &b, &o, true, [0.0; 3]).unwrap()), want); // lossless crop path
        m.data[0] = f32::NAN;
        assert_eq!(keep(&auto_crop(&m).unwrap().0), want);
    }
}
