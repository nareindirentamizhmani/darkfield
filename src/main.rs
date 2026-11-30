//! DarkField GUI. App state and the edit/undo/batch logic live here; layout is in gui/.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod gui;
use darkfield::{contrast, narrowband, denoise, batch, cosmetic, fits_write::{self, FitsBitpix}, integrate, localnorm, edit::{Ghs, History, Rect}, gradient::GradientParams, io, mask::{self, RangeParams, StarParams}, ops::{FRect, Op, OpOutput}, process::{self, Stretch}, progress::Progress, raster::{self, Depth}, stack, Cfa, Image};
use rayon::prelude::*;
use eframe::egui;
use std::{path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc}, thread, time::Instant};

fn main() -> eframe::Result {
    eframe::run_native(
        "DarkField",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]).with_min_inner_size([1180.0, 660.0])
                .with_icon(window_icon()),
            ..Default::default()
        },
        Box::new(|cc| {
            gui::theme::apply(&cc.egui_ctx);
            let mut app = App::default();
            // Optional: open a file passed on the command line.
            if let Some(p) = std::env::args_os().nth(1).map(PathBuf::from) {
                match io::load(&p) {
                    Ok(img) => { app.log.push(format!("opened {}", p.display())); app.load_image(img); app.open_path = Some(p); app.welcome = false; app.step = 1; }
                    Err(e) => app.log.push(format!("open failed: {e}")),
                }
            }
            Ok(Box::new(app))
        }),
    )
}

/// Window/Dock icon: the brand mark (assets/brand/icon-256.png), decoded once at startup.
fn window_icon() -> egui::IconData {
    let png = include_bytes!("../assets/brand/icon-256.png");
    match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
        Ok(i) => { let i = i.to_rgba8(); egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() } }
        Err(_) => egui::IconData::default(),
    }
}

enum Msg { Log(String), Done(Result<Image, String>), BatchDone(Result<Vec<PathBuf>, String>) }

/// Edit = an `Op` (History entry); Load = open / combine (replaces the image via `load_image`; `path` = the file opened);
/// Task = export / SER extraction (writes files, logs its lines, leaves the image alone).
enum JobKind { Edit { op: Op, invert: bool }, Load { path: Option<PathBuf> }, Task }

/// The one background edit job (P25 §4.3), separate from the stack/batch `rx`. Cancelling drops the job and with it
/// the receiver, so a late result has nowhere to go.
struct EditJob {
    label: String,
    kind: JobKind,
    started: Instant,
    /// `App::image_gen` at start: an edit whose source image was replaced meanwhile is discarded.
    image_gen: u64,
    progress: Progress,
    /// (output, mask applied)
    rx: mpsc::Receiver<Result<(OpOutput, bool), String>>,
}

/// What a drag on the preview selects.
#[derive(Clone, Copy, PartialEq, Default)]
enum SelTarget { #[default] Crop, Background, White, Protect }

/// What a single click on the preview picks (separate from drags; any step).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pick { GhsSp, TextAt, TextLeader }

struct App {
    image: Option<Image>,
    history: History,
    /// Display auto-stretch state paired with each undo/redo entry (same order as History).
    stf_undo: Vec<bool>,
    stf_redo: Vec<bool>,
    tex: Option<egui::TextureHandle>,
    dirty: bool,
    auto_stf: bool,
    ht: Stretch,
    curve_pts: Vec<(f32, f32)>,
    hist: Vec<u32>,
    log: Vec<String>,
    // selections (image pixels)
    sel_target: SelTarget,
    drag_start: Option<(f32, f32)>,
    sel_crop: Option<Rect>,
    sel_bg: Option<Rect>,
    sel_white: Option<Rect>,
    /// Regions excluded from gradient sampling (large nebulae/galaxies).
    sel_protect: Vec<Rect>,
    grad: GradientParams,
    /// Background model from the last gradient removal, shown on request.
    grad_model: Option<Image>,
    // tool params
    asinh_s: f32,
    asinh_black: f32,
    ghs: Ghs,
    ah_target: f32,
    /// Beginner auto stretch: background brightness (0.25 = the screen preview).
    as_target: f32,
    /// Auto stretch: one curve for all channels (keeps white balance).
    as_linked: bool,
    sat_amount: f32,
    sat_reds: bool,
    sat_protect: f32,
    ah_clip_lo: f32,
    ah_clip_hi: f32,
    bg_hi: f32,
    w_hi: f32,
    scnr_avg: bool,
    scnr_amount: f32,
    // guided workflow (layout only)
    /// Current step, index into gui::STEPS.
    step: usize,
    /// Welcome screen until the user picks a path (only while no image is open).
    welcome: bool,
    /// Launch splash (assets/brand/splash-small.png): shown until `Instant` + 2.2 s, or any click/key.
    splash: Option<Instant>,
    /// About window open (splash art + declarations panel).
    about_open: bool,
    show_log: bool,
    show_history: bool,
    /// Stack step's fine-tune tab; Stretch step's method chip.
    stack_tab: usize,
    /// Debayer method (Prepare card and batch); drizzle settings for the batch (None = off).
    debayer: darkfield::debayer::Method,
    drizzle: Option<darkfield::drizzle::Params>,
    /// Batch: allow lights of different sizes in one set; FastIntegration threshold; next run ignores the resume journal.
    batch_mixed: bool,
    batch_fast: Option<usize>,
    batch_fresh: bool,
    stretch_method: usize,
    // stacking
    lights: Vec<PathBuf>,
    bias: Vec<PathBuf>,
    darks: Vec<PathBuf>,
    flats: Vec<PathBuf>,
    rx: Option<mpsc::Receiver<Msg>>,
    /// None = use file header (Auto)
    bayer: Option<&'static str>,
    no_dark_opt: bool,
    // batch wizard
    batch_plan: Option<batch::Plan>,
    batch_text: String,
    batch_out: Option<PathBuf>,
    batch_reject: f32,
    batch_mem_gb: f32,
    cancel: Arc<AtomicBool>,
    batch_running: bool,
    // masks
    mask: Option<Image>,
    mask_on: bool,
    mask_invert: bool,
    show_mask: bool,
    range: RangeParams,
    starp: StarParams,
    // PixelMath
    pm_exprs: [String; 3],
    pm_rgb: bool,
    /// (name, path, image): the path replays the operand (`Op::PixelMath`), the image serves "Result → mask".
    pm_ops: Vec<(String, PathBuf, Image)>,
    // star reduction
    sr_iter: usize,
    // noise reduction (MultiscaleLinearTransform)
    nr_strength: f32,
    nr_custom: bool,
    /// Reduce noise method: 0 multiscale (MLT), 1 TGV, 2 median (MMT).
    nr_method: usize,
    nr_tgv: darkfield::tgv::TgvParams,
    /// MURE (mono): gain e-/DN, read noise DN, frames combined; line-pattern direction.
    mure: (f32, f32, usize),
    lp_columns: bool,
    nr: denoise::Params,
    nr_mask: bool,
    nr_lmask: denoise::LinearMask,
    // deconvolution (Stretch step, linear only); dc_sigma 0 = measure from stars
    dc_iter: usize,
    dc_dering: f32,
    dc_sigma: f32,
    dc_measured: Option<f32>,
    // channel combination: R, G, B, Ha master paths; Ha weight
    cc_paths: [Option<std::path::PathBuf>; 4],
    cc_ha: f32,
    sr_amount: f32,
    // cosmetic correction (auto sigma 0 = off)
    cc_hot: f32,
    cc_cold: f32,
    cc_amount: f32,
    cc_defects: String,
    cc_batch: bool,
    // integration (batch)
    ii: integrate::Params,
    ii_maps: bool,
    ln_on: bool,
    ln: localnorm::Params,
    reg: stack::RegParams,
    edit_job: Option<EditJob>,
    /// The open file panel (at most one) and what its paths are for; see `dialog`.
    dlg: Option<(Dlg, mpsc::Receiver<Vec<PathBuf>>)>,
    /// Bumped by every `set_image`.
    image_gen: u64,
    /// File the current image was opened from (None after a stack or combine); the SER card keys on it.
    open_path: Option<PathBuf>,
    /// "Save as…" format last used (index into SAVE_FORMATS); Cmd/Ctrl+S reuses it.
    save_fmt: usize,
    /// A 16-bit raster was opened (ASDISPLY '?'): ask once whether it is already stretched.
    ask_display: bool,
    export: ExportUi,
    /// SER extraction range, 1-based inclusive; `ser_to` 0 = through the last frame.
    ser_from: usize,
    ser_to: usize,
    // geometry (Prepare): rotation angle (degrees) and direction, resample percent or long edge, binning, shared interpolation
    rot_angle: f64,
    rot_cw: bool,
    rs_pct: f64,
    rs_px: bool,
    rs_long: usize,
    bin_factor: i32,
    bin_mode: darkfield::geometry::BinMode,
    geo_interp: darkfield::interp::InterpOpts,
    /// None = automatic (on for stretched images: the Rotation doc asks for gamma correction on non-linear data).
    geo_gamma: Option<bool>,
    // local contrast and sharpening (Finish, P01)
    lhe: contrast::LheParams,
    hdr: contrast::HdrmtParams,
    /// HDRMT manual midtones value (used when the Manual option is picked).
    hdr_mid: f32,
    usm: contrast::UsmParams,
    /// Saturation → Advanced → "By hue": change at R, Y, G, C, B, M (−1…3).
    sat_by_hue: bool,
    sat_hue: [f32; 6],
    /// Masks → Advanced → "Soften mask" Gaussian σ (px).
    mask_soften: f32,
    // narrowband and channel tools (Colour/Finish, P03)
    /// Combine card mode: 0 RGB(+Ha), 1 Narrowband, 2 LRGB.
    cc_mode: usize,
    /// Ha, OIII, SII master paths.
    nb_paths: [Option<PathBuf>; 3],
    nb: narrowband::NbCombine,
    /// Palette of the open image when it came from narrowband combine (ASPALETT, consumed in `load_image`): shows "Balance".
    nb_palette: Option<narrowband::Palette>,
    nb_bal: narrowband::NbNormParams,
    lrgb_l: Option<PathBuf>,
    lrgb: narrowband::LrgbParams,
    /// LRGB "Reduce colour noise" and its (removed, protected) layers.
    lrgb_nr: bool,
    lrgb_layers: (usize, usize),
    /// LinearFit reference channel; None = the brightest median.
    lf_ref: Option<usize>,
    lf_lo: f32,
    lf_hi: f32,
    cms: narrowband::CmsParams,
    /// PixelMath → Advanced → Extract channels colour space.
    ce_space: usize,
    // stretches (P04)
    mas: darkfield::stretch::MasParams,
    /// Smart / masked / adaptive stretch: use the blue box as the background reference.
    mas_roi: bool,
    ms: darkfield::stretch::MsParams,
    ms_roi: bool,
    as_p: darkfield::stretch::AsParams,
    /// Adaptive stretch threshold from the image noise (default); off = coefficient × 10^exponent.
    as_auto: bool,
    as_coef: f64,
    as_exp: i32,
    as_roi: bool,
    /// Last adaptive stretch curve (shown in its card, "Open in Curves").
    as_curve: Option<Vec<(f32, f32)>>,
    /// GHS colour mode: luminance (keeps colour) instead of per channel.
    ghs_lum: bool,
    lfhh: darkfield::stretch::LfhhParams,
    lfhh_stars: bool,
    // text (P13 #44): `txt_size` in % of the image height; `txt_at` in image pixels while waiting for the leader click
    txt: String,
    txt_size: f32,
    txt_col: egui::Color32,
    txt_shadow: bool,
    txt_leader: bool,
    txt_at: Option<(f32, f32)>,
    pick: Option<Pick>,
}

/// Finish → "Export for sharing" settings (P05 §8).
pub(crate) struct ExportUi {
    /// 0 JPEG, 1 PNG, 2 TIFF
    pub(crate) fmt: usize,
    pub(crate) quality: u8,
    pub(crate) png16: bool,
    /// TIFF depth: 0 = 8-bit, 1 = 16-bit, 2 = 32-bit float
    pub(crate) tiff_depth: usize,
    pub(crate) tiff_comp: raster::TiffCompression,
    pub(crate) big_tiff: bool,
    /// Bake in the screen stretch while the image is linear and the screen stretch is on.
    pub(crate) stretch: bool,
    pub(crate) meta: bool,
    /// Empty = the OBJECT keyword.
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) copyright: String,
}

