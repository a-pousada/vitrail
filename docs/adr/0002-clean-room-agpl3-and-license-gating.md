# ADR-0002: Clean-Room Specifications, AGPL-3.0-or-later, and License Gating

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

Supporting Wallpaper Engine `.pkg`, `.tex`, `.mdl`, `scene.json`, and shader dialects requires reverse engineering binary formats and runtime semantics. Existing community projects in this space use `GPL-2.0-only` licensing, which is incompatible with `AGPL-3.0-or-later` and poses redistribution risks if code or proprietary shader includes are copied.

## Decision

Vitrail enforces a strict clean-room workflow and `AGPL-3.0-or-later` licensing:

- Reverse engineering findings are documented in `specs/` (`Observations`, `Inferences`, and `Unknowns`) without committing proprietary binaries, unpacked workshop assets, or third-party shader headers (`specs/README.md`).
- `crates/vitrail-format` and `crates/vitrail-shader` are implemented from scratch in Rust against `specs/`, tested with synthetic fixtures and local `vitrailctl compat-scan` scorecards.
- `deny.toml` enforces an explicit license allowlist (`cargo-deny`) that excludes `GPL-2.0-only`.

## Consequences

- **Legal clarity:** The repository remains self-contained and redistributable under `AGPL-3.0-or-later`.
- **Higher discipline on format PRs:** Contributors changing parsers or shader stdlib functions must update the corresponding `specs/*.md` document and keep proprietary test fixtures out of Git.
