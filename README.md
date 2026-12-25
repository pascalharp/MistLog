# MistLog

Check your Guild Wars 2 combat logs right inside the game without alt-tabbing to a browser after every pull.

MistLog is an addon for [Raidcore Nexus](https://raidcore.gg/Nexus). It reads your ArcDPS logs locally with Elite Insights, so the DPS, boon, mechanics, and death numbers match what you see on `dps.report` and GW2 Wingman.

> **Note:** MistLog is currently under active development toward v1.0.

## What it does

- **Ready when you are:** Reads your newest PvE ArcDPS log in the background as soon as a pull ends. Click the MistLog icon in the Nexus bar (or press your keybind) to open it. No popups, no focus stealing.
- **Squad summary:** Sortable table with elite spec icons, DPS bars, breakbar damage (CC), core boons (Quickness, Alacrity, Might, Fury, and more), downs, and deaths, filterable by boss phase.
- **Mechanics & death recap:** See who took boss mechanics and inspect the last hits that downed or killed a player.
- **Fight graph:** Squad DPS and boss HP% over time, with phase bands and death markers.
- **One-click sharing:** Upload a pull to `dps.report`, queue it on GW2 Wingman, or open the full Elite Insights HTML report in your browser whenever you want.

## Requirements

- [Raidcore Nexus](https://raidcore.gg/Nexus)
- [ArcDPS](https://www.deltaconnected.com/arcdps/) with combat logging enabled
- A [.NET Desktop / .NET runtime](https://dotnet.microsoft.com/) (MistLog downloads Elite Insights for you automatically and will tell you if .NET is missing, including setup hints for Steam / Linux Proton)

## Installation

Once v1.0 is released:

1. Install **MistLog** directly from the Raidcore Nexus Library, **or**
2. Download `mistlog.dll` from [Releases](https://github.com/pascalharp/MistLog/releases) and place it in `<Guild Wars 2>/addons/`.

---

## Building from Source

### Project layout

- `crates/mistlog-core`: Log discovery, Elite Insights runner, report parser, local cache, and uploaders (runs and tests natively on Linux and Windows).
- `crates/mistlog-addon`: The Nexus DLL (`mistlog.dll`, Windows `x86_64-pc-windows-msvc`) and ImGui UI.
- `crates/mistlog-cli`: Small dev-only command-line tool for testing logs locally without launching Guild Wars 2.

### Prerequisites

- Rust (`rustc`, `cargo`, `rustfmt`, `clippy`)
- [`just`](https://github.com/casey/just)
- [`uv`](https://docs.astral.sh/uv/) (for helper scripts in `scripts/`)
- To build the Windows DLL from Linux:
  ```bash
  rustup target add x86_64-pc-windows-msvc
  cargo install cargo-xwin
  ```

### Commands

```bash
just check      # Format check, clippy, and tests (Linux crates)
just check-win  # Windows MSVC clippy check for mistlog-addon
just build-win  # Build release mistlog_addon.dll from Linux
just deploy     # Build and copy mistlog.dll to GW2_ADDONS_DIR (see .env.example)
just deny       # Check dependency advisories and licenses
```

## License

Code is licensed under the [MIT License](LICENSE).

Guild Wars 2 icons and assets used by this addon are © ArenaNet LLC. All rights reserved. NCSOFT, ArenaNet, Guild Wars, Guild Wars 2, GW2, Guild Wars 2: Heart of Thorns, Guild Wars 2: Path of Fire, Guild Wars 2: End of Dragons, Guild Wars 2: Secrets of the Obscure, Guild Wars 2: Janthir Wilds, Guild Wars 2: Visions of Eternity, and all associated logos, designs, and composite marks are trademarks or registered trademarks of NCSOFT Corporation. MistLog is a non-commercial community addon and is not affiliated with or endorsed by ArenaNet or NCSOFT.
