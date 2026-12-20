//! Static game data: agents, maps, weapons/skins and rank tiers from
//! valorant-api.com, plus act/episode labels from Riot's content service.

use std::collections::HashMap;

use anyhow::Result;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Agent {
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Clone)]
pub struct MapInfo {
    pub name: String,
    pub banner: String,
}

#[derive(Debug, Clone)]
pub struct Skin {
    pub name: String,
    pub tier: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Weapon {
    pub uuid: String,
    pub name: String,
    /// White kill-feed silhouette.
    pub icon: String,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub agents: HashMap<String, Agent>,
    pub maps: HashMap<String, MapInfo>,
    pub weapons: Vec<Weapon>,
    pub skins: HashMap<String, Skin>,
    pub tier_icons: HashMap<u32, String>,
    /// player card id -> small (square) art
    pub cards: HashMap<String, String>,
    /// player title id -> text
    pub titles: HashMap<String, String>,
    pub client_version: Option<String>,
}

async fn get(http: &reqwest::Client, url: &str) -> Result<Value> {
    Ok(http.get(url).send().await?.json::<Value>().await?)
}

impl Catalog {
    pub async fn load(http: &reqwest::Client) -> Result<Self> {
        let base = "https://valorant-api.com/v1";
        let urls = [
            format!("{base}/agents?isPlayableCharacter=true"),
            format!("{base}/maps"),
            format!("{base}/weapons"),
            format!("{base}/competitivetiers"),
            format!("{base}/version"),
            format!("{base}/playercards"),
            format!("{base}/playertitles"),
        ];
        let (agents, maps, weapons, tiers, version, cards, titles) = tokio::join!(
            get(http, &urls[0]),
            get(http, &urls[1]),
            get(http, &urls[2]),
            get(http, &urls[3]),
            get(http, &urls[4]),
            get(http, &urls[5]),
            get(http, &urls[6]),
        );
        let mut cat = Catalog::default();

        if let Ok(v) = agents {
            for a in v["data"].as_array().into_iter().flatten() {
                let id = a["uuid"].as_str().unwrap_or_default().to_lowercase();
                cat.agents.insert(
                    id,
                    Agent {
                        name: a["displayName"].as_str().unwrap_or_default().into(),
                        icon: a["displayIcon"].as_str().unwrap_or_default().into(),
                    },
                );
            }
        }
        if let Ok(v) = maps {
            for m in v["data"].as_array().into_iter().flatten() {
                let url = m["mapUrl"].as_str().unwrap_or_default().to_lowercase();
                cat.maps.insert(
                    url,
                    MapInfo {
                        name: m["displayName"].as_str().unwrap_or_default().into(),
                        banner: m["listViewIcon"].as_str().unwrap_or_default().into(),
                    },
                );
            }
        }
        if let Ok(v) = weapons {
            for w in v["data"].as_array().into_iter().flatten() {
                cat.weapons.push(Weapon {
                    uuid: w["uuid"].as_str().unwrap_or_default().to_lowercase(),
                    name: w["displayName"].as_str().unwrap_or_default().into(),
                    icon: w["killStreamIcon"].as_str().unwrap_or_default().into(),
                });
                let wname = w["displayName"].as_str().unwrap_or_default();
                for s in w["skins"].as_array().into_iter().flatten() {
                    let name = s["displayName"].as_str().unwrap_or_default();
                    let short = name.strip_suffix(&format!(" {wname}")).unwrap_or(name);
                    cat.skins.insert(
                        s["uuid"].as_str().unwrap_or_default().to_lowercase(),
                        Skin {
                            name: short.to_string(),
                            tier: s["contentTierUuid"].as_str().map(str::to_lowercase),
                        },
                    );
                }
            }
            cat.weapons.sort_by(|a, b| a.name.cmp(&b.name));
        }
        if let Ok(v) = tiers {
            if let Some(last) = v["data"].as_array().and_then(|a| a.last()) {
                for t in last["tiers"].as_array().into_iter().flatten() {
                    if let (Some(n), Some(icon)) = (t["tier"].as_u64(), t["smallIcon"].as_str()) {
                        cat.tier_icons.insert(n as u32, icon.to_string());
                    }
                }
            }
        }
        if let Ok(v) = cards {
            for c in v["data"].as_array().into_iter().flatten() {
                if let (Some(id), Some(art)) = (c["uuid"].as_str(), c["smallArt"].as_str()) {
                    cat.cards.insert(id.to_lowercase(), art.to_string());
                }
            }
        }
        if let Ok(v) = titles {
            for t in v["data"].as_array().into_iter().flatten() {
                if let (Some(id), Some(text)) = (t["uuid"].as_str(), t["titleText"].as_str()) {
                    cat.titles.insert(id.to_lowercase(), text.to_string());
                }
            }
        }
        if let Ok(v) = version {
            cat.client_version = v["data"]["riotClientVersion"].as_str().map(str::to_string);
        }
        Ok(cat)
    }

