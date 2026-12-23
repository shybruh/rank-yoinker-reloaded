//! Per-player competitive data: current/previous/peak rank, win rate, and
//! stats from the most recent competitive match (HS%, K/D, RR delta).

use std::collections::HashMap;

use serde_json::Value;

use crate::assets::{BEFORE_ASCENDANT_SEASONS, Catalog, Seasons};

/// How many past acts the player card shows.
const ACT_HISTORY: usize = 6;
/// Matches loaded per player; the streak counts over all of them.
const FORM_MATCHES: usize = 10;
/// Matches shown in the Recent column and on the player card.
const FORM_SHOWN: usize = 5;
/// Shorter runs than this happen all the time, so they aren't called a streak.
const MIN_STREAK: usize = 3;
use crate::riot::RiotClient;

#[derive(Debug, Clone, Default)]
pub struct RankInfo {
    pub tier: u32,
    pub rr: u32,
    pub leaderboard: u32,
    pub prev_tier: u32,
    pub peak_tier: u32,
    pub peak_label: String,
    pub winrate: Option<u32>,
    pub games: u32,
    pub wins: u32,
    /// Rank at the end of each recent act, oldest first (current act last).
    pub acts: Vec<ActRank>,
}

#[derive(Debug, Clone, Default)]
pub struct ActRank {
    pub label: String,
    pub tier: u32,
}

#[derive(Debug, Clone, Default)]
pub struct RecentMatch {
    pub map: String,
    /// RR earned, AFK penalty included.
    pub delta: i32,
    pub start: i64,
}

