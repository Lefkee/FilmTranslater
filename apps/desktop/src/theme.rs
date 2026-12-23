//! `apple-design` skill token'larından (references/tokens.md, assets/apple-style.css)
//! türetilmiş yüksek kontrastlı (4.5:1+) açık/koyu tema, vektörel ikonlar ve HIG bileşenleri.

use egui::{
    Align2, Color32, Context, CornerRadius, FontId, Frame, Margin, Painter, Pos2, Rect, Response,
    RichText, Sense, Stroke, Style, TextStyle, Ui, Vec2, Visuals,
};

pub const RADIUS_PILL: u8 = 8;
pub const RADIUS_CONTROL: u8 = 10;
pub const RADIUS_CARD: u8 = 14;

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg_grouped: Color32,
    pub bg_cell: Color32,
    pub bg_well: Color32,
    pub glass_bg: Color32,
    #[allow(dead_code)]
    pub glass_border: Color32,
    pub fill_2: Color32,
    pub switch_off: Color32,
    pub segment_track: Color32,
    pub segment_selected: Color32,
    pub label: Color32,
    pub label_2: Color32,
    pub separator: Color32,
    pub accent: Color32,
    pub accent_fill: Color32,
    pub accent_text: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            // references/tokens.md & assets/apple-style.css — Açık Mod
            bg_grouped: Color32::from_rgb(0xF2, 0xF2, 0xF7),
            bg_cell: Color32::WHITE,
            bg_well: Color32::from_rgb(0xF7, 0xF7, 0xFA),
            glass_bg: Color32::from_rgba_unmultiplied(255, 255, 255, 218),
            glass_border: Color32::from_rgba_unmultiplied(60, 60, 67, 36),
            fill_2: Color32::from_rgba_unmultiplied(120, 120, 128, 31),
            switch_off: Color32::from_rgb(0xE9, 0xE9, 0xEB),
            segment_track: Color32::from_rgba_unmultiplied(118, 118, 128, 31),
            segment_selected: Color32::WHITE,
            label: Color32::BLACK,
            // 0.76 alpha: bg_grouped üzerinde 4.98:1, bg_cell üzerinde >5.4:1
            label_2: Color32::from_rgba_unmultiplied(60, 60, 67, 194),
            separator: Color32::from_rgba_unmultiplied(60, 60, 67, 46),
            accent: Color32::from_rgb(0x00, 0x7A, 0xFF),
            accent_fill: Color32::from_rgb(0x00, 0x71, 0xEC),
            accent_text: Color32::from_rgb(0x00, 0x62, 0xCE),
            // WCAG AA >= 4.5:1 beyaz arka plan üzerinde
            success: Color32::from_rgb(0x14, 0x6C, 0x2E),
            warning: Color32::from_rgb(0x8A, 0x4B, 0x00),
            danger: Color32::from_rgb(0xC6, 0x28, 0x28),
        }
    }

    pub fn dark() -> Self {
        Self {
            // Koyu gri stüdyo paleti (saf siyah yerine koyu gri katmanlar, >= 5.8:1 kontrast)
            bg_grouped: Color32::from_rgb(0x14, 0x14, 0x16),
            bg_cell: Color32::from_rgb(0x1E, 0x1E, 0x22),
            bg_well: Color32::from_rgb(0x27, 0x27, 0x2C),
            glass_bg: Color32::from_rgba_unmultiplied(28, 28, 32, 226),
            glass_border: Color32::from_rgba_unmultiplied(255, 255, 255, 30),
            fill_2: Color32::from_rgba_unmultiplied(120, 120, 128, 66),
            switch_off: Color32::from_rgb(0x3A, 0x3A, 0x40),
            segment_track: Color32::from_rgba_unmultiplied(118, 118, 128, 64),
            segment_selected: Color32::from_rgb(0x5A, 0x5A, 0x60),
            label: Color32::WHITE,
            // 0.68 alpha: koyu gri yüzeylerde >= 6.62:1
            label_2: Color32::from_rgba_unmultiplied(235, 235, 245, 174),
            separator: Color32::from_rgba_unmultiplied(92, 92, 98, 128),
            accent: Color32::from_rgb(0x0A, 0x84, 0xFF),
            accent_fill: Color32::from_rgb(0x09, 0x74, 0xDF),
            accent_text: Color32::from_rgb(0x4A, 0xA8, 0xFF),
            success: Color32::from_rgb(0x30, 0xD1, 0x58),
            warning: Color32::from_rgb(0xFF, 0xD6, 0x0A),
            danger: Color32::from_rgb(0xFF, 0x69, 0x61),
        }
    }

    pub fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }
}

