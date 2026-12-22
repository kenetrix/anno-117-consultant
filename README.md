<img src="ui/icon.png" alt="" width="72" align="right">

# Anno 117 - Consultant

A Windows companion app for **Anno 117: Pax Romana**. It reads your running game and tells you what is missing, what to build next and where you have goods to spare.

The user interface is in German.

![Overview with next steps and trade routes](docs/screenshot.png)

## Features

- **Overview:** the most urgent problems and the most useful next steps, with their estimated effect on your balance
- **Goods and population:** production, demand and unmet needs per island
- **Calculator:** buildings needed for a given number of houses or goods
- **Trade routes:** checks existing routes and suggests new ones
- **Specialists, fertilities and patron gods:** what you have, what would help and where to get it
- **Temporary effects:** Nile flood, volcano, festivals and incidents, including the time left

The app is read-only. It does not change your game or savegames, opens no port and sends nothing to the internet.

## Getting started

You need Windows 10 or 11 with [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) (included in Windows 11) and an installed copy of the game.

1. Download the [latest release](../../releases/latest), unzip it and start `Anno 117 - Consultant.exe`. It finds the game and your savegames on its own.
2. For live data, open Ubisoft Connect → Anno 117 → Properties, add the launch argument `/pipe` and restart the game.

Without `/pipe`, the app uses your latest savegame.

## Where the data comes from

| Data | Source | Updated |
| --- | --- | --- |
| Production, consumption, trade routes | The game's statistics pipe (`/pipe`) | About every 2 minutes |
| Storage, residents, workforce, money | Latest savegame | On every save |
| Recipes, names, icons | Installed game files | After game updates |

## Good to know

- The pipe is an experimental feature of the game, so an update may break it.
- Effects on residents and money are estimates.
- Ship travel time and cargo space are unknown to the app, so it cannot tell how many ships a route needs.

## Building

Requires [Rust](https://rustup.rs/) with the MSVC toolchain.

```powershell
cargo build --release
```

This creates `target\release\anno-consultant.exe`. The file is self-contained and can be renamed or moved anywhere.

## Development

The calculations are in `src/`, the user interface is in `ui/index.html`.

```powershell
cargo test --lib
```

`src/helpers/` contains tools for testing without the game, started with `cargo run --example <name>`: `fake_game` simulates its live data and `request` prints the app's responses in the terminal. Add `--features mock` to replace island and player names from the savegame with invented ones. Usage is described at the top of each file.

Settings, cache and log are stored in `%LOCALAPPDATA%\Anno-117-Consultant`.

## Releases

Versions follow [Semantic Versioning](https://semver.org/). To publish one:

1. Set the new `version` in `Cargo.toml` and run `cargo build --release`, which also updates `Cargo.lock`.
2. Add an entry for it to [CHANGELOG.md](CHANGELOG.md) and commit.
3. Push a matching tag:

```powershell
git tag v0.1.0
git push origin v0.1.0
```

GitHub Actions then builds the app and publishes the release with the changelog entry.

## Credits

- Pipe protocol: [anno117_pipe_example](https://github.com/UbisoftMainzAnno/anno117_pipe_example) by Ubisoft Mainz
- Savegame format: [anno-117-savegame-exchange-format](https://github.com/anno-mods/anno-117-savegame-exchange-format) and [FileDBReader](https://github.com/anno-mods/FileDBReader) by anno-mods
- Unlock and building site data: [annoinfo.de](https://www.annoinfo.de/Anno_117/produktionsketten.html)
- Fonts: Cinzel and Alegreya Sans, [SIL Open Font License](ui/fonts/)

## License

[MIT](LICENSE). The fonts have their own license, see above.

This is an unofficial fan project, not affiliated with or endorsed by Ubisoft. Anno 117, its game data and icons belong to Ubisoft.
