//! Operation registry: one typed, serialisable `Op` per image edit the GUI can make (plan/reqs/P22 §4.1–4.3).
//! `Op::run` is the exact engine call the GUI closure made (bit-identical, guarded by `op_parity_all_variants`), so
//! History, presets and workflows can replay edits. Text form is hand-written (no serde; P22 §4.3), one op per line:
//! `<key> k=v …`, values are numbers, `true`/`false`, `none`, `"strings"` (`\"`, `\\` escapes), `[lists]` and
//! `name(k=v,…)` structs. Missing keys take the engine default; unknown or duplicate keys are errors.
//! Each later package adds its variant here with all five arms, a text form and a round-trip test line.
//! `geometric` (moves pixels: crop, rotation, resampling) is a sixth flag: those ops are never masked and clear the selections.
use crate::{
    color, contrast::{self, HdrmtParams, LheParams, Midtones, UsmParams}, cosmetic, deconv, denoise, edit::{self, Rect, ScnrMethod}, geometry::{self, BinMode, FastRot, KeepAspect, ResampleSize},
    gradient::{self, Correction, GradientParams}, interp::{Algo, InterpOpts}, io,
    mask::{self, RangeParams, StarParams}, narrowband::{self, CmsParams, LrgbParams, NbNormParams, Neutral, Palette}, pixelmath, process, progress::Progress,
    stretch::{self, AsParams, LfhhParams, MasParams, MaskType, Membership, MsParams}, text, Cfa, Image,
};
use std::path::PathBuf;

type R<T> = Result<T, String>;

pub struct OpOutput {
    pub image: Image,
    /// Info lines the GUI logs after the edit (white-balance factors, model stats, pixels corrected).
    pub log: Vec<String>,
    /// Gradient removal: the rendered background model.
    pub extra: Option<Image>,
    /// AdaptiveStretch: its transfer curve (≤ 64 points), drawn in the card and offered to Curves.
    pub curve: Option<Vec<(f32, f32)>>,
}

/// Noise-derived AdaptiveStretch threshold = this × the per-pixel noise σ of the luminance (design choice, ledger
/// ruling: the dump's 1e-3 left the Rosette sky at 0.011). 1σ gives sky 0.15–0.17 on the neutralized Rosette and 0.16 on
/// M101 (realdata_p04_adaptive_threshold_probe, realdata_p04_masked_adaptive_neutral_probe).
pub const AS_AUTO_K: f64 = 1.0;

/// Rectangle as fractions 0..1 of width and height, so a workflow replays on other image sizes (design choice).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FRect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

impl FRect {
    pub fn from_rect(r: Rect, w: usize, h: usize) -> Self {
        let (fw, fh) = (w.max(1) as f64, h.max(1) as f64);
        Self { x: (r.x as f64 / fw) as f32, y: (r.y as f64 / fh) as f32, w: (r.w as f64 / fw) as f32, h: (r.h as f64 / fh) as f32 }
    }
    /// floor(x·W) .. ceil((x+w)·W) with a 0.01 px tolerance (f32 fractions must give back the original pixel rect),
    /// clamped to the image and at least 1 px. None for an empty image or non-finite fractions.
    pub fn to_rect(&self, w: usize, h: usize) -> Option<Rect> {
        if w == 0 || h == 0 || ![self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite()) { return None; }
        const EPS: f64 = 0.01;
        let span = |a: f32, l: f32, n: usize| {
            let (a, l, nf) = (a as f64, l as f64, n as f64);
            let lo = ((a * nf + EPS).floor().max(0.0) as usize).min(n - 1);
            let hi = (((a + l) * nf - EPS).ceil().max(0.0) as usize).clamp(lo + 1, n);
            (lo, hi - lo)
        };
        let ((x, rw), (y, rh)) = (span(self.x, self.w, w), span(self.y, self.h, h));
        Some(Rect { x, y, w: rw, h: rh })
    }
}

/// How a mask was made, so it can be re-derived from the image at replay time (P22 §4.1).
#[derive(Clone, Debug, PartialEq)]
pub enum MaskSpec { Star(StarParams), Range(RangeParams) }

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Masked { pub mask: Option<MaskSpec>, pub invert: bool }

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Cosmetic(cosmetic::Params),
    /// None = the header's CFA pattern.
    /// `method`: VNG (default for new edits), Bilinear (what workflows saved before P06 replay as), Superpixel (half size).
    Debayer { pattern: Option<String>, method: crate::debayer::Method },
    Crop(FRect),
    Gradient { p: GradientParams, protect: Vec<FRect> },
    BackgroundNeutralization { r: FRect, hi: f32 },
    StarWhiteBalance,
    ColorCalibration { white: FRect, w_hi: f32, bg: FRect, b_hi: f32 },
    Scnr { method: ScnrMethod, amount: f32 },
    Saturation { amount: f32, reds_only: bool, protect: f32 },
    Deconvolution(deconv::Params),
    AutoHistogram { target: f32, lo: f32, hi: f32 },
    AutoStretch { target: f32, linked: bool },
    Arcsinh { stretch: f32, black: f32 },
    Ghs(edit::Ghs),
    HistogramTransform(process::Stretch),
    /// Curve points (process::Curve's fields are private).
    Curves { points: Vec<(f32, f32)> },
    NoiseReduction(denoise::Params),
    /// MultiscaleTGVDenoise (P07a); the GUI exposes strength, chrominance, smoothness, amount and scales.
    Tgv(crate::tgv::TgvParams),
    /// MultiscaleMedianTransform noise reduction at a strength preset (`MmtParams::preset`).
    MedianNr { strength: f32 },
    /// MureDenoise (P07b), mono only; gain e-/DN (16-bit DN), read noise DN, frames combined, interpolation keyword.
    Mure { gain: f32, sigma: f32, combination: usize, cycle_spins: usize },
    /// LinearPatternSubtraction (P07b): remove column (or row) pattern over the whole image.
    LinePattern { columns: bool, layers: usize },
    StarReduction { star: StarParams, iterations: usize, amount: f32 },
    /// Operands are loaded from their paths at run time.
    PixelMath { exprs: Vec<String>, operands: Vec<(String, PathBuf)> },
    /// Lossless 90°/180°/mirror (FastRotation).
    FastRotate(FastRot),
    /// Rotation about the centre, canvas grows, black fill; exact quarter turns go lossless (optimizeFast).
    Rotate { angle: f64, clockwise: bool, interp: InterpOpts },
    Resample { size: ResampleSize, interp: InterpOpts },
    /// Factor −2…−256 bins, 2…256 replicates (IntegerResample).
    IntegerResample { factor: i32, mode: BinMode, gamma: bool },
    /// Crop to the largest rectangle without stacking-edge no-data (geometry::auto_crop).
    AutoCrop,
    /// LocalHistogramEqualization (contrast::local_hist_eq).
    LocalContrast(LheParams),
    /// HDRMultiscaleTransform (contrast::hdrmt).
    Hdrmt(HdrmtParams),
    UnsharpMask(UsmParams),
    /// ColorSaturation hue curve: (hue 0–1 on the R/Y/G/C/B/M axis, change −1…3) knots.
    /// `protect`: dark-sky protection L* (as `Saturation`).
    HueSaturation { curve: Vec<(f32, f32)>, hue_shift: f32, protect: f32 },
    /// LinearFit of every channel to channel `reference` (0 R, 1 G, 2 B) of the same image.
    LinearFit { reference: usize, reject_lo: f32, reject_hi: f32 },
    /// "Balance narrowband palette" (narrowband::nb_normalize).
    NbBalance { palette: Palette, p: NbNormParams },
    /// CorrectMagentaStars; the active mask comes in through `maskable`, not the engine's mask argument.
    MagentaStars(CmsParams),
    /// LRGBCombination of an L master (loaded from its path at run time) into the open RGB image
    /// (narrowband::lrgb_from_masters: aligns, crops, stretches L, and the RGB too when `stretch_rgb`).
    Lrgb { l: PathBuf, p: LrgbParams, stretch_rgb: bool },
    /// MultiscaleAdaptiveStretch ("Smart stretch"); `roi` = background reference (p.bg_roi is ignored).
    Mas { p: MasParams, roi: Option<FRect> },
    /// MaskedStretch; `roi` = background reference (p.roi is ignored).
    MaskedStretch { p: MsParams, roi: Option<FRect> },
    /// AdaptiveStretch; `threshold` None = derived from the image noise at run time (AS_AUTO_K × σ). p.noise_threshold
    /// and p.roi are ignored.
    AdaptiveStretch { threshold: Option<f64>, p: AsParams, roi: Option<FRect> },
    /// LocalFuzzyHistogramHyperbolization; `protect_stars` = default star mask (mask::star_mask) as its star mask.
    Lfhh { p: LfhhParams, protect_stars: bool },
    /// GHS on luminance with RGB scaled by the ratio (stretch::ghs_luminance).
    GhsLuminance(edit::Ghs),
    /// Text burn-in (text::burn): `at` (top-left) and `leader` as fractions of width/height, size in px, RGBA 0–255.
    Text { text: String, at: (f32, f32), leader: Option<(f32, f32)>, size: f32, rgba: [u8; 4], shadow: bool },
}

// ponytail: cosmetic::Params lacks PartialEq and engine files are off-limits in Part A; replace with a derive in cosmetic.rs
// (and delete this impl) when that file is next edited.
impl PartialEq for cosmetic::Params {
    fn eq(&self, o: &Self) -> bool {
        (self.amount, self.cfa, self.dark_hot, self.dark_cold, self.auto_hot, self.auto_cold) == (o.amount, o.cfa, o.dark_hot, o.dark_cold, o.auto_hot, o.auto_cold)
            && self.defects == o.defects
    }
}

fn out(image: Image) -> OpOutput { OpOutput { image, log: vec![], extra: None, curve: None } }
fn rect(f: &FRect, img: &Image) -> R<Rect> { f.to_rect(img.width, img.height).ok_or_else(|| "empty image or invalid area".to_string()) }
/// In-place engine call on a copy, as the GUI closures do.
fn edited(img: &Image, f: impl FnOnce(&mut Image) -> R<()>) -> R<OpOutput> { let mut o = img.clone(); f(&mut o).map(|_| out(o)) }

