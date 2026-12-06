use anyhow::{Context, Result};
use base64::Engine as _;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::debug;

const KEYRING_APP_ATTR: &str = "org.vitrail.Vitrail";
const KEYRING_SERVICE_ATTR: &str = "steam-refresh-token";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "detail", rename_all = "kebab-case")]
pub enum KeyringStatus {
    Available,
    Locked,
    Unavailable(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwtTokenClaims {
    pub steam_id: Option<u64>,
    pub exp_epoch: Option<u64>,
}

impl JwtTokenClaims {
    pub fn is_expired(&self) -> bool {
        let Some(exp) = self.exp_epoch else {
            return false;
        };
        now_epoch_secs() >= exp
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAccountInfo {
    pub steam_id: Option<u64>,
    pub saved_at_epoch: u64,
    #[serde(default)]
    pub exp_epoch: Option<u64>,
}

/// Non-secret account index stored at `~/.config/vitrail/steam_account.json`.
/// Refresh tokens are NEVER written to this file; they live strictly in `org.freedesktop.secrets`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SteamAccountMeta {
    pub active_account: Option<String>,
    #[serde(default)]
    pub accounts: BTreeMap<String, StoredAccountInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSteamAccount {
    pub account_name: String,
    pub steam_id: Option<u64>,
    pub saved_at_epoch: u64,
    pub exp_epoch: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSteamUser {
    pub steam_id: String,
    pub account_name: String,
    pub persona_name: String,
    pub most_recent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamStatusReport {
    pub keyring: KeyringStatus,
    pub active_account: Option<SavedSteamAccount>,
    pub managed_workshop_dir: PathBuf,
    pub local_steam_users: Vec<LocalSteamUser>,
}

pub fn default_account_meta_path() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("org", "vitrail", "vitrail") {
        return dirs.config_dir().join("steam_account.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config/vitrail/steam_account.json");
    }
    PathBuf::from("/tmp/vitrail/steam_account.json")
}

/// Decodes unverified `sub` (SteamID64) and `exp` claims from a Steam JWT refresh token.
/// Does not log or expose the token itself.
pub fn extract_jwt_claims(refresh_token: &str) -> Option<JwtTokenClaims> {
    let mut parts = refresh_token.trim().split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() || payload_b64.is_empty() {
        return None;
    }

    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64))
        .ok()?;
    let val: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let obj = val.as_object()?;

    let steam_id = obj.get("sub").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
    });
    let exp_epoch = obj.get("exp").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
    });

    if steam_id.is_none() && exp_epoch.is_none() {
        return None;
    }

    Some(JwtTokenClaims {
        steam_id,
        exp_epoch,
    })
}

/// Lists locally known Steam accounts from `~/.local/share/Steam/config/loginusers.vdf` (if present).
pub fn detect_local_steam_accounts() -> Vec<LocalSteamUser> {
    let Some(dir) = steamroom_client::steam_creds::steam_dir() else {
        return Vec::new();
    };
    let mut users: Vec<LocalSteamUser> = steamroom_client::steam_creds::list_users(&dir)
        .into_iter()
        .filter(|u| !u.account_name.trim().is_empty())
        .map(|u| LocalSteamUser {
            steam_id: u.steam_id,
            account_name: u.account_name,
            persona_name: u.persona_name,
            most_recent: u.most_recent,
        })
        .collect();
    users.sort_by(|a, b| {
        b.most_recent
            .cmp(&a.most_recent)
            .then_with(|| a.account_name.cmp(&b.account_name))
    });
    users
}

pub struct KeyringStore {
    meta_path: PathBuf,
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new(default_account_meta_path())
    }
}

impl KeyringStore {
    pub fn new(meta_path: PathBuf) -> Self {
        Self { meta_path }
    }

