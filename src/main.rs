#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod config;
mod demo;
mod game;
mod history;
mod model;
mod riot;
mod stats;
mod view;

use std::sync::{Arc, RwLock};

use slint::ComponentHandle;
use tokio::sync::mpsc;

use crate::assets::Catalog;
use crate::config::Config;
use crate::game::{Command, Worker};

slint::include_modules!();

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("rank_yoinker=info")).init();
    let demo = std::env::args().any(|a| a == "--demo");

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
        app.set_weapon(cfg.weapon.clone().into());
        app.set_track_encounters(cfg.track_encounters);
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
        app.on_toggle_demo(move || {
            let _ = tx.send(Command::ToggleDemo);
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
