//! The six step panels. Each tool button builds an `ops::Op` and hands it to App::apply_async (worker thread);
//! each tool shows its key controls and keeps every other parameter under its Advanced fold-out.
use super::{STEPS, theme as t};
use crate::{App, Pick, SelTarget, operand_name, rect_text};
use darkfield::{contrast, deconv, denoise, stretch::{self, GhsPreset, MaskType, Membership}, Cfa, Image, edit::{self, ScnrMethod}, geometry::{BinMode, FastRot, KeepAspect, ResampleSize}, gradient::Correction, ops::Op, integrate, io, localnorm, mask, pixelmath, process::{self, Curve, Stretch}, stack::{Interp, Model}};
use eframe::egui::{self, Margin, Slider, Ui, vec2};
use std::{path::PathBuf, sync::atomic::Ordering};

impl App {
    pub(crate) fn step_panel(&mut self, ui: &mut Ui) {
        let frame = egui::Frame::new().fill(t::PANEL).inner_margin(0);
        egui::Panel::left("step").default_size(420.0).size_range(340.0..=680.0).resizable(true).frame(frame).show(ui, |ui| {
            let s = self.step;
            if s == 0 || s + 1 < STEPS.len() { egui::Panel::bottom("step_footer").frame(egui::Frame::new().fill(t::PANEL).inner_margin(Margin::symmetric(20, 14))).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if s == 0 { self.stack_primary(ui); }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if s + 1 < STEPS.len() && ui.add(egui::Button::new(format!("Next: {}", STEPS[s + 1].0)).min_size(vec2(0.0, 36.0))).clicked() { self.go_to(s + 1); }
                    });
                });
            }); }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                egui::Frame::new().inner_margin(Margin { left: 20, right: 20, top: 20, bottom: 20 }).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.horizontal(|ui| {
                        ui.label(t::label(STEPS[s].0, 21.0, t::STRONG));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.image.is_some() {
                                if self.stretched() { t::chip(ui, "Stretched", (egui::Color32::from_rgb(0x2E, 0x29, 0x1D), egui::Color32::from_rgb(0xE3, 0xC8, 0x8A))); } else { t::chip(ui, "Linear data", t::CHIP_LINEAR); }
                            }
                        });
                    });
                    t::hint(ui, if s == 4 && self.stretched() { "Already stretched. Fine-tune with Curves, or undo to try another method." } else { PURPOSE[s] });
                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.y = 14.0;
                    let has = self.image.is_some();
                    match s {
                        0 => self.stack_step(ui),
                        1 => self.prepare_step(ui, has),
                        2 => self.background_step(ui),
                        3 => self.colour_step(ui),
                        4 => self.stretch_step(ui, has),
                        _ => self.finish_step(ui, has),
                    }
                });
            });
        });
    }

    /// "Select on image" toggle: makes the next drag on the image set `target`, and says what is set now.
    fn select_toggle(&mut self, ui: &mut Ui, target: SelTarget, what: &str) {
        ui.horizontal(|ui| {
            let on = self.sel_target == target;
            if t::pill(ui, on, if on { "Selecting on image" } else { "Select on image" }).on_hover_text("When on, dragging a box on the image sets this area").clicked() { self.sel_target = target; }
            ui.label(t::label(what, 12.5, t::TEXT2));
        });
    }

    // ---------------------------------------------------------------- 1 Stack
    fn stack_step(&mut self, ui: &mut Ui) {
        t::card(ui, "Your frames", "WeightedBatchPreprocessing / ImageIntegration", "The list a file is in sets its type. Darks: same exposure, lens capped. Flats: evenly lit. Bias: shortest exposure.", |ui| {
            let before = (self.lights.len(), self.bias.len(), self.darks.len(), self.flats.len());
            let add = [file_row(ui, "Lights", "None yet · your exposures of the target", &mut self.lights),
                file_row(ui, "Darks", "None (optional)", &mut self.darks),
                file_row(ui, "Flats", "None (optional)", &mut self.flats),
                file_row(ui, "Bias", "None (optional)", &mut self.bias)];
            if let Some(k) = add.iter().position(|&a| a) { self.dialog(crate::Dlg::Frames(k), crate::DlgKind::Files(true)); }
            if before != (self.lights.len(), self.bias.len(), self.darks.len(), self.flats.len()) { self.batch_plan = None; self.batch_text.clear(); }
            bayer_picker(ui, &mut self.bayer);
            t::row(ui, "Saves to", |ui| {
                let out = self.batch_out.clone().or_else(|| self.default_out());
                ui.add(egui::Label::new(t::label(out.map_or("(add lights first)".into(), |p| p.display().to_string()), 12.5, t::TEXT)).truncate());
            });
            ui.horizontal(|ui| {
                if t::file_button(ui, "Change folder", "Choose where the stacked masters are saved").clicked() { self.dialog(crate::Dlg::BatchOut, crate::DlgKind::Folder); }
                if self.batch_out.is_some() && t::link(ui, "Use default").on_hover_text("An DarkField folder next to the first light (created when the stack runs)").clicked() { self.batch_out = None; }
            });
        });

        let busy = self.rx.is_some();
        t::card(ui, "Plan", "", "Groups by size, filter, exposure, gain and object; one master per group.", |ui| {
            if t::secondary(ui, !busy && !self.lights.is_empty(), "Check plan").on_hover_text("Read the headers and show how frames will be grouped and matched, before running").clicked() { self.build_plan(); }
            if !self.batch_text.is_empty() {
                egui::Frame::new().fill(t::WINDOW).corner_radius(4).inner_margin(8).show(ui, |ui| {
                    egui::ScrollArea::both().id_salt("plan").max_height(200.0).show(ui, |ui| { ui.label(egui::RichText::new(&self.batch_text).monospace().size(11.5).color(t::TEXT)); });
                });
            }
            if self.batch_running { ui.label(t::label("Running. Progress is in the Log.", 12.5, t::TEXT2)); }
        });

        t::card(ui, "Fine-tune stacking", "", "Good defaults are set. Open Advanced to change alignment, rejection, normalisation and more.", |ui| { t::advanced(ui, "adv_stack", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (i, n) in ["Alignment", "Rejection", "Normalisation", "Output", "Grading", "Cosmetic", "Calibration"].iter().enumerate() {
                    if t::pill(ui, self.stack_tab == i, n).clicked() { self.stack_tab = i; }
                }
            });
            ui.separator();
            match self.stack_tab {
                0 => self.registration_ui(ui),
                1 => integration_reject_ui(ui, &mut self.ii, &mut self.ii_maps),
                2 => {
                    integration_norm_ui(ui, &mut self.ii);
                    ui.separator();
                    ui.label(t::label("Local normalisation", 13.0, t::STRONG));
                    ui.checkbox(&mut self.ln_on, "match each light's gradients and brightness to the reference").on_hover_text("Replaces the global brightness match. Helps when the sky changed during the night");
                    ui.add_enabled_ui(self.ln_on, |ui| {
                        t::combo(ui, "ln_scale", "Scale (px)", "Size of the background cells being matched. Smaller follows more local gradients but can bend around large nebulae", self.ln.scale.to_string(), |ui| {
                            for s in localnorm::SCALES { ui.selectable_value(&mut self.ln.scale, s, s.to_string()); }
                        });
                        t::field(ui, "Ignore pixels above", "Bright pixels (stars, cores) above this level are left out of the background match", Slider::new(&mut self.ln.clip_high, 0.5..=1.0));
                        ui.checkbox(&mut self.ln.no_scale, "background only (no brightness scale)").on_hover_text("Match only the background offset, not the brightness gain");
                    });
                }
                3 => {
                    use integrate::OutOfRange as O;
                    let names = [(O::RescaleRobust, "Keep background level (recommended)"), (O::RescaleMinMax, "Rescale whole image"), (O::Truncate, "Clip to 0–1")];
                    let cur = names.iter().find(|(o, _)| *o == self.ii.out_of_range).map_or("", |n| n.1);
                    t::combo(ui, "ii_oor", "If values leave 0–1", "Rescaling the whole master moves its background when even one pixel is out of range; 'Keep background level' adds a recorded pedestal instead", cur, |ui| {
                        for (o, n) in names { ui.selectable_value(&mut self.ii.out_of_range, o, n); }
                    });
                    ui.checkbox(&mut self.batch_mixed, "allow frames of different sizes").on_hover_text("Lights that differ only in size (e.g. two cameras or a changed crop) are stacked together on the largest frame");
                    let mut fast = self.batch_fast.is_some();
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut fast, "fast integration above").on_hover_text("Large groups are rejected in batches of 50 frames: much less memory and time, nearly identical result");
                        let mut n = self.batch_fast.unwrap_or(150);
                        ui.add_enabled(fast, egui::DragValue::new(&mut n).range(60..=2000).suffix(" frames"));
                        self.batch_fast = fast.then_some(n);
                    });
                    ui.separator();
                    let mut dz = self.drizzle.is_some();
                    ui.checkbox(&mut dz, "also make a drizzled master").on_hover_text("Rebuilds the image from the original pixels of every aligned frame. Sharper stars when the stars are small (under about 2.5 px) and the frames were dithered; writes an extra _drizzle master");
                    if dz != self.drizzle.is_some() { self.drizzle = dz.then(Default::default); }
                    if let Some(d) = &mut self.drizzle {
                        ui.horizontal(|ui| {
                            ui.label(t::label("Scale", 12.5, t::TEXT2));
                            for s in [1.0, 2.0, 3.0] { if t::pill(ui, d.scale == s, &format!("{s}×")).clicked() { d.scale = s; } }
                        });
                        t::field(ui, "Drop shrink", "Size of each input pixel's 'drop'. Smaller is sharper but leaves gaps with few frames", Slider::new(&mut d.drop_shrink, 0.3..=1.0));
                        use darkfield::drizzle::Kernel as K;
                        let ks = [(K::Square, "Square"), (K::Circular, "Circular"), (K::Gaussian, "Gaussian")];
                        let cur = ks.iter().find(|(k, _)| *k == d.kernel).map_or("", |k| k.1);
                        t::combo(ui, "dz_kernel", "Drop shape", "Square is the standard; Gaussian is smoother", cur, |ui| { for (k, n) in ks { ui.selectable_value(&mut d.kernel, k, n); } });
                        ui.checkbox(&mut d.fast, "fast").on_hover_text("Approximate drop footprint: several times faster, under 1 % flux difference");
                        if matches!(self.debayer, darkfield::debayer::Method::Superpixel) { ui.label(t::label("Drizzle needs VNG or Bilinear debayer (Calibration tab), not Superpixel.", 12.5, t::WARN)); }
                        t::hint(ui, "A 2× drizzle needs about 4× the memory of the master and many dithered frames (20+).");
                    }
                }
                4 => {
                    t::field(ui, "Reject outlier frames (σ, 0 = off)", "Drops whole frames whose star size (FWHM), elongation or star count is this many robust σ worse than the group median. Needs 8 or more frames; 0 keeps every frame", Slider::new(&mut self.batch_reject, 0.0..=6.0));
                }
                5 => {
                    t::hint(ui, "Hot and cold pixel removal on every calibrated light, before debayering. Same settings as Prepare → Fix hot pixels.");
                    ui.checkbox(&mut self.cc_batch, "also apply to lights in batch runs");
                    self.cc_hot_ui(ui);
                    self.cosmetic_extra_ui(ui);
                }
                _ => {
                    debayer_method(ui, &mut self.debayer);
                    ui.checkbox(&mut self.no_dark_opt, "Disable dark scaling (amp-glow sensors)").on_hover_text("Use the master dark as is instead of scaling it to each light. Needed when the sensor has amplifier glow");
                    t::field(ui, "Memory limit (GB)", "The batch refuses to start if its estimated peak memory is above this. Raise it if you have the RAM, or split the session", Slider::new(&mut self.batch_mem_gb, 1.0..=128.0).logarithmic(true));
                    ui.separator();
                    ui.label(t::label("Quick stack", 13.0, t::STRONG));
                    t::hint(ui, "One group, in memory, no grading or per-group masters. For a fast look at a few frames.");
                    let label = if busy { "Running…" } else { "Calibrate + Align + Integrate" };
                    if t::secondary(ui, !busy && !self.lights.is_empty(), &label).clicked() { self.start_stack(); }
                }
            }
        }); });
    }

    fn default_out(&self) -> Option<PathBuf> { self.lights.first().and_then(|p| p.parent()).filter(|d| d.is_dir()).map(|d| d.join("DarkField")) }

    /// Switch step; image drags then set that step's own first selection (so a drag on Colour never adds a protect box).
    pub(super) fn go_to(&mut self, s: usize) {
        self.step = s;
        match s { 1 => self.sel_target = SelTarget::Crop, 2 => self.sel_target = SelTarget::Protect, 3 | 4 => self.sel_target = SelTarget::Background, _ => {} }
    }

    /// One click: build the plan if needed, default the output folder, run the batch pipeline.
    fn stack_primary(&mut self, ui: &mut Ui) {
        let busy = self.rx.is_some();
        if self.batch_running {
            if ui.add(egui::Button::new("Cancel").min_size(vec2(120.0, 36.0))).clicked() { self.cancel.store(true, Ordering::Relaxed); self.log.push("cancelling after the current frame…".into()); }
            return;
        }
        let n = self.lights.len() + self.darks.len() + self.flats.len() + self.bias.len();
        // a journal in the output folder means an earlier run stopped part-way (P09 crash resume)
        let resume = !self.batch_fresh && self.batch_out.clone().or_else(|| self.default_out()).is_some_and(|d| d.join("darkfield_run.json").exists());
        let w = ui.available_width() - if resume { 220.0 } else { 130.0 }; // room for "Start over
        let label = if resume { "Resume stacking".into() } else { match n { 0 => "Stack frames".into(), 1 => "Stack 1 frame".into(), _ => format!("Stack {n} frames") } };
        let r = t::primary_sized(ui, !busy && !self.lights.is_empty(), &label, w);
        let tip = if resume { "An earlier run stopped part-way: finished calibration and masters are reused. If the frames or settings changed, it starts over by itself" } else { "Calibrate, align and integrate; one master per group" };
        if resume && t::link(ui, "Start over").on_hover_text("Ignore the earlier run and redo every step").clicked() { self.batch_fresh = true; }
        if r.on_hover_text(tip).clicked() {
            if self.batch_plan.is_none() { self.build_plan(); }
            // start_batch needs a folder: the user's, else the default, without making the default sticky
            let user = self.batch_out.clone();
            if user.is_none() { self.batch_out = self.default_out(); }
            self.start_batch();
            self.batch_out = user;
        }
    }

    fn registration_ui(&mut self, ui: &mut Ui) {
        let r = &mut self.reg;
        let models = [(Model::Projective, "Projective (recommended)"), (Model::Affine, "Affine"), (Model::Similarity, "Similarity"), (Model::Rigid, "Rigid")];
        let interps = [(Interp::Auto, "Auto (picks per frame)"), (Interp::Lanczos3, "Lanczos-3 (sharp)"), (Interp::Lanczos4, "Lanczos-4"), (Interp::Lanczos5, "Lanczos-5 (sharpest)"),
            (Interp::Bicubic, "Bicubic spline"), (Interp::BicubicBSpline, "Bicubic B-spline (smooth)"), (Interp::MitchellNetravali, "Mitchell-Netravali filter"),
            (Interp::CatmullRomFilter, "Catmull-Rom filter"), (Interp::CubicBSplineFilter, "Cubic B-spline filter"), (Interp::CardinalQuintic, "Cardinal quintic"),
            (Interp::Bilinear, "Bilinear (fastest)"), (Interp::Nearest, "Nearest (no resampling)")];
        let mname = models.iter().find(|(m, _)| *m == r.model).map_or("", |(_, n)| *n);
        t::combo(ui, "reg_model", "Transform model", "How frames may differ. Projective also corrects small tilt between frames; Rigid allows only shift and rotation (perfectly stable mount)", mname, |ui| {
            for (m, n) in models { ui.selectable_value(&mut r.model, m, n); }
        });
        let iname = interps.iter().find(|(m, _)| *m == r.interp).map_or("", |(_, n)| *n);
        t::combo(ui, "reg_interp", "Interpolation", "How pixels are resampled when frames are moved. Lanczos-3 keeps the most detail; Bilinear is fastest and softest", iname, |ui| {
            for (m, n) in interps { ui.selectable_value(&mut r.interp, m, n); }
        });
        t::field(ui, "Match tolerance (px)", "How far a matched star may land from where the fit predicts and still count. Raise it for distorted wide fields", Slider::new(&mut r.tolerance, 0.5..=6.0));
        t::field(ui, "Stars used", "Brightest stars detected per frame for matching. More is slower but steadier in sparse fields", Slider::new(&mut r.max_stars, 20..=2000).logarithmic(true));
        t::field(ui, "Matching attempts", "RANSAC iterations when searching for the transform. Raise if alignment fails on hard frames", Slider::new(&mut r.iterations, 100..=20000).logarithmic(true));
        let mut clamp = r.clamp.is_some();
        ui.horizontal(|ui| {
            ui.checkbox(&mut clamp, "limit ringing").on_hover_text("Stops dark rings around bright stars from sharp interpolation (Lanczos). Lower is stronger");
            let mut c = r.clamp.unwrap_or(0.3);
            ui.add_enabled(clamp, Slider::new(&mut c, 0.0..=1.0));
            r.clamp = clamp.then_some(c);
        });
        let mut dist = r.distortion.is_some();
        ui.checkbox(&mut dist, "correct lens distortion").on_hover_text("Fits a smooth surface to the star matches so wide-field and corner stars line up too. Slower; for short focal lengths or mosaics");
        if dist != r.distortion.is_some() { r.distortion = dist.then(Default::default); }
        if let Some(d) = &mut r.distortion {
            t::field(ui, "Smoothness", "Higher ignores small star-position noise; lower follows the distortion more closely", Slider::new(&mut d.smoothness, 0.0001..=0.1).logarithmic(true));
        }
        ui.checkbox(&mut r.fft_fallback, "rescue frames without matched stars").on_hover_text("If star matching fails (clouds, few stars), align by image correlation instead of dropping the frame");
    }

    // ---------------------------------------------------------------- 2 Prepare
    /// Cosmetic parameters beyond the hot threshold (shared by Prepare and the Stack Cosmetic tab: same settings).
    fn cosmetic_extra_ui(&mut self, ui: &mut Ui) {
        t::field(ui, "Cold pixel threshold (σ, 0 = off)", "Pixels this many σ darker than their neighbours are replaced", Slider::new(&mut self.cc_cold, 0.0..=10.0));
        t::field(ui, "Amount", "Blend between original (0) and fully corrected (1)", Slider::new(&mut self.cc_amount, 0.0..=1.0));
        t::row(ui, "Defect list", |ui| {
            if t::file_button(ui, "Load list", "Load a text file of bad columns and rows").clicked() {
                self.dialog(crate::Dlg::Defects, crate::DlgKind::File(false));
            }
        });
        ui.add(egui::TextEdit::multiline(&mut self.cc_defects).hint_text("Col 100\nRow 12 0 1350").desired_rows(2).desired_width(f32::INFINITY).code_editor());
    }
    fn cc_hot_ui(&mut self, ui: &mut Ui) {
        t::field(ui, "Hot pixel threshold (σ, 0 = off)", "Pixels this many σ brighter than their neighbours are replaced. Lower catches more", Slider::new(&mut self.cc_hot, 0.0..=10.0));
    }

    fn prepare_step(&mut self, ui: &mut Ui, has: bool) {
        if self.open_path.as_ref().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ser"))) { self.ser_card(ui); }
        t::card(ui, "Fix hot pixels", "CosmeticCorrection", "Replaces hot/cold pixels and bad columns from their neighbours. Use on calibrated data, before debayer.", |ui| {
            self.cc_hot_ui(ui);
            t::advanced(ui, "adv_cc", |ui| {
                self.cosmetic_extra_ui(ui);
                ui.checkbox(&mut self.cc_batch, "also apply to lights in batch runs");
            });
            if t::primary(ui, has, "Fix hot pixels").clicked() {
                // same rule as the Debayer panel: manual Bayer override, else the header pattern
                let cfa = self.image.as_ref().is_some_and(|i| i.channels == 1 && (self.bayer.is_some() || i.cfa.is_some()));
                match self.cc_params(cfa) {
                    Ok(p) if p.is_noop() => self.log.push("cosmetic: nothing to do (both σ are 0 and no defects)".into()),
                    Ok(p) => self.apply_async(Op::Cosmetic(p)),
                    Err(e) => self.log.push(format!("cosmetic: {e}")),
                }
            }
        });

        t::card(ui, "Remove line patterns", "LinearDefectDetection / LinearPatternSubtraction", "Faint vertical or horizontal stripes from the sensor readout. Use on calibrated linear data.", |ui| {
            ui.horizontal(|ui| {
                if t::pill(ui, self.lp_columns, "Columns (vertical)").clicked() { self.lp_columns = true; }
                if t::pill(ui, !self.lp_columns, "Rows (horizontal)").clicked() { self.lp_columns = false; }
            });
            if t::primary(ui, has, "Remove stripes").clicked() { self.apply_async(Op::LinePattern { columns: self.lp_columns, layers: 9 }); }
        });

        t::card(ui, "Make colour from a colour camera", "Debayer", "One-shot-colour and DSLR images start as a grey mosaic. This turns it into RGB.", |ui| {
            bayer_picker(ui, &mut self.bayer);
            debayer_method(ui, &mut self.debayer);
            let cfa = self.bayer.map(|p| Cfa::bayer(p).unwrap()).or_else(|| self.image.as_ref().and_then(|i| i.cfa.clone()));
            let can = self.image.as_ref().is_some_and(|i| i.channels == 1) && cfa.is_some();
            let msg = match (&cfa, self.image.as_ref().map(|i| i.channels)) {
                (Some(c), Some(1)) => format!("pattern: {}", c.pattern),
                (None, Some(1)) => "no pattern in header: pick one above".into(),
                (_, Some(_)) => "Already colour (RGB): nothing to do.".into(),
                _ => "".into(),
            };
            if !msg.is_empty() { ui.label(t::label(msg, 12.5, t::TEXT2)); }
            if t::primary(ui, can, "Debayer").clicked() {
                // None = the header's pattern (the button is disabled when there is neither)
                self.apply_async(Op::Debayer { pattern: self.bayer.map(String::from), method: self.debayer });
            }
        });

        let cfa = self.image.as_ref().is_some_and(|i| i.cfa.is_some());
        t::card(ui, "Crop the edges", "Crop / DynamicCrop", "Auto-crop removes the ragged border left by stacking. Do it before removing gradients.", |ui| {
            // linear only: a stretch clips dark sky to exactly 0, which reads as "no data" (RosetteNebulaPost.jpg kept 0.24 %)
            let linear = !self.stretched();
            if !linear && has { ui.label(t::label("Auto-crop needs linear data: after a stretch, black sky looks like an empty border. Undo the stretch, or crop by hand.", 12.5, t::WARN)); }
            if t::primary(ui, has && linear, "Auto-crop stacking edges").on_hover_text("Largest rectangle without empty (black or NaN) border pixels in any channel").clicked() {
                self.apply_async(Op::AutoCrop);
            }
            ui.label(t::label("Or crop by hand:", 12.0, t::TEXT2));
            self.select_toggle(ui, SelTarget::Crop, "yellow box");
            ui.label(t::label(format!("Crop area: {}", rect_text(self.sel_crop)), 12.5, t::TEXT2));
            ui.horizontal(|ui| {
                if t::action(ui, has && self.sel_crop.is_some(), "Crop to selection").clicked() {
                    let r = self.frect(self.sel_crop.unwrap());
                    self.apply_async(Op::Crop(r));
                }
                if self.sel_crop.is_some() && t::link(ui, "Clear").clicked() { self.sel_crop = None; }
            });
        });

        let gamma = self.geo_gamma.unwrap_or(self.stretched());
        let interp = darkfield::interp::InterpOpts { gamma, ..self.geo_interp };
        t::card(ui, "Rotate", "Rotation / FastRotation", "Straighten a tilted frame, or turn it by quarter turns (lossless).", |ui| {
            ui.horizontal(|ui| {
                for (t_, m, tip) in [("⟲ 90°", FastRot::R90Ccw, "Quarter turn counter-clockwise"), ("⟳ 90°", FastRot::R90Cw, "Quarter turn clockwise"), ("180°", FastRot::R180, "Half turn"),
                                     ("⇋", FastRot::MirrorH, "Mirror left–right"), ("⇅", FastRot::MirrorV, "Mirror top–bottom")] {
                    if t::action(ui, has, t_).on_hover_text(format!("{tip}. Lossless; fine on any image, mosaics included")).clicked() { self.apply_async(Op::FastRotate(m)); }
                }
            });
            t::field(ui, "Angle (°)", "Rotation about the image centre. The canvas grows so nothing is cut; new corners are black (crop them after)", Slider::new(&mut self.rot_angle, -180.0..=180.0).fixed_decimals(2));
            ui.checkbox(&mut self.rot_cw, "Clockwise").on_hover_text("Off: positive angles turn counter-clockwise");
            t::advanced(ui, "adv_rot", |ui| self.interp_ui(ui, gamma));
            if cfa { ui.label(t::label("Debayer first: turning a colour mosaic by any other angle would mix its colours.", 12.5, t::WARN)); }
            if t::primary(ui, has && !cfa && self.rot_angle != 0.0, "Rotate").clicked() {
                self.apply_async(Op::Rotate { angle: self.rot_angle, clockwise: self.rot_cw, interp });
            }
        });

        t::card(ui, "Resize", "Resample / IntegerResample", "Make the image smaller or larger. Undo restores the full size.", |ui| {
            let dims = self.image.as_ref().map(|i| (i.width, i.height));
            let size = if self.rs_px {
                let (w, h) = dims.unwrap_or((1, 1));
                if w >= h { ResampleSize::Pixels { w: self.rs_long, h: 0, keep: KeepAspect::Width } } else { ResampleSize::Pixels { w: 0, h: self.rs_long, keep: KeepAspect::Height } }
            } else { ResampleSize::Relative { x: self.rs_pct / 100.0, y: self.rs_pct / 100.0 } };
            if self.rs_px {
                t::field(ui, "Long edge (px)", "Width of a landscape image, height of a portrait one; the other side keeps the aspect ratio", Slider::new(&mut self.rs_long, 64..=16384).logarithmic(true));
            } else {
                t::field(ui, "Size (%)", "Percent of the current size on each side. 50 % halves width and height", Slider::new(&mut self.rs_pct, 1.0..=400.0).logarithmic(true).fixed_decimals(0));
            }
            let out = dims.and_then(|(w, h)| darkfield::geometry::resample_dims(w, h, size).ok());
            if let Some((w, h)) = out { ui.label(t::label(format!("Result: {w} × {h} px"), 12.5, t::TEXT2)); }
            t::advanced(ui, "adv_rs", |ui| {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.rs_px, false, "Percent");
                    ui.radio_value(&mut self.rs_px, true, "Long edge in pixels");
                });
                self.interp_ui(ui, gamma);
                ui.separator();
                ui.label(t::label("Bin instead · IntegerResample", 13.0, t::STRONG));
                t::hint(ui, "Averages each n×n block (lossless for noise, best on linear data). Negative = bin, positive = enlarge by repeating pixels.");
                t::field(ui, "Factor", "−2 bins 2×2 into one pixel; 2 doubles each side", Slider::new(&mut self.bin_factor, -8..=8));
                if self.bin_factor.abs() < 2 { self.bin_factor = if self.bin_factor < 0 { -2 } else { 2 }; }
                let names = [(BinMode::Average, "Average"), (BinMode::Median, "Median"), (BinMode::Max, "Maximum"), (BinMode::Min, "Minimum")];
                t::combo(ui, "bin_mode", "Bin mode", "How each block becomes one pixel", names.iter().find(|n| n.0 == self.bin_mode).map_or("", |n| n.1), |ui| {
                    for (m, n) in names { ui.selectable_value(&mut self.bin_mode, m, n); }
                });
                if t::action(ui, has, &format!("Integer resample ×{}", self.bin_factor)).clicked() {
                    self.apply_async(Op::IntegerResample { factor: self.bin_factor, mode: self.bin_mode, gamma });
                }
            });
            if cfa { ui.label(t::label("Debayer first: resampling a colour mosaic would mix its colours.", 12.5, t::WARN)); }
            if t::primary(ui, has && !cfa && out.is_some_and(|o| Some(o) != dims), "Resize").clicked() {
                self.apply_async(Op::Resample { size, interp });
            }
        });
        // ponytail: no DynamicCrop GUI (rotated/scaled crop box with a live outline): Rotate + Auto-crop covers straightening;
        // add the box editor (geometry::dynamic_crop is ready) if users ask for a crop at an angle.
    }

    /// Interpolation parameters shared by Rotate and Resize (Advanced).
    fn interp_ui(&mut self, ui: &mut Ui, gamma: bool) {
        let g = &mut self.geo_interp;
        let name = darkfield::ops::ALGOS.iter().find(|a| a.0 == g.algo).map_or("", |a| a.1);
        t::combo(ui, "geo_algo", "Interpolation", "How new pixel values are computed. Auto picks bicubic spline, or a smoothing filter when shrinking", name, |ui| {
            for (a, n) in darkfield::ops::ALGOS { ui.selectable_value(&mut g.algo, a, n); }
        });
        let mut c = g.clamp.unwrap_or(1.0);
        if t::field(ui, "Ringing clamp", "Limits the dark/bright rings sharp interpolators leave around stars. Lower = stronger; 1 = off. 0.3 is a good starting point", Slider::new(&mut c, 0.0..=1.0)).changed() { g.clamp = Some(c); }
        t::field(ui, "Smoothness (shrinking)", "Filter width when making the image smaller; larger is softer with less aliasing", Slider::new(&mut g.smoothness, 1.0..=5.0));
        let mut gm = gamma;
        if ui.checkbox(&mut gm, "Gamma-correct").on_hover_text("Interpolate in linear light. On by default for stretched images, off for linear data").changed() { self.geo_gamma = Some(gm); }
    }

    /// Planetary video: frame 1 is on screen; this writes a range of frames as XISF lights for the Stack step.
    fn ser_card(&mut self, ui: &mut Ui) {
        let n = self.image.as_ref().and_then(|i| i.keyword("SERNFRMS")).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
        t::card(ui, "Extract SER frames", "SER (FileFormat)", "Planetary videos: extract frames, then stack them on step 1 like any lights.", |ui| {
            if self.ser_to == 0 || self.ser_to > n { self.ser_to = n; }
            self.ser_from = self.ser_from.clamp(1, self.ser_to);
            t::row(ui, "Frames", |ui| {
                ui.add(egui::DragValue::new(&mut self.ser_from).range(1..=self.ser_to)).on_hover_text("First frame to extract");
                ui.label(t::label("to", 12.5, t::TEXT2));
                ui.add(egui::DragValue::new(&mut self.ser_to).range(self.ser_from..=n)).on_hover_text("Last frame to extract");
                ui.label(t::label(format!("of {n}"), 12.5, t::TEXT2));
            });
            t::hint(ui, "Each frame becomes one XISF file (name_00000.xisf …) in the folder you pick. Runs in the background; Cancel is in the status bar.");
            if t::primary(ui, true, "Extract to folder…").clicked() {
                if self.open_path.is_some() { self.dialog(crate::Dlg::SerOut(self.ser_from - 1..self.ser_to), crate::DlgKind::Folder); }
            }
        });
    }

    // ---------------------------------------------------------------- 3 Background
    fn background_step(&mut self, ui: &mut Ui) {
        t::card(ui, "Remove light pollution", "AutomaticBackgroundExtractor / GradientCorrection", "Models the smooth background and takes it out. Run on linear data, before colour.", |ui| {
            if self.image.as_ref().is_some_and(|i| i.cfa.is_some()) { ui.label(t::label("Debayer the mosaic first (Prepare).", 12.5, t::WARN)); }
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 8.0) / 2.0;
                for (v, n, d) in [(Correction::Subtract, "Glow", "Light pollution, Moon"), (Correction::Divide, "Dark corners", "Vignetting, no flats")] {
                    if t::choice(ui, w, self.grad.correction == v, n, d).on_hover_text(if v == Correction::Subtract { "Subtract the model (additive glow)" } else { "Divide by the model (multiplicative falloff)" }).clicked() { self.grad.correction = v; }
                }
            });
            ui.label(t::label("Big nebula or galaxy in the frame? Protect it so it isn't taken for background.", 12.5, t::TEXT2));
            self.select_toggle(ui, SelTarget::Protect, "orange boxes");
            t::row(ui, "Protected", |ui| {
                ui.label(t::label(format!("{} area(s)", self.sel_protect.len()), 12.5, t::TEXT));
                if !self.sel_protect.is_empty() && t::link(ui, "clear").clicked() { self.sel_protect.clear(); }
            });
            t::advanced(ui, "adv_grad", |ui| {
                t::field(ui, "Model complexity (degree)", "Higher follows more complex gradients but can eat faint nebulosity", Slider::new(&mut self.grad.degree, 0..=6));
                t::field(ui, "Samples across", "Sample boxes across the longer side of the image. More follows finer gradients", Slider::new(&mut self.grad.grid, 8..=64));
                t::field(ui, "Ignore bright samples above (σ)", "Samples this much brighter than the sky (stars, nebula) are left out of the model", Slider::new(&mut self.grad.k_high, 0.5..=5.0));
            });
            let can = self.image.as_ref().is_some_and(|i| i.cfa.is_none());
            if t::primary(ui, can, "Remove gradient").clicked() {
                let protect = self.sel_protect.iter().map(|r| self.frect(*r)).collect();
                self.apply_async(Op::Gradient { p: self.grad, protect });
            }
        });
        t::card(ui, "Check the result", "", "If the nebula looks dimmer afterwards, undo, protect it and run again.", |ui| {
            if t::action(ui, self.grad_model.is_some(), "Open last background model").on_hover_text("Replaces the view (undoable) so you can check for over-correction").clicked() {
                let m = self.grad_model.clone().unwrap();
                self.apply_with("view background model", false, false, |_| Ok(m));
            }
        });
    }

    /// Mono filter masters → one RGB image (ChannelCombination), aligned to R.
    fn combine_card(&mut self, ui: &mut Ui) {

        const NB: [&str; 3] = ["Ha", "OIII", "SII (optional)"];
        t::card(ui, "Combine filter masters", "ChannelCombination / LRGBCombination", "Mono camera? Pick your filter masters. DarkField lines them up and makes one colour image.", |ui| {
            ui.horizontal(|ui| {
                for (i, n) in ["RGB (+Ha)", "Narrowband", "LRGB"].iter().enumerate() { if t::pill(ui, self.cc_mode == i, n).clicked() { self.cc_mode = i; } }
            });
            if t::file_button(ui, "Choose all masters", "Select every filter master at once; each is sorted into its slot by its FILTER keyword or file name").clicked() {
                self.dialog(crate::Dlg::Masters, crate::DlgKind::Files(true));
            }
            let mut pick = None;
            let mut row = |ui: &mut Ui, name: &str, slot: usize, v: &Option<PathBuf>| { ui.horizontal(|ui| {
                // fixed name column so every row's folder button lines up
                let (r, _) = ui.allocate_exact_size(egui::vec2(t::LABEL_W, t::ROW_H), egui::Sense::hover());
                ui.painter().text(egui::pos2(r.left(), r.center().y), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(12.5), t::TEXT2);
                let set = v.is_some();
                let txt = v.as_ref().map_or("No file chosen".to_string(), |p| p.file_name().unwrap_or_default().to_string_lossy().to_string());
                if t::file_button(ui, "", &format!("Choose the {name} master")).clicked() { pick = Some(slot); }
                ui.add(egui::Label::new(t::label(txt, 12.0, if set { t::TEXT } else { t::WEAK })).truncate()); // long names must not widen the panel
            }); };
            fn load(p: &Option<PathBuf>) -> Result<Option<Image>, String> { p.as_ref().map(|p| io::load(p).map_err(|e| format!("{}: {e}", p.display()))).transpose() }
            match self.cc_mode {
                1 => {
                    for (i, n) in NB.iter().enumerate() { row(ui, n, 4 + i, &self.nb_paths[i]); }
                    use darkfield::narrowband::{NbCombine, Palette as P};
                    let foraxx = self.nb.palette.is_foraxx();
                    t::row(ui, "Palette", |ui| {
                        for (p, n) in [(P::Sho, "SHO"), (P::Hoo, "HOO")] {
                            if t::pill(ui, self.nb.palette == p, n).clicked() { self.nb = NbCombine::new(p); }
                        }
                        if t::pill(ui, foraxx, "Foraxx").on_hover_text("Blends the channels by brightness (the SHO version when an SII master is set)").clicked() {
                            self.nb = NbCombine::new(P::ForaxxHoo);
                        }
                    });
                    // Foraxx follows whether an SII master is set
                    if self.nb.palette.is_foraxx() { self.nb.palette = if self.nb_paths[2].is_some() { P::ForaxxSho } else { P::ForaxxHoo }; }
                    t::advanced(ui, "adv_nb", |ui| {
                        if t::pill(ui, self.nb.palette == P::Hso, "HSO palette").on_hover_text("Ha→red, SII→green, OIII→blue").clicked() { self.nb = NbCombine::new(P::Hso); }
                        ui.add_enabled_ui(!self.nb.palette.is_foraxx(), |ui| {
                            ui.checkbox(&mut self.nb.linear_fit, "Match channel levels first (LinearFit)").on_hover_text("Scale OIII and SII to Ha's brightness before mapping. Off for Foraxx, which stretches each channel");
                        });
                        let e = self.nb.palette.exprs();
                        t::hint(ui, format!("{}: R = {} · G = {} · B = {}", self.nb.palette.name(), e[0], e[1], e[2]));
                    });
                    t::hint(ui, "SHO maps sulphur→red, hydrogen→green, oxygen→blue. Foraxx blends them by brightness for golden-blue tones; it stretches the channels first. Use linear (unstretched) masters.");
                    let need_s = self.nb.palette.needs_sii();
                    if need_s && self.nb_paths[2].is_none() { ui.label(t::label(format!("{} needs an SII master.", self.nb.palette.name()), 12.5, t::WARN)); }
                    let ready = self.nb_paths[0].is_some() && self.nb_paths[1].is_some() && (!need_s || self.nb_paths[2].is_some());
                    if t::primary(ui, ready, "Combine").clicked() {
                        let (paths, nb) = (self.nb_paths.clone(), self.nb);
                        self.load_async("narrowband combine", move |p| {
                            let [ha, o, s] = [load(&paths[0])?, load(&paths[1])?, if nb.palette.needs_sii() { load(&paths[2])? } else { None }];
                            let (mut img, mut lines) = darkfield::narrowband::narrowband_combine(ha.as_ref().unwrap(), o.as_ref().unwrap(), s.as_ref(), &nb, p)?;
                            // private load markers, consumed by load_image: the palette (Balance card) and, for Foraxx, "already stretched"
                            img.keywords.push(("ASPALETT".into(), nb.palette.key().into()));
                            if nb.palette.is_foraxx() { img.keywords.push(("ASDISPLY".into(), "T".into())); }
                            lines.push("narrowband channels combined".into());
                            Ok((img, lines))
                        });
                    }
                }
                2 => {
                    row(ui, "Luminance", 7, &self.lrgb_l);
                    let rgb_open = self.image.as_ref().is_some_and(|i| i.channels == 3);
                    if rgb_open { ui.label(t::label("Colour: the open RGB image.", 12.5, t::TEXT2)); } else { for (i, n) in SLOT[..3].iter().enumerate() { row(ui, n, i, &self.cc_paths[i]); } }
                    ui.checkbox(&mut self.lrgb_nr, "Reduce colour noise").on_hover_text("Smooth colour blotches in the RGB (wavelet chroma noise reduction); detail comes from L");
                    t::advanced(ui, "adv_lrgb", |ui| {
                        for (k, n) in ["L weight", "R weight", "G weight", "B weight"].iter().enumerate() {
                            t::field(ui, n, "Channel weight in the combination (1 = as is)", Slider::new(&mut self.lrgb.weights[k], 0.05..=2.0));
                        }
                        t::field(ui, "Lightness midtones", "Below 0.5 brightens the result, above darkens (0.5 = unchanged)", Slider::new(&mut self.lrgb.m_l, 0.05..=0.95));
                        t::field(ui, "Saturation midtones", "Below 0.5 = more colourful, above = less (0.5 = unchanged)", Slider::new(&mut self.lrgb.m_c, 0.05..=0.95));
                        ui.checkbox(&mut self.lrgb.clip_highlights, "Clip highlights");
                        ui.add_enabled_ui(self.lrgb_nr, |ui| {
                            t::field(ui, "Noise layers removed", "Wavelet scales of colour noise to remove", Slider::new(&mut self.lrgb_layers.0, 1..=8));
                            t::field(ui, "Layers protected", "The largest removed scales to keep after all", Slider::new(&mut self.lrgb_layers.1, 0..=7));
                        });
                        self.lrgb_layers.1 = self.lrgb_layers.1.min(self.lrgb_layers.0 - 1);
                    });
                    t::hint(ui, "Luminance carries the detail; colour comes from RGB. DarkField stretches L (and linear RGB) to a similar brightness first.");
                    let p = darkfield::narrowband::LrgbParams { chroma_nr: self.lrgb_nr.then_some(self.lrgb_layers), ..self.lrgb };
                    let ready = self.lrgb_l.is_some() && (rgb_open || self.cc_paths[..3].iter().all(Option::is_some));
                    if t::primary(ui, ready, "Combine LRGB").clicked() {
                        let l = self.lrgb_l.clone().unwrap();
                        if rgb_open {
                            let stretch_rgb = !self.stretched();
                            self.apply_async(Op::Lrgb { l, p, stretch_rgb });
                        } else {
                            let paths = self.cc_paths.clone();
                            self.load_async("LRGB combination", move |pr| {
                                let [r, g, b] = [load(&paths[0])?, load(&paths[1])?, load(&paths[2])?];
                                let (rgb, mut lines) = darkfield::color::combine(r.as_ref().unwrap(), g.as_ref().unwrap(), b.as_ref().unwrap(), None)?;
                                let li = io::load(&l).map_err(|e| format!("{}: {e}", l.display()))?;
                                let (mut img, more) = darkfield::narrowband::lrgb_from_masters(&li, &rgb, true, &p, pr)?;
                                lines.extend(more);
                                img.keywords.push(("ASDISPLY".into(), "T".into())); // stretched result
                                Ok((img, lines))
                            });
                        }
                    }
                }
                _ => {
                    for (i, name) in SLOT.iter().enumerate() { row(ui, name, i, &self.cc_paths[i]); }
                    t::advanced(ui, "adv_comb", |ui| {
                        t::field(ui, "Ha into red", "How much of the Ha signal (above its background) is added to red. 0 = ignore Ha", Slider::new(&mut self.cc_ha, 0.0..=2.0));
                    });
                    let ready = self.cc_paths[..3].iter().all(Option::is_some);
                    t::hint(ui, "Combining runs in the background. You can keep looking around.");
                    if t::primary(ui, ready, "Combine into colour").clicked() {
                        let (paths, ha) = (self.cc_paths.clone(), self.cc_ha);
                        self.load_async("combine", move |_| {
                            let [r, g, b, h] = [load(&paths[0])?, load(&paths[1])?, load(&paths[2])?, load(&paths[3])?];
                            let (img, mut lines) = darkfield::color::combine(r.as_ref().unwrap(), g.as_ref().unwrap(), b.as_ref().unwrap(), h.as_ref().map(|h| (h, ha)))?;
                            lines.push("channels combined".into());
                            Ok((img, lines))
                        });
                    }
                }
            }
            if let Some(i) = pick { self.dialog(crate::Dlg::Slot(i), crate::DlgKind::Files(true)); }
        });
    }

    /// P03 Colour cards: LinearFit (RGB, linear) and palette balancing (images from narrowband combine).
    fn channel_cards(&mut self, ui: &mut Ui) {
        let linear = !self.stretched();
        t::card(ui, "Match channel levels", "LinearFit", "Evens out channel brightness before colour work. Linear data only.", |ui| {
            // default reference: the brightest channel median (subsampled; cheap at 16 MP)
            let auto = self.image.as_ref().filter(|i| i.channels == 3).map(|i| (0..3).max_by(|&a, &b| {
                let m = |c: usize| darkfield::median(&i.plane(c).iter().step_by(97).copied().filter(|v| v.is_finite()).collect::<Vec<_>>());
                m(a).total_cmp(&m(b))
            }).unwrap());
            t::row(ui, "Match to", |ui| {
                for (c, n) in ["R", "G", "B"].iter().enumerate() {
                    let on = self.lf_ref.or(auto) == Some(c);
                    if t::pill(ui, on, n).on_hover_text(if auto == Some(c) { "Brightest channel (default)" } else { "Reference channel" }).clicked() { self.lf_ref = Some(c); }
                }
            });
            t::advanced(ui, "adv_lf", |ui| {
                t::field(ui, "Reject low", "Pixels at or below this are left out of the fit", Slider::new(&mut self.lf_lo, 0.0..=0.5));
                t::field(ui, "Reject high", "Pixels above this (saturated stars) are left out of the fit", Slider::new(&mut self.lf_hi, 0.5..=1.0));
                if self.lf_ref.is_some() && t::link(ui, "Back to the brightest channel").clicked() { self.lf_ref = None; }
            });
            if !linear { ui.label(t::label("Linear data only: undo the stretch or use White balance.", 12.5, t::WARN)); }
            if t::primary(ui, linear && auto.is_some() && self.lf_lo < self.lf_hi, "Match levels").on_hover_text("Takes a few seconds on a large image").clicked() {
                self.apply_async(Op::LinearFit { reference: self.lf_ref.or(auto).unwrap(), reject_lo: self.lf_lo, reject_hi: self.lf_hi });
            }
        });
        let Some(palette) = self.nb_palette else { return };
        t::card(ui, "Balance narrowband palette", "NarrowbandNormalization (inspired)", "DarkField's own balancer, inspired by NarrowbandNormalization.", |ui| {
            t::field(ui, "Oxygen boost", "Gain on the OIII (blue/teal) signal above the background", Slider::new(&mut self.nb_bal.oiii_boost, 0.5..=3.0));
            t::advanced(ui, "adv_nbn", |ui| {
                t::field(ui, "Sulphur boost", "Gain on the SII signal (SHO/HSO only)", Slider::new(&mut self.nb_bal.sii_boost, 0.5..=3.0));
                t::field(ui, "Green removal", "SCNR on the result: palettes dominated by Ha turn green", Slider::new(&mut self.nb_bal.scnr, 0.0..=1.0));
                t::field(ui, "Highlight reduction", "Soft knee above 0.8 so bright cores don't clip", Slider::new(&mut self.nb_bal.highlight_reduction, 0.0..=1.0));
                t::field(ui, "Brightness", "Above 0.5 brightens, below darkens (0.5 = unchanged)", Slider::new(&mut self.nb_bal.brightness, 0.05..=0.95));
            });
            t::hint(ui, format!("Palette: {}.", palette.name()));
            if t::primary(ui, true, "Balance").clicked() { self.apply_async(Op::NbBalance { palette, p: self.nb_bal }); }
        });
    }

    /// P03 Finish: CorrectMagentaStars (RGB only).
    fn magenta_ui(&mut self, ui: &mut Ui, has: bool) {
        let rgb = self.image.as_ref().is_some_and(|i| i.channels == 3);
        t::card(ui, "Fix magenta stars", "CorrectMagentaStars", "SHO images often leave pink star halos. This lifts green only where it's missing.", |ui| {
            t::field(ui, "Amount", "How much of the missing green is put back", Slider::new(&mut self.cms.amount, 0.0..=1.0));
            t::advanced(ui, "adv_cms", |ui| {
                use darkfield::narrowband::Neutral as N;
                let names = [(N::Average, "Average of red and blue"), (N::Maximum, "Maximum of red and blue"), (N::Minimum, "Minimum of red and blue")];
                t::combo(ui, "cms_neutral", "Neutral target", "Green is raised towards this. Average (default) keeps a balanced sky neutral; Maximum removes the most magenta but can turn the sky green", names.iter().find(|n| n.0 == self.cms.neutral).map_or("", |n| n.1), |ui| {
                    for (m, n) in names { ui.selectable_value(&mut self.cms.neutral, m, n); }
                });
                ui.checkbox(&mut self.cms.preserve_lightness, "Preserve lightness").on_hover_text("Keep each pixel's brightness (CIE L*)");
                ui.checkbox(&mut self.cms.automask, "Auto-mask (magenta areas only)").on_hover_text("Only change pixels where green is clearly missing");
                if t::secondary(ui, has && rgb && self.cms.automask, "Show auto-mask").on_hover_text("Put the auto-mask in the mask slot to see (and reuse) it").clicked() {
                    // ponytail: runs at the click (~1 s at 16 MP); make it a worker task if that's noticed
                    let p = darkfield::narrowband::CmsParams { linear: !self.stretched(), ..self.cms };
                    match darkfield::narrowband::correct_magenta_stars(self.image.as_ref().unwrap(), &p, None, darkfield::progress::Progress::none()) {
                        Ok((_, Some(m))) => self.set_mask(m, "magenta auto-mask"),
                        Ok(_) => {}
                        Err(e) => self.log.push(format!("magenta auto-mask failed: {e}")),
                    }
                }
                t::hint(ui, "An active mask (Protect parts of the image) limits the correction further.");
            });
            if has && !rgb { ui.label(t::label("Needs an RGB image.", 12.5, t::WARN)); }
            if t::primary(ui, has && rgb && self.cms.amount > 0.0, "Fix magenta stars").clicked() {
                self.apply_async(Op::MagentaStars(darkfield::narrowband::CmsParams { linear: !self.stretched(), ..self.cms }));
            }
        });
    }

    // ---------------------------------------------------------------- 4 Colour
    fn colour_step(&mut self, ui: &mut Ui) {
        let rgb = self.image.as_ref().is_some_and(|i| i.channels == 3);
        // mono masters still to combine → card up front; once the image is RGB it folds away
        if rgb { egui::CollapsingHeader::new("Combine filter masters (mono camera)").id_salt("comb_fold").show(ui, |ui| self.combine_card(ui)); } else { self.combine_card(ui); }
        if self.image.is_some() && !rgb { ui.label(t::label("The tools below need an RGB image: combine your filter masters above, or debayer a colour-camera image (Prepare).", 12.5, t::WARN)); }
        ui.add_enabled_ui(rgb, |ui| {
            ui.spacing_mut().item_spacing.y = 14.0;
            self.channel_cards(ui);
            t::card(ui, "Neutral sky", "BackgroundNeutralization", "Makes empty sky grey instead of tinted. Select a patch of empty sky, without stars.", |ui| {
                self.select_toggle(ui, SelTarget::Background, "blue box");
                ui.label(t::label(format!("Sky area: {}", rect_text(self.sel_bg)), 12.5, t::TEXT2));
                t::advanced(ui, "adv_bn", |ui| {
                    t::field(ui, "Upper limit", "Pixels in the sky area brighter than this (stars) are ignored", Slider::new(&mut self.bg_hi, 0.001..=1.0).logarithmic(true));
                });
                if t::primary(ui, self.sel_bg.is_some(), "Neutralize background").clicked() {
                    self.apply_async(Op::BackgroundNeutralization { r: self.frect(self.sel_bg.unwrap()), hi: self.bg_hi });
                }
            });
            t::card(ui, "White balance", "ColorCalibration", "Makes the average star white, so nebula colours come out true. One click; or pick a white reference yourself under Advanced.", |ui| {
                if t::primary(ui, true, "Balance from stars").on_hover_text("Uses the colour of hundreds of unsaturated stars as white").clicked() {
                    self.apply_async(Op::StarWhiteBalance);
                }
                ui.label(t::label("Or use a white reference area (galaxy, star field) and the sky area above:", 12.0, t::TEXT2));
                self.select_toggle(ui, SelTarget::White, "white box");
                ui.label(t::label(format!("White reference: {}", rect_text(self.sel_white)), 12.5, t::TEXT2));
                t::advanced(ui, "adv_cc2", |ui| {
                    t::field(ui, "White upper limit", "Pixels in the white area brighter than this (saturated stars) are ignored", Slider::new(&mut self.w_hi, 0.1..=1.0));
                });
                if t::action(ui, self.sel_bg.is_some() && self.sel_white.is_some(), "Calibrate from areas").clicked() {
                    let (white, bg) = (self.frect(self.sel_white.unwrap()), self.frect(self.sel_bg.unwrap()));
                    self.apply_async(Op::ColorCalibration { white, w_hi: self.w_hi, bg, b_hi: self.bg_hi });
                }
            });
            t::card(ui, "Remove green cast", "SCNR", "Takes out the green noise that colour cameras and some palettes leave.", |ui| {
                t::field(ui, "Amount", "How much of the excess green to remove", Slider::new(&mut self.scnr_amount, 0.0..=1.0));
                t::advanced(ui, "adv_scnr", |ui| {
                    ui.label(t::label("Method", 12.5, t::TEXT2));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.scnr_avg, true, "Average neutral").on_hover_text("Green is limited to the mean of red and blue (gentler)");
                        ui.radio_value(&mut self.scnr_avg, false, "Maximum neutral").on_hover_text("Green is limited to the larger of red and blue (stronger)");
                    });
                });
                if t::primary(ui, true, "Apply SCNR").clicked() {
                    let method = if self.scnr_avg { ScnrMethod::AverageNeutral } else { ScnrMethod::MaximumNeutral };
                    self.apply_async(Op::Scnr { method, amount: self.scnr_amount });
                }
            });
            t::card(ui, "Saturation", "ColorSaturation / CurvesTransformation S", "Makes colours richer without changing brightness. Best after stretching; balance white first or the wrong colours get stronger.", |ui| {
                t::field(ui, "Amount", "+100 % doubles colourfulness; negative values mute colour", Slider::new(&mut self.sat_amount, -1.0..=3.0).custom_formatter(|v, _| format!("{:+.0} %", v * 100.0)));
                t::advanced(ui, "adv_sat", |ui| {
                    ui.checkbox(&mut self.sat_by_hue, "By hue (ColorSaturation curve)").on_hover_text("Set how much each hue is boosted: drag the six points (red, yellow, green, cyan, blue, magenta)");
                    if self.sat_by_hue {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t::label("Presets", 12.5, t::TEXT2));
                            if t::link(ui, "All hues").clicked() { self.sat_hue = [1.0; 6]; }
                            if t::link(ui, "Reds and magentas").on_hover_text("Hα nebulae richer; stars and sky stay neutral").clicked() { self.sat_hue = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0]; }
                            if t::link(ui, "Blues").clicked() { self.sat_hue = [0.0, 0.0, 0.0, 0.5, 1.0, 0.0]; }
                        });
                        hue_curve(ui, &mut self.sat_hue);
                        t::hint(ui, "Each point scales Amount for its hue: top = full Amount, middle line = unchanged, bottom = the opposite.");
                    } else {
                        ui.checkbox(&mut self.sat_reds, "Reds and magentas only (emission nebulae)").on_hover_text("Boost only red/pink hues: Hα nebulae get richer, stars and sky stay neutral");
                    }
                    t::field(ui, "Protect dark sky (L*)", "Below this lightness the boost fades out, so sky noise doesn't turn into coloured speckles. 0 = off", Slider::new(&mut self.sat_protect, 0.0..=60.0));
                });
                // the hue curve is a finishing tool (P01): stretched data only; the plain card keeps working on linear data
                let hue_ok = !self.sat_by_hue || self.stretched();
                if !hue_ok { ui.label(t::label("Stretch first: the hue curve works on the stretched image.", 12.5, t::WARN)); }
                if t::primary(ui, self.sat_amount != 0.0 && hue_ok, "Apply saturation").clicked() {
                    if self.sat_by_hue {
                        let curve = (0..6).map(|k| (k as f32 / 6.0, (self.sat_amount * self.sat_hue[k]).clamp(-1.0, 3.0))).collect();
                        self.apply_async(Op::HueSaturation { curve, hue_shift: 0.0, protect: self.sat_protect });
                    } else {
                        self.apply_async(Op::Saturation { amount: self.sat_amount, reds_only: self.sat_reds, protect: self.sat_protect });
                    }
                }
            });
        });
    }

    // ---------------------------------------------------------------- 5 Stretch
    fn stretch_step(&mut self, ui: &mut Ui, has: bool) {
        if !self.history.labels().any(|l| l == "noise reduction") { t::hint(ui, "Tip: grainy sky? Run Reduce noise (step 6, Finish) before stretching; it works best on linear data."); }
        if !self.stretched() {
            t::card(ui, "Sharpen stars", "Deconvolution (Richardson–Lucy)", "Measures your stars and undoes the blur from seeing and optics: smaller, rounder stars and crisper detail. Linear data only, so do it before stretching.", |ui| {
                t::field(ui, "Iterations", "More = sharper, but bright stars grow a light ring. 5 is the safe default here", Slider::new(&mut self.dc_iter, 1..=50));
                t::advanced(ui, "adv_dc", |ui| {
                    t::field(ui, "Dark-ring protection", "Stops the dark halos plain deconvolution leaves around bright stars. 0 = off", Slider::new(&mut self.dc_dering, 0.0..=1.0));
                    t::field(ui, "Star blur σ (px)", "Width of the blur to undo. 0 = measure it from the image's stars", Slider::new(&mut self.dc_sigma, 0.0..=6.0));
                    if let Some(s) = self.dc_measured { ui.label(t::label(format!("Measured: σ {s:.2} px (FWHM {:.2} px)", s * 2.3548), 12.5, t::TEXT2)); }
                });
                if t::primary(ui, has, "Sharpen stars").clicked() {
                    let psf = if self.dc_sigma > 0.0 { Ok(deconv::Psf::Gaussian { sigma: self.dc_sigma, aspect: 1.0, angle_deg: 0.0 }) }
                        else { deconv::estimate_psf(self.image.as_ref().unwrap()) };
                    match psf {
                        Ok(psf) => {
                            if self.dc_sigma == 0.0 { let (deconv::Psf::Gaussian { sigma, .. } | deconv::Psf::VarShape { sigma, .. } | deconv::Psf::Moffat { sigma, .. }) = psf; self.dc_measured = Some(sigma); }
                            // per-channel (PixInsight with toLuminance off, [oracle]-exact): luminance mode tinted star cores on a coloured sky
                            let p = deconv::Params { psf, iterations: self.dc_iter, deringing: (self.dc_dering > 0.0).then_some(self.dc_dering), luminance_only: false, ..Default::default() };
                            self.apply_async(Op::Deconvolution(p));
                        }
                        Err(e) => self.log.push(format!("deconvolution failed: {e}")),
                    }
                }
            });
        }
        let lin = has && !self.stretched();
        let needs_linear = |ui: &mut Ui| if has && !lin { ui.label(t::label("Needs linear data: undo the stretch first.", 12.5, t::WARN)); };
        t::card(ui, "Smart stretch  ·  Recommended", "MultiscaleAdaptiveStretch", "Stretches and keeps stars small and colourful. Needs colour-balanced linear data: do Background and Colour first.", |ui| {
            let m = &mut self.mas;
            t::field(ui, "Background brightness", "Sky level after the stretch. Lower = darker sky", Slider::new(&mut m.target_bg, 0.05..=0.4));
            t::advanced(ui, "adv_mas", |ui| {
                let m = &mut self.mas;
                t::field(ui, "Aggressiveness", "How close to the sky the black point goes. Higher = more contrast, darker sky noise clipped (0.95 matches the contrast of the auto stretch)", Slider::new(&mut m.aggressiveness, 0.0..=1.0));
                t::field(ui, "Highlight compression", "Keeps star cores and bright areas from saturating; 0 = a plain stretch", Slider::new(&mut m.drc, 0.0..=1.0));
                ui.checkbox(&mut m.contrast_recovery, "Contrast recovery").on_hover_text("Gives large structures (nebula, galaxy) back the contrast the compression took");
                ui.add_enabled_ui(m.contrast_recovery, |ui| {
                    t::field(ui, "Scale separation (px)", "Structures larger than this get their contrast back. Smaller = more local (128 is a good starting point)", Slider::new(&mut m.scale_px, 8..=1024).logarithmic(true));
                    t::field(ui, "Recovery intensity", "How much of the contrast is recovered", Slider::new(&mut m.recovery_intensity, 0.0..=1.0));
                });
                let mut sat = m.saturation.is_some();
                if ui.checkbox(&mut sat, "Colour boost").on_hover_text("Raise colour saturation, protecting the dark sky from colour noise").changed() { m.saturation = sat.then_some((0.75, 0.5, true)); }
                if let Some((a, b, l)) = &mut m.saturation {
                    t::field(ui, "Colour amount", "Strength of the colour boost", Slider::new(a, 0.0..=1.0));
                    t::field(ui, "Boost pale colours", "Higher puts more of the boost on weakly coloured areas", Slider::new(b, 0.0..=1.0));
                    ui.checkbox(l, "Protect dark sky").on_hover_text("No boost in the darkest areas (lightness mask)");
                }
                ui.checkbox(&mut self.mas_roi, "Use blue box as background reference").on_hover_text("Measure the sky only inside the blue box");
                if self.mas_roi { self.select_toggle(ui, SelTarget::Background, &format!("blue box: {}", rect_text(self.sel_bg))); }
            });
            needs_linear(ui);
            if t::primary(ui, lin && (!self.mas_roi || self.sel_bg.is_some()), "Stretch").clicked() {
                let roi = self.sel_bg.filter(|_| self.mas_roi).map(|r| self.frect(r));
                self.apply_async(Op::Mas { p: self.mas, roi });
            }
        });
        t::card(ui, "Auto stretch", "ScreenTransferFunction → HistogramTransformation", "Makes the image look like the screen preview. A good start every time.", |ui| {
            t::field(ui, "Brightness", "Background brightness after the stretch. 0.25 matches the screen preview; lower = darker sky", Slider::new(&mut self.as_target, 0.05..=0.5));
            t::advanced(ui, "adv_ah", |ui| {
                ui.checkbox(&mut self.as_linked, "Linked channels (keeps colour balance)").on_hover_text("On: one curve for R, G and B, so a white-balanced image stays balanced. Off: each channel stretched on its own (neutralises a colour cast, but can tint stars)");
                ui.label(t::label("Target-median auto histogram. Linked channels, optional clipping.", 12.5, t::TEXT2));
                t::field(ui, "Target median", "Median brightness the result is moved to", Slider::new(&mut self.ah_target, 0.01..=0.5));
                t::field(ui, "Shadow clip %", "Share of the darkest pixels allowed to clip to black", Slider::new(&mut self.ah_clip_lo, 0.0..=5.0));
                t::field(ui, "Highlight clip %", "Share of the brightest pixels allowed to clip to white", Slider::new(&mut self.ah_clip_hi, 0.0..=5.0));
                if t::action(ui, has, "Apply auto histogram").clicked() {
                    self.apply_async(Op::AutoHistogram { target: self.ah_target, lo: self.ah_clip_lo, hi: self.ah_clip_hi });
                }
            });
            if t::primary(ui, has, "Apply auto stretch").clicked() {
                self.apply_async(Op::AutoStretch { target: self.as_target, linked: self.as_linked });
            }
        });

        ui.label(t::label("Or choose a method", 13.5, t::TEXT));
        ui.horizontal_wrapped(|ui| {
            for (i, n) in ["Arcsinh", "GHS", "Levels", "Curves", "Masked", "Adaptive"].iter().enumerate() {
                if t::pill(ui, self.stretch_method == i, n).clicked() { self.stretch_method = i; }
            }
        });
        match self.stretch_method {
            0 => t::card(ui, "Arcsinh stretch", "ArcsinhStretch", "Brightens while keeping star colour.", |ui| {
                t::field(ui, "Stretch", "Strength of the stretch. Higher lifts faint detail more", Slider::new(&mut self.asinh_s, 1.0..=1000.0).logarithmic(true));
                t::advanced(ui, "adv_asinh", |ui| {
                    t::field(ui, "Black point", "Level that becomes black before stretching", Slider::new(&mut self.asinh_black, 0.0..=0.2));
                });
                if t::primary(ui, has, "Apply arcsinh").clicked() {
                    self.apply_async(Op::Arcsinh { stretch: self.asinh_s, black: self.asinh_black });
                }
            }),
            1 => t::card(ui, "Generalized hyperbolic stretch", "GHS", "Precise control over where the contrast goes. Apply in several gentle passes.", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (pr, n) in [(GhsPreset::Initial, "Initial"), (GhsPreset::Gentle, "Gentle"), (GhsPreset::BoostFaint, "Boost faint")] {
                        if t::secondary(ui, has, &n).on_hover_text("Preset with SP from this image's background").clicked() {
                            self.ghs = stretch::ghs_preset(pr, self.image.as_ref().unwrap());
                        }
                    }
                });
                self.ghs_plot(ui);
                let g = &mut self.ghs;
                t::field(ui, "Stretch amount ln(D+1)", "Overall strength. 0 = no change", Slider::new(&mut g.stretch, 0.0..=10.0));
                t::field(ui, "Focus brightness (symmetry point SP)", "Brightness that gets the most added contrast; usually the sky background", Slider::new(&mut g.sp, 0.0..=1.0));
                // keep LP ≤ SP ≤ HP as SP moves
                g.lp = g.lp.min(g.sp);
                g.hp = g.hp.max(g.sp);
                ui.horizontal_wrapped(|ui| {
                    let on = self.pick == Some(Pick::GhsSp);
                    if t::pill(ui, on, if on { "Click on the image…" } else { "Pick SP on image" }).on_hover_text("Click a spot: SP becomes the 5×5 median there").clicked() { self.pick = if on { None } else { Some(Pick::GhsSp) }; }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(t::label("Colour:", 12.5, t::TEXT2));
                    if t::pill(ui, !self.ghs_lum, "Per channel").clicked() { self.ghs_lum = false; }
                    if t::pill(ui, self.ghs_lum, "Luminance").on_hover_text("Stretch brightness only and keep star colour").clicked() { self.ghs_lum = true; }
                });
                t::advanced(ui, "adv_ghs", |ui| {
                    let g = &mut self.ghs;
                    t::field(ui, "Local intensity b", "How tightly the contrast is focused around SP. Higher = narrower", Slider::new(&mut g.b, -5.0..=15.0));
                    t::field(ui, "Shadow protect LP", "Below this level the stretch is linear, so shadows aren't crushed", Slider::new(&mut g.lp, 0.0..=g.sp));
                    t::field(ui, "Highlight protect HP", "Above this level the stretch is linear, so bright stars and cores keep detail", Slider::new(&mut g.hp, g.sp..=1.0));
                    g.lp = g.lp.min(g.sp);
                    g.hp = g.hp.max(g.sp);
                    self.select_toggle(ui, SelTarget::Background, "blue box: sky");
                    if t::secondary(ui, self.sel_bg.is_some(), "SP from background selection").on_hover_text("Set SP to the median of the selected sky area").clicked() {
                        if let (Some(img), Some(r)) = (&self.image, self.sel_bg) {
                            if let Ok(c) = edit::crop(img, r) { self.ghs.sp = (darkfield::median(&c.data) as f64).clamp(0.0, 1.0); }
                        }
                    }
                });
                let op = if self.ghs_lum { Op::GhsLuminance(self.ghs) } else { Op::Ghs(self.ghs) };
                let go = has && self.ghs.stretch > 0.0;
                let apply = t::primary(ui, go, "Apply GHS").clicked();
                let cont = t::action(ui, go, "Apply and continue (next pass)").on_hover_text("Apply, then reset the stretch amount to 0 for the next pass").clicked();
                if apply || cont { self.log.push(format!("GHS pass: {}", op.to_text())); self.apply_async(op); }
                if cont { self.ghs.stretch = 0.0; }
            }),
            2 => t::card(ui, "Levels", "HistogramTransformation", "Set black point, midtones and white point by hand.", |ui| {
                t::field(ui, "Midtones", "Lower = brighter. 0.5 leaves midtones unchanged", Slider::new(&mut self.ht.midtones, 0.001..=0.999));
                if t::secondary(ui, true, "From auto").on_hover_text("Copy the screen stretch's settings").clicked() {
                    if let Some(img) = &self.image { self.ht = process::auto_stretch(img)[0]; }
                }
                t::advanced(ui, "adv_ht", |ui| {
                    t::field(ui, "Shadows", "Black point: this level and below become black", Slider::new(&mut self.ht.shadows, 0.0..=1.0));
                    t::field(ui, "Highlights", "White point: this level and above become white", Slider::new(&mut self.ht.highlights, 0.0..=1.0));
                });
                if t::primary(ui, has, "Apply levels").clicked() {
                    self.apply_async(Op::HistogramTransform(self.ht));
                    self.ht = Stretch::default();
                }
            }),
            3 => self.curves_ui(ui, has),
            4 => t::card(ui, "Masked stretch", "MaskedStretch", "Many small stretches that protect bright stars. A gentle stretch: faint nebulosity stays dim, so it suits star fields and bright targets; follow with GHS or Curves. One curve for all channels: run Neutral sky (Colour step) first, or a sky tint stays.", |ui| {
                t::field(ui, "Background brightness", "Sky level after the stretch", Slider::new(&mut self.ms.target_bg, 0.02..=0.4));
                t::advanced(ui, "adv_ms", |ui| {
                    let m = &mut self.ms;
                    t::field(ui, "Iterations", "Number of small masked stretches. More = smoother protection, slower", Slider::new(&mut m.iterations, 2..=1000).logarithmic(true));
                    t::field(ui, "Clipping fraction", "Share of the darkest pixels clipped to black first", Slider::new(&mut m.clip_fraction, 0.0..=0.01));
                    t::field(ui, "Background range low", "Pixels between low and high are measured as sky", Slider::new(&mut m.bg_low, 0.0..=0.5));
                    t::field(ui, "Background range high", "Pixels between low and high are measured as sky", Slider::new(&mut m.bg_high, 0.001..=1.0).logarithmic(true));
                    m.bg_low = m.bg_low.min(m.bg_high * 0.99);
                    let names = [(MaskType::Intensity, "Intensity (channel mean)"), (MaskType::Value, "Value (brightest channel)")];
                    t::combo(ui, "ms_mask", "Mask type", "How each pass's protection mask is made from the image", names.iter().find(|n| n.0 == m.mask_type).map_or("", |n| n.1), |ui| {
                        for (k, n) in names { ui.selectable_value(&mut m.mask_type, k, n); }
                    });
                    ui.checkbox(&mut self.ms_roi, "Use blue box as background reference");
                    if self.ms_roi { self.select_toggle(ui, SelTarget::Background, &format!("blue box: {}", rect_text(self.sel_bg))); }
                });
                needs_linear(ui);
                if t::primary(ui, lin && (!self.ms_roi || self.sel_bg.is_some()), "Apply masked stretch").clicked() {
                    let roi = self.sel_bg.filter(|_| self.ms_roi).map(|r| self.frect(r));
                    self.apply_async(Op::MaskedStretch { p: self.ms, roi });
                }
            }),
            _ => t::card(ui, "Adaptive stretch", "AdaptiveStretch", "A curve built from the image itself: contrast goes where there is real detail, not noise. No clipping. One curve for all channels: run Neutral sky (Colour step) first, or a sky tint is amplified.", |ui| {
                ui.checkbox(&mut self.as_auto, "Noise threshold from the image").on_hover_text(format!("{} × the measured pixel noise. Off: set it by hand (1.00 × 10⁻³ is too dark on most stacks)", darkfield::ops::AS_AUTO_K));
                if !self.as_auto {
                    t::field(ui, "Noise threshold coefficient", "Differences below coefficient × 10^exponent count as noise. Lower = stronger stretch", Slider::new(&mut self.as_coef, 1.0..=9.99));
                    ui.horizontal(|ui| {
                        ui.label(t::label("× 10^", 12.5, t::TEXT2));
                        ui.add(egui::DragValue::new(&mut self.as_exp).range(-8..=-1));
                        ui.label(t::label(format!("= {:.2e}", self.as_coef * 10f64.powi(self.as_exp)), 12.5, t::TEXT2));
                    });
                }
                t::advanced(ui, "adv_as", |ui| {
                    let mut on = self.as_p.protection.is_some();
                    if ui.checkbox(&mut on, "Contrast protection").on_hover_text("Limit the steepest part of the curve").changed() { self.as_p.protection = on.then_some(0.01); }
                    if let Some(pr) = &mut self.as_p.protection { t::field(ui, "Protection", "Higher = less limiting", Slider::new(pr, 0.0001..=1.0).logarithmic(true)); }
                    t::field(ui, "Max curve points", "Resolution of the curve", Slider::new(&mut self.as_p.max_points, 1000..=1_000_000).logarithmic(true));
                    ui.checkbox(&mut self.as_roi, "Statistics from the blue box only").on_hover_text("Build the curve from the blue box (ignored if smaller than 16×16)");
                    if self.as_roi { self.select_toggle(ui, SelTarget::Background, &format!("blue box: {}", rect_text(self.sel_bg))); }
                });
                needs_linear(ui);
                if t::primary(ui, lin && (!self.as_roi || self.sel_bg.is_some()), "Apply adaptive stretch").clicked() {
                    let roi = self.sel_bg.filter(|_| self.as_roi).map(|r| self.frect(r));
                    let threshold = (!self.as_auto).then(|| self.as_coef * 10f64.powi(self.as_exp));
                    self.apply_async(Op::AdaptiveStretch { threshold, p: self.as_p, roi });
                }
                if let Some(c) = self.as_curve.clone() {
                    ui.label(t::label("Last adaptive curve", 12.5, t::TEXT2));
                    curve_plot(ui, &c, 120.0);
                    if t::secondary(ui, true, "Open in Curves").on_hover_text("Copy this curve into the Curves tool (undo the stretch first to reapply it, or edit it)").clicked() {
                        self.curve_pts = c.into_iter().filter(|p| p.0 > 0.0 && p.0 < 1.0).collect();
                        self.stretch_method = 3;
                    }
                }
            }),
        }
    }

    /// GHS live plot: the image histogram (data, √ height) under the curve; SP/LP/HP markers drag on the plot.
    fn ghs_plot(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 160.0), egui::Sense::click_and_drag());
        let p = ui.painter_at(rect);
        p.rect(rect, 3, t::CANVAS, egui::Stroke::new(1.0, t::BORDER2), egui::StrokeKind::Inside);
        let max = self.hist.iter().copied().max().unwrap_or(1).max(1) as f32;
        let n = self.hist.len().max(1) as f32;
        for (i, &c) in self.hist.iter().enumerate() {
            let x = rect.left() + (i as f32 + 0.5) / n * rect.width();
            p.line_segment([egui::pos2(x, rect.bottom()), egui::pos2(x, rect.bottom() - (c as f32 / max).sqrt() * rect.height())], (rect.width() / n + 0.5, t::BORDER2));
        }
        let to = |x: f32, y: f32| egui::pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
        p.line_segment([to(0.0, 0.0), to(1.0, 1.0)], (1.0, t::BORDER));
        let g = self.ghs;
        let pts: Vec<egui::Pos2> = stretch::ghs_curve_points(&g, 256).into_iter().map(|(x, y)| to(x, y)).collect();
        p.add(egui::Shape::line(pts, (1.5, t::ACCENT_TEXT)));
        for (v, c, n) in [(g.lp, t::WEAK, "LP"), (g.sp, t::STRONG, "SP"), (g.hp, t::WEAK, "HP")] {
            let x = rect.left() + v as f32 * rect.width();
            p.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], (1.0, c));
            p.text(egui::pos2(x + 2.0, rect.top() + 2.0), egui::Align2::LEFT_TOP, n, egui::FontId::proportional(10.0), c);
        }
        // drag the nearest marker (within 8 px) to the pointer
        if resp.dragged() || resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let v = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
                let d = |m: f64| ((m - v).abs() * rect.width() as f64) as f32;
                let g = &mut self.ghs;
                let k = [(0, d(g.lp)), (1, d(g.sp)), (2, d(g.hp))].into_iter().filter(|e| e.1 <= 8.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|e| e.0);
                // the marker grabbed at drag start (or none) stays the one dragged
                let k = if resp.drag_started() || resp.clicked() {
                    ui.memory_mut(|m| match k { Some(k) => { m.data.insert_temp(resp.id, k); } None => m.data.remove::<usize>(resp.id) });
                    k
                } else { ui.memory(|m| m.data.get_temp::<usize>(resp.id)) };
                if let Some(k) = k {
                    match k { 0 => g.lp = v.min(g.sp), 1 => { g.sp = v; g.lp = g.lp.min(v); g.hp = g.hp.max(v); } _ => g.hp = v.max(g.sp) }
                }
            }
        }
        resp.on_hover_text("GHS curve over the image histogram. Drag SP, LP or HP");
    }

    /// Finish: LocalFuzzyHistogramHyperbolization (non-linear only).
    fn lfhh_ui(&mut self, ui: &mut Ui, has: bool) {
        let ok = has && self.stretched();
        t::card(ui, "Fuzzy local contrast", "LocalFuzzyHistogramHyperbolization", "Strong local contrast for nebula structure. Reduce noise first; protect stars.", |ui| {
            t::field(ui, "Strength (β)", "Higher = stronger contrast", Slider::new(&mut self.lfhh.beta, 1.0..=1.6));
            ui.checkbox(&mut self.lfhh_stars, "Protect stars (use star mask)").on_hover_text("Leave stars unchanged (an automatic star mask)");
            t::advanced(ui, "adv_lfhh", |ui| {
                let l = &mut self.lfhh;
                t::field(ui, "Grid", "The image is cut into grid × grid segments, each with its own curve", Slider::new(&mut l.grid, 5..=25));
                let mut cl = l.cluster.is_some();
                if ui.checkbox(&mut cl, "Clustering").on_hover_text("Even out neighbouring segments with similar ranges").changed() { l.cluster = cl.then_some(0.05); }
                if let Some(c) = &mut l.cluster { t::field(ui, "Clustering threshold", "Neighbours closer than this are merged", Slider::new(c, 0.05..=0.15)); }
                t::field(ui, "Lower bound (glb)", "Darkest level a segment's range can start at", Slider::new(&mut l.glb, 0.0..=0.6));
                t::field(ui, "Upper bound (lub)", "Brightest level a segment's range can end at", Slider::new(&mut l.lub, 0.4..=1.0));
                l.glb = l.glb.min(l.lub - 0.01);
                ui.checkbox(&mut l.local_beta, "Local β (from each segment's brightness)");
                let mode = match l.membership { Membership::Linear => 0, Membership::Sigmoid { .. } => 1, Membership::Gauss { .. } => 2, Membership::NormGauss { .. } => 3 };
                let names = ["Linear", "Sigmoid", "Gaussian", "Normalised Gaussian"];
                t::combo(ui, "lfhh_mf", "Membership function", "How grey levels map into the fuzzy set", names[mode], |ui| {
                    if ui.selectable_label(mode == 0, names[0]).clicked() { l.membership = Membership::Linear; }
                    if ui.selectable_label(mode == 1, names[1]).clicked() { l.membership = Membership::Sigmoid { x0: 0.5, gamma: 10.0 }; }
                    if ui.selectable_label(mode == 2, names[2]).clicked() { l.membership = Membership::Gauss { sigma: 0.3 }; }
                    if ui.selectable_label(mode == 3, names[3]).clicked() { l.membership = Membership::NormGauss { sigma: 0.3 }; }
                });
                match &mut l.membership {
                    Membership::Sigmoid { x0, gamma } => { t::field(ui, "x0", "Sigmoid centre", Slider::new(x0, 0.0..=1.0)); t::field(ui, "γ", "Sigmoid steepness", Slider::new(gamma, 1.0..=30.0)); }
                    Membership::Gauss { sigma } | Membership::NormGauss { sigma } => { t::field(ui, "σ", "Gaussian width", Slider::new(sigma, 0.05..=1.0)); }
                    Membership::Linear => {}
                }
                let mut tm = l.target_median.is_some();
                if ui.checkbox(&mut tm, "Final brightness").on_hover_text("Bring the median back to a target level").changed() { l.target_median = tm.then_some(0.23); }
                if let Some(t_) = &mut l.target_median { t::field(ui, "Target median", "Median after the final histogram transform", Slider::new(t_, 0.05..=0.6)); }
            });
            if has && !ok { ui.label(t::label("Stretch first: this tool works on the stretched image.", 12.5, t::WARN)); }
            if t::primary(ui, ok, "Enhance").clicked() { self.apply_async(Op::Lfhh { p: self.lfhh, protect_stars: self.lfhh_stars }); }
        });
    }

    /// Finish: burn a text label (and optional leader) into the image (Annotation, #44).
    fn text_ui(&mut self, ui: &mut Ui, has: bool) {
        t::card(ui, "Add text", "Annotation", "Burns a label (title, signature, pointer) into the pixels. Undo removes it.", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.txt).hint_text("Rosette Nebula").desired_width(f32::INFINITY));
            ui.checkbox(&mut self.txt_leader, "Leader line").on_hover_text("After placing the text, click once more where the line points");
            t::advanced(ui, "adv_txt", |ui| {
                t::field(ui, "Size (% of image height)", "Text height relative to the image, so it reads the same on any image size", Slider::new(&mut self.txt_size, 0.5..=15.0).logarithmic(true));
                t::row(ui, "Colour", |ui| {
                    ui.color_edit_button_srgba(&mut self.txt_col);
                });
                ui.checkbox(&mut self.txt_shadow, "Shadow").on_hover_text("A 1-px dark shadow so the text reads on bright areas");
            });
            let picking = matches!(self.pick, Some(Pick::TextAt | Pick::TextLeader));
            let label = if picking { "Click on the image… (click here to cancel)" } else { "Place text" };
            if t::primary(ui, has && (!self.txt.trim().is_empty() || picking), label).on_hover_text("Then click on the image: the text's top-left corner goes there").clicked() {
                self.pick = if picking { None } else { Some(Pick::TextAt) };
                self.txt_at = None;
            }
        });
    }

    /// A single click on the preview while a pick is pending (`p` in image pixels).
    pub(crate) fn handle_pick(&mut self, pk: Pick, p: (f32, f32)) {
        let Some(img) = &self.image else { return };
        let (w, h) = (img.width as f32, img.height as f32);
        match pk {
            Pick::GhsSp => {
                let (x, y) = ((p.0 as usize).min(img.width - 1), (p.1 as usize).min(img.height - 1));
                let lum = img.luminance();
                let v: Vec<f32> = (y.saturating_sub(2)..(y + 3).min(img.height)).flat_map(|yy| (x.saturating_sub(2)..(x + 3).min(img.width)).map(move |xx| (xx, yy)))
                    .map(|(xx, yy)| lum[yy * img.width + xx]).collect();
                let m = darkfield::median(&v);
                if m.is_finite() { self.ghs.sp = (m as f64).clamp(0.0, 1.0); self.ghs.lp = self.ghs.lp.min(self.ghs.sp); self.ghs.hp = self.ghs.hp.max(self.ghs.sp); }
                self.pick = None;
            }
            Pick::TextAt if self.txt_leader => { self.txt_at = Some(p); self.pick = Some(Pick::TextLeader); }
            Pick::TextAt | Pick::TextLeader => {
                let at = if pk == Pick::TextAt { p } else { self.txt_at.unwrap_or(p) };
                let leader = (pk == Pick::TextLeader).then_some((p.0 / w, p.1 / h));
                let c = self.txt_col.to_srgba_unmultiplied();
                // control characters are dropped (one-line text form; the renderer skips them anyway)
                let text: String = self.txt.chars().filter(|c| !c.is_control()).collect();
                self.apply_async(Op::Text { text, at: (at.0 / w, at.1 / h), leader, size: (self.txt_size / 100.0 * h).max(4.0), rgba: c, shadow: self.txt_shadow });
                self.pick = None;
                self.txt_at = None;
            }
        }
    }

    fn curves_ui(&mut self, ui: &mut Ui, has: bool) {
        t::card(ui, "Curves", "CurvesTransformation", "Click to add a point; a new point near an old one replaces it.", |ui| {
            let sz = ui.available_width().min(290.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(sz, sz), egui::Sense::click());
            let p = ui.painter();
            p.rect(rect, 3, t::CANVAS, egui::Stroke::new(1.0, t::BORDER2), egui::StrokeKind::Inside);
            for k in 1..4 {
                let f = k as f32 / 4.0;
                p.line_segment([egui::pos2(rect.left() + f * rect.width(), rect.top()), egui::pos2(rect.left() + f * rect.width(), rect.bottom())], (1.0, t::BORDER));
                p.line_segment([egui::pos2(rect.left(), rect.top() + f * rect.height()), egui::pos2(rect.right(), rect.top() + f * rect.height())], (1.0, t::BORDER));
            }
            let curve = Curve::new(&self.curve_pts);
            let to_screen = |x: f32, y: f32| egui::pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
            let line: Vec<egui::Pos2> = (0..=64).map(|i| { let x = i as f32 / 64.0; to_screen(x, curve.eval(x)) }).collect();
            p.add(egui::Shape::line(line, (1.5, t::ACCENT_TEXT)));
            for &(x, y) in &self.curve_pts { p.circle_filled(to_screen(x, y), 3.5, t::STRONG); }
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let x = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                    let y = ((rect.bottom() - pos.y) / rect.height()).clamp(0.0, 1.0);
                    self.curve_pts.retain(|q| (q.0 - x).abs() > 0.03);
                    self.curve_pts.push((x, y));
                }
            }
            if t::secondary(ui, true, "Reset").clicked() { self.curve_pts.clear(); }
            if t::primary(ui, has, "Apply curves").clicked() {
                self.apply_async(Op::Curves { points: self.curve_pts.clone() });
                self.curve_pts.clear();
            }
        });
    }

    // ---------------------------------------------------------------- 6 Finish
    fn star_params_ui(&mut self, ui: &mut Ui) {
        let s = &mut self.starp;
        t::field(ui, "Detection threshold (σ)", "How far above the local background a star must be. Lower finds fainter stars", Slider::new(&mut s.threshold, 1.0..=20.0));
        t::field(ui, "Largest star scale (px)", "Background scale (px). Must be larger than the radius of the biggest stars to include", Slider::new(&mut s.scale, 2.0..=32.0));
        t::field(ui, "Nebula rejection", "Higher keeps diffuse nebulosity out of the star mask", Slider::new(&mut s.nebula_reject, 0.0..=1.0));
        t::field(ui, "Grow (px)", "Widen each star's mask by this many pixels to cover halos", Slider::new(&mut s.grow, 0..=8));
        t::field(ui, "Soften (px)", "Feather the mask edges so the change blends in", Slider::new(&mut s.soften, 0.0..=6.0));
    }

    fn finish_step(&mut self, ui: &mut Ui, has: bool) {
        self.noise_ui(ui, has);
        self.contrast_ui(ui, has);
        self.lfhh_ui(ui, has);
        self.magenta_ui(ui, has);
        t::card(ui, "Shrink stars", "MorphologicalTransformation (star reduction)", "Shrinks stars inside a star mask so the nebula stands out. Use on stretched data.", |ui| {
            t::field(ui, "Amount", "Blend between original (0) and fully reduced (1)", Slider::new(&mut self.sr_amount, 0.0..=1.0));
            t::advanced(ui, "adv_sr", |ui| {
                t::field(ui, "Iterations", "Passes of the minimum filter. More = smaller stars", Slider::new(&mut self.sr_iter, 1..=6));
                ui.label(t::label("Star mask settings", 13.0, t::STRONG));
                self.star_params_ui(ui);
                t::hint(ui, "To recombine a separate stars image instead, use the PixelMath \"screen stars\" preset below.");
            });
            if t::primary(ui, has, "Reduce stars").clicked() {
                // its own star mask; the active mask is not applied on top (Op::maskable)
                self.apply_async(Op::StarReduction { star: self.starp, iterations: self.sr_iter, amount: self.sr_amount });
            }
        });
        self.mask_ui(ui, has);
        self.pixelmath_ui(ui, has);
        self.text_ui(ui, has);
        self.export_card(ui, has);
    }

    /// A shareable copy (JPEG/PNG/TIFF); the working image is unchanged. Runs on a worker.
    fn export_card(&mut self, ui: &mut Ui, has: bool) {
        const FMT: [(&str, &str); 3] = [("JPEG (web)", "jpg"), ("PNG (lossless)", "png"), ("TIFF (print)", "tif")];
        // the screen stretch only matters while the data is linear and the preview is auto-stretched
        let linear = !self.stretched();
        let can_stretch = linear && self.auto_stf;
        let obj = self.image.as_ref().and_then(|i| i.keyword("OBJECT")).unwrap_or("").to_string();
        t::card(ui, "Export for sharing", "File > Save As (JPEG/PNG/TIFF)", "Writes a copy for the web or print. Your working image is not changed.", |ui| {
            let e = &mut self.export;
            t::combo(ui, "exp_fmt", "Format", "JPEG for the web and social media; PNG lossless; TIFF for print and other editors", FMT[e.fmt].0, |ui| {
                for (i, (n, _)) in FMT.iter().enumerate() { ui.selectable_value(&mut e.fmt, i, *n); }
            });
            if linear { t::hint(ui, "Linear data exported as-is looks black. Leave 'Apply screen stretch' on, or stretch first (step 5)."); }
            t::advanced(ui, "adv_exp", |ui| {
                match e.fmt {
                    0 => { t::field(ui, "JPEG quality", "Higher = larger file, fewer artefacts. 90 suits the web", Slider::new(&mut e.quality, 1..=100)); }
                    1 => { ui.checkbox(&mut e.png16, "16-bit PNG").on_hover_text("More tonal steps for further editing; larger file, and some viewers show 8-bit only"); }
                    _ => {
                        t::combo(ui, "exp_tdepth", "TIFF depth", "16-bit suits print and editors; 32-bit float keeps every value", ["8-bit", "16-bit", "32-bit float"][e.tiff_depth], |ui| {
                            for (i, n) in ["8-bit", "16-bit", "32-bit float"].iter().enumerate() { ui.selectable_value(&mut e.tiff_depth, i, *n); }
                        });
                        use darkfield::raster::TiffCompression as Tc;
                        let cn = |c: Tc| match c { Tc::Deflate => "Deflate (default)", Tc::Lzw => "LZW", Tc::None => "None" };
                        t::combo(ui, "exp_tcomp", "TIFF compression", "Lossless in every case. Deflate is fastest and smallest on astro data", cn(e.tiff_comp), |ui| {
                            for c in [Tc::Deflate, Tc::Lzw, Tc::None] { ui.selectable_value(&mut e.tiff_comp, c, cn(c)); }
                        });
                        ui.checkbox(&mut e.big_tiff, "BigTIFF").on_hover_text("For files over 4 GB (chosen automatically when needed). Some programs can't read BigTIFF");
                    }
                }
                ui.add_enabled_ui(can_stretch, |ui| {
                    // reads off while disabled (nothing to apply); the stored choice comes back when it applies again
                    let mut off = false;
                    ui.checkbox(if can_stretch { &mut e.stretch } else { &mut off }, "Apply screen stretch").on_hover_text("Bake the screen preview's stretch into the file, so it looks as on screen")
                        .on_disabled_hover_text("Only for linear data shown with the screen stretch on");
                });
                ui.checkbox(&mut e.meta, "Embed metadata (EXIF/XMP)").on_hover_text("Title, author, copyright, exposure and the FITS keywords");
                ui.add_enabled_ui(e.meta, |ui| {
                    ui.label(t::label("Title", 12.5, t::TEXT2));
                    ui.add(egui::TextEdit::singleline(&mut e.title).hint_text(if obj.is_empty() { "(none)".into() } else { obj }).desired_width(f32::INFINITY));
                    ui.label(t::label("Artist", 12.5, t::TEXT2));
                    ui.add(egui::TextEdit::singleline(&mut e.artist).desired_width(f32::INFINITY));
                    ui.label(t::label("Copyright", 12.5, t::TEXT2));
                    ui.add(egui::TextEdit::singleline(&mut e.copyright).hint_text("© 2026 Your Name").desired_width(f32::INFINITY));
                });
            });
            if t::primary(ui, has, "Export…").clicked() { self.export_now(FMT[self.export.fmt].1, can_stretch); }
        });
    }

    /// "Choose all masters": sort each file into its filter slot.
    pub(crate) fn assign_masters(&mut self, ps: Vec<PathBuf>) {
        for p in ps {
            // FILTER keyword first; the file name only when the header has none or it isn't recognised.
            // 0–3 R, G, B, Ha; 4 OIII, 5 SII, 6 L
            let classify = |text: &str| -> Option<usize> {
                let t = text.to_lowercase().replace('α', "a");
                let has = |w: &[&str]| t.split(|c: char| !c.is_alphanumeric()).any(|x| w.contains(&x));
                if has(&["ha", "halpha", "h"]) { Some(3) } else if has(&["oiii", "o3"]) { Some(4) } else if has(&["sii", "s2"]) { Some(5) }
                else if has(&["l", "lum", "luminance"]) { Some(6) } else if has(&["red", "r"]) { Some(0) } else if has(&["green", "g"]) { Some(1) } else if has(&["blue", "b"]) { Some(2) } else { None }
            };
            let f = io::load_header(&p).ok().and_then(|h| h.keyword("FILTER").map(str::to_string)).unwrap_or_default();
            let Some(slot) = classify(&f).or_else(|| classify(&p.file_name().unwrap_or_default().to_string_lossy())) else {
                self.log.push(format!("{}: filter not recognised; pick it per slot", p.display())); continue
            };
            match slot {
                // Ha fills both the RGB+Ha and the narrowband row
                3 => { self.cc_paths[3] = Some(p.clone()); self.nb_paths[0] = Some(p); }
                4 | 5 => self.nb_paths[slot - 3] = Some(p),
                6 => self.lrgb_l = Some(p),
                _ => {
                    if let Some(old) = &self.cc_paths[slot] { self.log.push(format!("{} replaces {} as {}", p.display(), old.display(), SLOT[slot])); }
                    self.cc_paths[slot] = Some(p);
                }
            }
        }
    }

    /// PixelMath "Add images": each file becomes an operand named after it.
    pub(crate) fn add_pm_images(&mut self, ps: Vec<PathBuf>) {
        for p in ps {
            match io::load(&p) {
                Ok(img) => {
                    let name = operand_name(&p, self.pm_ops.iter().map(|(n, ..)| n.as_str()));
                    self.log.push(format!("operand {name} = {}", p.display()));
                    self.pm_ops.push((name, p, img));
                }
                Err(e) => self.log.push(format!("load failed: {e}")),
            }
        }
    }

    pub(crate) fn extract_channels(&mut self, dir: PathBuf) {
        let Some(img) = self.image.clone() else { return };
        let cs = CS[self.ce_space].0;
        let stem = self.open_path.as_ref().and_then(|p| p.file_stem()).map_or("image".into(), |s| s.to_string_lossy().into_owned());
        self.task_async("extract channels", move |_| {
            let mut lines = vec![];
            for (suf, im) in darkfield::narrowband::extract_channels(&img, cs)? {
                let p = dir.join(format!("{stem}{suf}.xisf"));
                io::write_xisf(&im, &p)?;
                lines.push(format!("extracted {}", p.display()));
            }
            Ok(lines)
        });
    }

    pub(crate) fn extract_ser(&mut self, dir: PathBuf, r: std::ops::Range<usize>) {
        let Some(src) = self.open_path.clone() else { return };
        self.task_async("extract SER frames", move |p| {
            let out = darkfield::ser::extract_frames(&src, &dir, r, p)?;
            Ok(vec![format!("extracted {} SER frames to {}", out.len(), dir.display())])
        });
    }

    fn export_now(&mut self, ext: &'static str, can_stretch: bool) {
        if self.image.is_none() { return };
        let stem = self.open_path.as_ref().and_then(|p| p.file_stem()).map_or("image".into(), |s| s.to_string_lossy().into_owned());
        let name = match ext { "jpg" => "JPEG", "png" => "PNG", _ => "TIFF" };
        self.dialog(crate::Dlg::Export(ext, can_stretch), crate::DlgKind::Save(name, ext, format!("{stem}.{ext}")));
    }

    pub(crate) fn export_to(&mut self, path: PathBuf, ext: &str, can_stretch: bool) {
        use darkfield::raster::{self, Depth, ExportOptions, Metadata};
        let (Some(img), Some(path)) = (&self.image, crate::dedup_ext(path, ext)) else { return };
        let e = &self.export;
        let depth = match (e.fmt, e.png16, e.tiff_depth) { (1, true, _) | (2, _, 1) => Depth::U16, (2, _, 2) => Depth::F32, _ => Depth::U8 };
        let metadata = e.meta.then(|| {
            let mut m = Metadata::from_image(img);
            // the title is XMP dc:title, which the writer takes from OBJECT
            if !e.title.trim().is_empty() { m.keywords.retain(|(k, _)| k != "OBJECT"); m.keywords.push(("OBJECT".into(), e.title.trim().into())); }
            let s = |v: &str| (!v.trim().is_empty()).then(|| v.trim().to_string());
            (m.artist, m.copyright) = (s(&e.artist), s(&e.copyright));
            m
        });
        // the same curves as the screen preview (refresh_texture), so the file looks like the screen
        let stretch = (can_stretch && e.stretch).then(|| process::auto_stretch(img));
        let o = ExportOptions { depth, jpeg_quality: e.quality, tiff_compression: e.tiff_comp, big_tiff: e.big_tiff, stretch, metadata, icc: None };
        let (img, fmt) = (img.clone(), e.fmt);
        self.task_async("export", move |_| {
            match fmt { 0 => raster::write_jpeg(&img, &path, &o), 1 => raster::write_png(&img, &path, &o), _ => raster::write_tiff(&img, &path, &o) }?;
            Ok(vec![format!("exported {}{}", path.display(), if o.stretch.is_some() { " (screen stretch applied)" } else { "" })])
        });
    }

    /// P01: local contrast, highlight compression and sharpening. Non-linear tools: disabled until the image is stretched.
    fn contrast_ui(&mut self, ui: &mut Ui, has: bool) {
        let ok = has && self.stretched();
        let linear_hint = |ui: &mut Ui| if has && !ok { ui.label(t::label("Stretch first: these tools work on the stretched image.", 12.5, t::WARN)); };
        t::card(ui, "Bring out faint structure", "LocalHistogramEqualization", "Lifts faint nebula and galaxy detail by evening out contrast locally.", |ui| {
            t::field(ui, "Strength", "Blend with the original: 0 = off, 1 = fully equalised", Slider::new(&mut self.lhe.amount, 0.0..=1.0));
            t::hint(ui, "The default is gentle so the sky grain isn't amplified. For more, first limit it to the nebula or galaxy with a range mask (Protect parts of the image), and protect stars with an inverted star mask, to stop halos.");
            t::advanced(ui, "adv_lhe", |ui| {
                t::field(ui, "Kernel radius (px)", "Size of the neighbourhood whose contrast is evened out. Match it to the structures you want to bring out", Slider::new(&mut self.lhe.radius, 16..=256).logarithmic(true));
                t::field(ui, "Contrast limit", "Maximum contrast boost. Higher is stronger but noisier (1.7 works well on nebulae)", Slider::new(&mut self.lhe.slope_limit, 1.0..=4.0));
                t::combo(ui, "lhe_bits", "Histogram resolution", "More bits = finer tonal steps, slower", format!("{}-bit", self.lhe.bins_bits), |ui| {
                    for b in [8u8, 10, 12] { ui.selectable_value(&mut self.lhe.bins_bits, b, format!("{b}-bit")); }
                });
                ui.checkbox(&mut self.lhe.circular, "Circular kernel").on_hover_text("Round neighbourhood (smoother); off = square");
            });
            linear_hint(ui);
            if t::primary(ui, ok && self.lhe.amount > 0.0, "Enhance contrast").on_hover_text("Takes a few seconds on a large image").clicked() { self.apply_async(Op::LocalContrast(self.lhe)); }
        });
        t::card(ui, "Tame bright cores", "HDRMultiscaleTransform", "Compresses the brightest large structures (galaxy cores, nebula centres) so their inner detail shows.", |ui| {
            t::field(ui, "Detail size", "Wavelet layers: bigger = compress larger structures; smaller detail is kept", Slider::new(&mut self.hdr.layers, 4..=8));
            t::hint(ui, "For bright galaxy cores and nebula centres (M42, M101). Run before final saturation. Gentle: only the brightest 10 % of the large-scale light is compressed.");
            t::advanced(ui, "adv_hdr", |ui| {
                t::field(ui, "Iterations", "Repeat the compression", Slider::new(&mut self.hdr.iterations, 1..=6));
                ui.checkbox(&mut self.hdr.inverted, "Inverted").on_hover_text("Every other iteration works on the inverted image, so dark structures are treated too (no effect at 1 iteration)");
                t::field(ui, "Overdrive", "Extra compression on top of the default", Slider::new(&mut self.hdr.overdrive, 0.0..=1.0));
                ui.checkbox(&mut self.hdr.lightness_mask, "Lightness mask").on_hover_text("Change bright areas most and leave the sky alone; prevents ringing (on by default)");
                ui.checkbox(&mut self.hdr.to_lightness, "Colour images: lightness only").on_hover_text("Work on CIE L* so colours are kept; off = each channel");
                let mode = match self.hdr.midtones { contrast::Midtones::None => 0, contrast::Midtones::Auto => 1, contrast::Midtones::Manual(_) => 2 };
                let names = ["None", "Automatic (keep brightness)", "Manual"];
                t::combo(ui, "hdr_mid", "Midtones", "Automatic restores the overall brightness after compression", names[mode], |ui| {
                    if ui.selectable_label(mode == 0, names[0]).clicked() { self.hdr.midtones = contrast::Midtones::None; }
                    if ui.selectable_label(mode == 1, names[1]).clicked() { self.hdr.midtones = contrast::Midtones::Auto; }
                    if ui.selectable_label(mode == 2, names[2]).clicked() { self.hdr.midtones = contrast::Midtones::Manual(self.hdr_mid); }
                });
                if mode == 2 && t::field(ui, "Midtones balance", "Below 0.5 brightens, above darkens", Slider::new(&mut self.hdr_mid, 0.01..=0.99)).changed() {
                    self.hdr.midtones = contrast::Midtones::Manual(self.hdr_mid);
                }
            });
            linear_hint(ui);
            if t::primary(ui, ok, "Compress highlights").clicked() { self.apply_async(Op::Hdrmt(self.hdr)); }
        });
        t::card(ui, "Sharpen", "UnsharpMask", "Final crispness for fine detail.", |ui| {
            t::field(ui, "Amount", "How strong. 0.3 is gentle; above 0.7 halos appear around stars", Slider::new(&mut self.usm.amount, 0.0..=0.95));
            t::hint(ui, "Linear sharpening can ring around stars; use a star mask (inverted), or Sharpen stars (Deconvolution) on linear data.");
            t::advanced(ui, "adv_usm", |ui| {
                t::field(ui, "Radius σ (px)", "Size of the detail being sharpened", Slider::new(&mut self.usm.sigma, 0.5..=10.0));
                ui.checkbox(&mut self.usm.luminance, "Colour images: lightness only").on_hover_text("Sharpen CIE L* so colours don't fringe; off = each channel");
            });
            linear_hint(ui);
            if t::primary(ui, ok && self.usm.amount > 0.0, "Sharpen").clicked() { self.apply_async(Op::UnsharpMask(self.usm)); }
        });
    }

    fn noise_ui(&mut self, ui: &mut Ui, has: bool) {
        t::card(ui, "Reduce noise", "MultiscaleLinearTransform / MultiscaleTGVDenoise / MultiscaleMedianTransform", "Smooths grain in the sky while keeping stars and nebula detail. Works best on linear data, before stretching.", |ui| {
            ui.horizontal(|ui| {
                for (i, (n, tip)) in [("Multiscale", "Wavelet layers: fast and predictable; 0.5 removes about half the grain at each scale"),
                    ("TGV", "Total generalized variation: the cleanest sky with stars and edges kept. Slower (20–40 s on 16 MP); use on linear data"),
                    ("Median", "Median layers: removes speckles and hot-pixel grain without dark rings around stars"),
                    ("MURE", "Mono camera stacks: models the camera's photon and read noise exactly. Needs the camera gain and read noise")].iter().enumerate() {
                    if t::pill(ui, self.nr_method == i, n).on_hover_text(*tip).clicked() { self.nr_method = i; }
                }
            });
            if self.nr_method == 1 { return self.tgv_ui(ui, has); }
            if self.nr_method == 3 { return self.mure_ui(ui, has); }
            if self.nr_method == 2 {
                t::field(ui, "Strength", "0 = off. How much of the grain below each layer's threshold is removed", Slider::new(&mut self.nr_strength, 0.0..=1.0));
                if t::primary(ui, has && self.nr_strength > 0.0, "Reduce noise").clicked() { self.apply_async(Op::MedianNr { strength: self.nr_strength }); }
                return;
            }
            let r = t::field(ui, "Strength", "0 = off. Higher removes more grain but can look plasticky", Slider::new(&mut self.nr_strength, 0.0..=1.0));
            if r.changed() && !self.nr_custom { self.nr = denoise::Params::preset(self.nr_strength); }
            t::advanced(ui, "adv_nr", |ui| {
                ui.checkbox(&mut self.nr_mask, "Protect bright areas (linear mask)").on_hover_text("Denoise faint sky fully, bright stars and nebula less. Off = same strength everywhere");
                ui.add_enabled_ui(self.nr_mask, |ui| {
                    t::field(ui, "Mask amplification", "Higher protects more of the image (100 is a good starting point)", Slider::new(&mut self.nr_lmask.amplification, 1.0..=500.0).logarithmic(true));
                    t::field(ui, "Mask smoothness (px)", "Blur of the mask so it follows structures, not single pixels", Slider::new(&mut self.nr_lmask.smoothness, 0.0..=5.0));
                    ui.checkbox(&mut self.nr_lmask.inverted, "Inverted (protect bright; leave on for normal images)");
                });
                ui.separator();
                if ui.checkbox(&mut self.nr_custom, "Customize layers").on_hover_text("Edit each wavelet layer; the Strength slider then no longer changes them").changed() && !self.nr_custom {
                    self.nr = denoise::Params::preset(self.nr_strength);
                }
                ui.add_enabled_ui(self.nr_custom, |ui| {
                    ui.spacing_mut().interact_size.x = 34.0; // compact number boxes so the table fits the 360 px panel
                    egui::Grid::new("nr_layers").num_columns(6).spacing(vec2(6.0, 4.0)).show(ui, |ui| {
                        for h in ["Scale", "NR", "σ", "Amount", "Iter", "Bias"] { ui.label(t::label(h, 11.5, t::WEAK)); }
                        ui.end_row();
                        for (j, l) in self.nr.layers.iter_mut().enumerate() {
                            ui.checkbox(&mut l.enabled, format!("{} px", 1 << j)).on_hover_text("Untick to remove this scale entirely (blurs)");
                            ui.checkbox(&mut l.nr, "").on_hover_text("Noise reduction on this scale");
                            ui.add(egui::DragValue::new(&mut l.threshold).range(0.0..=20.0).speed(0.05)).on_hover_text("Coefficients below this many noise σ are removed (soft threshold)");
                            ui.add(egui::DragValue::new(&mut l.amount).range(0.0..=1.0).speed(0.01)).on_hover_text("1 = remove fully, less keeps some grain");
                            ui.add(egui::DragValue::new(&mut l.iterations).range(1..=10)).on_hover_text("Repeat with a re-measured noise level");
                            ui.add(egui::DragValue::new(&mut l.bias).range(-1.0..=1.0).speed(0.005)).on_hover_text("Boost (+) or soften (−) this scale. 0.1 doubles it");
                            ui.end_row();
                        }
                    });
                    ui.horizontal(|ui| {
                        if t::secondary(ui, self.nr.layers.len() < 8, "Add layer").clicked() { self.nr.layers.push(denoise::Layer::default()); }
                        if t::secondary(ui, self.nr.layers.len() > 1, "Remove layer").clicked() { self.nr.layers.pop(); }
                    });
                });
            });
            if t::primary(ui, has && self.nr_strength > 0.0 || has && self.nr_custom, "Reduce noise").clicked() {
                let mut p = if self.nr_custom { self.nr.clone() } else { denoise::Params::preset(self.nr_strength) };
                p.linear_mask = self.nr_mask.then_some(self.nr_lmask);
                self.apply_async(Op::NoiseReduction(p));
            }
        });
    }

    /// TGV denoise controls (P07a). Strength is capped at 0.75: our strength 1 is about 3x PixInsight's (oracle T1).
    fn tgv_ui(&mut self, ui: &mut Ui, has: bool) {
        let p = &mut self.nr_tgv;
        t::field(ui, "Strength", "How strongly grain is smoothed. 0.5 suits most stacks; push higher only for very noisy data", Slider::new(&mut p.strength, 0.0..=0.75));
        t::field(ui, "Colour noise", "Smoothing of colour blotches relative to brightness noise. 0 leaves colour almost untouched", Slider::new(&mut p.chrominance, 0.0..=1.0));
        t::advanced(ui, "adv_tgv", |ui| {
            t::field(ui, "Smoothness", "Higher allows smooth gradients (nebula); lower gives flatter, cartoon-like areas", Slider::new(&mut p.smoothness, 0.0..=1.0));
            t::field(ui, "Scales", "More scales also remove large blotchy noise; each adds time", Slider::new(&mut p.scales, 1..=8));
            t::field(ui, "Amount", "Blend with the original: 1 = fully denoised", Slider::new(&mut p.amount, 0.0..=1.0));
            ui.checkbox(&mut p.deep_sky, "deep-sky mode").on_hover_text("Measures noise on the sky background and protects stars; off for daylight or planetary images");
            ui.add_enabled_ui(p.deep_sky, |ui| { ui.checkbox(&mut p.pit_fill, "fill dark pits").on_hover_text("Lifts single dark specks left in the sky"); });
        });
        t::hint(ui, "Takes about half a minute on a full-size image. It runs in the background; Cancel is in the status bar.");
        if t::primary(ui, has && self.nr_tgv.strength > 0.0, "Reduce noise").clicked() { self.apply_async(Op::Tgv(self.nr_tgv)); }
    }

    /// MURE (P07b): mono linear data only. Gain and frame count are read from the header when present.
    fn mure_ui(&mut self, ui: &mut Ui, has: bool) {
        let mono = self.image.as_ref().is_some_and(|i| i.channels == 1 && i.cfa.is_none());
        if has && !mono { ui.label(t::label("MURE works on mono (single-filter) images. Use TGV for colour images.", 12.5, t::WARN)); }
        if has && self.stretched() { ui.label(t::label("Use on linear data, before stretching.", 12.5, t::WARN)); }
        ui.label(t::label("For calibrated stacks from a mono camera. Needs your camera's gain and read noise.", 12.5, t::TEXT2));
        if t::link(ui, "Read from the image header").on_hover_text("Gain from EGAIN and the frame count from NCOMBINE. Stacked masters don't carry EGAIN: open a raw light for it").clicked() {
            if let Some(img) = &self.image {
                let m = darkfield::mure::MureParams::default().with_keywords(img, darkfield::mure::adc_step(img, 65535.0));
                self.mure.0 = m.detector.gain; self.mure.2 = m.combination;
                self.log.push(format!("MURE: gain {:.3} e-/DN, {} frames combined (from header)", m.detector.gain, m.combination));
            }
        }
        t::field(ui, "Gain (e-/DN)", "Electrons per 16-bit step. Camera EGAIN divided by 16 for 12-bit cameras, by 4 for 14-bit", Slider::new(&mut self.mure.0, 0.01..=10.0).logarithmic(true).max_decimals(3));
        t::field(ui, "Read noise (DN)", "Camera read noise in 16-bit steps (read noise in e- divided by the gain)", Slider::new(&mut self.mure.1, 0.0..=200.0));
        t::field(ui, "Frames combined", "How many frames were stacked into this image", Slider::new(&mut self.mure.2, 1..=500).logarithmic(true));
        if t::primary(ui, has && mono, "Reduce noise").clicked() {
            let (gain, sigma, combination) = self.mure;
            self.apply_async(Op::Mure { gain, sigma, combination, cycle_spins: 8 });
        }
    }

    fn mask_ui(&mut self, ui: &mut Ui, has: bool) {
        t::card(ui, "Protect parts of the image", "Masks (RangeSelection, StarMask)", "While a mask is active, edits apply only where it is white (crop and debayer ignore it).", |ui| {
            ui.label(t::label(if self.mask.is_some() { "Mask: set" } else { "Mask: none yet" }, 12.5, t::TEXT));
            ui.horizontal(|ui| {
                ui.add_enabled_ui(self.mask.is_some(), |ui| {
                    ui.checkbox(&mut self.mask_on, "active");
                    if ui.checkbox(&mut self.mask_invert, "invert").changed() { self.dirty = true; }
                    if ui.checkbox(&mut self.show_mask, "show").on_hover_text("Tint the image red where edits will apply").changed() { self.dirty = true; }
                    if t::link(ui, "clear").clicked() { self.mask = None; self.dirty = true; }
                });
            });
            if t::secondary(ui, has, "Create star mask").on_hover_text("Mask of the stars, with the settings under Advanced → Star mask").clicked() {
                let m = mask::star_mask(self.image.as_ref().unwrap(), &self.starp);
                self.set_mask(m, "star mask");
            }
            t::advanced(ui, "adv_mask", |ui| {
                ui.label(t::label("Range mask (brightness interval)", 13.0, t::STRONG));
                let r = &mut self.range;
                t::field(ui, "Lower", "Pixels darker than this are outside the mask", Slider::new(&mut r.lo, 0.0..=1.0));
                t::field(ui, "Upper", "Pixels brighter than this are outside the mask", Slider::new(&mut r.hi, 0.0..=1.0));
                r.lo = r.lo.min(r.hi);
                t::field(ui, "Fuzziness", "Soft transition at the interval edges", Slider::new(&mut r.fuzziness, 0.0..=0.5));
                t::field(ui, "Smoothness (px)", "Blur the mask so edits blend in", Slider::new(&mut r.smoothness, 0.0..=20.0));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut r.screening, "screening").on_hover_text("Multiply the mask by the image brightness");
                    ui.checkbox(&mut r.invert, "invert").on_hover_text("Select everything outside the interval");
                });
                if t::secondary(ui, has, "Create range mask").clicked() {
                    let p = self.range;
                    match mask::range_mask(self.image.as_ref().unwrap(), &p) { Ok(m) => self.set_mask(m, "range mask"), Err(e) => self.log.push(format!("range mask failed: {e}")) }
                }
                ui.separator();
                ui.label(t::label("Star mask", 13.0, t::STRONG));
                self.star_params_ui(ui);
                ui.separator();
                ui.label(t::label("Soften mask · Convolution", 13.0, t::STRONG));
                t::field(ui, "Blur σ (px)", "Gaussian blur of the current mask, so edits fade in instead of stopping at a hard edge", Slider::new(&mut self.mask_soften, 0.5..=20.0));
                if t::secondary(ui, self.mask.is_some(), "Soften mask").clicked() {
                    // edits the mask, not the image: synchronous, no Op (RECONCILE row 33 exempts non-edit tools)
                    let psf = deconv::Psf::Gaussian { sigma: self.mask_soften, aspect: 1.0, angle_deg: 0.0 };
                    match contrast::convolve(self.mask.as_ref().unwrap(), &psf, darkfield::progress::Progress::none()) {
                        Ok(m) => self.set_mask(m, &format!("mask softened (σ {:.1} px)", self.mask_soften)),
                        Err(e) => self.log.push(format!("soften mask failed: {e}")),
                    }
                }
            });
        });
    }

    fn pixelmath_ui(&mut self, ui: &mut Ui, has: bool) {
        t::card(ui, "Combine and calculate", "PixelMath", "Per-pixel formulas: recombine stars, build HOO/SHO palettes, or make a mask.", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(t::label("Presets", 12.5, t::TEXT2));
                if t::link(ui, "screen stars").on_hover_text("Recombine a stars-only image named 'stars' onto the current (starless) image").clicked() {
                    self.pm_rgb = false; self.pm_exprs[0] = "~(~$T*~stars)".into();
                }
                if t::link(ui, "HOO").on_hover_text("Ha to red, Ha+OIII to green, OIII to blue (operands named Ha and O3)").clicked() { self.pm_rgb = true; self.pm_exprs = ["Ha".into(), "0.5*Ha + 0.5*O3".into(), "O3".into()]; }
                if t::link(ui, "SHO").on_hover_text("Hubble palette: SII, Ha, OIII (operands named S2, Ha, O3)").clicked() { self.pm_rgb = true; self.pm_exprs = ["S2".into(), "Ha".into(), "O3".into()]; }
            });
            let n = if self.pm_rgb { 3 } else { 1 };
            for (k, e) in self.pm_exprs.iter_mut().take(n).enumerate() {
                ui.horizontal(|ui| {
                    ui.label(if n == 3 { ["R", "G", "B"][k] } else { "=" });
                    ui.add(egui::TextEdit::singleline(e).code_editor().desired_width(f32::INFINITY));
                });
            }
            t::row(ui, &format!("Images ({})", self.pm_ops.len()), |ui| {
                if t::file_button(ui, "Add images", "Each file becomes a name usable in expressions (its file name without extension)").clicked() {
                    self.dialog(crate::Dlg::PmImages, crate::DlgKind::Files(true));
                }
                if !self.pm_ops.is_empty() && t::secondary(ui, true, "Clear").clicked() { self.pm_ops.clear(); }
            });
            let mut remove = None;
            for (i, (name, _, img)) in self.pm_ops.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(name).desired_width(90.0));
                    ui.label(t::label(format!("{}×{}×{}", img.width, img.height, img.channels), 12.0, t::WEAK));
                    if t::link(ui, "Remove").clicked() { remove = Some(i); }
                });
            }
            if let Some(i) = remove { self.pm_ops.remove(i); }
            t::advanced(ui, "adv_pm", |ui| {
                ui.checkbox(&mut self.pm_rgb, "separate R, G, B expressions");
                t::hint(ui, "$T = current image. Operators + - * / ^ ~x (=1-x) ! < <= > >= == != && ||");
                t::hint(ui, "Functions: abs sqrt exp ln log min max clamp iif mtf med mean sdev, constant pi.");
                let exprs: Vec<String> = self.pm_exprs[..n].to_vec();
                if t::secondary(ui, has, "Result → mask").on_hover_text("Use the expression's result (luminance) as the mask instead of changing the image").clicked() {
                    let refs: Vec<(&str, &Image)> = self.pm_ops.iter().map(|(n, _, im)| (n.as_str(), im)).collect();
                    let r = pixelmath::run(&exprs.iter().map(String::as_str).collect::<Vec<_>>(), self.image.as_ref().unwrap(), &refs);
                    match r {
                        Ok(out) => { let mut m = Image::new(out.width, out.height, 1); m.data = out.luminance().iter().map(|v| if v.is_finite() { *v } else { 0.0 }).collect(); self.set_mask(m, "PixelMath mask"); }
                        Err(e) => self.log.push(format!("PixelMath failed: {e}")),
                    }
                }
                ui.separator();
                ui.label(t::label("Extract channels · ChannelExtraction", 13.0, t::STRONG));
                t::combo(ui, "ce_space", "Colour space", "Each component becomes one mono XISF file (name_R, name_G, …); add them back here as operands", CS[self.ce_space].1, |ui| {
                    for (i, (_, n)) in CS.iter().enumerate() { ui.selectable_value(&mut self.ce_space, i, *n); }
                });
                let rgb = self.image.as_ref().is_some_and(|i| i.channels == 3);
                if t::action(ui, has && rgb, "Extract to folder…").clicked() {
                    self.dialog(crate::Dlg::ChanOut, crate::DlgKind::Folder);
                }
            });
            let exprs: Vec<String> = self.pm_exprs[..n].to_vec();
            if t::primary(ui, has, "Apply PixelMath").clicked() {
                // ponytail: operands are re-read from disk on the worker (Op replays by path); hold Arc<Image>s if that's slow
                let operands = self.pm_ops.iter().map(|(n, p, _)| (n.clone(), p.clone())).collect();
                self.apply_async(Op::PixelMath { exprs, operands });
            }
        });
    }
}

