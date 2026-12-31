# HowieBand

<p align="center">
  <img src="desktop/src-tauri/icons/icon.png" alt="HowieBand — Widemouth Howie Logo" width="144"/>
</p>

**HowieBand** is a native **macOS & Windows desktop port** of [LabBand](https://github.com/blueturboguy07/labband) — keeping the exact real Rust audio/DSP core (`native/core`) and LabBand studio engine intact, wrapped in **Tauri v2** with native CoreAudio/WASAPI audio I/O, hardware MIDI, offline launch (no mobile sign-in required), Widemouth Howie branding, and a desktop-optimized GUI.

## Desktop Ports

- **macOS Apple Silicon (`arm64`)** — `HowieBand-v0.1.31-macOS-AppleSilicon-arm64.zip` (strictly single-arch `arm64`, ad-hoc codesigned)
- **macOS Intel (`x86_64`)** — `HowieBand-v0.1.31-macOS-Intel-amd64.zip` (strictly single-arch `x86_64`, ad-hoc codesigned)
- **Windows (`x86_64`)** — `HowieBand-v0.1.31-Windows-amd64-Setup.exe` (installer) & `HowieBand-v0.1.31-Windows-amd64-Portable.zip` (portable `.exe`)

*(No universal macOS binaries — Apple Silicon and Intel are built and packaged completely separately.)*

---

## What's Inside (100% Real LabBand Engine + Desktop Polish)

### Full Audio & Studio Core (`native/core` — untouched DSP)
- Multi-track audio & MIDI recording with takes, count-in, metronome, and latency calibration
- Live and offline vocal pitch tuning (**AutoPitch** + **Retune**), Voice Cleaner, Voice Changer, Harmonizer
- Drum Machine, Drum Pads, Keys, Bass, Strings, Sampler with AutoSlice, Looper with live FX, and MIDI Roll
- Cut, copy, loop, time-stretch, transpose, fades, and per-parameter automation
- **Splitter** (vocals, drums, bass, more), **Audio-to-MIDI**, **AutoMix**, and Mastering presets
- Import songs/stems/ZIPs from **BandLab** and export as **WAV**, **MP3 (320 kbps)**, **FLAC**, **OGG**, **M4A** (macOS native / ffmpeg), **MIDI**, or `.labband` project archives

### Desktop-Optimized GUI & Native Backend (`desktop/`, `web/desktop.ts`, `web/desktop.css`)
- **Offline out of the box:** opens straight into HowieBand without mobile `publik` sign-in.
- **Native Desktop Audio & MIDI:** CoreAudio on macOS & WASAPI on Windows (`cpal` + lock-free `rtrb` mic ring + automatic sample-rate conversion for 44.1 / 48 / 96 kHz interfaces), plus automatic USB/virtual MIDI keyboard hot-plug via `midir`.
- **Pure-Rust Multi-Codec Audio Import:** built-in `symphonia` decoder for WAV, MP3, M4A/AAC, FLAC, OGG, AIFF, and ALAC, plus native Open/Save As dialogs (`rfd`) and **drag-and-drop** onto the window.
- **Desktop Ergonomics & Shortcuts:**
  - Centered widescreen Create/Settings cards, full-bleed widescreen Arrange/Mixer/Instruments, visible high-contrast thin scrollbars, mouse hover/press states, keyboard `:focus-visible` rings, and dark studio default with Widemouth Howie gold (`#f5c542`) accents.
  - **Transport & Editing:** `Space` (Play/Pause), `Enter`/`Home` (Rewind), `R` (Record), `M` (Metronome), `L`/`C` (Loop), `Cmd/Ctrl+Z` (Undo), `Cmd/Ctrl+Shift+Z` (Redo), `Cmd/Ctrl+S` (Save/Export), `Cmd/Ctrl+M` (Mixer), `Esc` (Back/Close).
  - **Mouse & Trackpad:** `Cmd/Ctrl + Scroll` or pinch to zoom timeline, `Shift + Scroll` or horizontal swipe to pan, right-click any track header for Track Options.
  - **Live QWERTY Keys:** `Z–M` and `Q–I` play live Instrument, Sampler, and Drum notes directly into the Rust core.

---

## System Requirements

| | Minimum | Recommended |
| :--- | :--- | :--- |
| **OS** | macOS 13.0 (Ventura)+, or Windows 10 (64-bit, WebView2) | macOS 14/15+, or Windows 11 (64-bit) |
| **CPU** | 64-bit dual-core (`x86_64` or Apple Silicon M1) | Quad-core+ (`x86_64` or Apple Silicon M1/M2/M3/M4) |
| **RAM** | 4 GB | 8 GB+ (16 GB for multi-stem & Splitter sessions) |
| **Storage** | 100 MB free (app) | 2 GB+ SSD free (recordings, stems, exports) |
| **Display** | 1280 × 720 | 1920 × 1080+ (HiDPI / Retina supported) |
| **Audio** | Built-in speakers / mic | Audio interface (CoreAudio / WASAPI) + USB MIDI controller |

### First-Time macOS Launch
Because releases are ad-hoc signed rather than Apple Developer notarized:
1. Download the zip matching your Mac (**AppleSilicon-arm64** or **Intel-amd64**) and drag **`HowieBand.app`** to **Applications**.
2. If macOS shows a web-download warning on first launch, click **Done** → open **System Settings → Privacy & Security → Open Anyway** (or run `xattr -cr "/Applications/HowieBand.app"` once in Terminal).

---

## Build Locally

You need **Node 22/24** and **Rust (stable)**.

```bash
npm ci
npm run build
npm test

# Run desktop Rust backend tests (core commands, resampler, WAV/MP3/M4A decoder)
cargo test --manifest-path desktop/src-tauri/Cargo.toml --lib

# Build desktop app for your current OS
npm run desktop:build
```

Pushing a `v*` tag triggers [`.github/workflows/desktop.yml`](.github/workflows/desktop.yml) to test and publish separate macOS Apple Silicon (`arm64`), macOS Intel (`x86_64`), and Windows (`x86_64`) builds.

## License & Attribution

Licensed under **AGPL-3.0-or-later** — see [`LICENSE`](LICENSE) and [`NOTICE.md`](NOTICE.md).
HowieBand is a desktop fork of [blueturboguy07/labband](https://github.com/blueturboguy07/labband), whose audio core uses the `dsp` and `math` crates of openDAW.
