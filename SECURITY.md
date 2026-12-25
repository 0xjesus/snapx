# Security Policy

## Supported Versions

| Version | Supported |
|---|---|
| `0.1.x` (latest) | Yes |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues.**

Instead, please use **GitHub Private Vulnerability Reporting** directly on this repository:
- Go to **Security → Advisories → Report a vulnerability** on `https://github.com/0xjesus/snapx/security/advisories/new`.

We aim to acknowledge reports within **72 hours** and provide a fix or mitigation plan as quickly as possible.

## Security Design & Threat Model

Because screenshot tools handle potentially sensitive visual data (tokens, passwords, private messages), SnapX follows strict local security practices:

1. **No network activity:** SnapX makes zero outbound network requests, has no telemetry, and loads zero remote resources.
2. **Private runtime storage:** Single-instance lock files and transient clipboard handoff payloads are stored inside `$XDG_RUNTIME_DIR/snapx` (`0700` directory, `0600` files) and unlinked immediately once read into memory.
3. **Destructive redaction:** The pixelate/blur tool (`B`) replaces pixels in the exported PNG with block-averaged values rather than storing reversible metadata layers.
4. **Minimal attack surface:** Release binaries are statically linked against `musl` with zero GUI toolkit dependencies, audited via `cargo-deny` (RustSec advisories), embedded dependency metadata (`cargo-auditable`), CycloneDX SBOMs, and signed with keyless SLSA provenance (`actions/attest-build-provenance`).
