//! Editing tools: undo history, stretches, colour basics, crop. See SPEC.md "Editing tools".
use crate::{process::{mtf, Stretch}, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

// ---------------- Undo history ----------------

/// Labelled full-image snapshots. Push the *previous* image before each edit.
/// ponytail: full snapshots capped by bytes (oldest evicted); store diffs if large images need deep undo
pub struct History {
    undo: Vec<(String, Image)>,
    redo: Vec<(String, Image)>,
    pub max_bytes: usize,
}

impl Default for History {
    fn default() -> Self { Self { undo: vec![], redo: vec![], max_bytes: 2 << 30 } } // 2 GiB
}

fn bytes(img: &Image) -> usize { img.data.len() * 4 }

impl History {
    /// Record `prev` (the image before an edit named `label`). Clears redo.
    pub fn push(&mut self, label: &str, prev: Image) {
        self.redo.clear();
        self.undo.push((label.to_string(), prev));
        while self.undo.len() > 1 && self.undo.iter().map(|(_, i)| bytes(i)).sum::<usize>() > self.max_bytes {
            self.undo.remove(0);
        }
    }
    /// Swap `current` with the last snapshot. Returns the undone label.
    pub fn undo(&mut self, current: &mut Image) -> Option<String> {
        let (label, prev) = self.undo.pop()?;
        self.redo.push((label.clone(), std::mem::replace(current, prev)));
        Some(label)
    }
    pub fn redo(&mut self, current: &mut Image) -> Option<String> {
        let (label, next) = self.redo.pop()?;
        self.undo.push((label.clone(), std::mem::replace(current, next)));
        Some(label)
    }
    pub fn clear(&mut self) { self.undo.clear(); self.redo.clear(); }
    pub fn undo_label(&self) -> Option<&str> { self.undo.last().map(|(l, _)| l.as_str()) }
    pub fn redo_label(&self) -> Option<&str> { self.redo.last().map(|(l, _)| l.as_str()) }
    pub fn labels(&self) -> impl Iterator<Item = &str> { self.undo.iter().map(|(l, _)| l.as_str()) }
}

// ---------------- Rectangles ----------------

/// Pixel rectangle: x, y = top-left; w, h > 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect { pub x: usize, pub y: usize, pub w: usize, pub h: usize }

impl Rect {
    pub fn full(img: &Image) -> Self { Rect { x: 0, y: 0, w: img.width, h: img.height } }
    /// From two corner points in pixel space (any order), clamped to the image.
    pub fn from_corners(a: (f32, f32), b: (f32, f32), w: usize, h: usize) -> Option<Self> {
        let cl = |v: f32, m: usize| (v.round().max(0.0) as usize).min(m);
        let (x0, x1) = (cl(a.0.min(b.0), w), cl(a.0.max(b.0), w));
        let (y0, y1) = (cl(a.1.min(b.1), h), cl(a.1.max(b.1), h));
        (x1 > x0 && y1 > y0).then_some(Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }
    fn pixels(&self, img_w: usize) -> impl Iterator<Item = usize> + '_ {
        (self.y..self.y + self.h).flat_map(move |y| (self.x..self.x + self.w).map(move |x| y * img_w + x))
    }
}

/// Screen → image pixel coordinates for an image drawn into `rect_min..rect_min+rect_size`.
pub fn screen_to_pixel(p: (f32, f32), rect_min: (f32, f32), rect_size: (f32, f32), img_w: usize, img_h: usize) -> (f32, f32) {
    ((p.0 - rect_min.0) / rect_size.0 * img_w as f32, (p.1 - rect_min.1) / rect_size.1 * img_h as f32)
}

// ---------------- Crop ----------------

/// Crop to `r` (no interpolation). On a CFA mosaic the pattern is re-anchored to the new origin.
pub fn crop(img: &Image, r: Rect) -> R<Image> {
    if r.w == 0 || r.h == 0 || r.x + r.w > img.width || r.y + r.h > img.height {
        return Err("crop rectangle outside image".into());
    }
    let n = img.width * img.height;
    let mut out = Image::new(r.w, r.h, img.channels);
    for c in 0..img.channels {
        for y in 0..r.h {
            let src = c * n + (r.y + y) * img.width + r.x;
            out.data[c * r.w * r.h + y * r.w..][..r.w].copy_from_slice(&img.data[src..src + r.w]);
        }
    }
    out.pedestal = img.pedestal;
    out.keywords = img.keywords.clone();
    out.cfa = img.cfa.as_ref().map(|c| {
        let p: String = (0..c.height).flat_map(|y| (0..c.width).map(move |x| (x, y)))
            .map(|(x, y)| c.at(x + r.x, y + r.y) as char).collect();
        crate::Cfa::parse(&p, c.width, c.height).expect("re-anchored pattern is valid")
    });
    Ok(out)
}

// ---------------- Stretches ----------------

/// ArcsinhStretch (official doc): x = luminance (equal weights) after black point;
/// k = asinh(b·x)/(x·asinh(b)); R,G,B multiplied by k (colour ratios kept).
/// `stretch` S = b/asinh(b) is the gain at x→0; b solved numerically. S ≤ 1 = identity.
/// Protect highlights (doc option, always on here): if any value would exceed 1, the whole
/// image is rescaled by the max instead of clipping per channel, so colour ratios survive.
pub fn arcsinh_stretch(img: &mut Image, stretch: f32, black: f32) {
    let b = solve_arcsinh_b(stretch as f64) as f32;
    if b <= 0.0 && black == 0.0 { return; }
    let n = img.width * img.height;
    let ch = img.channels;
    let lum: Vec<f32> = (0..n).map(|i| (0..ch).map(|c| img.data[c * n + i] - black).sum::<f32>() / ch as f32).collect();
    let asb = b.asinh();
    let k: Vec<f32> = lum.par_iter().map(|&x| {
        if b <= 0.0 { 1.0 } else if x.abs() < 1e-7 { b / asb } else { (b * x).asinh() / (x * asb) }
    }).collect();
    img.data.par_iter_mut().enumerate().for_each(|(j, v)| *v = ((*v - black) * k[j % n]).max(0.0));
    let mx = img.data.iter().filter(|v| v.is_finite()).fold(0.0f32, |a, &v| a.max(v));
    if mx > 1.0 { img.data.par_iter_mut().for_each(|v| *v /= mx); }
}

/// Solve b/asinh(b) = s for b ≥ 0 (monotone increasing, = 1 at b→0).
fn solve_arcsinh_b(s: f64) -> f64 {
    if s <= 1.0 { return 0.0; }
    let f = |b: f64| b / b.asinh() - s;
    let (mut lo, mut hi) = (1e-9, 1.0);
    while f(hi) < 0.0 { hi *= 2.0; }
    for _ in 0..100 { let m = 0.5 * (lo + hi); if f(m) < 0.0 { lo = m } else { hi = m } }
    0.5 * (lo + hi)
}

/// Generalized Hyperbolic Stretch (Payne & Cranfield; equations per ghsastro.co.uk docs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ghs {
    /// ln(D+1); 0 = identity.
    pub stretch: f64,
    /// Local intensity b.
    pub b: f64,
    /// Symmetry point SP, shadow protection LP ≤ SP, highlight protection HP ≥ SP.
    pub sp: f64,
    pub lp: f64,
    pub hp: f64,
}

