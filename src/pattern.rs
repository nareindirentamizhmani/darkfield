//! Line-pattern correction: LinearDefectDetection (LDD) and LinearPatternSubtraction (LPS), after the official
//! tutorial https://pixinsight.com/tutorials/LDD-LPS/ (research/official-tutorials-and-releases.md §2; the scripts'
//! sources are not read). Work happens on the small-scale image (input minus the starlet residual after
//! `layers_to_remove` layers), so gradients and nebulae don't bias the per-line statistics; bright pixels are rejected
//! per line so stars don't either. Rows are handled by transposing. See SPEC.md "Line pattern correction".
use crate::{cosmetic::Defect, denoise, median, median_sigma, progress::Progress, Image};
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LddParams { pub columns: bool, pub layers_to_remove: usize /*9*/, pub rejection: f32 /*3 design*/, pub entire_threshold: f32 /*3 design*/,
    pub partial: Option<Partial> }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Partial { pub threshold: f32 /*4*/, pub shift: usize /*50*/ }

impl Default for LddParams {
    /// Tutorial: 9 layers. Thresholds are design choices inside the tutorial's 3–7 σ range: rejection 3, entire-line
    /// threshold 4.5 (a two-sided 3σ cut flags ~0.27 % of clean lines, about 12 false columns on a 4656-px frame;
    /// 4.5σ gives ~0.03 on that width), partial lines off.
    fn default() -> Self { Self { columns: true, layers_to_remove: 9, rejection: 3.0, entire_threshold: 4.5, partial: None } }
}
impl Default for Partial { fn default() -> Self { Self { threshold: 4.0, shift: 50 } } }

pub struct LddResult { pub defects: Vec<Defect>, pub line_model: Image, pub detection: Image }

#[derive(Clone, Debug, PartialEq)]
pub struct LpsParams { pub columns: bool, pub layers_to_remove: usize, pub rejection: f32, pub global_rejection: Option<f32>,
    pub whole_image: bool, pub defects: Vec<Defect>, pub background: Option<(usize, usize, usize, usize)> }

impl Default for LpsParams {
    fn default() -> Self { Self { columns: true, layers_to_remove: 9, rejection: 3.0, global_rejection: None, whole_image: true, defects: vec![], background: None } }
}

/// Mono working plane in "columns" orientation (lines are columns of a w×h plane): rows are transposed.
/// No-data pixels (a flat stacking border: 0, or a constant after the stacker's rescale) are NaN: every channel equals
/// that channel's most common value (≥ 0.5 % of a 1-in-7 sample) over the pixel's whole 5×5 neighbourhood. The area test
/// keeps quantised sky on raw integer frames (the mode is ~10 % of an M101 light, scattered) as data (design).
fn plane(img: &Image, columns: bool) -> (Vec<f32>, usize, usize) {
    let mut l = if img.channels == 1 { img.data.clone() } else { img.luminance() };
    let (w, h) = (img.width, img.height);
    let n = w * h;
    let modes: Vec<Option<f32>> = img.data.chunks(n.max(1)).map(|ch| {
        let mut m = std::collections::HashMap::new();
        for v in ch.iter().step_by(7) { *m.entry(v.to_bits()).or_insert(0usize) += 1; }
        let k = n.div_ceil(7);
        m.into_iter().max_by_key(|e| e.1).filter(|e| e.1 * 200 >= k && e.1 < k).map(|e| f32::from_bits(e.0))
    }).collect();
    if n > 0 && modes.iter().all(|m| m.is_some()) {
        let border = |i: usize| modes.iter().enumerate().all(|(c, m)| img.data[c * n + i] == m.unwrap());
        let flat: Vec<bool> = (0..n).into_par_iter().map(border).collect();
        // whole 5×5 neighbourhood (clamped at the frame edge) on the border value: real borders are areas, while equal
        // quantised sky values form only small clusters
        // then grown back by 2 px over pixels on the border value (an opening), so the area's own edge is included
        let nb = |x: isize, y: isize, dx: isize, dy: isize| (y + dy).clamp(0, h as isize - 1) as usize * w + (x + dx).clamp(0, w as isize - 1) as usize;
        let core: Vec<bool> = (0..n).into_par_iter().map(|i| { let (x, y) = ((i % w) as isize, (i / w) as isize);
            (-2..=2).all(|dy| (-2..=2).all(|dx| flat[nb(x, y, dx, dy)])) }).collect();
        l.par_iter_mut().enumerate().for_each(|(i, v)| { let (x, y) = ((i % w) as isize, (i / w) as isize);
            if flat[i] && (-2..=2).any(|dy| (-2..=2).any(|dx| core[nb(x, y, dx, dy)])) { *v = f32::NAN; } });
    }
    if columns { return (l, img.width, img.height); }
    let (w, h) = (img.width, img.height);
    ((0..w * h).map(|i| l[(i % h) * w + i / h]).collect(), h, w)
}

