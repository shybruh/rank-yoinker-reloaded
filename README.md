<p align="center">
  <img src="ui/icon.png" width="72" alt="">
</p>

<h1 align="center">Mabat</h1>

<p align="center">
  See who you're playing with in VALORANT: ranks, peaks, recent form and parties, for both teams.
</p>

<p align="center">
  <a href="../../releases/latest"><b>Download for Windows</b></a>
</p>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/match-light.png">
  <img src="docs/match-dark.png" alt="Mabat showing both teams of a match with ranks, peak ranks, win rates and recent results">
</picture>

## Features

- **Live match view.** Updates by itself as you move from the menus to agent select to the match. Just leave it open.
- **Per-player stats.** Shows each player's agent, rank and RR, peak rank with the act, win rate, account level and the skin on a weapon you pick.
- **Player cards.** Hover a player to see their rank in past acts, their last five matches with map and RR, any win or loss streak, their loadout, who they queued with and when you last met them. Click to pin the card, and copy their name#tag from it.
- **Recent form.** Shows each player's last five competitive games as `W L W W L`, newest first.
- **Smurf hint.** A "Smurf?" badge marks accounts with a very low level for their rank or an unusually high win rate, and the player card says why. It's a guess, not proof.
- **Parties.** A coloured bar marks players who queued together, on both teams.
- **Your stats.** The Stats tab sums up your last 20 matches in Competitive, Unrated or Swiftplay: win rate, K/D, combat score, headshot %, first kills, rounds won per side, a trend chart, and your top agents, weapons and maps.
- **Encounters.** A badge marks people you've played with before. The Encounters tab lists them by when you met, filtered to everyone, people you've met more than once, teammates or opponents. Encounters older than 90 days are forgotten.
- **Optional columns.** You can turn on last act's rank, leaderboard position, and HS%, K/D and RR change from each player's last game in Settings.
- **Streamer mode respected.** Hidden names show as their agent, and hidden levels stay hidden.
- **Updates itself.** When a new release is out, an Update button appears in the header. It downloads the release from GitHub, checks it against the release's SHA-256 and restarts. You can turn off the check in Settings.
- **Small and fast.** A single ~20 MB exe with no installer and no runtime to install. It has light and dark themes.

<img src="docs/settings.png" alt="Settings page with theme, weapon and column options">

## How it works

Mabat only talks to the same APIs the Riot Client itself uses:

- The **local Riot Client API** on your PC, via its lockfile, for your session token and who's in your party or match.
- Riot's **player and match services** (`pd`/`glz`), with your own token, for ranks, match history and loadouts.
- [valorant-api.com](https://valorant-api.com) for agent, map, rank and skin names and icons.

It never reads or writes game memory, injects into VALORANT, or touches game files. It doesn't draw over the game, and it sends nothing anywhere else.

## Usage

Download `mabat-windows-x64.zip` from the [latest release](../../releases/latest), unzip it, and run `mabat.exe`. You can start it before or after the game.

- `--demo` opens a made-up match, so you can look around without VALORANT running.
- `--page stats|encounters|settings` opens on that page.
- `--card ally:1` (or `enemy:0`) opens that player's card pinned, for screenshots.

Settings and encounter history live in `%APPDATA%\Mabat\config`. Use the **Open** button in Settings to get there.

## Building

Needs [Rust](https://rustup.rs) 1.85 or newer, on Windows.

```powershell
cargo run --release
```

Pushing a `v*` tag builds the exe on GitHub Actions and attaches it to a release.

| Path | What it does |
|---|---|
| `src/riot.rs` | Lockfile, tokens, requests to `pd`/`glz`/`shared` with rate limiting, back-off and token refresh, and presence decoding |
| `src/assets.rs` | Agents, maps, skins and rank icons from valorant-api.com; act labels from the content service |
| `src/stats.rs` | Rank, peak, win rate and recent form from MMR history; optional last-match HS%, K/D and RR change |
| `src/game.rs` | Background worker that follows menus, agent select and in-game, and loads players in stages |
| `src/view.rs` | Turns snapshots into Slint models and loads images lazily |
| `ui/*.slint` | The UI, built with [Slint](https://slint.dev). `theme.slint` holds the design tokens, `controls.slint` the components |
| `ui/icons`, `ui/fonts` | [Lucide](https://lucide.dev) icons (ISC) and [Geist](https://vercel.com/font) (OFL), built into the exe |

## License

[ISC](LICENSE). Mabat is a port of [VALORANT rank yoinker](https://github.com/mdevio/VALORANT-rank-yoinker) (ISC, © Zay Kenyon and contributors). Lucide icons are ISC and the Geist font is OFL; their licenses are in `ui/icons` and `ui/fonts`.

## Disclaimer

Mabat isn't endorsed by Riot Games and doesn't reflect the views or opinions of Riot Games or anyone officially involved in producing or managing Riot Games properties. Riot Games and all associated properties are trademarks or registered trademarks of Riot Games, Inc.

Riot's local and player APIs are not officially documented or supported for third-party apps. Use at your own risk.

### AI-assisted development

Parts of this project were written with the help of AI coding assistants (Claude Opus and Qwen 4). All code has been reviewed and tested by a human, but bugs are possible. Please report any problems you find in an issue.