impl Op {
    /// Runs the same engine call the GUI made. Deconvolution and noise reduction poll `p` (cancel + fraction); the other
    /// engines check cancellation only on entry until they are retrofitted.
    pub fn run(&self, img: &Image, p: &Progress) -> R<OpOutput> {
        p.check()?;
        // some engines panic on empty planes (edit::auto_histogram's chunking); nothing to edit anyway
        if img.data.is_empty() { return Err("empty image".into()); }
        match self {
            Op::Cosmetic(cp) => cosmetic::correct(img, None, cp).map(|(o, n)| OpOutput { image: o, log: vec![format!("cosmetic: {n} pixels corrected")], extra: None, curve: None }),
            Op::Debayer { pattern, method } => {
                let c = match pattern { Some(s) => Cfa::bayer(s)?, None => img.cfa.clone().ok_or("no Bayer pattern in header")? };
                crate::debayer::debayer(img, &c, *method).map(out)
            }
            Op::Crop(r) => edit::crop(img, rect(r, img)?).map(out),
            Op::Gradient { p, protect } => {
                let prot = protect.iter().map(|r| rect(r, img)).collect::<R<Vec<_>>>()?;
                gradient::remove_gradient(img, p, &prot).map(|(o, bg, m)| OpOutput {
                    image: o, log: vec![format!("background model: degree {}, {}/{} samples used", m.degree, m.samples_used, m.samples_total)], extra: Some(bg), curve: None,
                })
            }
            Op::BackgroundNeutralization { r, hi } => { let r = rect(r, img)?; edited(img, |o| edit::background_neutralization(o, r, 0.0, *hi).map(|_| ())) }
            Op::StarWhiteBalance => {
                let mut o = img.clone();
                let f = edit::star_white_balance(&mut o)?;
                Ok(OpOutput { image: o, log: vec![format!("white balance factors R {:.3} G {:.3} B {:.3}", f[0], f[1], f[2])], extra: None, curve: None })
            }
            Op::ColorCalibration { white, w_hi, bg, b_hi } => {
                let (w, b) = (rect(white, img)?, rect(bg, img)?);
                edited(img, |o| edit::color_calibration(o, w, 0.0, *w_hi, b, 0.0, *b_hi).map(|_| ()))
            }
            Op::Scnr { method, amount } => edited(img, |o| edit::scnr(o, *method, *amount)),
            Op::Saturation { amount, reds_only, protect } => {
                // hue weight: a*b* hue ~ 0–60° (red) and 300–360° (magenta) full, fading out by 90°/270°
                let w = |h: f32| { let d = (h * 360.0).min(360.0 - h * 360.0); if d <= 60.0 { 1.0 } else if d >= 90.0 { 0.0 } else { (90.0 - d) / 30.0 } };
                if *reds_only { color::saturation(img, *amount, Some(&w), *protect) } else { color::saturation(img, *amount, None, *protect) }.map(out)
            }
            Op::Deconvolution(dp) => deconv::apply_with(img, dp, p).map(out),
            Op::AutoHistogram { target, lo, hi } => edited(img, |o| { edit::auto_histogram(o, *target, *lo, *hi, true); Ok(()) }),
            Op::AutoStretch { target, linked } => {
                // linked: per-channel black point (neutral sky), one shared midtones curve (keeps star/nebula colour balance)
                let s = if *linked && img.channels == 3 { process::auto_stretch_linked(img, *target) } else { process::auto_stretch_to(img, *target) };
                edited(img, |o| { process::histogram_transform(o, &s); Ok(()) })
            }
            Op::Arcsinh { stretch, black } => edited(img, |o| { edit::arcsinh_stretch(o, *stretch, *black); Ok(()) }),
            Op::Ghs(g) => edited(img, |o| edit::ghs(o, g)),
            Op::HistogramTransform(s) => edited(img, |o| { process::histogram_transform(o, &[*s]); Ok(()) }),
            Op::Curves { points } => { let c = process::Curve::new(points); edited(img, |o| { process::apply_curve(o, &c); Ok(()) }) }
            Op::NoiseReduction(np) => denoise::apply_with(img, np, p).map(out),
            Op::Tgv(t) => crate::tgv::apply(img, t, p).map(out),
            Op::MedianNr { strength } => denoise::apply_mmt_with(img, &denoise::MmtParams::preset(*strength), p).map(out),
            Op::Mure { gain, sigma, combination, cycle_spins } => {
                // REGINTRP from the image's own header (batch masters carry it); gain and noise are the user's
                let mut m = crate::mure::MureParams { combination: *combination, cycle_spins: *cycle_spins, ..Default::default() };
                if let Some(a) = img.keyword("REGINTRP").and_then(crate::mure::interp_from_keyword) { m.interp = a; }
                m.detector.gain = *gain; m.detector.sigma = *sigma;
                let (o, mn) = crate::mure::denoise_with(img, None, 65535.0, &m, p)?;
                // a wrong noise model (uncalibrated data with its bias, or a wrong gain) makes MURE add noise: refuse that
                let nz = |d: &[f32]| crate::grade::pixel_noise(d, img.width, 1);
                if nz(&o.data) > nz(&img.data) {
                    return Err("MURE made the image noisier: it needs calibrated data (bias/dark subtracted) and the camera's real gain and read noise".into());
                }
                Ok(OpOutput { image: o, log: vec![format!("MURE: method noise {mn:.2} DN")], extra: None, curve: None })
            }
            Op::LinePattern { columns, layers } => {
                let lp = crate::pattern::LpsParams { columns: *columns, layers_to_remove: *layers, ..Default::default() };
                crate::pattern::subtract_with(img, &lp, p).map(|(o, _)| out(o))
            }
            // its own star mask; the active mask is not applied on top (maskable = false)
            Op::StarReduction { star, iterations, amount } => mask::reduce_stars(img, &mask::star_mask(img, star), *iterations, *amount, star.scale).map(out),
            Op::PixelMath { exprs, operands } => {
                let ops = operands.iter().map(|(n, path)| io::load(path).map(|i| (n.as_str(), i)).map_err(|e| format!("operand {n} ({}): {e}", path.display())))
                    .collect::<R<Vec<_>>>()?;
                let refs: Vec<(&str, &Image)> = ops.iter().map(|(n, i)| (*n, i)).collect();
                pixelmath::run(&exprs.iter().map(String::as_str).collect::<Vec<_>>(), img, &refs).map(out)
            }
            Op::FastRotate(m) => Ok(out(geometry::fast_rotate(img, *m))),
            Op::Rotate { angle, clockwise, interp } => geometry::rotate_with(img, *angle, *clockwise, interp, true, [0.0; 3], p).map(out),
            Op::Resample { size, interp } => geometry::resample_with(img, *size, interp, p).map(out),
            Op::IntegerResample { factor, mode, gamma } => geometry::integer_resample(img, *factor, *mode, *gamma).map(out),
            Op::AutoCrop => geometry::auto_crop(img).map(|(o, r)| OpOutput { image: o, log: vec![format!("auto-crop: kept {}×{} at ({}, {})", r.w, r.h, r.x, r.y)], extra: None, curve: None }),
            Op::LocalContrast(lp) => contrast::local_hist_eq(img, lp, p).map(out),
            Op::Hdrmt(hp) => contrast::hdrmt(img, hp, p).map(out),
            Op::UnsharpMask(up) => contrast::unsharp_mask(img, up).map(out),
            Op::HueSaturation { curve, hue_shift, protect } => contrast::color_saturation_curve_with(img, curve, *hue_shift, *protect).map(out),
            Op::LinearFit { reference, reject_lo, reject_hi } => {
                if img.channels != 3 { return Err("matching channel levels needs an RGB image".into()); }
                let c = *reference;
                if c > 2 { return Err("reference channel must be R, G or B".into()); }
                let mut r = Image::new(img.width, img.height, 1);
                r.data = img.plane(c).to_vec();
                narrowband::linear_fit(img, &r, *reject_lo, *reject_hi, p).map(|(o, f)| {
                    let rgb = ["R", "G", "B"];
                    let fits: Vec<String> = (0..3).filter(|&k| k != c).map(|k| format!("{} = {:.5} + {:.5}·{}", rgb[k], f[k].0, f[k].1, rgb[c])).collect();
                    OpOutput { image: o, log: vec![format!("LinearFit to {}: {}", rgb[c], fits.join(", "))], extra: None, curve: None }
                })
            }
            Op::NbBalance { palette, p: np } => narrowband::nb_normalize(img, *palette, np).map(out),
            Op::MagentaStars(cp) => narrowband::correct_magenta_stars(img, cp, None, p).map(|(o, _)| out(o)),
            Op::Lrgb { l, p: lp, stretch_rgb } => {
                let li = io::load(l).map_err(|e| format!("L ({}): {e}", l.display()))?;
                narrowband::lrgb_from_masters(&li, img, *stretch_rgb, lp, p).map(|(image, log)| OpOutput { image, log, extra: None, curve: None })
            }
            Op::Mas { p: mp, roi } => {
                let bg_roi = roi.as_ref().map(|r| rect(r, img)).transpose()?;
                stretch::mas(img, &MasParams { bg_roi, ..*mp }, p).map(out)
            }
            Op::MaskedStretch { p: mp, roi } => {
                let roi = roi.as_ref().map(|r| rect(r, img)).transpose()?;
                stretch::masked_stretch(img, &MsParams { roi, ..*mp }, p).map(out)
            }
            Op::AdaptiveStretch { threshold, p: ap, roi } => {
                let roi = roi.as_ref().map(|r| rect(r, img)).transpose()?;
                let t = match threshold {
                    Some(t) => *t,
                    None => {
                        let lum = if img.channels == 1 { img.data.clone() } else { img.luminance() };
                        let s = crate::grade::pixel_noise(&lum, img.width, 1) as f64;
                        if !(s > 0.0) { return Err("can't measure the noise; set the noise threshold by hand".into()); }
                        (AS_AUTO_K * s).clamp(1e-7, 0.5)
                    }
                };
                stretch::adaptive_stretch(img, &AsParams { noise_threshold: t, roi, ..*ap }, p)
                    .map(|(image, c)| OpOutput { image, log: vec![format!("adaptive stretch: noise threshold {t:.3e}{}", if threshold.is_none() { " (from the image noise)" } else { "" })], extra: None, curve: Some(c) })
            }
            Op::Lfhh { p: lp, protect_stars } => {
                let sm = protect_stars.then(|| mask::star_mask(img, &StarParams::default()));
                stretch::lfhh(img, lp, sm.as_ref(), p).map(out)
            }
            Op::GhsLuminance(g) => stretch::ghs_luminance(img, g).map(out),
            Op::Text { text: t, at, leader, size, rgba, shadow } => {
                let (w, h) = (img.width as f32, img.height as f32);
                text::burn(img, t, (at.0 * w, at.1 * h), leader.map(|l| (l.0 * w, l.1 * h)), *size, *rgba, *shadow).map(out)
            }
        }
    }

    /// History label, identical to the GUI's (gui::step_of and STRETCHING match on it).
    pub fn label(&self) -> String {
        match self {
            Op::PixelMath { exprs, .. } => return format!("PixelMath {}", exprs.join(" | ")),
            Op::Cosmetic(_) => "cosmetic correction", Op::Debayer { .. } => "debayer", Op::Crop(_) => "crop",
            Op::Gradient { .. } => "gradient removal", Op::BackgroundNeutralization { .. } => "background neutralization",
            Op::StarWhiteBalance => "star white balance", Op::ColorCalibration { .. } => "colour calibration", Op::Scnr { .. } => "SCNR",
            Op::Saturation { .. } => "saturation", Op::Deconvolution(_) => "deconvolution", Op::AutoHistogram { .. } => "auto histogram",
            Op::AutoStretch { .. } => "auto stretch", Op::Arcsinh { .. } => "arcsinh stretch", Op::Ghs(_) => "GHS",
            Op::HistogramTransform(_) => "histogram transform", Op::Curves { .. } => "curves", Op::NoiseReduction(_) => "noise reduction", Op::Tgv(_) => "TGV noise reduction", Op::MedianNr { .. } => "median noise reduction", Op::Mure { .. } => "MURE noise reduction", Op::LinePattern { .. } => "line pattern removal",
            Op::StarReduction { .. } => "star reduction", Op::FastRotate(_) => "fast rotation", Op::Rotate { .. } => "rotation",
            Op::Resample { .. } => "resample", Op::IntegerResample { .. } => "integer resample", Op::AutoCrop => "auto-crop",
            Op::LocalContrast(_) => "local contrast", Op::Hdrmt(_) => "HDR compression", Op::UnsharpMask(_) => "unsharp mask",
            Op::HueSaturation { .. } => "hue saturation", Op::LinearFit { .. } => "linear fit", Op::NbBalance { .. } => "palette balance",
            Op::MagentaStars(_) => "magenta star correction", Op::Lrgb { .. } => "LRGB combination",
            Op::Mas { .. } => "MAS", Op::MaskedStretch { .. } => "masked stretch", Op::AdaptiveStretch { .. } => "adaptive stretch",
            Op::Lfhh { .. } => "fuzzy local contrast", Op::GhsLuminance(_) => "GHS luminance", Op::Text { .. } => "text",
        }.to_string()
    }

    /// The GUI's `stretched` argument: the result is non-linear (turns the display auto-stretch off).
    pub fn stretches(&self) -> bool {
        // LRGB: the result is always stretched (L is auto-stretched, and the RGB too when it was linear)
        matches!(self, Op::AutoHistogram { .. } | Op::AutoStretch { .. } | Op::Arcsinh { .. } | Op::Ghs(_) | Op::HistogramTransform(_) | Op::Lrgb { .. }
            | Op::Mas { .. } | Op::MaskedStretch { .. } | Op::AdaptiveStretch { .. } | Op::GhsLuminance(_))
    }

    /// Moves pixels (crop, rotation, resampling): selections and the mask no longer fit, even when the size is unchanged.
    pub fn geometric(&self) -> bool {
        matches!(self, Op::Crop(_) | Op::FastRotate(_) | Op::Rotate { .. } | Op::Resample { .. } | Op::IntegerResample { .. } | Op::AutoCrop | Op::Lrgb { .. })
    }

    /// The GUI's `maskable` argument: star reduction uses its own star mask; a geometry op moves pixels, so a mask
    /// drawn on the old grid can't blend it (180° and mirrors keep the size, so the shape check alone wouldn't catch it).
    /// Text is not masked either: coloured text turns a mono image RGB, and a label is placed exactly where it is wanted.
    pub fn maskable(&self) -> bool { !matches!(self, Op::StarReduction { .. } | Op::Text { .. }) && !self.geometric() }

    /// Needs linear (unstretched) data. Design choice: the tools the GUI disables once stretched (deconvolution, LinearFit,
    /// and the first-stretch tools MAS, MaskedStretch and AdaptiveStretch).
    pub fn linear_only(&self) -> bool {
        matches!(self, Op::Deconvolution(_) | Op::LinearFit { .. } | Op::Mas { .. } | Op::MaskedStretch { .. } | Op::AdaptiveStretch { .. })
    }