impl Default for ExportUi {
    fn default() -> Self {
        // Deflate, not the spec's LZW: LZW was slower and larger than raw on the Rosette 16-bit export (ledger ruling)
        Self { fmt: 0, quality: 90, png16: false, tiff_depth: 1, tiff_comp: raster::TiffCompression::Deflate, big_tiff: false, stretch: true, meta: true,
            title: String::new(), artist: String::new(), copyright: String::new() }
    }
}

/// "Save as…" formats: (menu label, extension). TIFF 16 and TIFF 32f share `.tif`, so the format is picked before the dialog.
pub(crate) const SAVE_FORMATS: [(&str, &str); 4] = [("XISF", "xisf"), ("FITS (32-bit float)", "fits"), ("TIFF (16-bit)", "tif"), ("TIFF (32-bit float)", "tif")];

/// Working-copy save: dispatch by extension (P05 §8); a TIFF's depth comes from the chosen format (`fmt` 3 = 32-bit float).
/// No stretch is baked in: that is "Export for sharing".
fn write_as(img: &Image, path: &Path, fmt: usize) -> Result<(), String> {
    let tiff = |depth| raster::write_tiff(img, path, &raster::ExportOptions { depth, metadata: Some(raster::Metadata::from_image(img)), ..Default::default() });
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("xisf") => io::write_xisf(img, path),
        Some("fits" | "fit" | "fts") => fits_write::write_fits(img, path, FitsBitpix::F32),
        Some("tif" | "tiff") => tiff(if fmt == 3 { Depth::F32 } else { Depth::U16 }),
        _ => Err("unsupported extension (use .xisf, .fits or .tif)".into()),
    }
}

/// History label pushed when an image opens display-referred (ASDISPLY 'T', or the user answers "Already stretched").
pub(crate) const DISPLAY_REFERRED: &str = "import (display-referred)";

impl Default for App {
    fn default() -> Self {
        Self {
            image: None, history: History::default(), stf_undo: vec![], stf_redo: vec![], tex: None, dirty: false, auto_stf: true,
            ht: Stretch::default(), curve_pts: vec![], hist: vec![], log: vec![],
            sel_target: SelTarget::Crop, drag_start: None, sel_crop: None, sel_bg: None, sel_white: None, sel_protect: vec![],
            grad: GradientParams::default(), grad_model: None,
            asinh_s: 20.0, asinh_black: 0.0,
            ghs: Ghs { stretch: 2.0, b: 0.0, sp: 0.05, lp: 0.0, hp: 1.0 },
            ah_target: 0.15, as_target: 0.12, as_linked: true, sat_amount: 1.0, sat_reds: false, sat_protect: 25.0, ah_clip_lo: 0.0, ah_clip_hi: 0.0,
            bg_hi: 0.2, w_hi: 0.9, scnr_avg: true, scnr_amount: 1.0,
            step: 0, welcome: true, splash: Some(Instant::now()), about_open: false, show_log: false, show_history: false, stack_tab: 0, debayer: Default::default(), drizzle: None, batch_mixed: false, batch_fast: Some(150), batch_fresh: false, stretch_method: 0,
            lights: vec![], bias: vec![], darks: vec![], flats: vec![], rx: None,
            bayer: None, no_dark_opt: false,
            batch_plan: None, batch_text: String::new(), batch_out: None, batch_reject: 3.0, batch_mem_gb: 16.0, cancel: Arc::new(AtomicBool::new(false)), batch_running: false,
            mask: None, mask_on: true, mask_invert: false, show_mask: false, range: RangeParams::default(), starp: StarParams::default(),
            pm_exprs: ["$T".into(), "$T".into(), "$T".into()], pm_rgb: false, pm_ops: vec![],
            sr_iter: 2, sr_amount: 0.7,
            nr_strength: 0.5, nr_custom: false, nr_method: 0, nr_tgv: Default::default(), mure: (1.0, 0.0, 1), lp_columns: true, nr: denoise::Params::preset(0.5), nr_mask: false, nr_lmask: denoise::LinearMask::default(),
            dc_iter: 5, dc_dering: 0.5, dc_sigma: 0.0, dc_measured: None, cc_paths: Default::default(), cc_ha: 0.5,
            cc_hot: 3.0, cc_cold: 3.0, cc_amount: 1.0, cc_defects: String::new(), cc_batch: false,
            ii: integrate::Params::default(), ii_maps: false, ln_on: false, ln: localnorm::Params::default(), reg: stack::RegParams::default(),
            edit_job: None, dlg: None, image_gen: 0,
            open_path: None, save_fmt: 0, ask_display: false, export: ExportUi::default(), ser_from: 1, ser_to: 0,
            rot_angle: 0.0, rot_cw: false, rs_pct: 50.0, rs_px: false, rs_long: 2048, bin_factor: 2, bin_mode: Default::default(),
            geo_interp: Default::default(), geo_gamma: None,
            // LHE contrast limit 1.7 (NGC 7023 tutorial; PixInsight 2); strength 0.15 (ledger ruling: unmasked 0.7 raised the
            // stretched M101 sky σ ×1.46; 0.15 keeps it ≤ ×1.09, realdata_p04_lhe_default_sky_grain); HDRMT lightness mask on
            // (doc: prevents ringing); USM amount 0.3 (ledger ruling: PixInsight's 0.8 is harsh on 16 MP data)
            lhe: contrast::LheParams { slope_limit: 1.7, amount: 0.15, ..Default::default() },
            hdr: contrast::HdrmtParams { lightness_mask: true, ..Default::default() }, hdr_mid: 0.5,
            usm: contrast::UsmParams { amount: 0.3, ..Default::default() },
            sat_by_hue: false, sat_hue: [1.0; 6], mask_soften: 2.0,
            cc_mode: 0, nb_paths: Default::default(), nb: narrowband::NbCombine::new(narrowband::Palette::Hoo), nb_palette: None,
            nb_bal: Default::default(), lrgb_l: None, lrgb: Default::default(), lrgb_nr: true, lrgb_layers: (4, 2),
            lf_ref: None, lf_lo: 0.0, lf_hi: 0.92,
            // doc default Amount 0.8, Average neutral (ledger ruling: Maximum/1 turned the white-balanced M101 sky green,
            // R/G/B medians 0.132/0.108/0.120 → 0.113/0.117/0.101; Average/0.8 gave 0.127/0.110/0.115)
            cms: narrowband::CmsParams::default(), ce_space: 0,
            // Smart stretch GUI defaults (design choice, measured on Rosette and M101 against the linked auto stretch at the
            // same sky): the dump's aggressiveness 0.7 / scale 1024 gave nebula/galaxy contrast 0.32× / 0.49× the auto
            // stretch (a flat, washed-out look); 0.95 / 128 px (the doc prose's "7 (128 pixels)") gives 1.00× / 1.00× with
            // star FWHM still 0.55× / 0.65×.
            mas: darkfield::stretch::MasParams { aggressiveness: 0.95, scale_px: 128, ..Default::default() }, mas_roi: false,
            ms: Default::default(), ms_roi: false,
            as_p: Default::default(), as_auto: true, as_coef: 1.0, as_exp: -3, as_roi: false, as_curve: None,
            ghs_lum: false, lfhh: Default::default(), lfhh_stars: true,
            // text size in % of the image height (design choice: 48 px read tiny on the 3908 px Rosette)
            txt: String::new(), txt_size: 3.0, txt_col: egui::Color32::WHITE, txt_shadow: true, txt_leader: false, txt_at: None, pick: None,
        }
    }
}

