//! Background worker: follows the game state through the Riot Client and
//! turns it into `Snapshot`s for the UI.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;
use tokio::sync::{Mutex, mpsc};

use crate::assets::{Catalog, Seasons, queue_name};
use crate::config::Config;
use crate::history::{self, Encounter, History};
use crate::model::{HistoryEntry, Phase, PlayerView, Snapshot};
use crate::mystats::{self, Report};
use crate::riot::{Presence, RiotClient};
use crate::stats::{self, PlayerData};

const SKIN_SOCKET: &str = "bcef87d6-209b-46c6-8b19-fbe40bd95abc";
/// Weapons listed on the player card.
const CARD_WEAPONS: [&str; 5] = ["Vandal", "Phantom", "Operator", "Sheriff", "Melee"];

/// weapon uuid -> equipped skin id
type Loadout = HashMap<String, String>;

#[derive(Debug)]
pub enum Command {
    /// Rebuild the current view, refetching ranks.
    Refresh,
    /// Weapon changed: refetch loadouts.
    Reload,
    /// Load "My stats" for a queue (index into `mystats::QUEUES`).
    MyStats(usize),
}

pub type Emit = Arc<dyn Fn(Snapshot) + Send + Sync>;
pub type StatsEmit = Arc<dyn Fn(Report) + Send + Sync>;

#[derive(Debug, Clone)]
struct RawPlayer {
    puuid: String,
    team: String,
    agent: String,
    locked: bool,
    level: Option<u32>,
    hide_level: bool,
    incognito: bool,
    card: Option<String>,
    title: Option<String>,
}

impl RawPlayer {
    fn from_json(p: &Value, team: Option<&str>) -> Self {
        let id = &p["PlayerIdentity"];
        Self {
            puuid: p["Subject"].as_str().unwrap_or_default().to_string(),
            team: team.map(str::to_string).unwrap_or_else(|| p["TeamID"].as_str().unwrap_or_default().to_string()),
            agent: p["CharacterID"].as_str().unwrap_or_default().to_lowercase(),
            locked: p["CharacterSelectionState"].as_str().map_or(true, |s| s == "locked"),
            level: id["AccountLevel"].as_u64().map(|l| l as u32),
            hide_level: id["HideAccountLevel"].as_bool().unwrap_or(false),
            incognito: id["Incognito"].as_bool().unwrap_or(false),
            card: id["PlayerCardID"].as_str().map(str::to_lowercase),
            title: id["PlayerTitleID"].as_str().map(str::to_lowercase),
        }
    }
}

pub struct Worker {
    emit: Emit,
    stats_emit: StatsEmit,
    /// Bumped per stats request, so a slower older load can't overwrite a newer one.
    stats_gen: Arc<std::sync::atomic::AtomicU64>,
    /// Queue of the last stats request, retried once the game connects.
    stats_want: Option<usize>,
    catalog: Arc<Catalog>,
    config: Arc<RwLock<Config>>,
    history: History,
    client: Option<Arc<RiotClient>>,
    seasons: Seasons,
    cache: HashMap<String, PlayerData>,
    match_cache: Arc<Mutex<HashMap<String, Value>>>,
    names: HashMap<String, (String, String)>,
    loadouts: HashMap<String, Loadout>,
    last_key: String,
    last: Snapshot,
    demo: bool,
    recorded_match: Option<String>,
}

