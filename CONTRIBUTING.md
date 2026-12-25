# Contributing to SnapX

Thank you for your interest in contributing to SnapX!

## Development Setup

1. Install the stable Rust toolchain via [rustup](https://rustup.rs/).
2. Clone the repository and run the checks:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Guidelines

- Keep SnapX **fast, lightweight, and dependency-minimal** — avoid introducing heavy GUI toolkits or background daemons.
- Every `unsafe` block must be strictly necessary and documented with a `// SAFETY:` comment.
- Add unit tests for new geometry, annotation, export, or edge-case behavior.
- Ensure all CI checks (`fmt`, `clippy`, `test`, `cargo-deny`) pass before opening a Pull Request.
- Include `// SPDX-License-Identifier: MIT` at the top of new source files.
