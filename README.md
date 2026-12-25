# SnapX

[![CI](https://github.com/0xjesus/snapx/actions/workflows/ci.yml/badge.svg)](https://github.com/0xjesus/snapx/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/0xjesus/snapx)](https://github.com/0xjesus/snapx/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Ultra-lightweight (~1.4 MB RAM, 0 shared libraries, ~28 ms startup) native X11 screenshot & instant annotation tool for Linux**, built in pure Rust directly on X11 + XRender.

Designed for CleanShot X / Shottr speed and ergonomics without Qt, GTK, Electron, Flutter, or background daemons eating RAM.

---

## Why SnapX?

Most Linux screenshot tools either load 50–180 MB of GUI toolkits/daemons or lack fast built-in annotation. SnapX freezes the entire multi-monitor desktop **directly in X11 server VRAM (`Pixmap` + `XRender`)** without downloading the full desktop into process RAM, renders crisp anti-aliased annotations on tiny minimal tiles, and compiles to a **single statically-linked `musl` executable**.

### Measured Footprint (Dual Monitor `4480×1600`, Ubuntu X11)

| Metric | SnapX (`x86_64-unknown-linux-musl`) |
|---|---:|
| **Single binary size** | **`~1.2 MB`** (`statically linked`, 0 `.so` deps) |
| **RAM while capturing (`4480×1600`)** | **`~1.4 MB` RSS** (`~252 KB` heap + stack) |
| **RAM when idle (closed)** | **`0 MB`** (`0` processes, `0%` CPU) |
| **Cold startup (`Print` → frozen overlay)** | **`~28 ms`** |
| **CPU while overlay is open & idle** | **`0.0%`** |

---

## Features

- **Instant zero-flicker screen freeze** across asymmetric multi-monitor X11 layouts (handles positive/negative XRandR offsets and dead zones).
- **Capture modes:** Region (default, with live 13×11 pixel zoom loupe, HEX color & coordinates), Window (`W`, real EWMH z-order snapping trimming GTK shadow extents), Current Monitor (`F`), and All Monitors (`Shift+F`).
- **Resize & reposition** the selection box anytime via 8 handles or `Space` + drag.
- **Fast 1-key annotation tools** (floating contextual toolbar + CleanShot-style contrast halos readable on light & dark backgrounds):
  - **`A`** Arrow *(default immediately after selection; `Shift` snaps to 45°)*
  - **`R`** Rectangle *(`Shift` = square)* & **`O`** Oval/Circle *(`Shift` = circle)*
  - **`N`** Auto-numbered steps (`1`, `2`, `3`…; click = badge, drag = badge + callout arrow)
  - **`T`** Quick text with UTF-8 / dead-key accents (`Enter` commits, `Shift+Enter` newline, `Esc` cancels text only)
  - **`H`** Highlighter & **`P`** Freehand pen
  - **`B`** Destructive Pixelate / Blur redaction (for API keys, tokens, emails)
  - **`V`** Select, move, restyle, or delete (`Del`/`Backspace`) existing annotations
  - **`1`–`6`** 1-click palette (Signal Red default, Yellow, Green, Blue, White, Black)
  - **Mouse wheel** or **`[` / `]`** stroke width (`2–16px`)
  - **`Ctrl+Z` / `Ctrl+Shift+Z`** Undo / Redo
- **1-action output:**
  - **`Enter` / `Ctrl+C`**: exports cropped annotated PNG and hands off to a tiny detached X11 `CLIPBOARD` owner (full ICCCM `TARGETS` + `INCR` support for multi-MB images) so the clipboard **persists after SnapX closes** and auto-exits on `SelectionClear`.
  - **`Ctrl+S`**: saves timestamped PNG to `$XDG_PICTURES_DIR/Screenshots` (or `~/Pictures/Screenshots`).
  - **`Esc`**: cancels active text/stroke or exits cleanly with zero leftover processes.

---

## Installation

### Option 1: Prebuilt Static Binary (Recommended)

Download the latest `snapx-linux-x86_64-musl` binary from [GitHub Releases](https://github.com/0xjesus/snapx/releases) and verify its cryptographic SLSA build provenance before running:

```bash
# 1. Download binary + checksums
gh release download --repo 0xjesus/snapx --pattern 'snapx-linux-x86_64-musl' --pattern 'SHA256SUMS'

# 2. Verify SHA-256 checksum
sha256sum -c SHA256SUMS --ignore-missing

# 3. Verify cryptographic SLSA build provenance (GitHub Artifact Attestation)
gh attestation verify snapx-linux-x86_64-musl --repo 0xjesus/snapx

# 4. Install into ~/.local/bin
install -m 0755 snapx-linux-x86_64-musl ~/.local/bin/snapx
```

### Option 2: Build from Source

Requires Rust (`stable` toolchain) and optionally the `x86_64-unknown-linux-musl` target for a 100% static binary:

```bash
git clone https://github.com/0xjesus/snapx.git
cd snapx
rustup target add x86_64-unknown-linux-musl
./install.sh
```

> **Tip (local CPU tuning):** For maximum local SIMD speed on your own machine, build with:
> `RUSTFLAGS="-C target-cpu=native" cargo build --release --target x86_64-unknown-linux-musl --bin snapx`

---

## Usage & Shortcuts

```bash
snapx                        # Interactive capture (region default)
snapx --mode window          # Start directly in window-snapping mode
snapx --mode fullscreen      # Capture active monitor straight to annotation
snapx --copy-fullscreen      # Capture full virtual desktop straight to X11 clipboard
snapx --save-fullscreen      # Capture full virtual desktop straight to Screenshots dir
```

### Binding `Print` on Ubuntu / GNOME (X11)

Disable GNOME's built-in `Print` handler so `Print` triggers SnapX directly:

```bash
gsettings set org.gnome.shell.keybindings show-screenshot-ui "[]"
gsettings set org.gnome.shell.keybindings screenshot "[]"
gsettings set org.gnome.shell.keybindings screenshot-window "[]"
```

Then add a custom shortcut in **Settings → Keyboard → Custom Shortcuts** (or via `gsettings`):
- **`Print`** → `~/.local/bin/snapx`
- **`Alt + Print`** → `~/.local/bin/snapx --mode window`
- **`Shift + Print`** → `~/.local/bin/snapx --mode fullscreen`

On **i3 / bspwm / Sway-XWayland / XFCE**, bind `Print` directly to `snapx`.

---

## Environment Variables

- `SNAPX_FONT`: Optional path to a `.ttf` font file (otherwise SnapX automatically discovers system TrueType fonts across Ubuntu, Debian, Arch, Fedora, openSUSE, or via `fc-match`).
- `XDG_PICTURES_DIR`: Overrides the base folder where `Screenshots/` is created for `Ctrl+S`.
- `XDG_RUNTIME_DIR`: Used for private `0700`/`0600` single-instance lock & transient clipboard handoff files.

---

## Requirements & Scope

- **Linux X11** with standard `XRender` and `XRandR` extensions (present on virtually all Xorg setups).
- **TrueType font** installed on the system (DejaVu, Ubuntu, Liberation, or Noto Sans).
- Native Wayland compositors without X11 root capture are currently out of scope.

---

## Security

See [SECURITY.md](SECURITY.md) for our threat model, build provenance verification, and private vulnerability reporting policy.

## License

Licensed under the [MIT License](LICENSE).
