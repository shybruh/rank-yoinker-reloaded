//! Converts worker `Snapshot`s into Slint models and lazily loads the remote
//! images (agent portraits, rank icons, map banners) they reference.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, Color, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel, Weak};

use crate::assets::{rank_color, rank_name};
use crate::model::{Phase, PlayerView, Snapshot};
use crate::history::ago;
use crate::mystats::Report;
use crate::{ActCell, AgentStat, App, AppWindow, GameRow, GearCell, HistoryRow, MapStat, MatchCell, PlayerRow, StatTile, TrendPoint, TrendSeries, WeaponStat};

const PARTY_COLORS: [(u8, u8, u8); 7] = [
    (227, 67, 67),
    (171, 71, 214),
    (67, 110, 227),
    (38, 190, 170),
    (94, 190, 67),
    (230, 168, 30),
    (212, 82, 160),
];

type Pixels = SharedPixelBuffer<Rgba8Pixel>;

struct Inner {
    ui: Weak<AppWindow>,
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    latest: Mutex<Option<Snapshot>>,
    stats: Mutex<Option<Report>>,
    pixels: Mutex<HashMap<String, Pixels>>,
    pending: Mutex<HashSet<String>>,
}

#[derive(Clone)]
pub struct Bridge(Arc<Inner>);

thread_local! {
    static IMAGES: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb_u8(r, g, b)
}