pub fn apply_theme(ctx: &Context, dark: bool) {
    let p = Palette::for_mode(dark);
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = p.bg_grouped;
    visuals.window_fill = p.bg_cell;
    visuals.extreme_bg_color = p.bg_well;
    visuals.faint_bg_color = p.fill_2;

    visuals.widgets.noninteractive.bg_fill = p.bg_cell;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.label);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.inactive.bg_fill = p.fill_2;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::TRANSPARENT);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.label);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.hovered.bg_fill = if dark {
        Color32::from_rgba_unmultiplied(120, 120, 128, 84)
    } else {
        Color32::from_rgba_unmultiplied(120, 120, 128, 48)
    };
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.label);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.active.bg_fill = p.accent_fill;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent_fill);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.selection.bg_fill = p.accent_fill;
    visuals.selection.stroke = Stroke::new(1.5, p.accent);

    let mut style = Style::default();
    style.visuals = visuals;
    // macOS HIG tipografi ölçeği (varsayılan 13 pt, minimum >=11 pt; hafif ağırlık yok).
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(22.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.5));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));
    style.spacing.item_spacing = Vec2::new(SPACE_SM, SPACE_SM);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size.y = 28.0;

    let theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    ctx.set_style_of(theme, style);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    SidebarToggle,
    Dashboard,
    Film,
    PlusCircle,
    Activity,
    Users,
    Languages,
    Cpu,
    Server,
    Sliders,
    Pulse,
    Settings,
    Search,
    CheckCircle,
    AlertTriangle,
    XCircle,
    Lock,
    Play,
    Trash,
    Sparkles,
    Download,
    Bookmark,
    Close,
    Minimize,
}