fn pretty_server(pod: &str) -> String {
    let last = pod.rsplit('.').next().unwrap_or(pod);
    let city = last.split("-gp-").nth(1).unwrap_or(last);
    let city = city.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
    city.split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Worker {
    pub fn new(emit: Emit, stats_emit: StatsEmit, catalog: Arc<Catalog>, config: Arc<RwLock<Config>>, demo: bool) -> Self {
        Self {
            emit,
            stats_emit,
            stats_gen: Arc::default(),
            stats_want: None,
            catalog,
            config,
            history: History::load(),
            client: None,
            seasons: Seasons::default(),
            cache: HashMap::new(),
            match_cache: Arc::new(Mutex::new(HashMap::new())),
            names: HashMap::new(),
            loadouts: HashMap::new(),
            last_key: String::new(),
            last: Snapshot::default(),
            demo,
            recorded_match: None,
        }
    }

    fn send(&mut self, mut s: Snapshot) {
        s.demo = self.demo;
        s.history = self.history_entries();
        s.tier_icons = self.catalog.tier_icons.clone();
        self.last = s.clone();
        (self.emit)(s);
    }

    fn status(&mut self, phase: Phase, title: &str, detail: &str) {
        self.send(Snapshot { phase, title: title.into(), detail: detail.into(), ..Default::default() });
    }

    fn history_entries(&self) -> Vec<HistoryEntry> {
        self.history
            .recent(400)
            .into_iter()
            .map(|(_, k, t)| {
                let last = k.encounters.iter().max_by_key(|e| e.time);
                let agent = last
                    .and_then(|e| self.catalog.agents.get(&e.agent))
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                let ally = last.map(|e| e.ally).unwrap_or(false);
                HistoryEntry {
                    name: k.name.clone(),
                    detail: if agent.is_empty() {
                        (if ally { "Teammate" } else { "Opponent" }).into()
                    } else {
                        format!("{} · {agent}", if ally { "Teammate" } else { "Opponent" })
                    },
                    when: history::ago(t),
                    count: k.encounters.len(),
                    ally,
                    time: t,
                }
            })
            .collect()
    }

    /// Waits for `d` or until a command arrives.
    async fn wait(&mut self, rx: &mut mpsc::UnboundedReceiver<Command>, d: Duration) -> Option<Command> {
        tokio::select! {
            _ = tokio::time::sleep(d) => None,
            c = rx.recv() => c,
        }
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Refresh => {
                self.cache.clear();
                self.last_key.clear();
            }
            Command::Reload => self.last_key.clear(),
            Command::MyStats(q) => self.my_stats(q),
        }
    }

    /// Looks up names that couldn't be fetched when we met those players.
    async fn backfill_names(&mut self, c: &RiotClient) {
        let ids = self.history.unnamed();
        if ids.is_empty() {
            return;
        }
        let mut found = 0;
        for chunk in ids.chunks(100) {
            for (id, n, t) in c.names(chunk).await.unwrap_or_default() {
                if !n.is_empty() {
                    self.history.set_name(&id, format!("{n}#{t}"));
                    found += 1;
                }
            }
        }
        log::info!("named {found} of {} unnamed encounters", ids.len());
        if found > 0 {
            self.history.save();
        }
    }

    /// Loads the signed-in player's recent matches in the background.
    fn my_stats(&mut self, queue: usize) {
        use std::sync::atomic::Ordering;
        self.stats_want = Some(queue);
        let generation = self.stats_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let emit = self.stats_emit.clone();
        let catalog = self.catalog.clone();
        if self.demo {
            emit(mystats::report(&mystats::demo(&catalog), &catalog));
            return;
        }
        let Some(client) = self.client.clone() else {
            emit(Report { state: 3, message: "Open VALORANT to load your stats.".into(), ..Default::default() });
            return;
        };
        let gen_now = self.stats_gen.clone();
        let queue = mystats::QUEUES.get(queue).copied().unwrap_or(mystats::QUEUES[0]);
        tokio::spawn(async move {
            let current = || gen_now.load(Ordering::SeqCst) == generation;
            emit(Report { state: 1, progress: "Loading matches…".into(), ..Default::default() });
            let res = mystats::fetch(&client, &client.puuid, queue, |done, total| {
                if current() && done < total {
                    emit(Report { state: 1, progress: format!("Loading matches {done}/{total}"), ..Default::default() });
                }
            })
            .await;
            if !current() {
                return;
            }
            emit(match res {
                Ok(m) => mystats::report(&m, &catalog),
                Err(e) => {
                    log::warn!("my stats: {e:#}");
                    Report { state: 3, message: "Couldn't load your matches. Try again in a minute.".into(), ..Default::default() }
                }
            });
        });
    }

    pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Command>) {
        let mut pending: Option<Command> = None;
        loop {
            if let Some(c) = pending.take() {
                self.handle(c);
            }
            if self.demo {
                if self.last_key != "demo" {
                    self.last_key = "demo".into();
                    let s = crate::demo::snapshot(&self.catalog, &self.config.read().unwrap().weapon);
                    self.send(s);
                }
                pending = self.wait(&mut rx, Duration::from_secs(3600)).await;
                continue;
            }

            if self.client.is_none() {
                match RiotClient::connect(self.catalog.client_version.clone()).await {
                    Ok(c) => {
                        log::info!("connected as {}", c.puuid);
                        let c = Arc::new(c);
                        self.seasons = c.content().await.map(|v| Seasons::from_content(&v)).unwrap_or_default();
                        self.client = Some(c.clone());
                        self.last_key.clear();
                        if let Some(q) = self.stats_want {
                            self.my_stats(q);
                        }
                        self.backfill_names(&c).await;
                    }
                    Err(e) => {
                        log::debug!("connect: {e:#}");
                        let detail = if crate::riot::read_lockfile().is_some() {
                            "Riot Client is open. Launch VALORANT and Mabat will pick it up."
                        } else {
                            "Open VALORANT and Mabat will pick it up."
                        };
                        self.status(Phase::Waiting, "Waiting for VALORANT", detail);
                        pending = self.wait(&mut rx, Duration::from_secs(3)).await;
                        continue;
                    }
                }
            }

            let client = self.client.clone().unwrap();
            if let Err(e) = self.tick(&client).await {
                log::warn!("tick: {e:#}");
                if client.presences().await.is_err() {
                    self.client = None;
                    self.cache.clear();
                    continue;
                }
            }
            pending = self.wait(&mut rx, Duration::from_secs(2)).await;
        }
    }

    async fn tick(&mut self, c: &Arc<RiotClient>) -> anyhow::Result<()> {
        let presences = c.presences().await?;
        let mine = presences.iter().find(|p| p.puuid == c.puuid && p.is_valorant).cloned();
        let Some(mine) = mine else {
            if self.last.phase != Phase::Waiting {
                self.status(Phase::Waiting, "Starting VALORANT", "Signed in. Waiting for the game to finish loading.");
            }
            return Ok(());
        };
        let mode = if mine.provisioning_flow.as_deref() == Some("CustomGame")
            || mine.party_state.as_deref() == Some("CUSTOM_GAME_SETUP")
        {
            "Custom Game".to_string()
        } else {
            queue_name(mine.queue_id.as_deref().unwrap_or(""))
        };

        match mine.loop_state.as_deref() {
            Some("PREGAME") => self.pregame(c, &presences, &mine, mode).await,
            Some("INGAME") => self.ingame(c, &presences, &mine, mode).await,
            _ => self.menus(c, &presences, &mine, mode).await,
        }
    }

    async fn menus(&mut self, c: &Arc<RiotClient>, presences: &[Presence], mine: &Presence, mode: String) -> anyhow::Result<()> {
        // Leaving a match: forget per-match caches so ranks are fresh next time.
        if matches!(self.last.phase, Phase::Pregame | Phase::InGame) {
            self.cache.clear();
            self.match_cache.lock().await.clear();
            self.loadouts.clear();
        }
        let mut members: Vec<RawPlayer> = presences
            .iter()
            .filter(|p| p.is_valorant && p.party_id.is_some() && p.party_id == mine.party_id)
            .map(|p| RawPlayer {
                puuid: p.puuid.clone(),
                team: "party".into(),
                agent: String::new(),
                locked: true,
                level: p.account_level,
                hide_level: false,
                incognito: false,
                card: p.card_id.clone(),
                title: p.title_id.clone(),
            })
            .collect();
        if !members.iter().any(|m| m.puuid == c.puuid) {
            members.push(RawPlayer {
                puuid: c.puuid.clone(),
                team: "party".into(),
                agent: String::new(),
                locked: true,
                level: mine.account_level,
                hide_level: false,
                incognito: false,
                card: mine.card_id.clone(),
                title: mine.title_id.clone(),
            });
        }
        let mut ids: Vec<_> = members.iter().map(|m| m.puuid.clone()).collect();
        ids.sort();
        let key = format!("menus|{mode}|{}", ids.join(","));
        if key == self.last_key {
            return Ok(());
        }
        self.last_key = key;
        let party_ids: HashSet<String> = ids.into_iter().collect();
        let base = Snapshot {
            phase: Phase::Menus,
            title: "In menus".into(),
            detail: if members.len() > 1 { format!("Party of {}", members.len()) } else { "Solo".into() },
            mode,
            ally_title: "Your party".into(),
            ..Default::default()
        };
        self.build(c, base, members, &party_ids, &HashMap::new(), "", None).await
    }

    async fn pregame(&mut self, c: &Arc<RiotClient>, presences: &[Presence], mine: &Presence, mode: String) -> anyhow::Result<()> {
        let (_, pl) = c.glz(&format!("/pregame/v1/players/{}", c.puuid)).await?;
        let Some(match_id) = pl["MatchID"].as_str().map(str::to_string) else { return Ok(()) };
        let (_, m) = c.glz(&format!("/pregame/v1/matches/{match_id}")).await?;
        let team_id = m["AllyTeam"]["TeamID"].as_str().unwrap_or("Blue").to_string();
        let players: Vec<RawPlayer> = m["AllyTeam"]["Players"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| RawPlayer::from_json(p, Some(&team_id)))
            .collect();
        let picks: Vec<_> = players.iter().map(|p| format!("{}:{}:{}", p.puuid, p.agent, p.locked)).collect();
        let key = format!("pregame|{match_id}|{}", picks.join(","));
        if key == self.last_key {
            return Ok(());
        }
        let first_time = !self.last_key.starts_with(&format!("pregame|{match_id}"));
        self.last_key = key;

        let map = self.catalog.map_by_id(m["MapID"].as_str().unwrap_or_default()).cloned();
        let mode = m["QueueID"].as_str().map(queue_name).filter(|_| mode != "Custom Game").unwrap_or(mode);
        let party = self.my_party(presences, mine);
        let parties = parties(presences, &players);
        if first_time || self.loadouts.is_empty() {
            self.fetch_loadouts(c, &format!("/pregame/v1/matches/{match_id}/loadouts"), &players).await;
        }
        let locked = players.iter().filter(|p| p.locked).count();
        let base = Snapshot {
            phase: Phase::Pregame,
            title: "Agent select".into(),
            detail: format!("{locked} of {} locked in", players.len()),
            mode,
            map_name: map.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
            map_banner: map.map(|m| m.banner).unwrap_or_default(),
            server: pretty_server(m["GamePodID"].as_str().unwrap_or_default()),
            ally_title: "Your team".into(),
            ..Default::default()
        };
        self.build(c, base, players, &party, &parties, &team_id, None).await
    }

    async fn ingame(&mut self, c: &Arc<RiotClient>, presences: &[Presence], mine: &Presence, mode: String) -> anyhow::Result<()> {
        let (_, pl) = c.glz(&format!("/core-game/v1/players/{}", c.puuid)).await?;
        let Some(match_id) = pl["MatchID"].as_str().map(str::to_string) else { return Ok(()) };
        let key = format!("ingame|{match_id}");
        if key == self.last_key {
            return Ok(());
        }
        let (status, m) = c.glz(&format!("/core-game/v1/matches/{match_id}")).await?;
        if !status.is_success() {
            anyhow::bail!("core-game match: {status}");
        }
        self.last_key = key;
        let players: Vec<RawPlayer> = m["Players"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| RawPlayer::from_json(p, None))
            .filter(|p| !p.agent.is_empty())
            .collect();
        let my_team = players.iter().find(|p| p.puuid == c.puuid).map(|p| p.team.clone()).unwrap_or_default();
        let map = self.catalog.map_by_id(m["MapID"].as_str().unwrap_or_default()).cloned();
        let mode = m["MatchmakingData"]["QueueID"]
            .as_str()
            .map(queue_name)
            .filter(|_| mode != "Custom Game")
            .unwrap_or(mode);
        let party = self.my_party(presences, mine);
        let parties = parties(presences, &players);
        self.fetch_loadouts(c, &format!("/core-game/v1/matches/{match_id}/loadouts"), &players).await;
        let teams: HashSet<_> = players.iter().map(|p| p.team.as_str()).collect();
        let ffa = teams.len() > 2;
        let base = Snapshot {
            phase: Phase::InGame,
            title: map.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| "In match".into()),
            detail: format!("{} players", players.len()),
            mode,
            map_name: map.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
            map_banner: map.map(|m| m.banner).unwrap_or_default(),
            server: pretty_server(m["GamePodID"].as_str().unwrap_or_default()),
            ally_title: if ffa { "Players".into() } else { "Your team".into() },
            enemy_title: "Enemy team".into(),
            ..Default::default()
        };
        let team = if ffa { String::new() } else { my_team };
        self.build(c, base, players, &party, &parties, &team, Some(&match_id)).await
    }

    fn my_party(&self, presences: &[Presence], mine: &Presence) -> HashSet<String> {
        presences
            .iter()
            .filter(|p| p.party_id.is_some() && p.party_id == mine.party_id)
            .map(|p| p.puuid.clone())
            .chain(std::iter::once(mine.puuid.clone()))
            .collect()
    }

    async fn fetch_loadouts(&mut self, c: &RiotClient, path: &str, players: &[RawPlayer]) {
        let Ok((_, v)) = c.glz(path).await else { return };
        for (i, entry) in v["Loadouts"].as_array().into_iter().flatten().enumerate() {
            let loadout = if entry["Loadout"].is_object() { &entry["Loadout"] } else { entry };
            let subject = entry["Subject"]
                .as_str()
                .or_else(|| loadout["Subject"].as_str())
                .map(str::to_string)
                .or_else(|| players.get(i).map(|p| p.puuid.clone()));
            let Some(subject) = subject else { continue };
            let items: Loadout = loadout["Items"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(weapon, item)| {
                    let skin = item["Sockets"][SKIN_SOCKET]["Item"]["ID"].as_str()?;
                    Some((weapon.to_lowercase(), skin.to_lowercase()))
                })
                .collect();
            self.loadouts.insert(subject, items);
        }
    }

    /// Skin name and tier colour of `weapon` in a player's loadout.
    fn skin(&self, puuid: &str, weapon: &str) -> Option<(String, Option<(u8, u8, u8)>)> {
        let wid = self.catalog.weapon_uuid(weapon)?;
        let skin_id = self.loadouts.get(puuid)?.get(wid)?;
        self.catalog.skin_name(weapon, skin_id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn build(
        &mut self,
        c: &Arc<RiotClient>,
        mut base: Snapshot,
        mut players: Vec<RawPlayer>,
        my_party: &HashSet<String>,
        parties: &HashMap<String, usize>,
        my_team: &str,
        match_id: Option<&str>,
    ) -> anyhow::Result<()> {
        // Names (cached across ticks).
        let missing: Vec<String> = players
            .iter()
            .map(|p| p.puuid.clone())
            .filter(|id| !self.names.contains_key(id))
            .collect();
        if !missing.is_empty() {
            for (id, n, t) in c.names(&missing).await.unwrap_or_default() {
                if !n.is_empty() {
                    self.names.insert(id, (n, t));
                }
            }
        }

        players.sort_by(|a, b| {
            parties.get(&a.puuid).cmp(&parties.get(&b.puuid)).reverse().then(b.level.cmp(&a.level))
        });

        let mut seen_map = HashMap::new();
        if let Some(mid) = match_id {
            for p in &players {
                if p.puuid != c.puuid && !my_party.contains(&p.puuid) {
                    if let Some((count, _)) = self.history.summary(&p.puuid, mid) {
                        seen_map.insert(p.puuid.clone(), format!("{count}×"));
                    }
                }
            }
        }

        let weapon = self.config.read().unwrap().weapon.clone();
        let to_view = |p: &RawPlayer| -> PlayerView {
            let is_self = p.puuid == c.puuid;
            let in_party = my_party.contains(&p.puuid);
            let agent = self.catalog.agents.get(&p.agent);
            let (name, tag) = self.names.get(&p.puuid).cloned().unwrap_or_default();
            let hidden = p.incognito && !is_self && !in_party;
            let (skin, skin_color) = self.skin(&p.puuid, &weapon).unwrap_or_default();
            let loadout = if self.loadouts.contains_key(&p.puuid) {
                CARD_WEAPONS
                    .iter()
                    .filter_map(|w| self.skin(&p.puuid, w).map(|(s, col)| (w.to_string(), s, col)))
                    .collect()
            } else {
                Vec::new()
            };
            let met = if is_self || in_party {
                String::new()
            } else {
                match self.history.met(&p.puuid, match_id.unwrap_or_default()) {
                    Some((count, last, ally, agent)) => {
                        let mut parts = vec![
                            if count == 1 { "1 match".to_string() } else { format!("{count} matches") },
                            format!("last {}", history::ago(last)),
                        ];
                        let agent = self.catalog.agents.get(&agent).map(|a| a.name.clone());
                        parts.push(match (ally, count - ally) {
                            (a, 0) => format!("{} as teammate", if a == 1 { "once".into() } else { format!("{a}×") }),
                            (0, e) => format!("{} as opponent", if e == 1 { "once".into() } else { format!("{e}×") }),
                            (a, e) => format!("{a} with, {e} against"),
                        });
                        if let Some(agent) = agent {
                            parts.push(format!("was {agent}"));
                        }
                        parts.join(" · ")
                    }
                    None => "First time you've met".into(),
                }
            };
            PlayerView {
                puuid: p.puuid.clone(),
                name: if hidden { agent.map(|a| a.name.clone()).unwrap_or_else(|| "Hidden player".into()) } else { name },
                tag: if hidden { String::new() } else { tag },
                agent_name: agent.map(|a| a.name.clone()).unwrap_or_default(),
                agent_icon: agent.map(|a| a.icon.clone()).unwrap_or_default(),
                agent_locked: p.locked,
                is_self,
                hidden,
                party: parties.get(&p.puuid).copied(),
                level: if p.hide_level && !is_self && !in_party { None } else { p.level },
                skin,
                skin_color,
                data: self.cache.get(&p.puuid).cloned(),
                seen: seen_map.get(&p.puuid).cloned(),
                card: if hidden { String::new() } else { p.card.as_ref().and_then(|id| self.catalog.cards.get(id)).cloned().unwrap_or_default() },
                title: if hidden { String::new() } else { p.title.as_ref().and_then(|id| self.catalog.titles.get(id)).cloned().unwrap_or_default() },
                loadout,
                party_with: Vec::new(),
                met,
            }
        };
        let mut views: Vec<PlayerView> = players.iter().map(to_view).collect();
        // Party members by name (hidden players by agent).
        for i in 0..views.len() {
            let Some(party) = views[i].party else { continue };
            let others = views
                .iter()
                .enumerate()
                .filter(|(j, v)| *j != i && v.party == Some(party))
                .map(|(_, v)| if v.is_self { "you".to_string() } else { v.name.clone() })
                .collect();
            views[i].party_with = others;
        }
        let split = |views: &[PlayerView]| -> (Vec<PlayerView>, Vec<PlayerView>) {
            let mut ally = vec![];
            let mut enemy = vec![];
            for (v, p) in views.iter().zip(&players) {
                if my_team.is_empty() || p.team == my_team { ally.push(v.clone()) } else { enemy.push(v.clone()) }
            }
            (ally, enemy)
        };
        let (a, e) = split(&views);
        base.ally = a;
        base.enemy = e;

        let todo: Vec<String> = players.iter().map(|p| p.puuid.clone()).filter(|id| !self.cache.contains_key(id)).collect();
        let total = players.len();
        base.loading = (!todo.is_empty()).then_some((total - todo.len(), total));
        self.send(base.clone());

        if !todo.is_empty() {
            let seasons = self.seasons.clone();
            let mc = self.match_cache.clone();
            let cat = self.catalog.clone();
            let details = self.config.read().unwrap().columns.needs_match_details();
            let mut stream = futures::stream::iter(todo.into_iter().map(|id| {
                let c = c.clone();
                let seasons = seasons.clone();
                let mc = mc.clone();
                let cat = cat.clone();
                async move {
                    let (rank, st) = tokio::join!(
                        stats::fetch_rank(&c, &id, &seasons),
                        stats::fetch_match_stats(&c, &id, &mc, &cat, details)
                    );
                    (id, PlayerData { rank, stats: st })
                }
            }))
            .buffer_unordered(4);
            let mut done = total - base.loading.map(|(d, t)| t - d).unwrap_or(0);
            while let Some((id, data)) = stream.next().await {
                done += 1;
                self.cache.insert(id.clone(), data.clone());
                for v in base.ally.iter_mut().chain(base.enemy.iter_mut()) {
                    if v.puuid == id {
                        v.data = Some(data.clone());
                    }
                }
                base.loading = (done < total).then_some((done, total));
                self.send(base.clone());
            }
        }

        // Remember who we played with.
        if let Some(mid) = match_id {
            if self.config.read().unwrap().track_encounters && self.recorded_match.as_deref() != Some(mid) {
                self.recorded_match = Some(mid.to_string());
                for (v, p) in views.iter().zip(&players) {
                    if v.is_self || my_party.contains(&p.puuid) {
                        continue;
                    }
                    // Empty when the lookup failed; `record` then keeps any name we already had.
                    let name = self.names.get(&p.puuid).map(|(n, t)| format!("{n}#{t}")).unwrap_or_default();
                    self.history.record(
                        &p.puuid,
                        &name,
                        Encounter {
                            match_id: mid.to_string(),
                            time: history::now(),
                            agent: p.agent.clone(),
                            ally: my_team.is_empty() || p.team == my_team,
                        },
                    );
                }
                self.history.save();
            }
        }
        Ok(())
    }
}

/// Groups players in the match into parties of two or more and gives each
/// a stable colour index.
fn parties(presences: &[Presence], players: &[RawPlayer]) -> HashMap<String, usize> {
    let in_match: HashSet<&str> = players.iter().map(|p| p.puuid.as_str()).collect();
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for p in presences {
        if !in_match.contains(p.puuid.as_str()) || p.party_size < 2 {
            continue;
        }
        if let Some(pid) = &p.party_id {
            groups.entry(pid.clone()).or_default().push(p.puuid.clone());
        }
    }
    let mut groups: Vec<Vec<String>> = groups.into_values().filter(|g| g.len() > 1).collect();
    groups.sort();
    let mut out = HashMap::new();
    for (i, g) in groups.into_iter().enumerate() {
        for id in g {
            out.insert(id, i);
        }
    }
    out
}
