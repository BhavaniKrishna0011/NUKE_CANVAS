use chrono::Local;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const HUB_DIR: &str = "/home/devils/NUKE/hub";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum BoardItem {
    Rect {
        id: String,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default = "default_color")]
        color: String,
        #[serde(default = "default_stroke")]
        stroke_width: f32,
        #[serde(default = "default_fill_alpha")]
        fill_alpha: f32,
        #[serde(default)]
        label: String,
    },
    Arrow {
        id: String,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default = "default_color")]
        color: String,
        #[serde(default = "default_arrow_stroke")]
        stroke_width: f32,
    },
    Pen {
        id: String,
        #[serde(default)]
        pts: Vec<[f32; 2]>,
        #[serde(default = "default_color")]
        color: String,
        #[serde(default = "default_arrow_stroke")]
        stroke_width: f32,
    },
    Text {
        id: String,
        x: f32,
        y: f32,
        #[serde(default)]
        text: String,
        #[serde(default = "default_color")]
        color: String,
        #[serde(default = "default_font_size")]
        font_size: f32,
    },
    Note {
        id: String,
        x: f32,
        y: f32,
        #[serde(default = "default_note_w")]
        w: f32,
        #[serde(default)]
        text: String,
        #[serde(default = "default_color")]
        color: String,
        #[serde(default = "default_note_font")]
        font_size: f32,
    },
    Image {
        id: String,
        url: String,
        #[serde(default)]
        filename: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
}

fn default_color() -> String {
    "#9aa0a6".to_string()
}
fn default_stroke() -> f32 {
    1.6
}
fn default_arrow_stroke() -> f32 {
    2.2
}
fn default_fill_alpha() -> f32 {
    0.10
}
fn default_font_size() -> f32 {
    15.0
}
fn default_note_font() -> f32 {
    13.0
}
fn default_note_w() -> f32 {
    220.0
}

impl BoardItem {
    pub fn id(&self) -> &str {
        match self {
            BoardItem::Rect { id, .. }
            | BoardItem::Arrow { id, .. }
            | BoardItem::Pen { id, .. }
            | BoardItem::Text { id, .. }
            | BoardItem::Note { id, .. }
            | BoardItem::Image { id, .. } => id,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            BoardItem::Rect { .. } => "Rectangle",
            BoardItem::Arrow { .. } => "Arrow",
            BoardItem::Pen { .. } => "Freehand",
            BoardItem::Text { .. } => "Text",
            BoardItem::Note { .. } => "Note",
            BoardItem::Image { .. } => "Image",
        }
    }

    pub fn color_hex(&self) -> Option<&str> {
        match self {
            BoardItem::Rect { color, .. }
            | BoardItem::Arrow { color, .. }
            | BoardItem::Pen { color, .. }
            | BoardItem::Text { color, .. }
            | BoardItem::Note { color, .. } => Some(color.as_str()),
            BoardItem::Image { .. } => None,
        }
    }

    pub fn set_color(&mut self, hex: &str) {
        match self {
            BoardItem::Rect { color, .. }
            | BoardItem::Arrow { color, .. }
            | BoardItem::Pen { color, .. }
            | BoardItem::Text { color, .. }
            | BoardItem::Note { color, .. } => *color = hex.to_string(),
            BoardItem::Image { .. } => {}
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            BoardItem::Rect { x1, y1, x2, y2, .. } | BoardItem::Arrow { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            BoardItem::Pen { pts, .. } => {
                for pt in pts.iter_mut() {
                    pt[0] += dx;
                    pt[1] += dy;
                }
            }
            BoardItem::Text { x, y, .. }
            | BoardItem::Note { x, y, .. }
            | BoardItem::Image { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }

    pub fn set_id(&mut self, new_id: String) {
        match self {
            BoardItem::Rect { id, .. }
            | BoardItem::Arrow { id, .. }
            | BoardItem::Pen { id, .. }
            | BoardItem::Text { id, .. }
            | BoardItem::Note { id, .. }
            | BoardItem::Image { id, .. } => *id = new_id,
        }
    }

    pub fn resolved_image_path(&self) -> Option<PathBuf> {
        let BoardItem::Image { filename, url, .. } = self else {
            return None;
        };
        let fname = if !filename.is_empty() {
            filename.as_str()
        } else {
            url.rsplit('/').next().unwrap_or("")
        };
        if fname.is_empty() {
            return None;
        }
        Some(images_dir().join(fname))
    }
}

pub fn new_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}-{nanos:x}")
}

pub fn hub_dir() -> PathBuf {
    PathBuf::from(HUB_DIR)
}

pub fn images_dir() -> PathBuf {
    hub_dir().join("images")
}

pub fn board_file() -> PathBuf {
    hub_dir().join("board.json")
}

pub fn boards_dir() -> PathBuf {
    hub_dir().join("boards")
}

pub fn ensure_hub() {
    let _ = fs::create_dir_all(images_dir());
    let _ = fs::create_dir_all(boards_dir());
    let bf = board_file();
    if !bf.exists() {
        let _ = fs::write(&bf, "[]\n");
    }
}

pub fn sanitize_board_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim().to_string();
    if trimmed.is_empty() {
        "Board".to_string()
    } else {
        trimmed
    }
}

