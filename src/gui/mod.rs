//! Guided-workflow shell: top bar, step rail, step panel, image canvas, status bar.
//! Only layout lives here; every edit goes through App::apply_async / undo / redo in main.rs.
pub mod theme;
mod steps;

use crate::{App, Msg, Pick, SelTarget};
use darkfield::{edit::{self, Rect}, io};
use eframe::egui::{self, Align, Color32, Layout, Margin, Sense, Stroke, StrokeKind, pos2, vec2};
use std::sync::mpsc;
use theme as t;

/// (name, rail subtitle). Processing order; experts may jump anywhere.
pub const STEPS: [(&str, &str); 6] = [
    ("Stack", "Calibrate, align, combine"), ("Prepare", "Hot pixels, debayer, crop"), ("Background", "Remove light pollution"),
    ("Colour", "Neutral sky, white balance"), ("Stretch", "Make it visible"), ("Finish", "Stars, masks, detail"),
];

/// Which step an edit (by its history label) belongs to, for the rail's done-marks.
fn step_of(label: &str) -> Option<usize> {
    Some(match label {
        "crop" | "cosmetic correction" | "debayer" | "fast rotation" | "rotation" | "resample" | "integer resample" | "auto-crop" => 1,
        "gradient removal" | "view background model" => 2,
        "background neutralization" | "colour calibration" | "star white balance" | "SCNR" | "saturation" | "hue saturation"
        | "linear fit" | "palette balance" | "LRGB combination" => 3,
        "histogram transform" | "auto stretch" | "auto histogram" | "arcsinh stretch" | "GHS" | "curves" | "MAS" | "masked stretch" | "adaptive stretch"
        | "GHS luminance" => 4,
        "star reduction" | "noise reduction" | "local contrast" | "HDR compression" | "unsharp mask" | "magenta star correction"
        | "fuzzy local contrast" | "text" => 5,
        l if l.starts_with("PixelMath") => 5,
        _ => return None,
    })
}
/// History labels of edits that leave the image stretched (`Op::stretches`), plus the display-referred import marker.
const STRETCHING: [&str; 11] = ["histogram transform", "auto stretch", "auto histogram", "arcsinh stretch", "GHS", "LRGB combination", "MAS", "masked stretch",
    "adaptive stretch", "GHS luminance", crate::DISPLAY_REFERRED];

/// Log lines that report a failure; the status bar shows them in the warning colour until the next line.
// ponytail: matched by wording of the existing log messages; a typed log (Info/Error) if this ever misfires
fn is_error(l: &str) -> bool {
    l.contains("failed") || l.starts_with("batch stopped") || l.starts_with("worker stopped") || l.starts_with("cosmetic settings")
}

