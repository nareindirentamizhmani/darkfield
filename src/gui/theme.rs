//! "Dark observatory" look: palette, egui style, and the few shared widgets the step panels use.
//! Colours are the approved mockup's (2026-11-29); dim neutral chrome so the image is the hero.
use eframe::egui::{self, AtomExt, Color32 as C, CornerRadius, FontId, Margin, RichText, Sense, Stroke, StrokeKind, TextStyle, Ui, vec2};

pub const WINDOW: C = C::from_rgb(0x0D, 0x0E, 0x11);
pub const RAIL: C = C::from_rgb(0x11, 0x13, 0x17);
pub const PANEL: C = C::from_rgb(0x14, 0x16, 0x1B);
pub const WIDGET: C = C::from_rgb(0x1B, 0x1E, 0x24);
pub const BORDER: C = C::from_rgb(0x23, 0x26, 0x2D);
pub const BORDER2: C = C::from_rgb(0x2B, 0x2F, 0x37);
pub const TEXT: C = C::from_rgb(0xC8, 0xCC, 0xD3);
pub const STRONG: C = C::from_rgb(0xE4, 0xE6, 0xEA);
pub const WEAK: C = C::from_rgb(0x8F, 0x95, 0xA0);
pub const TEXT2: C = C::from_rgb(0xA3, 0xA8, 0xB1);
pub const ACCENT: C = C::from_rgb(0xC8, 0x55, 0x3D);
pub const ON_ACCENT: C = C::from_rgb(0x0A, 0x05, 0x04); // 4.65:1 on ACCENT at 14 px
pub const ACCENT_TINT: C = C::from_rgb(0x3A, 0x26, 0x20);
pub const ACCENT_TEXT: C = C::from_rgb(0xF0, 0xA0, 0x8A);
pub const LINK: C = C::from_rgb(0xE0, 0x7A, 0x5F);
pub const CANVAS: C = C::from_rgb(0x08, 0x09, 0x0B);
pub const CHIP_LINEAR: (C, C) = (C::from_rgb(0x1E, 0x2A, 0x33), C::from_rgb(0x8F, 0xC1, 0xE3));
pub const WARN: C = C::from_rgb(0xE8, 0xA0, 0x60);
pub const ERROR: C = C::from_rgb(0xE5, 0x6B, 0x5D);

/// Set once at startup. Dark is forced: egui otherwise follows the OS and a light-mode Mac would get the light style.
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        use TextStyle::*;
        s.text_styles = [(Small, 12.0), (Body, 14.0), (Button, 14.0), (Heading, 20.0)].into_iter()
            .map(|(t, z)| (t, FontId::proportional(z))).chain([(Monospace, FontId::monospace(12.5))]).collect();
        let sp = &mut s.spacing;
        sp.item_spacing = vec2(8.0, 6.0);
        sp.button_padding = vec2(10.0, 5.0);
        sp.interact_size = vec2(40.0, 26.0);
        sp.window_margin = Margin::same(12);
        sp.indent = 14.0;
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        let r = CornerRadius::same(4);
        let wv = |bg: C, weak: C, stroke: C, fg: C| egui::style::WidgetVisuals { bg_fill: bg, weak_bg_fill: weak, bg_stroke: Stroke::new(1.0, stroke), corner_radius: r, fg_stroke: Stroke::new(1.0, fg), expansion: 0.0 };
        // inactive.bg_fill is also the slider rail and checkbox box, so it must stand off a WIDGET-coloured card.
        v.widgets.noninteractive = wv(PANEL, PANEL, BORDER, TEXT);
        v.widgets.inactive = wv(BORDER2, WIDGET, BORDER2, TEXT);
        v.widgets.hovered = wv(C::from_rgb(0x3A, 0x3F, 0x49), C::from_rgb(0x23, 0x27, 0x2E), C::from_rgb(0x3A, 0x3F, 0x49), STRONG);
        v.widgets.active = wv(ACCENT, C::from_rgb(0x2A, 0x2D, 0x35), ACCENT, STRONG);
        v.widgets.open = v.widgets.hovered;
        v.selection = egui::style::Selection { bg_fill: ACCENT_TINT, stroke: Stroke::new(1.0, ACCENT_TEXT) };
        v.weak_text_color = Some(WEAK);
        v.hyperlink_color = LINK;
        v.faint_bg_color = C::from_rgb(0x18, 0x1A, 0x1F);
        v.extreme_bg_color = WINDOW;
        v.code_bg_color = WIDGET;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERROR;
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER2);
        v.window_corner_radius = CornerRadius::same(6);
        v.menu_corner_radius = r;
        v.slider_trailing_fill = true;
        v.collapsing_header_frame = false;
    });
}