fn board_path_for(name: &str) -> PathBuf {
    if name == "Main" {
        board_file()
    } else {
        boards_dir().join(format!("{}.json", sanitize_board_name(name)))
    }
}

pub fn list_boards() -> Vec<String> {
    ensure_hub();
    let mut names = vec!["Main".to_string()];
    if let Ok(entries) = fs::read_dir(boards_dir()) {
        let mut extras = Vec::new();
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    if stem != "Main" && !stem.ends_with(".tmp") {
                        extras.push(stem.to_string());
                    }
                }
            }
        }
        extras.sort();
        names.extend(extras);
    }
    names
}

pub fn load_board_named(name: &str) -> Vec<BoardItem> {
    ensure_hub();
    let p = board_path_for(name);
    let Ok(raw) = fs::read_to_string(&p) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<BoardItem>>(&raw) {
        Ok(items) => items,
        Err(_) => {
            if !raw.trim().is_empty() {
                let ts = Local::now().format("%Y%m%d-%H%M%S");
                let backup = p.with_extension(format!("corrupt-{ts}.json"));
                let _ = fs::copy(&p, backup);
            }
            Vec::new()
        }
    }
}

pub fn save_board_named(name: &str, items: &[BoardItem]) {
    ensure_hub();
    let Ok(json) = serde_json::to_string_pretty(items) else {
        return;
    };
    let dst = board_path_for(name);
    let tmp = dst.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, dst);
    }
}

pub fn rename_board(old: &str, new: &str) -> Result<String, String> {
    if old == "Main" {
        return Err("Cannot rename Main board".to_string());
    }
    let clean = sanitize_board_name(new);
    if clean == "Main" {
        return Err("Reserved name".to_string());
    }
    let src = board_path_for(old);
    let dst = board_path_for(&clean);
    if dst.exists() {
        return Err("Board already exists".to_string());
    }
    fs::rename(src, dst).map_err(|e| e.to_string())?;
    Ok(clean)
}

pub fn delete_board(name: &str) {
    if name == "Main" {
        return;
    }
    let _ = fs::remove_file(board_path_for(name));
}

#[allow(dead_code)]
pub fn load_board() -> Vec<BoardItem> {
    load_board_named("Main")
}

#[allow(dead_code)]
pub fn save_board(items: &[BoardItem]) {
    save_board_named("Main", items);
}

pub fn save_rgba_image(width: usize, height: usize, rgba: &[u8]) -> Result<(String, String), String> {
    ensure_hub();
    let ts = Local::now().format("%Y%m%d-%H%M%S");
    let suffix = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_micros())
        .unwrap_or(0))
        % 0xFFFF;
    let fname = format!("img-{ts}-{suffix:04x}.png");
    let out = images_dir().join(&fname);
    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba.to_vec())
        .ok_or_else(|| "Invalid RGBA buffer".to_string())?;
    img.save(&out).map_err(|e| e.to_string())?;
    Ok((fname.clone(), format!("/hub/images/{fname}")))
}

pub fn copy_image_to_hub(src: &Path) -> Result<(String, String, u32, u32), String> {
    ensure_hub();
    let img = image::open(src).map_err(|e| e.to_string())?;
    let w = img.width();
    let h = img.height();
    let ext = src
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"))
        .unwrap_or_else(|| "png".to_string());
    let ts = Local::now().format("%Y%m%d-%H%M%S");
    let suffix = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_micros())
        .unwrap_or(0))
        % 0xFFFF;
    let fname = format!("img-{ts}-{suffix:04x}.{ext}");
    let out = images_dir().join(&fname);
    fs::copy(src, &out).map_err(|e| e.to_string())?;
    Ok((fname.clone(), format!("/hub/images/{fname}"), w, h))
}
