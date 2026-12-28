use chrono::Local;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const HUB_DIR: &str = "/home/devils/NUKE/hub";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
        #[serde(default)]
        pinned_node: Option<String>,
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
        #[serde(default)]
        pinned_node: Option<String>,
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

    pub fn normalize(&mut self) {
        if let BoardItem::Rect { x1, y1, x2, y2, .. } = self {
            if *x1 > *x2 {
                std::mem::swap(x1, x2);
            }
            if *y1 > *y2 {
                std::mem::swap(y1, y2);
            }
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
    images_dir_in(&hub_dir())
}

fn images_dir_in(base: &Path) -> PathBuf {
    base.join("images")
}

#[allow(dead_code)]
pub fn board_file() -> PathBuf {
    board_file_in(&hub_dir())
}

fn board_file_in(base: &Path) -> PathBuf {
    base.join("board.json")
}

#[allow(dead_code)]
pub fn boards_dir() -> PathBuf {
    boards_dir_in(&hub_dir())
}

fn boards_dir_in(base: &Path) -> PathBuf {
    base.join("boards")
}

fn trash_dir_in(base: &Path) -> PathBuf {
    base.join("trash")
}

pub fn ensure_hub() {
    ensure_hub_in(&hub_dir());
}

fn ensure_hub_in(base: &Path) {
    let _ = fs::create_dir_all(images_dir_in(base));
    let _ = fs::create_dir_all(boards_dir_in(base));
    let bf = board_file_in(base);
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

fn board_path_for_in(base: &Path, name: &str) -> PathBuf {
    if name == "Main" {
        board_file_in(base)
    } else {
        boards_dir_in(base).join(format!("{}.json", sanitize_board_name(name)))
    }
}

pub fn list_boards() -> Vec<String> {
    list_boards_in(&hub_dir())
}

fn list_boards_in(base: &Path) -> Vec<String> {
    ensure_hub_in(base);
    let mut names = vec!["Main".to_string()];
    if let Ok(entries) = fs::read_dir(boards_dir_in(base)) {
        let mut extras = Vec::new();
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    if stem != "Main" && !stem.ends_with(".tmp") && !stem.contains(".corrupt-") {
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
    load_board_named_in(&hub_dir(), name)
}

fn load_board_named_in(base: &Path, name: &str) -> Vec<BoardItem> {
    ensure_hub_in(base);
    let p = board_path_for_in(base, name);
    let Ok(raw) = fs::read_to_string(&p) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<BoardItem>>(&raw) {
        Ok(mut items) => {
            for item in &mut items {
                item.normalize();
            }
            items
        }
        Err(_) => {
            if !raw.trim().is_empty() {
                let ts = Local::now().format("%Y%m%d-%H%M%S");
                let backup = p.with_extension(format!("corrupt-{ts}.bak"));
                let _ = fs::copy(&p, backup);
            }
            Vec::new()
        }
    }
}

pub fn save_board_named(name: &str, items: &[BoardItem]) {
    save_board_named_in(&hub_dir(), name, items);
}

fn save_board_named_in(base: &Path, name: &str, items: &[BoardItem]) {
    ensure_hub_in(base);
    let Ok(json) = serde_json::to_string_pretty(items) else {
        return;
    };
    let dst = board_path_for_in(base, name);
    let tmp = dst.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, dst);
    }
}

pub fn rename_board(old: &str, new: &str) -> Result<String, String> {
    rename_board_in(&hub_dir(), old, new)
}

fn rename_board_in(base: &Path, old: &str, new: &str) -> Result<String, String> {
    if old == "Main" {
        return Err("Cannot rename Main board".to_string());
    }
    let clean = sanitize_board_name(new);
    if clean == "Main" {
        return Err("Reserved name".to_string());
    }
    let src = board_path_for_in(base, old);
    let dst = board_path_for_in(base, &clean);
    if dst.exists() {
        return Err("Board already exists".to_string());
    }
    fs::rename(src, dst).map_err(|e| e.to_string())?;
    Ok(clean)
}

pub fn delete_board(name: &str) -> Result<(), String> {
    delete_board_in(&hub_dir(), name)
}

fn delete_board_in(base: &Path, name: &str) -> Result<(), String> {
    if name == "Main" {
        return Err("Cannot delete Main board".to_string());
    }
    let src = board_path_for_in(base, name);
    if !src.exists() {
        return Err("Board file does not exist".to_string());
    }
    let trash = trash_dir_in(base);
    fs::create_dir_all(&trash).map_err(|e| e.to_string())?;
    let clean = sanitize_board_name(name);
    let ts = Local::now().format("%Y%m%d-%H%M%S");
    let mut dst = trash.join(format!("{clean}-{ts}.json"));
    let mut suffix = 1_u32;
    while dst.exists() {
        dst = trash.join(format!("{clean}-{ts}-{suffix}.json"));
        suffix += 1;
    }
    fs::rename(&src, &dst).map_err(|e| e.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TempHub(PathBuf);

    impl TempHub {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "nuke-desktop-test-{label}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempHub {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn normalize_fixes_inverted_rect_and_leaves_arrow_alone() {
        let mut rect = BoardItem::Rect {
            id: "r1".into(),
            x1: 200.0,
            y1: 150.0,
            x2: 50.0,
            y2: 30.0,
            color: "#9aa0a6".into(),
            stroke_width: 1.6,
            fill_alpha: 0.1,
            label: String::new(),
            pinned_node: None,
        };
        rect.normalize();
        assert_eq!(
            rect,
            BoardItem::Rect {
                id: "r1".into(),
                x1: 50.0,
                y1: 30.0,
                x2: 200.0,
                y2: 150.0,
                color: "#9aa0a6".into(),
                stroke_width: 1.6,
                fill_alpha: 0.1,
                label: String::new(),
                pinned_node: None,
            }
        );

        let mut arrow = BoardItem::Arrow {
            id: "a1".into(),
            x1: 200.0,
            y1: 150.0,
            x2: 50.0,
            y2: 30.0,
            color: "#9aa0a6".into(),
            stroke_width: 2.2,
        };
        let orig_arrow = arrow.clone();
        arrow.normalize();
        assert_eq!(arrow, orig_arrow);
    }

    #[test]
    fn load_board_normalizes_saved_inverted_rects() {
        let hub = TempHub::new("load-norm");
        let inverted = vec![BoardItem::Rect {
            id: "r1".into(),
            x1: 300.0,
            y1: 400.0,
            x2: 100.0,
            y2: 200.0,
            color: "#9aa0a6".into(),
            stroke_width: 2.0,
            fill_alpha: 0.1,
            label: "box".into(),
            pinned_node: None,
        }];
        save_board_named_in(&hub.0, "Work", &inverted);
        let loaded = load_board_named_in(&hub.0, "Work");
        assert_eq!(loaded.len(), 1);
        if let BoardItem::Rect { x1, y1, x2, y2, .. } = loaded[0] {
            assert_eq!((x1, y1, x2, y2), (100.0, 200.0, 300.0, 400.0));
        } else {
            panic!("expected rect");
        }
    }

    #[test]
    fn corrupt_board_backup_not_json_and_legacy_corrupt_json_skipped() {
        let hub = TempHub::new("corrupt");
        ensure_hub_in(&hub.0);
        let boards = boards_dir_in(&hub.0);
        fs::write(boards.join("Broken.json"), "{not valid json").unwrap();
        fs::write(boards.join("Old.corrupt-20260101-120000.json"), "{bad").unwrap();

        let items = load_board_named_in(&hub.0, "Broken");
        assert!(items.is_empty());

        let entries: Vec<String> = fs::read_dir(&boards)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert!(entries.iter().any(|n| n.starts_with("Broken.corrupt-") && !n.ends_with(".json")));

        let listed = list_boards_in(&hub.0);
        assert_eq!(listed, vec!["Main".to_string(), "Broken".to_string()]);
    }

    #[test]
    fn delete_board_moves_to_trash_with_timestamp_and_fails_safely() {
        let hub = TempHub::new("delete");
        let items = vec![BoardItem::Text {
            id: "t1".into(),
            x: 10.0,
            y: 20.0,
            text: "keep".into(),
            color: "#9aa0a6".into(),
            font_size: 15.0,
        }];
        save_board_named_in(&hub.0, "Scratch", &items);
        assert!(list_boards_in(&hub.0).contains(&"Scratch".to_string()));

        assert!(delete_board_in(&hub.0, "Main").is_err());
        assert!(board_file_in(&hub.0).exists());

        delete_board_in(&hub.0, "Scratch").unwrap();
        assert!(!board_path_for_in(&hub.0, "Scratch").exists());
        assert!(!list_boards_in(&hub.0).contains(&"Scratch".to_string()));

        let trashed: Vec<PathBuf> = fs::read_dir(trash_dir_in(&hub.0))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(trashed.len(), 1);
        let fname = trashed[0].file_name().unwrap().to_string_lossy();
        assert!(fname.starts_with("Scratch-") && fname.ends_with(".json"));
        let raw = fs::read_to_string(&trashed[0]).unwrap();
        assert!(raw.contains("keep"));

        // Simulate move failure: replace trash dir with a regular file
        fs::remove_dir_all(trash_dir_in(&hub.0)).unwrap();
        fs::write(trash_dir_in(&hub.0), "blocker").unwrap();
        save_board_named_in(&hub.0, "KeepMe", &items);
        assert!(delete_board_in(&hub.0, "KeepMe").is_err());
        assert!(board_path_for_in(&hub.0, "KeepMe").exists());
    }
}
