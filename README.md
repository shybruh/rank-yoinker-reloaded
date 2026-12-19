# Rank Yoinker Reloaded

A Rust rewrite of [VALORANT rank yoinker](https://github.com/mdevio/VALORANT-rank-yoinker) with a compact shadcn/ui-style desktop UI built on [Slint](https://slint.dev), using [Lucide](https://lucide.dev) icons and the [Geist](https://vercel.com/font) font.

For every player in your match it shows the agent, current rank and RR, peak rank (with episode/act), win rate, recent form (W/L for their last five competitive games), account level, and the skin on a weapon you choose. You can also turn on last act's rank, leaderboard position, and headshot %, K/D and RR change from their last game. It detects parties on both teams and remembers people you've played with before.

## Run

```powershell
cargo run --release
```

Start it whenever you like. It waits for the Riot Client and VALORANT and updates by itself as you move between menus, agent select and the match.

- `--demo` opens with a made-up match, so you can try the UI without the game running.
- `--page encounters|settings` opens on that page.

Settings and encounter history are stored in `%APPDATA%\rank-yoinker-reloaded\config`.

## Layout

| Path | What it does |
|---|---|
| `src/riot.rs` | Reads the lockfile, gets tokens from the local client, sends requests to `pd`/`glz`/`shared` (with rate limiting, 429 back-off and token refresh), and decodes presences |
| `src/assets.rs` | Loads agents, maps, weapons/skins and rank icons from valorant-api.com, and act/episode labels from the content service |
| `src/stats.rs` | Rank, peak and win rate from MMR, plus last-match HS%, K/D and RR change |
| `src/game.rs` | Background worker: tracks the menus, pregame and in-game states, builds snapshots and loads players in stages |
| `src/view.rs` | Turns snapshots into Slint models and loads images lazily |
| `ui/*.slint` | UI: sidebar, match tables, encounters, settings. `theme.slint` holds the design tokens; `controls.slint` holds Button, Badge, Switch, Select and the other primitives |
| `ui/icons`, `ui/fonts` | Lucide SVGs (ISC) and Geist (OFL), compiled into the binary |

## Privacy

Players in streamer mode are shown by their agent name, and hidden account levels stay hidden (unless they're you or in your party), just like the original's defaults.

Not affiliated with or endorsed by Riot Games. Use at your own risk.
