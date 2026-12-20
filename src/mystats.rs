//! "My stats": a summary of the signed-in player's recent matches, built from
//! match history + match details. Each match is boiled down to a small
//! summary and cached on disk, so reopening the page doesn't refetch.

use std::collections::HashMap;
use std::path::PathBuf;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets::Catalog;
use crate::riot::RiotClient;

/// How many recent matches the page covers.
pub const MATCHES: usize = 20;
/// Rows shown for agents, maps and weapons.
const TOP: usize = 3;
/// Matches listed under "Recent".
const RECENT: usize = 5;
/// Summaries kept on disk (oldest dropped first).
const KEEP: usize = 300;

pub const QUEUES: [&str; 3] = ["competitive", "unrated", "swiftplay"];
/// Bumped when `MatchSummary` gains data, so older cached summaries refetch.
const SUMMARY_VERSION: u32 = 2;

/// How a weapon did in one match. The weapon of a round is the one bought
/// that round ("" for none, i.e. the free Classic), so HS% per weapon is
/// "hits in rounds you held it".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WeaponUse {
    pub kills: u32,
    pub rounds: u32,
    pub head: u32,
    pub body: u32,
    pub leg: u32,
}

/// One match from the player's point of view.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchSummary {
    pub id: String,
    /// Unix seconds.
    pub start: i64,
    pub queue: String,
    pub map: String,
    pub agent: String,
    /// 1 win, -1 loss, 0 draw.
    pub result: i8,
    pub rounds_won: u32,
    pub rounds_lost: u32,
    pub rounds: u32,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    pub score: u32,
    pub damage: u32,
    pub head: u32,
    pub body: u32,
    pub leg: u32,
    pub first_kills: u32,
    pub first_deaths: u32,
    /// Rounds played and won on each side (when the match data says).
    pub atk_rounds: u32,
    pub atk_won: u32,
    pub def_rounds: u32,
    pub def_won: u32,
    /// weapon uuid ("" = Classic, "melee") -> use
    #[serde(default)]
    pub weapons: HashMap<String, WeaponUse>,
    #[serde(default)]
    pub v: u32,
}

/// Weapon key of a kill's finishing damage, if it was a weapon.
fn kill_weapon(k: &Value) -> Option<String> {
    let f = &k["finishingDamage"];
    match f["damageType"].as_str()? {
        "Weapon" => Some(f["damageItem"].as_str().unwrap_or_default().to_lowercase()),
        "Melee" => Some("melee".into()),
        _ => None,
    }
}