const PURPOSE: [&str; 6] = [
    "Add your frames. DarkField calibrates, aligns and combines them into one clean master per filter.",
    "Clean up the stacked image: fix hot pixels, make colour from a colour camera, cut ragged edges, rotate or resize.",
    "Remove the glow from light pollution and the Moon, and dark corners from vignetting. Do this before colour.",
    "Make the sky neutral and the colours true. Works on linear (unstretched) RGB data.",
    "Your data is still dark: the screen stretch only previews it. This step brightens the real pixels.",
    "Shrink stars, protect regions with masks, combine images with formulas, and export a copy to share.",
];

/// Six draggable knots at R, Y, G, C, B, M (x = k/6), values −1…1 (fraction of Amount), drawn like the Curves editor.
/// Read-only curve plot (x → y on [0,1]²).
fn curve_plot(ui: &mut Ui, pts: &[(f32, f32)], h: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect(rect, 3, t::CANVAS, egui::Stroke::new(1.0, t::BORDER2), egui::StrokeKind::Inside);
    let to = |x: f32, y: f32| egui::pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
    p.line_segment([to(0.0, 0.0), to(1.0, 1.0)], (1.0, t::BORDER));
    p.add(egui::Shape::line(pts.iter().map(|&(x, y)| to(x, y)).collect(), (1.5, t::ACCENT_TEXT)));
}

