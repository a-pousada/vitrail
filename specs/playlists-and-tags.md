# Clean-Room Specification: Tags, Orientation Inference & Synchronized Playlists

This document specifies Vitrail's clean-room design for:
1. Local catalog dimension/orientation inference and multi-facet tag filtering (`any_tags` OR, `required_tags` AND, `excluded_tags` NOT, `orientations`).
2. Per-monitor smart playlists with synchronized switching across outputs (`vitrail-proto`, `vitrail-daemon`, `vitrail-cli`, `vitrail-ui`).

---

## 1. Orientation & Resolution Inference (`vitrail-catalog`)

### Observations
- Steam Workshop `project.json` tags encode resolution and layout hints as strings such as `"1920 x 1080"`, `"2560 x 1440"`, `"3440 x 1440"`, `"3840 x 2160"`, `"Ultrawide"`, `"Dual Monitor"`, `"Triple Monitor"`, `"Portrait"`, `"Mobile"`, `"1080 x 1920"`, or `"1440 x 2560"`.
- Loose `scene.json` files (unpacked or downloaded) often declare `general.orthogonalprojection.width` and `general.orthogonalprojection.height`.
- Preview thumbnails (`preview.jpg`, `preview.png`, `preview.gif`) frequently carry the source aspect ratio, though some Workshop authors crop previews to a `1:1` square.

### Design
1. **Dimensions (`width`, `height`):**
   - First extract explicit `W x H` / `WxH` dimensions from `tags`.
   - If absent, check `root_dir/scene.json` (capped at 2 MiB) for `general.orthogonalprojection.{width, height}`.
   - If still absent, inspect `preview_path` via `image::image_dimensions`, ignoring near-square (`|w/h - 1.0| <= 0.15`) previews so cropped square thumbnails do not misclassify widescreen/portrait wallpapers as square.
2. **Orientation (`WallpaperOrientation`):**
   - `Portrait`: explicit portrait/mobile/vertical/phone tag or `height > width`.
   - `Ultrawide`: explicit ultrawide/dual/triple/`3440` tag or `width / height >= 2.0`.
   - `Landscape`: `width > height` (and aspect `< 2.0`).
   - `Square`: `width == height && width > 0`.
   - `Unknown`: otherwise.
3. **Filter Semantics (`CatalogFilter`):**
   - `any_tags` (OR): used for resolution/layout facets (e.g., matching `3440x1440` OR `4K` OR `1440p`).
   - `required_tags` (AND): used for genre/feature facets.
   - `excluded_tags` (NOT): excludes any matching tag (e.g., excluding `Portrait`/`Mobile` from ultrawide playlists).
   - `orientations` (OR): matches any listed `WallpaperOrientation`.

---

## 2. Stateless Daemon Playlists (ADR-0001)

### Architectural Boundary
- `vitrail-daemon` remains decoupled from SQLite (`vitrail-catalog`) and Steam (`vitrail-steam`).
- `vitrailctl` and `vitrail` (UI) resolve `PlaylistFilterRule`s against `Catalog` into concrete `Vec<PlaylistItem>` (each carrying `id`, `title`, and `OutputAssignment`) and push `PlaylistConfig` to `vitraild` over IPC (`Request::SetPlaylists`), which persists them atomically in `active.toml`.

### Scheduling & Synchronization
- **Order:** `Sequential` (wraps modulo item count) or `Shuffle` (Fisher-Yates permutation visiting every item once before reshuffling).
- **Triggers:**
  - `Timer { interval_secs }` (minimum 10s).
  - `OnLogin` (applies once on daemon startup / playlist activation).
  - `TimeOfDay { slots }` (applies configured `entry_index` when local `HH:MM` matches a slot).
- **Synchronized Switching (`sync_group`):**
  - Outputs sharing the same `sync_group` (e.g., `"default"` for `DP-2` + `DP-1`) share a single group clock (`sync_interval_secs` or group interval) so all outputs in the group advance on the exact same 1 Hz daemon tick.
  - `Request::PlaylistNext { target: OutputTarget::All }` and `PlaylistPrev { target: OutputTarget::All }` advance all active outputs in lockstep and reset their timers.
