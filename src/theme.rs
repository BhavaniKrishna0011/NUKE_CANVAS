//! Design tokens, fonts and `Visuals`. Every colour in the app comes from here.
// ponytail: tokens are consumed step by step; remove this allow once step 6 lands.
#![allow(dead_code)]


use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke};

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const BG_CHAT: Color32 = hex(0x161618);
pub const BG_SIDEBAR: Color32 = hex(0x1f1f22);
pub const BG_BOARD: Color32 = hex(0x1b1b1e);
pub const BOARD_DOT: Color32 = hex(0x2c2c31);
pub const DOT_SPACING: f32 = 22.0;
pub const SURFACE: Color32 = hex(0x232327);
pub const SURFACE_RAISED: Color32 = hex(0x26262a);
pub const BUBBLE_USER: Color32 = hex(0x2a2a2f);
pub const SEPARATOR: Color32 = hex(0x2c2c30);
pub const BORDER: Color32 = hex(0x34343a);
/// rgba(120,120,128,0.18), premultiplied.
pub const FILL_CONTROL: Color32 = Color32::from_rgba_premultiplied(22, 22, 23, 46);
/// rgba(255,255,255,0.08), premultiplied.
pub const SELECTED_ROW: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20);
pub const SEGMENT_ON: Color32 = hex(0x48484f);
pub const EDGE: Color32 = hex(0x4d4d55);
pub const TEXT: Color32 = hex(0xececef);
pub const TEXT_2: Color32 = hex(0xa1a1a8);
pub const TEXT_3: Color32 = hex(0x8b8b93);
pub const ICON: Color32 = hex(0xc7c7cc);
pub const ACCENT: Color32 = hex(0xff7a63);
pub const ON_ACCENT: Color32 = hex(0x1a0f0c);
/// Fill behind "Force (-9)"; darker than ACCENT so the two kill buttons read apart.
pub const ACCENT_DANGER: Color32 = hex(0xc2412d);
pub const LINK_TEXT_ACCENT: Color32 = hex(0xff8f7a);
pub const OK: Color32 = hex(0x3ecf7a);
pub const OK_TEXT: Color32 = hex(0x6fe0a0);
pub const WAIT: Color32 = hex(0xffb340);
pub const WAIT_TEXT: Color32 = hex(0xffc46b);
pub const LINK: Color32 = hex(0x5aa9ff);
pub const LINK_TEXT: Color32 = hex(0x8cc4ff);
pub const LINK_BG: Color32 = hex(0x1b2633);
pub const NOTE_BG: Color32 = hex(0x2f2b22);
pub const NOTE_BORDER: Color32 = hex(0x4a4230);
pub const NOTE_TEXT: Color32 = hex(0xf1e8cf);
pub const NOTE_HEADING: Color32 = hex(0xe8cf86);
pub const AVATAR_BG: Color32 = hex(0x3a2a1d);
pub const AVATAR_TEXT: Color32 = hex(0xf0a95a);

/// Colours a person can draw with. These are stored in board files as hex, and
/// `#9aa0a6` is the "default" value that renders with the theme's own colours.
pub const SWATCHES: [&str; 5] = ["#9aa0a6", "#ff6d5a", "#e5933c", "#4ba3e3", "#40b883"];

/// `color` at `alpha` (0-255) opacity.
pub fn tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

const MEDIUM: &str = "inter-medium";
const SEMIBOLD: &str = "inter-semibold";

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

macro_rules! font {
    ($file:literal) => {
        FontData::from_static(include_bytes!(concat!("../assets/fonts/", $file)))
    };
}

fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::default();
    for (name, data) in [
        ("inter", font!("Inter-Regular.ttf")),
        (MEDIUM, font!("Inter-Medium.ttf")),
        (SEMIBOLD, font!("Inter-SemiBold.ttf")),
        ("jbmono", font!("JetBrainsMono-Regular.ttf")),
    ] {
        f.font_data.insert(name.to_string(), data);
    }
    // egui's bundled fonts stay behind ours as symbol and emoji fallbacks.
    let prop = f.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "inter".to_string());
    let fallbacks = prop.clone();
    f.families.entry(FontFamily::Monospace).or_default().insert(0, "jbmono".to_string());
    for name in [MEDIUM, SEMIBOLD] {
        let mut family = vec![name.to_string()];
        family.extend(fallbacks.iter().cloned());
        f.families.insert(FontFamily::Name(name.into()), family);
    }
    f
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());

    ctx.style_mut(|s| {
        use egui::TextStyle::*;
        s.text_styles.insert(Heading, semibold(15.0));
        s.text_styles.insert(Body, FontId::proportional(13.0));
        s.text_styles.insert(Button, FontId::proportional(13.0));
        s.text_styles.insert(Small, FontId::proportional(12.0));
        s.text_styles.insert(Monospace, FontId::monospace(12.0));
        s.spacing.item_spacing = egui::vec2(8.0, 4.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size.y = 28.0;
    });

    let mut v = egui::Visuals::dark();
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_rounding = 12.0.into();
    v.menu_rounding = 12.0.into();
    v.panel_fill = BG_CHAT;
    v.extreme_bg_color = BG_CHAT;
    v.code_bg_color = SURFACE;
    v.hyperlink_color = LINK_TEXT_ACCENT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, SEPARATOR);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    for (w, fill, stroke) in [
        (&mut v.widgets.inactive, FILL_CONTROL, Stroke::NONE),
        (&mut v.widgets.hovered, SELECTED_ROW, Stroke::new(1.0_f32, BORDER)),
        // `active` is also what egui draws for a keyboard-focused widget: keep it visible.
        (&mut v.widgets.active, SEGMENT_ON, Stroke::new(1.5_f32, ACCENT)),
        (&mut v.widgets.open, SELECTED_ROW, Stroke::new(1.0_f32, BORDER)),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = stroke;
        w.fg_stroke = Stroke::new(1.0_f32, TEXT);
        w.rounding = 8.0.into();
    }
    v.selection.bg_fill = tint(ACCENT, 70);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(v);
}