    /// Text key of the op (workflow line, preset folder name).
    pub fn key(&self) -> &'static str {
        match self {
            Op::Cosmetic(_) => "cosmetic_correction", Op::Debayer { .. } => "debayer", Op::Crop(_) => "crop", Op::Gradient { .. } => "gradient_removal",
            Op::BackgroundNeutralization { .. } => "background_neutralization", Op::StarWhiteBalance => "star_white_balance",
            Op::ColorCalibration { .. } => "colour_calibration", Op::Scnr { .. } => "scnr", Op::Saturation { .. } => "saturation",
            Op::Deconvolution(_) => "deconvolution", Op::AutoHistogram { .. } => "auto_histogram", Op::AutoStretch { .. } => "auto_stretch",
            Op::Arcsinh { .. } => "arcsinh_stretch", Op::Ghs(_) => "ghs", Op::HistogramTransform(_) => "histogram_transform", Op::Curves { .. } => "curves",
            Op::NoiseReduction(_) => "noise_reduction", Op::Tgv(_) => "tgv_denoise", Op::MedianNr { .. } => "median_noise_reduction", Op::Mure { .. } => "mure_denoise", Op::LinePattern { .. } => "line_pattern_subtraction", Op::StarReduction { .. } => "star_reduction", Op::PixelMath { .. } => "pixelmath",
            Op::FastRotate(_) => "fast_rotation", Op::Rotate { .. } => "rotation", Op::Resample { .. } => "resample",
            Op::IntegerResample { .. } => "integer_resample", Op::AutoCrop => "auto_crop",
            Op::LocalContrast(_) => "local_histogram_equalization", Op::Hdrmt(_) => "hdr_multiscale_transform", Op::UnsharpMask(_) => "unsharp_mask",
            Op::HueSaturation { .. } => "hue_saturation", Op::LinearFit { .. } => "linear_fit", Op::NbBalance { .. } => "palette_balance",
            Op::MagentaStars(_) => "correct_magenta_stars", Op::Lrgb { .. } => "lrgb_combination",
            Op::Mas { .. } => "multiscale_adaptive_stretch", Op::MaskedStretch { .. } => "masked_stretch", Op::AdaptiveStretch { .. } => "adaptive_stretch",
            Op::Lfhh { .. } => "local_fuzzy_histogram_hyperbolization", Op::GhsLuminance(_) => "ghs_luminance", Op::Text { .. } => "text",
        }
    }

    /// `<key> k=v …` with every field written (Options as `none`), so the line round-trips exactly.
    pub fn to_text(&self) -> String {
        let kv: Vec<(&str, String)> = match self {
            Op::Cosmetic(c) => vec![("amount", num(c.amount)), ("cfa", c.cfa.to_string()), ("dark_hot", opt(c.dark_hot)), ("dark_cold", opt(c.dark_cold)),
                ("auto_hot", opt(c.auto_hot)), ("auto_cold", opt(c.auto_cold)),
                ("defects", list(c.defects.iter().map(|d| {
                    let k = if d.row { "Row" } else { "Col" };
                    qs(&match d.range { Some((a, b)) => format!("{k} {} {a} {b}", d.pos), None => format!("{k} {}", d.pos) })
                })))],
            Op::Debayer { pattern, method } => vec![("pattern", pattern.as_deref().map_or("none".into(), qs)), ("method", DEBAYER.iter().find(|m| m.0 == *method).map_or("vng", |m| m.1).into())],
            Op::Crop(r) => vec![("rect", fr(r))],
            Op::Gradient { p, protect } => vec![("degree", p.degree.to_string()), ("grid", p.grid.to_string()), ("k_high", num(p.k_high)), ("k_low", num(p.k_low)),
                ("correction", (if p.correction == Correction::Subtract { "subtract" } else { "divide" }).into()), ("protect", list(protect.iter().map(fr)))],
            Op::BackgroundNeutralization { r, hi } => vec![("rect", fr(r)), ("hi", num(*hi))],
            Op::StarWhiteBalance => vec![],
            Op::ColorCalibration { white, w_hi, bg, b_hi } => vec![("white", fr(white)), ("w_hi", num(*w_hi)), ("bg", fr(bg)), ("b_hi", num(*b_hi))],
            Op::Scnr { method, amount } => vec![("method", (if *method == ScnrMethod::AverageNeutral { "average" } else { "maximum" }).into()), ("amount", num(*amount))],
            Op::Saturation { amount, reds_only, protect } => vec![("amount", num(*amount)), ("reds_only", reds_only.to_string()), ("protect", num(*protect))],
            Op::Deconvolution(d) => vec![("psf", psf_text(&d.psf)), ("iterations", d.iterations.to_string()),
                ("regularization", d.regularization.as_ref().map_or("none".into(), |v| list(v.iter().map(|&(t, r)| list([num(t), num(r)].into_iter()))))),
                ("deringing", opt(d.deringing)), ("luminance_only", d.luminance_only.to_string())],
            Op::AutoHistogram { target, lo, hi } => vec![("target", num(*target)), ("lo", num(*lo)), ("hi", num(*hi))],
            Op::AutoStretch { target, linked } => vec![("target", num(*target)), ("linked", linked.to_string())],
            Op::Arcsinh { stretch, black } => vec![("stretch", num(*stretch)), ("black", num(*black))],
            Op::Ghs(g) => vec![("stretch", num(g.stretch)), ("b", num(g.b)), ("sp", num(g.sp)), ("lp", num(g.lp)), ("hp", num(g.hp))],
            Op::HistogramTransform(s) => vec![("shadows", num(s.shadows)), ("midtones", num(s.midtones)), ("highlights", num(s.highlights))],
            Op::Curves { points } => vec![("points", list(points.iter().map(|&(x, y)| list([num(x), num(y)].into_iter()))))],
            Op::NoiseReduction(n) => vec![
                ("layers", list(n.layers.iter().map(|l| call("layer", &[("enabled", l.enabled.to_string()), ("bias", num(l.bias)), ("nr", l.nr.to_string()),
                    ("threshold", num(l.threshold)), ("amount", num(l.amount)), ("iterations", l.iterations.to_string())])))),
                ("residual", n.residual.to_string()),
                ("linear_mask", n.linear_mask.map_or("none".into(), |m| call("mask", &[("amplification", num(m.amplification)), ("smoothness", num(m.smoothness)), ("inverted", m.inverted.to_string())])))],
            Op::Tgv(t) => vec![("strength", num(t.strength)), ("chrominance", num(t.chrominance)), ("smoothness", num(t.smoothness)),
                ("amount", num(t.amount)), ("deep_sky", t.deep_sky.to_string()), ("scales", t.scales.to_string()), ("pit_fill", t.pit_fill.to_string())],
            Op::MedianNr { strength } => vec![("strength", num(*strength))],
            Op::Mure { gain, sigma, combination, cycle_spins } => vec![("gain", num(*gain)), ("sigma", num(*sigma)), ("combination", combination.to_string()), ("cycle_spins", cycle_spins.to_string())],
            Op::LinePattern { columns, layers } => vec![("columns", columns.to_string()), ("layers", layers.to_string())],
            Op::StarReduction { star, iterations, amount } => vec![("star", star_text(star)), ("iterations", iterations.to_string()), ("amount", num(*amount))],
            Op::PixelMath { exprs, operands } => vec![("exprs", list(exprs.iter().map(|e| qs(e)))),
                // ponytail: non-UTF-8 paths are written lossily; fine on macOS/Windows user paths
                ("operands", list(operands.iter().map(|(n, p)| format!("{}:{}", qs(n), qs(&p.to_string_lossy())))))],
            Op::FastRotate(m) => vec![("mode", FAST.iter().find(|f| f.0 == *m).map_or("r180", |f| f.1).into())],
            Op::Rotate { angle, clockwise, interp } => vec![("angle", num(angle)), ("clockwise", clockwise.to_string()), ("interp", interp_text(interp))],
            Op::Resample { size, interp } => vec![("size", match *size {
                ResampleSize::Relative { x, y } => call("relative", &[("x", num(x)), ("y", num(y))]),
                ResampleSize::Pixels { w, h, keep } => call("pixels", &[("w", w.to_string()), ("h", h.to_string()),
                    ("keep", (match keep { KeepAspect::Both => "both", KeepAspect::Width => "width", KeepAspect::Height => "height" }).into())]),
                ResampleSize::Area { pixels } => call("area", &[("pixels", pixels.to_string())]),
            }), ("interp", interp_text(interp))],
            Op::IntegerResample { factor, mode, gamma } => vec![("factor", factor.to_string()),
                ("mode", BIN.iter().find(|b| b.0 == *mode).map_or("average", |b| b.1).into()), ("gamma", gamma.to_string())],
            Op::AutoCrop => vec![],
            Op::LocalContrast(l) => vec![("radius", l.radius.to_string()), ("slope_limit", num(l.slope_limit)), ("amount", num(l.amount)),
                ("bins_bits", l.bins_bits.to_string()), ("circular", l.circular.to_string())],
            Op::Hdrmt(h) => vec![("layers", h.layers.to_string()), ("iterations", h.iterations.to_string()), ("inverted", h.inverted.to_string()),
                ("overdrive", num(h.overdrive)), ("lightness_mask", h.lightness_mask.to_string()),
                ("midtones", match h.midtones { Midtones::None => "none".into(), Midtones::Auto => "auto".into(), Midtones::Manual(m) => num(m) }),
                ("to_lightness", h.to_lightness.to_string())],
            Op::UnsharpMask(u) => vec![("sigma", num(u.sigma)), ("amount", num(u.amount)), ("luminance", u.luminance.to_string())],
            Op::HueSaturation { curve, hue_shift, protect } => vec![("curve", list(curve.iter().map(|&(x, y)| list([num(x), num(y)].into_iter())))), ("hue_shift", num(*hue_shift)),
                ("protect", num(*protect))],
            Op::LinearFit { reference, reject_lo, reject_hi } => vec![("reference", RGB[*reference.min(&2)].into()), ("reject_lo", num(*reject_lo)), ("reject_hi", num(*reject_hi))],
            Op::NbBalance { palette, p } => vec![("palette", palette.key().into()), ("oiii_boost", num(p.oiii_boost)),
                ("sii_boost", num(p.sii_boost)), ("scnr", num(p.scnr)), ("highlight_reduction", num(p.highlight_reduction)), ("brightness", num(p.brightness))],
            Op::MagentaStars(c) => vec![("amount", num(c.amount)), ("neutral", NEUTRAL.iter().find(|q| q.0 == c.neutral).map_or("average", |q| q.1).into()),
                ("preserve_lightness", c.preserve_lightness.to_string()), ("automask", c.automask.to_string()), ("linear", c.linear.to_string())],
            Op::Lrgb { l, p, stretch_rgb } => vec![("l", qs(&l.to_string_lossy())), ("weights", list(p.weights.iter().map(num))), ("m_l", num(p.m_l)), ("m_c", num(p.m_c)),
                ("clip_highlights", p.clip_highlights.to_string()),
                ("chroma_nr", p.chroma_nr.map_or("none".into(), |(a, b)| list([a.to_string(), b.to_string()].into_iter()))), ("stretch_rgb", stretch_rgb.to_string())],
            Op::Mas { p, roi } => vec![("target_bg", num(p.target_bg)), ("aggressiveness", num(p.aggressiveness)), ("drc", num(p.drc)),
                ("contrast_recovery", p.contrast_recovery.to_string()), ("scale_px", p.scale_px.to_string()), ("recovery_intensity", num(p.recovery_intensity)),
                ("saturation", p.saturation.map_or("none".into(), |(a, b, l)| call("sat", &[("amount", num(a)), ("boost", num(b)), ("lightness_mask", l.to_string())]))),
                ("roi", opt_fr(roi))],
            Op::MaskedStretch { p, roi } => vec![("target_bg", num(p.target_bg)), ("iterations", p.iterations.to_string()), ("clip_fraction", num(p.clip_fraction)),
                ("bg_low", num(p.bg_low)), ("bg_high", num(p.bg_high)), ("mask_type", MASKT.iter().find(|m| m.0 == p.mask_type).map_or("intensity", |m| m.1).into()),
                ("roi", opt_fr(roi))],
            Op::AdaptiveStretch { threshold, p, roi } => vec![("threshold", threshold.map_or("none".into(), num)), ("protection", p.protection.map_or("none".into(), num)),
                ("max_points", p.max_points.to_string()), ("roi", opt_fr(roi))],
            Op::Lfhh { p, protect_stars } => vec![("grid", p.grid.to_string()), ("cluster", opt(p.cluster)), ("glb", num(p.glb)), ("lub", num(p.lub)), ("beta", num(p.beta)),
                ("local_beta", p.local_beta.to_string()), ("membership", match p.membership {
                    Membership::Linear => "linear".into(),
                    Membership::Sigmoid { x0, gamma } => call("sigmoid", &[("x0", num(x0)), ("gamma", num(gamma))]),
                    Membership::Gauss { sigma } => call("gauss", &[("sigma", num(sigma))]),
                    Membership::NormGauss { sigma } => call("norm_gauss", &[("sigma", num(sigma))]),
                }), ("target_median", opt(p.target_median)), ("protect_stars", protect_stars.to_string())],
            Op::GhsLuminance(g) => vec![("stretch", num(g.stretch)), ("b", num(g.b)), ("sp", num(g.sp)), ("lp", num(g.lp)), ("hp", num(g.hp))],
            Op::Text { text: t, at, leader, size, rgba, shadow } => vec![("text", qs(t)), ("at", list([at.0, at.1].into_iter().map(num))),
                ("leader", leader.map_or("none".into(), |l| list([l.0, l.1].into_iter().map(num)))), ("size", num(size)), ("rgba", list(rgba.iter().map(num))),
                ("shadow", shadow.to_string())],
        };
        let mut s = self.key().to_string();
        for (k, v) in kv { s.push_str(&format!(" {k}={v}")); }
        s
    }

    /// Strict parse of `to_text` output (no mask keys). Errors carry no line number; the workflow parser adds it.
    pub fn parse(s: &str) -> R<Op> { parse_inner(s, false).map(|(o, _)| o) }
}