fn untranspose(p: &[f32], w: usize, h: usize, columns: bool) -> Vec<f32> {
    if columns { return p.to_vec(); }
    // p is h_orig × w_orig stored as lines-are-columns with width = h_orig
    (0..w * h).map(|i| p[(i % w) * h + i / w]).collect()
}

/// Small-scale image: structures of 1 … 2^(layers−2) px, i.e. the input minus the starlet residual after
/// `layers − 1` layers (tutorial: "layers to remove 9" leaves 1–128 px; starlet = PixInsight's usual multiscale
/// transform, design). A least-squares plane is removed first, because the starlet's mirrored border folds a linear
/// gradient into a kink that would read as a pattern in the edge lines (design). Layers are capped where the scale
/// exceeds the image.
fn small_scale(p: &[f32], w: usize, h: usize, layers: usize) -> Vec<f32> {
    let cap = (usize::BITS - w.max(h).leading_zeros()) as usize;
    let n = (layers.saturating_sub(1)).min(cap).max(1);
    // no data (NaN, see `plane`): excluded from the fit, filled with the plane before the starlet so a border step
    // can't bleed into nearby lines, and NaN in the result (design)
    let gap = |v: f32| !v.is_finite();
    // plane z = a + b·x + c·y over the data pixels, centred on their mean position (diagonal normal equations;
    // ponytail: ignores the x·y cross term, exact for rectangular data areas)
    let (mut cx, mut cy, mut cn) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &v) in p.iter().enumerate() { if !gap(v) { cx += (i % w) as f64; cy += (i / w) as f64; cn += 1.0; } }
    let (cx, cy) = if cn > 0.0 { (cx / cn, cy / cn) } else { (0.0, 0.0) };
    let (mut s0, mut sx, mut sy, mut n0, mut xx, mut yy) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, &v) in p.iter().enumerate() {
        if gap(v) { continue; }
        let (x, y) = ((i % w) as f64 - cx, (i / w) as f64 - cy);
        s0 += v as f64; sx += v as f64 * x; sy += v as f64 * y; n0 += 1.0; xx += x * x; yy += y * y;
    }
    let (a, b, c) = if n0 > 0.0 { (s0 / n0, if xx > 0.0 { sx / xx } else { 0.0 }, if yy > 0.0 { sy / yy } else { 0.0 }) } else { (0.0, 0.0, 0.0) };
    let q: Vec<f32> = p.iter().enumerate().map(|(i, &v)| if gap(v) { 0.0 } else { v - (a + b * ((i % w) as f64 - cx) + c * ((i / w) as f64 - cy)) as f32 }).collect();
    let (_, res) = denoise::starlet(&q, w, h, n);
    q.iter().zip(&res).zip(p).map(|((a, b), &v)| if gap(v) { f32::NAN } else { a - b }).collect()
}

/// Global background σ of the small-scale image: from the reference area if given (in original coordinates), else
/// the whole image (1.4826·MAD).
fn bg_sigma(ss: &[f32], w: usize, h: usize, columns: bool, bg: Option<(usize, usize, usize, usize)>) -> Result<(f32, f32), String> {
    let (med, sig) = match bg {
        Some((x, y, bw, bh)) => {
            let (ow, oh) = if columns { (w, h) } else { (h, w) };
            if bw == 0 || bh == 0 || x + bw > ow || y + bh > oh { return Err("background reference area lies outside the image".into()); }
            let v: Vec<f32> = (y..y + bh).flat_map(|yy| (x..x + bw).map(move |xx| (xx, yy)))
                .map(|(xx, yy)| if columns { ss[yy * w + xx] } else { ss[xx * w + yy] }).collect();
            median_sigma(&v)
        }
        None => median_sigma(ss),
    };
    if !sig.is_finite() { return Err("image has no finite pixels".into()); }
    Ok((med, sig.max(1e-12)))
}