pub fn label(t: impl Into<String>, size: f32, c: C) -> RichText { RichText::new(t).size(size).color(c) }
/// Wrapped secondary text (hints, one-line purposes).
pub fn hint(ui: &mut Ui, t: impl Into<String>) { ui.add(egui::Label::new(label(t, 12.5, TEXT2)).wrap()); }

/// A tool: plain name, the PixInsight term second, one line of what it does, then its controls.
pub fn card<R>(ui: &mut Ui, name: &str, pi: &str, what: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new().fill(WIDGET).stroke(Stroke::new(1.0, BORDER2)).corner_radius(6).inner_margin(14).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(label(name, 15.0, STRONG));
            // `pi` (the equivalent tool name in other software) is kept in the call sites for the docs but not shown
            let _ = pi;
        });
        if !what.is_empty() { hint(ui, what); }
        add(ui)
    }).inner
}

// Label of the running background edit job, set once per frame by the App (UI thread only), so every action button
// greys out without threading a flag through each card.
thread_local! { static BUSY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
pub fn set_busy(label: Option<&str>) { BUSY.with(|b| *b.borrow_mut() = label.map(str::to_string)); }
pub fn busy() -> Option<String> { BUSY.with(|b| b.borrow().clone()) }
/// Hover text on an action disabled by a running job.
pub fn busy_tip(l: &str) -> String { format!("Busy: {l}. Cancel it in the status bar.") }

/// Height shared by every non-primary control in a card (secondary buttons, file buttons, pills), so rows line up.
pub const ROW_H: f32 = 30.0;

/// Secondary button: the one style for every action in a card that isn't the card's main (primary) button.
/// Disabled while a job runs when `edits` is true.
pub fn secondary(ui: &mut Ui, enabled: bool, t: &str) -> egui::Response {
    ui.add_enabled(enabled, egui::Button::new(label(t, 13.0, TEXT)).fill(WIDGET).stroke(Stroke::new(1.0, BORDER2))
        .corner_radius(5).min_size(vec2(0.0, ROW_H)))
}

/// Secondary action that edits the image: disabled while a job runs.
pub fn action(ui: &mut Ui, enabled: bool, t: &str) -> egui::Response {
    let b = busy();
    let r = secondary(ui, enabled && b.is_none(), t);
    if let Some(l) = b { r.on_disabled_hover_text(busy_tip(&l)) } else { r }
}

/// Small text-style button for clear / reset / presets: never competes with real actions.
pub fn link(ui: &mut Ui, t: &str) -> egui::Response {
    ui.add(egui::Button::new(label(t, 12.5, ACCENT_TEXT)).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Label column + content on one line: the single layout for "Saves to / Match to / Palette / Operand images…".
pub const LABEL_W: f32 = 104.0;
pub fn row<R>(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(ROW_H);
        let (r, _) = ui.allocate_exact_size(vec2(LABEL_W, ROW_H), Sense::hover());
        ui.painter().text(egui::pos2(r.left(), r.center().y), egui::Align2::LEFT_CENTER, name, FontId::proportional(12.5), TEXT2);
        add(ui)
    }).inner
}

/// The tool's main action: full width, accent fill; neutral when disabled (dimmed accent reads as broken).
pub fn primary(ui: &mut Ui, enabled: bool, t: &str) -> egui::Response {
    let w = ui.available_width();
    primary_sized(ui, enabled, t, w)
}
pub fn primary_sized(ui: &mut Ui, enabled: bool, t: &str, w: f32) -> egui::Response {
    let busy = busy();
    let enabled = enabled && busy.is_none();
    let b = if enabled { egui::Button::new(label(t, 14.0, ON_ACCENT).atom_grow(true)).fill(ACCENT).stroke(Stroke::NONE) }
        else { egui::Button::new(label(t, 14.0, WEAK).atom_grow(true)).fill(PANEL).stroke(Stroke::new(1.0, BORDER)) };
    let r = ui.add_enabled(enabled, b.min_size(vec2(w, 36.0)));
    if let Some(l) = busy { r.on_disabled_hover_text(busy_tip(&l)) } else { r }
}
/// Pill toggle (tabs, method chips, "Select on image"): bordered when off, accent tint when on.
pub fn pill(ui: &mut Ui, on: bool, t: &str) -> egui::Response {
    ui.add(egui::Button::selectable(on, t).frame_when_inactive(true).corner_radius(15).min_size(vec2(0.0, ROW_H)))
}

/// Collapsed fold-out holding every parameter beyond the key ones.
pub fn advanced<R>(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui) -> R) {
    ui.separator();
    egui::CollapsingHeader::new(label("Advanced", 13.0, TEXT)).id_salt(id).show(ui, |ui| { ui.spacing_mut().item_spacing.y = 6.0; add(ui); });
}

