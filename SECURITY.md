# Security Policy

## Supported Versions

Security fixes are applied to the `main` branch and included in subsequent releases.

| Version | Supported |
| :--- | :--- |
| `main` (unreleased / latest) | Yes |

---

## Reporting a Vulnerability

**Do not open a public GitHub issue for exploitable vulnerabilities.**

Please report security issues privately using GitHub Security Advisories:

- `https://github.com/a-pousada/vitrail/security/advisories/new`

Include:
1. Affected crate(s) and commit hash (`git rev-parse HEAD`).
2. Reproduction steps or a minimal synthetic proof-of-concept (do not attach copyrighted Workshop assets).
3. Impact assessment (crash/OOM, sandbox escape, privilege escalation, credential exposure).

We aim to acknowledge reports within 72 hours and coordinate a fix before public disclosure.

---

## Threat Model and Trust Boundaries

Vitrail processes untrusted local and Workshop wallpaper packages while interacting with GPU drivers, Wayland/X11, PipeWire, and user credentials.

### 1. Untrusted Wallpaper Assets (`vitrail-format`, `vitrail-shader`, `vitrail-render`)

- **Risk:** Malformed `.pkg`, `.tex`, `.mdl`, `scene.json`, or shader files causing unbounded allocations, integer overflows, or GPU VRAM exhaustion.
- **Controls:**
  - `MdlMesh` validates section counts against remaining buffer bytes before allocation.
  - `vitrail-shader` translates GLSL through `naga 30` validation before `wgpu` pipeline creation; invalid passes are skipped cleanly without crashing `vitraild`.
  - `SceneWallpaper` clamps RGBA8 uploads (`MAX_UPLOAD_RGBA8_DIM = 4096`), caps effect FBOs (`MAX_EFFECT_FBO_DIM = 3840`), flushes staged uploads every `64 MiB`, and wraps allocations in `wgpu` `OutOfMemory` error scopes.
- **Planned Hardening:** Extend strict remaining-byte allocation bounds and fuzz tests across `pkg.rs`, `tex.rs`, `particle.rs`, and `scene.rs` (`SceneValue` depth/size limits).

### 2. Sandboxed `SceneScript` (`vitrail-render/src/scenescript.rs`)

- **Risk:** Malicious JavaScript in a Workshop scene attempting infinite loops, memory exhaustion, or host access.
- **Controls:**
  - `rquickjs` runtime enforces `MAX_MEMORY_BYTES = 32 MiB`, `MAX_STACK_BYTES = 512 KiB`, and `CALL_TIMEOUT_NANOS = 15 ms` per untrusted script call.
  - Timers are frame-ticked and capped (32 active timers max, 16 fires per frame).
  - `localStorage` is an in-memory per-wallpaper store capped at 64 KiB.
  - No filesystem, network, or process environment APIs are exposed to `SceneScript`.

### 3. Local Unix Socket IPC (`vitrail-proto`, `vitrail-daemon`)

- **Risk:** Local unprivileged processes sending oversized frames or unauthorized control commands to `vitraild`.
- **Controls:**
  - Socket path is scoped per user under `$XDG_RUNTIME_DIR/vitrail/daemon.sock`.
  - IPC framing enforces `MAX_FRAME_BYTES = 4 MiB` (`crates/vitrail-proto/src/ipc.rs`).
- **Planned Hardening:** Explicit `0o600` socket permissions, `SO_PEERCRED` peer-UID verification, and concurrent connection limits.

### 4. Steam Workshop & Credentials (`vitrail-steam`)

- **Risk:** Credential leakage in logs or path traversal during Workshop archive extraction.
- **Controls:**
  - Steam refresh tokens are stored in the desktop Secret Service keyring via `oo7` (`keyring_store.rs`), never in plaintext config or `tracing` logs.
  - Workshop downloads run over TLS (`reqwest`) or Steam CM/CDN (`steamroom`).

### 5. Isolated Web Wallpapers (`vitrail-web-helper`)

- **Risk:** Arbitrary HTML/JS execution in web wallpapers.
- **Controls:**
  - Executed out-of-process in `vitrail-web-helper` (WebKitGTK 6.0) only when a web wallpaper is active, serving local files via an ephemeral `127.0.0.1` HTTP Range server.

---

## Supply-Chain & Dependency Hygiene

- License compliance is enforced via [`deny.toml`](deny.toml) (`cargo deny check`).
- Dependencies are pinned in `Cargo.lock` and `flake.lock`.
- Contributors are encouraged to run `cargo audit` alongside `cargo deny check`.
