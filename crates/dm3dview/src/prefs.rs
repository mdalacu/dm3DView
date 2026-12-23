//! What the viewer remembers from one time to the next: the files opened last, the size of the
//! window and how the user likes to look at things. Kept in ~/.config/dm3dview/state.json;
//! losing it costs nothing.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Files remembered.
const RECENT: usize = 12;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Newest first.
    pub recent: Vec<PathBuf>,
    pub window: [f32; 2],
    pub plate: bool,
    pub light: bool,
    pub ortho: bool,
    /// Size of the points of a cloud.
    pub point: f32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            recent: Vec::new(),
            window: [1280.0, 800.0],
            plate: true,
            light: true,
            ortho: false,
            point: 3.0,
        }
    }
}

pub fn file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(base.join("dm3dview/state.json"))
}

impl Prefs {
    pub fn load(from: &Path) -> Prefs {
        let mut p: Prefs = std::fs::read(from)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        p.window = [
            p.window[0].clamp(480.0, 8000.0),
            p.window[1].clamp(320.0, 8000.0),
        ];
        p.point = p.point.clamp(1.0, 12.0);
        p
    }

    pub fn save(&self, to: &Path) {
        let write = || -> std::io::Result<()> {
            if let Some(d) = to.parent() {
                std::fs::create_dir_all(d)?;
            }
            // Two viewers may close at once: each writes its own file, then puts it in place.
            let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(&tmp, to)
        };
        // Nothing depends on it.
        let _ = write();
    }

    /// Puts a file on top of the list.
    pub fn opened(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_in_order() {
        let mut p = Prefs::default();
        for i in 0..20 {
            p.opened(Path::new(&format!("/a/{i}.stl")));
        }
        p.opened(Path::new("/a/15.stl"));
        assert_eq!(p.recent.len(), RECENT);
        assert_eq!(p.recent[0], Path::new("/a/15.stl"));
        assert_eq!(p.recent[1], Path::new("/a/19.stl"));
        let dir = std::env::temp_dir().join(format!("dm3dview-prefs-{}", std::process::id()));
        let f = dir.join("state.json");
        p.save(&f);
        assert_eq!(Prefs::load(&f), p);
        std::fs::write(&f, b"rubbish").unwrap();
        assert_eq!(Prefs::load(&f), Prefs::default());
        std::fs::remove_dir_all(dir).ok();
    }
}