/// Reduces a match-details response to `puuid`'s summary.
pub fn summarize(d: &Value, puuid: &str) -> Option<MatchSummary> {
    let info = &d["matchInfo"];
    let me = d["players"].as_array()?.iter().find(|p| p["subject"] == puuid)?;
    let team = me["teamId"].as_str().unwrap_or_default();
    let u = |v: &Value| v.as_u64().unwrap_or(0) as u32;

    let teams = d["teams"].as_array().cloned().unwrap_or_default();
    let mine = teams.iter().find(|t| t["teamId"] == team);
    let other = teams.iter().find(|t| t["teamId"] != team);
    let (rounds_won, rounds_lost) = match (mine, other) {
        (Some(m), Some(o)) if teams.len() == 2 => (u(&m["roundsWon"]), u(&o["roundsWon"])),
        _ => (0, 0),
    };
    let result = match mine.map(|t| t["won"].as_bool().unwrap_or(false)) {
        Some(true) => 1,
        _ if teams.iter().any(|t| t["won"].as_bool() == Some(true)) => -1,
        _ => 0,
    };

    let mut s = MatchSummary {
        id: info["matchId"].as_str().unwrap_or_default().to_string(),
        start: info["gameStartMillis"].as_i64().unwrap_or(0) / 1000,
        queue: info["queueID"].as_str().unwrap_or_default().to_string(),
        map: info["mapId"].as_str().unwrap_or_default().to_string(),
        agent: me["characterId"].as_str().unwrap_or_default().to_lowercase(),
        result,
        rounds_won,
        rounds_lost,
        rounds: u(&me["stats"]["roundsPlayed"]),
        kills: u(&me["stats"]["kills"]),
        deaths: u(&me["stats"]["deaths"]),
        assists: u(&me["stats"]["assists"]),
        score: u(&me["stats"]["score"]),
        v: SUMMARY_VERSION,
        ..Default::default()
    };

    // Kills of each round, from the top-level list or the per-player one.
    type Kill = (u64, String, String, Option<String>);
    let mut kills_by_round: HashMap<u64, Vec<Kill>> = HashMap::new();
    for k in d["kills"].as_array().into_iter().flatten() {
        kills_by_round.entry(k["round"].as_u64().unwrap_or(0)).or_default().push((
            k["roundTime"].as_u64().unwrap_or(0),
            k["killer"].as_str().unwrap_or_default().into(),
            k["victim"].as_str().unwrap_or_default().into(),
            kill_weapon(k),
        ));
    }
    let top_level_kills = !kills_by_round.is_empty();

    for (i, round) in d["roundResults"].as_array().into_iter().flatten().enumerate() {
        let num = round["roundNum"].as_u64().unwrap_or(i as u64);
        for ps in round["playerStats"].as_array().into_iter().flatten() {
            if !top_level_kills {
                for k in ps["kills"].as_array().into_iter().flatten() {
                    kills_by_round.entry(num).or_default().push((
                        k["timeSinceRoundMillis"].as_u64().unwrap_or(0),
                        k["killer"].as_str().unwrap_or_default().into(),
                        k["victim"].as_str().unwrap_or_default().into(),
                        kill_weapon(k),
                    ));
                }
            }
            if ps["subject"] != puuid {
                continue;
            }
            let held = ps["economy"]["weapon"].as_str().unwrap_or_default().to_lowercase();
            let w = s.weapons.entry(held).or_default();
            w.rounds += 1;
            for dmg in ps["damage"].as_array().into_iter().flatten() {
                s.damage += u(&dmg["damage"]);
                s.head += u(&dmg["headshots"]);
                s.body += u(&dmg["bodyshots"]);
                s.leg += u(&dmg["legshots"]);
                w.head += u(&dmg["headshots"]);
                w.body += u(&dmg["bodyshots"]);
                w.leg += u(&dmg["legshots"]);
            }
        }
        // Which side we were on follows from who won and as what.
        let won = round["winningTeam"] == team;
        match (round["winningTeamRole"].as_str(), won) {
            (Some("Attacker"), true) | (Some("Defender"), false) => {
                s.atk_rounds += 1;
                s.atk_won += won as u32;
            }
            (Some("Defender"), true) | (Some("Attacker"), false) => {
                s.def_rounds += 1;
                s.def_won += won as u32;
            }
            _ => {}
        }
    }
    for kills in kills_by_round.values() {
        if let Some((_, killer, victim, _)) = kills.iter().min_by_key(|k| k.0) {
            s.first_kills += (killer == puuid) as u32;
            s.first_deaths += (victim == puuid) as u32;
        }
        for (_, killer, _, weapon) in kills {
            if let (true, Some(w)) = (killer == puuid, weapon) {
                s.weapons.entry(w.clone()).or_default().kills += 1;
            }
        }
    }
    if s.rounds == 0 {
        s.rounds = d["roundResults"].as_array().map_or(0, |r| r.len() as u32);
    }
    Some(s)
}

fn cache_path() -> PathBuf {
    crate::config::data_dir().join("my-matches.json")
}