/// Tüm arayüzde aynı çizgi kalınlığı (1.5 px) ve ağırlık diliyle vektörel ikon çizer.
pub fn paint_icon(painter: &Painter, rect: Rect, kind: IconKind, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.36;
    let s = Stroke::new(1.5, color);

    match kind {
        IconKind::SidebarToggle => {
            let box_r = Rect::from_center_size(c, Vec2::splat(r * 2.0));
            painter.rect_stroke(box_r, CornerRadius::same(3), s, egui::StrokeKind::Inside);
            let split_x = box_r.left() + box_r.width() * 0.36;
            painter.line_segment(
                [
                    Pos2::new(split_x, box_r.top() + 1.0),
                    Pos2::new(split_x, box_r.bottom() - 1.0),
                ],
                s,
            );
        }
        IconKind::Dashboard => {
            let half = r * 0.85;
            let gap = 1.8;
            let sz = Vec2::splat(half - gap * 0.5);
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let center =
                    c + Vec2::new(dx * (half * 0.5 + gap * 0.4), dy * (half * 0.5 + gap * 0.4));
                painter.rect_stroke(
                    Rect::from_center_size(center, sz),
                    CornerRadius::same(2),
                    s,
                    egui::StrokeKind::Inside,
                );
            }
        }
        IconKind::Film => {
            let box_r = Rect::from_center_size(c, Vec2::new(r * 2.1, r * 1.65));
            painter.rect_stroke(box_r, CornerRadius::same(3), s, egui::StrokeKind::Inside);
            let lx = box_r.left() + 3.5;
            let rx = box_r.right() - 3.5;
            painter.line_segment(
                [Pos2::new(lx, box_r.top()), Pos2::new(lx, box_r.bottom())],
                s,
            );
            painter.line_segment(
                [Pos2::new(rx, box_r.top()), Pos2::new(rx, box_r.bottom())],
                s,
            );
        }
        IconKind::PlusCircle => {
            painter.circle_stroke(c, r, s);
            let arm = r * 0.52;
            painter.line_segment([c - Vec2::X * arm, c + Vec2::X * arm], s);
            painter.line_segment([c - Vec2::Y * arm, c + Vec2::Y * arm], s);
        }
        IconKind::Activity | IconKind::Pulse => {
            let pts = [
                Pos2::new(c.x - r, c.y),
                Pos2::new(c.x - r * 0.45, c.y),
                Pos2::new(c.x - r * 0.18, c.y - r * 0.72),
                Pos2::new(c.x + r * 0.2, c.y + r * 0.68),
                Pos2::new(c.x + r * 0.48, c.y),
                Pos2::new(c.x + r, c.y),
            ];
            painter.add(egui::Shape::line(pts.to_vec(), s));
        }
        IconKind::Users => {
            painter.circle_stroke(c - Vec2::Y * (r * 0.35), r * 0.38, s);
            let arc = [
                Pos2::new(c.x - r * 0.85, c.y + r * 0.78),
                Pos2::new(c.x - r * 0.45, c.y + r * 0.25),
                Pos2::new(c.x + r * 0.45, c.y + r * 0.25),
                Pos2::new(c.x + r * 0.85, c.y + r * 0.78),
            ];
            painter.add(egui::Shape::line(arc.to_vec(), s));
        }
        IconKind::Languages => {
            let b1 =
                Rect::from_center_size(c - Vec2::new(r * 0.25, r * 0.2), Vec2::splat(r * 1.15));
            let b2 =
                Rect::from_center_size(c + Vec2::new(r * 0.28, r * 0.24), Vec2::splat(r * 1.15));
            painter.rect_stroke(b1, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.rect_stroke(b2, CornerRadius::same(2), s, egui::StrokeKind::Inside);
        }
        IconKind::Cpu => {
            let core = Rect::from_center_size(c, Vec2::splat(r * 1.35));
            painter.rect_stroke(core, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            for off in [-r * 0.32, r * 0.32] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + off, core.top()),
                        Pos2::new(c.x + off, core.top() - 2.5),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + off, core.bottom()),
                        Pos2::new(c.x + off, core.bottom() + 2.5),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        Pos2::new(core.left(), c.y + off),
                        Pos2::new(core.left() - 2.5, c.y + off),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        Pos2::new(core.right(), c.y + off),
                        Pos2::new(core.right() + 2.5, c.y + off),
                    ],
                    s,
                );
            }
        }
        IconKind::Server => {
            let top_r =
                Rect::from_center_size(c - Vec2::Y * (r * 0.45), Vec2::new(r * 2.0, r * 0.72));
            let bot_r =
                Rect::from_center_size(c + Vec2::Y * (r * 0.45), Vec2::new(r * 2.0, r * 0.72));
            painter.rect_stroke(top_r, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.rect_stroke(bot_r, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.circle_filled(Pos2::new(top_r.left() + 3.5, top_r.center().y), 1.2, color);
            painter.circle_filled(Pos2::new(bot_r.left() + 3.5, bot_r.center().y), 1.2, color);
        }
        IconKind::Sliders => {
            for (i, knob) in [(-0.55_f32, -0.35_f32), (0.0, 0.4), (0.55, -0.15)]
                .iter()
                .enumerate()
            {
                let y = c.y + knob.0 * r;
                let _ = i;
                painter.line_segment([Pos2::new(c.x - r, y), Pos2::new(c.x + r, y)], s);
                painter.circle_filled(Pos2::new(c.x + knob.1 * r, y), 2.1, color);
            }
        }
        IconKind::Settings => {
            painter.circle_stroke(c, r * 0.78, s);
            painter.circle_stroke(c, r * 0.28, s);
        }
        IconKind::Search => {
            let center = c - Vec2::splat(r * 0.16);
            painter.circle_stroke(center, r * 0.62, s);
            painter.line_segment(
                [center + Vec2::splat(r * 0.44), c + Vec2::splat(r * 0.88)],
                s,
            );
        }
        IconKind::CheckCircle => {
            painter.circle_stroke(c, r, s);
            let pts = [
                Pos2::new(c.x - r * 0.45, c.y + r * 0.02),
                Pos2::new(c.x - r * 0.1, c.y + r * 0.38),
                Pos2::new(c.x + r * 0.48, c.y - r * 0.32),
            ];
            painter.add(egui::Shape::line(pts.to_vec(), s));
        }
        IconKind::AlertTriangle => {
            let pts = [
                Pos2::new(c.x, c.y - r * 0.92),
                Pos2::new(c.x + r * 0.92, c.y + r * 0.78),
                Pos2::new(c.x - r * 0.92, c.y + r * 0.78),
                Pos2::new(c.x, c.y - r * 0.92),
            ];
            painter.add(egui::Shape::line(pts.to_vec(), s));
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - r * 0.25),
                    Pos2::new(c.x, c.y + r * 0.26),
                ],
                s,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + r * 0.5), 1.0, color);
        }
        IconKind::XCircle => {
            painter.circle_stroke(c, r, s);
            let d = r * 0.42;
            painter.line_segment([c - Vec2::splat(d), c + Vec2::splat(d)], s);
            painter.line_segment(
                [Pos2::new(c.x - d, c.y + d), Pos2::new(c.x + d, c.y - d)],
                s,
            );
        }
        IconKind::Lock => {
            let body =
                Rect::from_center_size(c + Vec2::Y * (r * 0.28), Vec2::new(r * 1.45, r * 1.1));
            painter.rect_stroke(body, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            let arc = [
                Pos2::new(c.x - r * 0.42, body.top()),
                Pos2::new(c.x - r * 0.42, c.y - r * 0.75),
                Pos2::new(c.x + r * 0.42, c.y - r * 0.75),
                Pos2::new(c.x + r * 0.42, body.top()),
            ];
            painter.add(egui::Shape::line(arc.to_vec(), s));
        }
        IconKind::Play => {
            let pts = [
                Pos2::new(c.x - r * 0.5, c.y - r * 0.72),
                Pos2::new(c.x + r * 0.75, c.y),
                Pos2::new(c.x - r * 0.5, c.y + r * 0.72),
            ];
            painter.add(egui::Shape::convex_polygon(
                pts.to_vec(),
                color,
                Stroke::NONE,
            ));
        }
        IconKind::Trash => {
            let lid_y = c.y - r * 0.55;
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.8, lid_y),
                    Pos2::new(c.x + r * 0.8, lid_y),
                ],
                s,
            );
            let bin = Rect::from_min_max(
                Pos2::new(c.x - r * 0.58, lid_y),
                Pos2::new(c.x + r * 0.58, c.y + r * 0.85),
            );
            painter.rect_stroke(bin, CornerRadius::same(2), s, egui::StrokeKind::Inside);
        }
        IconKind::Sparkles => {
            painter.line_segment([Pos2::new(c.x, c.y - r), Pos2::new(c.x, c.y + r)], s);
            painter.line_segment([Pos2::new(c.x - r, c.y), Pos2::new(c.x + r, c.y)], s);
            let d = r * 0.48;
            painter.line_segment([c - Vec2::splat(d), c + Vec2::splat(d)], s);
            painter.line_segment(
                [Pos2::new(c.x - d, c.y + d), Pos2::new(c.x + d, c.y - d)],
                s,
            );
        }
        IconKind::Download => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - r * 0.85),
                    Pos2::new(c.x, c.y + r * 0.42),
                ],
                s,
            );
            let arrow = [
                Pos2::new(c.x - r * 0.42, c.y + r * 0.05),
                Pos2::new(c.x, c.y + r * 0.48),
                Pos2::new(c.x + r * 0.42, c.y + r * 0.05),
            ];
            painter.add(egui::Shape::line(arrow.to_vec(), s));
            let tray = [
                Pos2::new(c.x - r * 0.82, c.y + r * 0.45),
                Pos2::new(c.x - r * 0.82, c.y + r * 0.82),
                Pos2::new(c.x + r * 0.82, c.y + r * 0.82),
                Pos2::new(c.x + r * 0.82, c.y + r * 0.45),
            ];
            painter.add(egui::Shape::line(tray.to_vec(), s));
        }
        IconKind::Bookmark => {
            let pts = [
                Pos2::new(c.x - r * 0.6, c.y - r * 0.88),
                Pos2::new(c.x + r * 0.6, c.y - r * 0.88),
                Pos2::new(c.x + r * 0.6, c.y + r * 0.86),
                Pos2::new(c.x, c.y + r * 0.36),
                Pos2::new(c.x - r * 0.6, c.y + r * 0.86),
                Pos2::new(c.x - r * 0.6, c.y - r * 0.88),
            ];
            painter.add(egui::Shape::line(pts.to_vec(), s));
        }
        IconKind::Close => {
            let d = r * 0.72;
            painter.line_segment([c - Vec2::splat(d), c + Vec2::splat(d)], s);
            painter.line_segment(
                [Pos2::new(c.x - d, c.y + d), Pos2::new(c.x + d, c.y - d)],
                s,
            );
        }
        IconKind::Minimize => {
            let w = r * 0.78;
            painter.line_segment([Pos2::new(c.x - w, c.y), Pos2::new(c.x + w, c.y)], s);
        }
    }
}