/// Per-line (column) median of the small-scale image after rejecting values > that line's median + k·σ (stars).
/// Relative to the line's own median, not the global one: a global cut clips each line's upper tail by an amount that
/// depends on the line's offset, which biases exactly the pattern being measured (found in `lps_removes_pattern`).
fn line_medians(ss: &[f32], w: usize, h: usize, sig: f32, k: f32, range: impl Fn(usize) -> (usize, usize) + Sync) -> Vec<f32> {
    (0..w).into_par_iter().map(|x| {
        let (a, b) = range(x);
        let v: Vec<f32> = (a..=b.min(h - 1)).map(|y| ss[y * w + x]).filter(|v| v.is_finite()).collect();
        if v.len() * 2 < b.min(h - 1) + 1 - a { return f32::NAN; } // mostly no data (ragged border): unreliable, skip
        let hi = median(&v) + k * sig;
        let v: Vec<f32> = v.into_iter().filter(|v| *v <= hi).collect();
        if v.is_empty() { 0.0 } else { median(&v) }
    }).collect()
}

/// Line-scale part of a line model: each value minus the median of the lines within ±16 (design). The starlet residual
/// leaves smooth trends (border effects, gradients that the 2^9 scale does not fully absorb) in the per-line medians;
/// only line-to-line structure is a pattern. Adjacent defective lines (up to ~15 in a row) survive the median.
fn detrend(m: &[f32], r: usize) -> Vec<f32> {
    // window mirrored at the ends (a one-sided window is biased by a slope there; design); NaN lines are skipped
    let n = m.len() as isize;
    let at = |j: isize| m[(if j < 0 { -j } else if j >= n { 2 * (n - 1) - j } else { j }).clamp(0, n - 1) as usize];
    (0..m.len()).into_par_iter().map(|i| {
        let w: Vec<f32> = (i as isize - r as isize..=i as isize + r as isize).map(at).collect();
        m[i] - median(&w)
    }).collect()
}

fn check(img: &Image, layers: usize, rejection: f32) -> Result<(), String> {
    if img.width < 3 || img.height < 3 || img.data.len() != img.width * img.height * img.channels { return Err("image too small for line-pattern detection (need ≥ 3×3)".into()); }
    if layers == 0 || layers > 12 { return Err("layers to remove must be 1–12".into()); }
    if !(rejection > 0.0 && rejection.is_finite()) { return Err("rejection limit must be > 0 σ".into()); }
    Ok(())
}

/// LinearDefectDetection on a reference (an unregistered integration of the frames, tutorial step 1).
/// line_model: per-line rejected median broadcast down each line (original orientation); detection: entire defects 1,
/// partial-line segments 0.5, else 0.
pub fn detect(reference: &Image, p: &LddParams) -> Result<LddResult, String> { detect_with(reference, p, Progress::none()) }

