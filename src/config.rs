//! User settings, persisted as JSON in %APPDATA%\rank-yoinker-reloaded.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Columns {
    pub skin: bool,
    pub rr: bool,
    pub peak: bool,
    pub previous: bool,
    pub leaderboard: bool,
    pub headshot: bool,
    pub winrate: bool,
    pub kd: bool,
    pub earned_rr: bool,
    pub recent: bool,
    pub level: bool,
}

impl Columns {
    /// K/D and HS% need a full match download per player.
    pub fn needs_match_details(&self) -> bool {
        self.kd || self.headshot
    }
}

impl Default for Columns {
    fn default() -> Self {
        Self {
            skin: true,
            rr: true,
            peak: true,
            previous: false,
            leaderboard: false,
            headshot: false,
            winrate: true,
            kd: false,
            earned_rr: false,
            recent: true,
            level: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub weapon: String,
    /// "system", "light" or "dark"
    pub theme: String,
    pub columns: Columns,
    pub track_encounters: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            weapon: "Vandal".into(),
            theme: "system".into(),
            columns: Columns::default(),
            track_encounters: true,
        }
    }
}

pub fn data_dir() -> PathBuf {
    let dir = directories::ProjectDirs::from("", "", "rank-yoinker-reloaded")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

impl Config {
    fn path() -> PathBuf {
        data_dir().join("config.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            if let Err(e) = std::fs::write(Self::path(), s) {
                log::warn!("saving config: {e}");
            }
        }
    }
}