pub fn icon(ui: &mut Ui, kind: IconKind, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_icon(ui.painter(), rect, kind, color);
    }
}

pub fn card_frame(p: Palette) -> Frame {
    Frame::NONE
        .fill(p.bg_cell)
        .stroke(Stroke::new(1.0, p.separator))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::same(SPACE_LG as i8))
}

pub fn well_frame(p: Palette) -> Frame {
    Frame::NONE
        .fill(p.bg_well)
        .stroke(Stroke::new(1.0, p.separator))
        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
        .inner_margin(Margin::same(SPACE_MD as i8))
}

pub fn section_label(ui: &mut Ui, p: Palette, title: &str) {
    ui.label(RichText::new(title).size(11.5).strong().color(p.label_2));
}

pub fn status_pill(ui: &mut Ui, icon_kind: Option<IconKind>, text: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 26);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 72);
    Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(RADIUS_PILL))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if let Some(k) = icon_kind {
                    icon(ui, k, 12.0, color);
                }
                ui.label(RichText::new(text).size(11.5).strong().color(color));
            });
        });
}

pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    status_pill(ui, None, text, color);
}

pub fn primary_button(ui: &mut Ui, p: Palette, label: &str) -> Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .size(13.0)
                .color(Color32::WHITE)
                .strong(),
        )
        .fill(p.accent_fill)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
        .min_size(Vec2::new(0.0, 30.0)),
    )
}