/// Label above, control at full width, the same plain explanation on hover of both.
/// (Slider::text puts the label to the right, where long names clip at panel width.)
pub fn field(ui: &mut Ui, name: &str, tip: &str, w: impl egui::Widget) -> egui::Response {
    ui.label(label(name, 12.5, TEXT2)).on_hover_text(tip);
    ui.scope(|ui| { ui.spacing_mut().slider_width = (ui.available_width() - 76.0).max(80.0); ui.add(w) }).inner.on_hover_text(tip)
}

pub fn combo(ui: &mut Ui, id: &str, name: &str, tip: &str, selected: impl Into<egui::WidgetText>, f: impl FnOnce(&mut Ui)) {
    ui.label(label(name, 12.5, TEXT2)).on_hover_text(tip);
    egui::ComboBox::from_id_salt(id).width(ui.available_width()).selected_text(selected).show_ui(ui, f).response.on_hover_text(tip);
}

pub fn chip(ui: &mut Ui, t: &str, (bg, fg): (C, C)) {
    egui::Frame::new().fill(bg).corner_radius(10).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| ui.label(label(t, 11.5, fg)));
}

/// Two-line option button (one of a small set, e.g. Glow / Dark corners).
pub fn choice(ui: &mut Ui, w: f32, on: bool, title: &str, sub: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 50.0), Sense::click());
    let (fill, stroke, tc, sc) = if on { (ACCENT_TINT, ACCENT, C::from_rgb(0xF0, 0xD2, 0xC8), C::from_rgb(0xD8, 0xB0, 0xA4)) }
        else { (if resp.hovered() { C::from_rgb(0x21, 0x24, 0x2B) } else { WIDGET }, BORDER2, TEXT, WEAK) };
    let p = ui.painter();
    p.rect(rect, 4, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
    p.text(rect.min + vec2(10.0, 8.0), egui::Align2::LEFT_TOP, title, FontId::proportional(13.5), tc);
    p.text(rect.min + vec2(10.0, 28.0), egui::Align2::LEFT_TOP, sub, FontId::proportional(11.5), sc);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Big two-line choice (welcome screen).
pub fn big_action(ui: &mut Ui, w: f32, title: &str, sub: &str, primary: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 104.0), Sense::click());
    let hov = resp.hovered();
    let (fill, stroke, tc) = match (primary, hov) {
        (true, _) => (if hov { C::from_rgb(0x46, 0x2C, 0x24) } else { ACCENT_TINT }, ACCENT, C::from_rgb(0xF0, 0xD2, 0xC8)),
        (false, h) => (if h { C::from_rgb(0x21, 0x24, 0x2B) } else { WIDGET }, BORDER2, STRONG),
    };
    let p = ui.painter();
    p.rect(rect, 6, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
    let t = p.layout(title.into(), FontId::proportional(16.0), tc, w - 32.0);
    let s = p.layout(sub.into(), FontId::proportional(12.5), if primary { C::from_rgb(0xD8, 0xB0, 0xA4) } else { TEXT2 }, w - 32.0);
    p.galley(rect.min + vec2(16.0, 16.0), t, tc);
    p.galley(rect.min + vec2(16.0, 44.0), s, TEXT2);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Square top-bar icon button drawn with the painter (no font glyphs, so it renders the same everywhere).
/// `draw` paints inside the 18 px glyph box using the hover-aware colour.
pub fn icon_button(ui: &mut Ui, tip: &str, draw: impl FnOnce(&egui::Painter, egui::Rect, C)) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 30.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(6), if hot { BORDER2 } else { WIDGET }, Stroke::new(1.0, if hot { WEAK } else { BORDER2 }), StrokeKind::Inside);
    draw(p, egui::Rect::from_center_size(rect.center(), vec2(18.0, 18.0)), if hot { STRONG } else { TEXT });
    resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// House outline: roof, walls, door.
