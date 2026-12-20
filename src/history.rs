//! Remembers players you've been matched with before.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::data_dir;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Encounter {
    pub match_id: String,
    pub time: i64,
    pub agent: String,
    pub ally: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Known {
    pub name: String,
    pub encounters: Vec<Encounter>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct History {
    pub players: HashMap<String, Known>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn ago(epoch: i64) -> String {
    let s = (now() - epoch).max(0);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", s / 60),
        3600..86400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86400),
    }
}

impl History {
    fn path() -> PathBuf {
        data_dir().join("encounters.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string(self) {
            let _ = std::fs::write(Self::path(), s);
        }
    }

    /// Summary of earlier meetings, ignoring the match in progress.
    pub fn summary(&self, puuid: &str, current_match: &str) -> Option<(usize, i64)> {
        let k = self.players.get(puuid)?;
        let past: Vec<_> = k.encounters.iter().filter(|e| e.match_id != current_match).collect();
        let last = past.iter().map(|e| e.time).max()?;
        Some((past.len(), last))
    }

    /// Earlier meetings for the player card: (matches, last seen, as teammate,
    /// agent they played last time).
    pub fn met(&self, puuid: &str, current_match: &str) -> Option<(usize, i64, usize, String)> {
        let k = self.players.get(puuid)?;
        let past: Vec<_> = k.encounters.iter().filter(|e| e.match_id != current_match).collect();
        let last = past.iter().max_by_key(|e| e.time)?;
        let ally = past.iter().filter(|e| e.ally).count();
        Some((past.len(), last.time, ally, last.agent.clone()))
    }

    pub fn record(&mut self, puuid: &str, name: &str, enc: Encounter) {
        let k = self.players.entry(puuid.to_string()).or_default();
        if !name.is_empty() {
            k.name = name.to_string();
        }
        if !k.encounters.iter().any(|e| e.match_id == enc.match_id) {
            k.encounters.push(enc);
        }
    }

    /// Most recently seen players first.
    pub fn recent(&self, limit: usize) -> Vec<(&String, &Known, i64)> {
        let mut v: Vec<_> = self
            .players
            .iter()
            .filter_map(|(id, k)| k.encounters.iter().map(|e| e.time).max().map(|t| (id, k, t)))
            .collect();
        v.sort_by_key(|(_, _, t)| -t);
        v.truncate(limit);
        v
    }
}