const FILTER_EXT: &[&str] = &["xisf", "fits", "fit", "fts", "fz", "ser", "cr2", "CR2", "dng", "DNG", "arw", "ARW", "raf", "RAF", "nef", "NEF",
    "tif", "tiff", "TIF", "TIFF", "png", "PNG", "jpg", "jpeg", "JPG", "JPEG"];

impl App {
    /// Replace the image without history (open / stack result start a fresh history). Callers that opened a file set
    /// `open_path` afterwards. Private import keywords are consumed here, so every load path (CLI, open, stack, combine)
    /// handles them: LOADNOTE lines go to the log (ledger ruling), ASDISPLY 'T' marks the image stretched, '?' asks.
    fn load_image(&mut self, mut img: Image) {
        self.history.clear();
        self.stf_undo.clear();
        self.stf_redo.clear();
        self.auto_stf = true; // new files / stacks are linear
        self.sel_crop = None; self.sel_bg = None; self.sel_white = None; self.sel_protect.clear(); self.grad_model = None;
        self.mask = None;
        self.open_path = None;
        self.ser_from = 1; self.ser_to = 0;
        let take = |img: &mut Image, k: &str| { let v: Vec<String> = img.keywords.iter().filter(|(x, _)| x == k).map(|(_, v)| v.clone()).collect(); img.keywords.retain(|(x, _)| x != k); v };
        let notes = take(&mut img, "LOADNOTE");
        let disp = take(&mut img, "ASDISPLY");
        // narrowband combine marks its result with the palette, so the Colour step offers "Balance narrowband palette"
        self.nb_palette = take(&mut img, "ASPALETT").first().and_then(|k| narrowband::Palette::ALL.into_iter().find(|p| p.key() == k));
        self.set_image(img);
        self.log.extend(notes);
        self.ask_display = disp.iter().any(|v| v == "?");
        if disp.iter().any(|v| v == "T") { self.mark_display_referred(); }
    }

    /// The open image is already stretched (8-bit raster, or the user said so): a History marker makes `stretched()` true
    /// and turns the screen stretch off, through `commit` so the display-stretch undo stack stays aligned.
    pub(crate) fn mark_display_referred(&mut self) {
        self.ask_display = false;
        if let Some(img) = self.image.clone() { self.commit(DISPLAY_REFERRED, true, false, false, img); }
    }

    fn set_image(&mut self, img: Image) {
        self.image_gen += 1;
        self.hist = histogram(&img);
        self.image = Some(img);
        self.dirty = true;
    }

    /// Synchronous edit with undo (only "view background model", which is instant and not an `Op`).
    fn apply_with(&mut self, label: &str, stretched: bool, maskable: bool, f: impl FnOnce(&Image) -> Result<Image, String>) {
        let Some(cur) = &self.image else { return };
        let invert = self.mask_invert;
        let mask = self.mask.as_ref().filter(|_| maskable && self.mask_on);
        match f(cur).and_then(|next| masked_result(cur, next, mask, invert)) {
            Ok((next, masked)) => self.commit(label, stretched, masked, invert, next),
            Err(e) => self.log.push(format!("{label} failed: {e}")),
        }
    }

    /// Run `op` on a worker through the active mask (if `op.maskable()`); the result is committed by `poll_edit`.
    /// No-op while another edit job runs (its buttons are disabled anyway).
    pub(crate) fn apply_async(&mut self, op: Op) {
        if self.edit_job.is_some() { return; }
        let Some(cur) = &self.image else { return };
        // ponytail: one image clone per job (~40 ms at 16 MP RGB); Arc<Image> in App if this shows up in profiles
        let src = cur.clone();
        let mask = self.mask.clone().filter(|_| op.maskable() && self.mask_on);
        let invert = self.mask_invert;
        let (tx, rx) = mpsc::channel();
        let p = Progress::new();
        let (pw, o) = (p.clone(), op.clone());
        thread::spawn(move || {
            let r = o.run(&src, &pw).and_then(|out| {
                let OpOutput { image, log, extra, curve } = out;
                masked_result(&src, image, mask.as_ref(), invert).map(|(image, m)| (OpOutput { image, log, extra, curve }, m))
            });
            let _ = tx.send(r);
        });
        self.edit_job = Some(EditJob { label: op.label(), kind: JobKind::Edit { op, invert }, started: Instant::now(), image_gen: self.image_gen, progress: p, rx });
    }

    /// Run a load (open, combine) on a worker; on success its log lines are logged and the image replaces the current one.
    pub(crate) fn load_async(&mut self, label: &str, f: impl FnOnce(&Progress) -> Result<(Image, Vec<String>), String> + Send + 'static) {
        self.spawn_job(label, JobKind::Load { path: None }, move |p| f(p).map(|(image, log)| OpOutput { image, log, extra: None, curve: None }));
    }

    /// Run file output (export, SER extraction) on a worker; on success its lines are logged. The image is untouched.
    pub(crate) fn task_async(&mut self, label: &str, f: impl FnOnce(&Progress) -> Result<Vec<String>, String> + Send + 'static) {
        self.spawn_job(label, JobKind::Task, move |p| f(p).map(|log| OpOutput { image: Image::new(0, 0, 1), log, extra: None, curve: None }));
    }

    fn spawn_job(&mut self, label: &str, kind: JobKind, f: impl FnOnce(&Progress) -> Result<OpOutput, String> + Send + 'static) {
        if self.edit_job.is_some() { return; }
        let (tx, rx) = mpsc::channel();
        let p = Progress::new();
        let pw = p.clone();
        thread::spawn(move || { let _ = tx.send(f(&pw).map(|o| (o, false))); });
        self.edit_job = Some(EditJob { label: label.into(), kind, started: Instant::now(), image_gen: self.image_gen, progress: p, rx });
    }