impl MaskSpec {
    pub fn to_text(&self) -> String {
        match self {
            MaskSpec::Star(p) => star_text(p),
            MaskSpec::Range(r) => call("range", &[("lo", num(r.lo)), ("hi", num(r.hi)), ("fuzziness", num(r.fuzziness)), ("smoothness", num(r.smoothness)),
                ("screening", r.screening.to_string()), ("invert", r.invert.to_string())]),
        }
    }
}

impl Masked {
    /// ` mask=… invert=…` to append to an op line, or "" when unmasked.
    pub fn to_text(&self) -> String {
        self.mask.as_ref().map_or(String::new(), |m| format!(" mask={} invert={}", m.to_text(), self.invert))
    }
}

/// Parse an op line that may carry ` mask=… invert=…` (as written by `Op::to_text` + `Masked::to_text`).
pub fn parse_masked(s: &str) -> R<(Op, Masked)> { parse_inner(s, true) }

// ---------------------------------------------------------------- writer helpers
fn num(v: impl std::fmt::Display) -> String { v.to_string() } // Rust's float Display is the shortest exact round-trip form
fn opt(v: Option<f32>) -> String { v.map_or("none".into(), num) }
fn qs(s: &str) -> String { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")) }
fn list(it: impl Iterator<Item = String>) -> String { format!("[{}]", it.collect::<Vec<_>>().join(",")) }
fn call(name: &str, kv: &[(&str, String)]) -> String { format!("{name}({})", kv.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",")) }
fn fr(r: &FRect) -> String { list([r.x, r.y, r.w, r.h].into_iter().map(num)) }
fn opt_fr(r: &Option<FRect>) -> String { r.as_ref().map_or("none".into(), fr) }
fn star_text(p: &StarParams) -> String {
    call("star", &[("threshold", num(p.threshold)), ("scale", num(p.scale)), ("nebula_reject", num(p.nebula_reject)), ("grow", p.grow.to_string()), ("soften", num(p.soften))])
}
const FAST: [(FastRot, &str); 5] = [(FastRot::R180, "r180"), (FastRot::R90Cw, "r90cw"), (FastRot::R90Ccw, "r90ccw"), (FastRot::MirrorH, "mirror_h"), (FastRot::MirrorV, "mirror_v")];
const RGB: [&str; 3] = ["r", "g", "b"];
const NEUTRAL: [(Neutral, &str); 3] = [(Neutral::Average, "average"), (Neutral::Maximum, "maximum"), (Neutral::Minimum, "minimum")];
const MASKT: [(MaskType, &str); 2] = [(MaskType::Intensity, "intensity"), (MaskType::Value, "value")];
const BIN: [(BinMode, &str); 4] = [(BinMode::Average, "average"), (BinMode::Median, "median"), (BinMode::Max, "max"), (BinMode::Min, "min")];
/// Text names of the interpolation algorithms (also the GUI's order).
pub const ALGOS: [(Algo, &str); 11] = [(Algo::Auto, "auto"), (Algo::Nearest, "nearest"), (Algo::Bilinear, "bilinear"), (Algo::BicubicSpline, "bicubic_spline"),
    (Algo::BicubicBSpline, "bicubic_bspline"), (Algo::Lanczos3, "lanczos3"), (Algo::Lanczos4, "lanczos4"), (Algo::MitchellNetravali, "mitchell_netravali"),
    (Algo::CatmullRom, "catmull_rom"), (Algo::CubicBSplineFilter, "cubic_bspline_filter"), (Algo::CardinalQuinticBSpline, "quintic_bspline")];
fn interp_text(o: &InterpOpts) -> String {
    call("interp", &[("algo", ALGOS.iter().find(|a| a.0 == o.algo).map_or("auto", |a| a.1).into()), ("clamp", opt(o.clamp)),
        ("smoothness", num(o.smoothness)), ("gamma", o.gamma.to_string())])
}
fn psf_text(p: &deconv::Psf) -> String {
    match *p {
        deconv::Psf::Gaussian { sigma, aspect, angle_deg } => call("gaussian", &[("sigma", num(sigma)), ("aspect", num(aspect)), ("angle_deg", num(angle_deg))]),
        deconv::Psf::Moffat { sigma, beta, aspect, angle_deg } => call("moffat", &[("sigma", num(sigma)), ("beta", num(beta)), ("aspect", num(aspect)), ("angle_deg", num(angle_deg))]),
        deconv::Psf::VarShape { sigma, shape, aspect, angle_deg } => call("varshape", &[("sigma", num(sigma)), ("shape", num(shape)), ("aspect", num(aspect)), ("angle_deg", num(angle_deg))]),
    }
}

// ---------------------------------------------------------------- value grammar
#[derive(Clone, Debug)]
enum V { Atom(String), Str(String), List(Vec<V>), Call(String, Vec<(String, V)>), Pair(Box<V>, Box<V>) }

struct Lex<'a> { s: &'a [u8], i: usize }

impl Lex<'_> {
    fn ws(&mut self) { while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') { self.i += 1; } }
    fn peek(&self) -> Option<u8> { self.s.get(self.i).copied() }
    fn word(&mut self) -> String {
        let st = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c)) { self.i += 1; }
        String::from_utf8_lossy(&self.s[st..self.i]).into_owned()
    }
    fn expect(&mut self, c: u8) -> R<()> {
        if self.peek() == Some(c) { self.i += 1; Ok(()) } else { Err(format!("expected '{}' at column {}", c as char, self.i + 1)) }
    }
    /// `k=v` pairs separated by spaces/commas until `end` (None = end of input).
    fn pairs(&mut self, end: Option<u8>) -> R<Vec<(String, V)>> {
        let mut v = vec![];
        loop {
            self.ws();
            if self.peek() == end { if end.is_some() { self.i += 1; } return Ok(v); }
            if self.peek().is_none() { return Err("unexpected end of line".into()); }
            let k = self.word();
            if k.is_empty() { return Err(format!("expected a key at column {}", self.i + 1)); }
            self.expect(b'=')?;
            v.push((k, self.value()?));
        }
    }
    fn value(&mut self) -> R<V> {
        let v = match self.peek() {
            Some(b'"') => {
                self.i += 1;
                let mut b = vec![];
                loop {
                    match self.peek() {
                        None => return Err("unterminated string".into()),
                        Some(b'"') => { self.i += 1; break; }
                        Some(b'\\') => { self.i += 1; match self.peek() { Some(c @ (b'"' | b'\\')) => { b.push(c); self.i += 1; } _ => return Err("bad escape in string".into()) } }
                        Some(c) => { b.push(c); self.i += 1; }
                    }
                }
                V::Str(String::from_utf8(b).map_err(|_| "string is not UTF-8")?)
            }
            Some(b'[') => {
                self.i += 1;
                let mut v = vec![];
                loop {
                    self.ws();
                    match self.peek() { Some(b']') => { self.i += 1; break; } None => return Err("unterminated list".into()), _ => v.push(self.value()?) }
                }
                V::List(v)
            }
            _ => {
                let w = self.word();
                if w.is_empty() { return Err(format!("expected a value at column {}", self.i + 1)); }
                if self.peek() == Some(b'(') { self.i += 1; V::Call(w, self.pairs(Some(b')'))?) } else { V::Atom(w) }
            }
        };
        // `a:b` pairs (PixelMath operands)
        if self.peek() == Some(b':') { self.i += 1; return Ok(V::Pair(Box::new(v), Box::new(self.value()?))); }
        Ok(v)
    }
}

/// Key/value set that must be fully consumed (unknown keys are errors).
const DEBAYER: [(crate::debayer::Method, &str); 3] = [(crate::debayer::Method::Vng, "vng"), (crate::debayer::Method::Bilinear, "bilinear"), (crate::debayer::Method::Superpixel, "superpixel")];

struct Kv { what: String, kv: Vec<(String, V)> }

impl Kv {
    fn new(what: &str, kv: Vec<(String, V)>) -> R<Self> {
        for (i, (k, _)) in kv.iter().enumerate() { if kv[..i].iter().any(|(j, _)| j == k) { return Err(format!("{what}: duplicate key {k}")); } }
        Ok(Self { what: what.into(), kv })
    }
    fn take(&mut self, k: &str) -> Option<V> { self.kv.iter().position(|(j, _)| j == k).map(|i| self.kv.remove(i).1) }
    fn get<T>(&mut self, k: &str, d: T, f: impl Fn(&V) -> R<T>) -> R<T> {
        match self.take(k) { None => Ok(d), Some(v) => f(&v).map_err(|e| format!("{}: {k}: {e}", self.what)) }
    }
    fn req<T>(&mut self, k: &str, f: impl Fn(&V) -> R<T>) -> R<T> {
        let v = self.take(k).ok_or_else(|| format!("{}: missing {k}", self.what))?;
        f(&v).map_err(|e| format!("{}: {k}: {e}", self.what))
    }
    fn done(self) -> R<()> { self.kv.first().map_or(Ok(()), |(k, _)| Err(format!("{}: unknown key {k}", self.what))) }
}