    pub fn load_meta(&self) -> SteamAccountMeta {
        let Ok(raw) = std::fs::read_to_string(&self.meta_path) else {
            return SteamAccountMeta::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save_meta(&self, meta: &SteamAccountMeta) -> Result<()> {
        write_private_json(&self.meta_path, meta)
    }

    pub fn active_account_summary(&self) -> Option<SavedSteamAccount> {
        let meta = self.load_meta();
        let name = meta.active_account?;
        let info = meta.accounts.get(&name)?;
        Some(SavedSteamAccount {
            account_name: name,
            steam_id: info.steam_id,
            saved_at_epoch: info.saved_at_epoch,
            exp_epoch: info.exp_epoch,
        })
    }

    pub async fn check_status(&self) -> KeyringStatus {
        match oo7::Keyring::new().await {
            Ok(kr) => match kr.is_locked().await {
                Ok(true) => KeyringStatus::Locked,
                Ok(false) => KeyringStatus::Available,
                Err(err) => KeyringStatus::Unavailable(err.to_string()),
            },
            Err(err) => KeyringStatus::Unavailable(err.to_string()),
        }
    }

    pub async fn status_report(&self) -> SteamStatusReport {
        SteamStatusReport {
            keyring: self.check_status().await,
            active_account: self.active_account_summary(),
            managed_workshop_dir: crate::vdf::default_managed_workshop_dir(),
            local_steam_users: detect_local_steam_accounts(),
        }
    }

    pub async fn save_refresh_token(
        &self,
        account_name: &str,
        refresh_token: &str,
    ) -> Result<SavedSteamAccount> {
        let account = account_name.trim();
        anyhow::ensure!(!account.is_empty(), "Steam account name cannot be empty");
        anyhow::ensure!(
            !refresh_token.trim().is_empty(),
            "Steam refresh token cannot be empty"
        );

        let kr = oo7::Keyring::new().await.context(
            "connecting to Linux Secret Service (org.freedesktop.secrets); ensure gnome-keyring, kwallet, or keepassxc is running",
        )?;
        if kr.is_locked().await.unwrap_or(false) {
            kr.unlock()
                .await
                .context("unlocking Linux Secret Service keyring")?;
        }

        let label = format!("Vitrail Steam Refresh Token ({account})");
        let attrs = [
            ("application", KEYRING_APP_ATTR),
            ("service", KEYRING_SERVICE_ATTR),
            ("account", account),
        ];
        kr.create_item(&label, &attrs, oo7::Secret::text(refresh_token), true)
            .await
            .context("storing Steam refresh token in system keyring")?;

        let claims = extract_jwt_claims(refresh_token).unwrap_or_default();
        let saved_at_epoch = now_epoch_secs();

        let mut meta = self.load_meta();
        meta.active_account = Some(account.to_string());
        meta.accounts.insert(
            account.to_string(),
            StoredAccountInfo {
                steam_id: claims.steam_id,
                saved_at_epoch,
                exp_epoch: claims.exp_epoch,
            },
        );
        self.save_meta(&meta)?;

        debug!(account, steam_id = ?claims.steam_id, "saved Steam refresh token to Secret Service keyring");

        Ok(SavedSteamAccount {
            account_name: account.to_string(),
            steam_id: claims.steam_id,
            saved_at_epoch,
            exp_epoch: claims.exp_epoch,
        })
    }

    pub async fn load_active_credentials(
        &self,
    ) -> Result<Option<(String, String, JwtTokenClaims)>> {
        let kr = oo7::Keyring::new()
            .await
            .context("connecting to Linux Secret Service (org.freedesktop.secrets)")?;
        if kr.is_locked().await.unwrap_or(false) {
            kr.unlock()
                .await
                .context("unlocking Linux Secret Service keyring")?;
        }

        let meta = self.load_meta();
        let items = if let Some(active) = meta.active_account.as_deref() {
            let found = kr
                .search_items(&[
                    ("application", KEYRING_APP_ATTR),
                    ("service", KEYRING_SERVICE_ATTR),
                    ("account", active),
                ])
                .await
                .context("searching keyring for active Steam account")?;
            if !found.is_empty() {
                found
            } else {
                kr.search_items(&[
                    ("application", KEYRING_APP_ATTR),
                    ("service", KEYRING_SERVICE_ATTR),
                ])
                .await
                .context("searching keyring for Vitrail Steam accounts")?
            }
        } else {
            kr.search_items(&[
                ("application", KEYRING_APP_ATTR),
                ("service", KEYRING_SERVICE_ATTR),
            ])
            .await
            .context("searching keyring for Vitrail Steam accounts")?
        };

        let Some(item) = items.into_iter().next() else {
            return Ok(None);
        };

        let attrs = item.attributes().await.unwrap_or_default();
        let account_name = attrs
            .get("account")
            .cloned()
            .or(meta.active_account)
            .unwrap_or_default();
        if account_name.is_empty() {
            return Ok(None);
        }

        let secret = item
            .secret()
            .await
            .context("reading Steam refresh token from system keyring")?;
        let token = std::str::from_utf8(secret.as_bytes())
            .context("decoding Steam refresh token as UTF-8")?
            .trim()
            .to_string();
        if token.is_empty() {
            return Ok(None);
        }

        let claims = extract_jwt_claims(&token).unwrap_or_default();
        if claims.is_expired() {
            anyhow::bail!(
                "saved Steam session for '{account_name}' has expired; please sign in again"
            );
        }

        Ok(Some((account_name, token, claims)))
    }

    pub async fn logout(&self, account_name: Option<&str>) -> Result<()> {
        let mut meta = self.load_meta();
        let target = account_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| meta.active_account.clone());

        if let Ok(kr) = oo7::Keyring::new().await {
            if kr.is_locked().await.unwrap_or(false) {
                let _ = kr.unlock().await;
            }
            if let Some(ref acc) = target {
                let _ = kr
                    .delete(&[
                        ("application", KEYRING_APP_ATTR),
                        ("service", KEYRING_SERVICE_ATTR),
                        ("account", acc.as_str()),
                    ])
                    .await;
            } else {
                let _ = kr
                    .delete(&[
                        ("application", KEYRING_APP_ATTR),
                        ("service", KEYRING_SERVICE_ATTR),
                    ])
                    .await;
            }
        }

        if let Some(ref acc) = target {
            meta.accounts.remove(acc);
            if meta.active_account.as_deref() == Some(acc.as_str()) {
                meta.active_account = meta.accounts.keys().next().cloned();
            }
        } else {
            meta.active_account = None;
            meta.accounts.clear();
        }
        self.save_meta(&meta)?;
        Ok(())
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn write_private_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating config directory {}", parent.display()))?;
    }
    let tmp_path = path.with_extension("json.tmp");
    let serialized = serde_json::to_vec_pretty(value)?;
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)
            .with_context(|| format!("opening {}", tmp_path.display()))?;
        f.write_all(&serialized)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp_path, path)
        .with_context(|| format!("renaming {} -> {}", tmp_path.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_fake_jwt(payload_json: &str) -> String {
        let h = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA"}"#);
        let p = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload_json);
        format!("{h}.{p}.sig")
    }

    #[test]
    fn parses_valid_jwt_claims() {
        let jwt = make_fake_jwt(r#"{"iss":"steam","sub":"76561198012345678","exp":4102444800}"#);
        let claims = extract_jwt_claims(&jwt).expect("jwt claims");
        assert_eq!(claims.steam_id, Some(76561198012345678));
        assert_eq!(claims.exp_epoch, Some(4102444800));
        assert!(!claims.is_expired());
    }

    #[test]
    fn detects_expired_jwt_and_rejects_malformed() {
        let expired = make_fake_jwt(r#"{"sub":76561198000000001,"exp":1000}"#);
        let claims = extract_jwt_claims(&expired).expect("expired claims");
        assert_eq!(claims.steam_id, Some(76561198000000001));
        assert!(claims.is_expired());

        assert!(extract_jwt_claims("not-a-jwt").is_none());
        assert!(extract_jwt_claims("a.b.c.d").is_none());
        assert!(extract_jwt_claims("a.!!!.c").is_none());
    }
}
