# MistLog

Check your Guild Wars 2 combat logs right inside the game without alt-tabbing to a browser after every pull.

MistLog is an addon for [Raidcore Nexus](https://raidcore.gg/Nexus). It reads your ArcDPS logs locally with Elite Insights, so the DPS, boon, mechanics, and death numbers match what you see on `dps.report` and GW2 Wingman.

> **Note:** `v0.1.0` is the initial public release. Active development continues toward `v1.0` (including expanded search and filter options in `v0.2.0`).

## What it does

- **Ready when you are:** Reads your newest PvE ArcDPS log in the background as soon as a pull ends. Click the MistLog icon in the Nexus bar (or press your keybind) to open it. No popups, no focus stealing.
- **Squad summary:** Sortable table with elite spec icons, DPS bars, breakbar damage (CC), core boons (Quickness, Alacrity, Might, Fury, and more), downs, and deaths, filterable by boss phase.
- **Mechanics & death recap:** See who took boss mechanics and inspect the last hits that downed or killed a player.
- **One-click sharing:** Upload a pull to `dps.report` or GW2 Wingman, or open the full Elite Insights HTML report in your browser whenever you want.

## Requirements

- [Raidcore Nexus](https://raidcore.gg/Nexus)
- [ArcDPS](https://www.deltaconnected.com/arcdps/) with combat logging enabled
- [.NET 10 runtime](https://dotnet.microsoft.com/en-us/download/dotnet/10.0) (optional: MistLog offers one-click addon-scoped installs for both .NET 10 and Elite Insights, or you can use your own system/custom installs)

## Installation

1. Download `mistlog.dll` from [Releases](https://github.com/pascalharp/MistLog/releases) and place it in `<Guild Wars 2>/addons/`.
2. Launch Guild Wars 2 (or reload via Raidcore Nexus). Future updates are checked automatically from GitHub Releases by Nexus.
3. *(Optional)* Verify the download against `mistlog.dll.sha256` from the same release (`Get-FileHash mistlog.dll -Algorithm SHA256` on Windows, or `sha256sum -c mistlog.dll.sha256` on Linux).

## Quick Start & Troubleshooting

- **Opening MistLog:** Click the MistLog icon in the Nexus bar or press `ALT+SHIFT+L` (rebindable under Nexus Keybinds as `Toggle MistLog`). Press `Esc` to close open windows. Open Settings from the gear icon inside MistLog or from the Nexus Options panel.
- **First-run setup:** On first launch, MistLog guides you through optional one-click addon-scoped installs for `.NET 10` (~28 MB) and Elite Insights (`GW2EICLI`). You can switch either component between **Managed by MistLog** and **Manual** (system or custom folder/executable) anytime in Settings. `dps.report` uploads work even without local Elite Insights.
- **ArcDPS log detection:** MistLog checks `arcdps.ini` first, then falls back to `Documents/Guild Wars 2/addons/arcdps/arcdps.cbtlogs`. You can override the folder under **Settings -> Advanced (Log Folder, Memory & Cache Limits)**.
- **Local data & clean reset:** MistLog stores its config, SQLite database, HTML cache, and optional managed runtimes inside `<Guild Wars 2>/addons/mistlog/`. Deleting that folder resets MistLog to a clean first-run state without touching your combat logs.

---

## Building from Source

### Project layout

- `crates/mistlog-core`: Log discovery, Elite Insights runner, report parser, local SQLite cache, and uploaders (targets `x86_64-pc-windows-msvc`; runs natively on Windows and under Wine on Linux).
- `crates/mistlog-addon`: The Nexus DLL (`mistlog.dll`, Windows `x86_64-pc-windows-msvc`) and ImGui UI.
- `crates/mistlog-cli`: Small dev-only command-line tool for testing logs locally without launching Guild Wars 2.

### Prerequisites

- Rust (`rustc`, `cargo`, `rustfmt`, `clippy`)
- [`just`](https://github.com/casey/just)
- **Native Windows:** `cargo` and `just` work directly with no extra setup.
- **Linux cross-development:** Install `wine` and add the Windows MSVC target + `cargo-xwin`:
  ```bash
  rustup target add x86_64-pc-windows-msvc
  cargo install cargo-xwin
  ```
  In editors using `rust-analyzer` on Linux, configure:
  ```json
  "rust-analyzer.check.overrideCommand": [
    "cargo", "xwin", "clippy", "--workspace", "--all-targets", "--message-format=json"
  ]
  ```

### Commands

```bash
just check          # Format check, clippy, and tests (native on Windows, Wine on Linux)
just build          # Build release mistlog.dll
just deploy          # Build and copy mistlog.dll to GW2_ADDONS_DIR (see .env.example)
just reload          # Build and hot-reload mistlog.dll in a running GW2 client via mistlog.dll.update
just cli            # Run mistlog-cli (native on Windows, Wine on Linux)
just dist           # Stage dist/mistlog.dll and dist/mistlog.dll.sha256
just ci             # Full CI gate: fmt-check, lint, test, deny, build
just deny           # Check dependency advisories and licenses
```

## License

Code is licensed under the [MIT License](LICENSE).

Guild Wars 2 icons and assets used by this addon are © ArenaNet LLC. All rights reserved. NCSOFT, ArenaNet, Guild Wars, Guild Wars 2, GW2, Guild Wars 2: Heart of Thorns, Guild Wars 2: Path of Fire, Guild Wars 2: End of Dragons, Guild Wars 2: Secrets of the Obscure, Guild Wars 2: Janthir Wilds, Guild Wars 2: Visions of Eternity, and all associated logos, designs, and composite marks are trademarks or registered trademarks of NCSOFT Corporation. MistLog is a non-commercial community addon and is not affiliated with or endorsed by ArenaNet or NCSOFT.
