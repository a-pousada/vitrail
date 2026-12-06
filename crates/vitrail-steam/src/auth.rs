use crate::keyring_store::{KeyringStore, SavedSteamAccount, extract_jwt_claims};
use anyhow::{Context, Result, bail};
use image::{GrayImage, Luma};
use qrcode::{Color as QrColor, QrCode};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use steamroom::client::{LoggedIn, SteamClient};
use steamroom_client::login::{
    ApprovedAuth, CredentialsLoginFlow, GuardChallenge, GuardType, LoginBuilder, LoginError,
    MobileChallenge, QrLoginFlow,
};
use tracing::info;

pub const VITRAIL_STEAM_DEVICE_NAME: &str = "Vitrail (Linux)";

pub struct AuthenticatedSteam {
    pub client: SteamClient<LoggedIn>,
    pub account_name: String,
    pub steam_id: Option<u64>,
}

impl std::fmt::Debug for AuthenticatedSteam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthenticatedSteam")
            .field("account_name", &self.account_name)
            .field("steam_id", &self.steam_id)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteamGuardChallengeKind {
    DeviceCode,
    EmailCode,
}

impl SteamGuardChallengeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::DeviceCode => "Steam Guard Mobile Authenticator Code",
            Self::EmailCode => "Steam Guard Email Code",
        }
    }

    fn to_guard_type(self) -> GuardType {
        match self {
            Self::DeviceCode => GuardType::DeviceCode,
            Self::EmailCode => GuardType::EmailCode,
        }
    }
}

/// Connects to Steam CM using the active account's refresh token stored in `org.freedesktop.secrets`.
pub async fn connect_with_saved_token(store: &KeyringStore) -> Result<AuthenticatedSteam> {
    let Some((account_name, refresh_token, claims)) = store.load_active_credentials().await? else {
        bail!(
            "not signed in to Steam (run `vitrailctl steam login` or sign in from the Workshop tab)"
        );
    };

    let client = LoginBuilder::new()
        .device_name(VITRAIL_STEAM_DEVICE_NAME)
        .with_refresh_token(account_name.clone(), refresh_token)
        .login()
        .await
        .with_context(|| {
            format!("signing in to Steam CM with saved refresh token for '{account_name}'")
        })?;

    Ok(AuthenticatedSteam {
        client,
        account_name,
        steam_id: claims.steam_id,
    })
}

/// Attempts to import a cached refresh token from a local Linux Steam client installation,
/// verifies it with Steam CM, and stores it in Vitrail's Secret Service keyring.
pub async fn import_local_steam_login(
    store: &KeyringStore,
    account_override: Option<&str>,
) -> Result<(AuthenticatedSteam, SavedSteamAccount)> {
    let account = match account_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(acc) => acc.to_string(),
        None => {
            let steam_dir = steamroom_client::steam_creds::steam_dir()
                .context("no local Steam installation found")?;
            steamroom_client::steam_creds::detect_username(&steam_dir)
                .context("no recent Steam user found in local loginusers.vdf")?
        }
    };

    let cached = steamroom_client::steam_creds::extract_token(&account).with_context(|| {
        format!(
            "could not extract local Steam cached token for '{account}'; use QR code or password login instead"
        )
    })?;

    let claims = extract_jwt_claims(&cached.refresh_token).unwrap_or_default();
    let client = LoginBuilder::new()
        .device_name(VITRAIL_STEAM_DEVICE_NAME)
        .with_refresh_token(cached.account_name.clone(), cached.refresh_token.clone())
        .login()
        .await
        .with_context(|| {
            format!(
                "local Steam token for '{}' was rejected by Steam CM; sign in via QR or password",
                cached.account_name
            )
        })?;

    let saved = store
        .save_refresh_token(&cached.account_name, &cached.refresh_token)
        .await?;

    Ok((
        AuthenticatedSteam {
            client,
            account_name: cached.account_name,
            steam_id: claims.steam_id.or(saved.steam_id),
        },
        saved,
    ))
}