impl App {
    // ponytail: done-marks and the Stretched chip read History labels, so they revert if History evicts old entries (2 GiB cap)
    pub(crate) fn step_done(&self, s: usize) -> bool {
        if s == 0 { return self.image.is_some(); } // stacking isn't an edit; an open image means it's behind you
        self.history.labels().any(|l| step_of(l) == Some(s))
    }
    pub(crate) fn stretched(&self) -> bool { self.history.labels().any(|l| STRETCHING.contains(&l)) }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        self.poll_edit();
        // keep the status-bar timer and fraction moving (and pick up the result) while a job runs
        if self.edit_job.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
        let Some(rx) = &self.rx else { return };
        let mut done = None;
        let mut batch_done = None;
        let mut dead = false;
        loop {
            match rx.try_recv() {
                Ok(Msg::Log(s)) => self.log.push(s),
                Ok(Msg::Done(r)) => done = Some(r),
                Ok(Msg::BatchDone(r)) => batch_done = Some(r),
                Err(mpsc::TryRecvError::Empty) => break,
                // worker panicked or exited without reporting
                Err(mpsc::TryRecvError::Disconnected) => { dead = true; break; }
            }
        }
        match (done, batch_done) {
            (Some(Ok(img)), _) => { self.log.push("stack complete".into()); self.load_image(img); self.rx = None; }
            (Some(Err(e)), _) => { self.log.push(format!("stack failed: {e}")); self.rx = None; }
            (_, Some(Ok(paths))) => {
                self.log.push(format!("batch complete: {} master(s)", paths.len()));
                for p in &paths { self.log.push(format!("  {}", p.display())); }
                // Don't replace an image the user may be editing; open the first master only if nothing is open.
                if self.image.is_none() { if let Some(p) = paths.first() { if let Ok(img) = io::load(p) { self.load_image(img); } } }
                else if let Some(d) = paths.first().and_then(|p| p.parent()) { self.log.push(format!("stacked {} master(s) into {} (Open… to view)", paths.len(), d.display())); }
                self.rx = None;
                self.batch_running = false;
            }
            (_, Some(Err(e))) => { self.log.push(format!("batch stopped: {e}")); self.rx = None; self.batch_running = false; }
            _ if dead => { self.log.push("worker stopped unexpectedly (see terminal for details)".into()); self.rx = None; self.batch_running = false; }
            _ => ctx.request_repaint(),
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // COMMAND = Ctrl on Windows/Linux, Cmd on macOS. Most specific first.
        use egui::{Key, KeyboardShortcut as Ks, Modifiers as M};
        // Leave the shortcuts to a focused text field (PixelMath expression, operand name) so they edit text, not the image.
        let typing = ctx.text_edit_focused();
        // a running edit job blocks history and open (its result is committed onto the current image); save still works
        let busy = typing || self.edit_job.is_some();
        let redo = !busy && ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND | M::SHIFT, Key::Z)) || i.consume_shortcut(&Ks::new(M::COMMAND, Key::Y)));
        let undo = !busy && !redo && ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::Z)));
        let open = !busy && ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::O)));
        let save = !typing && ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::S)));
        if redo { self.redo(); }
        if undo { self.undo(); }
        if open { self.open_and_go(); }
        if !typing && ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::N))) { self.new_session(); }
        if save { self.save(None); }
    }

    /// Open, and on success leave the welcome screen for the first step that edits an image.
    fn open_and_go(&mut self) { self.open(); }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().fill(t::PANEL).inner_margin(Margin::symmetric(16, 0));
        egui::Panel::top("top").exact_size(48.0).frame(frame).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                if ui.add(egui::Label::new(t::label("DarkField", 15.5, t::STRONG)).sense(Sense::click())).on_hover_text("Back to the start screen").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { self.new_session(); }
                ui.add_space(4.0);
                ui.label(t::label(match &self.image {
                    Some(i) => format!("{} × {} · {}", i.width, i.height, if i.channels == 3 { "RGB" } else if i.cfa.is_some() { "colour mosaic" } else { "mono" }),
                    None => "No image open".into(),
                }, 13.0, t::WEAK));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let busy = self.busy().map(t::busy_tip);
                    let tip = |tip: &str| busy.clone().unwrap_or(tip.to_string());
                    let free = busy.is_none();
                    let rl = self.history.redo_label().map(|l| format!("Redo {} · Cmd/Ctrl+Shift+Z", l.chars().take(60).collect::<String>())).unwrap_or("Redo".into());
                    if ui.add_enabled(free && self.history.redo_label().is_some(), egui::Button::new("Redo")).on_hover_text(tip(&rl)).clicked() { self.redo(); }
                    let ul = self.history.undo_label().map(|l| format!("Undo {} · Cmd/Ctrl+Z", l.chars().take(60).collect::<String>())).unwrap_or("Undo".into());
                    if ui.add_enabled(free && self.history.undo_label().is_some(), egui::Button::new("Undo")).on_hover_text(tip(&ul)).clicked() { self.undo(); }
                    ui.separator();
                    self.about_menu_items(ui);
                    if t::icon_button(ui, "Home: close this image and go back to the start screen (Cmd/Ctrl+N)", t::draw_home).clicked() { self.new_session(); }
                    ui.separator();
                    // Save works during a job: it writes the image as it was before the job
                    ui.add_enabled_ui(self.image.is_some(), |ui| {
                        ui.menu_button("Save as…", |ui| {
                            for (i, (name, _)) in crate::SAVE_FORMATS.iter().enumerate() {
                                if ui.button(*name).clicked() { ui.close(); self.save(Some(i)); }
                            }
                        }).response.on_hover_text(format!("Working copy, full precision. Cmd/Ctrl+S saves again as {}", crate::SAVE_FORMATS[self.save_fmt].0));
                    });
                    if ui.add_enabled(free, egui::Button::new("Open…")).on_hover_text(tip("Cmd/Ctrl+O · XISF, FITS, SER, camera raw (CR2, DNG, ARW, RAF, NEF), TIFF, PNG or JPEG")).clicked() { self.open_and_go(); }
                    ui.separator();
                    if self.image.is_some() {
                        if ui.checkbox(&mut self.auto_stf, "Screen stretch").on_hover_text("Display only: brightens the preview of linear data. Doesn't change your pixels.").changed() { self.dirty = true; }
                        if ui.available_width() > 330.0 { self.mini_histogram(ui); }
                    }
                });
            });
        });
    }

    /// Version, licence note and third-party credits (Ubuntu Font Licence requires the attribution to travel with the font).
    /// Info icon in the top bar: opens the About window.
    fn about_menu_items(&mut self, ui: &mut egui::Ui) {
        if t::icon_button(ui, "About DarkField", t::draw_info).clicked() { self.about_open = true; }
    }

    /// About: the splash art on the left, declarations (version, licence, credits, notices) in a panel on the right.
    /// Modal over the whole window; Esc, the close button or a click outside closes it.
    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about_open { return; }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { self.about_open = false; return; }
        let screen = ctx.content_rect();
        // dim the app behind; a click on the dimmed area closes
        let bg = egui::Area::new(egui::Id::NULL.with("about_bg")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, 0.0, egui::Color32::from_black_alpha(170));
            resp
        }).inner;
        // 16:9 art plus a 320 px panel, scaled down to fit small windows
        let panel_w = 320.0;
        let art_h = ((screen.width() - 80.0 - panel_w) * 9.0 / 16.0).min(screen.height() - 80.0).min(450.0).max(200.0);
        let art_w = art_h * 16.0 / 9.0;
        // the declarations need ~560 px; the window is that tall and the art is centred vertically on a dark field
        let win_h = (screen.height() - 60.0).min(art_h.max(560.0));
        let size = vec2(art_w + panel_w, win_h);
        let rect = egui::Rect::from_center_size(screen.center(), size);
        let mut close = bg.clicked() && !rect.contains(bg.interact_pointer_pos().unwrap_or_default());
        egui::Area::new(egui::Id::NULL.with("about_win")).order(egui::Order::Tooltip).fixed_pos(rect.min).show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(size, Sense::hover());   // clicks inside must not reach the dim layer
            let p = ui.painter();
            p.rect_filled(r, 10, t::PANEL);
            let art = egui::Rect::from_min_size(pos2(r.left(), r.center().y - art_h / 2.0), vec2(art_w, art_h));
            p.rect_filled(egui::Rect::from_min_max(r.min, pos2(art.right(), r.bottom())), egui::CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, egui::Color32::from_rgb(4, 4, 6));
            p.image(self.splash_texture(ctx).id(), art, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
            p.rect_stroke(r, 10, Stroke::new(1.0, t::BORDER2), StrokeKind::Inside);
            p.line_segment([pos2(art.right(), r.top()), pos2(art.right(), r.bottom())], Stroke::new(1.0, t::BORDER2));
            // declarations panel
            let pr = egui::Rect::from_min_max(pos2(art.right(), r.top()), r.max).shrink2(vec2(20.0, 18.0));
            let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(pr).layout(Layout::top_down(Align::Min)));
            cui.spacing_mut().item_spacing.y = 6.0;
            cui.horizontal(|ui| {
                ui.label(t::label("About", 16.0, t::STRONG));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                    let resp = ui.interact(r, egui::Id::NULL.with("about_close"), Sense::click());
                    let c = if resp.hovered() { t::STRONG } else { t::TEXT2 };
                    let k = r.shrink(6.0);
                    ui.painter().line_segment([k.left_top(), k.right_bottom()], Stroke::new(1.6, c));
                    ui.painter().line_segment([k.right_top(), k.left_bottom()], Stroke::new(1.6, c));
                    if resp.on_hover_text("Close (Esc)").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { close = true; }
                });
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(&mut cui, |ui| {
                ui.set_width(pr.width());
                ui.spacing_mut().item_spacing.y = 4.0;
                let head = |ui: &mut egui::Ui, h: &str| { ui.add_space(8.0); ui.label(t::label(h, 11.0, t::WEAK)); };
                ui.label(t::label(format!("DarkField {}", env!("CARGO_PKG_VERSION")), 14.0, t::TEXT));
                t::hint(ui, "Free, open-source astrophotography processing, made for the community.");
                head(ui, "BETA");
                t::hint(ui, "Pre-release software. Work on copies of your data; results may change between builds.");
                head(ui, "SPLASH IMAGE");
                t::hint(ui, "Rosette Nebula (NGC 2237), © Narein. All rights reserved; not covered by the DarkField code licence.");
                head(ui, "FONTS");
                t::hint(ui, "Ubuntu Light, © 2011 Canonical Ltd., Ubuntu Font Licence 1.0 (assets/fonts/UFL.txt).");
                t::hint(ui, "Other interface fonts bundled by egui (Hack, Noto Emoji, egui icons, Emoji Icon Font) are under their own licences (OFL, MIT).");
                head(ui, "DATA AND MODELS");
                t::hint(ui, "Optional catalogues and models you download keep their own licences, listed in their folder.");
                head(ui, "PRIVACY");
                t::hint(ui, "DarkField runs on your computer. It sends nothing anywhere unless you choose to download optional data.");
            });
        });
        if close { self.about_open = false; }
        ctx.request_repaint();
    }

    /// The splash art as a texture, decoded once and shared by the launch splash and About.
    fn splash_texture(&self, ctx: &egui::Context) -> egui::TextureHandle {
        ctx.data_mut(|d| d.get_temp::<egui::TextureHandle>(egui::Id::NULL.with("splash_tex"))).unwrap_or_else(|| {
            let png = include_bytes!("../../assets/brand/splash.png");
            let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).map(|i| i.to_rgba8());
            let (w, h, px) = img.map(|i| (i.width() as usize, i.height() as usize, i.into_raw())).unwrap_or((1, 1, vec![13, 14, 17, 255]));
            let t = ctx.load_texture("splash", egui::ColorImage::from_rgba_unmultiplied([w, h], &px), egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(egui::Id::NULL.with("splash_tex"), t.clone()));
            t
        })
    }

    /// Always-visible histogram of the image data (not the screen stretch).
    fn mini_histogram(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(128.0, 28.0), Sense::hover());
        let p = ui.painter();
        p.rect(rect, 3, t::CANVAS, Stroke::new(1.0, t::BORDER), StrokeKind::Inside);
        let max = self.hist.iter().copied().max().unwrap_or(1).max(1) as f32;
        for (i, pair) in self.hist.chunks(2).enumerate() {
            let c = pair.iter().copied().max().unwrap_or(0);
            let h = (c as f32 / max).sqrt() * (rect.height() - 4.0);
            let x = rect.left() + 0.5 + i as f32;
            p.line_segment([pos2(x, rect.bottom() - 2.0), pos2(x, rect.bottom() - 2.0 - h)], (1.0, t::WEAK));
        }
        ui.allocate_rect(rect, Sense::hover()).on_hover_text("Histogram of the image data (0 → 1, square-root height)");
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().fill(t::PANEL).inner_margin(Margin::symmetric(12, 0));
        egui::Panel::bottom("status").exact_size(28.0).frame(frame).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.toggle_value(&mut self.show_history, t::label("History", 12.5, t::TEXT2));
                    ui.toggle_value(&mut self.show_log, t::label("Log", 12.5, t::TEXT2));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        // edit job: shown only after 0.5 s (doc: PixInsight shows progress after half a second), so quick edits don't flash
                        if let Some(j) = self.edit_job.as_ref().filter(|j| j.started.elapsed().as_secs_f32() >= 0.5) {
                            let (frac, text) = j.progress.get();
                            ui.add(egui::Spinner::new().size(12.0));
                            ui.label(t::label(format!("{}… {} s", j.label, j.started.elapsed().as_secs()), 12.5, t::TEXT));
                            if let Some(f) = frac { ui.add(egui::ProgressBar::new(f).desired_width(120.0).desired_height(8.0)); }
                            if !text.is_empty() { ui.label(t::label(text, 12.0, t::WEAK)); }
                            if ui.button("Cancel").on_hover_text("Stop this edit; the image stays as it was").clicked() { self.cancel_job(); }
                            ui.separator();
                        }
                        if self.rx.is_some() { ui.add(egui::Spinner::new().size(12.0)); }
                        if self.ask_display && self.image.is_some() {
                            ui.label(t::label("16-bit image: is it already stretched?", 12.5, t::WARN));
                            if ui.small_button("Already stretched").on_hover_text("Treat as display-ready: screen stretch off, linear-only tools disabled").clicked() { self.mark_display_referred(); }
                            if ui.small_button("Linear data").on_hover_text("Raw or stacked data: keep the screen stretch and the linear tools").clicked() { self.ask_display = false; }
                            ui.separator();
                        }
                        let (line, col) = match self.log.last() {
                            Some(l) if is_error(l) => (l.as_str(), t::WARN),
                            Some(l) => (l.as_str(), t::TEXT2),
                            None => ("Ready", t::TEXT2),
                        };
                        let r = ui.add(egui::Label::new(t::label(line.trim(), 12.5, col)).truncate().sense(Sense::click()));
                        if r.on_hover_text("Click for the full log").clicked() { self.show_log = true; }
                    });
                });
            });
        });
        if self.show_log || self.show_history {
            egui::Panel::bottom("logs").resizable(true).default_size(200.0).min_size(80.0)
                .frame(egui::Frame::new().fill(t::RAIL).inner_margin(Margin::symmetric(14, 10))).show(ui, |ui| {
                ui.columns(if self.show_log && self.show_history { 2 } else { 1 }, |cols| {
                    let mut k = 0;
                    if self.show_log {
                        let ui = &mut cols[k]; k += 1;
                        ui.label(t::label("Log", 13.0, t::STRONG));
                        egui::ScrollArea::vertical().id_salt("log").stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
                            // columns are justified; a justified label spreads wrapped monospace text, so lay out left-aligned
                            ui.with_layout(Layout::top_down(Align::Min), |ui| for l in &self.log { ui.label(egui::RichText::new(l).monospace().color(if is_error(l) { t::WARN } else { t::TEXT })); });
                        });
                    }
                    if self.show_history {
                        let ui = &mut cols[k];
                        ui.label(t::label("History (oldest first)", 13.0, t::STRONG));
                        egui::ScrollArea::vertical().id_salt("hist").stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
                            if self.history.labels().next().is_none() { ui.label(t::label("No edits yet", 12.5, t::WEAK)); }
                            for l in self.history.labels() { ui.label(t::label(l, 12.5, t::TEXT)); }
                        });
                    }
                });
            });
        }
    }

    /// Signature move: the steps as an observing log, numbered marks joined by a line that turns accent as steps are done.
    fn rail(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().fill(t::RAIL).inner_margin(Margin { left: 16, right: 10, top: 20, bottom: 20 });
        egui::Panel::left("rail").exact_size(208.0).resizable(false).frame(frame).show(ui, |ui| {
            ui.label(t::label("WORKFLOW", 11.0, t::WEAK));
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, (name, sub)) in STEPS.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::click());
                let cur = !self.show_welcome() && self.step == i;
                let done = self.step_done(i);
                let p = ui.painter();
                if resp.hovered() && !cur { p.rect_filled(rect.expand2(vec2(6.0, 0.0)), 4, Color32::from_rgb(0x17, 0x19, 0x1E)); }
                let c = pos2(rect.left() + 12.0, rect.top() + 14.0);
                if i + 1 < STEPS.len() {
                    p.line_segment([pos2(c.x, c.y + 16.0), pos2(c.x, rect.bottom() + 2.0)], (2.0, if done { t::ACCENT } else { t::BORDER }));
                }
                let (fill, stroke, num) = if cur { (t::ACCENT, Stroke::NONE, t::ON_ACCENT) } else if done { (t::ACCENT_TINT, Stroke::new(1.0, t::ACCENT), t::LINK) } else { (t::WIDGET, Stroke::new(1.0, t::BORDER2), t::TEXT2) };
                p.circle(c, 12.0, fill, stroke);
                p.text(c, egui::Align2::CENTER_CENTER, (i + 1).to_string(), egui::FontId::proportional(12.5), num);
                p.text(pos2(rect.left() + 36.0, rect.top() + 5.0), egui::Align2::LEFT_TOP, *name, egui::FontId::proportional(14.5), if cur { t::STRONG } else { t::TEXT });
                p.text(pos2(rect.left() + 36.0, rect.top() + 25.0), egui::Align2::LEFT_TOP, *sub, egui::FontId::proportional(12.0), t::WEAK);
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if done { "Done: an edit from this step is in History" } else { "Open this step" });
                if resp.clicked() { self.go_to(i); self.welcome = false; }
            }
        });
    }

    pub(crate) fn show_welcome(&self) -> bool { self.welcome && self.image.is_none() }

    fn welcome_ui(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width().min(620.0);
        let top = ((ui.available_height() - 380.0) * 0.4).max(24.0);
        ui.add_space(top);
        ui.vertical_centered(|ui| {
            ui.set_max_width(w);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.label(t::label("From raw frames to a finished image", 24.0, t::STRONG));
                ui.add_space(4.0);
                ui.add(egui::Label::new(t::label("Six steps, in the order astrophotographers process. Each step puts the controls that matter up front; every expert parameter sits under Advanced.", 14.0, t::TEXT2)).wrap());
                ui.add_space(18.0);
                let bw = (w - 12.0) / 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if t::big_action(ui, bw, "Stack raw frames", "Lights, plus darks, flats and bias if you have them. DarkField groups them by filter and exposure.", true).clicked() {
                        self.welcome = false; self.step = 0;
                    }
                    if t::big_action(ui, bw, "Open an image", "XISF, FITS, TIFF, PNG or JPEG, stacked here or in another program, a camera raw frame or a SER video.", false).clicked() { self.open_and_go(); }
                });
                ui.add_space(18.0);
                ui.label(t::label(STEPS.iter().enumerate().map(|(i, (n, _))| format!("{} {n}", i + 1)).collect::<Vec<_>>().join("   ·   "), 13.0, t::TEXT2));
                ui.add_space(6.0);
                ui.label(t::label("Shortcuts: Cmd/Ctrl+O open · Cmd/Ctrl+S save · Cmd/Ctrl+Z undo · Cmd/Ctrl+Shift+Z redo", 12.5, t::WEAK));
            });
        });
    }

    fn canvas(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(t::CANVAS).inner_margin(12)).show(ui, |ui| {
            if self.show_welcome() { self.welcome_ui(ui); return; }
            let (Some(tex), Some(img)) = (&self.tex, &self.image) else {
                ui.centered_and_justified(|ui| ui.label(t::label("No image yet. Stack your frames here, or Open… an image you already stacked.", 14.0, t::WEAK)));
                return;
            };
            let (iw, ih) = (img.width, img.height);
            let avail = ui.available_rect_before_wrap();
            let s = (avail.width() / iw as f32).min(avail.height() / ih as f32);
            let r = egui::Rect::from_center_size(avail.center(), vec2(iw as f32 * s, ih as f32 * s));
            let resp = ui.put(r, egui::Image::new(tex).fit_to_exact_size(r.size()).sense(Sense::click_and_drag()));
            let r = resp.rect;
            let to_px = |p: egui::Pos2| edit::screen_to_pixel((p.x, p.y), (r.min.x, r.min.y), (r.width(), r.height()), iw, ih);
            // a pending single-click pick (GHS SP, text position, leader end) takes clicks; drags still select
            if let (Some(pk), true) = (self.pick, resp.clicked()) {
                if let Some(pos) = resp.interact_pointer_pos() { self.handle_pick(pk, to_px(pos)); }
                return;
            }
            // drag_started fires only after the click/drag threshold; the press origin is the true first corner
            if resp.drag_started() { self.drag_start = ctx.input(|i| i.pointer.press_origin()).map(to_px); }
            let live = match (self.drag_start, resp.interact_pointer_pos()) {
                (Some(a), Some(b)) if resp.dragged() => Rect::from_corners(a, to_px(b), iw, ih),
                _ => None,
            };
            if resp.drag_stopped() {
                if let (Some(a), Some(b)) = (self.drag_start.take(), resp.interact_pointer_pos()) {
                    let sel = Rect::from_corners(a, to_px(b), iw, ih);
                    match self.sel_target { SelTarget::Crop => self.sel_crop = sel, SelTarget::Background => self.sel_bg = sel, SelTarget::White => self.sel_white = sel, SelTarget::Protect => self.sel_protect.extend(sel) }
                }
            }
            let to_screen = |s: Rect| egui::Rect::from_min_max(
                pos2(r.min.x + s.x as f32 / iw as f32 * r.width(), r.min.y + s.y as f32 / ih as f32 * r.height()),
                pos2(r.min.x + (s.x + s.w) as f32 / iw as f32 * r.width(), r.min.y + (s.y + s.h) as f32 / ih as f32 * r.height()));
            let p = ui.painter_at(r);
            if self.step == 2 { for s in &self.sel_protect { p.rect_stroke(to_screen(*s), 0.0, (1.5, Color32::from_rgb(255, 120, 60)), StrokeKind::Inside); } }
            for (sel, col) in [(self.sel_crop, Color32::YELLOW), (self.sel_bg, Color32::LIGHT_BLUE), (self.sel_white, Color32::WHITE), (live, Color32::LIGHT_GREEN)] {
                if let Some(s) = sel { p.rect_stroke(to_screen(s), 0.0, (1.5, col), StrokeKind::Inside); }
            }
            if let Some((x, y)) = self.txt_at.filter(|_| self.pick == Some(Pick::TextLeader)) {
                p.circle_stroke(pos2(r.min.x + x / iw as f32 * r.width(), r.min.y + y / ih as f32 * r.height()), 4.0, (1.5, Color32::LIGHT_GREEN));
            }
            // What a click or drag will set, so it never lands somewhere unexpected. Drags only on steps whose tools use a
            // selection (Prepare 1, Background 2, Colour 3, Stretch 4); Stack and Finish have none. Picks on any step.
            let msg = match self.pick {
                Some(Pick::GhsSp) => ("Click on the image to set the GHS focus brightness (SP)".to_string(), Color32::LIGHT_GREEN),
                Some(Pick::TextAt) => ("Click on the image where the text's top-left corner goes".to_string(), Color32::LIGHT_GREEN),
                Some(Pick::TextLeader) => ("Click on the image where the leader line points".to_string(), Color32::LIGHT_GREEN),
                None => {
                    if !(1..=4).contains(&self.step) { return; }
                    let (what, col) = match self.sel_target {
                        SelTarget::Crop => ("crop area", Color32::YELLOW), SelTarget::Background => ("background sample", Color32::LIGHT_BLUE),
                        SelTarget::White => ("white reference", Color32::WHITE), SelTarget::Protect => ("protected area", Color32::from_rgb(255, 120, 60)),
                    };
                    (format!("Drag on the image to set the {what}"), col)
                }
            };
            let (msg, col) = msg;
            let g = ui.painter().layout_no_wrap(msg, egui::FontId::proportional(12.0), t::TEXT);
            let at = pos2(avail.left() + 8.0, avail.top() + 8.0);
            let bg = egui::Rect::from_min_size(at, g.size() + vec2(26.0, 10.0));
            ui.painter().rect_filled(bg, 4, Color32::from_black_alpha(190));
            ui.painter().rect_filled(egui::Rect::from_center_size(pos2(at.x + 10.0, bg.center().y), vec2(8.0, 8.0)), 1, col);
            ui.painter().galley(at + vec2(20.0, 5.0), g, t::TEXT);
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_worker(&ctx);
        self.poll_dialog(&ctx);
        self.shortcuts(&ctx);
        t::set_busy(self.busy());
        if self.dirty { self.refresh_texture(&ctx); }
        self.top_bar(ui);
        self.status_bar(ui);
        self.rail(ui);
        if !self.show_welcome() { self.step_panel(ui); }
        self.canvas(ui, &ctx);
        self.splash(&ctx);
        self.about_window(&ctx);
    }
}

