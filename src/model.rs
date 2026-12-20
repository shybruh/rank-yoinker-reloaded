//! Plain data the worker hands to the UI.

use crate::stats::PlayerData;

#[derive(Debug, Clone, Default)]
pub struct PlayerView {
    pub puuid: String,
    pub name: String,
    pub tag: String,
    pub agent_name: String,
    pub agent_icon: String,
    pub agent_locked: bool,
    pub is_self: bool,
    pub hidden: bool,
    pub party: Option<usize>,
    pub level: Option<u32>,
    pub skin: String,
    pub skin_color: Option<(u8, u8, u8)>,
    /// `None` while ranks are still loading.
    pub data: Option<PlayerData>,
    pub seen: Option<String>,
    /// Player card art URL (empty when unknown or hidden).
    pub card: String,
    pub title: String,
    /// (weapon, skin, skin tier colour) for the player card.
    pub loadout: Vec<(String, String, Option<(u8, u8, u8)>)>,
    /// Names of the other party members in this match.
    pub party_with: Vec<String>,
    /// Earlier meetings, e.g. "3 matches · last 2d ago · 2 as teammate".
    pub met: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Connecting,
    Waiting,
    Menus,
    Pregame,
    InGame,
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub name: String,
    pub detail: String,
    pub when: String,
    pub count: usize,
    pub ally: bool,
    /// Last seen, unix seconds.
    pub time: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub phase: Phase,
    pub title: String,
    pub detail: String,
    pub mode: String,
    pub map_name: String,
    pub map_banner: String,
    pub server: String,
    pub ally_title: String,
    pub enemy_title: String,
    pub ally: Vec<PlayerView>,
    pub enemy: Vec<PlayerView>,
    pub loading: Option<(usize, usize)>,
    pub demo: bool,
    pub history: Vec<HistoryEntry>,
    pub tier_icons: std::collections::HashMap<u32, String>,
}