fn load_cache() -> HashMap<String, MatchSummary> {
    std::fs::read(cache_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_cache(mut cache: HashMap<String, MatchSummary>) {
    if cache.len() > KEEP {
        let mut all: Vec<_> = cache.into_iter().collect();
        all.sort_by_key(|(_, s)| std::cmp::Reverse(s.start));
        all.truncate(KEEP);
        cache = all.into_iter().collect();
    }
    if let Ok(json) = serde_json::to_vec(&cache) {
        let _ = std::fs::write(cache_path(), json);
    }
}

/// The player's last `MATCHES` matches in `queue`, newest first. `progress`
/// is told (done, total) as match details come in.
pub async fn fetch(
    client: &RiotClient,
    puuid: &str,
    queue: &str,
    progress: impl Fn(usize, usize),
) -> anyhow::Result<Vec<MatchSummary>> {
    let path = format!("/match-history/v1/history/{puuid}?startIndex=0&endIndex={MATCHES}&queue={queue}");
    let (status, history) = client.pd(&path).await?;
    if !status.is_success() {
        anyhow::bail!("match history: {status}");
    }
    let ids: Vec<String> = history["History"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["MatchID"].as_str().map(str::to_string))
        .take(MATCHES)
        .collect();

    let mut cache = load_cache();
    let key = |id: &str| format!("{puuid}/{id}");
    let missing: Vec<String> = ids
        .iter()
        .filter(|id| cache.get(&key(id)).is_none_or(|m| m.v < SUMMARY_VERSION))
        .cloned()
        .collect();
    let total = ids.len();
    let mut done = total - missing.len();
    progress(done, total);

    let mut stream = futures::stream::iter(missing.into_iter().map(|id| async move {
        let res = client.pd(&format!("/match-details/v1/matches/{id}")).await;
        (id, res)
    }))
    .buffer_unordered(3);
    let mut limited = false;
    while let Some((id, res)) = stream.next().await {
        done += 1;
        progress(done, total);
        match res {
            Ok((s, d)) if s.is_success() => {
                if let Some(mut sum) = summarize(&d, puuid) {
                    if sum.id.is_empty() {
                        sum.id = id.clone();
                    }
                    cache.insert(key(&id), sum);
                }
            }
            Ok((s, _)) if s.as_u16() == 429 => limited = true,
            Ok((s, _)) => log::warn!("match {id}: {s}"),
            Err(e) => log::warn!("match {id}: {e:#}"),
        }
    }
    drop(stream);
    if limited {
        log::warn!("rate limited while loading match details; showing what arrived");
    }

    let out: Vec<MatchSummary> = ids.iter().filter_map(|id| cache.get(&key(id)).cloned()).collect();
    save_cache(cache);
    Ok(out)
}

// ------------------------------------------------------------------ report

#[derive(Debug, Clone, Default)]
pub struct Tile {
    pub label: String,
    pub value: String,
    pub sub: String,
}

#[derive(Debug, Clone, Default)]
pub struct AgentLine {
    pub name: String,
    pub icon: String,
    pub games: u32,
    /// Share of the matches played on this agent, 0..1.
    pub pick: f32,
    pub winrate: String,
    pub kd: String,
    pub hs: String,
    pub acs: String,
}

#[derive(Debug, Clone, Default)]
pub struct MapLine {
    pub name: String,
    pub games: u32,
    pub record: String,
    /// 0..1
    pub winrate: f32,
}

#[derive(Debug, Clone, Default)]
pub struct WeaponLine {
    pub name: String,
    pub icon: String,
    pub kills: u32,
    /// Share of all kills, 0..1
    pub share: f32,
    pub rounds: u32,
    pub hs: String,
}

#[derive(Debug, Clone, Default)]
pub struct TrendPoint {
    /// 0..1 left to right, oldest first
    pub x: f32,
    /// 0..1 top to bottom
    pub y: f32,
    pub result: i8,
    pub label: String,
}

/// One metric over the recent matches, laid out in a 1000 x 100 box.
#[derive(Debug, Clone, Default)]
pub struct Trend {
    pub name: String,
    pub line: String,
    pub points: Vec<TrendPoint>,
    pub avg_y: f32,
    pub avg: String,
    pub hi: String,
    pub lo: String,
}

#[derive(Debug, Clone, Default)]
pub struct GameLine {
    pub result: i8,
    pub map: String,
    pub agent_icon: String,
    pub score: String,
    pub kda: String,
    pub acs: String,
    pub hs: String,
    pub start: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    /// 0 idle, 1 loading, 2 ready, 3 message only
    pub state: i32,
    pub message: String,
    pub progress: String,
    pub tiles: Vec<Tile>,
    pub agents: Vec<AgentLine>,
    pub maps: Vec<MapLine>,
    pub games: Vec<GameLine>,
    pub weapons: Vec<WeaponLine>,
    pub trends: Vec<Trend>,
    pub summary: String,
}

/// Lays out `values` (oldest first) as a line; `fmt` formats a value.
fn trend(name: &str, ms: &[&MatchSummary], values: &[f64], fmt: impl Fn(f64) -> String, catalog: &Catalog) -> Trend {
    let n = values.len();
    let (min, max) = values.iter().fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    let span = (max - min).max(1e-6);
    let (lo, hi) = (min - span * 0.12, max + span * 0.12);
    let y = |v: f64| (1.0 - (v - lo) / (hi - lo)) as f32;
    let x = |i: usize| if n > 1 { i as f32 / (n - 1) as f32 } else { 0.5 };
    let points: Vec<TrendPoint> = values
        .iter()
        .zip(ms)
        .enumerate()
        .map(|(i, (&v, m))| TrendPoint {
            x: x(i),
            y: y(v),
            result: m.result,
            label: format!(
                "{} · {}",
                fmt(v),
                catalog.map_by_id(&m.map).map(|x| x.name.as_str()).unwrap_or("Unknown")
            ),
        })
        .collect();
    let line = points
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{} {:.1} {:.1}", if i == 0 { "M" } else { "L" }, p.x * 1000.0, p.y * 100.0))
        .collect::<Vec<_>>()
        .join(" ");
    let avg = values.iter().sum::<f64>() / n.max(1) as f64;
    Trend { name: name.into(), line, points, avg_y: y(avg), avg: fmt(avg), hi: fmt(max), lo: fmt(min) }
}

fn pct(n: u32, d: u32) -> String {
    if d == 0 { "—".into() } else { format!("{}%", (n as f64 * 100.0 / d as f64).round()) }
}

fn ratio(n: u32, d: u32) -> String {
    format!("{:.2}", if d == 0 { n as f64 } else { n as f64 / d as f64 })
}

fn per(n: u32, d: u32) -> String {
    if d == 0 { "—".into() } else { format!("{}", (n as f64 / d as f64).round()) }
}

pub fn report(matches: &[MatchSummary], catalog: &Catalog) -> Report {
    if matches.is_empty() {
        return Report { state: 3, message: "No matches in this queue yet.".into(), ..Default::default() };
    }
    let sum = |f: fn(&MatchSummary) -> u32| matches.iter().map(f).sum::<u32>();
    let n = matches.len() as u32;
    let wins = matches.iter().filter(|m| m.result > 0).count() as u32;
    let losses = matches.iter().filter(|m| m.result < 0).count() as u32;
    let (k, d, a) = (sum(|m| m.kills), sum(|m| m.deaths), sum(|m| m.assists));
    let rounds = sum(|m| m.rounds);
    let hits = sum(|m| m.head + m.body + m.leg);
    let (atk, atk_won, def, def_won) = (sum(|m| m.atk_rounds), sum(|m| m.atk_won), sum(|m| m.def_rounds), sum(|m| m.def_won));

    let tiles = vec![
        Tile { label: "Win rate".into(), value: pct(wins, wins + losses), sub: format!("{wins}W {losses}L") },
        Tile { label: "K/D".into(), value: ratio(k, d), sub: format!("KDA {}", ratio(k + a, d)) },
        Tile { label: "Combat score".into(), value: per(sum(|m| m.score), rounds), sub: format!("ADR {}", per(sum(|m| m.damage), rounds)) },
        Tile { label: "Headshot %".into(), value: pct(sum(|m| m.head), hits), sub: format!("Body {} · Legs {}", pct(sum(|m| m.body), hits), pct(sum(|m| m.leg), hits)) },
        Tile {
            label: "First kills".into(),
            value: format!("{:.1}", sum(|m| m.first_kills) as f64 / n as f64),
            sub: format!("{:.1} first deaths / game", sum(|m| m.first_deaths) as f64 / n as f64),
        },
        Tile {
            label: "Rounds won".into(),
            value: if atk + def > 0 { format!("{} / {}", pct(atk_won, atk), pct(def_won, def)) } else { "—".into() },
            sub: "Attack / defense".into(),
        },
    ];

    // Per agent, most played first.
    let mut by_agent: HashMap<&str, Vec<&MatchSummary>> = HashMap::new();
    for m in matches {
        by_agent.entry(m.agent.as_str()).or_default().push(m);
    }
    let mut agents: Vec<AgentLine> = by_agent
        .into_iter()
        .map(|(id, ms)| {
            let s = |f: fn(&MatchSummary) -> u32| ms.iter().map(|m| f(m)).sum::<u32>();
            let w = ms.iter().filter(|m| m.result > 0).count() as u32;
            let l = ms.iter().filter(|m| m.result < 0).count() as u32;
            let agent = catalog.agents.get(id);
            AgentLine {
                name: agent.map(|a| a.name.clone()).unwrap_or_else(|| "Unknown".into()),
                icon: agent.map(|a| a.icon.clone()).unwrap_or_default(),
                games: ms.len() as u32,
                pick: ms.len() as f32 / n as f32,
                winrate: pct(w, w + l),
                kd: ratio(s(|m| m.kills), s(|m| m.deaths)),
                hs: pct(s(|m| m.head), s(|m| m.head + m.body + m.leg)),
                acs: per(s(|m| m.score), s(|m| m.rounds)),
            }
        })
        .collect();
    agents.sort_by(|a, b| b.games.cmp(&a.games).then(a.name.cmp(&b.name)));
    agents.truncate(TOP);

    let mut by_map: HashMap<String, (u32, u32, u32)> = HashMap::new();
    for m in matches {
        let name = catalog.map_by_id(&m.map).map(|x| x.name.clone()).unwrap_or_else(|| "Unknown".into());
        let e = by_map.entry(name).or_default();
        e.0 += 1;
        e.1 += (m.result > 0) as u32;
        e.2 += (m.result < 0) as u32;
    }
    let mut maps: Vec<MapLine> = by_map
        .into_iter()
        .map(|(name, (g, w, l))| MapLine {
            name,
            games: g,
            record: format!("{w}W {l}L"),
            winrate: if w + l > 0 { w as f32 / (w + l) as f32 } else { 0.0 },
        })
        .collect();
    maps.sort_by(|a, b| b.games.cmp(&a.games).then(b.winrate.total_cmp(&a.winrate)));
    maps.truncate(TOP);

    let games = matches
        .iter()
        .take(RECENT)
        .map(|m| GameLine {
            result: m.result,
            map: catalog.map_by_id(&m.map).map(|x| x.name.clone()).unwrap_or_else(|| "Unknown".into()),
            agent_icon: catalog.agents.get(&m.agent).map(|a| a.icon.clone()).unwrap_or_default(),
            score: if m.rounds_won + m.rounds_lost > 0 { format!("{}–{}", m.rounds_won, m.rounds_lost) } else { "".into() },
            kda: format!("{} / {} / {}", m.kills, m.deaths, m.assists),
            acs: per(m.score, m.rounds),
            hs: pct(m.head, m.head + m.body + m.leg),
            start: m.start,
        })
        .collect();

    // Weapons by kills.
    let mut by_weapon: HashMap<&str, WeaponUse> = HashMap::new();
    for m in matches {
        for (id, w) in &m.weapons {
            let e = by_weapon.entry(id.as_str()).or_default();
            e.kills += w.kills;
            e.rounds += w.rounds;
            e.head += w.head;
            e.body += w.body;
            e.leg += w.leg;
        }
    }
    let weapon_kills: u32 = by_weapon.values().map(|w| w.kills).sum();
    let mut weapons: Vec<WeaponLine> = by_weapon
        .into_iter()
        .filter(|(_, w)| w.kills > 0 || w.rounds >= 3)
        .map(|(id, w)| {
            let name = match id {
                "" => "Classic",
                "melee" => "Melee",
                id => catalog.weapons.iter().find(|x| x.uuid == id).map_or("Unknown", |x| x.name.as_str()),
            };
            let icon = catalog.weapons.iter().find(|x| x.name == name).map(|x| x.icon.clone()).unwrap_or_default();
            WeaponLine {
                name: name.into(),
                icon,
                kills: w.kills,
                share: if weapon_kills > 0 { w.kills as f32 / weapon_kills as f32 } else { 0.0 },
                rounds: w.rounds,
                hs: if name == "Melee" { "—".into() } else { pct(w.head, w.head + w.body + w.leg) },
            }
        })
        .filter(|w| w.name != "Unknown")
        .collect();
    weapons.sort_by(|a, b| b.kills.cmp(&a.kills).then(b.rounds.cmp(&a.rounds)));
    weapons.truncate(TOP);

    // Trends, oldest match first.
    let ms: Vec<&MatchSummary> = matches.iter().rev().collect();
    let f = |g: fn(&MatchSummary) -> f64| ms.iter().map(|m| g(m)).collect::<Vec<f64>>();
    let trends = vec![
        trend("ACS", &ms, &f(|m| m.score as f64 / m.rounds.max(1) as f64), |v| format!("{v:.0}"), catalog),
        trend("K/D", &ms, &f(|m| m.kills as f64 / m.deaths.max(1) as f64), |v| format!("{v:.2}"), catalog),
        trend("HS%", &ms, &f(|m| m.head as f64 * 100.0 / (m.head + m.body + m.leg).max(1) as f64), |v| format!("{v:.0}%"), catalog),
        trend("ADR", &ms, &f(|m| m.damage as f64 / m.rounds.max(1) as f64), |v| format!("{v:.0}"), catalog),
    ];

    Report {
        state: 2,
        summary: format!("Last {n} matches"),
        tiles,
        agents,
        maps,
        games,
        weapons,
        trends,
        ..Default::default()
    }
}

/// Made-up matches for `--demo`.
pub fn demo(catalog: &Catalog) -> Vec<MatchSummary> {
    let mut agents: Vec<&String> = catalog.agents.keys().collect();
    agents.sort();
    const POOL: [&str; 9] = ["Ascent", "Bind", "Haven", "Split", "Lotus", "Sunset", "Icebox", "Pearl", "Fracture"];
    let mut maps: Vec<&String> = catalog.maps.iter().filter(|(_, m)| POOL.contains(&m.name.as_str())).map(|(k, _)| k).collect();
    maps.sort();
    if agents.is_empty() || maps.is_empty() {
        return Vec::new();
    }
    let mut seed = 0x2545_f491_u64;
    let mut rnd = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as u32
    };
    // A small agent pool, weighted toward the first pick.
    let pool: Vec<&String> = (0..4).map(|i| agents[(i * 7 + 3) % agents.len()]).collect();
    let now = crate::history::now();
    (0..MATCHES as i64)
        .map(|i| {
            let won = rnd(100) < 55;
            let (rw, rl) = if won { (13, 5 + rnd(7)) } else { (5 + rnd(7), 13) };
            let rounds = rw + rl;
            let kills = 9 + rnd(16);
            let head = 15 + rnd(20);
            let atk = rounds / 2;
            let mut weapons = HashMap::new();
            let mut left = kills;
            for (name, share, r) in [("Vandal", 55, rounds / 2), ("Phantom", 20, rounds / 5), ("Sheriff", 10, 3), ("Ghost", 8, 3), ("Operator", 7, 2)] {
                let Some(id) = catalog.weapon_uuid(name) else { continue };
                let k = (kills * share / 100 + rnd(2)).min(left);
                left -= k;
                let h = 2 + rnd(6) * r.max(1) / 3;
                weapons.insert(id.to_string(), WeaponUse { kills: k, rounds: r, head: h, body: h * 3 + rnd(5), leg: rnd(3) });
            }
            weapons.insert("".into(), WeaponUse { kills: left, rounds: 2, head: 2, body: 6, leg: 1 });
            MatchSummary {
                id: format!("demo-{i}"),
                start: now - 3600 * (2 + i * 9) - rnd(3000) as i64,
                queue: "competitive".into(),
                map: maps[rnd(maps.len().min(9) as u32) as usize].clone(),
                agent: pool[[0, 0, 0, 1, 1, 2, 3][rnd(7) as usize]].clone(),
                result: if won { 1 } else { -1 },
                rounds_won: rw,
                rounds_lost: rl,
                rounds,
                kills,
                deaths: 10 + rnd(10),
                assists: 2 + rnd(8),
                score: rounds * (170 + rnd(110)),
                damage: rounds * (110 + rnd(70)),
                head,
                body: 60 + rnd(30),
                leg: rnd(8),
                first_kills: rnd(5),
                first_deaths: rnd(4),
                atk_rounds: atk,
                atk_won: rnd(atk + 1).max(atk.saturating_sub(7)),
                def_rounds: rounds - atk,
                def_won: rnd(rounds - atk + 1).max(3),
                weapons,
                v: SUMMARY_VERSION,
            }
        })
        .collect()
}
