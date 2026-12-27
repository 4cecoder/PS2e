//! The games the home screen lists: every disc played, newest first, and a
//! picture of where each was left. Kept in `library.toml` and `covers/` next
//! to the config file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Games kept; the oldest falls off the end.
const LIMIT: usize = 24;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Game {
    pub path: PathBuf,
    /// Boot serial, once the disc has been read.
    pub serial: Option<String>,
}

impl Game {
    pub fn title(&self) -> String {
        title(&crate::emu::disc_name(&self.path))
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct Library {
    #[serde(default)]
    pub games: Vec<Game>,
    /// Directory the list and the covers live in.
    #[serde(skip)]
    dir: PathBuf,
}

impl Library {
    pub fn load(dir: &Path) -> Self {
        let text = std::fs::read_to_string(dir.join("library.toml")).unwrap_or_default();
        let mut library: Self = toml::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!("ignoring malformed library.toml: {e}");
            Self::default()
        });
        library.dir = dir.to_path_buf();
        library
    }

    fn save(&self) {
        let text = toml::to_string_pretty(self).expect("paths and strings serialize");
        let written = std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::write(self.dir.join("library.toml"), text));
        if let Err(e) = written {
            tracing::warn!("cannot save library.toml: {e}");
        }
    }

    /// Move `path` to the front of the list, adding it if it is new.
    pub fn played(&mut self, path: &Path) {
        let known = self.games.iter().position(|g| g.path == path).map(|i| self.games.remove(i));
        self.games.insert(0, known.unwrap_or(Game { path: path.to_path_buf(), serial: None }));
        self.games.truncate(LIMIT);
        self.save();
    }

    pub fn set_serial(&mut self, path: &Path, serial: &str) {
        if let Some(game) = self.games.iter_mut().find(|g| g.path == path)
            && game.serial.as_deref() != Some(serial)
        {
            game.serial = Some(serial.into());
            self.save();
        }
    }

    pub fn remove(&mut self, path: &Path) {
        self.games.retain(|g| g.path != path);
        self.save();
    }

    /// Where the picture for a disc is kept.
    pub fn cover(&self, path: &Path) -> PathBuf {
        let name = crate::emu::disc_name(path);
        self.dir.join("covers").join(format!("{name}.png"))
    }
}

/// A file name as a title: no extension, and none of the "(USA) (En,Fr)"
/// tags disc images are named with.
pub fn title(file_name: &str) -> String {
    let stem = Path::new(file_name).file_stem().map_or(file_name.into(), |s| s.to_string_lossy());
    let mut out = String::new();
    let mut depth = 0u32;
    for c in stem.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() { stem.into_owned() } else { out }
}

/// Whether a frame would make a useful cover: loading screens and fades are
/// nearly black.
pub fn worth_keeping(rgba: &[u8]) -> bool {
    let pixels = rgba.len() / 4;
    let sum: u64 = rgba.chunks_exact(4).map(|p| u64::from(p[0].max(p[1]).max(p[2]))).sum();
    pixels > 0 && sum / pixels as u64 >= 20
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_drop_the_extension_and_the_tags() {
        assert_eq!(
            title("Ed, Edd n Eddy - The Mis-Edventures (USA) (En,Fr).iso"),
            "Ed, Edd n Eddy - The Mis-Edventures"
        );
        assert_eq!(title("SLPS-25418.iso"), "SLPS-25418");
        assert_eq!(title("(demo).iso"), "(demo)");
    }

    #[test]
    fn the_last_game_played_comes_first_and_survives_a_reload() {
        let dir = std::env::temp_dir().join(format!("ps2e-library-{}", std::process::id()));
        let mut library = Library::load(&dir);
        library.played(Path::new("/a.iso"));
        library.set_serial(Path::new("/a.iso"), "SLUS-00001");
        library.played(Path::new("/b.iso"));
        library.played(Path::new("/a.iso"));
        let back = Library::load(&dir);
        assert_eq!(back.games, library.games);
        assert_eq!(back.games.len(), 2);
        assert_eq!(back.games[0].serial.as_deref(), Some("SLUS-00001"));
        library.remove(Path::new("/a.iso"));
        assert_eq!(Library::load(&dir).games[0].path, Path::new("/b.iso"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_black_frame_is_not_a_cover() {
        assert!(!worth_keeping(&[0, 0, 0, 255].repeat(64)));
        assert!(worth_keeping(&[90, 40, 10, 255].repeat(64)));
        assert!(!worth_keeping(&[]));
    }
}
