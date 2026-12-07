# Contributing to Vitrail

Thank you for contributing to Vitrail. Please read this guide along with [`AGENTS.md`](AGENTS.md) and [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) before opening a pull request.

---

## 1. Development Environment

### Nix Flake (Recommended)

The Nix development shell provides the exact pinned Rust toolchain, `mold`, Vulkan/Wayland/FFmpeg/PipeWire libraries, `webkitgtk-6.0`, and `gtk4-layer-shell-0`:

```bash
git clone https://github.com/a-pousada/vitrail.git
cd vitrail
nix develop

cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Native Linux (Arch / CachyOS, Fedora, Debian / Ubuntu)

If you develop outside Nix, install the Rust toolchain plus system headers for `wayland`, `vulkan-loader`, `ffmpeg`, `pipewire`/`libpulse`, `sqlite`, and `dbus`.

On distributions where `gtk4-layer-shell-0` or `webkitgtk-6.0` development packages are not installed, `vitrail-web-helper/build.rs` will fail `pkg-config` lookup. Run workspace verification excluding `vitrail-web-helper` and explicitly note that scope in your PR:

```bash
cargo fmt --check
cargo clippy --workspace --exclude vitrail-web-helper --all-targets -- -D warnings
cargo test --workspace --exclude vitrail-web-helper
```

---

## 2. Clean-Room & Licensing Policy

Vitrail is licensed under **`AGPL-3.0-or-later`** ([`LICENSE`](LICENSE)).

1. **No proprietary assets or code:** Never commit Wallpaper Engine binaries, unpacked `.pkg`/`.tex` assets, Workshop content, or original proprietary shader includes (`common.h`, `common_blending.h`, etc.).
2. **No `GPL-2.0-only` code copying:** Never copy code from `GPL-2.0-only` projects. All parsers (`vitrail-format`) and shader compilers (`vitrail-shader`) must be original clean-room Rust implementations.
3. **Update `specs/` for format/shader changes:** Document binary offsets, schemas, and shader semantics in [`specs/`](specs/README.md) separating **Observations**, **Inferences**, and **Unknowns**.
4. **Verify dependencies:** Run `cargo deny check` (configured in [`deny.toml`](deny.toml)) whenever adding or updating crates.

---

## 3. Architecture & Design System Rules

- **Crate boundaries:** Follow [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) and [`docs/adr/`](docs/adr/README.md). In particular:
  - Keep `vitrail-ui` decoupled from `wgpu`, FFmpeg, and Wayland protocols (IPC via `vitrail-proto` only).
  - Keep `vitrail-render` free of D-Bus (`zbus`).
  - Bump `COMPILER_CACHE_VERSION` in [`crates/vitrail-shader/src/cache.rs`](crates/vitrail-shader/src/cache.rs) whenever shader preprocessing, stdlib, rewriting, or Naga fixups change emitted WGSL.
- **UI & Design System (`vitrail-ui`):** Follow [`docs/DESIGN_SYSTEM.md`](docs/DESIGN_SYSTEM.md) and [`docs/BRAND.md`](docs/BRAND.md). Use `theme.rs` tokens and `components/primitives/` widgets — never hardcode `rgb`/`rgba`/`hsla` literals outside `theme.rs`.
- **Zero-Emoji Rule:** Unicode emojis are forbidden across code, comments, UI strings, commit messages, and documentation. Verify before committing:

```bash
grep -rnP '[\x{1F300}-\x{1FAFF}\x{2600}-\x{27BF}\x{2B00}-\x{2BFF}\x{1F000}-\x{1F2FF}]' \
  README.md AGENTS.md CONTRIBUTING.md SECURITY.md docs/ specs/ crates/
```

---

## 4. Compatibility Regression Workflow (`compat-scan`)

For changes touching `vitrail-format`, `vitrail-shader`, or scene loading, run `compat-scan` against your local Workshop library before and after your change and include the delta in your PR description:

```bash
cargo run -p vitrail-cli -- compat-scan --dir /path/to/workshop/content/431960 --json > before.json
# apply your changes
cargo run -p vitrail-cli -- compat-scan --dir /path/to/workshop/content/431960 --json > after.json
```

Report the pass-rate delta (e.g., `Shader passes: X -> Y`, `MDL puppets: X -> Y`) without committing local Workshop paths or proprietary sample names.

---

## 5. Commits & Pull Requests

- Use **Conventional Commits**: `feat(render): ...`, `fix(shader): ...`, `docs(adr): ...`, `refactor(ui): ...`.
- Keep PRs focused on a single concern and link the tracking issue (`Closes #N`).
- Add unit tests with synthetic fixtures for every parser, shader rewrite, or runtime fix.
- Complete the checklist in [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md).