    pub fn weapon_uuid(&self, name: &str) -> Option<&str> {
        self.weapons
            .iter()
            .find(|w| w.name.eq_ignore_ascii_case(name))
            .map(|w| w.uuid.as_str())
    }

    pub fn map_by_id(&self, map_id: &str) -> Option<&MapInfo> {
        self.maps.get(&map_id.to_lowercase())
    }

    /// Display name for a skin id, empty for the default skin.
    pub fn skin_name(&self, weapon: &str, skin_id: &str) -> Option<(String, Option<(u8, u8, u8)>)> {
        let skin = self.skins.get(&skin_id.to_lowercase())?;
        let name = if skin.name.starts_with("Standard") || skin.name == weapon || skin.name == "Random Favorite Skin" {
            String::new()
        } else {
            skin.name.clone()
        };
        Some((name, skin_tier_color(skin.tier.as_deref())))
    }
}

// ---- ranks ---------------------------------------------------------------

pub const RANK_NAMES: [&str; 28] = [
    "Unranked", "Unranked", "Unranked", "Iron 1", "Iron 2", "Iron 3", "Bronze 1", "Bronze 2",
    "Bronze 3", "Silver 1", "Silver 2", "Silver 3", "Gold 1", "Gold 2", "Gold 3", "Platinum 1",
    "Platinum 2", "Platinum 3", "Diamond 1", "Diamond 2", "Diamond 3", "Ascendant 1",
    "Ascendant 2", "Ascendant 3", "Immortal 1", "Immortal 2", "Immortal 3", "Radiant",
];

pub fn rank_name(tier: u32) -> &'static str {
    RANK_NAMES.get(tier as usize).copied().unwrap_or("Unranked")
}

/// Accent colour per rank family (RGB).
pub fn rank_color(tier: u32) -> (u8, u8, u8) {
    match tier {
        3..=5 => (110, 106, 98),
        6..=8 => (176, 128, 74),
        9..=11 => (140, 150, 152),
        12..=14 => (201, 160, 32),
        15..=17 => (24, 155, 175),
        18..=20 => (190, 88, 200),
        21..=23 => (24, 148, 82),
        24..=26 => (214, 64, 74),
        27 => (226, 180, 60),
        _ => (128, 128, 128),
    }
}

/// Skin content tier colours (Select / Deluxe / Premium / Exclusive / Ultra).
pub fn skin_tier_color(tier: Option<&str>) -> Option<(u8, u8, u8)> {
    Some(match tier? {
        "12683d76-48d7-84a3-4e09-6985794f0445" => (90, 159, 226),
        "0cebb8be-46d7-c12a-d306-e9907bfc5a25" => (0, 149, 135),
        "60bca009-4182-7998-dee7-b8a2558dc369" => (209, 84, 141),
        "e046854e-406c-37f4-6607-19a9ba8426fc" => (241, 184, 45),
        "411e4a55-4e59-7757-41f0-86a53f101bb5" => (226, 200, 60),
        _ => return None,
    })
}

/// Seasons that used the pre-Ascendant tier numbering (tiers > 20 are shifted
/// up by three when computing peak rank).
pub const BEFORE_ASCENDANT_SEASONS: [&str; 17] = [
    "0df5adb9-4dcb-6899-1306-3e9860661dd3",
    "3f61c772-4560-cd3f-5d3f-a7ab5abda6b3",
    "0530b9c4-4980-f2ee-df5d-09864cd00542",
    "46ea6166-4573-1128-9cea-60a15640059b",
    "fcf2c8f4-4324-e50b-2e23-718e4a3ab046",
    "97b6e739-44cc-ffa7-49ad-398ba502ceb0",
    "ab57ef51-4e59-da91-cc8d-51a5a2b9b8ff",
    "52e9749a-429b-7060-99fe-4595426a0cf7",
    "71c81c67-4fae-ceb1-844c-aab2bb8710fa",
    "2a27e5d2-4d30-c9e2-b15a-93b8909a442c",
    "4cb622e1-4244-6da3-7276-8daaf1c01be2",
    "a16955a5-4ad0-f761-5e9e-389df1c892fb",
    "97b39124-46ce-8b55-8fd1-7cbf7ffe173f",
    "573f53ac-41a5-3a7d-d9ce-d6a6298e5704",
    "d929bc38-4ab6-7da4-94f0-ee84f8ac141e",
    "3e47230a-463c-a301-eb7d-67bb60357d4f",
    "808202d6-4f2b-a8ff-1feb-b3a0590ad79f",
];