pub fn secondary_button(ui: &mut Ui, p: Palette, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(p.label))
            .fill(p.fill_2)
            .stroke(Stroke::new(1.0, p.separator))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .min_size(Vec2::new(0.0, 30.0)),
    )
}

pub fn secondary_icon_button(ui: &mut Ui, p: Palette, kind: IconKind, label: &str) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_string(), FontId::proportional(13.0), p.label);
    let width = 10.0 + 14.0 + 6.0 + galley.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if resp.is_pointer_button_down_on() {
            p.accent_fill
        } else if resp.hovered() {
            p.segment_track
        } else {
            p.fill_2
        };
        let fg = if resp.is_pointer_button_down_on() {
            Color32::WHITE
        } else {
            p.label
        };
        let border = if resp.hovered() || resp.has_focus() {
            p.accent
        } else {
            p.separator
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(RADIUS_CONTROL),
            bg,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(rect.left() + 10.0, rect.center().y - 7.0),
            Vec2::splat(14.0),
        );
        paint_icon(ui.painter(), icon_rect, kind, fg);
        ui.painter().text(
            Pos2::new(icon_rect.right() + 6.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            fg,
        );
    }
    resp
}

pub fn destructive_button(ui: &mut Ui, p: Palette, label: &str) -> Response {
    let fill = Color32::from_rgba_unmultiplied(p.danger.r(), p.danger.g(), p.danger.b(), 24);
    let border = Color32::from_rgba_unmultiplied(p.danger.r(), p.danger.g(), p.danger.b(), 80);
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).strong().color(p.danger))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .min_size(Vec2::new(0.0, 30.0)),
    )
}