fn atom(v: &V) -> R<&str> { if let V::Atom(a) = v { Ok(a) } else { Err("expected a number or word".into()) } }
fn p_num<T: std::str::FromStr>(v: &V) -> R<T> { let a = atom(v)?; a.parse().map_err(|_| format!("bad number {a:?}")) }
fn p_bool(v: &V) -> R<bool> { match atom(v)? { "true" => Ok(true), "false" => Ok(false), a => Err(format!("expected true/false, got {a:?}")) } }
fn p_str(v: &V) -> R<String> { if let V::Str(s) = v { Ok(s.clone()) } else { Err("expected a \"string\"".into()) } }
fn is_none(v: &V) -> bool { matches!(v, V::Atom(a) if a == "none") }
fn p_opt<T>(f: impl Fn(&V) -> R<T>) -> impl Fn(&V) -> R<Option<T>> { move |v| if is_none(v) { Ok(None) } else { f(v).map(Some) } }
fn p_list<T>(f: impl Fn(&V) -> R<T>) -> impl Fn(&V) -> R<Vec<T>> { move |v| if let V::List(l) = v { l.iter().map(&f).collect() } else { Err("expected a [list]".into()) } }
fn p_two(v: &V) -> R<(f32, f32)> { match p_list(p_num::<f32>)(v)?.as_slice() { &[a, b] => Ok((a, b)), _ => Err("expected [a,b]".into()) } }
fn p_frect(v: &V) -> R<FRect> { match p_list(p_num::<f32>)(v)?.as_slice() { &[x, y, w, h] => Ok(FRect { x, y, w, h }), _ => Err("expected [x,y,w,h]".into()) } }
fn p_call<'a>(v: &'a V, names: &[&str]) -> R<(&'a str, Kv)> {
    match v { V::Call(n, kv) if names.contains(&n.as_str()) => Ok((n, Kv::new(n, kv.clone())?)), _ => Err(format!("expected {}(…)", names.join("(…) or "))) }
}
fn p_star(v: &V) -> R<StarParams> {
    let (_, mut k) = p_call(v, &["star"])?;
    let d = StarParams::default();
    let s = StarParams { threshold: k.get("threshold", d.threshold, p_num)?, scale: k.get("scale", d.scale, p_num)?, nebula_reject: k.get("nebula_reject", d.nebula_reject, p_num)?,
        grow: k.get("grow", d.grow, p_num)?, soften: k.get("soften", d.soften, p_num)? };
    k.done().map(|_| s)
}
fn p_mask(v: &V) -> R<MaskSpec> {
    if matches!(v, V::Call(n, _) if n == "star") { return p_star(v).map(MaskSpec::Star); }
    let (_, mut k) = p_call(v, &["range"])?;
    let d = RangeParams::default();
    let r = RangeParams { lo: k.get("lo", d.lo, p_num)?, hi: k.get("hi", d.hi, p_num)?, fuzziness: k.get("fuzziness", d.fuzziness, p_num)?,
        smoothness: k.get("smoothness", d.smoothness, p_num)?, screening: k.get("screening", d.screening, p_bool)?, invert: k.get("invert", d.invert, p_bool)? };
    k.done().map(|_| MaskSpec::Range(r))
}
fn p_psf(v: &V) -> R<deconv::Psf> {
    let (n, mut k) = p_call(v, &["gaussian", "moffat", "varshape"])?;
    let (sigma, aspect, angle_deg) = (k.get("sigma", 2.0, p_num)?, k.get("aspect", 1.0, p_num)?, k.get("angle_deg", 0.0, p_num)?);
    let p = match n {
        "gaussian" => deconv::Psf::Gaussian { sigma, aspect, angle_deg },
        "moffat" => deconv::Psf::Moffat { sigma, beta: k.get("beta", 4.0, p_num)?, aspect, angle_deg },
        _ => deconv::Psf::VarShape { sigma, shape: k.get("shape", 2.0, p_num)?, aspect, angle_deg },
    };
    k.done().map(|_| p)
}
fn p_layer(v: &V) -> R<denoise::Layer> {
    let (_, mut k) = p_call(v, &["layer"])?;
    let d = denoise::Layer::default();
    let l = denoise::Layer { enabled: k.get("enabled", d.enabled, p_bool)?, bias: k.get("bias", d.bias, p_num)?, nr: k.get("nr", d.nr, p_bool)?,
        threshold: k.get("threshold", d.threshold, p_num)?, amount: k.get("amount", d.amount, p_num)?, iterations: k.get("iterations", d.iterations, p_num)? };
    k.done().map(|_| l)
}
fn p_lmask(v: &V) -> R<denoise::LinearMask> {
    let (_, mut k) = p_call(v, &["mask"])?;
    let d = denoise::LinearMask::default();
    let m = denoise::LinearMask { amplification: k.get("amplification", d.amplification, p_num)?, smoothness: k.get("smoothness", d.smoothness, p_num)?,
        inverted: k.get("inverted", d.inverted, p_bool)? };
    k.done().map(|_| m)
}
fn p_word<'a, T: Copy>(table: &'a [(T, &'a str)]) -> impl Fn(&V) -> R<T> + 'a {
    move |v| { let a = atom(v)?; table.iter().find(|t| t.1 == a).map(|t| t.0).ok_or_else(|| format!("unknown value {a:?}")) }
}
fn p_interp(v: &V) -> R<InterpOpts> {
    let (_, mut k) = p_call(v, &["interp"])?;
    let d = InterpOpts::default();
    let o = InterpOpts { algo: k.get("algo", d.algo, p_word(&ALGOS))?, clamp: k.get("clamp", d.clamp, p_opt(p_num))?,
        smoothness: k.get("smoothness", d.smoothness, p_num)?, gamma: k.get("gamma", d.gamma, p_bool)? };
    k.done().map(|_| o)
}
fn p_size(v: &V) -> R<ResampleSize> {
    let (n, mut k) = p_call(v, &["relative", "pixels", "area"])?;
    let s = match n {
        "relative" => ResampleSize::Relative { x: k.req("x", p_num)?, y: k.req("y", p_num)? },
        "pixels" => ResampleSize::Pixels { w: k.req("w", p_num)?, h: k.req("h", p_num)?,
            keep: k.get("keep", KeepAspect::Both, p_word(&[(KeepAspect::Both, "both"), (KeepAspect::Width, "width"), (KeepAspect::Height, "height")]))? },
        _ => ResampleSize::Area { pixels: k.req("pixels", p_num)? },
    };
    k.done().map(|_| s)
}
fn p_operand(v: &V) -> R<(String, PathBuf)> {
    if let V::Pair(a, b) = v { Ok((p_str(a)?, PathBuf::from(p_str(b)?))) } else { Err("expected \"name\":\"path\"".into()) }
}

fn parse_inner(s: &str, allow_mask: bool) -> R<(Op, Masked)> {
    let mut lx = Lex { s: s.as_bytes(), i: 0 };
    lx.ws();
    let key = lx.word();
    if key.is_empty() { return Err("expected an op name".into()); }
    let mut k = Kv::new(&key, lx.pairs(None)?)?;
    let masked = if allow_mask {
        let mask = k.get("mask", None, p_opt(p_mask))?;
        Masked { invert: k.get("invert", false, p_bool)?, mask }
    } else { Masked::default() };
    // Defaults for keys without an engine Default are the GUI's (App::default in main.rs).
    let op = match key.as_str() {
        "cosmetic_correction" => {
            let d = cosmetic::Params::default();
            let defects = k.get("defects", vec![], p_list(|v| {
                let t = p_str(v)?;
                let mut d = cosmetic::parse_defects(&t)?;
                if d.len() != 1 { return Err(format!("one defect per string: {t:?}")); }
                Ok(d.remove(0))
            }))?;
            Op::Cosmetic(cosmetic::Params { amount: k.get("amount", d.amount, p_num)?, cfa: k.get("cfa", d.cfa, p_bool)?,
                dark_hot: k.get("dark_hot", d.dark_hot, p_opt(p_num))?, dark_cold: k.get("dark_cold", d.dark_cold, p_opt(p_num))?,
                auto_hot: k.get("auto_hot", d.auto_hot, p_opt(p_num))?, auto_cold: k.get("auto_cold", d.auto_cold, p_opt(p_num))?, defects })
        }
        // workflows written before P06 have no method and were bilinear
        "debayer" => Op::Debayer { pattern: k.get("pattern", None, p_opt(p_str))?, method: k.get("method", crate::debayer::Method::Bilinear, p_word(&DEBAYER))? },
        "crop" => Op::Crop(k.req("rect", p_frect)?),
        "gradient_removal" => {
            let d = GradientParams::default();
            let correction = k.get("correction", d.correction, |v| match atom(v)? { "subtract" => Ok(Correction::Subtract), "divide" => Ok(Correction::Divide), a => Err(format!("unknown correction {a:?}")) })?;
            Op::Gradient { p: GradientParams { degree: k.get("degree", d.degree, p_num)?, grid: k.get("grid", d.grid, p_num)?, k_high: k.get("k_high", d.k_high, p_num)?,
                k_low: k.get("k_low", d.k_low, p_num)?, correction }, protect: k.get("protect", vec![], p_list(p_frect))? }
        }
        "background_neutralization" => Op::BackgroundNeutralization { r: k.req("rect", p_frect)?, hi: k.get("hi", 0.2, p_num)? },
        "star_white_balance" => Op::StarWhiteBalance,
        "colour_calibration" => Op::ColorCalibration { white: k.req("white", p_frect)?, w_hi: k.get("w_hi", 0.9, p_num)?, bg: k.req("bg", p_frect)?, b_hi: k.get("b_hi", 0.2, p_num)? },
        "scnr" => Op::Scnr {
            method: k.get("method", ScnrMethod::AverageNeutral, |v| match atom(v)? { "average" => Ok(ScnrMethod::AverageNeutral), "maximum" => Ok(ScnrMethod::MaximumNeutral), a => Err(format!("unknown method {a:?}")) })?,
            amount: k.get("amount", 1.0, p_num)?,
        },
        "saturation" => Op::Saturation { amount: k.get("amount", 1.0, p_num)?, reds_only: k.get("reds_only", false, p_bool)?, protect: k.get("protect", 25.0, p_num)? },
        "deconvolution" => {
            let d = deconv::Params::default();
            Op::Deconvolution(deconv::Params { psf: k.get("psf", d.psf, p_psf)?, iterations: k.get("iterations", d.iterations, p_num)?,
                regularization: k.get("regularization", d.regularization, p_opt(p_list(p_two)))?, deringing: k.get("deringing", d.deringing, p_opt(p_num))?,
                luminance_only: k.get("luminance_only", d.luminance_only, p_bool)? })
        }
        "auto_histogram" => Op::AutoHistogram { target: k.get("target", 0.15, p_num)?, lo: k.get("lo", 0.0, p_num)?, hi: k.get("hi", 0.0, p_num)? },
        "auto_stretch" => Op::AutoStretch { target: k.get("target", 0.12, p_num)?, linked: k.get("linked", true, p_bool)? },
        "arcsinh_stretch" => Op::Arcsinh { stretch: k.get("stretch", 20.0, p_num)?, black: k.get("black", 0.0, p_num)? },
        "ghs" => {
            let d = edit::Ghs::default();
            Op::Ghs(edit::Ghs { stretch: k.get("stretch", d.stretch, p_num)?, b: k.get("b", d.b, p_num)?, sp: k.get("sp", d.sp, p_num)?, lp: k.get("lp", d.lp, p_num)?, hp: k.get("hp", d.hp, p_num)? })
        }
        "histogram_transform" => {
            let d = process::Stretch::default();
            Op::HistogramTransform(process::Stretch { shadows: k.get("shadows", d.shadows, p_num)?, midtones: k.get("midtones", d.midtones, p_num)?, highlights: k.get("highlights", d.highlights, p_num)? })
        }
        "curves" => Op::Curves { points: k.get("points", vec![], p_list(p_two))? },
        "noise_reduction" => {
            let d = denoise::Params::default();
            Op::NoiseReduction(denoise::Params { layers: k.get("layers", d.layers, p_list(p_layer))?, residual: k.get("residual", d.residual, p_bool)?,
                linear_mask: k.get("linear_mask", d.linear_mask, p_opt(p_lmask))? })
        }
        "tgv_denoise" => {
            let d = crate::tgv::TgvParams::default();
            // ponytail: support mask, tolerance and iteration cap are not in the text form (GUI doesn't set them)
            Op::Tgv(crate::tgv::TgvParams { strength: k.get("strength", d.strength, p_num)?, chrominance: k.get("chrominance", d.chrominance, p_num)?,
                smoothness: k.get("smoothness", d.smoothness, p_num)?, amount: k.get("amount", d.amount, p_num)?, deep_sky: k.get("deep_sky", d.deep_sky, p_bool)?,
                scales: k.get("scales", d.scales, p_num)?, pit_fill: k.get("pit_fill", d.pit_fill, p_bool)?, ..d })
        }
        "median_noise_reduction" => Op::MedianNr { strength: k.get("strength", 0.5, p_num)? },
        "mure_denoise" => Op::Mure { gain: k.req("gain", p_num)?, sigma: k.get("sigma", 0.0, p_num)?, combination: k.get("combination", 1, p_num)?, cycle_spins: k.get("cycle_spins", 8, p_num)? },
        "line_pattern_subtraction" => Op::LinePattern { columns: k.get("columns", true, p_bool)?, layers: k.get("layers", 9, p_num)? },
        "star_reduction" => Op::StarReduction { star: k.get("star", StarParams::default(), p_star)?, iterations: k.get("iterations", 2, p_num)?, amount: k.get("amount", 0.7, p_num)? },
        "pixelmath" => Op::PixelMath { exprs: k.req("exprs", p_list(p_str))?, operands: k.get("operands", vec![], p_list(p_operand))? },
        "fast_rotation" => Op::FastRotate(k.req("mode", p_word(&FAST))?),
        "rotation" => Op::Rotate { angle: k.req("angle", p_num)?, clockwise: k.get("clockwise", false, p_bool)?, interp: k.get("interp", InterpOpts::default(), p_interp)? },
        "resample" => Op::Resample { size: k.req("size", p_size)?, interp: k.get("interp", InterpOpts::default(), p_interp)? },
        "integer_resample" => Op::IntegerResample { factor: k.req("factor", p_num)?, mode: k.get("mode", BinMode::default(), p_word(&BIN))?, gamma: k.get("gamma", false, p_bool)? },
        "auto_crop" => Op::AutoCrop,
        "local_histogram_equalization" => {
            let d = LheParams::default();
            Op::LocalContrast(LheParams { radius: k.get("radius", d.radius, p_num)?, slope_limit: k.get("slope_limit", d.slope_limit, p_num)?,
                amount: k.get("amount", d.amount, p_num)?, bins_bits: k.get("bins_bits", d.bins_bits, p_num)?, circular: k.get("circular", d.circular, p_bool)? })
        }
        "hdr_multiscale_transform" => {
            let d = HdrmtParams::default();
            let midtones = k.get("midtones", d.midtones, |v| match atom(v)? { "none" => Ok(Midtones::None), "auto" => Ok(Midtones::Auto), _ => p_num(v).map(Midtones::Manual) })?;
            Op::Hdrmt(HdrmtParams { layers: k.get("layers", d.layers, p_num)?, iterations: k.get("iterations", d.iterations, p_num)?, inverted: k.get("inverted", d.inverted, p_bool)?,
                overdrive: k.get("overdrive", d.overdrive, p_num)?, lightness_mask: k.get("lightness_mask", d.lightness_mask, p_bool)?, midtones,
                to_lightness: k.get("to_lightness", d.to_lightness, p_bool)? })
        }
        "unsharp_mask" => {
            let d = UsmParams::default();
            Op::UnsharpMask(UsmParams { sigma: k.get("sigma", d.sigma, p_num)?, amount: k.get("amount", d.amount, p_num)?, luminance: k.get("luminance", d.luminance, p_bool)? })
        }
        "hue_saturation" => Op::HueSaturation { curve: k.req("curve", p_list(p_two))?, hue_shift: k.get("hue_shift", 0.0, p_num)?, protect: k.get("protect", 0.0, p_num)? },
        "linear_fit" => Op::LinearFit {
            reference: k.req("reference", |v| { let a = atom(v)?; RGB.iter().position(|r| *r == a).ok_or_else(|| format!("unknown channel {a:?}")) })?,
            reject_lo: k.get("reject_lo", 0.0, p_num)?, reject_hi: k.get("reject_hi", 0.92, p_num)?,
        },
        "palette_balance" => {
            let d = NbNormParams::default();
            Op::NbBalance { palette: k.req("palette", |v| { let a = atom(v)?; Palette::ALL.into_iter().find(|q| q.key() == a).ok_or_else(|| format!("unknown palette {a:?}")) })?, p: NbNormParams { oiii_boost: k.get("oiii_boost", d.oiii_boost, p_num)?,
                sii_boost: k.get("sii_boost", d.sii_boost, p_num)?, scnr: k.get("scnr", d.scnr, p_num)?, highlight_reduction: k.get("highlight_reduction", d.highlight_reduction, p_num)?,
                brightness: k.get("brightness", d.brightness, p_num)? } }
        }
        "correct_magenta_stars" => {
            let d = CmsParams::default();
            Op::MagentaStars(CmsParams { amount: k.get("amount", d.amount, p_num)?, neutral: k.get("neutral", d.neutral, p_word(&NEUTRAL))?,
                preserve_lightness: k.get("preserve_lightness", d.preserve_lightness, p_bool)?, automask: k.get("automask", d.automask, p_bool)?, linear: k.get("linear", d.linear, p_bool)? })
        }
        "lrgb_combination" => {
            let d = LrgbParams::default();
            let weights = k.get("weights", d.weights, |v| p_list(p_num::<f32>)(v)?.try_into().map_err(|_| "expected 4 weights [L,R,G,B]".to_string()))?;
            let chroma_nr = k.get("chroma_nr", d.chroma_nr, p_opt(|v| match p_list(p_num::<usize>)(v)?.as_slice() { &[a, b] => Ok((a, b)), _ => Err("expected [removed,protected]".into()) }))?;
            Op::Lrgb { l: PathBuf::from(k.req("l", p_str)?), stretch_rgb: k.get("stretch_rgb", true, p_bool)?,
                p: LrgbParams { weights, m_l: k.get("m_l", d.m_l, p_num)?, m_c: k.get("m_c", d.m_c, p_num)?, clip_highlights: k.get("clip_highlights", d.clip_highlights, p_bool)?, chroma_nr } }
        }
        "multiscale_adaptive_stretch" => {
            let d = MasParams::default();
            let saturation = k.get("saturation", d.saturation, p_opt(|v| {
                let (_, mut s) = p_call(v, &["sat"])?;
                let (a, b, l) = (s.get("amount", 0.75, p_num)?, s.get("boost", 0.5, p_num)?, s.get("lightness_mask", true, p_bool)?);
                s.done().map(|_| (a, b, l))
            }))?;
            Op::Mas { p: MasParams { target_bg: k.get("target_bg", d.target_bg, p_num)?, aggressiveness: k.get("aggressiveness", d.aggressiveness, p_num)?,
                drc: k.get("drc", d.drc, p_num)?, contrast_recovery: k.get("contrast_recovery", d.contrast_recovery, p_bool)?, scale_px: k.get("scale_px", d.scale_px, p_num)?,
                recovery_intensity: k.get("recovery_intensity", d.recovery_intensity, p_num)?, saturation, bg_roi: None }, roi: k.get("roi", None, p_opt(p_frect))? }
        }
        "masked_stretch" => {
            let d = MsParams::default();
            Op::MaskedStretch { p: MsParams { target_bg: k.get("target_bg", d.target_bg, p_num)?, iterations: k.get("iterations", d.iterations, p_num)?,
                clip_fraction: k.get("clip_fraction", d.clip_fraction, p_num)?, bg_low: k.get("bg_low", d.bg_low, p_num)?, bg_high: k.get("bg_high", d.bg_high, p_num)?,
                roi: None, mask_type: k.get("mask_type", d.mask_type, p_word(&MASKT))? }, roi: k.get("roi", None, p_opt(p_frect))? }
        }
        "adaptive_stretch" => {
            let d = AsParams::default();
            Op::AdaptiveStretch { threshold: k.get("threshold", None, p_opt(p_num))?,
                p: AsParams { protection: k.get("protection", d.protection, p_opt(p_num))?, max_points: k.get("max_points", d.max_points, p_num)?, ..d },
                roi: k.get("roi", None, p_opt(p_frect))? }
        }
        "local_fuzzy_histogram_hyperbolization" => {
            let d = LfhhParams::default();
            let membership = k.get("membership", d.membership, |v| {
                if matches!(v, V::Atom(a) if a == "linear") { return Ok(Membership::Linear); }
                let (n, mut m) = p_call(v, &["sigmoid", "gauss", "norm_gauss"])?;
                let r = match n {
                    "sigmoid" => Membership::Sigmoid { x0: m.req("x0", p_num)?, gamma: m.req("gamma", p_num)? },
                    "gauss" => Membership::Gauss { sigma: m.req("sigma", p_num)? },
                    _ => Membership::NormGauss { sigma: m.req("sigma", p_num)? },
                };
                m.done().map(|_| r)
            })?;
            Op::Lfhh { p: LfhhParams { grid: k.get("grid", d.grid, p_num)?, cluster: k.get("cluster", d.cluster, p_opt(p_num))?, glb: k.get("glb", d.glb, p_num)?,
                lub: k.get("lub", d.lub, p_num)?, beta: k.get("beta", d.beta, p_num)?, local_beta: k.get("local_beta", d.local_beta, p_bool)?, membership,
                target_median: k.get("target_median", d.target_median, p_opt(p_num))? }, protect_stars: k.get("protect_stars", true, p_bool)? }
        }
        "ghs_luminance" => {
            let d = edit::Ghs::default();
            Op::GhsLuminance(edit::Ghs { stretch: k.get("stretch", d.stretch, p_num)?, b: k.get("b", d.b, p_num)?, sp: k.get("sp", d.sp, p_num)?, lp: k.get("lp", d.lp, p_num)?, hp: k.get("hp", d.hp, p_num)? })
        }
        "text" => Op::Text { text: k.req("text", p_str)?, at: k.req("at", p_two)?, leader: k.get("leader", None, p_opt(p_two))?, size: k.get("size", 48.0, p_num)?,
            rgba: k.get("rgba", [255; 4], |v| p_list(p_num::<u8>)(v)?.try_into().map_err(|_| "expected [r,g,b,a]".to_string()))?, shadow: k.get("shadow", true, p_bool)? },
        _ => return Err(format!("unknown op {key:?}")),
    };
    k.done()?;
    Ok((op, masked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Ghs;

    /// RGB field with ~20 coloured Gaussian stars on a tilted, slightly noisy sky.
    fn stars(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, 3);
        let n = w * h;
        let mut s = 7u32;
        for c in 0..3 { for y in 0..h { for x in 0..w {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            img.data[c * n + y * w + x] = 0.08 + 0.02 * c as f32 + 0.0004 * x as f32 + 0.003 * ((s >> 8) as f32 / (1 << 24) as f32);
        }}}
        for k in 0..20 {
            let (cx, cy) = (6.0 + (k % 5) as f32 * (w as f32 - 12.0) / 4.0, 6.0 + (k / 5) as f32 * (h as f32 - 12.0) / 3.0);
            for c in 0..3 { for y in 0..h { for x in 0..w {
                let r2 = (x as f32 - cx).powi(2) + (y as f32 - cy).powi(2);
                img.data[c * n + y * w + x] += (0.3 + 0.1 * c as f32 + 0.01 * k as f32) * (-r2 / 2.0).exp();
            }}}
        }
        img
    }

    fn assert_same(a: &R<OpOutput>, b: &R<Image>) {
        let (a, b) = (a.as_ref().expect("op ok"), b.as_ref().expect("direct ok"));
        assert!(a.image == *b, "op output differs from the direct engine call");
    }

    /// R1: every variant equals the closure the GUI ran (copied from src/gui/steps.rs at A0 time).
    #[test]
    fn op_parity_all_variants() {
        let p = Progress::none();
        let img = stars(64, 48);
        let mut mono = Image::new(64, 48, 1);
        mono.data.iter_mut().enumerate().for_each(|(i, v)| *v = 0.1 + 0.001 * (i % 97) as f32);
        mono.data[20 * 64 + 30] = 0.95;
        mono.cfa = Some(Cfa::bayer("RGGB").unwrap());
        let r = |x, y, w, h| Rect { x, y, w, h };
        let fr = |rc: Rect| FRect::from_rect(rc, 64, 48);
        let cl = |f: &dyn Fn(&mut Image) -> R<()>| { let mut o = img.clone(); f(&mut o).map(|_| o) };

        let cp = cosmetic::Params { auto_hot: Some(3.0), cfa: true, ..Default::default() };
        let o = Op::Cosmetic(cp.clone()).run(&mono, p);
        let d = cosmetic::correct(&mono, None, &cp);
        assert_same(&o, &d.clone().map(|x| x.0));
        assert_eq!(o.unwrap().log, vec![format!("cosmetic: {} pixels corrected", d.unwrap().1)]);

        assert_same(&Op::Debayer { pattern: None, method: crate::debayer::Method::Bilinear }.run(&mono, p), &process::debayer(&mono, mono.cfa.as_ref().unwrap()));
        assert_same(&Op::Debayer { pattern: Some("GBRG".into()), method: crate::debayer::Method::Bilinear }.run(&mono, p), &process::debayer(&mono, &Cfa::bayer("GBRG").unwrap()));
        assert_same(&Op::Crop(fr(r(5, 7, 30, 20))).run(&img, p), &edit::crop(&img, r(5, 7, 30, 20)));

        let gp = GradientParams { degree: 1, grid: 8, ..Default::default() };
        let o = Op::Gradient { p: gp, protect: vec![fr(r(10, 10, 12, 9))] }.run(&img, p).unwrap();
        let (gi, gb, gm) = gradient::remove_gradient(&img, &gp, &[r(10, 10, 12, 9)]).unwrap();
        assert!(o.image == gi && o.extra == Some(gb));
        assert_eq!(o.log, vec![format!("background model: degree {}, {}/{} samples used", gm.degree, gm.samples_used, gm.samples_total)]);

        assert_same(&Op::BackgroundNeutralization { r: fr(r(0, 0, 20, 10)), hi: 0.2 }.run(&img, p), &cl(&|o| edit::background_neutralization(o, r(0, 0, 20, 10), 0.0, 0.2).map(|_| ())));
        let o = Op::StarWhiteBalance.run(&img, p);
        let mut d = img.clone();
        let f = edit::star_white_balance(&mut d).unwrap();
        assert_same(&o, &Ok(d));
        assert_eq!(o.unwrap().log, vec![format!("white balance factors R {:.3} G {:.3} B {:.3}", f[0], f[1], f[2])]);
        assert_same(&Op::ColorCalibration { white: fr(r(20, 15, 30, 20)), w_hi: 0.9, bg: fr(r(0, 0, 20, 10)), b_hi: 0.2 }.run(&img, p),
            &cl(&|o| edit::color_calibration(o, r(20, 15, 30, 20), 0.0, 0.9, r(0, 0, 20, 10), 0.0, 0.2).map(|_| ())));
        assert_same(&Op::Scnr { method: ScnrMethod::MaximumNeutral, amount: 0.8 }.run(&img, p), &cl(&|o| edit::scnr(o, ScnrMethod::MaximumNeutral, 0.8)));
        let w = |h: f32| { let d = (h * 360.0).min(360.0 - h * 360.0); if d <= 60.0 { 1.0 } else if d >= 90.0 { 0.0 } else { (90.0 - d) / 30.0 } };
        assert_same(&Op::Saturation { amount: 1.0, reds_only: true, protect: 25.0 }.run(&img, p), &color::saturation(&img, 1.0, Some(&w), 25.0));
        assert_same(&Op::Saturation { amount: 0.5, reds_only: false, protect: 0.0 }.run(&img, p), &color::saturation(&img, 0.5, None, 0.0));
        let dp = deconv::Params { psf: deconv::Psf::Gaussian { sigma: 1.2, aspect: 1.0, angle_deg: 0.0 }, iterations: 3, deringing: Some(0.5), luminance_only: false, ..Default::default() };
        assert_same(&Op::Deconvolution(dp.clone()).run(&img, p), &deconv::apply(&img, &dp));
        assert_same(&Op::AutoHistogram { target: 0.15, lo: 0.1, hi: 0.2 }.run(&img, p), &cl(&|o| { edit::auto_histogram(o, 0.15, 0.1, 0.2, true); Ok(()) }));
        for linked in [true, false] {
            let s = if linked { process::auto_stretch_linked(&img, 0.12) } else { process::auto_stretch_to(&img, 0.12) };
            assert_same(&Op::AutoStretch { target: 0.12, linked }.run(&img, p), &cl(&|o| { process::histogram_transform(o, &s); Ok(()) }));
        }
        assert_same(&Op::Arcsinh { stretch: 20.0, black: 0.01 }.run(&img, p), &cl(&|o| { edit::arcsinh_stretch(o, 20.0, 0.01); Ok(()) }));
        let g = Ghs { stretch: 2.0, b: 0.0, sp: 0.05, lp: 0.0, hp: 1.0 };
        assert_same(&Op::Ghs(g).run(&img, p), &cl(&|o| edit::ghs(o, &g)));
        let ht = process::Stretch { shadows: 0.05, midtones: 0.2, highlights: 0.95 };
        assert_same(&Op::HistogramTransform(ht).run(&img, p), &cl(&|o| { process::histogram_transform(o, &[ht]); Ok(()) }));
        let pts = vec![(0.25, 0.4), (0.7, 0.8)];
        let c = process::Curve::new(&pts);
        assert_same(&Op::Curves { points: pts }.run(&img, p), &cl(&|o| { process::apply_curve(o, &c); Ok(()) }));
        let mut np = denoise::Params::preset(0.5);
        np.linear_mask = Some(denoise::LinearMask::default());
        assert_same(&Op::NoiseReduction(np.clone()).run(&img, p), &denoise::apply(&img, &np));
        let sp = StarParams::default();
        assert_same(&Op::StarReduction { star: sp, iterations: 2, amount: 0.7 }.run(&img, p), &mask::reduce_stars(&img, &mask::star_mask(&img, &sp), 2, 0.7, sp.scale));

        let path = std::env::temp_dir().join(format!("darkfield_ops_operand_{}.xisf", std::process::id()));
        io::write_xisf(&img, &path).unwrap();
        let operand = io::load(&path).unwrap();
        let exprs = vec!["$T*0.5+stars*0.5".to_string()];
        let o = Op::PixelMath { exprs: exprs.clone(), operands: vec![("stars".into(), path.clone())] }.run(&img, p);
        let _ = std::fs::remove_file(&path);
        assert_same(&o, &pixelmath::run(&["$T*0.5+stars*0.5"], &img, &[("stars", &operand)]));

        let io3 = InterpOpts { gamma: true, ..Default::default() };
        assert_same(&Op::FastRotate(FastRot::R90Cw).run(&img, p), &Ok(geometry::fast_rotate(&img, FastRot::R90Cw)));
        assert_same(&Op::Rotate { angle: 3.0, clockwise: true, interp: io3 }.run(&img, p), &geometry::rotate(&img, 3.0, true, &io3, true, [0.0; 3]));
        let rs = ResampleSize::Relative { x: 0.5, y: 0.5 };
        assert_same(&Op::Resample { size: rs, interp: io3 }.run(&img, p), &geometry::resample(&img, rs, &io3));
        assert_same(&Op::IntegerResample { factor: -2, mode: BinMode::Median, gamma: false }.run(&img, p), &geometry::integer_resample(&img, -2, BinMode::Median, false));
        let mut ragged = img.clone();
        for c in 0..3 { for y in 0..48 { for x in 0..5 { ragged.data[c * 64 * 48 + y * 64 + x] = f32::NAN; } } }
        let o = Op::AutoCrop.run(&ragged, p).unwrap();
        let (d, r) = geometry::auto_crop(&ragged).unwrap();
        assert!(o.image == d);
        assert_eq!(o.log, vec![format!("auto-crop: kept {}×{} at ({}, {})", r.w, r.h, r.x, r.y)]);

        // P01 local contrast and P03 narrowband tools
        let lp = LheParams { radius: 16, slope_limit: 1.7, amount: 0.7, ..Default::default() };
        assert_same(&Op::LocalContrast(lp).run(&img, p), &contrast::local_hist_eq(&img, &lp, p));
        let hp = HdrmtParams { layers: 4, lightness_mask: true, ..Default::default() };
        assert_same(&Op::Hdrmt(hp).run(&img, p), &contrast::hdrmt(&img, &hp, p));
        let up = UsmParams { amount: 0.3, ..Default::default() };
        assert_same(&Op::UnsharpMask(up).run(&img, p), &contrast::unsharp_mask(&img, &up));
        let curve = vec![(0.0, 0.5), (0.5, 0.0)];
        assert_same(&Op::HueSaturation { curve: curve.clone(), hue_shift: 0.1, protect: 0.0 }.run(&img, p), &contrast::color_saturation_curve(&img, &curve, 0.1));
        assert_same(&Op::HueSaturation { curve: curve.clone(), hue_shift: 0.0, protect: 25.0 }.run(&img, p), &contrast::color_saturation_curve_with(&img, &curve, 0.0, 25.0));
        let mut g = Image::new(64, 48, 1);
        g.data = img.plane(1).to_vec();
        let o = Op::LinearFit { reference: 1, reject_lo: 0.0, reject_hi: 0.92 }.run(&img, p).unwrap();
        assert!(o.image == narrowband::linear_fit(&img, &g, 0.0, 0.92, p).unwrap().0);
        assert!(o.log[0].starts_with("LinearFit to G: R = "), "{:?}", o.log);
        let np = NbNormParams { oiii_boost: 1.5, ..Default::default() };
        assert_same(&Op::NbBalance { palette: Palette::Sho, p: np }.run(&img, p), &narrowband::nb_normalize(&img, Palette::Sho, &np));
        let cp = CmsParams { amount: 1.0, neutral: Neutral::Maximum, ..Default::default() };
        assert_same(&Op::MagentaStars(cp).run(&img, p), &narrowband::correct_magenta_stars(&img, &cp, None, p).map(|x| x.0));
        let lpath = std::env::temp_dir().join(format!("darkfield_ops_l_{}.xisf", std::process::id()));
        let mut l = Image::new(64, 48, 1);
        l.data = img.luminance();
        io::write_xisf(&l, &lpath).unwrap();
        let lp = LrgbParams { chroma_nr: Some((4, 2)), ..Default::default() };
        let o = Op::Lrgb { l: lpath.clone(), p: lp, stretch_rgb: true }.run(&img, p);
        let li = io::load(&lpath).unwrap();
        let _ = std::fs::remove_file(&lpath);
        assert_same(&o, &narrowband::lrgb_from_masters(&li, &img, true, &lp, p).map(|x| x.0));

        // P04 stretches and P13 text
        let r = |x, y, w, h| Rect { x, y, w, h };
        let g = Ghs { stretch: 2.0, b: 3.0, sp: 0.1, lp: 0.0, hp: 0.9 };
        let mp = MasParams { scale_px: 64, ..Default::default() };
        assert_same(&Op::Mas { p: mp, roi: None }.run(&img, p), &stretch::mas(&img, &mp, p));
        assert_same(&Op::Mas { p: mp, roi: Some(fr(r(0, 0, 20, 10))) }.run(&img, p), &stretch::mas(&img, &MasParams { bg_roi: Some(r(0, 0, 20, 10)), ..mp }, p));
        let msp = MsParams { iterations: 10, bg_high: 0.3, mask_type: MaskType::Value, ..Default::default() };
        assert_same(&Op::MaskedStretch { p: msp, roi: Some(fr(r(0, 0, 20, 16))) }.run(&img, p), &stretch::masked_stretch(&img, &MsParams { roi: Some(r(0, 0, 20, 16)), ..msp }, p));
        let ap = AsParams { protection: Some(0.1), max_points: 4096, ..Default::default() };
        let o = Op::AdaptiveStretch { threshold: Some(2e-3), p: ap, roi: None }.run(&img, p).unwrap();
        let (d, c) = stretch::adaptive_stretch(&img, &AsParams { noise_threshold: 2e-3, ..ap }, p).unwrap();
        assert!(o.image == d && o.curve == Some(c));
        // None = AS_AUTO_K × the luminance pixel noise
        let t = AS_AUTO_K * crate::grade::pixel_noise(&img.luminance(), 64, 1) as f64;
        let o = Op::AdaptiveStretch { threshold: None, p: ap, roi: None }.run(&img, p).unwrap();
        assert!(o.image == stretch::adaptive_stretch(&img, &AsParams { noise_threshold: t, ..ap }, p).unwrap().0, "auto threshold {t}");
        assert!(o.log[0].contains("from the image noise"));
        let lp = LfhhParams { grid: 4, ..Default::default() };
        assert_same(&Op::Lfhh { p: lp, protect_stars: true }.run(&img, p), &stretch::lfhh(&img, &lp, Some(&mask::star_mask(&img, &StarParams::default())), p));
        assert_same(&Op::Lfhh { p: lp, protect_stars: false }.run(&img, p), &stretch::lfhh(&img, &lp, None, p));
        assert_same(&Op::GhsLuminance(g).run(&img, p), &stretch::ghs_luminance(&img, &g));
        assert_same(&Op::Text { text: "M 42".into(), at: (0.25, 0.5), leader: Some((0.75, 0.25)), size: 12.0, rgba: [255, 200, 0, 255], shadow: true }.run(&img, p),
            &text::burn(&img, "M 42", (16.0, 24.0), Some((48.0, 12.0)), 12.0, [255, 200, 0, 255], true));
    }

    fn every_variant() -> Vec<Op> {
        let f = FRect { x: 0.1, y: 0.2, w: 0.3333333, h: 0.45 };
        vec![
            Op::Cosmetic(cosmetic::Params { amount: 0.8, cfa: true, dark_hot: Some(2.5), dark_cold: None, auto_hot: Some(3.0), auto_cold: Some(4.5),
                defects: vec![cosmetic::Defect { row: false, pos: 12, range: None }, cosmetic::Defect { row: true, pos: 5, range: Some((1, 9)) }] }),
            Op::Debayer { pattern: None, method: crate::debayer::Method::Vng },
            Op::Debayer { pattern: Some("GBRG".into()), method: crate::debayer::Method::Superpixel },
            Op::Crop(f),
            Op::Gradient { p: GradientParams { degree: 3, grid: 16, k_high: 1.5, k_low: 3.5, correction: Correction::Divide }, protect: vec![f, FRect { x: 0.0, y: 0.5, w: 0.25, h: 0.125 }] },
            Op::Gradient { p: GradientParams::default(), protect: vec![] },
            Op::BackgroundNeutralization { r: f, hi: 0.15 },
            Op::StarWhiteBalance,
            Op::ColorCalibration { white: f, w_hi: 0.85, bg: FRect { x: 0.7, y: 0.7, w: 0.1, h: 0.1 }, b_hi: 0.1 },
            Op::Scnr { method: ScnrMethod::MaximumNeutral, amount: 0.6 },
            Op::Saturation { amount: -0.3, reds_only: true, protect: 12.5 },
            Op::Deconvolution(deconv::Params { psf: deconv::Psf::Moffat { sigma: 1.7, beta: 3.5, aspect: 0.9, angle_deg: 30.0 }, iterations: 7,
                regularization: None, deringing: Some(0.4), luminance_only: false }),
            Op::Deconvolution(deconv::Params { psf: deconv::Psf::VarShape { sigma: 2.1, shape: 1.5, aspect: 1.0, angle_deg: -10.0 }, iterations: 12,
                regularization: Some(vec![(3.0, 1.0), (2.0, 0.7)]), deringing: None, luminance_only: true }),
            Op::Deconvolution(deconv::Params { psf: deconv::Psf::Gaussian { sigma: 0.9, aspect: 0.8, angle_deg: 45.0 }, ..Default::default() }),
            Op::AutoHistogram { target: 0.2, lo: 0.5, hi: 1.5 },
            Op::AutoStretch { target: 0.3, linked: false },
            Op::Arcsinh { stretch: 123.456, black: 0.0001 },
            Op::Ghs(Ghs { stretch: 2.5, b: -1.25, sp: 0.123456789012, lp: 0.01, hp: 0.9 }),
            Op::HistogramTransform(process::Stretch { shadows: 0.01, midtones: 0.123, highlights: 0.99 }),
            Op::Curves { points: vec![(0.25, 0.4), (0.7, 0.8)] },
            Op::Curves { points: vec![] },
            Op::NoiseReduction(denoise::Params { layers: vec![denoise::Layer { enabled: false, bias: 0.1, nr: true, threshold: 2.5, amount: 0.6, iterations: 3 }; 2],
                residual: false, linear_mask: Some(denoise::LinearMask { amplification: 200.0, smoothness: 2.0, inverted: false }) }),
            Op::NoiseReduction(denoise::Params::preset(0.5)),
            Op::Tgv(crate::tgv::TgvParams { strength: 0.35, chrominance: 0.25, smoothness: 0.75, amount: 0.8, deep_sky: false, scales: 4, pit_fill: false, ..Default::default() }),
            Op::MedianNr { strength: 0.6 },
            Op::Mure { gain: 0.11, sigma: 29.9, combination: 54, cycle_spins: 4 },
            Op::LinePattern { columns: false, layers: 7 },
            Op::StarReduction { star: StarParams { threshold: 4.0, scale: 12.0, nebula_reject: 0.2, grow: 3, soften: 2.0 }, iterations: 3, amount: 0.5 },
            Op::PixelMath { exprs: vec!["iif($T > 0.5, \"a\", b) | x, y]=z".into(), "\\path\\".into()],
                operands: vec![("stars".into(), PathBuf::from("/abs/my \"dir\", [x]/stars.xisf")), ("w".into(), PathBuf::from("C:\\Users\\a b\\c=d.fits"))] },
            Op::FastRotate(FastRot::MirrorV),
            Op::FastRotate(FastRot::R90Ccw),
            Op::Rotate { angle: -3.25, clockwise: true, interp: InterpOpts { algo: Algo::Lanczos3, clamp: None, smoothness: 2.5, gamma: true } },
            Op::Rotate { angle: 90.0, clockwise: false, interp: InterpOpts::default() },
            Op::Resample { size: ResampleSize::Relative { x: 0.5, y: 0.333 }, interp: InterpOpts { algo: Algo::CardinalQuinticBSpline, ..Default::default() } },
            Op::Resample { size: ResampleSize::Pixels { w: 2048, h: 0, keep: KeepAspect::Width }, interp: InterpOpts { algo: Algo::MitchellNetravali, clamp: Some(0.5), ..Default::default() } },
            Op::Resample { size: ResampleSize::Area { pixels: 4_000_000 }, interp: InterpOpts::default() },
            Op::IntegerResample { factor: -3, mode: BinMode::Max, gamma: true },
            Op::IntegerResample { factor: 2, mode: BinMode::Average, gamma: false },
            Op::AutoCrop,
            Op::LocalContrast(LheParams { radius: 96, slope_limit: 1.7, amount: 0.7, bins_bits: 10, circular: false }),
            Op::LocalContrast(LheParams::default()),
            Op::Hdrmt(HdrmtParams { layers: 7, iterations: 2, inverted: false, overdrive: 0.25, lightness_mask: true, midtones: Midtones::Manual(0.42), to_lightness: false }),
            Op::Hdrmt(HdrmtParams { midtones: Midtones::None, ..Default::default() }),
            Op::Hdrmt(HdrmtParams::default()),
            Op::UnsharpMask(UsmParams { sigma: 1.25, amount: 0.3, luminance: false }),
            Op::HueSaturation { curve: vec![(0.0, 0.5), (1.0 / 6.0, 0.0), (5.0 / 6.0, -0.25)], hue_shift: 0.05, protect: 12.5 },
            Op::LinearFit { reference: 2, reject_lo: 0.01, reject_hi: 0.9 },
            Op::NbBalance { palette: Palette::ForaxxHoo, p: NbNormParams { oiii_boost: 1.7, sii_boost: 0.8, scnr: 0.5, highlight_reduction: 0.3, brightness: 0.55 } },
            Op::MagentaStars(CmsParams { amount: 1.0, neutral: Neutral::Maximum, preserve_lightness: false, automask: true, linear: true }),
            Op::Lrgb { l: PathBuf::from("/a b/L \"1\".xisf"), p: LrgbParams { weights: [0.9, 1.0, 1.2, 0.8], m_l: 0.45, m_c: 0.4, clip_highlights: false, chroma_nr: Some((4, 2)) }, stretch_rgb: false },
            Op::Lrgb { l: PathBuf::from("L.fits"), p: LrgbParams::default(), stretch_rgb: true },
            Op::Mas { p: MasParams::default(), roi: None },
            Op::Mas { p: MasParams { target_bg: 0.2, aggressiveness: 0.95, drc: 0.25, contrast_recovery: false, scale_px: 128, recovery_intensity: 0.5,
                saturation: Some((0.6, 0.25, false)), bg_roi: None }, roi: Some(f) },
            Op::Mas { p: MasParams { saturation: None, ..Default::default() }, roi: None },
            Op::MaskedStretch { p: MsParams { target_bg: 0.1, iterations: 40, clip_fraction: 0.001, bg_low: 0.01, bg_high: 0.04, roi: None, mask_type: MaskType::Value }, roi: Some(f) },
            Op::MaskedStretch { p: MsParams::default(), roi: None },
            Op::AdaptiveStretch { threshold: None, p: AsParams::default(), roi: None },
            Op::AdaptiveStretch { threshold: Some(1.25e-4), p: AsParams { protection: Some(0.08), max_points: 65536, ..Default::default() }, roi: Some(f) },
            Op::Lfhh { p: LfhhParams::default(), protect_stars: true },
            Op::Lfhh { p: LfhhParams { grid: 9, cluster: None, glb: 0.2, lub: 0.9, beta: 1.4, local_beta: false, membership: Membership::Sigmoid { x0: 0.5, gamma: 8.0 }, target_median: None }, protect_stars: false },
            Op::Lfhh { p: LfhhParams { membership: Membership::NormGauss { sigma: 0.3 }, ..Default::default() }, protect_stars: true },
            Op::Lfhh { p: LfhhParams { membership: Membership::Gauss { sigma: 0.25 }, ..Default::default() }, protect_stars: true },
            Op::GhsLuminance(Ghs { stretch: 3.0, b: 6.0, sp: 0.0123, lp: 0.0, hp: 0.95 }),
            Op::Text { text: "NGC \"2244\" \\ Rosette – Ω".into(), at: (0.1, 0.9), leader: Some((0.5, 0.45)), size: 36.5, rgba: [255, 128, 0, 200], shadow: true },
            Op::Text { text: "x".into(), at: (0.0, 0.0), leader: None, size: 12.0, rgba: [255; 4], shadow: false },
        ]
    }

    #[test]
    fn op_text_roundtrip_every_variant() {
        for op in every_variant() {
            let t = op.to_text();
            assert!(!t.contains('\n'));
            assert_eq!(Op::parse(&t).unwrap_or_else(|e| panic!("{t}: {e}")), op, "{t}");
        }
        let masks = [Masked::default(),
            Masked { mask: Some(MaskSpec::Range(RangeParams { lo: 0.1, hi: 0.9, fuzziness: 0.05, smoothness: 2.0, screening: true, invert: true })), invert: true },
            Masked { mask: Some(MaskSpec::Star(StarParams { threshold: 3.0, ..Default::default() })), invert: false }];
        for (op, m) in every_variant().into_iter().zip(masks.iter().cycle()) {
            let t = format!("{}{}", op.to_text(), m.to_text());
            assert_eq!(parse_masked(&t).unwrap(), (op, m.clone()), "{t}");
        }
    }

    #[test]
    fn parse_rejects_unknown_and_defaults_missing() {
        assert_eq!(Op::parse("noise_reduction").unwrap(), Op::NoiseReduction(denoise::Params::default()));
        assert_eq!(Op::parse("deconvolution").unwrap(), Op::Deconvolution(deconv::Params::default()));
        assert_eq!(Op::parse("gradient_removal degree=3").unwrap(), Op::Gradient { p: GradientParams { degree: 3, ..Default::default() }, protect: vec![] });
        for bad in ["frobnicate x=1", "scnr amount=1 colour=2", "scnr amount=1 amount=2", "crop", "crop rect=[0,0,1]", "scnr amount=\"x",
                    "auto_stretch linked=yes", "scnr amount=1 mask=range(lo=0.1) invert=true", "deconvolution psf=gaussian(sigma=1,bogus=2)", "", "pixelmath"] {
            assert!(Op::parse(bad).is_err(), "{bad:?} parsed");
        }
        assert!(parse_masked("scnr mask=range(lo=0.1)").is_ok());
        // a missing threshold means "from the image noise", not the dump's 1e-3 (ledger ruling)
        assert_eq!(Op::parse("adaptive_stretch").unwrap(), Op::AdaptiveStretch { threshold: None, p: AsParams::default(), roi: None });
        assert_eq!(Op::parse("multiscale_adaptive_stretch").unwrap(), Op::Mas { p: MasParams::default(), roi: None });
        for bad in ["text", "text text=\"a\" at=[0.1]", "text text=\"a\" at=[0,0] rgba=[1,2,3]", "local_fuzzy_histogram_hyperbolization membership=cubic",
                    "masked_stretch mask_type=hue", "multiscale_adaptive_stretch saturation=sat(amount=1,x=2)"] {
            assert!(Op::parse(bad).is_err(), "{bad:?} parsed");
        }
    }

    #[test]
    fn five_arms_match_gui_call_sites() {
        let ops = every_variant();
        let labels: Vec<String> = ops.iter().map(Op::label).collect();
        for l in ["cosmetic correction", "debayer", "crop", "gradient removal", "background neutralization", "star white balance", "colour calibration", "SCNR",
                  "saturation", "deconvolution", "auto histogram", "auto stretch", "arcsinh stretch", "GHS", "histogram transform", "curves", "noise reduction",
                  "star reduction", "PixelMath iif($T > 0.5, \"a\", b) | x, y]=z | \\path\\", "fast rotation", "rotation", "resample",
                  "integer resample", "auto-crop", "local contrast", "HDR compression", "unsharp mask", "hue saturation", "linear fit", "palette balance",
                  "magenta star correction", "LRGB combination", "MAS", "masked stretch", "adaptive stretch", "fuzzy local contrast", "GHS luminance", "text"] {
            assert!(labels.iter().any(|x| x == l), "{l}");
        }
        let stretching: Vec<String> = ops.iter().filter(|o| o.stretches()).map(Op::label).collect();
        let st = ["histogram transform", "auto stretch", "auto histogram", "arcsinh stretch", "GHS", "LRGB combination", "MAS", "masked stretch", "adaptive stretch", "GHS luminance"];
        assert!(stretching.iter().all(|l| st.contains(&l.as_str())) && stretching.len() == 15, "{stretching:?}");
        assert!(ops.iter().filter(|o| !o.maskable()).all(|o| ["star reduction", "text"].contains(&o.label().as_str()) || o.geometric()));
        assert!(ops.iter().filter(|o| o.geometric()).all(|o| ["crop", "fast rotation", "rotation", "resample", "integer resample", "auto-crop", "LRGB combination"].contains(&o.label().as_str())));
        assert!(ops.iter().filter(|o| o.linear_only()).all(|o| ["deconvolution", "linear fit", "MAS", "masked stretch", "adaptive stretch"].contains(&o.label().as_str())));
    }

    #[test]
    fn frect_roundtrip_and_scaling() {
        for (w, h) in [(300, 200), (400, 300), (4627, 3479), (64, 48), (7, 3)] {
            for x in (0..w).step_by((w / 13).max(1)) { for rw in [1, 2, 3, w / 3, w - x].into_iter().filter(|&v| v >= 1 && x + v <= w) {
                let y = (x * h / w).min(h - 1);
                let rect = Rect { x, y, w: rw, h: h - y };
                assert_eq!(FRect::from_rect(rect, w, h).to_rect(w, h), Some(rect), "{w}x{h} {rect:?}");
            }}
        }
        let f = FRect::from_rect(Rect { x: 100, y: 30, w: 200, h: 150 }, 400, 300);
        assert_eq!(f.to_rect(800, 600), Some(Rect { x: 200, y: 60, w: 400, h: 300 }));
        assert_eq!(f.to_rect(1, 1), Some(Rect { x: 0, y: 0, w: 1, h: 1 }));
        assert_eq!(FRect { x: 0.99, y: 0.99, w: 0.0, h: 0.0 }.to_rect(1, 1), Some(Rect { x: 0, y: 0, w: 1, h: 1 }));
        assert_eq!(f.to_rect(0, 5), None);
        assert_eq!(FRect { x: f32::NAN, ..f }.to_rect(10, 10), None);
        assert_eq!(FRect { x: -0.5, y: 2.0, w: 9.0, h: 1.0 }.to_rect(10, 10), Some(Rect { x: 0, y: 9, w: 10, h: 1 }));
    }

    #[test]
    fn run_errors_never_panic() {
        let p = Progress::none();
        let one = Image::new(1, 1, 1);
        let empty = Image::new(0, 0, 3);
        for op in every_variant() {
            let _ = op.run(&one, p);
            let _ = op.run(&empty, p);
        }
        assert!(Op::Debayer { pattern: None, method: Default::default() }.run(&one, p).is_err());
        let c = Progress::new();
        c.cancel();
        assert_eq!(Op::StarWhiteBalance.run(&stars(16, 16), &c).err(), Some("cancelled".to_string()));
    }
}