impl Default for Ghs {
    fn default() -> Self { Self { stretch: 0.0, b: 0.0, sp: 0.0, lp: 0.0, hp: 1.0 } }
}

impl Ghs {
    fn t(&self, d: f64, x: f64) -> f64 {
        let b = self.b;
        if (b + 1.0).abs() < 1e-9 { (d * x).ln_1p() }
        else if b < 0.0 { (1.0 - (1.0 - b * d * x).powf((b + 1.0) / b)) / (d * (b + 1.0)) }
        else if b.abs() < 1e-9 { 1.0 - (-d * x).exp() }
        else if (b - 1.0).abs() < 1e-9 { 1.0 - 1.0 / (1.0 + d * x) }
        else { 1.0 - (1.0 + b * d * x).powf(-1.0 / b) }
    }
    fn dt(&self, d: f64, x: f64) -> f64 {
        let b = self.b;
        if (b + 1.0).abs() < 1e-9 { d / (1.0 + d * x) }
        else if b < 0.0 { (1.0 - b * d * x).powf(1.0 / b) }
        else if b.abs() < 1e-9 { d * (-d * x).exp() }
        else if (b - 1.0).abs() < 1e-9 { d / (1.0 + d * x).powi(2) }
        else { d * (1.0 + b * d * x).powf(-(1.0 + b) / b) }
    }
    /// Unnormalised piecewise transform T1..T4 (docs). T2(x) = −T(SP−x), so T2'(LP) = T'(SP−LP).
    fn raw(&self, d: f64, x: f64) -> f64 {
        let (sp, lp, hp) = (self.sp, self.lp, self.hp);
        if x < lp { self.dt(d, sp - lp) * (x - lp) - self.t(d, sp - lp) }
        else if x < sp { -self.t(d, sp - x) }
        else if x < hp { self.t(d, x - sp) }
        else { self.dt(d, hp - sp) * (x - hp) + self.t(d, hp - sp) }
    }
    pub fn apply(&self, x: f32) -> f32 {
        if !x.is_finite() { return x; }
        let d = self.stretch.exp() - 1.0;
        if d <= 0.0 { return x; }
        let (a, z) = (self.raw(d, 0.0), self.raw(d, 1.0));
        (((self.raw(d, (x as f64).clamp(0.0, 1.0)) - a) / (z - a)) as f32).clamp(0.0, 1.0)
    }
    pub fn validate(&self) -> R<()> {
        if !(0.0 <= self.lp && self.lp <= self.sp && self.sp <= self.hp && self.hp <= 1.0) {
            return Err("GHS needs 0 ≤ LP ≤ SP ≤ HP ≤ 1".into());
        }
        Ok(())
    }
}