fn hue_curve(ui: &mut Ui, v: &mut [f32; 6]) {
    let sz = vec2(ui.available_width().min(290.0), 110.0);
    let (rect, resp) = ui.allocate_exact_size(sz, egui::Sense::click_and_drag());
    let p = ui.painter();
    p.rect(rect, 3, t::CANVAS, egui::Stroke::new(1.0, t::BORDER2), egui::StrokeKind::Inside);
    let x_of = |k: usize| rect.left() + (k as f32 + 0.5) / 6.0 * rect.width();
    let y_of = |val: f32| rect.center().y - val * (rect.height() * 0.5 - 8.0);
    p.line_segment([egui::pos2(rect.left(), rect.center().y), egui::pos2(rect.right(), rect.center().y)], (1.0, t::BORDER));
    let hues = [egui::Color32::from_rgb(220, 70, 70), egui::Color32::from_rgb(220, 200, 70), egui::Color32::from_rgb(80, 200, 90),
                egui::Color32::from_rgb(70, 200, 210), egui::Color32::from_rgb(80, 110, 230), egui::Color32::from_rgb(210, 80, 210)];
    let pts: Vec<egui::Pos2> = (0..6).map(|k| egui::pos2(x_of(k), y_of(v[k]))).collect();
    p.add(egui::Shape::line(pts.clone(), (1.5, t::ACCENT_TEXT)));
    for (k, q) in pts.iter().enumerate() { p.circle_filled(*q, 5.0, hues[k]); }
    if let (true, Some(pos)) = (resp.dragged() || resp.clicked(), resp.interact_pointer_pos()) {
        let k = (((pos.x - rect.left()) / rect.width() * 6.0).floor().max(0.0) as usize).min(5);
        v[k] = ((rect.center().y - pos.y) / (rect.height() * 0.5 - 8.0)).clamp(-1.0, 1.0);
    }
}