pub fn icon_button(ui: &mut Ui, p: Palette, kind: IconKind, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if resp.is_pointer_button_down_on() {
            p.accent_fill
        } else if resp.hovered() {
            p.fill_2
        } else {
            Color32::TRANSPARENT
        };
        let fg = if resp.is_pointer_button_down_on() {
            Color32::WHITE
        } else {
            p.label
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_PILL), bg);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(RADIUS_PILL),
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        paint_icon(ui.painter(), rect.shrink(6.0), kind, fg);
    }
    resp.on_hover_text(tooltip)
}

pub fn window_close_button(ui: &mut Ui, p: Palette, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let active = resp.is_pointer_button_down_on();
        let hovered = resp.hovered();
        let bg = if active {
            p.danger
        } else if hovered {
            Color32::from_rgba_unmultiplied(p.danger.r(), p.danger.g(), p.danger.b(), 38)
        } else {
            Color32::TRANSPARENT
        };
        let fg = if active {
            Color32::WHITE
        } else if hovered {
            p.danger
        } else {
            p.label_2
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_PILL), bg);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(RADIUS_PILL),
                Stroke::new(1.5, p.danger),
                egui::StrokeKind::Outside,
            );
        }
        paint_icon(ui.painter(), rect.shrink(5.5), IconKind::Close, fg);
    }
    resp.on_hover_text(tooltip)
}

/// Apple HIG tarzı hap (pill) anahtar bileşeni.
pub fn toggle_switch(ui: &mut Ui, p: Palette, on: &mut bool) -> Response {
    let desired = Vec2::new(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
        let track_color = if *on { p.accent_fill } else { p.switch_off };
        let radius = rect.height() * 0.5;
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius as u8), track_color);
        if resp.has_focus() || resp.hovered() {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(radius as u8),
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        let knob_r = radius - 2.5;
        let knob_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        ui.painter()
            .circle_filled(Pos2::new(knob_x, rect.center().y), knob_r, Color32::WHITE);
    }
    resp
}

