# Changelog

All notable changes to SnapX are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-25

### Added
- Native zero-flicker X11 + XRender GPU-resident fullscreen screenshot overlay (~1.4 MB RSS, ~28 ms startup).
- Multi-monitor XRandR support (asymmetric monitors, positive/negative offsets, dead-zone-safe HUD clamping).
- Region selection with live 13×11 pixel zoom loupe (`Z`), Window snapping (`W`) with EWMH stacking order and GTK shadow trimming, Current Monitor (`F`), and All Monitors (`Shift+F`).
- Instant annotation toolkit with 1-key shortcuts: Arrow (`A`), Rectangle (`R`), Oval (`O`), Auto-numbered steps (`N`), Inline UTF-8 Text (`T`) with dead-key accents, Highlighter (`H`), Freehand Pen (`P`), Destructive Pixelate/Blur (`B`), Select/Move/Delete (`V`), 6-color palette (`1`–`6`), stroke width (`[` / `]` or scroll wheel), and Undo/Redo (`Ctrl+Z` / `Ctrl+Shift+Z`).
- Persistent X11 `CLIPBOARD` server (`image/png`, `TARGETS`, `TIMESTAMP`, `MULTIPLE`, ICCCM `INCR` for multi-MB PNGs) that survives app exit and terminates cleanly on `SelectionClear`.
- XDG-compliant runtime locking (`$XDG_RUNTIME_DIR/snapx`), screenshot saving (`$XDG_PICTURES_DIR/Screenshots`), and multi-distro font discovery (`SNAPX_FONT` + common Linux paths + `fc-match` fallback).
- Freedesktop `.desktop`, AppStream `.metainfo.xml`, `man` page, static `musl` release pipeline, CycloneDX SBOM, and SLSA build provenance attestations.
