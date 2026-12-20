//! Converts worker `Snapshot`s into Slint models and lazily loads the remote
//! images (agent portraits, rank icons, map banners) they reference.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, Color, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel, Weak};

use crate::assets::{rank_color, rank_name};
use crate::model::{Phase, PlayerView, Snapshot};
use crate::history::ago;
use crate::{ActCell, App, AppWindow, GearCell, HistoryRow, MatchCell, PlayerRow};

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
            pixels: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashSet::new()),
        }))
    }

    /// Called from the worker thread with a fresh snapshot.
    pub fn push(&self, s: Snapshot) {
        *self.0.latest.lock().unwrap() = Some(s);
        self.schedule_render();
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

    fn render(&self) {
        let Some(ui) = self.0.ui.upgrade() else { return };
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
        let hist: Vec<HistoryRow> = s
            .history
            .iter()
            .map(|h| HistoryRow {
                name: h.name.clone().into(),
                detail: h.detail.clone().into(),
                when: h.when.clone().into(),
                count: h.count as i32,
                ally: h.ally,
            })
            .collect();
        app.set_history(ModelRc::new(VecModel::from(hist)));
    }
}
