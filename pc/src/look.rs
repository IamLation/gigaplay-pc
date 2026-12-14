use std::{collections::HashMap, sync::Arc};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle,
    Vec2, pos2, vec2,
};

use crate::glyph::{self, Glyph};

pub const INK: Color32 = Color32::from_rgb(0x0c, 0x0d, 0x10);
pub const CARD: Color32 = Color32::from_rgb(0x1a, 0x1b, 0x20);
pub const CARD_2: Color32 = Color32::from_rgb(0x22, 0x23, 0x29);
pub const CARD_3: Color32 = Color32::from_rgb(0x2c, 0x2d, 0x34);
const KEY: Color32 = CARD_3;
const KEY_DOWN: Color32 = Color32::from_rgb(0x38, 0x39, 0x42);
const WHITE_DOWN: Color32 = Color32::from_rgb(0xcf, 0xcf, 0xd1);
/// White at 7% and 12%, premultiplied.
pub const LINE: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
pub const LINE_2: Color32 = Color32::from_rgba_premultiplied(31, 31, 31, 31);
pub const FG: Color32 = Color32::from_rgb(0xf4, 0xf4, 0xf5);
pub const FG_2: Color32 = Color32::from_rgb(0xcb, 0xcb, 0xd3);
pub const FG_3: Color32 = Color32::from_rgb(0x96, 0x96, 0xa1);
pub const ACCENT: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);
pub const ONLINE: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
pub const PC: Color32 = Color32::from_rgb(0xf4, 0x72, 0xb6);

pub const SIDE: f32 = 32.0;
const KEY_RADIUS: u8 = 12;
const PRESSED: f32 = 0.96;
pub const KEY_S: f32 = 48.0;
pub const KEY_M: f32 = 56.0;

pub fn fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let faces: [(&str, &'static [u8]); 4] = [
        ("inter-500", include_bytes!("../res/fonts/Inter-Medium.ttf")),
        ("inter-600", include_bytes!("../res/fonts/Inter-SemiBold.ttf")),
        ("inter-700", include_bytes!("../res/fonts/Inter-Bold.ttf")),
        ("mono-500", include_bytes!("../res/fonts/JetBrainsMono-Medium.ttf")),
    ];
    for (name, bytes) in faces {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    let fallbacks: Vec<String> = windows_faces()
        .into_iter()
        .filter_map(|file| {
            let bytes = std::fs::read(crate::win::windows_dir().join("Fonts").join(file)).ok()?;
            fonts.font_data.insert(file.into(), Arc::new(FontData::from_owned(bytes)));
            Some(file.to_string())
        })
        .collect();
    for (family, face) in [
        (FontFamily::Proportional, "inter-500"),
        (FontFamily::Monospace, "mono-500"),
        (FontFamily::Name("semi".into()), "inter-600"),
        (FontFamily::Name("bold".into()), "inter-700"),
        (FontFamily::Name("sign".into()), "mono-500"),
    ] {
        fonts.families.insert(family, std::iter::once(face.to_string()).chain(fallbacks.iter().cloned()).collect());
    }
    ctx.set_fonts(fonts);
}

/// For what Inter lacks, like a folder named in another script: Segoe UI, and on a Chinese,
/// Japanese or Korean Windows its own face (13 to 21 MB, so only there).
fn windows_faces() -> Vec<&'static str> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    let locale = crate::win::reg_text(HKEY_CURRENT_USER, r"Control Panel\International", "LocaleName").unwrap_or_default().to_lowercase();
    let cjk = match locale.split('-').next() {
        Some("ja") => Some("YuGothM.ttc"),
        Some("ko") => Some("malgun.ttf"),
        Some("zh") if ["-tw", "-hk", "-mo", "-hant"].iter().any(|t| locale.contains(t)) => Some("msjh.ttc"),
        Some("zh") => Some("msyh.ttc"),
        _ => None,
    };
    std::iter::once("segoeui.ttf").chain(cjk).collect()
}

pub fn medium(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semi".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn sign(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("sign".into()))
}

#[allow(clippy::too_many_arguments)]
pub fn layout(painter: &Painter, text: &str, font: FontId, color: Color32, width: f32, line: f32, spacing: f32, align: egui::Align) -> Arc<egui::Galley> {
    let size = font.size;
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat { font_id: font, color, line_height: Some((size * line).round()), extra_letter_spacing: size * spacing, ..Default::default() },
    );
    job.wrap.max_width = width;
    job.halign = align;
    painter.layout_job(job)
}

/// Text centred under `top`; returns its height.
pub fn centred(painter: &Painter, top: Pos2, text: &str, font: FontId, color: Color32, width: f32, line: f32) -> f32 {
    let galley = layout(painter, text, font, color, width, line, 0.0, egui::Align::Center);
    let rect = galley.rect;
    painter.galley(pos2(top.x - rect.center().x, top.y - rect.min.y), galley, color);
    rect.height()
}

