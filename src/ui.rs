//! The look shared by our windows, and small building blocks.
use eframe::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Response, RichText, Stroke, Ui, Vec2, vec2};
use std::cell::RefCell;
use std::sync::Arc;

pub const BACK: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x21);
pub const CARD: Color32 = Color32::from_rgb(0x25, 0x28, 0x2d);
pub const LINE: Color32 = Color32::from_rgb(0x3b, 0x3f, 0x47);
pub const DIM: Color32 = Color32::from_rgb(0xa0, 0xa6, 0xb0);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
pub const BLUE: Color32 = Color32::from_rgb(0x0a, 0x6c, 0xd6);
pub const LINK: Color32 = Color32::from_rgb(0x8a, 0xb4, 0xf8);
pub const GREEN: Color32 = Color32::from_rgb(0x2a, 0x8c, 0x3c);
pub const RED: Color32 = Color32::from_rgb(0xc4, 0x31, 0x35);
pub const WARN: Color32 = Color32::from_rgb(0xff, 0xb4, 0x54);

pub fn digits(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("digits".into()))
}

pub fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let data = egui::FontData::from_static(include_bytes!("../assets/digits.ttf"));
    fonts.font_data.insert("digits".into(), Arc::new(data));
    fonts.families.insert(FontFamily::Name("digits".into()), vec!["digits".into(), "Ubuntu-Light".into()]);
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark)); // the title bar
    ctx.all_styles_mut(|s| {
        for (kind, size) in [(egui::TextStyle::Body, 15.0), (egui::TextStyle::Button, 15.0), (egui::TextStyle::Heading, 18.0), (egui::TextStyle::Small, 12.5)] {
            s.text_styles.insert(kind, FontId::proportional(size));
        }
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.icon_width = 19.0;
        s.spacing.icon_width_inner = 11.0;
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BACK;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.extreme_bg_color = Color32::from_rgb(0x12, 0x13, 0x16);
        v.selection.bg_fill = BLUE;
        v.slider_trailing_fill = true;
        for (w, fill) in [(&mut v.widgets.inactive, 0x34), (&mut v.widgets.hovered, 0x42), (&mut v.widgets.active, 0x4c), (&mut v.widgets.open, 0x42)] {
            w.bg_fill = Color32::from_rgb(fill, fill + 4, fill + 11);
            w.weak_bg_fill = w.bg_fill;
            w.bg_fill = Color32::from_rgb(fill + 0x1c, fill + 0x20, fill + 0x28); // tick boxes and sliders
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = CornerRadius::same(7);
            w.expansion = 0.0;
        }
    });
}

pub fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/gridlock-128.png")).expect("our own icon")
}

pub fn button(ui: &mut Ui, name: &str, text: &str) -> Response {
    mark(name, ui.button(text))
}

pub fn button_if(ui: &mut Ui, on: bool, name: &str, text: &str) -> Response {
    mark(name, ui.add_enabled(on, egui::Button::new(text)))
}

pub fn filled(ui: &mut Ui, on: bool, name: &str, text: &str, fill: Color32) -> Response {
    mark(name, ui.add_enabled(on, egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(fill)))
}

/// A switch, like on a phone.
pub fn toggle(ui: &mut Ui, name: &str, on: &mut bool) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(40.0, 22.0), egui::Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let t = ui.ctx().animate_bool(r.id, *on);
    ui.painter().rect_filled(rect, 11.0, if *on { BLUE } else { Color32::from_rgb(0x4a, 0x4f, 0x58) });
    ui.painter().circle_filled(egui::pos2(rect.left() + 11.0 + 18.0 * t, rect.center().y), 8.0, Color32::WHITE);
    mark(name, r)
}

/// One line of text that ends in "…" when there is no room for it.
pub fn clipped(ui: &Ui, at: egui::Pos2, align: Align2, width: f32, text: &str, size: f32, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let g = ui.painter().layout_job(job);
    let at = align.anchor_size(at, g.size());
    ui.painter().galley(at.min, g, color);
}

pub fn dim(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(DIM).size(13.5)).wrap());
}

/// A titled box of settings.
pub fn group<R>(ui: &mut Ui, title: &str, hint: &str, inside: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(6.0);
    if !title.is_empty() {
        ui.label(RichText::new(title).size(17.0));
    }
    if !hint.is_empty() {
        dim(ui, hint);
    }
    let r = egui::Frame::new().fill(CARD).corner_radius(10).inner_margin(12).show(ui, |ui| {
        ui.set_width(ui.available_width());
        inside(ui)
    });
    r.inner
}

pub fn row<R>(ui: &mut Ui, title: &str, hint: &str, right: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(34.0);
        if hint.is_empty() {
            ui.label(title);
        } else {
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - 260.0).max(120.0));
                ui.label(title);
                dim(ui, hint);
            });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right).inner
    }).inner
}

pub fn size_of(ui: &Ui) -> Vec2 {
    ui.ctx().content_rect().size()
}

// ------------------------------------------------------------------ for the tests
thread_local!(static MARKS: RefCell<Vec<(String, [f32; 4])>> = const { RefCell::new(vec![]) });

/// Remember where a control is, so a test can click it for real.
pub fn mark(name: &str, r: Response) -> Response {
    if std::env::var_os("GRIDLOCK_MARKS").is_some() && !name.is_empty() {
        let k = r.rect.intersect(r.interact_rect);
        if k.is_positive() {
            MARKS.with_borrow_mut(|m| m.push((name.into(), [k.left(), k.top(), k.width(), k.height()])));
        }
    }
    r
}

/// Called once per frame: writes where everything is, if a test asked for it.
pub fn write_marks(state: serde_json::Value) {
    let Some(path) = std::env::var_os("GRIDLOCK_MARKS") else { return };
    let marks: serde_json::Map<String, serde_json::Value> =
        MARKS.take().into_iter().map(|(n, r)| (n, serde_json::json!(r))).collect();
    let tmp = std::path::PathBuf::from(&path).with_extension("tmp");
    let text = serde_json::json!({"marks": marks, "state": state}).to_string();
    let _ = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(tmp, path));
}