    /// Label of the running edit job.
    /// Back to the home screen with a fresh App (the splash is not shown again). Cancels a running stack or edit job.
    /// Asks first when there are edits or work in progress. Settings the user typed are discarded too.
    pub(crate) fn new_session(&mut self) {
        let work = self.history.undo_label().is_some() || self.batch_running || self.edit_job.is_some();
        if work {
            let r = rfd::MessageDialog::new().set_title("Start over?")
                .set_description("This closes the open image and discards its edits, history and any stack in progress. Save first if you need the result.")
                .set_buttons(rfd::MessageButtons::OkCancelCustom("Keep working".into(), "Start over".into())).show();
            if r != rfd::MessageDialogResult::Custom("Start over".into()) { return; }
        }
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(j) = &self.edit_job { j.progress.cancel(); }
        *self = App { splash: None, ..App::default() };
    }

    pub(crate) fn busy(&self) -> Option<&str> { self.edit_job.as_ref().map(|j| j.label.as_str()) }

    pub(crate) fn cancel_job(&mut self) {
        if let Some(j) = self.edit_job.take() { j.progress.cancel(); self.log.push(format!("{} cancelled", j.label)); }
    }

    /// Commit a finished edit job (called every frame; returns at once while it runs).
    fn poll_edit(&mut self) {
        let Some(job) = &self.edit_job else { return };
        let r = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("worker stopped unexpectedly (see terminal for details)".into()),
        };
        let job = self.edit_job.take().unwrap();
        match (job.kind, r) {
            (_, Err(e)) => self.log.push(format!("{} failed: {e}", job.label)),
            (JobKind::Edit { .. }, Ok(_)) if job.image_gen != self.image_gen => self.log.push(format!("{} discarded: the image changed meanwhile", job.label)),
            (JobKind::Edit { op, invert }, Ok((out, masked))) => {
                // a geometry op moves pixels even when the size is kept (180°, mirrors): selections and the mask no longer fit
                if op.geometric() { self.clear_selections(); }
                if out.curve.is_some() { self.as_curve = out.curve; }
                self.commit(&job.label, op.stretches(), masked, invert, out.image);
                self.log.extend(out.log);
                if out.extra.is_some() { self.grad_model = out.extra; }
            }
            (JobKind::Load { path }, Ok((out, _))) => {
                self.log.extend(out.log);
                self.load_image(out.image);
                self.open_path = path;
                self.welcome = false;
                if self.step == 0 { self.step = 1; }
            }
            (JobKind::Task, Ok((out, _))) => self.log.extend(out.log),
        }
    }

    /// History push, display-stretch flag, selection reset on size change, log line (the old `apply` success branch).
    fn commit(&mut self, label: &str, stretched: bool, masked: bool, invert: bool, next: Image) {
        let Some(prev) = self.image.take() else { return };
        if (next.width, next.height) != (prev.width, prev.height) { self.clear_selections(); }
        self.history.push(label, prev);
        self.stf_undo.push(self.auto_stf);
        self.stf_redo.clear();
        // History may evict old entries; keep the flag stack aligned.
        let n = self.history.labels().count();
        if self.stf_undo.len() > n { self.stf_undo.drain(..self.stf_undo.len() - n); }
        self.set_image(next);
        if stretched && self.auto_stf { self.auto_stf = false; self.log.push("display auto-stretch turned off (image is now stretched)".into()); }
        self.log.push(if masked { format!("{label} (masked{})", if invert { ", inverted" } else { "" }) } else { label.to_string() });
    }

    fn clear_selections(&mut self) { self.sel_crop = None; self.sel_bg = None; self.sel_white = None; self.sel_protect.clear(); self.grad_model = None; self.mask = None; }

    /// Selection in pixels → fractions of the current image (`Op` areas).
    pub(crate) fn frect(&self, r: Rect) -> FRect {
        let (w, h) = self.image.as_ref().map_or((1, 1), |i| (i.width, i.height));
        FRect::from_rect(r, w, h)
    }

    fn undo(&mut self) {
        if let Some(img) = &mut self.image {
            if let Some(l) = self.history.undo(img) {
                if let Some(f) = self.stf_undo.pop() { self.stf_redo.push(self.auto_stf); self.auto_stf = f; }
                self.log.push(format!("undo: {l}"));
                self.after_history();
            }
        }
    }
    fn redo(&mut self) {
        if let Some(img) = &mut self.image {
            if let Some(l) = self.history.redo(img) {
                if let Some(f) = self.stf_redo.pop() { self.stf_undo.push(self.auto_stf); self.auto_stf = f; }
                self.log.push(format!("redo: {l}"));
                self.after_history();
            }
        }
    }
    fn after_history(&mut self) {
        let img = self.image.take().unwrap();
        // selections may be out of bounds after an undone crop
        let (w, h) = (img.width, img.height);
        let fits = |r: &Option<Rect>| r.is_some_and(|r| r.x + r.w <= w && r.y + r.h <= h);
        if !fits(&self.sel_crop) { self.sel_crop = None; }
        if !fits(&self.sel_bg) { self.sel_bg = None; }
        if !fits(&self.sel_white) { self.sel_white = None; }
        self.sel_protect.retain(|r| r.x + r.w <= w && r.y + r.h <= h);
        if self.mask.as_ref().is_some_and(|m| (m.width, m.height) != (w, h)) { self.mask = None; }
        self.set_image(img);
    }

    fn open(&mut self) {
        if self.edit_job.is_none() { self.dialog(Dlg::Open, DlgKind::Files(true)); }
    }

    /// Open the chosen file; several files go to the Stack step's Lights instead.
    fn open_files(&mut self, mut ps: Vec<PathBuf>) {
        if ps.len() > 1 {
            self.log.push(format!("{} files added to Lights (open them one at a time to edit)", ps.len()));
            self.lights.extend(ps);
            (self.batch_plan, self.welcome, self.step) = (None, false, 0);
            self.batch_text.clear();
            return;
        }
        if self.edit_job.is_some() { return self.log.push("busy: open again when the running job finishes".into()); }
        let p = ps.remove(0);
        // design choice: files over 20 MB load on the worker (a 100 MB FITS blocks for seconds)
        if std::fs::metadata(&p).is_ok_and(|m| m.len() > 20_000_000) {
            self.log.push(format!("opening {}…", p.display()));
            let path = Some(p.clone());
            return self.spawn_job("open", JobKind::Load { path }, move |_| io::load(&p).map(|img| {
                let l = format!("opened {} ({}×{}×{})", p.display(), img.width, img.height, img.channels);
                OpOutput { image: img, log: vec![l], extra: None, curve: None }
            }));
        }
        match io::load(&p) {
            Ok(img) => {
                self.log.push(format!("opened {} ({}×{}×{})", p.display(), img.width, img.height, img.channels));
                self.load_image(img);
                self.open_path = Some(p);
                // leave the welcome screen for the first step that edits an image
                self.welcome = false;
                if self.step == 0 { self.step = 1; }
            }
            Err(e) => self.log.push(format!("open failed: {e}")),
        }
    }

    /// "Save as…": `fmt` indexes SAVE_FORMATS; None = the last one used (Cmd/Ctrl+S).
    pub(crate) fn save(&mut self, fmt: Option<usize>) {
        if self.image.is_none() { return };
        let fmt = fmt.unwrap_or(self.save_fmt).min(SAVE_FORMATS.len() - 1);
        self.save_fmt = fmt;
        let (name, ext) = SAVE_FORMATS[fmt];
        let stem = self.open_path.as_ref().and_then(|p| p.file_stem()).map_or("image".into(), |s| s.to_string_lossy().into_owned());
        self.dialog(Dlg::Save(fmt), DlgKind::Save(name, ext, format!("{stem}.{ext}")));
    }

    fn save_to(&mut self, p: PathBuf, fmt: usize) {
        let (name, ext) = SAVE_FORMATS[fmt];
        let (Some(img), Some(p)) = (&self.image, dedup_ext(p, ext)) else { return };
        let msg = match write_as(img, &p, fmt) {
            Ok(()) => format!("saved {} ({name})", p.display()),
            Err(e) => format!("save failed: {e}"),
        };
        self.log.push(msg);
    }

    fn refresh_texture(&mut self, ctx: &egui::Context) {
        let Some(img) = &self.image else { return };
        let stf = if self.auto_stf { process::auto_stretch(img) } else { vec![Stretch::default()] };
        let n = img.width * img.height;
        let mut rgba = vec![255u8; n * 4];
        let tint = self.mask.as_ref().filter(|_| self.show_mask);
        let inv = self.mask_invert;
        rgba.par_chunks_mut(4).enumerate().for_each(|(i, px)| {
            for k in 0..3 {
                let c = k.min(img.channels - 1);
                let v = img.data[c * n + i];
                let v = if v.is_finite() { stf[c.min(stf.len() - 1)].apply(v) } else { 0.0 };
                px[k] = (v * 255.0 + 0.5) as u8;
            }
            // red tint where the mask lets edits through
            if let Some(m) = tint {
                let a = m.data[i];
                let a = 0.5 * if inv { 1.0 - a } else { a };
                px[0] = (px[0] as f32 * (1.0 - a) + 255.0 * a) as u8;
                px[1] = (px[1] as f32 * (1.0 - a)) as u8;
                px[2] = (px[2] as f32 * (1.0 - a)) as u8;
            }
        });
        let ci = egui::ColorImage::from_rgba_unmultiplied([img.width, img.height], &rgba);
        self.tex = Some(ctx.load_texture("preview", ci, egui::TextureOptions::LINEAR));
        self.dirty = false;
    }

    fn start_stack(&mut self) {
        let (tx, rx) = mpsc::channel();
        let (l, b, d, f) = (self.lights.clone(), self.bias.clone(), self.darks.clone(), self.flats.clone());
        let cfa = self.bayer.map(|p| Cfa::bayer(p).unwrap());
        let opt = !self.no_dark_opt;
        thread::spawn(move || {
            let load = |v: &[PathBuf]| v.iter().map(|p| io::load(p).map_err(|e| format!("{}: {e}", p.display()))).collect::<Result<Vec<_>, _>>();
            let r = (|| {
                let (l, b, d, f) = (load(&l)?, load(&b)?, load(&d)?, load(&f)?);
                let txl = tx.clone();
                stack::stack_with(l, b, d, f, cfa.as_ref(), opt, &mut |s| { let _ = txl.send(Msg::Log(s)); })
            })();
            let _ = tx.send(Msg::Done(r));
        });
        self.rx = Some(rx);
        self.log.push("stacking…".into());
    }
}

