use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// `~/NUKE`, where the shared data lives.
pub fn nuke_home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("NUKE")
}

/// Where a session starts when no folder is given: `~/NUKE`, else the home folder.
pub fn work_dir() -> String {
    let nuke = nuke_home();
    let dir = if nuke.is_dir() { nuke } else { dirs::home_dir().unwrap_or(nuke) };
    dir.to_string_lossy().into_owned()
}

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
        /// Session name, or "you".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        /// Who a handoff note is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        /// Sessions that have read this image.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        used_by: Vec<String>,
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

/// `NUKE_HUB_DIR` points tests and trial runs away from the real boards.
pub fn hub_dir() -> PathBuf {
    std::env::var_os("NUKE_HUB_DIR").map_or_else(|| nuke_home().join("hub"), PathBuf::from)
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

/// Held around every read-modify-write of hub files, by the app and by `nuke-mcp`.
pub struct HubLock(#[allow(dead_code)] fs::File);

pub fn lock_in(base: &Path) -> std::io::Result<HubLock> {
    fs::create_dir_all(base)?;
    let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(base.join(".lock"))?;
    f.lock()?;
    Ok(HubLock(f))
}

/// `None` when the file is missing or unreadable, which is different from an empty board.
fn read_board(path: &Path) -> Option<Vec<BoardItem>> {
    let mut items: Vec<BoardItem> = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    items.iter_mut().for_each(BoardItem::normalize);
    Some(items)
}

/// Atomic tmp+rename. The caller holds the lock.
fn write_board(path: &Path, items: &[BoardItem]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(items)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(tmp, path)
}

/// Three-way merge by id. `base` is what both sides last agreed on; a change on one side
/// only wins, and where both changed `mine` wins.
pub fn merge(base: &[BoardItem], mine: &[BoardItem], theirs: &[BoardItem]) -> Vec<BoardItem> {
    let by_id = |list: &[BoardItem]| -> HashMap<String, BoardItem> {
        list.iter().map(|i| (i.id().to_string(), i.clone())).collect()
    };
    let (base, their_map, my_map) = (by_id(base), by_id(theirs), by_id(mine));
    let mut out = Vec::with_capacity(mine.len());
    for m in mine {
        let b = base.get(m.id());
        match their_map.get(m.id()) {
            // Removed on disk: keep it only if I added or changed it since.
            None => {
                if b != Some(m) {
                    out.push(m.clone());
                }
            }
            Some(t) if b == Some(m) => out.push(t.clone()),
            Some(t) => {
                let mut m = m.clone();
                if let (BoardItem::Image { used_by, .. }, BoardItem::Image { used_by: theirs, .. }) = (&mut m, t) {
                    for who in theirs {
                        if !used_by.contains(who) {
                            used_by.push(who.clone());
                        }
                    }
                }
                out.push(m);
            }
        }
    }
    // Added on disk. Anything in `base` but not in `mine` was deleted by me and stays so.
    out.extend(theirs.iter().filter(|t| !base.contains_key(t.id()) && !my_map.contains_key(t.id())).cloned());
    out
}

/// Merges `mine` with whatever is on disk and writes the result. Returns the new contents,
/// or `None` if nothing could be saved.
pub fn sync_board_in(base_dir: &Path, name: &str, base: &[BoardItem], mine: &[BoardItem]) -> Option<Vec<BoardItem>> {
    let _lock = lock_in(base_dir).ok()?;
    ensure_hub_in(base_dir);
    let path = board_path_for_in(base_dir, name);
    let disk = read_board(&path);
    if disk.is_none() {
        // Deleted or renamed by someone else: do not bring it back.
        if !path.exists() && name != "Main" {
            return None;
        }
        // Unreadable: keep a copy before writing over it.
        if fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
            let ts = Local::now().format("%Y%m%d-%H%M%S");
            let _ = fs::copy(&path, path.with_extension(format!("corrupt-{ts}.bak")));
        }
    }
    let merged = merge(base, mine, disk.as_deref().unwrap_or(base));
    if disk.as_ref() != Some(&merged) {
        write_board(&path, &merged).ok()?;
    }
    Some(merged)
}

/// Locked read-modify-write of one board, for writers that hold no state of their own.
pub fn update_board_in<R>(
    base_dir: &Path,
    name: &str,
    edit: impl FnOnce(&mut Vec<BoardItem>) -> R,
) -> Result<R, String> {
    let _lock = lock_in(base_dir).map_err(|e| e.to_string())?;
    ensure_hub_in(base_dir);
    let path = board_path_for_in(base_dir, name);
    if !path.exists() {
        return Err(format!("There is no board called {name}"));
    }
    let mut items = read_board(&path).ok_or_else(|| format!("Board {name} cannot be read"))?;
    let out = edit(&mut items);
    write_board(&path, &items).map_err(|e| e.to_string())?;
    Ok(out)
}

/// When the board file last changed.
pub fn modified_in(base_dir: &Path, name: &str) -> Option<SystemTime> {
    fs::metadata(board_path_for_in(base_dir, name)).and_then(|m| m.modified()).ok()
}

/// A new, empty board. Never overwrites one that exists.
pub fn create_board(name: &str) {
    let base = hub_dir();
    let Ok(_lock) = lock_in(&base) else { return };
    ensure_hub_in(&base);
    let path = board_path_for_in(&base, name);
    if !path.exists() {
        let _ = write_board(&path, &[]);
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
    let _lock = lock_in(base).map_err(|e| e.to_string())?;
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
    let _lock = lock_in(base).map_err(|e| e.to_string())?;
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

/// Creates an empty image file under a name nothing else has, and returns the name.
fn claim_image_in(dir: &Path, ts: &str, mut suffix: u32, ext: &str) -> Result<String, String> {
    loop {
        let name = format!("img-{ts}-{suffix:04x}.{ext}");
        match fs::OpenOptions::new().write(true).create_new(true).open(dir.join(&name)) {
            Ok(_) => return Ok(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => suffix += 1,
            Err(e) => return Err(e.to_string()),
        }
    }
}

pub fn save_rgba_image(width: usize, height: usize, rgba: &[u8]) -> Result<(String, String), String> {
    ensure_hub();
    let ts = Local::now().format("%Y%m%d-%H%M%S");
    let suffix = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_micros())
        .unwrap_or(0))
        % 0xFFFF;
    let fname = claim_image_in(&images_dir(), &ts.to_string(), suffix, "png")?;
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
    let fname = claim_image_in(&images_dir(), &ts.to_string(), suffix, &ext)?;
    let out = images_dir().join(&fname);
    fs::copy(src, &out).map_err(|e| e.to_string())?;
    Ok((fname.clone(), format!("/hub/images/{fname}"), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_board_named_in(base: &Path, name: &str, items: &[BoardItem]) {
        ensure_hub_in(base);
        write_board(&board_path_for_in(base, name), items).unwrap();
    }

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

    fn note(id: &str, text: &str) -> BoardItem {
        BoardItem::Note {
            id: id.into(),
            x: 0.0,
            y: 0.0,
            w: 220.0,
            text: text.into(),
            color: "#9aa0a6".into(),
            font_size: 13.0,
            pinned_node: None,
            author: None,
            to: None,
        }
    }

    fn ids(items: &[BoardItem]) -> Vec<&str> {
        items.iter().map(BoardItem::id).collect()
    }

    #[test]
    fn loads_a_board_written_before_authors_existed() {
        let hub = TempHub::new("old-format");
        ensure_hub_in(&hub.0);
        fs::write(
            board_file_in(&hub.0),
            r##"[{"type":"note","id":"n1","x":1.0,"y":2.0,"text":"hi"},
                {"type":"image","id":"i1","url":"/hub/images/a.png","filename":"a.png","x":0.0,"y":0.0,"w":10.0,"h":10.0},
                {"type":"rect","id":"r1","x1":0.0,"y1":0.0,"x2":1.0,"y2":1.0}]"##,
        )
        .unwrap();
        let items = load_board_named_in(&hub.0, "Main");
        assert_eq!(ids(&items), ["n1", "i1", "r1"]);
        assert!(matches!(&items[0], BoardItem::Note { author: None, to: None, .. }));
        assert!(matches!(&items[1], BoardItem::Image { author: None, used_by, .. } if used_by.is_empty()));
        // Saving does not add empty fields.
        save_board_named_in(&hub.0, "Main", &items);
        let raw = fs::read_to_string(board_file_in(&hub.0)).unwrap();
        assert!(!raw.contains("author") && !raw.contains("used_by"));
    }

    #[test]
    fn merge_keeps_both_sides() {
        let base = vec![note("a", "a"), note("b", "b"), note("c", "c")];
        // I edited a, deleted b, added m. They edited b and c, added t.
        let mine = vec![note("a", "mine"), note("c", "c"), note("m", "m")];
        let theirs = vec![note("a", "a"), note("b", "theirs"), note("c", "theirs"), note("t", "t")];
        let got = merge(&base, &mine, &theirs);
        assert_eq!(got, [note("a", "mine"), note("c", "theirs"), note("m", "m"), note("t", "t")]);
    }

    #[test]
    fn undo_after_an_outside_post_keeps_the_post() {
        let before = vec![note("a", "a")];
        let edited = vec![note("a", "a"), note("m", "m")];
        let disk_after_post = vec![note("a", "a"), note("m", "m"), note("agent", "x")];
        // The undo snapshot taken before my edit adopts the outside change.
        let snapshot = merge(&edited, &before, &disk_after_post);
        assert_eq!(ids(&snapshot), ["a", "agent"]);
    }

    #[test]
    fn two_writers_lose_nothing() {
        let hub = TempHub::new("writers");
        ensure_hub_in(&hub.0);
        let dir = hub.0.clone();
        let agent = std::thread::spawn(move || {
            for i in 0..40 {
                update_board_in(&dir, "Main", |items| items.push(note(&format!("agent{i}"), "a"))).unwrap();
            }
        });
        let mut base: Vec<BoardItem> = Vec::new();
        let mut mine: Vec<BoardItem> = Vec::new();
        for i in 0..40 {
            mine.push(note(&format!("app{i}"), "m"));
            mine = sync_board_in(&hub.0, "Main", &base, &mine).unwrap();
            base = mine.clone();
        }
        agent.join().unwrap();
        assert_eq!(load_board_named_in(&hub.0, "Main").len(), 80);
    }

    #[test]
    fn sync_does_not_resurrect_a_deleted_board() {
        let hub = TempHub::new("gone");
        let items = vec![note("a", "a")];
        save_board_named_in(&hub.0, "Scratch", &items);
        delete_board_in(&hub.0, "Scratch").unwrap();
        assert!(sync_board_in(&hub.0, "Scratch", &items, &items).is_none());
        assert!(!board_path_for_in(&hub.0, "Scratch").exists());
    }

    #[test]
    fn two_images_in_one_instant_get_two_files() {
        let dir = std::env::temp_dir().join(new_id("nuke-names"));
        fs::create_dir_all(&dir).unwrap();
        let a = claim_image_in(&dir, "20260101-000000", 0xfffe, "png").unwrap();
        let b = claim_image_in(&dir, "20260101-000000", 0xfffe, "png").unwrap();
        assert_ne!(a, b);
        assert!(dir.join(a).exists() && dir.join(b).exists());
        let _ = fs::remove_dir_all(dir);
    }
}