pub fn queue_name(queue: &str) -> String {
    match queue {
        "competitive" => "Competitive",
        "unrated" => "Unrated",
        "swiftplay" => "Swiftplay",
        "spikerush" => "Spike Rush",
        "deathmatch" => "Deathmatch",
        "ggteam" => "Escalation",
        "onefa" => "Replication",
        "hurm" => "Team Deathmatch",
        "newmap" => "New Map",
        "snowball" => "Snowball Fight",
        "valaram" => "All Random One Site",
        "dodgeball" => "Knockout",
        "skirmish2v2" => "Skirmish 2v2",
        "premier" => "Premier",
        "" | "custom" => "Custom",
        other => return other.to_string(),
    }
    .to_string()
}

// ---- seasons -------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Seasons {
    pub current: Option<String>,
    pub previous: Option<String>,
    /// act id (lowercase) -> short label such as "E9 A3"
    pub labels: HashMap<String, String>,
    /// Act ids up to and including the current one, oldest first.
    pub acts: Vec<String>,
}

fn roman(s: &str) -> Option<u32> {
    let mut total = 0i32;
    let mut prev = 0i32;
    for c in s.chars().rev() {
        let v = match c.to_ascii_uppercase() {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            _ => return None,
        };
        if v < prev { total -= v } else { total += v; prev = v }
    }
    (total > 0).then_some(total as u32)
}

fn season_number(name: &str) -> Option<String> {
    let last = name.split_whitespace().last()?;
    let has_alpha = last.chars().any(char::is_alphabetic);
    let has_digit = last.chars().any(|c| c.is_ascii_digit());
    if has_alpha && has_digit {
        return Some(last.to_uppercase());
    }
    last.parse::<u32>().ok().or_else(|| roman(last)).map(|n| n.to_string())
}

impl Seasons {
    pub fn from_content(content: &Value) -> Self {
        let list = content["Seasons"].as_array().cloned().unwrap_or_default();
        let mut out = Seasons::default();
        let mut current_start = None;
        for s in &list {
            if s["IsActive"].as_bool() == Some(true) && s["Type"] == "act" {
                out.current = s["ID"].as_str().map(str::to_lowercase);
                current_start = s["StartTime"].as_str().map(str::to_string);
            }
        }
        if let Some(start) = &current_start {
            out.previous = list
                .iter()
                .find(|s| s["Type"] == "act" && s["EndTime"].as_str() == Some(start.as_str()))
                .and_then(|s| s["ID"].as_str())
                .map(str::to_lowercase);
        }
        let mut acts: Vec<(String, String)> = list
            .iter()
            .filter(|s| s["Type"] == "act")
            .filter_map(|s| Some((s["StartTime"].as_str()?.to_string(), s["ID"].as_str()?.to_lowercase())))
            .filter(|(start, _)| current_start.as_deref().is_none_or(|c| start.as_str() <= c))
            .collect();
        acts.sort();
        out.acts = acts.into_iter().map(|(_, id)| id).collect();
        let mut episode: Option<String> = None;
        for s in &list {
            let name = s["Name"].as_str().unwrap_or_default();
            match s["Type"].as_str() {
                Some("episode") => episode = season_number(name),
                Some("act") => {
                    let act = season_number(name);
                    let label = match (&episode, act) {
                        (Some(e), Some(a)) if e.chars().all(|c| c.is_ascii_digit()) => format!("E{e} A{a}"),
                        (Some(e), Some(a)) => format!("{e} A{a}"),
                        (None, Some(a)) => format!("A{a}"),
                        _ => continue,
                    };
                    if let Some(id) = s["ID"].as_str() {
                        out.labels.insert(id.to_lowercase(), label);
                    }
                }
                _ => {}
            }
        }
        out
    }
}