/// Apple HIG segmented control: seçili değer track içinde yükseltilmiş kapsülle gösterilir.
pub fn segmented_control<T: Clone + PartialEq>(
    ui: &mut Ui,
    p: Palette,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    Frame::NONE
        .fill(p.segment_track)
        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(2.0);
                for (val, text) in options {
                    let selected = *current == *val;
                    let fg = if selected { p.label } else { p.label_2 };
                    let fill = if selected {
                        p.segment_selected
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if selected {
                        Stroke::new(1.0, p.separator)
                    } else {
                        Stroke::NONE
                    };
                    let btn = egui::Button::new(RichText::new(*text).size(12.5).strong().color(fg))
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(RADIUS_PILL))
                        .min_size(Vec2::new(0.0, 24.0));
                    if ui.add(btn).clicked() && !selected {
                        *current = val.clone();
                        changed = true;
                    }
                }
            });
        });
    changed
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    1.0 - (1.0 - clamped).powi(3)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let k = t.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(
        egui::lerp(a.r() as f32..=b.r() as f32, k).round() as u8,
        egui::lerp(a.g() as f32..=b.g() as f32, k).round() as u8,
        egui::lerp(a.b() as f32..=b.b() as f32, k).round() as u8,
        egui::lerp(a.a() as f32..=b.a() as f32, k).round() as u8,
    )
}

pub fn metric_card(
    ui: &mut Ui,
    p: Palette,
    icon_kind: IconKind,
    title: &str,
    value: &str,
    subtitle: &str,
) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icon(ui, icon_kind, 15.0, p.accent_text);
            ui.add(
                egui::Label::new(RichText::new(title).size(12.0).strong().color(p.label_2)).wrap(),
            );
        });
        ui.add_space(SPACE_XS);
        ui.add(egui::Label::new(RichText::new(value).size(22.0).strong().color(p.label)).wrap());
        ui.add(egui::Label::new(RichText::new(subtitle).size(11.5).color(p.label_2)).wrap());
    });
}

/// Pencere genişliğine göre 4 / 2 / 1 sütuna otomatik uyum sağlayan metrik kart ızgarası.
pub fn metric_grid(ui: &mut Ui, p: Palette, items: &[(IconKind, &str, String, String)]) {
    let avail = ui.available_width();
    let cols = if avail >= 860.0 {
        4
    } else if avail >= 440.0 {
        2
    } else {
        1
    };
    for chunk in items.chunks(cols) {
        if cols == 1 {
            for (ic, title, value, sub) in chunk {
                metric_card(ui, p, *ic, title, value, sub);
                ui.add_space(SPACE_SM);
            }
        } else {
            ui.columns(cols, |row_uis| {
                for (i, (ic, title, value, sub)) in chunk.iter().enumerate() {
                    metric_card(&mut row_uis[i], p, *ic, title, value, sub);
                }
            });
            ui.add_space(SPACE_SM);
        }
    }
}

/// Gerçek ilerleme çubuğu: toplam birim bilinmiyorsa sahte yüzde üretmez; dar pencerelerde taşmaz.
pub fn real_progress_bar(ui: &mut Ui, p: Palette, done: i64, total: i64, label: &str) {
    real_progress_bar_with_text(ui, p, done, total, label, None);
}

pub fn real_progress_bar_with_text(
    ui: &mut Ui,
    p: Palette,
    done: i64,
    total: i64,
    label: &str,
    custom_text: Option<String>,
) {
    let count_text = custom_text.unwrap_or_else(|| {
        if total <= 0 {
            "Bekliyor / Bilinmiyor".to_string()
        } else {
            let ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
            let pct = (ratio * 100.0).round() as i64;
            format!("{done}/{total} (%{pct})")
        }
    });

    if ui.available_width() < 340.0 {
        ui.add(egui::Label::new(RichText::new(label).size(13.0).color(p.label)).wrap());
        ui.label(
            RichText::new(&count_text)
                .size(12.0)
                .strong()
                .color(p.label_2),
        );
    } else {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).size(13.0).color(p.label));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(&count_text)
                        .size(12.0)
                        .strong()
                        .color(p.label_2),
                );
            });
        });
    }
    ui.add_space(2.0);
    let bar_w = ui.available_width();
    if total <= 0 {
        ui.add(
            egui::ProgressBar::new(0.0)
                .fill(p.fill_2)
                .desired_width(bar_w)
                .desired_height(6.0)
                .corner_radius(CornerRadius::same(3)),
        );
    } else {
        let ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
        let complete = done >= total;
        let fill = if complete { p.success } else { p.accent_fill };
        if complete {
            ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                ui.add(
                    egui::ProgressBar::new(1.0)
                        .fill(fill)
                        .desired_width((bar_w * 0.42).max(48.0))
                        .desired_height(3.0)
                        .corner_radius(CornerRadius::same(2)),
                );
            });
        } else {
            ui.add(
                egui::ProgressBar::new(ratio)
                    .fill(fill)
                    .desired_width(bar_w)
                    .desired_height(6.0)
                    .corner_radius(CornerRadius::same(3)),
            );
        }
    }
}

