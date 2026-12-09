# DOOM-RS

A playable, DOOM-inspired first-person shooter prototype written in Rust. It reads map, texture, palette, sprite, and sound data from a DOOM IWAD and renders the original E1M episode maps.

> This is an independent fan project and is not affiliated with or endorsed by id Software. DOOM is a trademark of its respective owner.

## Features

- Software-rendered, textured 2.5D levels with BSP traversal
- Enemy sprites with wall occlusion, hitscan pistol combat, pickups, health, and ammo
- Working doors, lifts, switches, teleports, walk-over triggers, and tagged sectors
- Keycards and skull keys that unlock matching locked doors and persist between maps
- Damaging floors, light flicker/strobe, secret sectors, and the E1M8 boss trigger
- Episode 1 map progression, including the E1M3 secret exit
- Automap, classic status bar, and sound effects
- Rust implementation with map and WAD parsing

## Requirements

- Rust toolchain (stable; install with [rustup](https://rustup.rs/))
- A legally obtained DOOM IWAD containing Episode 1 data, such as `DOOM1.WAD`

The IWAD is copyrighted game data and is not included in this repository. Place your own `DOOM1.WAD` in the project root beside `Cargo.toml`. The file is excluded from Git by `.gitignore`.

## Build and run

From the repository root:

```sh
cargo run --release
```

Or build a debug executable first:

```sh
cargo build
cargo run
```

On Windows, the executable is created at `target\\debug\\doom-rs.exe` (or `target\\release\\doom-rs.exe` for a release build).

## Controls

| Key | Action |
| --- | --- |
| W / S | Move forward / backward |
| A / D | Strafe left / right |
| Left / Right | Turn |
| Space | Fire |
| E | Use doors, switches, and lifts (needs the matching key for locked doors) |
| F | Advance when near an exit line |
| Enter | Skip the exit after clearing all enemies |
| Tab | Toggle the automap |
| R | Restart after death |
| Esc | Quit |

## GitHub repository details

Suggested repository name: `doom-rs`

Suggested description: **A playable DOOM-inspired FPS prototype and software renderer written in Rust.**

Suggested topics: `rust`, `doom`, `game`, `raycasting`, `software-renderer`, `fps`

## License and game data

The project source does not yet declare a license. Choose and add a license before accepting contributions or publishing it as reusable open-source software. The DOOM IWAD and other original game assets have separate rights and must not be uploaded with this project.