/// Colour-combine master slots (cc_paths order).
const SLOT: [&str; 4] = ["Red", "Green", "Blue", "Ha (optional)"];
use darkfield::narrowband::ColorSpace as Cs;
/// Channel extraction colour spaces, indexed by `ce_space`.
const CS: [(Cs, &str); 6] = [(Cs::Rgb, "RGB"), (Cs::Xyz, "CIE XYZ"), (Cs::Lab, "CIE L*a*b*"), (Cs::Lch, "CIE L*c*h*"), (Cs::Hsv, "HSV"), (Cs::Hsi, "HSI")];

/// Debayer method combo (Prepare card and Stack Calibration tab share the setting).
fn debayer_method(ui: &mut Ui, m: &mut darkfield::debayer::Method) {
    use darkfield::debayer::Method as D;
    let ms = [(D::Vng, "VNG (recommended)"), (D::Bilinear, "Bilinear (fastest)"), (D::Superpixel, "Superpixel (half size)")];
    let cur = ms.iter().find(|(x, _)| x == m).map_or("", |x| x.1);
    t::combo(ui, "debayer_m", "Colour reconstruction", "VNG keeps stars sharper with less colour fringing; Superpixel makes one colour pixel per 2×2 block (half the size, no interpolation)", cur, |ui| {
        for (x, n) in ms { ui.selectable_value(m, x, n); }
    });
}

