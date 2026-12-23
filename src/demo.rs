//! Fake match used by "Preview with demo data" and `--demo`.

use crate::assets::Catalog;
use crate::model::{Phase, PlayerView, Snapshot};
use crate::stats::{ActRank, MatchStats, PlayerData, RankInfo, RecentMatch};

struct P {
    name: &'static str,
    tag: &'static str,
    agent: &'static str,
    tier: u32,
    rr: u32,
    peak: u32,
    peak_label: &'static str,
    prev: u32,
    wr: u32,
    hs: u32,
    kd: f32,
    delta: i32,
    level: Option<u32>,
    skin: &'static str,
    party: Option<usize>,
    hidden: bool,
    seen: Option<&'static str>,
}

const ALLY: [P; 5] = [
    P { name: "you", tag: "EUW", agent: "Jett", tier: 19, rr: 64, peak: 21, peak_label: "E9 A2", prev: 20, wr: 56, hs: 27, kd: 1.31, delta: 21, level: Some(212), skin: "Reaver", party: Some(0), hidden: false, seen: None },
    P { name: "lowkey", tag: "0001", agent: "Omen", tier: 18, rr: 12, peak: 19, peak_label: "E8 A3", prev: 18, wr: 51, hs: 22, kd: 1.02, delta: -14, level: Some(388), skin: "Prime", party: Some(0), hidden: false, seen: None },
    P { name: "Sova", tag: "", agent: "Sova", tier: 20, rr: 88, peak: 22, peak_label: "E7 A1", prev: 19, wr: 61, hs: 31, kd: 1.48, delta: 18, level: None, skin: "Glitchpop", party: None, hidden: true, seen: Some("2×") },
    P { name: "mint tea", tag: "kr1", agent: "Killjoy", tier: 17, rr: 40, peak: 18, peak_label: "E9 A1", prev: 16, wr: 48, hs: 18, kd: 0.91, delta: -9, level: Some(97), skin: "", party: None, hidden: false, seen: None },
    P { name: "Halcyon", tag: "777", agent: "Skye", tier: 19, rr: 5, peak: 20, peak_label: "E9 A2", prev: 19, wr: 53, hs: 20, kd: 0.97, delta: 16, level: Some(154), skin: "Ion", party: None, hidden: false, seen: None },
];

const ENEMY: [P; 5] = [
    P { name: "Raze main", tag: "boom", agent: "Raze", tier: 21, rr: 33, peak: 22, peak_label: "E9 A2", prev: 20, wr: 58, hs: 24, kd: 1.22, delta: 23, level: Some(301), skin: "Elderflame", party: Some(1), hidden: false, seen: Some("1×") },
    P { name: "nightowl", tag: "zzz", agent: "Cypher", tier: 20, rr: 71, peak: 21, peak_label: "E8 A1", prev: 21, wr: 68, hs: 29, kd: 1.10, delta: 17, level: Some(43), skin: "Oni", party: Some(1), hidden: false, seen: None },
    P { name: "Fade", tag: "", agent: "Fade", tier: 19, rr: 50, peak: 19, peak_label: "E9 A3", prev: 18, wr: 52, hs: 16, kd: 0.88, delta: 12, level: None, skin: "", party: None, hidden: true, seen: None },
    P { name: "Paper Plane", tag: "fly", agent: "Breach", tier: 18, rr: 92, peak: 20, peak_label: "E6 A3", prev: 18, wr: 47, hs: 21, kd: 1.05, delta: -18, level: Some(512), skin: "Sentinels of Light", party: None, hidden: false, seen: None },
    P { name: "Sunset", tag: "4444", agent: "Viper", tier: 19, rr: 27, peak: 21, peak_label: "E8 A2", prev: 20, wr: 55, hs: 23, kd: 1.16, delta: 20, level: Some(176), skin: "RGX 11z Pro", party: None, hidden: false, seen: None },
];

const FORM: [&str; 10] = ["WWLWL", "LLWLW", "WWWLW", "LWLLD", "WLWWL", "WWLWW", "WWWWW", "WLDWL", "LLLWL", "WWWWL"];

const ACTS: [&str; 6] = ["E8 A1", "E8 A2", "E8 A3", "E9 A1", "E9 A2", "E9 A3"];
const MAPS: [&str; 5] = ["Bind", "Haven", "Lotus", "Sunset", "Ascent"];
const LOADOUT: [(&str, &str, Option<(u8, u8, u8)>); 5] = [
    ("Vandal", "Reaver", Some((241, 184, 45))),
    ("Phantom", "Oni", Some((209, 84, 141))),
    ("Operator", "", None),
    ("Sheriff", "Sentinels of Light", Some((241, 184, 45))),
    ("Melee", "Karambit", Some((226, 200, 60))),
];

