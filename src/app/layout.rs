//! Where the person dragged process tags and cards, kept in `hub/layout.json`.

use egui::Pos2;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;

#[derive(Default)]
pub struct Layout {
    spots: HashMap<String, [f32; 2]>,
    dirty: bool,
    /// Absent in tests, which must not touch the real file.
    writer: Option<Sender<String>>,
}

impl Layout {
    /// Reads the file once, before the first frame; later writes go to their own thread.
    pub fn open(path: PathBuf) -> Self {
        let spots = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let (writer, queue) = mpsc::channel::<String>();
        thread::spawn(move || {
            for json in queue {
                let tmp = path.with_extension("json.tmp");
                if fs::write(&tmp, json).is_ok() {
                    let _ = fs::rename(&tmp, &path);
                }
            }
        });
        Self { spots, dirty: false, writer: Some(writer) }
    }

    pub fn get(&self, key: &str) -> Option<Pos2> {
        self.spots.get(key).map(|&[x, y]| Pos2::new(x, y))
    }

    pub fn set(&mut self, key: String, at: Pos2) {
        self.spots.insert(key, [at.x, at.y]);
        self.dirty = true;
    }

    pub fn clear(&mut self) {
        // "ui:" entries are view settings, not places.
        self.spots.retain(|key, _| key.starts_with("ui:"));
        self.dirty = true;
    }

    /// Writes what changed. Call once a drag has ended.
    pub fn flush(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        if let (Some(writer), Ok(json)) = (&self.writer, serde_json::to_string(&self.spots)) {
            let _ = writer.send(json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_spot_survives_a_restart() {
        let dir = std::env::temp_dir().join(nuke_desktop::board::new_id("nuke-layout"));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("layout.json");
        let mut layout = Layout::open(path.clone());
        layout.set("card:a--b".into(), Pos2::new(12.0, -4.0));
        layout.flush();
        for _ in 0..200 {
            if path.exists() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(Layout::open(path).get("card:a--b"), Some(Pos2::new(12.0, -4.0)));
        let _ = fs::remove_dir_all(dir);
    }
}