/// A frame list row; true when "Add files" was clicked.
fn file_row(ui: &mut Ui, kind: &str, what: &str, v: &mut Vec<PathBuf>) -> bool {
    let mut add = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(t::label(kind, 13.5, t::STRONG));
            ui.label(t::label(if v.is_empty() { what.to_string() } else { format!("{} file{}", v.len(), if v.len() == 1 { "" } else { "s" }) }, 12.0, t::WEAK));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !v.is_empty() && t::link(ui, "Clear").clicked() { v.clear(); }
            add = t::file_button(ui, "Add files", &format!("Choose {} files (you can select many at once)", kind.to_lowercase())).clicked();
        });
    });
    add
}

fn bayer_picker(ui: &mut Ui, v: &mut Option<&'static str>) {
    t::combo(ui, "bayer", "Camera colour pattern", "Bayer pattern of a colour (one-shot) camera, top-left as displayed. Auto reads it from the file header; mono cameras need nothing", v.unwrap_or("Auto (header)"), |ui| {
        ui.selectable_value(v, None, "Auto (header)");
        for p in ["RGGB", "BGGR", "GRBG", "GBRG"] { ui.selectable_value(v, Some(p), p); }
    });
}

fn integration_reject_ui(ui: &mut Ui, p: &mut integrate::Params, maps: &mut bool) {
    use integrate::{Combine, Reject};
    let names = ["None", "Min/max", "Percentile", "Sigma", "Winsorized sigma", "Linear fit", "ESD"];
    let idx = |r: &Reject| match r { Reject::None => 0, Reject::MinMax { .. } => 1, Reject::Percentile { .. } => 2, Reject::Sigma { .. } => 3, Reject::Winsorized { .. } => 4, Reject::LinearFit { .. } => 5, Reject::Esd { .. } => 6 };
    let mut sel = idx(&p.reject);
    t::combo(ui, "ii_reject", "Pixel rejection", "How satellite trails, planes and hot pixels are thrown out when frames are combined. Winsorized sigma suits 15+ frames, Percentile very few", names[sel], |ui| {
        for (i, n) in names.iter().enumerate() { ui.selectable_value(&mut sel, i, *n); }
    });
    if sel != idx(&p.reject) {
        // defaults per algorithm: PixInsight 1.9.6 ImageIntegration (research/oracle/process-parameters.md)
        p.reject = [Reject::None, Reject::MinMax { low: 1, high: 1 }, Reject::Percentile { low: 0.2, high: 0.1 }, Reject::Sigma { low: 4.0, high: 3.0 },
            Reject::Winsorized { low: 4.0, high: 3.0 }, Reject::LinearFit { low: 5.0, high: 4.0 }, Reject::Esd { fraction: 0.3, alpha: 0.05 }][sel];
    }
    match &mut p.reject {
        Reject::None => {}
        Reject::MinMax { low, high } => {
            t::field(ui, "Low count", "Darkest values dropped per pixel", Slider::new(low, 0..=10));
            t::field(ui, "High count", "Brightest values dropped per pixel", Slider::new(high, 0..=10));
        }
        Reject::Percentile { low, high } => {
            t::field(ui, "Low", "Values this fraction below the median are dropped", Slider::new(low, 0.0..=1.0));
            t::field(ui, "High", "Values this fraction above the median are dropped", Slider::new(high, 0.0..=1.0));
        }
        Reject::Sigma { low, high } | Reject::Winsorized { low, high } | Reject::LinearFit { low, high } => {
            t::field(ui, "Low σ", "Values this many σ below the pixel's centre are dropped. Lower rejects more", Slider::new(low, 0.5..=10.0));
            t::field(ui, "High σ", "Values this many σ above the pixel's centre (trails, planes) are dropped. Lower rejects more", Slider::new(high, 0.5..=10.0));
        }
        Reject::Esd { fraction, alpha } => {
            t::field(ui, "Max outlier fraction", "Most values per pixel that may be rejected", Slider::new(fraction, 0.05..=0.5));
            t::field(ui, "Significance", "Statistical test level; higher rejects more", Slider::new(alpha, 0.001..=0.2).logarithmic(true));
        }
    }
    if matches!(p.reject, Reject::Winsorized { .. }) {
        t::field(ui, "Winsorization cutoff (σ, 0 = off)", "Values this many σ away are treated as the median while σ is estimated, so one hot pixel can't inflate it", Slider::new(&mut p.winsorization_cutoff, 0.0..=10.0));
    }
    let mut ls = p.large_scale.is_some();
    ui.checkbox(&mut ls, "large-scale rejection (trails)").on_hover_text("Rejects satellite and plane trails as whole streaks instead of pixel by pixel. Slower");
    if ls != p.large_scale.is_some() { p.large_scale = ls.then_some(integrate::LargeScale { low: None, high: Some((2, 2)) }); }
    if let Some(integrate::LargeScale { high: Some((layers, grow)), .. }) = &mut p.large_scale {
        t::field(ui, "Protected layers", "Small-scale layers left to pixel rejection; higher only catches wider structures", Slider::new(layers, 1..=6));
        t::field(ui, "Growth (px)", "How far a rejected streak is widened", Slider::new(grow, 1..=8));
    }
    ui.horizontal(|ui| {
        ui.checkbox(&mut p.clip_low, "clip low").on_hover_text("Reject dark outliers");
        ui.checkbox(&mut p.clip_high, "clip high").on_hover_text("Reject bright outliers");
    });
    let mut rl = p.range_low.is_some();
    ui.horizontal(|ui| {
        ui.checkbox(&mut rl, "reject pixels ≤ 0 (no data)").on_hover_text("Ignore empty borders left by alignment");
        p.range_low = rl.then_some(p.range_low.unwrap_or(0.0));
    });
    ui.label(t::label("Combine with", 12.5, t::TEXT2));
    ui.horizontal(|ui| {
        ui.radio_value(&mut p.combine, Combine::Mean, "mean").on_hover_text("Lowest noise (recommended with rejection)");
        ui.radio_value(&mut p.combine, Combine::Median, "median").on_hover_text("Robust without rejection, but noisier");
        ui.radio_value(&mut p.combine, Combine::Biweight, "biweight").on_hover_text("Ignores outliers without a separate rejection; slightly noisier");
    });
    ui.checkbox(maps, "write rejection maps").on_hover_text("Save images showing where pixels were rejected, next to each master");
}

fn integration_norm_ui(ui: &mut Ui, p: &mut integrate::Params) {
    use integrate::Normalize;
    t::combo(ui, "ii_norm", "Normalisation", "How frames are matched in brightness before combining. Additive with scaling suits most light frames", format!("{:?}", p.normalize), |ui| {
        for n in [Normalize::None, Normalize::Additive, Normalize::Multiplicative, Normalize::AdditiveScaling, Normalize::MultiplicativeScaling] {
            ui.selectable_value(&mut p.normalize, n, format!("{n:?}"));
        }
    });
    if matches!(p.normalize, Normalize::AdditiveScaling | Normalize::MultiplicativeScaling) {
        use integrate::ScaleEstimator as E;
        let names = [(E::Bwmv, "Biweight midvariance (recommended)"), (E::Mad, "Median absolute deviation"), (E::AvgDev, "Average deviation")];
        let cur = names.iter().find(|(e, _)| *e == p.scale_estimator).map_or("", |n| n.1);
        t::combo(ui, "ii_scale", "Scale estimator", "How each frame's spread is measured for the scaling", cur, |ui| {
            for (e, n) in names { ui.selectable_value(&mut p.scale_estimator, e, n); }
        });
    }
}
