<div align="center">

# DarkField

**Free, open-source astrophotography processing for everyone.**

From your first night under the stars to fine-tuned final images, DarkField guides you through each step of the process in the order astrophotographers use.

[![Release](https://img.shields.io/badge/release-0.2.0--beta.1-C8553D?style=for-the-badge)](https://github.com/nareindirentamizhmani/darkfield/releases)
[![Status](https://img.shields.io/badge/status-beta-E07A5F?style=for-the-badge)](#status)
[![License: GPL v3](https://img.shields.io/badge/license-GPL--3.0--only-blue?style=for-the-badge)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2024%20edition-000000?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Windows-lightgrey?style=for-the-badge)](#install)
[![Made with egui](https://img.shields.io/badge/GUI-egui-4F8BFF?style=for-the-badge)](https://github.com/emilk/egui)

<br>

<img src="assets/brand/splash-small.png" alt="DarkField splash screen" width="720">

</div>

---

## Why DarkField

Professional astrophotography software is powerful, but it can be overwhelming. DarkField is built around one promise:

> **Easy for beginners. Complete for experts.**

- **A guided workflow.** Six steps in processing order: **Stack → Prepare → Background → Colour → Stretch → Finish**. Beginners follow them top to bottom. Experts jump to any step.
- **Plain language first.** Each tool explains what it does in everyday words, with the one or two controls that matter up front and sensible defaults already set.
- **Every parameter, one click away.** Each tool has an **Advanced** section with the full set of controls, so nothing is hidden from people who need it.
- **Free and open source.** No subscriptions, no licence keys, no lock-in.

## Features

| Step | What it does |
|---|---|
| **1 · Stack** | Calibrate, align and combine raw light frames with darks, flats and bias. Frames are grouped by filter and exposure. |
| **2 · Prepare** | Fix hot pixels, debayer one-shot-colour data, remove the sky's gradient, crop and rotate. |
| **3 · Background** | Remove light pollution and Moon glow, and correct vignetting before colour work. |
| **4 · Colour** | Neutralise the sky and set colour balance on linear data. Includes narrowband palettes and LRGB combination. |
| **5 · Stretch** | Bring faint detail into view with histogram, curve and generalised hyperbolic stretches. |
| **6 · Finish** | Sharpen, denoise, protect areas with masks, combine images with formulas, and export a copy to share. |

Also included: a batch processing mode, a history panel so you can review every step, and undo and redo.

### Supported file formats

| Direction | Formats |
|---|---|
| **Input** | Camera RAW (CR2, DNG, NEF, ARW, RAF), FITS (`.fit`, `.fits`), XISF, SER video, TIFF, PNG, JPEG |
| **Output** | XISF, FITS, TIFF, PNG, JPEG |

## Install

Download the latest beta from the [Releases](https://github.com/nareindirentamizhmani/darkfield/releases) page. *No release is published yet; until the first one is, build from source below.*

**macOS** (11 Big Sur or later, Apple Silicon and Intel)
1. Open the `.dmg` and drag **DarkField** into **Applications**.
2. The beta is not notarised by Apple. On first launch, right-click **DarkField** and choose **Open**, or run:
   ```sh
   xattr -dr com.apple.quarantine /Applications/DarkField.app
   ```

**Windows** (10 or 11, 64-bit)
1. Unzip the folder somewhere you can write, for example `Documents\DarkField`.
2. Run `DarkField.exe`. SmartScreen may show "Windows protected your PC" because the beta is unsigned. Click **More info**, then **Run anyway**.

## Build from source

You need a recent stable [Rust](https://rustup.rs) toolchain.

```sh
git clone https://github.com/nareindirentamizhmani/darkfield.git
cd darkfield
cargo run --release
```

Packaged builds (macOS `.app`, `.dmg` and the Windows zip) are produced by the scripts in [`packaging/`](packaging/README.md). They use the `dist` profile in `Cargo.toml`.

### Running the tests

```sh
cargo test --release
```

The suite runs without any extra data. Tests that need real astrophotography frames skip themselves when the data is absent. To run them, point `DARKFIELD_DATA` at a folder containing your frames, or place them in the gitignored `testdata/` folder, then run:

```sh
cargo test --release -- --ignored
```

## Status

DarkField is **pre-release beta software**. Expect rough edges, and work on copies of your data. Output from beta builds may change between versions, so keep your original frames.

Known limits in this beta:
- Packages are unsigned: the macOS build is not notarised, and the Windows build is not code-signed.
- Some engine paths are slow in debug builds. Use `--release` for real processing and for timing-sensitive tests.

Planned work is tracked in [ROADMAP.md](ROADMAP.md).

## Contributing

Bug reports, feature ideas and pull requests are welcome.

- **Bugs:** open an issue with your DarkField version, OS, the steps you took, the expected and actual results, and the input file type (CR2, FITS, XISF, TIFF, camera and size). Share the file if you can.
- **Code:** run `cargo test --release` before opening a pull request, and keep changes focused.

## Licence

DarkField is free software, licensed under the **GNU General Public License v3.0 only**. See [LICENSE](LICENSE).

The project is an independent, clean-room implementation. It is not affiliated with, endorsed by, or derived from the source code of any other astrophotography product.

The splash photograph of the Rosette Nebula (NGC 2237) is © Narein, all rights reserved. It is **not** covered by the GPL. Forks should replace it with their own image.

---

<div align="center">

Made for the astrophotography community. Clear skies!

</div>
