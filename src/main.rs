#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod config;
mod demo;
mod game;
mod history;
mod model;
mod riot;
mod stats;
mod update;
mod view;

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use slint::ComponentHandle;
use tokio::sync::mpsc;

use crate::assets::Catalog;
use crate::config::Config;
use crate::game::{Command, Worker};

slint::include_modules!();

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("mabat=info")).init();
    let demo = std::env::args().any(|a| a == "--demo");
    update::cleanup();

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).build()?;
    let config = Arc::new(RwLock::new(Config::load()));

    let ui = AppWindow::new()?;
    let bridge = view::Bridge::new(ui.as_weak(), rt.handle().clone());

    // ---- initial state from config
    {
        let cfg = config.read().unwrap();
        let app = ui.global::<App>();
        app.set_version(env!("CARGO_PKG_VERSION").into());
        // `--page encounters|settings` opens straight onto that page.
        let args: Vec<String> = std::env::args().collect();
        if let Some(p) = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)) {
            app.set_page(match p.as_str() {
                "encounters" => 1,
                "settings" => 2,
                _ => 0,
            });
        }
        // `--card ally:1` / `--card enemy:0` opens that player's card pinned
        // (for screenshots).
        if let Some(c) = args.iter().position(|a| a == "--card").and_then(|i| args.get(i + 1)) {
            if let Some((team, idx)) = c.split_once(':') {
                let (ally, idx) = (team != "enemy", idx.parse().unwrap_or(0));
                let weak = ui.as_weak();
                // After the first match data has arrived (a phase change closes cards).
                slint::Timer::single_shot(std::time::Duration::from_secs(3), move || {
                    if let Some(ui) = weak.upgrade() {
                        let hover = ui.global::<Hover>();
                        hover.set_ally(ally);
                        hover.set_index(idx);
                        hover.set_pinned(true);
                    }
                });
            }
        }
        app.set_weapon(cfg.weapon.clone().into());
        app.set_track_encounters(cfg.track_encounters);
        app.set_check_updates(cfg.check_updates);
        app.set_theme_index(match cfg.theme.as_str() {
            "light" => 1,
            "dark" => 2,
            _ => 0,
        });
        let c = &cfg.columns;
        let cols = ui.global::<Cols>();
        cols.set_skin(c.skin);
        cols.set_rr(c.rr);
        cols.set_peak(c.peak);
        cols.set_previous(c.previous);
        cols.set_leaderboard(c.leaderboard);
        cols.set_headshot(c.headshot);
        cols.set_winrate(c.winrate);
        cols.set_kd(c.kd);
        cols.set_earned_rr(c.earned_rr);
        cols.set_recent(c.recent);
        cols.set_level(c.level);
        ui.invoke_theme_changed();
    }

    let (tx, rx) = mpsc::unbounded_channel::<Command>();

    // ---- callbacks
    let app = ui.global::<App>();
    {
        let tx = tx.clone();
        app.on_refresh(move || {
            let _ = tx.send(Command::Refresh);
        });
    }
    {
        let tx = tx.clone();
        let config = config.clone();
        app.on_weapon_selected(move |w| {
            let mut c = config.write().unwrap();
            c.weapon = w.to_string();
            c.save();
            let _ = tx.send(Command::Reload);
        });
    }
    {
        let config = config.clone();
        let weak = ui.as_weak();
        app.on_theme_selected(move |i| {
            let mut c = config.write().unwrap();
            c.theme = match i {
                1 => "light",
                2 => "dark",
                _ => "system",
            }
            .into();
            c.save();
            if let Some(ui) = weak.upgrade() {
                ui.invoke_theme_changed();
            }
        });
    }
    {
        let config = config.clone();
        app.on_track_toggled(move |on| {
            let mut c = config.write().unwrap();
            c.track_encounters = on;
            c.save();
        });
    }
    app.on_copy(|text| {
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text.to_string())) {
            Ok(()) => {}
            Err(e) => log::warn!("clipboard: {e}"),
        }
    });
    app.on_open_data_folder(|| {
        let _ = std::process::Command::new("explorer").arg(config::data_dir()).spawn();
    });
    {
        let config = config.clone();
        let weak = ui.as_weak();
        let tx = tx.clone();
        ui.global::<Cols>().on_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let cols = ui.global::<Cols>();
            let mut c = config.write().unwrap();
            let needed_details = c.columns.needs_match_details();
            c.columns = config::Columns {
                skin: cols.get_skin(),
                rr: cols.get_rr(),
                peak: cols.get_peak(),
                previous: cols.get_previous(),
                leaderboard: cols.get_leaderboard(),
                headshot: cols.get_headshot(),
                winrate: cols.get_winrate(),
                kd: cols.get_kd(),
                earned_rr: cols.get_earned_rr(),
                recent: cols.get_recent(),
                level: cols.get_level(),
            };
            c.save();
            // K/D and HS% weren't fetched while both were off.
            if c.columns.needs_match_details() && !needed_details {
                let _ = tx.send(Command::Refresh);
            }
        });
    }

    // ---- updates
    let latest: Arc<Mutex<Option<update::Release>>> = Arc::new(Mutex::new(None));
    {
        let (rt, weak, latest) = (rt.handle().clone(), ui.as_weak(), latest.clone());
        app.on_check_for_updates(move || check_for_updates(&rt, weak.clone(), latest.clone(), true));
    }
    {
        let config = config.clone();
        app.on_check_updates_toggled(move |on| {
            let mut c = config.write().unwrap();
            c.check_updates = on;
            c.save();
        });
    }
    app.on_open_releases(|| {
        let _ = std::process::Command::new("explorer").arg(update::releases_page()).spawn();
    });
    {
        let (rt, weak, latest) = (rt.handle().clone(), ui.as_weak(), latest.clone());
        app.on_update_now(move || {
            let Some(rel) = latest.lock().unwrap().clone() else { return };
            let weak = weak.clone();
            if let Some(ui) = weak.upgrade() {
                ui.global::<App>().set_update_state(4);
                ui.global::<App>().set_update_progress(0.0);
            }
            rt.spawn(async move {
                let w = weak.clone();
                let last = Mutex::new(-1i32);
                let res = update::install(&rel, |p| {
                    let pct = (p * 100.0) as i32;
                    let mut l = last.lock().unwrap();
                    if *l != pct {
                        *l = pct;
                        let _ = w.upgrade_in_event_loop(move |ui| ui.global::<App>().set_update_progress(p));
                    }
                })
                .await;
                match res.and_then(|exe| update::relaunch(&exe)) {
                    Ok(()) => {
                        log::info!("updated to {}, restarting", rel.version);
                        let _ = slint::invoke_from_event_loop(|| {
                            let _ = slint::quit_event_loop();
                        });
                    }
                    Err(e) => {
                        log::warn!("update failed: {e:#}");
                        let msg = format!("Update failed: {e}");
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            let app = ui.global::<App>();
                            app.set_update_error(msg.into());
                            app.set_update_state(5);
                        });
                    }
                }
            });
        });
    }
    // Quietly look for a release shortly after startup, then every 6 hours.
    {
        let (handle, weak, latest, config) = (rt.handle().clone(), ui.as_weak(), latest.clone(), config.clone());
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            loop {
                if config.read().unwrap().check_updates {
                    check_for_updates(&handle, weak.clone(), latest.clone(), false);
                }
                tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
            }
        });
    }

    // ---- background worker
    {
        let bridge = bridge.clone();
        let config = config.clone();
        let weak = ui.as_weak();
        rt.spawn(async move {
            let http = riot::RiotClient::http_client();
            let catalog = Arc::new(Catalog::load(&http).await.unwrap_or_default());
            let weapons: Vec<String> = catalog.weapons.iter().map(|w| w.name.clone()).collect();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let model: Vec<slint::SharedString> = weapons.into_iter().map(Into::into).collect();
                ui.global::<App>().set_weapons(slint::ModelRc::new(slint::VecModel::from(model)));
            });
            let emit: game::Emit = Arc::new(move |s| bridge.push(s));
            Worker::new(emit, catalog, config, demo).run(rx).await;
        });
    }

    ui.show()?;
    slint::run_event_loop()?;
    drop(tx);
    rt.shutdown_background();
    Ok(())
}