impl App {
    /// Launch splash: the brand image over the whole window for ~2 s, fading out; a click or key dismisses it early.
    fn splash(&mut self, ctx: &egui::Context) {
        let Some(t0) = self.splash else { return };
        let age = t0.elapsed().as_secs_f32();
        let dismissed = ctx.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })));
        if age > 2.2 || (dismissed && age > 0.3) { self.splash = None; return; }
        let alpha = (1.0 - (age - 1.7) / 0.5).clamp(0.0, 1.0);
        let tex = self.splash_texture(ctx);
        let screen = ctx.content_rect();
        let tint = egui::Color32::from_white_alpha((alpha * 255.0) as u8);
        egui::Area::new(egui::Id::NULL.with("splash")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter().rect_filled(rect, 0.0, t::WINDOW.gamma_multiply(alpha));
            // keep the 16:9 art uncropped: fit inside the window, centred
            let s = (rect.width() / 800.0).min(rect.height() / 450.0);
            let img = egui::Rect::from_center_size(rect.center(), egui::vec2(800.0, 450.0) * s);
            ui.painter().image(tex.id(), img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), tint);
            // version bottom-left; the photo credit sits bottom-right in the art (800x450 units)
            let at = img.min + egui::vec2(24.0, 428.0) * s;
            ui.painter().text(at, egui::Align2::LEFT_CENTER, format!("Beta {}", env!("CARGO_PKG_VERSION")), egui::FontId::proportional(12.5 * s), t::WEAK.gamma_multiply(alpha));
        });
        ctx.request_repaint();
    }
}