pub fn draw_home(p: &egui::Painter, r: egui::Rect, c: C) {
    let st = Stroke::new(1.6, c);
    let (l, rt, t, b) = (r.left(), r.right(), r.top(), r.bottom());
    let mid = r.center().x;
    let eave = t + r.height() * 0.45;
    p.line_segment([egui::pos2(l - 1.0, eave), egui::pos2(mid, t)], st);
    p.line_segment([egui::pos2(mid, t), egui::pos2(rt + 1.0, eave)], st);
    let (wl, wr) = (l + 2.5, rt - 2.5);
    p.line_segment([egui::pos2(wl, eave + 1.0), egui::pos2(wl, b)], st);
    p.line_segment([egui::pos2(wr, eave + 1.0), egui::pos2(wr, b)], st);
    p.line_segment([egui::pos2(wl, b), egui::pos2(wr, b)], st);
    p.rect_stroke(egui::Rect::from_min_max(egui::pos2(mid - 2.2, b - 6.5), egui::pos2(mid + 2.2, b)), 0.0, st, StrokeKind::Inside);
}

/// Circled "i".
pub fn draw_info(p: &egui::Painter, r: egui::Rect, c: C) {
    p.circle_stroke(r.center(), r.width() * 0.5, Stroke::new(1.6, c));
    let x = r.center().x;
    p.circle_filled(egui::pos2(x, r.top() + r.height() * 0.30), 1.3, c);
    p.line_segment([egui::pos2(x, r.top() + r.height() * 0.45), egui::pos2(x, r.bottom() - r.height() * 0.22)], Stroke::new(1.8, c));
}

/// Folder outline (tab + body), the "open file / choose folder" glyph, drawn so it matches the other top-bar icons.
pub fn draw_folder(p: &egui::Painter, r: egui::Rect, c: C) {
    let st = Stroke::new(1.5, c);
    let (l, rt, t, b) = (r.left(), r.right(), r.top() + r.height() * 0.18, r.bottom() - r.height() * 0.12);
    let tab_r = l + r.width() * 0.42;
    let body_t = t + r.height() * 0.16;
    let pts = vec![egui::pos2(l, b), egui::pos2(l, t), egui::pos2(tab_r - 2.0, t), egui::pos2(tab_r + 1.0, body_t),
                   egui::pos2(rt, body_t), egui::pos2(rt, b), egui::pos2(l, b)];
    p.add(egui::Shape::line(pts, st));
}

/// The one button for choosing files or a folder: folder icon + label, same size and style everywhere.
/// `label` empty = icon only (compact rows); the tooltip then carries the meaning.
pub fn file_button(ui: &mut Ui, label_text: &str, tip: &str) -> egui::Response {
    let font = FontId::proportional(13.0);
    let galley = (!label_text.is_empty()).then(|| ui.painter().layout_no_wrap(label_text.to_string(), font.clone(), TEXT));
    let w = 30.0 + galley.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let busy = busy().is_some();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), if busy { Sense::hover() } else { Sense::click() });
    let hot = resp.hovered() && !busy;
    let col = if busy { WEAK } else if hot { STRONG } else { TEXT };
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(5), if hot { BORDER2 } else { WIDGET }, Stroke::new(1.0, if hot { WEAK } else { BORDER2 }), StrokeKind::Inside);
    draw_folder(p, egui::Rect::from_center_size(egui::pos2(rect.left() + 15.0, rect.center().y), vec2(15.0, 14.0)), ACCENT_TEXT);
    if let Some(g) = galley { p.galley_with_override_text_color(egui::pos2(rect.left() + 28.0, rect.center().y - g.size().y / 2.0), g, col); }
    let tip = busy_tip_or(tip);
    resp.on_hover_text(tip).on_hover_cursor(if busy { egui::CursorIcon::NotAllowed } else { egui::CursorIcon::PointingHand })
}

fn busy_tip_or(tip: &str) -> String { busy().map(|b| busy_tip(&b)).unwrap_or_else(|| tip.to_string()) }