/// Donanım kullanımı için renk + sayısal detay gösteren telemetri çubuğu.
pub fn telemetry_meter(
    ui: &mut Ui,
    p: Palette,
    label: &str,
    ratio: f32,
    value_text: &str,
    color: Color32,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).strong().color(p.label_2));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(value_text)
                    .size(12.0)
                    .monospace()
                    .color(p.label),
            );
        });
    });
    ui.add(
        egui::ProgressBar::new(ratio.clamp(0.0, 1.0))
            .fill(color)
            .desired_height(5.0)
            .corner_radius(CornerRadius::same(3)),
    );
}

pub fn empty_state(
    ui: &mut Ui,
    p: Palette,
    icon_kind: IconKind,
    title: &str,
    subtitle: &str,
    action_label: Option<&str>,
) -> bool {
    let mut clicked = false;
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            ui.add_space(SPACE_MD);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 18.0, p.fill_2);
            paint_icon(ui.painter(), rect.shrink(8.0), icon_kind, p.accent_text);
            ui.add_space(SPACE_SM);
            ui.label(RichText::new(title).size(16.0).strong().color(p.label));
            ui.add_space(SPACE_XS);
            ui.label(RichText::new(subtitle).size(13.0).color(p.label_2));
            if let Some(lbl) = action_label {
                ui.add_space(SPACE_MD);
                if primary_button(ui, p, lbl).clicked() {
                    clicked = true;
                }
            }
            ui.add_space(SPACE_MD);
        });
    });
    clicked
}

pub fn sidebar_item(
    ui: &mut Ui,
    p: Palette,
    icon_kind: IconKind,
    label: &str,
    selected: bool,
) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let sel_t = ui
            .ctx()
            .animate_bool_responsive(resp.id.with("sel"), selected);
        let hov_t = ui
            .ctx()
            .animate_bool_responsive(resp.id.with("hov"), resp.hovered() && !selected);
        let base_bg = lerp_color(Color32::TRANSPARENT, p.fill_2, hov_t);
        let bg = lerp_color(base_bg, p.accent_fill, sel_t);
        let fg = lerp_color(p.label, Color32::WHITE, sel_t);
        let icon_fg = lerp_color(p.accent_text, Color32::WHITE, sel_t);

        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_PILL), bg);
        if sel_t > 0.05 {
            let bar_h = 16.0 * sel_t;
            let bar = Rect::from_center_size(
                Pos2::new(rect.left() + 3.0, rect.center().y),
                Vec2::new(2.5, bar_h),
            );
            ui.painter().rect_filled(
                bar,
                CornerRadius::same(2),
                Color32::from_rgba_unmultiplied(255, 255, 255, (210.0 * sel_t) as u8),
            );
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(RADIUS_PILL),
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Outside,
            );
        }

        let icon_rect = Rect::from_min_size(
            Pos2::new(rect.left() + 10.0, rect.center().y - 8.0),
            Vec2::splat(16.0),
        );
        paint_icon(ui.painter(), icon_rect, icon_kind, icon_fg);

        let text_pos = Pos2::new(icon_rect.right() + 9.0, rect.center().y);
        ui.painter().text(
            text_pos,
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            fg,
        );
    }
    resp
}