impl App {
    fn build_plan(&mut self) {
        let mut frames = vec![];
        let mut errs = vec![];
        for (list, kind) in [(&self.bias, batch::Kind::Bias), (&self.darks, batch::Kind::Dark), (&self.flats, batch::Kind::Flat), (&self.lights, batch::Kind::Light)] {
            for p in list { match batch::read_frame(p, kind) { Ok(f) => frames.push(f), Err(e) => errs.push(e) } }
        }
        let plan = batch::plan(frames);
        let ov = self.bayer.is_some();
        self.batch_text = format!("{}{}Estimated peak memory: {:.1} GB; temporary disk in output folder: {:.1} GB\n",
            errs.iter().map(|e| format!("✗ {e}\n")).collect::<String>(), plan.describe(), plan.peak_bytes(ov) as f64 / 1e9, plan.temp_disk_bytes(ov) as f64 / 1e9);
        self.batch_plan = Some(plan);
    }

    fn start_batch(&mut self) {
        let (Some(plan), Some(out)) = (self.batch_plan.clone(), self.batch_out.clone()) else { return };
        let (tx, rx) = mpsc::channel();
        self.cancel.store(false, Ordering::Relaxed);
        let cancel = self.cancel.clone();
        let opt = batch::RunOptions {
            out_dir: out, cfa_override: self.bayer.map(|p| Cfa::bayer(p).unwrap()), optimize_dark: !self.no_dark_opt,
            reject_k: self.batch_reject, max_memory: (self.batch_mem_gb as f64 * 1e9) as usize,
            cosmetic: None,
            integration: self.ii.clone(), rejection_maps: self.ii_maps,
            local_norm: self.ln_on.then(|| self.ln.clone()),
            registration: self.reg,
            // always journal: an interrupted run (crash, quit, Cancel) picks up where it stopped; a changed input starts over
            debayer: self.debayer, drizzle: self.drizzle.clone(),
            resume: !std::mem::take(&mut self.batch_fresh), mixed_sizes: self.batch_mixed, fast_integration_above: self.batch_fast,
            ..Default::default()
        };
        let opt = match self.cc_batch.then(|| self.cc_params(false)) {
            Some(Ok(p)) => batch::RunOptions { cosmetic: Some(p), ..opt },
            Some(Err(e)) => { self.log.push(format!("cosmetic settings: {e}")); return; }
            None => opt,
        };
        thread::spawn(move || {
            let txl = tx.clone();
            let r = batch::run(&plan, &opt, &cancel, &mut |s| { let _ = txl.send(Msg::Log(s)); });
            let _ = tx.send(Msg::BatchDone(r));
        });
        self.rx = Some(rx);
        self.batch_running = true;
        self.log.push("batch started…".into());
    }
}

impl App {
    fn set_mask(&mut self, m: Image, what: &str) {
        let cover = m.data.iter().filter(|v| **v > 0.5).count() as f32 / m.data.len().max(1) as f32;
        self.log.push(format!("{what} created ({:.1}% of pixels > 0.5)", cover * 100.0));
        self.mask = Some(m);
        self.mask_on = true;
        self.show_mask = true;
        self.dirty = true;
    }

    fn cc_params(&self, cfa: bool) -> Result<cosmetic::Params, String> {
        let on = |v: f32| (v > 0.0).then_some(v);
        Ok(cosmetic::Params { amount: self.cc_amount, cfa, auto_hot: on(self.cc_hot), auto_cold: on(self.cc_cold), defects: cosmetic::parse_defects(&self.cc_defects)?, ..Default::default() })
    }
}

/// Expression-safe, unique operand name from a file stem.
fn operand_name<'a>(p: &std::path::Path, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut base: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) || base == "pi" { base.insert(0, 'i'); }
    let mut name = base.clone();
    let mut k = 2;
    while taken.clone().any(|t| t == name) { name = format!("{base}{k}"); k += 1; }
    name
}

fn rect_text(r: Option<Rect>) -> String {
    r.map_or("none (drag on image)".into(), |r| format!("{}×{} at ({}, {})", r.w, r.h, r.x, r.y))
}

/// The macOS save panel hides the extension and appends it again, so a typed "name.jpg" came back as "name.jpg.jpg".
fn strip_double_ext(p: &Path, ext: &str) -> PathBuf {
    let dup = format!(".{ext}.{ext}");
    match p.file_name().and_then(|n| n.to_str()) {
        Some(n) if n.len() > dup.len() && n.to_ascii_lowercase().ends_with(&dup.to_ascii_lowercase()) => p.with_file_name(&n[..n.len() - ext.len() - 1]),
        _ => p.to_path_buf(),
    }
}

/// `strip_double_ext`, and since the panel's overwrite prompt was for the doubled name, ask before overwriting the real one.
pub(crate) fn dedup_ext(p: PathBuf, ext: &str) -> Option<PathBuf> {
    let q = strip_double_ext(&p, ext);
    if q == p || !q.exists() { return Some(q); }
    // "Keep" is the first (default) button: on macOS rfd shows a CFUserNotification alert, where Esc returned Yes and
    // replaced the file in the click-through; now Enter and Esc both keep it
    let r = rfd::MessageDialog::new().set_title("Replace file?").set_description(format!("{} already exists. Replace it?", q.display()))
        .set_buttons(rfd::MessageButtons::OkCancelCustom("Keep existing file".into(), "Replace".into())).show();
    (r == rfd::MessageDialogResult::Custom("Replace".into())).then_some(q)
}