#[derive(Debug, Clone, Default)]
pub struct MatchStats {
    pub hs: Option<u32>,
    pub kd: Option<f32>,
    pub rr_delta: Option<i32>,
    pub afk_penalty: i32,
    pub last_active: Option<i64>,
    /// Last competitive results, most recent first: 1 win, -1 loss, 0 draw/unknown.
    pub recent: Vec<i8>,
    /// The same matches with map, RR and time, most recent first.
    pub matches: Vec<RecentMatch>,
    /// e.g. "4 win streak"; `None` when there isn't one.
    pub streak: Option<Streak>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Streak {
    pub win: bool,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct PlayerData {
    pub rank: RankInfo,
    pub stats: MatchStats,
}

/// The current run of wins or losses. `results` is most recent first.
pub fn streak(results: &[i8]) -> Option<Streak> {
    let first = *results.first().filter(|r| **r != 0)?;
    let len = results.iter().take_while(|r| **r == first).count();
    if len < MIN_STREAK {
        return None;
    }
    // The run may go back further than the matches we loaded.
    let more = if len >= FORM_MATCHES { "+" } else { "" };
    let win = first > 0;
    Some(Streak { win, text: format!("{len}{more} {} streak", if win { "win" } else { "loss" }) })
}

/// Why an account looks like a smurf, or `None` when it doesn't. Only a hint:
/// it goes by level and this act's win rate. Pass the level as shown to the
/// user, so a hidden one gives nothing away.
pub fn smurf_hint(level: Option<u32>, rank: &RankInfo) -> Option<String> {
    let level = level.filter(|l| *l > 0);
    let below = |max: u32| level.is_some_and(|l| l < max);
    let wr = rank.winrate.unwrap_or(0);
    // Ranked opens at level 20, so these have climbed unusually fast.
    let fast_climb = (rank.tier >= 15 && below(50)) || (rank.tier >= 21 && below(80));
    let winning = (rank.games >= 10 && wr >= 62 && below(100)) || (rank.games >= 20 && wr >= 70);
    if !fast_climb && !winning {
        return None;
    }
    let mut why = Vec::new();
    if let Some(l) = level.filter(|l| *l < 100) {
        why.push(format!("only level {l}"));
    }
    if winning {
        why.push(format!("{wr}% win rate over {} games", rank.games));
    }
    Some(why.join(" · "))
}

fn season_tier(mmr: &Value, season: Option<&str>) -> (u32, u32, u32) {
    let Some(season) = season else { return (0, 0, 0) };
    let info = &mmr["QueueSkills"]["competitive"]["SeasonalInfoBySeasonID"][season];
    let tier = info["CompetitiveTier"].as_u64().unwrap_or(0) as u32;
    if tier <= 2 {
        return (0, 0, 0);
    }
    let rr = info["RankedRating"].as_u64().unwrap_or(0) as u32;
    let lb = if tier >= 21 { info["LeaderboardRank"].as_u64().unwrap_or(0) as u32 } else { 0 };
    (tier, rr, lb)
}

pub fn parse_rank(mmr: &Value, seasons: &Seasons) -> RankInfo {
    let current = seasons.current.as_deref();
    let (tier, rr, leaderboard) = season_tier(mmr, current);
    let (prev_tier, _, _) = season_tier(mmr, seasons.previous.as_deref());

    let mut peak = tier;
    let mut peak_season = current.map(str::to_string);
    if let Some(all) = mmr["QueueSkills"]["competitive"]["SeasonalInfoBySeasonID"].as_object() {
        for (season, info) in all {
            let shifted = BEFORE_ASCENDANT_SEASONS.contains(&season.to_lowercase().as_str());
            for (t, _) in info["WinsByTier"].as_object().into_iter().flatten() {
                let Ok(mut t) = t.parse::<u32>() else { continue };
                if shifted && t > 20 {
                    t += 3;
                }
                if t > peak {
                    peak = t;
                    peak_season = Some(season.to_lowercase());
                }
            }
        }
    }
    let peak_label = peak_season
        .and_then(|s| seasons.labels.get(&s).cloned())
        .unwrap_or_default();

    let info = current.map(|c| &mmr["QueueSkills"]["competitive"]["SeasonalInfoBySeasonID"][c]);
    let (winrate, games, wins) = match info {
        Some(i) if i["NumberOfGames"].as_u64().unwrap_or(0) > 0 => {
            let games = i["NumberOfGames"].as_u64().unwrap_or(0);
            let wins = i["NumberOfWinsWithPlacements"].as_u64().unwrap_or(0);
            (Some((wins * 100 / games) as u32), games as u32, wins as u32)
        }
        _ => (None, 0, 0),
    };

    // Seasonal info keyed by lowercase act id.
    let by_act: HashMap<String, &Value> = mmr["QueueSkills"]["competitive"]["SeasonalInfoBySeasonID"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.to_lowercase(), v))
        .collect();
    let mut acts: Vec<ActRank> = seasons
        .acts
        .iter()
        .filter_map(|id| {
            let info = by_act.get(id)?;
            let games = info["NumberOfGames"].as_u64().unwrap_or(0) as u32;
            let mut tier = info["CompetitiveTier"].as_u64().unwrap_or(0) as u32;
            if BEFORE_ASCENDANT_SEASONS.contains(&id.as_str()) && tier > 20 {
                tier += 3;
            }
            if tier <= 2 && games == 0 {
                return None;
            }
            Some(ActRank { label: seasons.labels.get(id).cloned().unwrap_or_default(), tier: if tier <= 2 { 0 } else { tier } })
        })
        .collect();
    if acts.len() > ACT_HISTORY {
        acts.drain(..acts.len() - ACT_HISTORY);
    }

    RankInfo { tier, rr, leaderboard, prev_tier, peak_tier: peak, peak_label, winrate, games, wins, acts }
}

pub async fn fetch_rank(client: &RiotClient, puuid: &str, seasons: &Seasons) -> RankInfo {
    match client.pd(&format!("/mmr/v1/players/{puuid}")).await {
        Ok((s, v)) if s.is_success() => parse_rank(&v, seasons),
        Ok((s, _)) => {
            log::warn!("mmr for {puuid}: {s}");
            RankInfo::default()
        }
        Err(e) => {
            log::warn!("mmr for {puuid}: {e:#}");
            RankInfo::default()
        }
    }
}

/// Stats from the player's last competitive match.
pub async fn fetch_match_stats(
    client: &RiotClient,
    puuid: &str,
    match_cache: &tokio::sync::Mutex<HashMap<String, Value>>,
    catalog: &Catalog,
    want_details: bool,
) -> MatchStats {
    let path = format!("/mmr/v1/players/{puuid}/competitiveupdates?startIndex=0&endIndex={FORM_MATCHES}&queue=competitive");
    let Ok((_, updates)) = client.pd(&path).await else { return MatchStats::default() };
    let matches = updates["Matches"].as_array().cloned().unwrap_or_default();
    let Some(summary) = matches.first().cloned() else {
        return MatchStats::default();
    };
    // The update feed has no explicit result, so the sign of the RR change
    // stands in for it (a draw can still move RR a little either way).
    let mut recent: Vec<i8> = matches
        .iter()
        .map(|m| match m["RankedRatingEarned"].as_i64().unwrap_or(0) {
            d if d > 0 => 1,
            d if d < 0 => -1,
            _ => 0,
        })
        .collect();
    let streak = streak(&recent);
    recent.truncate(FORM_SHOWN);
    let recent_matches = matches
        .iter()
        .take(FORM_SHOWN)
        .map(|m| RecentMatch {
            map: catalog.map_by_id(m["MapID"].as_str().unwrap_or_default()).map(|m| m.name.clone()).unwrap_or_default(),
            delta: m["RankedRatingEarned"].as_i64().unwrap_or(0) as i32 - m["AFKPenalty"].as_i64().unwrap_or(0).abs() as i32,
            start: m["MatchStartTime"].as_i64().unwrap_or(0) / 1000,
        })
        .collect();
    let mut out = MatchStats {
        matches: recent_matches,
        rr_delta: summary["RankedRatingEarned"].as_i64().map(|v| v as i32),
        afk_penalty: summary["AFKPenalty"].as_i64().unwrap_or(0) as i32,
        last_active: summary["MatchStartTime"].as_i64().map(|t| t / 1000),
        recent,
        streak,
        ..Default::default()
    };
    if !want_details {
        return out;
    }
    let Some(match_id) = summary["MatchID"].as_str() else { return out };

    let cached = match_cache.lock().await.get(match_id).cloned();
    let details = match cached {
        Some(d) => d,
        None => match client.pd(&format!("/match-details/v1/matches/{match_id}")).await {
            Ok((s, d)) if s.is_success() => {
                match_cache.lock().await.insert(match_id.to_string(), d.clone());
                d
            }
            _ => return out,
        },
    };

    let (mut hits, mut heads) = (0u64, 0u64);
    for round in details["roundResults"].as_array().into_iter().flatten() {
        for ps in round["playerStats"].as_array().into_iter().flatten() {
            if ps["subject"] != puuid {
                continue;
            }
            for d in ps["damage"].as_array().into_iter().flatten() {
                let h = d["headshots"].as_u64().unwrap_or(0);
                hits += h + d["bodyshots"].as_u64().unwrap_or(0) + d["legshots"].as_u64().unwrap_or(0);
                heads += h;
            }
        }
    }
    if hits > 0 {
        out.hs = Some(((heads as f64 / hits as f64) * 100.0).round() as u32);
    }
    if let Some(p) = details["players"].as_array().and_then(|a| a.iter().find(|p| p["subject"] == puuid)) {
        let k = p["stats"]["kills"].as_f64().unwrap_or(0.0);
        let d = p["stats"]["deaths"].as_f64().unwrap_or(0.0);
        out.kd = Some(if d > 0.0 { (k / d) as f32 } else { k as f32 });
    }
    let start = summary["MatchStartTime"]
        .as_i64()
        .or_else(|| details["matchInfo"]["gameStartMillis"].as_i64());
    let len = details["matchInfo"]["gameLengthMillis"].as_i64().unwrap_or(0);
    out.last_active = start.map(|s| (s + len) / 1000);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(r: &[i8]) -> Option<String> {
        streak(r).map(|s| s.text)
    }

    #[test]
    fn streaks() {
        assert_eq!(text(&[]), None);
        assert_eq!(text(&[1, 1, -1]), None);
        assert_eq!(text(&[0, 1, 1, 1]), None);
        assert_eq!(text(&[1, 1, 1, -1]).as_deref(), Some("3 win streak"));
        assert_eq!(text(&[-1, -1, -1, -1, 0, -1]).as_deref(), Some("4 loss streak"));
        assert_eq!(text(&[-1; FORM_MATCHES]).as_deref(), Some("10+ loss streak"));
    }

    #[test]
    fn smurfs() {
        let rank = |tier, winrate, games| RankInfo { tier, winrate: Some(winrate), games, ..Default::default() };
        // Low level, high rank.
        assert_eq!(smurf_hint(Some(34), &rank(18, 50, 30)).as_deref(), Some("only level 34"));
        // New but ordinary.
        assert_eq!(smurf_hint(Some(34), &rank(9, 50, 30)), None);
        // Few games prove nothing.
        assert_eq!(smurf_hint(Some(60), &rank(12, 100, 4)), None);
        assert_eq!(smurf_hint(Some(60), &rank(12, 65, 20)).as_deref(), Some("only level 60 · 65% win rate over 20 games"));
        // Win rate alone needs to be extreme; a hidden or unknown level never counts as low.
        assert_eq!(smurf_hint(Some(400), &rank(12, 72, 25)).as_deref(), Some("72% win rate over 25 games"));
        assert_eq!(smurf_hint(None, &rank(24, 60, 50)), None);
        assert_eq!(smurf_hint(Some(0), &rank(24, 60, 50)), None);
    }
}