fn view(cat: &Catalog, p: &P, is_self: bool, idx: usize) -> PlayerView {
    let agent = cat.agents.values().find(|a| a.name == p.agent);
    let tiers = |t: u32| if t == 0 { None } else { Some(t) };
    let form: Vec<i8> = FORM[idx % FORM.len()].chars().map(|c| match c { 'W' => 1, 'L' => -1, _ => 0 }).collect();
    let now = crate::history::now();
    let acts = ACTS
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let tier = match i {
                5 => p.tier,
                4 => p.prev.max(3),
                _ => (p.peak as i32 - [2, 1, 0, 1][i.min(3)] - (idx as i32 % 3)).max(3) as u32,
            };
            ActRank { label: label.to_string(), tier }
        })
        .skip(idx % 3)
        .collect();
    let mut cards: Vec<&String> = cat.cards.values().collect();
    cards.sort();
    let mut titles: Vec<&String> = cat.titles.values().collect();
    titles.sort();
    PlayerView {
        puuid: format!("demo-{idx}"),
        name: p.name.into(),
        tag: p.tag.into(),
        agent_name: p.agent.into(),
        agent_icon: agent.map(|a| a.icon.clone()).unwrap_or_default(),
        agent_locked: true,
        is_self,
        hidden: p.hidden,
        party: p.party,
        level: p.level,
        skin: p.skin.into(),
        skin_color: (!p.skin.is_empty()).then_some(match p.skin {
            "Reaver" | "Elderflame" | "Glitchpop" | "RGX 11z Pro" => (241, 184, 45),
            "Prime" | "Oni" | "Ion" => (209, 84, 141),
            _ => (0, 149, 135),
        }),
        data: Some(PlayerData {
            rank: RankInfo {
                tier: p.tier,
                rr: p.rr,
                leaderboard: if p.tier >= 21 { 1840 + idx as u32 * 37 } else { 0 },
                prev_tier: tiers(p.prev).unwrap_or(0),
                peak_tier: p.peak,
                peak_label: p.peak_label.into(),
                winrate: Some(p.wr),
                games: 40 + idx as u32 * 7,
                wins: (40 + idx as u32 * 7) * p.wr / 100,
                acts,
            },
            stats: MatchStats {
                hs: Some(p.hs),
                kd: Some(p.kd),
                rr_delta: Some(p.delta),
                afk_penalty: 0,
                last_active: None,
                matches: form
                    .iter()
                    .enumerate()
                    .map(|(i, r)| RecentMatch {
                        map: MAPS[(i + idx) % MAPS.len()].into(),
                        delta: match r { 1 => 14 + (i as i32 * 5 + idx as i32) % 12, -1 => -(10 + (i as i32 * 3 + idx as i32) % 11), _ => 0 },
                        start: now - (i as i64 + 1) * 5 * 3600 - idx as i64 * 900,
                    })
                    .collect(),
                streak: crate::stats::streak(&form),
                recent: form,
            },
        }),
        seen: p.seen.map(str::to_string),
        card: if p.hidden { String::new() } else { cards.get(idx * 53 % cards.len().max(1)).map(|s| s.to_string()).unwrap_or_default() },
        title: if p.hidden { String::new() } else { titles.get(idx * 31 % titles.len().max(1)).map(|s| s.to_string()).unwrap_or_default() },
        loadout: LOADOUT
            .iter()
            .enumerate()
            .map(|(i, (w, s, c))| if (i + idx) % 3 == 2 { (w.to_string(), String::new(), None) } else { (w.to_string(), s.to_string(), *c) })
            .collect(),
        party_with: Vec::new(),
        met: match (is_self, p.party.is_some() && idx < 5, p.seen) {
            (true, _, _) | (_, true, _) => String::new(),
            (_, _, Some(_)) => "2 matches · last 3d ago · 2× as teammate · was Sova".into(),
            _ => "First time you've met".into(),
        },
    }
}

pub fn snapshot(cat: &Catalog, _weapon: &str) -> Snapshot {
    let map = cat.maps.values().find(|m| m.name == "Ascent").cloned();
    Snapshot {
        phase: Phase::InGame,
        title: "Ascent".into(),
        detail: "10 players".into(),
        mode: "Competitive".into(),
        map_name: map.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| "Ascent".into()),
        map_banner: map.map(|m| m.banner).unwrap_or_default(),
        server: "Frankfurt".into(),
        ally_title: "Your team".into(),
        enemy_title: "Enemy team".into(),
        ally: with_parties(ALLY.iter().enumerate().map(|(i, p)| view(cat, p, i == 0, i)).collect()),
        enemy: with_parties(ENEMY.iter().enumerate().map(|(i, p)| view(cat, p, false, i + 5)).collect()),
        ..Default::default()
    }
}

fn with_parties(mut v: Vec<PlayerView>) -> Vec<PlayerView> {
    for i in 0..v.len() {
        let Some(party) = v[i].party else { continue };
        v[i].party_with = v
            .iter()
            .enumerate()
            .filter(|(j, o)| *j != i && o.party == Some(party))
            .map(|(_, o)| if o.is_self { "you".to_string() } else { o.name.clone() })
            .collect();
    }
    v
}