/// What a file panel's paths are for.
pub(crate) enum Dlg { Open, Save(usize), Export(&'static str, bool), Frames(usize), Masters, Slot(usize), PmImages, BatchOut, Defects, SerOut(std::ops::Range<usize>), ChanOut }
/// Files(images only?), one image, a folder, or save (filter name, extension, suggested file name).
pub(crate) enum DlgKind { Files(bool), File(bool), Folder, Save(&'static str, &'static str, String) }

impl App {
    /// Show a file panel without blocking the UI; its paths reach `on_dialog` on a later frame.
    /// design choice: macOS crashed (AppKit abort) when the blocking panel was resized, because its nested modal loop re-entered
    /// winit's redraw. The async panel is a sheet on the main window, so the app's own event loop keeps running.
    pub(crate) fn dialog(&mut self, what: Dlg, kind: DlgKind) {
        if self.dlg.is_some() { return; }
        let imgs = |d: rfd::AsyncFileDialog, on: bool| if on { d.add_filter("Images", FILTER_EXT) } else { d };
        let d = rfd::AsyncFileDialog::new();
        type Fut = std::pin::Pin<Box<dyn std::future::Future<Output = Vec<PathBuf>> + Send>>;
        // the panel opens here, on the UI thread; only the wait for it moves to a thread
        let fut: Fut = match kind {
            DlgKind::Files(i) => { let f = imgs(d, i).pick_files(); Box::pin(async move { f.await.unwrap_or_default().into_iter().map(PathBuf::from).collect() }) }
            DlgKind::File(i) => { let f = imgs(d, i).pick_file(); Box::pin(async move { f.await.map(PathBuf::from).into_iter().collect() }) }
            DlgKind::Folder => { let f = d.pick_folder(); Box::pin(async move { f.await.map(PathBuf::from).into_iter().collect() }) }
            DlgKind::Save(name, ext, file) => { let f = d.add_filter(name, &[ext]).set_file_name(file).save_file(); Box::pin(async move { f.await.map(PathBuf::from).into_iter().collect() }) }
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || { let _ = tx.send(pollster::block_on(fut)); });
        self.dlg = Some((what, rx));
    }

    /// Called every frame: hand a closed panel's paths to their target (nothing on cancel).
    fn poll_dialog(&mut self, ctx: &egui::Context) {
        let Some((_, rx)) = &self.dlg else { return };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            r => { let (what, _) = self.dlg.take().unwrap(); if let Ok(ps) = r && !ps.is_empty() { self.on_dialog(what, ps); } }
        }
    }

    fn on_dialog(&mut self, what: Dlg, ps: Vec<PathBuf>) {
        let first = ps[0].clone();
        match what {
            Dlg::Open => self.open_files(ps),
            Dlg::Save(fmt) => self.save_to(first, fmt),
            Dlg::Export(ext, can_stretch) => self.export_to(first, ext, can_stretch),
            Dlg::Frames(k) => {
                [&mut self.lights, &mut self.darks, &mut self.flats, &mut self.bias][k.min(3)].extend(ps);
                self.batch_plan = None; self.batch_text.clear();
            }
            Dlg::Masters => self.assign_masters(ps),
            // a slot takes one master; several are sorted by filter like "Choose all masters"
            Dlg::Slot(i) if ps.len() == 1 => *self.slot_mut(i) = Some(first),
            Dlg::Slot(_) => self.assign_masters(ps),
            Dlg::PmImages => self.add_pm_images(ps),
            Dlg::BatchOut => self.batch_out = Some(first),
            Dlg::Defects => match std::fs::read_to_string(&first) { Ok(t) => self.cc_defects = t, Err(e) => self.log.push(format!("{}: {e}", first.display())) },
            Dlg::SerOut(r) => self.extract_ser(first, r),
            Dlg::ChanOut => self.extract_channels(first),
        }
    }

    /// Slot index used by `Dlg::Slot`: 0–3 R, G, B, Ha (cc_paths); 4–6 Ha, OIII, SII (nb_paths); 7 L.
    pub(crate) fn slot_mut(&mut self, i: usize) -> &mut Option<PathBuf> {
        match i { 0..=3 => &mut self.cc_paths[i], 4..=6 => &mut self.nb_paths[i - 4], _ => &mut self.lrgb_l }
    }
}

/// Blend an edit through the mask when one is active and the shape is kept; (image, masked).
fn masked_result(cur: &Image, next: Image, mask: Option<&Image>, invert: bool) -> Result<(Image, bool), String> {
    match mask {
        Some(m) if (next.width, next.height, next.channels) == (cur.width, cur.height, cur.channels) => mask::blend(cur, &next, m, invert).map(|i| (i, true)),
        _ => Ok((next, false)),
    }
}

/// 256-bin histogram of the data (runs on the UI thread at every commit, so in parallel chunks).
fn histogram(img: &Image) -> Vec<u32> {
    img.data.par_chunks(1 << 16).fold(|| vec![0u32; 256], |mut h, c| {
        for v in c.iter().filter(|v| v.is_finite()) { h[(v.clamp(0.0, 1.0) * 255.0) as usize] += 1; }
        h
    }).reduce(|| vec![0u32; 256], |mut a, b| { a.iter_mut().zip(b).for_each(|(x, y)| *x += y); a })
}


#[cfg(test)]
mod tests {
    use super::*;
    use darkfield::{deconv, edit::ScnrMethod};
    use std::time::Duration;

    /// 96×64 RGB: sky gradient, noise and a few stars (deterministic).
    fn field() -> Image {
        let (w, h) = (96, 64);
        let mut img = Image::new(w, h, 3);
        let mut s = 7u32;
        let mut u = move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 };
        let stars: Vec<(f32, f32, f32)> = (0..12).map(|_| (6.0 + u() * 84.0, 6.0 + u() * 52.0, 0.1 + 0.6 * u())).collect();
        for c in 0..3 { for y in 0..h { for x in 0..w {
            let mut v = 0.05 + 0.02 * c as f32 + 0.0005 * x as f32 + 0.004 * (u() - 0.5);
            for &(sx, sy, a) in &stars { v += a * (-((x as f32 - sx).powi(2) + (y as f32 - sy).powi(2)) / 4.0).exp(); }
            img.data[c * w * h + y * w + x] = v.min(1.0);
        } } }
        img
    }

    fn app_with(img: Image) -> App { let mut a = App::default(); a.load_image(img); a }

    fn wait(a: &mut App) {
        let t = Instant::now();
        while a.edit_job.is_some() { a.poll_edit(); thread::sleep(Duration::from_millis(1)); assert!(t.elapsed().as_secs() < 30, "job hung"); }
    }

    #[test]
    fn apply_async_matches_apply() {
        let img = field();
        let r = |x, y, w, h| FRect::from_rect(Rect { x, y, w, h }, img.width, img.height);
        let ops = vec![
            Op::Crop(r(4, 4, 80, 50)),
            Op::Gradient { p: GradientParams::default(), protect: vec![r(40, 20, 10, 10)] },
            Op::BackgroundNeutralization { r: r(2, 2, 20, 20), hi: 0.2 },
            Op::StarWhiteBalance,
            Op::ColorCalibration { white: r(10, 10, 60, 40), w_hi: 0.9, bg: r(2, 2, 20, 20), b_hi: 0.2 },
            Op::Scnr { method: ScnrMethod::AverageNeutral, amount: 1.0 },
            Op::Saturation { amount: 1.0, reds_only: true, protect: 25.0 },
            Op::Deconvolution(deconv::Params { psf: deconv::Psf::Gaussian { sigma: 1.4, aspect: 1.0, angle_deg: 0.0 }, iterations: 5, deringing: Some(0.5), luminance_only: false, ..Default::default() }),
            Op::AutoHistogram { target: 0.15, lo: 0.0, hi: 0.0 },
            Op::AutoStretch { target: 0.12, linked: true },
            Op::Arcsinh { stretch: 20.0, black: 0.0 },
            Op::Ghs(Ghs { stretch: 2.0, b: 0.0, sp: 0.05, lp: 0.0, hp: 1.0 }),
            Op::HistogramTransform(Stretch { shadows: 0.01, midtones: 0.3, highlights: 1.0 }),
            Op::Curves { points: vec![(0.3, 0.4), (0.7, 0.8)] },
            Op::NoiseReduction(denoise::Params::preset(0.5)),
            Op::StarReduction { star: StarParams::default(), iterations: 2, amount: 0.7 },
            Op::PixelMath { exprs: vec!["$T*0.5".into()], operands: vec![] },
            Op::FastRotate(darkfield::geometry::FastRot::R180),
            Op::Rotate { angle: 3.0, clockwise: false, interp: Default::default() },
            Op::Resample { size: darkfield::geometry::ResampleSize::Relative { x: 0.5, y: 0.5 }, interp: Default::default() },
            Op::IntegerResample { factor: -2, mode: Default::default(), gamma: false },
            Op::LocalContrast(contrast::LheParams { radius: 16, slope_limit: 1.7, amount: 0.7, ..Default::default() }),
            Op::Hdrmt(contrast::HdrmtParams { layers: 4, lightness_mask: true, ..Default::default() }),
            Op::UnsharpMask(contrast::UsmParams { amount: 0.3, ..Default::default() }),
            Op::HueSaturation { curve: vec![(0.0, 1.0), (0.5, 0.0)], hue_shift: 0.0, protect: 25.0 },
            Op::LinearFit { reference: 1, reject_lo: 0.0, reject_hi: 0.92 },
            Op::NbBalance { palette: narrowband::Palette::Hoo, p: narrowband::NbNormParams { oiii_boost: 1.5, ..Default::default() } },
            Op::MagentaStars(narrowband::CmsParams { amount: 1.0, neutral: narrowband::Neutral::Maximum, ..Default::default() }),
            Op::Mas { p: darkfield::stretch::MasParams { scale_px: 64, ..Default::default() }, roi: None },
            Op::MaskedStretch { p: darkfield::stretch::MsParams { iterations: 4, bg_high: 0.5, ..Default::default() }, roi: None },
            Op::AdaptiveStretch { threshold: None, p: Default::default(), roi: None },
            Op::GhsLuminance(Ghs { stretch: 2.0, b: 0.0, sp: 0.05, lp: 0.0, hp: 1.0 }),
            Op::Lfhh { p: darkfield::stretch::LfhhParams { grid: 4, ..Default::default() }, protect_stars: true },
            Op::Text { text: "M 1".into(), at: (0.1, 0.1), leader: Some((0.5, 0.5)), size: 12.0, rgba: [255, 0, 0, 255], shadow: true },
        ];
        // mono Bayer mosaic for the CFA tools (Debayer None = header pattern)
        let mut mosaic = Image::new(img.width, img.height, 1);
        mosaic.data.copy_from_slice(img.plane(1));
        mosaic.cfa = Some(Cfa::bayer("RGGB").unwrap());
        let cfa_ops = vec![
            Op::Cosmetic(cosmetic::Params { cfa: true, auto_hot: Some(3.0), auto_cold: Some(3.0), ..Default::default() }),
            Op::Debayer { pattern: None, method: Default::default() },
            Op::Debayer { pattern: Some("GBRG".into()), method: Default::default() },
        ];
        for (op, img) in ops.into_iter().map(|o| (o, img.clone())).chain(cfa_ops.into_iter().map(|o| (o, mosaic.clone()))) {
            let mut a = app_with(img.clone());
            a.apply_async(op.clone());
            assert_eq!(a.busy(), Some(op.label().as_str()));
            wait(&mut a);
            let want = op.run(&img, Progress::none()).unwrap();
            assert!(a.image.as_ref() == Some(&want.image), "{}", op.label());
            assert_eq!(a.history.labels().collect::<Vec<_>>(), vec![op.label().as_str()]);
            assert_eq!(a.auto_stf, !op.stretches(), "{}", op.label());
            // engine info lines follow the label line, as the old call sites logged them
            let tail: Vec<&String> = a.log.iter().rev().take(want.log.len() + 1).collect::<Vec<_>>().into_iter().rev().collect();
            assert_eq!(*tail[0], op.label(), "{}", op.label());
            assert!(tail[1..].iter().zip(&want.log).all(|(x, y)| *x == y));
            if matches!(op, Op::Gradient { .. }) { assert!(a.grad_model.is_some()); }
        }
    }