pub fn left(painter: &Painter, at: Pos2, text: &str, font: FontId, color: Color32, width: f32, line: f32) -> f32 {
    let galley = layout(painter, text, font, color, width, line, 0.0, egui::Align::LEFT);
    let height = galley.rect.height();
    painter.galley(at, galley, color);
    height
}

pub fn glyph(painter: &Painter, which: Glyph, center: Pos2, size: f32, color: Color32) {
    let ctx = painter.ctx();
    let px = (size * ctx.pixels_per_point()).round().max(1.0) as usize;
    let cache = Id::new("gigaplay-glyphs");
    let found = ctx.data_mut(|d| d.get_temp_mut_or_default::<HashMap<(Glyph, usize), TextureHandle>>(cache).get(&(which, px)).cloned());
    let texture = found.unwrap_or_else(|| {
        let texture = ctx.load_texture(format!("glyph-{which:?}-{px}"), glyph::mask(which, px), egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.get_temp_mut_or_default::<HashMap<(Glyph, usize), TextureHandle>>(cache).insert((which, px), texture.clone()));
        texture
    });
    painter.image(texture.id(), Rect::from_center_size(center, Vec2::splat(size)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), color);
}

pub fn badge(painter: &Painter, center: Pos2, fill: Color32, sign: Option<(Glyph, Color32)>, online: bool) {
    const R: f32 = 32.0;
    painter.circle_filled(center, R, fill);
    if let Some((which, color)) = sign {
        glyph(painter, which, center, 28.0, color);
    }
    if online {
        let dot = center + Vec2::splat(R * std::f32::consts::FRAC_1_SQRT_2);
        painter.circle_filled(dot, 14.0, INK);
        painter.circle_filled(dot, 10.5, ONLINE);
    }
}

pub fn group(painter: &Painter, rect: Rect) {
    painter.rect_filled(rect, CornerRadius::same(16), CARD);
    painter.rect_stroke(rect, CornerRadius::same(16), Stroke::new(1.0_f32, LINE), StrokeKind::Inside);
}

pub fn divider(painter: &Painter, y: f32, from: f32, to: f32) {
    painter.line_segment([pos2(from, y), pos2(to, y)], Stroke::new(1.0_f32, LINE));
}

pub fn spinner(painter: &Painter, center: Pos2, radius: f32, time: f64, color: Color32, track: Color32) {
    let start = (time * 5.0) as f32;
    let points: Vec<Pos2> = (0..=28)
        .map(|i| {
            let a = start + i as f32 / 28.0 * std::f32::consts::PI * 1.5;
            center + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    painter.circle_stroke(center, radius, Stroke::new(2.4_f32, track));
    painter.add(egui::Shape::line(points, Stroke::new(2.4_f32, color)));
    painter.ctx().request_repaint();
}

/// Windows' "Animation effects" switch, as the window opened.
fn animations_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
        let mut on: i32 = 1;
        let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut i32 as *mut _, 0) };
        ok == 0 || on != 0
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    White,
    Graphite,
    Quiet,
}

pub struct Key<'a> {
    pub label: &'a str,
    pub kind: Kind,
    pub glyph: Option<Glyph>,
    pub enabled: bool,
    pub waiting: bool,
    /// The glyph alone: the label is its name for a screen reader.
    bare: bool,
}

impl<'a> Key<'a> {
    pub fn new(label: &'a str, kind: Kind) -> Self {
        Self { label, kind, glyph: None, enabled: true, waiting: false, bare: false }
    }

    pub fn icon(glyph: Glyph, label: &'a str, kind: Kind) -> Self {
        Self { glyph: Some(glyph), bare: true, ..Self::new(label, kind) }
    }

