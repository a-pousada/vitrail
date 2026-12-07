# Architecture Decision Records (ADRs)

This directory records significant architectural decisions in Vitrail using a concise MADR-style format. ADRs preserve the reasoning behind crate boundaries, rendering trade-offs, and licensing constraints so future contributors do not accidentally re-litigate or undo deliberate design choices.

## Index

| ID | Title | Status |
| :--- | :--- | :--- |
| [ADR-0001](0001-stateless-daemon-and-ipc-separation.md) | Stateless Daemon and IPC Separation | Accepted |
| [ADR-0002](0002-clean-room-agpl3-and-license-gating.md) | Clean-Room Specifications, AGPL-3.0-or-later, and License Gating | Accepted |
| [ADR-0003](0003-pure-rust-naga-shader-pipeline-and-cache.md) | Pure-Rust Naga Shader Pipeline and BLAKE3 Disk Cache | Accepted |
| [ADR-0004](0004-native-gpui-interface-and-vram-budget.md) | Native GPUI Desktop Interface and Strict VRAM Budget | Accepted |
| [ADR-0005](0005-isolated-on-demand-web-helper.md) | Isolated On-Demand Web Helper Process | Accepted |
| [ADR-0006](0006-scene-render-quality-hdr-and-vram-guards.md) | Scene Render Quality, Optional HDR/Bloom, and VRAM OOM Guards | Accepted |
| [ADR-0007](0007-sandboxed-scenescript-and-render-isolation.md) | Sandboxed SceneScript Runtime and D-Bus-Free Render Crate | Accepted |

---

## Template for New ADRs

Create `docs/adr/NNNN-short-kebab-title.md` with the following sections:

```markdown
# ADR-NNNN: Short Title

- **Status:** Proposed | Accepted | Superseded by ADR-XXXX
- **Date:** YYYY-MM-DD

## Context
What technical problem, constraint, or trade-off motivated this decision?

## Decision
What was decided, and which crates/files implement it?

## Consequences
- Positive outcomes
- Trade-offs, constraints, or follow-up invariants
```
