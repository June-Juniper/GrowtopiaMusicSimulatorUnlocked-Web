# Assets (Not Included in This Repository)

This repository intentionally ships **source code only** and does **not** distribute Growtopia / Ubisoft game assets (audio samples or images).

## Ownership & Disclaimer
Growtopia, its audio samples, instrument names, and related game assets are the sole intellectual property of **Ubisoft Entertainment / Growtopia**.
**GMSU Unlocked Studio Web** is an unofficial, free, non-commercial fan-made companion tool and is **not affiliated with, sponsored by, or endorsed by Ubisoft**. GMSU Unlocked Studio claims no ownership over any Ubisoft or Growtopia game assets, and does not sell or commercially monetize any Ubisoft or Growtopia assets.

## How to Run Locally with Sound Assets
Instrument audio playback runs entirely client-side in the browser via Web Audio:

1. **Local Default Pack (`assets/notes.zip`)**:
   - Place your locally permitted `notes.zip` archive (containing per-instrument `.wav` note samples such as `piano_*.wav`, `bass_*.wav`, `drum_*.wav`, `violin_*.wav`) in `assets/notes.zip` before running `trunk serve` or `trunk build --release`.
   - `assets/*.zip` is gitignored so game audio archives are not committed to the public repository.
2. **Custom Local Sound Packs (In-Browser)**:
   - You can also load a `notes.zip` directly in the browser via drag-and-drop, **File -> Load Sound Pack (notes.zip)...**, or **Preferences -> Audio & Samples -> Load Custom notes.zip...**.
   - Custom sound packs are decoded and cached strictly inside your browser's `IndexedDB` cache and are never uploaded to any server.

## User & Operator Responsibility
- You are solely responsible for ensuring you have the legal right to use any assets you place locally or serve from your own deployment.
- Any hosted deployment must remain compliant with applicable rights-holder policies and promptly honor removal requests.

## Removal / Takedown Contact
- **Rights-Holder Takedown / Removal Contact:** `legal@jun.lgbt`
- For Ubisoft policy references, see [`NOTICE.md`](NOTICE.md).