    #[test]
    fn apply_async_mask_and_selection_bookkeeping() {
        let img = field();
        let mut m = Image::new(img.width, img.height, 1);
        m.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i % 96) as f32 / 95.0);
        // maskable op through an inverted mask
        let mut a = app_with(img.clone());
        a.mask = Some(m.clone()); a.mask_invert = true;
        let op = Op::Arcsinh { stretch: 20.0, black: 0.0 };
        a.apply_async(op.clone());
        a.mask_invert = false; // the snapshot taken at start wins
        wait(&mut a);
        let want = mask::blend(&img, &op.run(&img, Progress::none()).unwrap().image, &m, true).unwrap();
        assert!(a.image.as_ref() == Some(&want));
        assert!(a.log.iter().any(|l| l == "arcsinh stretch (masked, inverted)"));
        // non-maskable op ignores the mask
        let mut a = app_with(img.clone());
        a.mask = Some(m.clone());
        let op = Op::StarReduction { star: StarParams::default(), iterations: 2, amount: 0.7 };
        a.apply_async(op.clone());
        wait(&mut a);
        assert!(a.image.as_ref() == Some(&op.run(&img, Progress::none()).unwrap().image));
        assert_eq!(a.log.last().map(String::as_str), Some("star reduction"));
        // crop clears the selections and the mask
        let mut a = app_with(img.clone());
        a.mask = Some(m);
        a.sel_bg = Some(Rect { x: 1, y: 1, w: 5, h: 5 });
        a.apply_async(Op::Crop(FRect { x: 0.1, y: 0.1, w: 0.5, h: 0.5 }));
        wait(&mut a);
        assert!(a.sel_bg.is_none() && a.mask.is_none());
        a.undo();
        assert!(a.image.as_ref() == Some(&img));
        // 180° keeps the size: still never blended through the mask, and the mask and selections are cleared
        let mut a = app_with(img.clone());
        a.mask = Some(mask::star_mask(&img, &StarParams::default()));
        a.sel_bg = Some(Rect { x: 1, y: 1, w: 5, h: 5 });
        let op = Op::FastRotate(darkfield::geometry::FastRot::R180);
        a.apply_async(op.clone());
        wait(&mut a);
        assert!(a.image.as_ref() == Some(&op.run(&img, Progress::none()).unwrap().image));
        assert!(a.sel_bg.is_none() && a.mask.is_none());
    }

    #[test]
    fn histogram_matches_serial() {
        let mut img = field();
        img.data[5] = f32::NAN; img.data[6] = -1.0; img.data[7] = 2.0;
        let mut h = vec![0u32; 256];
        for v in img.data.iter().filter(|v| v.is_finite()) { h[(v.clamp(0.0, 1.0) * 255.0) as usize] += 1; }
        assert_eq!(histogram(&img), h);
    }

    #[test]
    fn apply_async_cancel_discards_result() {
        let img = field();
        let mut a = app_with(img.clone());
        a.apply_async(Op::Deconvolution(deconv::Params { iterations: 1000, ..Default::default() }));
        a.apply_async(Op::StarWhiteBalance); // ignored: one job at a time
        assert_eq!(a.busy(), Some("deconvolution"));
        a.cancel_job();
        assert!(a.edit_job.is_none());
        thread::sleep(Duration::from_millis(50));
        a.poll_edit();
        assert!(a.image.as_ref() == Some(&img));
        assert_eq!(a.history.labels().count(), 0);
        assert_eq!(a.log.last().map(String::as_str), Some("deconvolution cancelled"));
    }

    #[test]
    fn apply_async_ignores_result_after_load_image() {
        let img = field();
        let mut a = app_with(img.clone());
        a.apply_async(Op::Arcsinh { stretch: 20.0, black: 0.0 });
        let other = Image::new(8, 8, 1);
        a.load_image(other.clone()); // e.g. a stack finished meanwhile
        wait(&mut a);
        assert!(a.image.as_ref() == Some(&other));
        assert_eq!(a.history.labels().count(), 0);
        assert!(a.log.last().unwrap().contains("discarded"));
    }

    #[test]
    fn load_async_replaces_image_and_errors_log() {
        let mut a = App::default();
        a.load_async("combine", |_| Ok((Image::new(4, 3, 3), vec!["channels combined".into()])));
        wait(&mut a);
        assert_eq!(a.image.as_ref().map(|i| i.width), Some(4));
        assert_eq!(a.log.last().map(String::as_str), Some("channels combined"));
        a.load_async("combine", |_| Err("R: no such file".into()));
        wait(&mut a);
        assert_eq!(a.log.last().map(String::as_str), Some("combine failed: R: no such file"));
    }

    #[test]
    fn save_as_dispatch_roundtrips() {
        let mut img = field();
        img.keywords = vec![("OBJECT".into(), "M 101".into())];
        let d = std::env::temp_dir().join(format!("darkfield_saveas_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // XISF and FITS F32 and TIFF 32f are exact; TIFF 16 is exact on the 16-bit grid
        for (fmt, name, tol) in [(0, "a.xisf", 0.0), (1, "a.fits", 0.0), (2, "a16.tif", 0.5 / 65535.0), (3, "a32.tif", 0.0)] {
            let p = d.join(name);
            write_as(&img, &p, fmt).unwrap();
            let back = io::load(&p).unwrap();
            assert_eq!((back.width, back.height, back.channels), (img.width, img.height, 3), "{name}");
            assert!(back.data.iter().zip(&img.data).all(|(a, b)| (a - b).abs() <= tol), "{name}");
            if fmt < 2 { assert_eq!(back.keyword("OBJECT"), Some("M 101"), "{name}"); } // TIFF keeps them only in XMP
            // a saved 16-bit TIFF reopens as "ask" ('?'), 32-bit float as linear (no marker)
            let a = app_with(back);
            assert_eq!(a.ask_display, fmt == 2, "{name}");
            assert!(a.image.as_ref().unwrap().keyword("ASDISPLY").is_none());
        }
        assert!(write_as(&img, &d.join("a.png"), 0).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Pick SP on image (5×5 luminance median), and Place text with a leader: two clicks → one Text op with fractions.
    #[test]
    fn picks_set_sp_and_place_text_with_leader() {
        let img = field();
        let mut a = app_with(img.clone());
        a.handle_pick(Pick::GhsSp, (40.3, 20.7));
        let lum = img.luminance();
        let v: Vec<f32> = (18..23).flat_map(|y| (38..43).map(move |x| (x, y))).map(|(x, y)| lum[y * 96 + x]).collect();
        assert_eq!(a.ghs.sp, darkfield::median(&v) as f64);
        assert_eq!(a.pick, None);
        a.txt = "Hi\nthere".into();
        a.txt_leader = true;
        a.handle_pick(Pick::TextAt, (9.6, 6.4));
        assert_eq!((a.pick, a.busy()), (Some(Pick::TextLeader), None));
        a.handle_pick(Pick::TextLeader, (48.0, 32.0));
        wait(&mut a);
        let op = Op::Text { text: "Hithere".into(), at: (0.1, 0.1), leader: Some((0.5, 0.5)), size: 4.0, rgba: [255; 4], shadow: true };
        assert!(a.image.as_ref() == Some(&op.run(&img, Progress::none()).unwrap().image));
        assert_eq!(a.history.labels().last(), Some("text"));
        assert_eq!((a.pick, a.txt_at), (None, None));
    }

    #[test]
    fn strip_double_ext_only_strips_a_repeat() {
        for (i, o) in [("/a/n.jpg.jpg", "/a/n.jpg"), ("/a/n.JPG.jpg", "/a/n.JPG"), ("/a/n.xisf.xisf", "/a/n.xisf"), ("/a/n.jpg", "/a/n.jpg"),
                       ("/a/.jpg.jpg", "/a/.jpg.jpg"), ("/a/n.tif.jpg", "/a/n.tif.jpg"), ("/a/jpg.jpg", "/a/jpg.jpg")] {
            assert_eq!(strip_double_ext(Path::new(i), if i.ends_with("xisf") { "xisf" } else { "jpg" }), PathBuf::from(o), "{i}");
        }
    }

    #[test]
    fn load_image_consumes_private_keywords() {
        let mut img = field();
        img.keywords = vec![("ASDISPLY".into(), "T".into()), ("LOADNOTE".into(), "SER: byte order little".into()), ("OBJECT".into(), "X".into())];
        let a = app_with(img.clone());
        let im = a.image.as_ref().unwrap();
        assert_eq!(im.keywords, vec![("OBJECT".to_string(), "X".to_string())]);
        assert!(a.log.iter().any(|l| l == "SER: byte order little"));
        assert!(a.stretched() && !a.auto_stf && !a.ask_display);
        assert_eq!(a.history.labels().collect::<Vec<_>>(), vec![DISPLAY_REFERRED]);
        // '?' asks; "Already stretched" marks it, undo returns to linear with the screen stretch back on
        img.keywords = vec![("ASDISPLY".into(), "?".into())];
        let mut a = app_with(img);
        assert!(a.ask_display && !a.stretched() && a.auto_stf);
        a.mark_display_referred();
        assert!(a.stretched() && !a.auto_stf && !a.ask_display);
        a.undo();
        assert!(!a.stretched() && a.auto_stf);
        // narrowband combine's palette marker shows the Balance card and never stays on the image
        let mut img = field();
        img.keywords = vec![("ASPALETT".into(), "foraxx_sho".into()), ("ASDISPLY".into(), "T".into())];
        let a = app_with(img);
        assert_eq!(a.nb_palette, Some(narrowband::Palette::ForaxxSho));
        assert!(a.image.as_ref().unwrap().keywords.is_empty() && a.stretched());
        assert_eq!(app_with(field()).nb_palette, None);
    }

    #[test]
    fn task_async_logs_and_keeps_image() {
        let img = field();
        let mut a = app_with(img.clone());
        a.task_async("export", |_| Ok(vec!["exported x".into()]));
        wait(&mut a);
        assert!(a.image.as_ref() == Some(&img) && a.history.labels().count() == 0);
        assert_eq!(a.log.last().map(String::as_str), Some("exported x"));
        a.task_async("export", |_| Err("disk full".into()));
        wait(&mut a);
        assert_eq!(a.log.last().map(String::as_str), Some("export failed: disk full"));
    }

    /// Real data, read-only. `cargo test --release --bin darkfield -- --ignored realdata_p25 --nocapture`
    #[test]
    #[ignore]
    fn realdata_p25_rosette_no_freeze() {
        let img = io::load(&darkfield::testdata::path("RosetteNebula/result.fit")).unwrap();
        let mut a = app_with(img.clone());
        let t = Instant::now();
        let psf = deconv::estimate_psf(&img).unwrap(); // still on the UI thread at click
        eprintln!("estimate_psf {:?}", t.elapsed());
        a.apply_async(Op::Deconvolution(deconv::Params { psf, iterations: 5, deringing: Some(0.5), luminance_only: false, ..Default::default() }));
        let t = Instant::now();
        let mut worst = Duration::ZERO;
        while t.elapsed() < Duration::from_millis(300) {
            let f = Instant::now();
            a.poll_edit();
            worst = worst.max(f.elapsed());
            thread::sleep(Duration::from_millis(16));
        }
        assert!(worst < Duration::from_millis(5), "poll {worst:?}");
        a.cancel_job();
        assert!(a.edit_job.is_none() && a.history.labels().count() == 0 && a.image.as_ref() == Some(&img));
        // commit cost on the UI thread (History push + histogram), and the job start clone
        let t = Instant::now();
        a.commit("x", false, false, false, img.clone());
        eprintln!("clone+commit {:?}, poll worst {worst:?}", t.elapsed());
    }

    #[test]
    #[ignore]
    fn realdata_p25_m101_combine_async() {
        // DarkField batch masters of the M101 data (regenerate with the batch run into a scratch folder)
        let Ok(d) = std::env::var("DARKFIELD_M101_MASTERS") else { eprintln!("set DARKFIELD_M101_MASTERS; skipped"); return };
        let d = std::path::Path::new(&d);
        let paths: Vec<PathBuf> = ["Red", "Green", "Blue"].iter().map(|f| d.join(format!("MasterLight_M_101_{f}_300s_g90.xisf"))).collect();
        if !paths.iter().all(|p| p.exists()) { eprintln!("M101 masters not found; skipped"); return; }
        let mut a = App::default();
        let p2 = paths.clone();
        let t = Instant::now();
        a.load_async("combine", move |_| {
            let l: Vec<Image> = p2.iter().map(|p| io::load(p)).collect::<Result<_, _>>()?;
            darkfield::color::combine(&l[0], &l[1], &l[2], None)
        });
        let mut ui = t.elapsed();
        while a.edit_job.is_some() { let f = Instant::now(); a.poll_edit(); ui += f.elapsed(); thread::sleep(Duration::from_millis(5)); }
        eprintln!("UI-thread time {ui:?}, total {:?}", t.elapsed());
        // 16 MP RGB: job-start clone + commit (History push, histogram), and deconvolution cancel latency
        let img = a.image.clone().unwrap();
        let t = Instant::now();
        a.commit("x", false, false, false, img.clone());
        eprintln!("16 MP clone+commit {:?}", t.elapsed());
        let ctx = egui::Context::default();
        let t = Instant::now();
        let _ = process::auto_stretch(a.image.as_ref().unwrap());
        eprintln!("16 MP auto_stretch {:?}", t.elapsed());
        let t = Instant::now();
        a.refresh_texture(&ctx);
        eprintln!("16 MP refresh_texture {:?}", t.elapsed());
        let pr = Progress::new();
        let (c, im) = (pr.clone(), img.clone());
        let h = thread::spawn(move || { let r = deconv::apply_with(&im, &deconv::Params { iterations: 50, deringing: Some(0.5), ..Default::default() }, &c); (r.is_err(), Instant::now()) });
        thread::sleep(Duration::from_millis(1500));
        let at = Instant::now();
        pr.cancel();
        let (err, end) = h.join().unwrap();
        eprintln!("16 MP deconv cancel latency {:?} (at {:?})", end.duration_since(at), pr.get());
        assert!(err);
        let pr = Progress::new();
        let (c, im) = (pr.clone(), img.clone());
        let mut np = denoise::Params::preset(0.5);
        np.linear_mask = Some(denoise::LinearMask::default());
        let h = thread::spawn(move || { let r = denoise::apply_with(&im, &np, &c); (r.is_err(), Instant::now()) });
        thread::sleep(Duration::from_millis(300));
        let at = Instant::now();
        pr.cancel();
        let (err, end) = h.join().unwrap();
        eprintln!("16 MP denoise cancel latency {:?} (cancelled: {err})", end.duration_since(at));
        let l: Vec<Image> = paths.iter().map(|p| io::load(p).unwrap()).collect();
        assert!(a.image.as_ref() == Some(&darkfield::color::combine(&l[0], &l[1], &l[2], None).unwrap().0));
        assert!(ui < Duration::from_millis(100), "{ui:?}");
    }
}