pub fn detect_with(reference: &Image, p: &LddParams, progress: &Progress) -> Result<LddResult, String> {
    check(reference, p.layers_to_remove, p.rejection)?;
    if !(p.entire_threshold > 0.0 && p.entire_threshold.is_finite()) { return Err("entire-line threshold must be > 0 σ".into()); }
    if let Some(q) = p.partial { if !(q.threshold > 0.0 && q.threshold.is_finite()) || q.shift < 2 { return Err("partial-line threshold must be > 0 and shift ≥ 2".into()); } }
    let (lp, w, h) = plane(reference, p.columns);
    let ss = small_scale(&lp, w, h, p.layers_to_remove);
    progress.check()?;
    let (med, sig) = bg_sigma(&ss, w, h, true, None)?;
    let model = detrend(&line_medians(&ss, w, h, sig, p.rejection, |_| (0, h - 1)), 16);
    // tutorial: MAD of the line model; lines beyond the threshold are defective
    let (mm, ms) = median_sigma(&model);
    let ms = ms.max(1e-12);
    let mut defects = vec![];
    let mut det = vec![0.0f32; w * h];
    for (x, &m) in model.iter().enumerate() {
        if (m - mm).abs() > p.entire_threshold * ms {
            defects.push(Defect { row: !p.columns, pos: x, range: None });
            for y in 0..h { det[y * w + x] = 1.0; }
        }
    }
    if let Some(q) = p.partial {
        // tutorial: vertical-line median filter, shift-subtract, binarise at median + kσ, close, keep segments > shift/2
        progress.check()?;
        progress.set(0.5, "LDD: partial lines");
        let r = (q.shift / 2).max(1);
        // entire defects corrected first, so the shift-subtract below never sees them as neighbours
        let full: std::collections::HashSet<usize> = defects.iter().map(|d| d.pos).collect();
        // star pixels are dropped (NaN) so stars don't leak into the vertical medians: a pixel within 6 px (the core and
        // the dark starlet ring the large-scale removal leaves around it) of a "blob" — beyond median ± rejection·σ
        // together with a horizontal neighbour (lines are 1 px wide, stars are not; design) — is a star pixel
        let (hi, lo) = (med + p.rejection * sig, med - p.rejection * sig);
        let core: Vec<bool> = (0..w * h).into_par_iter().map(|i| {
            let x = i % w;
            let out = |v: f32| v > hi || v < lo;
            out(ss[i]) && ((x > 0 && out(ss[i - 1])) || (x + 1 < w && out(ss[i + 1])))
        }).collect();
        // separable 13×13 dilation
        let dil = |src: &[bool], horiz: bool| -> Vec<bool> { (0..w * h).into_par_iter().map(|i| {
            let (x, y) = (i % w, i / w);
            if horiz { (x.saturating_sub(6)..=(x + 6).min(w - 1)).any(|xx| src[y * w + xx]) }
            else { (y.saturating_sub(6)..=(y + 6).min(h - 1)).any(|yy| src[yy * w + x]) }
        }).collect() };
        let star = dil(&dil(&core, true), false);
        let fixed: Vec<f32> = (0..w * h).map(|i| if star[i] { f32::NAN } else if full.contains(&(i % w)) { ss[i] - model[i % w] } else { ss[i] }).collect();
        // vertical running median of the remaining pixels, on every `st`-th row only: segments are > shift/2 long (design)
        let st = (q.shift / 10).max(1);
        let ys: Vec<usize> = (0..h).step_by(st).collect();
        let hs = ys.len();
        let vm: Vec<f32> = (0..w * hs).into_par_iter().map(|i| {
            let (x, y) = (i % w, ys[i / w]);
            let v: Vec<f32> = (y.saturating_sub(r)..=(y + r).min(h - 1)).map(|yy| fixed[yy * w + x]).filter(|v| v.is_finite()).collect();
            if v.len() * 2 < r { f32::NAN } else { median(&v) } // mostly star: no estimate
        }).collect();
        // reference: median of the columns within ±shift, excluding |dx| ≤ 2 (the tutorial's "shift"; a median over
        // ~2·shift columns ignores another defect nearby and follows smooth structure on both sides; design)
        let sh = q.shift as isize;
        let res: Vec<f32> = (0..w * hs).into_par_iter().map(|i| {
            let (x, row) = ((i % w) as isize, i / w);
            let v: Vec<f32> = (x - sh..=x + sh).filter(|xx| (xx - x).abs() > 2 && *xx >= 0 && *xx < w as isize)
                .map(|xx| vm[row * w + xx as usize]).filter(|v| v.is_finite()).collect();
            if v.is_empty() || !vm[i].is_finite() { f32::NAN } else { vm[i] - median(&v) }
        }).collect();
        progress.check()?;
        let (dm, ds) = median_sigma(&res);
        let ds = ds.max(1e-12);
        for x in 0..w {
            if full.contains(&x) { continue; }
            // binarise, close gaps ≤ shift/4 (design) and keep runs > shift/2 (tutorial), in sampled rows
            let on: Vec<bool> = (0..hs).map(|k| (res[k * w + x] - dm).abs() > q.threshold * ds).collect(); // NaN → off
            let gap = (q.shift / 4 / st).max(1);
            let mut k = 0;
            while k < hs {
                if !on[k] { k += 1; continue; }
                let (a, mut b) = (k, k);
                let mut j = k + 1;
                while j < hs && j <= b + gap + 1 { if on[j] { b = j; } j += 1; }
                k = b + 1;
                let (ya, yb) = (ys[a].saturating_sub(st / 2), (ys[b] + st / 2).min(h - 1));
                if yb - ya + 1 > q.shift / 2 {
                    defects.push(Defect { row: !p.columns, pos: x, range: Some((ya, yb)) });
                    for yy in ya..=yb { det[yy * w + x] = 0.5; }
                }
            }
        }
    }
    let mut lm = vec![0.0f32; w * h];
    lm.par_chunks_mut(w).for_each(|r| r.copy_from_slice(&model));
    let mk = |v: Vec<f32>| Image { data: untranspose(&v, reference.width, reference.height, p.columns), ..Image::new(reference.width, reference.height, 1) };
    defects.sort_by_key(|d| (d.pos, d.range));
    Ok(LddResult { defects, line_model: mk(lm), detection: mk(det) })
}