/// Renders a QR code string using Unicode half-block characters for terminal display.
pub fn render_qr_terminal_utf8(url: &str) -> Result<String> {
    let code = QrCode::new(url.as_bytes()).context("encoding QR code")?;
    let width = code.width();
    let quiet = 2isize;
    let total = width as isize + quiet * 2;

    let is_dark = |x: isize, y: isize| -> bool {
        if x < quiet || y < quiet || x >= quiet + width as isize || y >= quiet + width as isize {
            return false;
        }
        code[((x - quiet) as usize, (y - quiet) as usize)] == QrColor::Dark
    };

    let mut out = String::new();
    let mut y = 0isize;
    while y < total {
        for x in 0..total {
            let top = is_dark(x, y);
            let bottom = if y + 1 < total {
                is_dark(x, y + 1)
            } else {
                false
            };
            // Render white quiet zone as bright blocks on dark terminal backgrounds.
            let ch = match (!top, !bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    Ok(out)
}

/// Renders a crisp black-on-white QR code PNG (8 px/module + 4-module quiet zone) for GPUI.
pub fn render_qr_png_file(url: &str, out_path: &Path) -> Result<PathBuf> {
    let code = QrCode::new(url.as_bytes()).context("encoding QR code")?;
    let width = code.width();
    let quiet = 4usize;
    let scale = 8usize;
    let img_dim = ((width + quiet * 2) * scale) as u32;

    let mut img = GrayImage::from_pixel(img_dim, img_dim, Luma([255u8]));
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == QrColor::Dark {
                let px0 = ((x + quiet) * scale) as u32;
                let py0 = ((y + quiet) * scale) as u32;
                for dy in 0..scale as u32 {
                    for dx in 0..scale as u32 {
                        img.put_pixel(px0 + dx, py0 + dy, Luma([12u8]));
                    }
                }
            }
        }
    }

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating QR cache directory {}", parent.display()))?;
    }
    img.save(out_path)
        .with_context(|| format!("saving QR PNG to {}", out_path.display()))?;
    Ok(out_path.to_path_buf())
}

pub struct PendingQrSession {
    flow: QrLoginFlow,
    challenge_url: String,
    qr_png_path: Option<PathBuf>,
}

impl PendingQrSession {
    pub fn challenge_url(&self) -> &str {
        &self.challenge_url
    }

    pub fn qr_png_path(&self) -> Option<&Path> {
        self.qr_png_path.as_deref()
    }

    pub async fn wait_and_save(
        self,
        store: &KeyringStore,
    ) -> Result<(AuthenticatedSteam, SavedSteamAccount)> {
        let approved = self
            .flow
            .wait_for_scan()
            .await
            .context("waiting for Steam Mobile App QR approval")?;
        finish_and_persist_approved(approved, None, store).await
    }
}

/// Starts a Steam QR login session and optionally renders a unique PNG in `qr_dir`.
pub async fn begin_qr_login(qr_dir: Option<&Path>) -> Result<PendingQrSession> {
    let flow = LoginBuilder::new()
        .device_name(VITRAIL_STEAM_DEVICE_NAME)
        .with_qr()
        .begin()
        .await
        .context("starting Steam QR authentication session")?;
    let challenge_url = flow.challenge_url().to_string();

    let qr_png_path = if let Some(dir) = qr_dir {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let path = dir.join(format!("steam-qr-{nonce}.png"));
        Some(render_qr_png_file(&challenge_url, &path)?)
    } else {
        None
    };

    Ok(PendingQrSession {
        flow,
        challenge_url,
        qr_png_path,
    })
}

pub struct PendingGuardChallenge {
    challenge: GuardChallenge,
    account_hint: String,
    kind: SteamGuardChallengeKind,
}

impl PendingGuardChallenge {
    pub fn kind(&self) -> SteamGuardChallengeKind {
        self.kind
    }

    pub async fn submit_code(
        self,
        code: &str,
        store: &KeyringStore,
    ) -> Result<(AuthenticatedSteam, SavedSteamAccount), Box<(Option<Self>, anyhow::Error)>> {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Err(Box::new((
                Some(self),
                anyhow::anyhow!("Steam Guard code cannot be empty"),
            )));
        }

        let account_hint = self.account_hint.clone();
        let kind = self.kind;
        match self
            .challenge
            .submit_code(trimmed, kind.to_guard_type())
            .await
        {
            Ok(approved) => {
                match finish_and_persist_approved(approved, Some(&account_hint), store).await {
                    Ok(res) => Ok(res),
                    Err(err) => Err(Box::new((None, err))),
                }
            }
            Err((challenge, LoginError::InvalidGuardCode)) => Err(Box::new((
                Some(Self {
                    challenge,
                    account_hint,
                    kind,
                }),
                anyhow::anyhow!("invalid Steam Guard code; please try again"),
            ))),
            Err((_challenge, err)) => Err(Box::new((
                None,
                anyhow::anyhow!("Steam Guard verification failed: {err}"),
            ))),
        }
    }
}