/// Asks GitHub for a newer release. Manual checks show progress and errors;
/// automatic ones only speak up when there is something to install.
fn check_for_updates(
    rt: &tokio::runtime::Handle,
    weak: slint::Weak<AppWindow>,
    latest: Arc<Mutex<Option<update::Release>>>,
    manual: bool,
) {
    if manual {
        if let Some(ui) = weak.upgrade() {
            ui.global::<App>().set_update_state(1);
        }
    }
    rt.spawn(async move {
        let res = update::check().await;
        if let Err(e) = &res {
            log::warn!("update check: {e:#}");
        }
        let found = res.as_ref().ok().and_then(|r| r.clone());
        *latest.lock().unwrap() = found.clone();
        let err = res.err().map(|e| format!("Couldn't check for updates: {e}"));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let app = ui.global::<App>();
            // Don't interrupt a download in progress.
            if app.get_update_state() == 4 {
                return;
            }
            match (found, err) {
                (Some(rel), _) => {
                    app.set_update_version(rel.version.into());
                    app.set_update_state(3);
                }
                (None, None) => app.set_update_state(2),
                (None, Some(e)) if manual => {
                    app.set_update_error(e.into());
                    app.set_update_state(5);
                }
                (None, Some(_)) => {}
            }
        });
    });
}
