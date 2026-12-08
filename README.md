# GMSU Unlocked Studio — Web Client (Open-Source)

A browser-based **Growtopia music sheet studio** written in Rust and compiled to WebAssembly (`eframe`/`egui` + `egui-wgpu` + Web Audio API), featuring dual-projection editing between unquantized **`.GMSU` Piano Roll** and quantized **14xW `.GMSF` Sheet** views.

This repository contains all **non-server client-side source code** (web UI, GPU sequencer renderer, client-side audio engine, and `.GMSU`/`.GMSF`/MIDI codecs) under **GNU GPL v3.0 or later (`GPL-3.0-or-later`)**, and intentionally does **not** ship Growtopia/Ubisoft game assets (see [`ASSETS.md`](ASSETS.md)).

## Key Features
- **Dual-Projection Editor**: Seamless switching between unquantized `.GMSU` Piano Roll and quantized 14-row `.GMSF` Growtopia sheet views.
- **Hardware-Accelerated Canvas**: `wgpu` (WebGPU / WebGL2) sequencer grid renderer with Retro Dark CRT and Classic Light Win98 themes.
- **Client-Side Web Audio & Export**: Inline `AudioWorklet` mixer with browser `IndexedDB` sample caching and local `.wav`/`.flac`/`.mid`/`.gmsf`/`.gmsu` export.
- **Desktop & Mobile Friendly**: Touch-friendly Draw / Erase / Pan controls, two-finger pan & pinch-zoom, and responsive viewport-clamped dialogs.
- **Optional Remote Backend**: Can optionally connect to a separate remote HTTP server for advanced MIDI import routing and Compact 5.1 optimization (operated separately; not part of this repository).

## Getting Started (Local)
### Prerequisites
- Rust toolchain + `wasm32-unknown-unknown` target
- `trunk` (`cargo install --locked trunk`)

### Run Locally
1. Place your locally permitted sound pack at `assets/notes.zip` (see [`ASSETS.md`](ASSETS.md)), or load one in-browser via **File → Load Sound Pack (notes.zip)...**.
2. Start the local dev server:
   ```bash
   rustup target add wasm32-unknown-unknown
   trunk serve
   ```
3. Or build a production static bundle into `dist/`:
   ```bash
   trunk build --release
   ```

## License (Client Source Code)
All source code in this repository is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.
See [`LICENSE`](LICENSE).

## Credits & Attribution
Includes files and format conventions adapted/transformed from [`Kixdev/GrowtopiaMusicSimulatorFinal-Web`](https://github.com/Kixdev/GrowtopiaMusicSimulatorFinal-Web) (`https://kixnoway.com`, `GPL-3.0-or-later`), building on foundational Growtopia music simulator community work (MyLegGuy, Bonk). UI, theming, Rust/WebAssembly studio engine, and `.GMSU` workflows are original to GMSU Unlocked Studio.
See [`CREDITS.md`](CREDITS.md).

## Notice & Assets
Growtopia and Ubisoft are trademarks and properties of their respective owners. This project is an unofficial, non-commercial **fan-made companion tool** and is **not affiliated with, sponsored by, or endorsed by Ubisoft**.
- Trademark, non-affiliation, takedown contact & Ubisoft policy links: [`NOTICE.md`](NOTICE.md)
- Sound pack (`assets/notes.zip`) & asset ownership policy: [`ASSETS.md`](ASSETS.md)