impl Bridge {
    pub fn new(ui: Weak<AppWindow>, rt: tokio::runtime::Handle) -> Self {
        Self(Arc::new(Inner {
            ui,
            rt,
            http: reqwest::Client::new(),
            latest: Mutex::new(None),
            stats: Mutex::new(None),
            pixels: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashSet::new()),
        }))
    }

    /// Called from the worker thread with a fresh snapshot.
    pub fn push(&self, s: Snapshot) {
        *self.0.latest.lock().unwrap() = Some(s);
        self.schedule_render();
    }

    /// Called from the worker with a new "My stats" report.
    pub fn push_stats(&self, r: Report) {
        {
            let mut cur = self.0.stats.lock().unwrap();
            // Keep showing the last results while a reload is in progress.
            match (cur.as_mut(), r.state) {
                (Some(old), 1) if old.state == 2 || old.state == 1 && !old.tiles.is_empty() => {
                    old.state = 1;
                    old.progress = r.progress;
                }
                _ => *cur = Some(r),
            }
        }
        self.schedule_render();
    }

    fn render_stats(&self, ui: &AppWindow) {
        let Some(r) = self.0.stats.lock().unwrap().clone() else { return };
        let app = ui.global::<App>();
        app.set_stats_state(r.state);
        app.set_stats_message(r.message.into());
        app.set_stats_progress(r.progress.into());
        app.set_stats_summary(r.summary.into());
        let tiles: Vec<StatTile> = r
            .tiles
            .iter()
            .map(|t| StatTile { label: t.label.clone().into(), value: t.value.clone().into(), sub: t.sub.clone().into() })
            .collect();
        app.set_stat_tiles(ModelRc::new(VecModel::from(tiles)));
        let agents: Vec<AgentStat> = r
            .agents
            .iter()
            .map(|a| AgentStat {
                name: a.name.clone().into(),
                icon: self.image(&a.icon),
                games: a.games as i32,
                pick: a.pick,
                pick_text: format!("{}%", (a.pick * 100.0).round()).into(),
                wr: a.winrate.clone().into(),
                kd: a.kd.clone().into(),
                hs: a.hs.clone().into(),
                acs: a.acs.clone().into(),
            })
            .collect();
        app.set_stat_agents(ModelRc::new(VecModel::from(agents)));
        let maps: Vec<MapStat> = r
            .maps
            .iter()
            .map(|m| MapStat {
                name: m.name.clone().into(),
                games: m.games as i32,
                record: m.record.clone().into(),
                wr: m.winrate,
                wr_text: format!("{}%", (m.winrate * 100.0).round()).into(),
            })
            .collect();
        app.set_stat_maps(ModelRc::new(VecModel::from(maps)));
        let games: Vec<GameRow> = r
            .games
            .iter()
            .map(|g| GameRow {
                result: g.result as i32,
                map: g.map.clone().into(),
                agent_icon: self.image(&g.agent_icon),
                score: g.score.clone().into(),
                kda: g.kda.clone().into(),
                acs: g.acs.clone().into(),
                hs: g.hs.clone().into(),
                when: if g.start > 0 { ago(g.start).into() } else { "".into() },
            })
            .collect();
        app.set_stat_games(ModelRc::new(VecModel::from(games)));
        let weapons: Vec<WeaponStat> = r
            .weapons
            .iter()
            .map(|w| WeaponStat {
                name: w.name.clone().into(),
                icon: self.image(&w.icon),
                kills: w.kills as i32,
                share: w.share,
                share_text: format!("{}%", (w.share * 100.0).round()).into(),
                rounds: w.rounds as i32,
                hs: w.hs.clone().into(),
            })
            .collect();
        app.set_stat_weapons(ModelRc::new(VecModel::from(weapons)));
        let trends: Vec<TrendSeries> = r
            .trends
            .iter()
            .map(|t| TrendSeries {
                name: t.name.clone().into(),
                line: t.line.clone().into(),
                points: ModelRc::new(VecModel::from(
                    t.points
                        .iter()
                        .map(|p| TrendPoint { x: p.x, y: p.y, result: p.result as i32, label: p.label.clone().into() })
                        .collect::<Vec<_>>(),
                )),
                avg_y: t.avg_y,
                avg: t.avg.clone().into(),
                hi: t.hi.clone().into(),
                lo: t.lo.clone().into(),
            })
            .collect();
        app.set_stat_trends(ModelRc::new(VecModel::from(trends)));
    }

    fn schedule_render(&self) {
        let me = self.clone();
        let _ = slint::invoke_from_event_loop(move || me.render());
    }

    /// Returns the image if loaded, otherwise kicks off a download and
    /// returns an empty image (the view re-renders once it arrives).
    fn image(&self, url: &str) -> Image {
        if url.is_empty() {
            return Image::default();
        }
        if let Some(img) = IMAGES.with(|m| m.borrow().get(url).cloned()) {
            return img;
        }
        if let Some(px) = self.0.pixels.lock().unwrap().get(url).cloned() {
            let img = Image::from_rgba8(px);
            IMAGES.with(|m| m.borrow_mut().insert(url.to_string(), img.clone()));
            return img;
        }
        if self.0.pending.lock().unwrap().insert(url.to_string()) {
            let me = self.clone();
            let url = url.to_string();
            self.0.rt.spawn(async move {
                let bytes = match me.0.http.get(&url).send().await {
                    Ok(r) => r.bytes().await.ok(),
                    Err(_) => None,
                };
                let px = bytes.and_then(|b| image::load_from_memory(&b).ok()).map(|img| {
                    // Keep textures small; banners are the largest thing we draw.
                    let img = if img.width() > 900 { img.resize(900, 900, image::imageops::FilterType::Triangle) } else { img };
                    let rgba = img.to_rgba8();
                    Pixels::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height())
                });
                if let Some(px) = px {
                    me.0.pixels.lock().unwrap().insert(url, px);
                    me.schedule_render();
                }
            });
        }
        Image::default()
    }

    fn tier_icon(&self, s: &Snapshot, tier: u32) -> Image {
        s.tier_icons.get(&tier).map(|u| self.image(u)).unwrap_or_default()
    }

    fn row(&self, s: &Snapshot, p: &PlayerView) -> PlayerRow {
        let mut sub = Vec::new();
        if p.hidden {
            sub.push("Streamer mode".to_string());
        } else if !p.agent_name.is_empty() {
            sub.push(if p.agent_locked { p.agent_name.clone() } else { format!("{} (picking)", p.agent_name) });
        } else if matches!(s.phase, Phase::Pregame) {
            sub.push("Choosing agent".to_string());
        }
        match p.level {
            Some(l) => sub.push(format!("Level {l}")),
            None if !p.is_self => sub.push("Level hidden".into()),
            None => {}
        }
        if p.party.is_some() && !p.is_self {
            sub.push("Party".into());
        }
        let party = p.party.map(|i| PARTY_COLORS[i % PARTY_COLORS.len()]);
        let mut row = PlayerRow {
            name: p.name.clone().into(),
            tag: p.tag.clone().into(),
            subtitle: sub.join(" · ").into(),
            agent_icon: self.image(&p.agent_icon),
            agent_locked: p.agent_locked,
            is_self: p.is_self,
            hidden: p.hidden,
            has_party: party.is_some(),
            party_color: party.map(rgb).unwrap_or_default(),
            loading: p.data.is_none(),
            level: p.level.map(|l| l.to_string()).unwrap_or_else(|| "—".into()).into(),
            skin: p.skin.clone().into(),
            skin_color: p.skin_color.map(rgb).unwrap_or_default(),
            has_skin_color: p.skin_color.is_some(),
            seen: p.seen.clone().unwrap_or_default().into(),
            card_art: self.image(&p.card),
            has_card: !p.card.is_empty(),
            title: p.title.clone().into(),
            met: p.met.clone().into(),
            party_with: p.party_with.join(", ").into(),
            copy_text: if p.hidden || p.name.is_empty() {
                "".into()
            } else if p.tag.is_empty() {
                p.name.clone().into()
            } else {
                format!("{}#{}", p.name, p.tag).into()
            },
            loadout: ModelRc::new(VecModel::from(
                p.loadout
                    .iter()
                    .map(|(w, skin, col)| GearCell {
                        weapon: w.clone().into(),
                        skin: skin.clone().into(),
                        color: col.map(rgb).unwrap_or_default(),
                        has_color: col.is_some(),
                    })
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        };
        if let Some(d) = &p.data {
            let r = &d.rank;
            row.rank_icon = self.tier_icon(s, r.tier);
            row.rank_name = rank_name(r.tier).into();
            row.rank_color = rgb(rank_color(r.tier));
            row.rr = if r.tier > 2 { format!("{} RR", r.rr).into() } else { "".into() };
            row.peak_icon = self.tier_icon(s, r.peak_tier);
            row.peak_name = rank_name(r.peak_tier).into();
            row.peak_act = r.peak_label.clone().into();
            row.prev_icon = self.tier_icon(s, r.prev_tier);
            row.prev_name = rank_name(r.prev_tier).into();
            row.leaderboard = if r.leaderboard > 0 { format!("#{}", r.leaderboard) } else { "—".into() }.into();
            row.wr = r.winrate.map(|w| format!("{w}%")).unwrap_or_else(|| "—".into()).into();
            row.games = if r.games > 0 { format!("{} games", r.games).into() } else { "".into() };
            row.record = match r.winrate {
                Some(wr) if r.games > 0 => format!("{}W {}L · {wr}% this act", r.wins, r.games - r.wins).into(),
                _ => "".into(),
            };
            let acts: Vec<ActCell> = r
                .acts
                .iter()
                .map(|a| ActCell { label: a.label.clone().into(), icon: self.tier_icon(s, a.tier) })
                .collect();
            row.acts = ModelRc::new(VecModel::from(acts));
            let st = &d.stats;
            row.hs = st.hs.map(|h| format!("{h}%")).unwrap_or_else(|| "—".into()).into();
            row.kd = st.kd.map(|k| format!("{k:.2}")).unwrap_or_else(|| "—".into()).into();
            let recent: Vec<i32> = st.recent.iter().map(|&r| r as i32).collect();
            row.recent = ModelRc::new(VecModel::from(recent));
            if let Some(streak) = &st.streak {
                row.streak = streak.text.clone().into();
                row.streak_win = streak.win;
            }
            if !p.is_self {
                row.smurf = crate::stats::smurf_hint(p.level, r).unwrap_or_default().into();
            }
            let matches: Vec<MatchCell> = st
                .matches
                .iter()
                .zip(&st.recent)
                .map(|(m, &r)| MatchCell {
                    result: r as i32,
                    map: m.map.clone().into(),
                    delta: if m.delta > 0 { format!("+{}", m.delta) } else if m.delta < 0 { format!("−{}", -m.delta) } else { "0".into() }.into(),
                    when: if m.start > 0 { ago(m.start).into() } else { "".into() },
                })
                .collect();
            row.matches = ModelRc::new(VecModel::from(matches));
            if let Some(delta) = st.rr_delta {
                let delta = delta - st.afk_penalty.abs();
                row.delta = if delta >= 0 { format!("+{delta}") } else { format!("−{}", delta.abs()) }.into();
                row.delta_kind = if delta >= 0 { 1 } else { -1 };
            }
        }
        row
    }

    /// Redraws from the last snapshot (after a view-only setting changed).
    pub fn rerender(&self) {
        self.schedule_render();
    }

    fn render(&self) {
        let Some(ui) = self.0.ui.upgrade() else { return };
        self.render_stats(&ui);
        let Some(s) = self.0.latest.lock().unwrap().clone() else { return };
        let app = ui.global::<App>();
        app.set_phase(match s.phase {
            Phase::Connecting => 0,
            Phase::Waiting => 1,
            Phase::Menus => 2,
            Phase::Pregame => 3,
            Phase::InGame => 4,
        });
        app.set_title(s.title.clone().into());
        app.set_detail(s.detail.clone().into());
        app.set_mode(s.mode.clone().into());
        app.set_map_name(s.map_name.clone().into());
        let banner = self.image(&s.map_banner);
        app.set_has_map(banner.size().width > 0);
        app.set_map_banner(banner);
        app.set_server(s.server.clone().into());
        app.set_ally_title(s.ally_title.clone().into());
        app.set_enemy_title(s.enemy_title.clone().into());
        app.set_demo(s.demo);
        app.set_loading(
            s.loading
                .map(|(d, t)| format!("Loading players {d}/{t}"))
                .unwrap_or_default()
                .into(),
        );
        let ally: Vec<PlayerRow> = s.ally.iter().map(|p| self.row(&s, p)).collect();
        let enemy: Vec<PlayerRow> = s.enemy.iter().map(|p| self.row(&s, p)).collect();
        app.set_ally(ModelRc::new(VecModel::from(ally)));
        app.set_enemy(ModelRc::new(VecModel::from(enemy)));
        // Encounters: filtered, grouped by how long ago.
        let filter = app.get_history_filter();
        let now = crate::history::now();
        let group = |t: i64| match now - t {
            d if d < 86400 => "Last 24 hours",
            d if d < 7 * 86400 => "This week",
            d if d < 30 * 86400 => "This month",
            _ => "Earlier",
        };
        let mut last_group = "";
        let hist: Vec<HistoryRow> = s
            .history
            .iter()
            .filter(|h| match filter {
                1 => h.count >= 2,
                2 => h.ally,
                3 => !h.ally,
                _ => true,
            })
            .map(|h| {
                let g = group(h.time);
                let header = if g != last_group { g } else { "" };
                last_group = g;
                HistoryRow {
                    name: h.name.clone().into(),
                    detail: h.detail.clone().into(),
                    when: h.when.clone().into(),
                    count: h.count as i32,
                    ally: h.ally,
                    header: header.into(),
                }
            })
            .collect();
        let again = s.history.iter().filter(|h| h.count >= 2).count();
        app.set_history_summary(
            if s.history.is_empty() {
                String::new()
            } else {
                format!(
                    "{} players · {again} met more than once · last {} days",
                    s.history.len(),
                    crate::history::KEEP_DAYS
                )
            }
            .into(),
        );
        app.set_history(ModelRc::new(VecModel::from(hist)));
    }
}
