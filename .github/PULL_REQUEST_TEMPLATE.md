## Summary

<!-- Describe what this PR changes and why. -->

Closes #

## Verification

Commands executed:

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` (or `--exclude vitrail-web-helper` on non-Nix hosts — note below if excluded)
- [ ] `cargo test --workspace` (or `--exclude vitrail-web-helper`)
- [ ] Zero-Emoji check (`grep -rnP` in `AGENTS.md`)

<!-- If excluding vitrail-web-helper or running compat-scan, paste exact scope and results here. -->

## Checklist

- [ ] Follows crate boundaries in `docs/ARCHITECTURE.md` and `AGENTS.md`
- [ ] Clean-room compliant (no proprietary assets/code, no `GPL-2.0-only` code, `specs/` updated if format/shader behavior changed)
- [ ] If shader preprocessing/stdlib/rewrite/Naga fixup changed, `COMPILER_CACHE_VERSION` was bumped
- [ ] If `vitrail-ui` changed, follows `docs/DESIGN_SYSTEM.md` (no hardcoded colors, reuses `primitives/`)