/// LinearPatternSubtraction. On each defective line (or every line with `whole_image`), subtracts the line's rejected
/// median of the small-scale image (over the defect's range for partial lines) and adds back the global median
/// (tutorial §3–§5). Rejection: values > median + `rejection`·σ per line; `global_rejection` additionally drops pixels
/// > median + k·σ of the whole small-scale image before the per-line pass. σ from the background area when given.
/// Returns (corrected image, pattern that was subtracted). Every channel gets the same pattern (computed on
/// luminance; design — LPS is for mono frames).
pub fn subtract(img: &Image, p: &LpsParams) -> Result<(Image, Image), String> { subtract_with(img, p, Progress::none()) }

pub fn subtract_with(img: &Image, p: &LpsParams, progress: &Progress) -> Result<(Image, Image), String> {
    check(img, p.layers_to_remove, p.rejection)?;
    if let Some(g) = p.global_rejection { if !(g > 0.0 && g.is_finite()) { return Err("global rejection limit must be > 0 σ".into()); } }
    if !p.whole_image && p.defects.is_empty() { return Err("no defects: give a defect table or use whole-image mode".into()); }
    let (lp, w, h) = plane(img, p.columns);
    for d in &p.defects {
        if d.row == p.columns { return Err(format!("defect {d:?} does not match the {} mode", if p.columns { "column" } else { "row" })); }
        if d.pos >= w || d.range.is_some_and(|(a, b)| a > b || b >= h) { return Err(format!("defect outside the image: {d:?}")); }
    }
    let mut ss = small_scale(&lp, w, h, p.layers_to_remove);
    progress.check()?;
    let (med, sig) = bg_sigma(&ss, w, h, p.columns, p.background)?;
    let nodata: Vec<bool> = ss.iter().map(|v| v.is_nan()).collect();
    if let Some(g) = p.global_rejection { let lim = med + g * sig; ss.iter_mut().for_each(|v| if *v > lim { *v = f32::NAN }); }
    let mut pat = vec![0.0f32; w * h];
    // pattern = rejected line median relative to the global median (tutorial: "global median elsewhere")
    let mut apply = |x: usize, a: usize, b: usize, m: f32| if m.is_finite() { for y in a..=b { pat[y * w + x] = m - med; } };
    if p.whole_image {
        // detrended like detection: smooth trends (vignetting at the frame edge) are not a line pattern (design)
        // ±64: wide enough that the window median's own noise is smooth, not a new line pattern
        let lm = detrend(&line_medians(&ss, w, h, sig, p.rejection, |_| (0, h - 1)), 64);
        for (x, m) in lm.into_iter().enumerate() { apply(x, 0, h - 1, m + med); }
    }
    let mut cache: std::collections::HashMap<(usize, usize), Vec<f32>> = Default::default();
    for d in &p.defects {
        let (a, b) = d.range.unwrap_or((0, h - 1));
        let lm = cache.entry((a, b)).or_insert_with(|| line_medians(&ss, w, h, sig, p.rejection, |_| (a, b)));
        apply(d.pos, a, b, lm[d.pos]);
    }
    // no-data pixels (NaN in the small-scale image) are left untouched
    pat.iter_mut().zip(&nodata).for_each(|(q, &g)| if g { *q = 0.0 });
    let pat = untranspose(&pat, img.width, img.height, p.columns);
    let n = img.width * img.height;
    let mut out = img.clone();
    out.data.par_chunks_mut(n).for_each(|c| c.iter_mut().zip(&pat).for_each(|(v, q)| *v -= q));
    Ok((out, Image { data: pat, ..Image::new(img.width, img.height, 1) }))
}

