# Vitrail Clean-Room Specification — Steam Authentication & Workshop `431960`

This document specifies Vitrail's native, AGPL-3.0-compatible Steam CM/CDN authentication and Wallpaper Engine Workshop (`AppID 431960`) download subsystem (`crates/vitrail-steam`).

## 1. Clean-Room & Architectural Boundaries
- **Zero proprietary SDKs:** Vitrail never links `libsteam_api.so` or the Valve Steamworks SDK. All Steam network communication uses pure-Rust protocol clients (`steamroom 0.3.0` + `steamroom-client 0.3.0`, MIT OR Apache-2.0, compiled with pure-Rust `protox`).
- **Stateless Daemon Invariant:** `vitraild` has zero dependency on `vitrail-steam`, `steamroom`, `reqwest`, `oo7`, or `tokio`. Only `vitrailctl` (CLI) and `vitrail` (GPUI UI) perform authentication, browsing, and downloading; `vitraild` only receives local filesystem paths via IPC.
- **Zero Plaintext Secret Storage:** Steam refresh tokens are stored exclusively in the Linux D-Bus Secret Service (`org.freedesktop.secrets`) via `oo7 0.6`. Non-secret account metadata (`active_account`, `steam_id`, timestamps) is persisted with `0o600` permissions in `~/.config/vitrail/steam_account.json`.

## 2. Authentication Flows (Observations)
1. **QR Code Login (`Authentication.BeginAuthSessionViaQR#1`):**
   - Requests a client-platform (`EAuthTokenPlatformType::SteamClient = 1`) QR challenge URL with device name `"Vitrail (Linux)"`.
   - Encodes `challenge_url` via `qrcode` into either UTF-8 half-block terminal art (`vitrailctl`) or a crisp black-on-white PNG (`vitrail` UI).
   - Polls `Authentication.PollAuthSessionStatus#1` until mobile confirmation returns `refresh_token` and `account_name`, then completes `CMsgClientLogon`.
2. **Credentials + Steam Guard Login (`Authentication.BeginAuthSessionViaCredentials#1`):**
   - Fetches RSA public key via `Authentication.GetPasswordRSAPublicKey#1`, RSA-PKCS1-encrypts the password, and begins a persistent client auth session.
   - Branches on `allowed_confirmations`:
     - `None`: polls immediately for tokens.
     - `DeviceCode` / `EmailCode`: submits user-entered code via `Authentication.UpdateAuthSessionWithSteamGuardCode#1` (preserving the challenge on `TwoFactorCodeMismatch` for retry without re-entering the password).
     - `DeviceConfirmation`: polls until approved in Steam Mobile App.
3. **Saved Refresh Token Re-Login (`CMsgClientLogon`):**
   - Reads `refresh_token` from `oo7` Secret Service attributes:
     - `application = "org.vitrail.Vitrail"`
     - `service = "steam-refresh-token"`
     - `account = "<account_name>"`
   - Decodes the unverified middle JWT payload segment (base64url) locally to inspect `sub` (`SteamID64`) and `exp` (Unix expiry timestamp) without logging or exposing the token.
   - Connects directly via `CMsgClientLogon` (`account_name` + `access_token = refresh_token`).
4. **Optional Local Steam Session Import:**
   - Lists local Steam users from `config/loginusers.vdf` and supports optional token import from a local Linux Steam installation (`steamroom_client::steam_creds`) into Vitrail's `oo7` keyring.

## 3. Workshop Browse & Subscription RPCs (`AppID 431960`)
- **Browse / Search (`PublishedFile.QueryFiles#1`):**
  - `appid = 431960`, `creator_appid = 431960`, `return_details = true`, `return_tags = true`, `return_vote_data = true`, `return_previews = true`, `return_short_description = true`, `return_metadata = true`, `strip_description_bbcode = true`.
  - Sort modes map to `EPublishedFileQueryType`: Trending (`3`, `days = 7`), Top Rated (`0`), Most Recent (`1`), Most Subscribed (`9`), Text Search (`12`).
- **User Subscriptions (`PublishedFile.GetUserFiles#1`):**
  - `steamid = <SteamID64>`, `appid = 431960`, `type = "subscribed"`.
- **Metadata (`PublishedFile.GetDetails#1`) & Subscriptions (`PublishedFile.Subscribe#1` / `Unsubscribe#1`):**
  - `Subscribe` / `Unsubscribe` use `list_type = 1`, `appid = 431960`, `notify_client = false`.

## 4. Dual-Path Workshop Download Pipeline
Downloads target `~/.local/share/vitrail/workshop/content/431960/<published_file_id>` by default (discovered alongside Steam's `steamapps/workshop/content/431960` roots with newer-`mtime_secs` precedence) to avoid mutating Steam's `appworkshop_431960.acf` and to support standalone Linux installations without the Steam desktop client.

1. **Path A — Modern SteamPipe UGC Manifest (`hcontent_file > 0 && hcontent_file != u64::MAX`):**
   - Uses `AppId(consumer_appid)` and `DepotId(consumer_appid)` (typically `431960`), `ManifestId(hcontent_file)`.
   - Fetches depot decryption key via `CMsgClientGetDepotDecryptionKey` (falling back to local Steam `config.vdf` cached depot key if available).
   - Fetches SteamPipe CDN servers via `ContentServerDirectory.GetServersForSteamPipe#1` (`CdnServerPool` rotates past unreachable internal `*.valve.org` hosts).
   - Requests manifest request code via `ContentServerDirectory.GetManifestRequestCode#1` (defaulting to `0` if absent).
   - Downloads manifest (`/depot/<id>/manifest/<gid>/5/<code>`, retrying with `ContentServerDirectory.GetCDNAuthToken#1` on HTTP 401/403), unzips `PK` wrapper if present, parses `DepotManifest`, decrypts encrypted filenames, and streams verified chunks (`VSZa` Valve Zstd, `VZa` Valve LZMA, raw LZMA, Zip, or raw; AES-256 ECB IV + CBC payload; Steam zero-seeded Adler-32 + file SHA-1) via `DepotJob`.
   - If Path A fails at manifest resolution and `file_url` is non-empty, falls back to Path B. If `file_url` is empty, queries `Cloud.GetFileDetails#1` (`ugcid = hcontent_file`, `appid = consumer_appid`) and falls back to Path B if a direct URL is returned.
2. **Path B — Legacy Direct HTTP `file_url` Fallback:**
   - Streams HTTP GET payload via `reqwest` with progress callbacks into a temporary file inside the target directory.
   - If payload starts with `PK\x03\x04`, extracts ZIP entries while confining every path via `resolve_confined_path` (rejecting absolute paths and `..` Zip-Slip traversal).
   - Otherwise writes to a sanitized basename derived from `PublishedFileDetails.filename` (or inferred from magic bytes/tags).
3. **Post-Download Normalization:**
   - Downloads `preview_url` to `preview.{jpg,png,gif,webp}` if no local preview exists.
   - Synthesizes `project.json` from `PublishedFileDetails` if the downloaded package omitted one (common for 2016–2017 legacy `file_url` items), ensuring immediate indexing in `vitrail-catalog`.