    pub fn glyph(self, glyph: Glyph) -> Self {
        Self { glyph: Some(glyph), ..self }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub fn waiting(self, waiting: bool) -> Self {
        Self { waiting, ..self }
    }

    /// True when pressed. `salt` names it, so its focus stays while its label changes.
    pub fn show(self, ui: &mut egui::Ui, salt: &str, rect: Rect) -> bool {
        let live = self.enabled && !self.waiting;
        let resp = ui.interact(rect, ui.id().with(("key", salt)), if live { Sense::click() } else { Sense::hover() });
        let (label, kind) = (self.label.to_owned(), self.kind);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, live, &label));
        let down = live && resp.is_pointer_button_down_on();
        let moving = animations_on();
        let t = if moving { ui.ctx().animate_bool_with_time_and_easing(resp.id.with("down"), down, if down { 0.09 } else { 0.28 }, emath_ease) } else { 0.0 };
        let face = if kind == Kind::Quiet { rect } else { Rect::from_center_size(rect.center(), rect.size() * (1.0 - (1.0 - PRESSED) * t)) };
        let radius = CornerRadius::same(KEY_RADIUS);
        let fade = |c: Color32| if self.enabled { c } else { c.gamma_multiply(0.4) };
        let pressed = |c: Color32, to: Color32| if down { to } else { c };
        let painter = ui.painter();
        let text = match kind {
            Kind::White => {
                painter.rect_filled(face, radius, fade(pressed(FG, WHITE_DOWN)));
                fade(INK)
            }
            Kind::Graphite => {
                painter.rect_filled(face, radius, fade(pressed(KEY, KEY_DOWN)));
                painter.rect_stroke(face, radius, Stroke::new(1.0_f32, fade(LINE_2)), StrokeKind::Inside);
                let r = KEY_RADIUS as f32;
                painter.line_segment([pos2(face.min.x + r, face.min.y + 1.5), pos2(face.max.x - r, face.min.y + 1.5)], Stroke::new(1.0_f32, fade(LINE)));
                fade(FG)
            }
            Kind::Quiet => {
                if down {
                    painter.rect_filled(face, radius, LINE_2);
                }
                fade(if down { FG } else { FG_2 })
            }
        };
        if self.waiting {
            spinner(painter, face.center(), 9.0, ui.input(|i| i.time), text, text.gamma_multiply(0.3));
        } else if let (true, Some(which)) = (self.bare, self.glyph) {
            glyph(painter, which, face.center(), 24.0, text);
        } else {
            let words = painter.layout_no_wrap(self.label.to_owned(), semi(17.0), text);
            let icon = if self.glyph.is_some() { 24.0 + 8.0 } else { 0.0 };
            let x = face.center().x - (icon + words.size().x) / 2.0;
            if let Some(which) = self.glyph {
                glyph(painter, which, pos2(x + 12.0, face.center().y), 24.0, text);
            }
            painter.galley(pos2(x + icon, face.center().y - words.size().y / 2.0), words, text);
        }
        if resp.has_focus() {
            painter.rect_stroke(rect.expand(2.0), CornerRadius::same(KEY_RADIUS + 2), Stroke::new(2.0_f32, FG.gamma_multiply(0.55)), StrokeKind::Outside);
        }
        if live && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        live && resp.clicked()
    }
}

pub fn switch(ui: &mut egui::Ui, salt: &str, center: Pos2, on: bool, label: &str) -> bool {
    let target = Rect::from_center_size(center, vec2(54.0, 48.0));
    let resp = ui.interact(target, ui.id().with(("switch", salt)), Sense::click());
    let label = label.to_owned();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, &label));
    let t = if animations_on() {
        ui.ctx().animate_bool_with_time_and_easing(resp.id.with("on"), on, 0.28, emath_ease)
    } else if on {
        1.0
    } else {
        0.0
    };
    let painter = ui.painter();
    let track = Rect::from_center_size(center, vec2(54.0, 32.0));
    let radius = CornerRadius::same(16);
    painter.rect_filled(track, radius, CARD_3.lerp_to_gamma(ACCENT, t));
    if t < 1.0 {
        painter.rect_stroke(track, radius, Stroke::new(1.0_f32, LINE_2.gamma_multiply(1.0 - t)), StrokeKind::Inside);
    }
    let knob = pos2(track.min.x + 4.0 + 12.0 + 22.0 * t, center.y);
    painter.circle_filled(knob + vec2(0.0, 2.0), 12.0, Color32::from_black_alpha(90));
    painter.circle_filled(knob, 12.0, FG);
    if resp.has_focus() {
        painter.rect_stroke(track.expand(2.0), CornerRadius::same(18), Stroke::new(2.0_f32, FG.gamma_multiply(0.55)), StrokeKind::Outside);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// The keys' curve, cubic-bezier(0.2, 0.7, 0.2, 1), near enough.
fn emath_ease(t: f32) -> f32 {
    egui::emath::easing::cubic_out(t)
}

pub fn row(ui: &mut egui::Ui, x: f32, y: f32, width: f32, height: f32, keys: Vec<(&str, Key)>) -> Option<usize> {
    let n = keys.len().max(1) as f32;
    let each = (width - 8.0 * (n - 1.0)) / n;
    let mut pressed = None;
    for (i, (salt, key)) in keys.into_iter().enumerate() {
        let rect = Rect::from_min_size(pos2(x + i as f32 * (each + 8.0), y), vec2(each, height));
        if key.show(ui, salt, rect) {
            pressed = Some(i);
        }
    }
    pressed
}

pub fn brand(painter: &Painter, left: Pos2, mark: &Option<TextureHandle>) {
    const MARK: f32 = 32.0;
    if let Some(t) = mark {
        painter.image(
            t.id(),
            Rect::from_min_size(pos2(left.x, left.y - MARK / 2.0), Vec2::splat(MARK)),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    let words = layout(painter, "Gigaplay", bold(20.0), FG, f32::INFINITY, 1.0, -0.02, egui::Align::LEFT);
    let at = pos2(left.x + MARK + 12.0, left.y - words.rect.height() / 2.0);
    painter.galley(at, words, FG);
}

pub fn meta(painter: &Painter, at: Pos2, align: Align2, text: &str) {
    painter.text(at, align, text, medium(14.0), FG_3);
}