pub fn ghs(img: &mut Image, g: &Ghs) -> R<()> {
    g.validate()?;
    img.data.par_iter_mut().for_each(|v| *v = g.apply(*v));
    Ok(())
}

/// AutoHistogram, MTF mode (official doc): optional percentile clip of shadows/highlights,
/// then solve the midtones balance so the median lands on `target`. Joint over channels
/// (neutral sky) when `linked`.
pub fn auto_histogram(img: &mut Image, target: f32, clip_lo_pct: f32, clip_hi_pct: f32, linked: bool) {
    let n = img.width * img.height;
    if n == 0 { return; } // par_chunks_mut(0) panics
    let solve = |src: &[f32]| -> Stretch {
        let mut v: Vec<f32> = src.iter().copied().filter(|x| x.is_finite()).collect();
        if v.is_empty() { return Stretch::default(); }
        v.par_sort_unstable_by(|a, b| a.total_cmp(b));
        let q = |p: f32| v[((p / 100.0 * (v.len() - 1) as f32) as usize).min(v.len() - 1)];
        let lo = if clip_lo_pct > 0.0 { q(clip_lo_pct) } else { 0.0 };
        let hi = if clip_hi_pct > 0.0 { q(100.0 - clip_hi_pct) } else { 1.0 };
        let xm = ((v[v.len() / 2] - lo) / (hi - lo).max(1e-6)).clamp(1e-6, 1.0 - 1e-6);
        // mtf(m, xm) = target  ⇔  m = mtf(target, xm)
        Stretch { shadows: lo, midtones: mtf(target, xm), highlights: hi }
    };
    let params: Vec<Stretch> = if linked { vec![solve(&img.data); img.channels] } else { (0..img.channels).map(|c| solve(img.plane(c))).collect() };
    img.data.par_chunks_mut(n).enumerate().for_each(|(c, p)| p.iter_mut().for_each(|v| *v = params[c].apply(*v)));
}

// ---------------- Colour ----------------

fn need_rgb(img: &Image) -> R<()> {
    if img.channels != 3 { Err("needs an RGB image".into()) } else { Ok(()) }
}

/// Per-channel mean of pixels in `r` with lo < v ≤ hi (BackgroundNeutralization doc: values
/// ≤ lower limit rejected, above upper limit rejected; black never counted).
fn channel_means(img: &Image, r: Rect, lo: f32, hi: f32) -> R<[f32; 3]> {
    let n = img.width * img.height;
    let mut m = [0.0f32; 3];
    for (c, mc) in m.iter_mut().enumerate() {
        let v: Vec<f32> = r.pixels(img.width).map(|i| img.data[c * n + i]).filter(|v| v.is_finite() && *v > lo && *v <= hi).collect();
        if v.is_empty() { return Err("no reference pixels within limits".into()); }
        *mc = v.iter().sum::<f32>() / v.len() as f32;
    }
    Ok(m)
}