pub struct PendingMobileConfirmation {
    challenge: MobileChallenge,
    account_hint: String,
}

impl PendingMobileConfirmation {
    pub async fn wait_and_save(
        self,
        store: &KeyringStore,
    ) -> Result<(AuthenticatedSteam, SavedSteamAccount)> {
        let approved = self
            .challenge
            .wait_for_confirmation()
            .await
            .context("waiting for Steam Mobile App sign-in confirmation")?;
        finish_and_persist_approved(approved, Some(&self.account_hint), store).await
    }
}

pub enum CredentialsStep {
    LoggedIn(AuthenticatedSteam, SavedSteamAccount),
    NeedsGuardCode {
        kind: SteamGuardChallengeKind,
        challenge: PendingGuardChallenge,
    },
    NeedsMobileConfirmation(PendingMobileConfirmation),
}

pub async fn begin_credentials_login(
    account: &str,
    password: &str,
    store: &KeyringStore,
) -> Result<CredentialsStep> {
    let account_trimmed = account.trim();
    anyhow::ensure!(
        !account_trimmed.is_empty(),
        "Steam account name cannot be empty"
    );
    anyhow::ensure!(!password.is_empty(), "Steam password cannot be empty");

    let flow = LoginBuilder::new()
        .device_name(VITRAIL_STEAM_DEVICE_NAME)
        .with_credentials(account_trimmed, password)
        .begin()
        .await
        .map_err(|err| match err {
            LoginError::InvalidPassword => anyhow::anyhow!("invalid Steam username or password"),
            other => anyhow::anyhow!("Steam credentials login failed: {other}"),
        })?;

    match flow {
        CredentialsLoginFlow::Approved(approved) => {
            let (session, saved) =
                finish_and_persist_approved(approved, Some(account_trimmed), store).await?;
            Ok(CredentialsStep::LoggedIn(session, saved))
        }
        CredentialsLoginFlow::NeedsGuardCode(challenge) => {
            let kind = if challenge.allowed_kinds().contains(&GuardType::DeviceCode) {
                SteamGuardChallengeKind::DeviceCode
            } else {
                SteamGuardChallengeKind::EmailCode
            };
            Ok(CredentialsStep::NeedsGuardCode {
                kind,
                challenge: PendingGuardChallenge {
                    challenge,
                    account_hint: account_trimmed.to_string(),
                    kind,
                },
            })
        }
        CredentialsLoginFlow::NeedsMobileConfirm(challenge) => Ok(
            CredentialsStep::NeedsMobileConfirmation(PendingMobileConfirmation {
                challenge,
                account_hint: account_trimmed.to_string(),
            }),
        ),
        _ => bail!("Steam requested an unsupported authentication confirmation step"),
    }
}

async fn finish_and_persist_approved(
    approved: ApprovedAuth,
    account_hint: Option<&str>,
    store: &KeyringStore,
) -> Result<(AuthenticatedSteam, SavedSteamAccount)> {
    let tokens = approved.tokens().clone();
    let account_name = tokens
        .account_name
        .clone()
        .or_else(|| account_hint.map(ToOwned::to_owned))
        .context("Steam authentication did not return an account name")?;
    let refresh_token = tokens.refresh_token.clone();
    let claims = extract_jwt_claims(&refresh_token).unwrap_or_default();

    let client = approved
        .finish()
        .await
        .context("completing Steam CM logon")?;

    let saved = store
        .save_refresh_token(&account_name, &refresh_token)
        .await?;
    info!(account = %saved.account_name, "Steam authentication succeeded and refresh token persisted to keyring");

    Ok((
        AuthenticatedSteam {
            client,
            account_name: saved.account_name.clone(),
            steam_id: claims.steam_id.or(saved.steam_id),
        },
        saved,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_qr_terminal_and_png() {
        let url = "https://s.team/q/1/1234567890";
        let ascii = render_qr_terminal_utf8(url).expect("render terminal qr");
        assert!(ascii.contains('█'));
        assert!(ascii.lines().count() >= 10);

        let tmp = std::env::temp_dir().join(format!("vitrail-qr-test-{}.png", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let written = render_qr_png_file(url, &tmp).expect("render png qr");
        let img = image::open(&written).expect("decode qr png").to_luma8();
        assert!(img.width() >= 200);
        assert_eq!(img.width(), img.height());
        let has_dark = img.pixels().any(|p| p.0[0] < 64);
        let has_light = img.pixels().any(|p| p.0[0] > 200);
        assert!(has_dark && has_light);
        let _ = std::fs::remove_file(&tmp);
    }
}