/// Defect table text in CosmeticCorrection format (round-trips through cosmetic::parse_defects).
pub fn defects_to_text(d: &[Defect]) -> String {
    d.iter().map(|d| {
        let k = if d.row { "Row" } else { "Col" };
        match d.range { Some((a, b)) => format!("{k} {} {a} {b}\n", d.pos), None => format!("{k} {}\n", d.pos) }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cosmetic, synth::Rng};

    /// 512² frame: sky 0.1 + gradient + σ = 0.002 noise + 40 stars; planted column offsets +3σ at 5 columns.
    fn frame(seed: u64, cols: &[usize], amp: f32, partial: Option<(usize, usize, usize)>) -> (Image, Vec<(usize, usize)>) {
        let (w, h) = (512, 512);
        let mut r = Rng::new(seed);
        let mut img = Image::new(w, h, 1);
        let stars: Vec<(usize, usize)> = (0..40).map(|_| (20 + (r.uniform() * 472.0) as usize, 20 + (r.uniform() * 472.0) as usize)).collect();
        for (i, v) in img.data.iter_mut().enumerate() {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            *v = 0.1 + 0.02 * x / 512.0 + 0.01 * y / 512.0 + 0.002 * r.normal() as f32;
            for &(sx, sy) in &stars { let d2 = (x - sx as f32).powi(2) + (y - sy as f32).powi(2); if d2 < 64.0 { *v += 0.3 * (-d2 / 4.5).exp(); } }
        }
        for &c in cols { for y in 0..h { img.data[y * w + c] += amp * 0.002; } }
        if let Some((c, a, b)) = partial { for y in a..=b { img.data[y * w + c] += 5.0 * 0.002; } }
        (img, stars)
    }

    #[test]
    fn ldd_finds_planted_columns() {
        // P07 §6: 5 columns at +3σ_bg. A per-column median over 512 px has σ ≈ 0.002·1.25/√512, so 3σ_bg is a
        // ~34σ line-model outlier; the test also checks no false positives with the defaults.
        let cols = [37, 120, 255, 256, 400];
        let (img, _) = frame(1, &cols, 3.0, None);
        let r = detect(&img, &LddParams::default()).unwrap();
        let found: Vec<usize> = r.defects.iter().map(|d| d.pos).collect();
        assert_eq!(found, cols, "{:?}", r.defects);
        assert!(r.defects.iter().all(|d| !d.row && d.range.is_none()));
        assert_eq!(r.detection.data.iter().filter(|&&v| v == 1.0).count(), 5 * 512);
        // partial line, rows 100–300 on column 300, shift 50
        let (img, _) = frame(2, &cols, 3.0, Some((300, 100, 300)));
        let r = detect(&img, &LddParams { partial: Some(Partial::default()), ..Default::default() }).unwrap();
        let part: Vec<&Defect> = r.defects.iter().filter(|d| d.range.is_some()).collect();
        assert_eq!(part.len(), 1, "{:?}", r.defects);
        let (a, b) = part[0].range.unwrap();
        assert_eq!(part[0].pos, 300);
        assert!(a.abs_diff(100) <= 25 && b.abs_diff(300) <= 25, "{a}..{b}");
        // rows: transpose of the same planted set
        let t = Image { data: (0..512 * 512).map(|i| img.data[(i % 512) * 512 + i / 512]).collect(), ..img.clone() };
        let r = detect(&t, &LddParams { columns: false, ..Default::default() }).unwrap();
        assert_eq!(r.defects.iter().map(|d| (d.row, d.pos)).collect::<Vec<_>>(), cols.iter().map(|&c| (true, c)).collect::<Vec<_>>());
    }

    #[test]
    fn ldd_no_false_positives_clean_wide() {
        // clean frames at M101 width: count false columns with the default 4.5σ threshold over several seeds
        let mut fp = 0;
        for s in 0..3u64 {
            let mut r = Rng::new(50 + s);
            let img = Image { data: (0..4656 * 64).map(|_| 0.1 + 0.002 * r.normal() as f32).collect(), ..Image::new(4656, 64, 1) };
            fp += detect(&img, &LddParams::default()).unwrap().defects.len();
        }
        eprintln!("clean 3×4656 columns: {fp} false defects");
        assert!(fp <= 1, "{fp} false columns over 3×4656");
    }

    #[test]
    fn lps_removes_pattern() {
        let mut r = Rng::new(9);
        let offs: Vec<f32> = (0..512).map(|_| 0.004 * r.normal() as f32).collect(); // banding: every column
        let (mut img, stars) = frame(3, &[], 0.0, None); // same seed as the floor frame below
        for (i, v) in img.data.iter_mut().enumerate() { *v += offs[i % 512]; }
        let colrms = |im: &Image| {
            // column medians without star pixels (> column median + 5σ), as LPS's own rejection does
            let m: Vec<f32> = (0..512).map(|x| { let c: Vec<f32> = (0..512).map(|y| im.data[y * 512 + x]).collect();
                let m0 = median(&c); median(&c.into_iter().filter(|v| *v < m0 + 0.01).collect::<Vec<_>>()) }).collect();
            // remove the smooth gradient with a centred ±16 running mean; interior columns only (a truncated window at the
            // edges is biased by the gradient itself)
            (16..496usize).map(|x| { let loc = m[x - 16..=x + 16].iter().sum::<f32>() / 33.0; (m[x] - loc).powi(2) }).sum::<f32>().sqrt() / 480f32.sqrt()
        };
        // noise floor = the same metric on the same frame without the pattern (stars, noise and gradient identical)
        let floor = colrms(&frame(3, &[], 0.0, None).0);
        let before = colrms(&img);
        let (o, pat) = subtract(&img, &LpsParams::default()).unwrap();
        let after = colrms(&o);
        let err = (0..512).map(|x| (pat.data[x] - offs[x]).powi(2)).sum::<f32>().sqrt() / 512f32.sqrt();
        eprintln!("column-median RMS before {before:.2e}, after {after:.2e}, noise floor {floor:.2e}; pattern error RMS {err:.2e}");
        assert!(after < 1.2 * floor, "{after} vs floor {floor}");
        // stars untouched: aperture flux minus local pattern change < 1 %
        for &(sx, sy) in stars.iter().take(20) {
            let fl = |im: &Image| (sy - 3..=sy + 3).flat_map(|y| (sx - 3..=sx + 3).map(move |x| (x, y))).map(|(x, y)| im.data[y * 512 + x] - 0.1).sum::<f32>();
            let expected = fl(&img) - (sy - 3..=sy + 3).flat_map(|y| (sx - 3..=sx + 3).map(move |x| (x, y))).map(|(x, y)| pat.data[y * 512 + x]).sum::<f32>();
            assert!((fl(&o) - expected).abs() < 1e-4);
            let star_flux = fl(&img) - 49.0 * 0.03;
            assert!(((fl(&o) - fl(&img)) - (-(sy - 3..=sy + 3).flat_map(|_| sx - 3..=sx + 3).map(|x| offs[x]).sum::<f32>())).abs() < 0.01 * star_flux.abs().max(1.0));
        }
        // defect-table mode touches only listed columns; partial range only that range
        let (img, _) = frame(4, &[100], 3.0, Some((200, 50, 150)));
        let d = vec![Defect { row: false, pos: 100, range: None }, Defect { row: false, pos: 200, range: Some((50, 150)) }];
        let (o, pat) = subtract(&img, &LpsParams { whole_image: false, defects: d, ..Default::default() }).unwrap();
        assert!(pat.data.iter().enumerate().all(|(i, &v)| v == 0.0 || i % 512 == 100 || (i % 512 == 200 && (50..=150).contains(&(i / 512)))));
        let colmean = |im: &Image, x: usize, a: usize, b: usize| (a..=b).map(|y| im.data[y * 512 + x]).sum::<f32>() / (b - a + 1) as f32;
        assert!((colmean(&o, 100, 0, 511) - colmean(&o, 99, 0, 511)).abs() < 0.0015);
        assert!((colmean(&o, 200, 50, 150) - colmean(&o, 201, 50, 150)).abs() < 0.0015);
    }

    #[test]
    fn ldd_table_roundtrips_cosmetic() {
        let d = vec![Defect { row: false, pos: 7, range: None }, Defect { row: true, pos: 3, range: Some((10, 20)) }];
        assert_eq!(cosmetic::parse_defects(&defects_to_text(&d)).unwrap(), d);
        assert_eq!(defects_to_text(&[]), "");
    }

    #[test]
    fn pattern_edge_cases() {
        let p = LddParams::default();
        assert!(detect(&Image::new(1, 1, 1), &p).is_err());
        assert!(detect(&Image::new(0, 0, 1), &p).is_err());
        assert!(detect(&Image::new(16, 16, 1), &LddParams { layers_to_remove: 0, ..p }).is_err());
        assert!(detect(&Image::new(16, 16, 1), &LddParams { rejection: f32::NAN, ..p }).is_err());
        assert!(detect(&Image::new(16, 16, 1), &LddParams { partial: Some(Partial { threshold: 4.0, shift: 0 }), ..p }).is_err());
        // flat (zero-noise) and RGB inputs don't panic; NaN pixels stay NaN
        assert!(detect(&Image::new(16, 16, 1), &p).unwrap().defects.is_empty());
        let mut rgb = Image::new(20, 12, 3);
        rgb.data[5] = f32::NAN;
        let r = detect(&rgb, &LddParams { columns: false, ..p }).unwrap();
        assert_eq!((r.line_model.width, r.line_model.height), (20, 12));
        let (o, _) = subtract(&rgb, &LpsParams::default()).unwrap();
        assert!(o.data[5].is_nan() && o.data.iter().enumerate().all(|(i, v)| i == 5 || v.is_finite()));
        let lp = LpsParams { whole_image: false, ..Default::default() };
        assert!(subtract(&rgb, &lp).is_err());
        assert!(subtract(&rgb, &LpsParams { defects: vec![Defect { row: false, pos: 30, range: None }], ..lp.clone() }).is_err());
        assert!(subtract(&rgb, &LpsParams { defects: vec![Defect { row: true, pos: 3, range: None }], ..lp.clone() }).is_err());
        assert!(subtract(&rgb, &LpsParams { background: Some((15, 0, 10, 4)), ..Default::default() }).is_err());
        assert!(subtract(&rgb, &LpsParams { global_rejection: Some(-1.0), ..Default::default() }).is_err());
        // zero stacking border: stays zero and doesn't shift the columns next to it
        let (mut f, _) = frame(7, &[], 0.0, None);
        let w = f.width;
        for y in 0..f.height { for x in 0..40 { f.data[y * w + x] = 1.6e-4; } } // constant border after a rescale
        let (o, _) = subtract(&f, &LpsParams::default()).unwrap();
        let col = |im: &Image, x: usize| median(&(0..im.height).map(|y| im.data[y * w + x]).collect::<Vec<_>>());
        assert!((0..40).all(|x| col(&o, x) == 1.6e-4));
        let near = (40..60).map(|x| (col(&o, x) - col(&f, x)).abs()).fold(0.0f32, f32::max);
        assert!(near < 5e-4, "columns next to the border shifted by {near}");
        // quantised mono sky (raw integer frame): the common value is scattered, not a border, so nothing is skipped
        let mut q = frame(8, &[], 0.0, None).0;
        q.data.iter_mut().for_each(|v| *v = (*v / 0.002).round() * 0.002); // σ = 1 step: the mode is ~20 % of pixels
        let (lq, _, _) = plane(&q, true);
        assert!(lq.iter().all(|v| v.is_finite()), "{} quantised sky pixels taken for no data", lq.iter().filter(|v| v.is_nan()).count());
        let pr = Progress::new();
        pr.cancel();
        assert!(detect_with(&Image::new(64, 64, 1), &p, &pr).is_err() && subtract_with(&Image::new(64, 64, 1), &LpsParams::default(), &pr).is_err());
    }
}