/// BackgroundNeutralization, "rescale as needed" (doc default): subtract per-channel offsets
/// so the three background means agree, then rescale only if values leave [0,1].
/// Design choice: channels are shifted down to the lowest background mean.
pub fn background_neutralization(img: &mut Image, reference: Rect, lo: f32, hi: f32) -> R<[f32; 3]> {
    need_rgb(img)?;
    let m = channel_means(img, reference, lo, hi)?;
    let target = m.iter().copied().fold(f32::MAX, f32::min);
    let n = img.width * img.height;
    for (c, mc) in m.iter().enumerate() { img.data[c * n..(c + 1) * n].iter_mut().for_each(|v| *v -= mc - target); }
    rescale_if_needed(img);
    Ok(m)
}

fn rescale_if_needed(img: &mut Image) {
    let (mn, mx) = img.data.iter().filter(|v| v.is_finite()).fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    if mn < 0.0 || mx > 1.0 {
        let (lo, hi) = (mn.min(0.0), mx.max(1.0));
        img.data.iter_mut().for_each(|v| *v = (*v - lo) / (hi - lo));
    }
}

/// ColorCalibration, range-selection mode (structure detection not implemented): background
/// means from `bg`, then per-channel factors so the background-subtracted mean of the white
/// reference becomes neutral. Design choice: factors normalised so the largest is 1 (no channel
/// is amplified, nothing new clips); background is subtracted before scaling and added back.
pub fn color_calibration(img: &mut Image, white: Rect, w_lo: f32, w_hi: f32, bg: Rect, b_lo: f32, b_hi: f32) -> R<[f32; 3]> {
    need_rgb(img)?;
    let bm = channel_means(img, bg, b_lo, b_hi)?;
    let wm = channel_means(img, white, w_lo, w_hi)?;
    let s = [wm[0] - bm[0], wm[1] - bm[1], wm[2] - bm[2]];
    if s.iter().any(|v| *v <= 1e-7) { return Err("white reference is not brighter than background".into()); }
    let smin = s.iter().copied().fold(f32::MAX, f32::min);
    let f = [smin / s[0], smin / s[1], smin / s[2]]; // largest factor = 1
    let n = img.width * img.height;
    for c in 0..3 {
        img.data[c * n..(c + 1) * n].par_iter_mut().for_each(|v| *v = ((*v - bm[c]) * f[c] + bm[c]).clamp(0.0, 1.0));
    }
    Ok(f)
}

/// One-click white balance with the average star as the white reference (design choice; PixInsight's ColorCalibration
/// "structure detection" and PCC/SPCC are the documented relatives). Per channel: background = median; signal = sum over
/// detected unsaturated stars of (3×3 core − background). Factors normalised so the largest is 1, applied about the
/// background (as `color_calibration`). Needs ≥ 10 stars. Returns the factors.
pub fn star_white_balance(img: &mut Image) -> R<[f32; 3]> {
    need_rgb(img)?;
    let (w, h, n) = (img.width, img.height, img.width * img.height);
    let bg: Vec<f32> = (0..3).map(|c| crate::median(img.plane(c))).collect();
    let stars = crate::stack::detect_stars(img, 500);
    let mut sum = [0f64; 3];
    let mut used = 0;
    for s in &stars {
        let (x, y) = (s.x.round() as usize, s.y.round() as usize);
        if x < 1 || y < 1 || x + 1 >= w || y + 1 >= h { continue; }
        let core = |c: usize| (-1i32..=1).flat_map(|j| (-1i32..=1).map(move |i| (i, j)))
            .map(|(i, j)| img.data[c * n + (y as i32 + j) as usize * w + (x as i32 + i) as usize]).collect::<Vec<f32>>();
        let cores: Vec<Vec<f32>> = (0..3).map(core).collect();
        if cores.iter().flatten().any(|v| !v.is_finite() || *v >= 0.95) { continue; } // saturated stars have false colour
        for c in 0..3 { sum[c] += cores[c].iter().map(|v| (v - bg[c]) as f64).sum::<f64>(); }
        used += 1;
    }
    if used < 10 || sum.iter().any(|v| *v <= 0.0) { return Err(format!("only {used} usable stars; use White balance with a white box instead")); }
    let smin = sum.iter().copied().fold(f64::MAX, f64::min);
    let f = [(smin / sum[0]) as f32, (smin / sum[1]) as f32, (smin / sum[2]) as f32];
    for c in 0..3 {
        img.data[c * n..(c + 1) * n].par_iter_mut().for_each(|v| *v = ((*v - bg[c]) * f[c] + bg[c]).clamp(0.0, 1.0));
    }
    Ok(f)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScnrMethod { AverageNeutral, MaximumNeutral }

/// SCNR neutral protection (legacy SCNR doc): G' = min(G, m), m = (R+B)/2 or max(R,B).
/// Design choice: `amount` blends G' with G (the doc says amount is unused for neutral methods;
/// amount = 1 matches it exactly).
pub fn scnr(img: &mut Image, method: ScnrMethod, amount: f32) -> R<()> {
    need_rgb(img)?;
    let n = img.width * img.height;
    let (r, rest) = img.data.split_at_mut(n);
    let (g, b) = rest.split_at_mut(n);
    g.par_iter_mut().zip(r.par_iter()).zip(b.par_iter()).for_each(|((g, r), b)| {
        let m = match method { ScnrMethod::AverageNeutral => 0.5 * (r + b), ScnrMethod::MaximumNeutral => r.max(*b) };
        *g = *g * (1.0 - amount) + g.min(m) * amount;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{median, Cfa};

    fn img(w: usize, h: usize, c: usize, f: impl Fn(usize, usize, usize) -> f32) -> Image {
        let mut i = Image::new(w, h, c);
        for ch in 0..c { for y in 0..h { for x in 0..w { i.data[ch * w * h + y * w + x] = f(ch, x, y); } } }
        i
    }

    #[test]
    fn history_push_undo_redo_and_cap() {
        let a = img(2, 2, 1, |_, _, _| 0.1);
        let b = img(2, 2, 1, |_, _, _| 0.2);
        let c = img(2, 2, 1, |_, _, _| 0.3);
        let mut h = History::default();
        let mut cur = b.clone();
        h.push("one", a.clone());
        assert_eq!(h.undo(&mut cur).as_deref(), Some("one"));
        assert_eq!(cur, a);
        assert_eq!(h.redo(&mut cur).as_deref(), Some("one"));
        assert_eq!(cur, b);
        h.undo(&mut cur);
        h.push("two", cur.clone()); // new edit clears redo
        cur = c;
        assert!(h.redo(&mut cur).is_none());
        let mut small = History { max_bytes: 32, ..Default::default() }; // 2 snapshots of 16 B
        for k in 0..5 { small.push(&format!("e{k}"), a.clone()); }
        assert_eq!(small.labels().collect::<Vec<_>>(), vec!["e3", "e4"]);
    }

    #[test]
    fn rect_and_screen_mapping() {
        assert_eq!(screen_to_pixel((150.0, 60.0), (100.0, 50.0), (200.0, 100.0), 400, 200), (100.0, 20.0));
        assert_eq!(Rect::from_corners((5.0, 9.0), (1.0, 2.0), 10, 10), Some(Rect { x: 1, y: 2, w: 4, h: 7 }));
        assert_eq!(Rect::from_corners((-5.0, -5.0), (20.0, 3.0), 10, 10), Some(Rect { x: 0, y: 0, w: 10, h: 3 }));
        assert!(Rect::from_corners((3.0, 3.0), (3.0, 8.0), 10, 10).is_none());
    }

    #[test]
    fn crop_copies_and_reanchors_cfa() {
        let mut m = img(6, 4, 1, |_, x, y| (y * 6 + x) as f32);
        m.cfa = Some(Cfa::bayer("RGGB").unwrap());
        m.pedestal = 0.01;
        let c = crop(&m, Rect { x: 1, y: 1, w: 3, h: 2 }).unwrap();
        assert_eq!(c.data, vec![7.0, 8.0, 9.0, 13.0, 14.0, 15.0]);
        assert_eq!(c.cfa.unwrap().pattern, "BGGR"); // odd x and odd y
        assert_eq!(c.pedestal, 0.01);
        let mut k = m.clone(); k.keywords = vec![("OBJECT".into(), "M42".into())];
        assert_eq!(crop(&k, Rect { x: 0, y: 0, w: 2, h: 2 }).unwrap().keyword("OBJECT"), Some("M42"));
        assert_eq!(crop(&m, Rect { x: 1, y: 0, w: 2, h: 2 }).unwrap().cfa.unwrap().pattern, "GRBG");
        assert_eq!(crop(&m, Rect { x: 0, y: 1, w: 2, h: 2 }).unwrap().cfa.unwrap().pattern, "GBRG");
        assert!(crop(&m, Rect { x: 5, y: 0, w: 2, h: 1 }).is_err());
    }

    #[test]
    fn arcsinh_keeps_ratios_and_identity() {
        let base = img(4, 1, 3, |c, x, _| [0.02, 0.01, 0.005][c] * (x + 1) as f32);
        let mut s = base.clone();
        arcsinh_stretch(&mut s, 50.0, 0.0);
        for i in 0..4 {
            let r = |im: &Image, c: usize| im.data[c * 4 + i];
            assert!((r(&s, 0) / r(&s, 1) - 2.0).abs() < 1e-3 && (r(&s, 1) / r(&s, 2) - 2.0).abs() < 1e-3);
            assert!(r(&s, 0) > r(&base, 0)); // brightened
        }
        let mut id = base.clone();
        arcsinh_stretch(&mut id, 1.0, 0.0);
        assert_eq!(id, base);
        let b = solve_arcsinh_b(10.0);
        assert!((b / b.asinh() - 10.0).abs() < 1e-6);
    }

    #[test]
    fn arcsinh_protects_saturated_colour() {
        let mut i = img(2, 1, 3, |c, x, _| if x == 0 { [0.9, 0.05, 0.05][c] } else { 0.01 });
        arcsinh_stretch(&mut i, 30.0, 0.0);
        assert!(i.data.iter().all(|v| *v <= 1.0));
        assert!((i.data[0] / i.data[2] - 18.0).abs() < 1e-3, "ratio lost: {} / {}", i.data[0], i.data[2]);
    }

    #[test]
    fn ghs_shape_properties() {
        for b in [-1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 3.0] {
            let g = Ghs { stretch: 2.0, b, sp: 0.2, lp: 0.05, hp: 0.8 };
            assert_eq!(g.apply(0.0), 0.0);
            assert!((g.apply(1.0) - 1.0).abs() < 1e-6);
            let mut prev = -1.0;
            for i in 0..=1000 {
                let x = i as f32 / 1000.0;
                let y = g.apply(x);
                assert!(y >= prev - 1e-6, "b={b} not monotone at {x}");
                prev = y;
            }
            for bp in [0.05f32, 0.2, 0.8] {
                assert!((g.apply(bp - 1e-5) - g.apply(bp + 1e-5)).abs() < 1e-3, "b={b} jump at {bp}");
            }
            assert!(g.apply(0.2) > 0.2, "b={b} should lift SP");
        }
        assert_eq!(Ghs { stretch: 0.0, b: 2.0, sp: 0.3, lp: 0.0, hp: 1.0 }.apply(0.37), 0.37);
        assert!(Ghs { sp: 0.5, lp: 0.6, ..Ghs::default() }.validate().is_err());
    }

    #[test]
    fn auto_histogram_hits_target_median() {
        let mut i = img(50, 50, 1, |_, x, y| 0.05 + 0.0001 * ((x * 7 + y * 13) % 100) as f32);
        auto_histogram(&mut i, 0.2, 0.0, 0.0, true);
        assert!((median(&i.data) - 0.2).abs() < 2e-3, "{}", median(&i.data));
    }

    #[test]
    fn auto_histogram_rgb_with_clipping() {
        let mut i = img(40, 40, 3, |c, x, y| [0.05, 0.06, 0.04][c] + 0.0002 * ((x * 3 + y * 5) % 50) as f32 + if x == 0 { 0.9 } else { 0.0 });
        auto_histogram(&mut i, 0.25, 0.5, 2.0, true);
        assert!((median(&i.data) - 0.25).abs() < 0.03, "{}", median(&i.data));
        assert!(i.data.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn background_neutralization_rescales_when_needed() {
        // Green background is 0.3 above red/blue; one green pixel (0.1) lies below that shift and would go
        // negative, so "rescale as needed" must kick in and keep everything in [0,1].
        let mut i = img(10, 10, 3, |c, x, _| if x == 0 { [0.0, 0.1, 0.0][c] } else { [0.1, 0.4, 0.1][c] });
        let r = Rect { x: 1, y: 0, w: 9, h: 10 };
        background_neutralization(&mut i, r, 0.0, 1.0).unwrap();
        assert!(i.data.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(i.data[100] == 0.0 && i.data[0] > 0.1, "rescaled: green −0.2 → 0, red 0 lifted ({} {})", i.data[100], i.data[0]);
        let m = channel_means(&i, r, -1.0, 2.0).unwrap();
        assert!((m[0] - m[1]).abs() < 1e-5 && (m[1] - m[2]).abs() < 1e-5, "{m:?}");
    }

    #[test]
    fn background_neutralization_equalises() {
        let mut i = img(20, 20, 3, |c, x, _| [0.10, 0.12, 0.08][c] + if x > 15 { 0.5 } else { 0.0 });
        let r = Rect { x: 0, y: 0, w: 10, h: 20 };
        background_neutralization(&mut i, r, 0.0, 0.3).unwrap();
        let m = channel_means(&i, r, -1.0, 2.0).unwrap();
        assert!((m[0] - m[1]).abs() < 1e-6 && (m[1] - m[2]).abs() < 1e-6, "{m:?}");
        assert!(background_neutralization(&mut img(2, 2, 1, |_, _, _| 0.1), Rect { x: 0, y: 0, w: 2, h: 2 }, 0.0, 1.0).is_err());
    }

    #[test]
    fn star_white_balance_neutralises_tinted_stars() {
        let (w, h) = (200, 150);
        let mut img = Image::new(w, h, 3);
        let tint = [0.8f32, 1.0, 0.9]; // stars too green and blue, like the user's Rosette stack
        let mut s = 5u32;
        let mut r = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 };
        for c in 0..3 { for v in img.data[c * w * h..(c + 1) * w * h].iter_mut() { *v = 0.05 + 0.001 * r(); } }
        for _ in 0..60 {
            let (x0, y0, a) = (8.0 + r() * 184.0, 8.0 + r() * 134.0, 0.1 + 0.4 * r());
            for y in (y0 as usize - 4)..(y0 as usize + 5) { for x in (x0 as usize - 4)..(x0 as usize + 5) {
                let d = (x as f32 - x0).powi(2) + (y as f32 - y0).powi(2);
                for c in 0..3 { img.data[c * w * h + y * w + x] += a * tint[c] * (-d / 2.0).exp(); }
            }}
        }
        let f = star_white_balance(&mut img).unwrap();
        // factors undo the tint up to a common scale: f ∝ 1/tint, largest = 1
        for c in 0..3 { assert!((f[c] * tint[c] / (f[0] * tint[0]) - 1.0).abs() < 0.03, "{f:?}"); }
        assert!(f.iter().cloned().fold(0.0, f32::max) == 1.0);
        assert!(star_white_balance(&mut Image::new(50, 50, 3)).is_err());
    }

    #[test]
    fn color_calibration_neutralises_white() {
        let mut i = img(20, 20, 3, |c, x, y| 0.1 + if x < 5 && y < 5 { [0.4, 0.3, 0.2][c] } else { 0.0 });
        let (white, bg) = (Rect { x: 0, y: 0, w: 5, h: 5 }, Rect { x: 10, y: 10, w: 10, h: 10 });
        color_calibration(&mut i, white, 0.0, 1.0, bg, 0.0, 1.0).unwrap();
        let (w, b) = (channel_means(&i, white, 0.0, 1.0).unwrap(), channel_means(&i, bg, 0.0, 1.0).unwrap());
        let s = [w[0] - b[0], w[1] - b[1], w[2] - b[2]];
        assert!((s[0] - s[1]).abs() < 1e-5 && (s[1] - s[2]).abs() < 1e-5, "{s:?}");
    }

    #[test]
    fn scnr_neutral_methods() {
        let mut i = img(3, 1, 3, |c, x, _| [[0.5, 0.5, 0.5], [0.2, 0.6, 0.4], [0.2, 0.1, 0.4]][x][c]);
        scnr(&mut i, ScnrMethod::AverageNeutral, 1.0).unwrap();
        assert_eq!([i.data[3], i.data[4], i.data[5]], [0.5, 0.3, 0.1]); // grey kept; green capped; low green untouched
        let mut j = img(1, 1, 3, |c, _, _| [0.2, 0.6, 0.4][c]);
        scnr(&mut j, ScnrMethod::MaximumNeutral, 0.5).unwrap();
        assert!((j.data[1] - 0.5).abs() < 1e-6);
    }
}
