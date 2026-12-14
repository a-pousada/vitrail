use crate::app::VitrailApp;
use crate::components::filter_drawer::{
    render_active_filter_chips, render_filter_drawer, to_steam_query_tag,
};
use crate::components::primitives::{
    self, ButtonSize, ButtonVariant, IconButton, NoticeTone, VitrailButton,
};
use crate::components::wallpaper_card::format_size;
use crate::theme;
use directories::ProjectDirs;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vitrail_catalog::{AgeRatingFilter, Catalog, CatalogEntry};
use vitrail_steam::auth::{
    CredentialsStep, PendingGuardChallenge, SteamGuardChallengeKind, begin_credentials_login,
    begin_qr_login, connect_with_saved_token, import_local_steam_login,
};
use vitrail_steam::keyring_store::{
    KeyringStatus, KeyringStore, LocalSteamUser, SavedSteamAccount,
};
use vitrail_steam::runtime::{SteamAbortHandle, spawn as spawn_steam};
use vitrail_steam::workshop::{
    RemoteWorkshopItem, WorkshopDownloadProgress, WorkshopQuery, WorkshopSortOrder,
    cache_remote_preview_thumbs_batch,
};

#[derive(Debug, Clone)]
pub(crate) struct DownloadProgressUi {
    pub status: String,
    pub percent: Option<u8>,
}

enum AuthUiEvent {
    QrReady {
        png_path: PathBuf,
        url: String,
    },
    NeedsGuardCode {
        kind: SteamGuardChallengeKind,
        challenge: Arc<Mutex<Option<PendingGuardChallenge>>>,
        message: Option<String>,
    },
    NeedsMobileConfirm,
    SignedIn(SavedSteamAccount),
    Error(String),
}

enum DownloadUiEvent {
    Progress(DownloadProgressUi),
    Downloaded {
        title: String,
        install_dir: PathBuf,
        auto_apply: bool,
    },
    Error(String),
}

pub(crate) struct WorkshopState {
    pub keyring_status: KeyringStatus,
    pub active_account: Option<SavedSteamAccount>,
    pub local_users: Vec<LocalSteamUser>,
    pub auth_busy: bool,
    pub auth_notice: Option<String>,
    pub qr_png_path: Option<PathBuf>,
    pub qr_challenge_url: Option<String>,
    pub qr_abort: Option<SteamAbortHandle>,
    pub guard_kind: Option<SteamGuardChallengeKind>,
    pub pending_guard: Option<Arc<Mutex<Option<PendingGuardChallenge>>>>,
    pub waiting_mobile_confirm: bool,

    pub steam_user_input: Entity<InputState>,
    pub steam_pass_input: Entity<InputState>,
    pub steam_guard_input: Entity<InputState>,
    pub workshop_search_input: Entity<InputState>,
    pub page_jump_input: Entity<InputState>,

    pub sort: WorkshopSortOrder,
    pub type_tag: Option<&'static str>,
    pub subscribed_only: bool,
    pub filters_open: bool,
    pub selected_tags: Vec<String>,
    pub age_rating: AgeRatingFilter,
    pub selected_workshop_id: Option<u64>,
    pub page: u32,
    pub total: u32,
    pub items: Vec<RemoteWorkshopItem>,
    pub loading_items: bool,
    pub query_error: Option<String>,
    pub preview_paths: HashMap<u64, PathBuf>,
    pub active_downloads: HashMap<u64, DownloadProgressUi>,
    pub workshop_scroll: UniformListScrollHandle,

    pub _status_task: Option<Task<()>>,
    pub _auth_task: Option<Task<()>>,
    pub _query_task: Option<Task<()>>,
    pub _preview_task: Option<Task<()>>,
    pub download_tasks: HashMap<u64, Task<()>>,
}

impl WorkshopState {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<VitrailApp>,
        subscriptions: &mut Vec<Subscription>,
    ) -> Self {
        let steam_user_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Steam account username"));
        let steam_pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Steam password")
        });
        let steam_guard_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("5-character Steam Guard code"));
        let workshop_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search Steam Workshop 431960 (Enter)...")
        });
        let page_jump_input = cx.new(|cx| InputState::new(window, cx).placeholder("Page"));

        subscriptions.push(cx.subscribe_in(
            &workshop_search_input,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.workshop.page = 1;
                    this.trigger_workshop_query(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &page_jump_input,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.jump_to_workshop_page(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &steam_guard_input,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_steam_guard_code(cx);
                }
            },
        ));

        Self {
            keyring_status: KeyringStatus::Available,
            active_account: None,
            local_users: Vec::new(),
            auth_busy: false,
            auth_notice: None,
            qr_png_path: None,
            qr_challenge_url: None,
            qr_abort: None,
            guard_kind: None,
            pending_guard: None,
            waiting_mobile_confirm: false,
            steam_user_input,
            steam_pass_input,
            steam_guard_input,
            workshop_search_input,
            page_jump_input,
            sort: WorkshopSortOrder::PopularTrend,
            type_tag: None,
            subscribed_only: false,
            filters_open: false,
            selected_tags: Vec::new(),
            age_rating: AgeRatingFilter::Everyone,
            selected_workshop_id: None,
            page: 1,
            total: 0,
            items: Vec::new(),
            loading_items: false,
            query_error: None,
            preview_paths: HashMap::new(),
            active_downloads: HashMap::new(),
            workshop_scroll: UniformListScrollHandle::new(),
            _status_task: None,
            _auth_task: None,
            _query_task: None,
            _preview_task: None,
            download_tasks: HashMap::new(),
        }
    }
}

fn vitrail_cache_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("org", "vitrail", "vitrail") {
        return dirs.cache_dir().to_path_buf();
    }
    PathBuf::from("/tmp/vitrail-cache")
}

impl VitrailApp {
    pub(crate) fn refresh_steam_status(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = smol::channel::bounded(1);
        spawn_steam(async move {
            let store = KeyringStore::default();
            let report = store.status_report().await;
            let _ = tx.send(report).await;
        });

        self.workshop._status_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(report) = rx.recv().await {
                let _ = this.update(cx, |app, cx| {
                    let was_logged_in = app.workshop.active_account.is_some();
                    app.workshop.keyring_status = report.keyring;
                    app.workshop.active_account = report.active_account;
                    app.workshop.local_users = report.local_steam_users;
                    if app.workshop.active_account.is_some()
                        && (!was_logged_in || app.workshop.items.is_empty())
                    {
                        app.trigger_workshop_query(cx);
                    }
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn start_qr_login(&mut self, cx: &mut Context<Self>) {
        self.cancel_pending_auth(cx);
        self.workshop.auth_busy = true;
        self.workshop.auth_notice = Some("Requesting Steam QR session...".to_string());
        let (tx, rx) = smol::channel::bounded(4);
        let qr_dir = vitrail_cache_dir().join("qr");

        let handle = spawn_steam(async move {
            match begin_qr_login(Some(&qr_dir)).await {
                Ok(pending) => {
                    if let Some(png) = pending.qr_png_path().map(ToOwned::to_owned) {
                        let _ = tx
                            .send(AuthUiEvent::QrReady {
                                png_path: png,
                                url: pending.challenge_url().to_string(),
                            })
                            .await;
                    }
                    let store = KeyringStore::default();
                    match pending.wait_and_save(&store).await {
                        Ok((_, saved)) => {
                            let _ = tx.send(AuthUiEvent::SignedIn(saved)).await;
                        }
                        Err(err) => {
                            let _ = tx.send(AuthUiEvent::Error(err.to_string())).await;
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AuthUiEvent::Error(err.to_string())).await;
                }
            }
        });
        self.workshop.qr_abort = Some(handle.abort_handle());
        self.watch_auth_events(rx, cx);
        cx.notify();
    }

    pub(crate) fn start_local_steam_import(
        &mut self,
        account_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_auth(cx);
        self.workshop.auth_busy = true;
        self.workshop.auth_notice = Some("Importing local Steam session into keyring...".into());
        let (tx, rx) = smol::channel::bounded(2);

        let handle = spawn_steam(async move {
            let store = KeyringStore::default();
            match import_local_steam_login(&store, account_name.as_deref()).await {
                Ok((_, saved)) => {
                    let _ = tx.send(AuthUiEvent::SignedIn(saved)).await;
                }
                Err(err) => {
                    let _ = tx.send(AuthUiEvent::Error(err.to_string())).await;
                }
            }
        });
        self.workshop.qr_abort = Some(handle.abort_handle());
        self.watch_auth_events(rx, cx);
        cx.notify();
    }

    pub(crate) fn start_credentials_login(&mut self, cx: &mut Context<Self>) {
        let account = self.workshop.steam_user_input.read(cx).value().to_string();
        let password = self.workshop.steam_pass_input.read(cx).value().to_string();
        if account.trim().is_empty() || password.is_empty() {
            self.workshop.auth_notice =
                Some("Enter both Steam account username and password.".into());
            cx.notify();
            return;
        }

        self.cancel_pending_auth(cx);
        self.workshop.auth_busy = true;
        self.workshop.auth_notice = Some("Connecting to Steam CM...".into());
        let (tx, rx) = smol::channel::bounded(4);

        let handle = spawn_steam(async move {
            let store = KeyringStore::default();
            match begin_credentials_login(&account, &password, &store).await {
                Ok(CredentialsStep::LoggedIn(_, saved)) => {
                    let _ = tx.send(AuthUiEvent::SignedIn(saved)).await;
                }
                Ok(CredentialsStep::NeedsGuardCode { kind, challenge }) => {
                    let _ = tx
                        .send(AuthUiEvent::NeedsGuardCode {
                            kind,
                            challenge: Arc::new(Mutex::new(Some(challenge))),
                            message: None,
                        })
                        .await;
                }
                Ok(CredentialsStep::NeedsMobileConfirmation(mobile)) => {
                    let _ = tx.send(AuthUiEvent::NeedsMobileConfirm).await;
                    match mobile.wait_and_save(&store).await {
                        Ok((_, saved)) => {
                            let _ = tx.send(AuthUiEvent::SignedIn(saved)).await;
                        }
                        Err(err) => {
                            let _ = tx.send(AuthUiEvent::Error(err.to_string())).await;
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AuthUiEvent::Error(err.to_string())).await;
                }
            }
        });
        self.workshop.qr_abort = Some(handle.abort_handle());
        self.watch_auth_events(rx, cx);
        cx.notify();
    }

    pub(crate) fn submit_steam_guard_code(&mut self, cx: &mut Context<Self>) {
        let code = self.workshop.steam_guard_input.read(cx).value().to_string();
        let Some(holder) = self.workshop.pending_guard.take() else {
            return;
        };
        let challenge = holder.lock().ok().and_then(|mut g| g.take());
        let Some(challenge) = challenge else {
            return;
        };
        let kind = challenge.kind();

        self.workshop.auth_busy = true;
        self.workshop.auth_notice = Some("Verifying Steam Guard code...".into());
        let (tx, rx) = smol::channel::bounded(2);

        let handle = spawn_steam(async move {
            let store = KeyringStore::default();
            match challenge.submit_code(&code, &store).await {
                Ok((_, saved)) => {
                    let _ = tx.send(AuthUiEvent::SignedIn(saved)).await;
                }
                Err(err_box) => match *err_box {
                    (Some(retry_ch), err) => {
                        let _ = tx
                            .send(AuthUiEvent::NeedsGuardCode {
                                kind,
                                challenge: Arc::new(Mutex::new(Some(retry_ch))),
                                message: Some(err.to_string()),
                            })
                            .await;
                    }
                    (None, err) => {
                        let _ = tx.send(AuthUiEvent::Error(err.to_string())).await;
                    }
                },
            }
        });
        self.workshop.qr_abort = Some(handle.abort_handle());
        self.watch_auth_events(rx, cx);
        cx.notify();
    }

    pub(crate) fn cancel_pending_auth(&mut self, cx: &mut Context<Self>) {
        if let Some(abort) = self.workshop.qr_abort.take() {
            abort.abort();
        }
        self.workshop.auth_busy = false;
        self.workshop.qr_png_path = None;
        self.workshop.qr_challenge_url = None;
        self.workshop.guard_kind = None;
        self.workshop.pending_guard = None;
        self.workshop.waiting_mobile_confirm = false;
        self.workshop._auth_task = None;
        cx.notify();
    }

    pub(crate) fn logout_steam(&mut self, cx: &mut Context<Self>) {
        self.cancel_pending_auth(cx);
        let (tx, rx) = smol::channel::bounded(1);
        spawn_steam(async move {
            let store = KeyringStore::default();
            let res = store.logout(None).await.map_err(|e| e.to_string());
            let _ = tx.send(res).await;
        });

        self.workshop._auth_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |app, cx| {
                    app.workshop.active_account = None;
                    app.workshop.items.clear();
                    app.workshop.total = 0;
                    app.workshop.query_error = None;
                    app.workshop.auth_notice = match res {
                        Ok(()) => Some("Signed out and cleared Steam token from keyring.".into()),
                        Err(e) => Some(format!("Logout warning: {e}")),
                    };
                    cx.notify();
                });
            }
        }));
    }

    fn watch_auth_events(
        &mut self,
        rx: smol::channel::Receiver<AuthUiEvent>,
        cx: &mut Context<Self>,
    ) {
        self.workshop._auth_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let updated = this.update(cx, |app, cx| match ev {
                    AuthUiEvent::QrReady { png_path, url } => {
                        app.workshop.qr_png_path = Some(png_path);
                        app.workshop.qr_challenge_url = Some(url);
                        app.workshop.auth_notice =
                            Some("Scan QR with Steam Mobile App to sign in.".into());
                        cx.notify();
                    }
                    AuthUiEvent::NeedsGuardCode {
                        kind,
                        challenge,
                        message,
                    } => {
                        app.workshop.auth_busy = false;
                        app.workshop.guard_kind = Some(kind);
                        app.workshop.pending_guard = Some(challenge);
                        app.workshop.auth_notice =
                            message.or_else(|| Some(format!("Enter your {}.", kind.label())));
                        cx.notify();
                    }
                    AuthUiEvent::NeedsMobileConfirm => {
                        app.workshop.waiting_mobile_confirm = true;
                        app.workshop.auth_notice =
                            Some("Approve sign-in on your Steam Mobile App...".into());
                        cx.notify();
                    }
                    AuthUiEvent::SignedIn(saved) => {
                        app.workshop.auth_busy = false;
                        app.workshop.qr_png_path = None;
                        app.workshop.qr_challenge_url = None;
                        app.workshop.qr_abort = None;
                        app.workshop.guard_kind = None;
                        app.workshop.pending_guard = None;
                        app.workshop.waiting_mobile_confirm = false;
                        app.workshop.auth_notice = Some(format!(
                            "Signed in as @{} (token stored in Secret Service).",
                            saved.account_name
                        ));
                        app.workshop.active_account = Some(saved);
                        app.workshop.page = 1;
                        app.trigger_workshop_query(cx);
                        cx.notify();
                    }
                    AuthUiEvent::Error(err) => {
                        app.workshop.auth_busy = false;
                        app.workshop.qr_abort = None;
                        app.workshop.waiting_mobile_confirm = false;
                        app.workshop.auth_notice = Some(format!("Sign-in failed: {err}"));
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn jump_to_workshop_page(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .workshop
            .page_jump_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if let Ok(target) = raw.parse::<u32>() {
            let total_pages = self.workshop.total.max(1).div_ceil(24).max(1);
            let clamped = target.clamp(1, total_pages);
            if clamped != self.workshop.page {
                self.workshop.page = clamped;
                self.trigger_workshop_query(cx);
            }
        }
    }

    pub(crate) fn trigger_workshop_query(&mut self, cx: &mut Context<Self>) {
        if self.workshop.active_account.is_none() {
            return;
        }
        self.workshop.loading_items = true;
        self.workshop.query_error = None;

        let search_text = self
            .workshop
            .workshop_search_input
            .read(cx)
            .value()
            .to_string();
        let mut required_tags: Vec<String> = self
            .workshop
            .type_tag
            .map(|t| vec![t.to_string()])
            .unwrap_or_default();
        for tag in &self.workshop.selected_tags {
            let mapped = to_steam_query_tag(tag).to_string();
            if !required_tags.contains(&mapped) {
                required_tags.push(mapped);
            }
        }
        let excluded_tags = match self.workshop.age_rating {
            AgeRatingFilter::All => Vec::new(),
            AgeRatingFilter::Everyone => vec!["Mature".to_string(), "Questionable".to_string()],
            AgeRatingFilter::Questionable => {
                required_tags.push("Questionable".to_string());
                vec!["Mature".to_string()]
            }
            AgeRatingFilter::Mature => {
                required_tags.push("Mature".to_string());
                Vec::new()
            }
        };
        let query = WorkshopQuery {
            search_text,
            sort: self.workshop.sort,
            required_tags,
            excluded_tags,
            page: self.workshop.page.max(1),
            per_page: 24,
            subscribed_only: self.workshop.subscribed_only,
        };

        let (tx, rx) = smol::channel::bounded(1);
        spawn_steam(async move {
            let store = KeyringStore::default();
            let res = async {
                let session = connect_with_saved_token(&store).await?;
                session.query_workshop(&query).await
            }
            .await
            .map_err(|e| e.to_string());
            let _ = tx.send(res).await;
        });

        self.workshop._query_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |app, cx| {
                    app.workshop.loading_items = false;
                    match res {
                        Ok(page_data) => {
                            app.workshop.total = page_data.total;
                            app.workshop.page = page_data.page;
                            app.workshop.items = page_data.items;
                            app.workshop.query_error = None;
                            app.prefetch_workshop_previews(cx);
                        }
                        Err(err) => {
                            app.workshop.query_error = Some(err);
                        }
                    }
                    cx.notify();
                });
            }
        }));
        cx.notify();
    }

    fn prefetch_workshop_previews(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(u64, String)> = self
            .workshop
            .items
            .iter()
            .filter(|it| {
                !self
                    .workshop
                    .preview_paths
                    .contains_key(&it.published_file_id)
            })
            .filter_map(|it| {
                it.preview_url
                    .as_ref()
                    .map(|u| (it.published_file_id, u.clone()))
            })
            .collect();
        if targets.is_empty() {
            return;
        }

        let cache_dir = vitrail_cache_dir();
        let (tx, rx) = smol::channel::bounded(32);
        spawn_steam(async move {
            cache_remote_preview_thumbs_batch(targets, cache_dir, |item_id, path| {
                let _ = tx.try_send((item_id, path));
            })
            .await;
        });

        self.workshop._preview_task = Some(cx.spawn(async move |this, cx| {
            while let Ok((item_id, path)) = rx.recv().await {
                if this
                    .update(cx, |app, cx| {
                        app.workshop.preview_paths.insert(item_id, path);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(crate) fn start_workshop_download(
        &mut self,
        item: RemoteWorkshopItem,
        auto_apply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item_id = item.published_file_id;
        if self.workshop.active_downloads.contains_key(&item_id) {
            return;
        }
        self.workshop.active_downloads.insert(
            item_id,
            DownloadProgressUi {
                status: "Starting...".into(),
                percent: Some(0),
            },
        );

        let (tx, rx) = smol::channel::bounded(32);
        let title_for_err = item.title.clone();
        spawn_steam(async move {
            let store = KeyringStore::default();
            let res = async {
                let session = connect_with_saved_token(&store).await?;
                session
                    .download_workshop_item(item_id, None, |prog| {
                        let ui_prog = match prog {
                            WorkshopDownloadProgress::FetchingMetadata => DownloadProgressUi {
                                status: "Metadata...".into(),
                                percent: None,
                            },
                            WorkshopDownloadProgress::ConnectingCdn => DownloadProgressUi {
                                status: "CDN...".into(),
                                percent: None,
                            },
                            WorkshopDownloadProgress::Downloading {
                                bytes_done,
                                bytes_total,
                                ..
                            } => {
                                let pct = bytes_done
                                    .saturating_mul(100)
                                    .checked_div(bytes_total)
                                    .map(|v| v.min(100) as u8);
                                DownloadProgressUi {
                                    status: format!(
                                        "{:.1}/{:.1} MB",
                                        bytes_done as f64 / (1024.0 * 1024.0),
                                        bytes_total as f64 / (1024.0 * 1024.0)
                                    ),
                                    percent: pct,
                                }
                            }
                            WorkshopDownloadProgress::Extracting => DownloadProgressUi {
                                status: "Extracting...".into(),
                                percent: Some(95),
                            },
                            WorkshopDownloadProgress::Indexing
                            | WorkshopDownloadProgress::Completed { .. } => DownloadProgressUi {
                                status: "Indexing...".into(),
                                percent: Some(99),
                            },
                        };
                        let _ = tx.try_send(DownloadUiEvent::Progress(ui_prog));
                    })
                    .await
            }
            .await;

            match res {
                Ok(outcome) => {
                    let _ = tx
                        .send(DownloadUiEvent::Downloaded {
                            title: outcome.item.title,
                            install_dir: outcome.install_dir,
                            auto_apply,
                        })
                        .await;
                }
                Err(err) => {
                    let _ = tx
                        .send(DownloadUiEvent::Error(format!(
                            "Failed to download '{title_for_err}': {err}"
                        )))
                        .await;
                }
            }
        });

        let window_handle = window.window_handle();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                match ev {
                    DownloadUiEvent::Progress(p) => {
                        let _ = this.update(cx, |app, cx| {
                            app.workshop.active_downloads.insert(item_id, p);
                            cx.notify();
                        });
                    }
                    DownloadUiEvent::Downloaded {
                        title,
                        install_dir,
                        auto_apply,
                    } => {
                        let entry = smol::unblock(move || {
                            let mut cat = Catalog::open_default()?;
                            cat.upsert_workshop_dir(&install_dir)
                        })
                        .await
                        .ok()
                        .flatten();

                        let _ = this.update(cx, |app, cx| {
                            app.workshop.active_downloads.remove(&item_id);
                            app.workshop.download_tasks.remove(&item_id);
                            app.info_notice =
                                Some(format!("Downloaded '{title}' — ready to apply."));
                            app.reload_catalog_view(cx);
                            cx.notify();
                        });

                        if auto_apply && let Some(entry) = entry {
                            let _ = window_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |app, cx| {
                                    app.apply_catalog_item(&entry, false, window, cx);
                                });
                            });
                        }
                        break;
                    }
                    DownloadUiEvent::Error(msg) => {
                        let _ = this.update(cx, |app, cx| {
                            app.workshop.active_downloads.remove(&item_id);
                            app.workshop.download_tasks.remove(&item_id);
                            app.info_notice = Some(msg);
                            cx.notify();
                        });
                        break;
                    }
                }
            }
        });
        self.workshop.download_tasks.insert(item_id, task);
        cx.notify();
    }

    pub(crate) fn render_workshop_tab(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.workshop.active_account.is_none() {
            return self.render_steam_auth_panel(cx).into_any_element();
        }
        self.render_workshop_browser(window, cx).into_any_element()
    }

    fn render_steam_auth_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (keyring_color, keyring_label) = match &self.workshop.keyring_status {
            KeyringStatus::Available => (theme::status_ok(), "Secret Service Keyring Ready"),
            KeyringStatus::Locked => (theme::status_warn(), "Secret Service Keyring Locked"),
            KeyringStatus::Unavailable(_) => (theme::status_err(), "No Secret Service Keyring"),
        };

        let qr_section = {
            let mut box_div = div()
                .v_flex()
                .flex_1()
                .gap_3p5()
                .p_5()
                .rounded(px(theme::RADIUS_CARD))
                .border_1()
                .border_color(theme::border_subtle())
                .bg(theme::bg_rail())
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .child(theme::lucide(
                            LucideIcon::QrCode,
                            theme::ICON_MD,
                            theme::accent_cobalt(),
                        ))
                        .child(
                            div()
                                .text_size(px(theme::FONT_TITLE_SM))
                                .font_semibold()
                                .text_color(theme::text_primary())
                                .child("QR Code Sign-In"),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child("Scan with the Steam Mobile App. Your refresh token is stored securely in Linux Secret Service (oo7) — zero plaintext credentials."),
                );

            if let Some(png_path) = &self.workshop.qr_png_path {
                box_div = box_div
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .p_3()
                            .rounded(px(theme::RADIUS_MD))
                            .bg(gpui_kit::white())
                            .child(
                                img(png_path.clone())
                                    .id("steam-qr-image")
                                    .w(px(210.0))
                                    .h(px(210.0))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                VitrailButton::new("refresh-qr", "Refresh QR")
                                    .variant(ButtonVariant::Secondary)
                                    .icon(LucideIcon::RefreshCw)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_qr_login(cx);
                                    })),
                            )
                            .child(
                                VitrailButton::new("cancel-qr", "Cancel")
                                    .variant(ButtonVariant::Ghost)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_pending_auth(cx);
                                    })),
                            ),
                    );
            } else {
                box_div = box_div.child(
                    VitrailButton::new(
                        "start-qr-login",
                        if self.workshop.auth_busy {
                            "Connecting..."
                        } else {
                            "Sign in with QR Code"
                        },
                    )
                    .variant(ButtonVariant::Primary)
                    .icon(LucideIcon::QrCode)
                    .disabled(self.workshop.auth_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_qr_login(cx);
                    })),
                );
            }

            if let Some(first_local) = self.workshop.local_users.first().cloned() {
                let acc_name = first_local.account_name.clone();
                let btn_label = format!("Import @{} from Steam", first_local.account_name);
                box_div = box_div.child(
                    div()
                        .pt_3()
                        .border_t_1()
                        .border_color(theme::border_subtle())
                        .v_flex()
                        .gap_2()
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(theme::lucide(
                                    LucideIcon::FolderSearch,
                                    theme::ICON_XS,
                                    theme::text_muted(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(theme::FONT_CAPTION))
                                        .text_color(theme::text_muted())
                                        .child(format!(
                                            "Local Linux Steam detected (@{})",
                                            first_local.account_name
                                        )),
                                ),
                        )
                        .child(
                            VitrailButton::new("import-local-steam", btn_label)
                                .variant(ButtonVariant::Secondary)
                                .icon(LucideIcon::FolderSearch)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_local_steam_import(Some(acc_name.clone()), cx);
                                })),
                        ),
                );
            }

            box_div
        };

        let creds_section = {
            let mut box_div = div()
                .v_flex()
                .flex_1()
                .gap_3p5()
                .p_5()
                .rounded(px(theme::RADIUS_CARD))
                .border_1()
                .border_color(theme::border_subtle())
                .bg(theme::bg_rail())
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .child(theme::lucide(
                            LucideIcon::KeyRound,
                            theme::ICON_MD,
                            theme::accent_gold(),
                        ))
                        .child(
                            div()
                                .text_size(px(theme::FONT_TITLE_SM))
                                .font_semibold()
                                .text_color(theme::text_primary())
                                .child("Account + Password & Steam Guard"),
                        ),
                )
                .child(
                    div()
                        .px_2p5()
                        .py_1()
                        .rounded(px(theme::RADIUS_MD))
                        .bg(theme::bg_input())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(Input::new(&self.workshop.steam_user_input).appearance(false)),
                )
                .child(
                    div()
                        .px_2p5()
                        .py_1()
                        .rounded(px(theme::RADIUS_MD))
                        .bg(theme::bg_input())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(
                            Input::new(&self.workshop.steam_pass_input)
                                .mask_toggle()
                                .appearance(false),
                        ),
                );

            if let Some(kind) = self.workshop.guard_kind {
                box_div = box_div
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme::text_primary())
                            .child(format!("2FA Required: {}", kind.label())),
                    )
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .rounded(px(theme::RADIUS_MD))
                            .bg(theme::bg_input())
                            .border_1()
                            .border_color(theme::border_strong())
                            .child(Input::new(&self.workshop.steam_guard_input).appearance(false)),
                    )
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                VitrailButton::new("submit-guard-code", "Verify Code")
                                    .variant(ButtonVariant::Primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_steam_guard_code(cx);
                                    })),
                            )
                            .child(
                                VitrailButton::new("cancel-guard", "Cancel")
                                    .variant(ButtonVariant::Ghost)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_pending_auth(cx);
                                    })),
                            ),
                    );
            } else if self.workshop.waiting_mobile_confirm {
                box_div = box_div.child(
                    div()
                        .h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .child("Approve sign-in in your Steam Mobile App..."),
                        )
                        .child(
                            VitrailButton::new("cancel-mobile-confirm", "Cancel")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Sm)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_pending_auth(cx);
                                })),
                        ),
                );
            } else {
                box_div = box_div.child(
                    VitrailButton::new(
                        "submit-creds-login",
                        if self.workshop.auth_busy {
                            "Signing in..."
                        } else {
                            "Sign in with Password"
                        },
                    )
                    .variant(ButtonVariant::Primary)
                    .icon(LucideIcon::KeyRound)
                    .disabled(self.workshop.auth_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_credentials_login(cx);
                    })),
                );
            }

            box_div
        };

        div()
            .v_flex()
            .flex_1()
            .max_w(px(860.0))
            .gap_4()
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_lg()
                                    .font_semibold()
                                    .text_color(theme::text_primary())
                                    .child("Steam Workshop"),
                            )
                            .child(div().text_xs().text_color(theme::text_secondary()).child(
                                "Browse and download wallpapers directly from AppID 431960.",
                            )),
                    )
                    .child(primitives::status_indicator(keyring_color, keyring_label)),
            )
            .when_some(self.workshop.auth_notice.clone(), |d, note| {
                d.child(primitives::notice_banner(
                    NoticeTone::Info,
                    note,
                    Vec::new(),
                    None,
                    None,
                ))
            })
            .child(
                div()
                    .h_flex()
                    .gap_4()
                    .child(qr_section)
                    .child(creds_section),
            )
    }

    fn render_workshop_browser(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let has_ws_inspector = self.workshop.selected_workshop_id.is_some();
        let (cols, card_h) = self.compute_grid_geometry(window, has_ws_inspector);
        let account_name = self
            .workshop
            .active_account
            .as_ref()
            .map(|a| a.account_name.clone())
            .unwrap_or_else(|| "Steam".into());

        let search_box = div()
            .h_flex()
            .items_center()
            .gap_2()
            .flex_1()
            .min_w(px(220.0))
            .h(px(36.0))
            .px_3()
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::bg_input())
            .border_1()
            .border_color(theme::border_subtle())
            .child(theme::lucide(LucideIcon::Search, 14.0, theme::text_muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.workshop.workshop_search_input).appearance(false)),
            )
            .child(
                VitrailButton::new("ws-search-go", "Search")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Sm)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                    })),
            );

        let account_controls = div()
            .h_flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::bg_elevated())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(primitives::status_indicator(
                        theme::status_ok(),
                        format!("@{account_name}"),
                    )),
            )
            .child(
                IconButton::new("ws-refresh", LucideIcon::RefreshCw, "Refresh Workshop")
                    .size(30.0, theme::ICON_SM)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_workshop_query(cx);
                    })),
            )
            .child(
                IconButton::new("ws-logout", LucideIcon::LogOut, "Sign out of Steam")
                    .size(30.0, theme::ICON_SM)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.logout_steam(cx);
                    })),
            );

        let sort_pills = [
            WorkshopSortOrder::PopularTrend,
            WorkshopSortOrder::TopRated,
            WorkshopSortOrder::MostRecent,
            WorkshopSortOrder::MostSubscribed,
        ]
        .into_iter()
        .fold(div().h_flex().items_center().gap_1(), |row, sort_kind| {
            let active = !self.workshop.subscribed_only && self.workshop.sort == sort_kind;
            row.child(
                div()
                    .id(SharedString::from(format!(
                        "ws-sort-{}",
                        sort_kind.display_name()
                    )))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .text_xs()
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .font_medium()
                            .text_color(theme::text_primary())
                    })
                    .when(!active, |d| {
                        d.text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.workshop.subscribed_only = false;
                        this.workshop.sort = sort_kind;
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                    }))
                    .child(sort_kind.display_name()),
            )
        })
        .child(
            div()
                .id("ws-toggle-subs")
                .h(px(28.0))
                .px_2p5()
                .rounded(px(theme::RADIUS_SM))
                .flex()
                .items_center()
                .text_xs()
                .cursor_pointer()
                .when(self.workshop.subscribed_only, |d| {
                    d.bg(theme::bg_elevated())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .font_medium()
                        .text_color(theme::text_primary())
                })
                .when(!self.workshop.subscribed_only, |d| {
                    d.text_color(theme::text_secondary())
                        .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.workshop.subscribed_only = !this.workshop.subscribed_only;
                    this.workshop.page = 1;
                    this.trigger_workshop_query(cx);
                }))
                .child("Subscriptions"),
        );

        let type_pills = [
            (None, "All"),
            (Some("Scene"), "Scenes"),
            (Some("Video"), "Videos"),
        ]
        .into_iter()
        .fold(
            div().h_flex().items_center().gap_1(),
            |row, (tag_opt, label)| {
                let active = self.workshop.type_tag == tag_opt;
                row.child(
                    div()
                        .id(SharedString::from(format!("ws-type-{label}")))
                        .h(px(28.0))
                        .px_2p5()
                        .rounded(px(theme::RADIUS_SM))
                        .flex()
                        .items_center()
                        .text_xs()
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(theme::bg_elevated())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .font_medium()
                                .text_color(theme::text_primary())
                        })
                        .when(!active, |d| {
                            d.text_color(theme::text_secondary()).hover(|s| {
                                s.bg(theme::bg_hover()).text_color(theme::text_primary())
                            })
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workshop.type_tag = tag_opt;
                            this.workshop.page = 1;
                            this.trigger_workshop_query(cx);
                        }))
                        .child(label),
                )
            },
        );

        let top_row = div()
            .h_flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(search_box)
            .child(account_controls);

        let ws_facet_count = self.workshop.selected_tags.len()
            + usize::from(self.workshop.age_rating != AgeRatingFilter::Everyone);
        let ws_filters_label = if ws_facet_count > 0 {
            format!("Filters ({ws_facet_count})")
        } else {
            "Filters".to_string()
        };

        let filters_row = div()
            .h_flex()
            .items_center()
            .justify_between()
            .gap_2()
            .flex_wrap()
            .child(sort_pills)
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .child(type_pills)
                    .child(
                        VitrailButton::new("ws-filters-drawer-toggle", ws_filters_label)
                            .variant(if self.workshop.filters_open || ws_facet_count > 0 {
                                ButtonVariant::Accent
                            } else {
                                ButtonVariant::Secondary
                            })
                            .size(ButtonSize::Sm)
                            .icon(LucideIcon::SlidersHorizontal)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workshop.filters_open = !this.workshop.filters_open;
                                cx.notify();
                            })),
                    ),
            );

        let row_count = self.workshop.items.len().div_ceil(cols);
        let view_entity = cx.entity().clone();

        let grid: AnyElement = if self.workshop.loading_items && self.workshop.items.is_empty() {
            primitives::empty_state(
                LucideIcon::LoaderCircle,
                "Querying Steam Workshop 431960...",
                "Fetching items and caching preview thumbnails.",
                Vec::new(),
            )
            .into_any_element()
        } else if row_count == 0 {
            primitives::empty_state(
                LucideIcon::Compass,
                "No Workshop items matched this query",
                "Try a different search query, sort order, or type filter.",
                Vec::new(),
            )
            .into_any_element()
        } else {
            uniform_list("workshop-grid", row_count, move |range, _window, cx| {
                let app = view_entity.read(cx);
                let thumb_cache = app.thumb_cache.clone();
                let items_snapshot = app.workshop.items.clone();
                let preview_paths = app.workshop.preview_paths.clone();
                let active_downloads = app.workshop.active_downloads.clone();
                let selected_wid = app.workshop.selected_workshop_id;
                let installed_by_wid: HashMap<String, CatalogEntry> = app
                    .all_catalog_entries
                    .iter()
                    .filter_map(|e| e.workshop_id.clone().map(|wid| (wid, e.clone())))
                    .collect();

                range
                    .map(|row_idx| {
                        let start = row_idx * cols;
                        let end = (start + cols).min(items_snapshot.len());
                        let mut row_div = div()
                            .h_flex()
                            .w_full()
                            .gap(px(theme::GRID_GAP))
                            .pb(px(theme::GRID_GAP));

                        for item in &items_snapshot[start..end] {
                            let wid_str = item.published_file_id.to_string();
                            let installed_entry = installed_by_wid.get(&wid_str).cloned();
                            let is_installed = installed_entry.is_some();
                            let dl_progress =
                                active_downloads.get(&item.published_file_id).cloned();
                            let dl_pct = dl_progress.as_ref().and_then(|p| p.percent);

                            let preview_el: AnyElement =
                                if let Some(path) = preview_paths.get(&item.published_file_id) {
                                    img(path.clone())
                                        .image_cache(&thumb_cache)
                                        .id(SharedString::from(format!("ws-thumb-{wid_str}")))
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element()
                                } else {
                                    div()
                                        .size_full()
                                        .bg(theme::bg_elevated())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(theme::lucide(
                                            LucideIcon::Image,
                                            20.0,
                                            theme::text_muted(),
                                        ))
                                        .into_any_element()
                                };

                            let actions: AnyElement = if let Some(prog) = dl_progress {
                                let pct_txt =
                                    prog.percent.map(|p| format!("{p}% · ")).unwrap_or_default();
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(theme::RADIUS_XS))
                                    .bg(theme::bg_elevated())
                                    .border_1()
                                    .border_color(theme::border_strong())
                                    .text_size(px(10.0))
                                    .text_color(theme::status_warn())
                                    .child(format!("{pct_txt}{}", prog.status))
                                    .into_any_element()
                            } else if let Some(entry) = installed_entry {
                                let view_apply = view_entity.clone();
                                div()
                                    .id(SharedString::from(format!("ws-apply-{wid_str}")))
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(theme::RADIUS_XS))
                                    .bg(theme::cta_primary_bg())
                                    .text_size(px(10.0))
                                    .font_semibold()
                                    .text_color(theme::cta_primary_text())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::cta_primary_hover()))
                                    .on_click(move |_, window, cx| {
                                        view_apply.update(cx, |this, cx| {
                                            this.apply_catalog_item(&entry, false, window, cx);
                                        });
                                    })
                                    .child("APPLY")
                                    .into_any_element()
                            } else {
                                let view_dl = view_entity.clone();
                                let view_dl_apply = view_entity.clone();
                                let item_dl = item.clone();
                                let item_dl_apply = item.clone();
                                div()
                                    .h_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("ws-dl-{wid_str}")))
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .rounded(px(theme::RADIUS_XS))
                                            .bg(theme::bg_elevated())
                                            .border_1()
                                            .border_color(theme::border_subtle())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(|s| {
                                                s.bg(theme::bg_hover())
                                                    .border_color(theme::border_strong())
                                            })
                                            .on_click(move |_, window, cx| {
                                                view_dl.update(cx, |this, cx| {
                                                    this.start_workshop_download(
                                                        item_dl.clone(),
                                                        false,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child(theme::lucide(
                                                LucideIcon::Download,
                                                11.0,
                                                theme::text_primary(),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "ws-dl-apply-{wid_str}"
                                            )))
                                            .h(px(22.0))
                                            .px_2()
                                            .rounded(px(theme::RADIUS_XS))
                                            .bg(theme::cta_primary_bg())
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.0))
                                            .font_semibold()
                                            .text_color(theme::cta_primary_text())
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme::cta_primary_hover()))
                                            .on_click(move |_, window, cx| {
                                                view_dl_apply.update(cx, |this, cx| {
                                                    this.start_workshop_download(
                                                        item_dl_apply.clone(),
                                                        true,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child("GET"),
                                    )
                                    .into_any_element()
                            };

                            let thumb_h = (card_h - theme::CARD_FOOTER_HEIGHT).max(80.0);
                            let is_ws_selected = selected_wid == Some(item.published_file_id);
                            let select_wid = item.published_file_id;
                            let view_select = view_entity.clone();
                            let card_mono = theme::mono_font(cx);
                            let ws_meta = format!(
                                "{} · {}",
                                primitives::media_label_upper(item.inferred_type),
                                format_size(item.file_size_bytes)
                            );
                            let card = div()
                                .id(SharedString::from(format!("ws-card-{wid_str}")))
                                .relative()
                                .v_flex()
                                .flex_1()
                                .min_w_0()
                                .h(px(card_h))
                                .rounded(px(theme::RADIUS_CARD))
                                .overflow_hidden()
                                .bg(theme::bg_card_footer())
                                .border_1()
                                .border_color(if is_ws_selected {
                                    theme::accent_cobalt()
                                } else {
                                    theme::border_subtle()
                                })
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    view_select.update(cx, |this, cx| {
                                        this.workshop.selected_workshop_id = Some(select_wid);
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .h(px(thumb_h))
                                        .overflow_hidden()
                                        .bg(theme::bg_elevated())
                                        .child(preview_el)
                                        .when(is_installed, |d| {
                                            d.child(
                                                div()
                                                    .absolute()
                                                    .top(px(6.0))
                                                    .left(px(6.0))
                                                    .h_flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(theme::RADIUS_XS))
                                                    .bg(theme::pill_frosted_bg())
                                                    .border_1()
                                                    .border_color(theme::tint_border(
                                                        theme::accent_cobalt(),
                                                    ))
                                                    .child(theme::lucide(
                                                        LucideIcon::Check,
                                                        10.0,
                                                        theme::accent_cobalt(),
                                                    ))
                                                    .child(
                                                        div()
                                                            .font_family(card_mono.clone())
                                                            .text_size(px(9.5))
                                                            .font_medium()
                                                            .text_color(theme::text_primary())
                                                            .child("INSTALLED"),
                                                    ),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .v_flex()
                                        .w_full()
                                        .h(px(theme::CARD_FOOTER_HEIGHT))
                                        .justify_center()
                                        .px_2p5()
                                        .gap_0p5()
                                        .bg(theme::bg_card_footer())
                                        .border_t_1()
                                        .border_color(theme::border_subtle())
                                        .child(
                                            div()
                                                .text_size(px(theme::FONT_BODY_SM))
                                                .font_medium()
                                                .text_color(theme::text_primary())
                                                .truncate()
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .h_flex()
                                                .justify_between()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .font_family(card_mono)
                                                        .text_size(px(10.5))
                                                        .text_color(theme::text_muted())
                                                        .truncate()
                                                        .child(ws_meta),
                                                )
                                                .child(actions),
                                        ),
                                )
                                .when_some(dl_pct, |d, pct| {
                                    let ratio = (pct as f32 / 100.0).clamp(0.0, 1.0);
                                    d.child(
                                        div()
                                            .absolute()
                                            .bottom_0()
                                            .left_0()
                                            .right_0()
                                            .h(px(3.0))
                                            .bg(theme::bg_canvas())
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(ratio))
                                                    .bg(theme::accent_cobalt()),
                                            ),
                                    )
                                });

                            row_div = row_div.child(card);
                        }

                        for _ in (end - start)..cols {
                            row_div = row_div.child(div().flex_1().min_w_0());
                        }
                        row_div
                    })
                    .collect()
            })
            .track_scroll(&self.workshop.workshop_scroll)
            .flex_1()
            .into_any_element()
        };

        let cur_page = self.workshop.page.max(1);
        let total = self.workshop.total;
        let total_pages = total.max(1).div_ceil(24).max(cur_page);
        let has_next = (cur_page * 24) < total || self.workshop.items.len() >= 24;
        let range_start = if self.workshop.items.is_empty() {
            0
        } else {
            (cur_page - 1) * 24 + 1
        };
        let range_end = if self.workshop.items.is_empty() {
            0
        } else {
            range_start + self.workshop.items.len() as u32 - 1
        };

        let page_buttons = build_page_window(cur_page, total_pages).into_iter().fold(
            div().h_flex().items_center().gap_1(),
            |row, slot| match slot {
                None => row.child(
                    div()
                        .px_1()
                        .text_size(px(theme::FONT_CAPTION))
                        .text_color(theme::text_muted())
                        .child("..."),
                ),
                Some(p) => {
                    let is_cur = p == cur_page;
                    row.child(
                        div()
                            .id(SharedString::from(format!("ws-page-{p}")))
                            .min_w(px(28.0))
                            .h(px(28.0))
                            .px_2()
                            .rounded(px(theme::RADIUS_SM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(theme::FONT_CAPTION))
                            .cursor_pointer()
                            .when(is_cur, |d| {
                                d.bg(theme::cta_primary_bg())
                                    .font_semibold()
                                    .text_color(theme::cta_primary_text())
                            })
                            .when(!is_cur, |d| {
                                d.bg(theme::bg_elevated())
                                    .border_1()
                                    .border_color(theme::border_subtle())
                                    .text_color(theme::text_secondary())
                                    .hover(|s| {
                                        s.bg(theme::bg_hover()).text_color(theme::text_primary())
                                    })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.workshop.page != p {
                                    this.workshop.page = p;
                                    this.trigger_workshop_query(cx);
                                }
                            }))
                            .child(p.to_string()),
                    )
                }
            },
        );

        let pagination = div()
            .h_flex()
            .justify_between()
            .items_center()
            .gap_3()
            .pt_1()
            .child(
                div()
                    .text_size(px(theme::FONT_CAPTION))
                    .text_color(theme::text_muted())
                    .child(format!("Showing {range_start}-{range_end} of {total}")),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        IconButton::new("ws-prev-page", LucideIcon::ChevronLeft, "Previous page")
                            .size(28.0, theme::ICON_SM)
                            .disabled(cur_page <= 1)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.workshop.page > 1 {
                                    this.workshop.page -= 1;
                                    this.trigger_workshop_query(cx);
                                }
                            })),
                    )
                    .child(page_buttons)
                    .child(
                        IconButton::new("ws-next-page", LucideIcon::ChevronRight, "Next page")
                            .size(28.0, theme::ICON_SM)
                            .disabled(!has_next)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if has_next {
                                    this.workshop.page += 1;
                                    this.trigger_workshop_query(cx);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(theme::FONT_CAPTION))
                            .text_color(theme::text_muted())
                            .child("Go to"),
                    )
                    .child(
                        div()
                            .w(px(56.0))
                            .h(px(28.0))
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(px(theme::RADIUS_SM))
                            .bg(theme::bg_input())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .child(
                                Input::new(&self.workshop.page_jump_input)
                                    .small()
                                    .appearance(false),
                            ),
                    )
                    .child(
                        VitrailButton::new("ws-page-go", "Go")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.jump_to_workshop_page(cx);
                            })),
                    ),
            );

        let ws_filter_drawer = self.workshop.filters_open.then(|| {
            let e1 = cx.entity().clone();
            let e2 = cx.entity().clone();
            let e3 = cx.entity().clone();
            render_filter_drawer(
                "ws",
                &self.workshop.selected_tags,
                self.workshop.age_rating,
                None,
                Rc::new(move |tag, _, cx| {
                    e1.update(cx, |this, cx| {
                        if let Some(pos) =
                            this.workshop.selected_tags.iter().position(|t| t == &tag)
                        {
                            this.workshop.selected_tags.remove(pos);
                        } else {
                            this.workshop.selected_tags.push(tag);
                        }
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                        cx.notify();
                    });
                }),
                Rc::new(move |rating, _, cx| {
                    e2.update(cx, |this, cx| {
                        this.workshop.age_rating = rating;
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                        cx.notify();
                    });
                }),
                Rc::new(move |_, _, cx| {
                    e3.update(cx, |this, cx| {
                        this.workshop.selected_tags.clear();
                        this.workshop.age_rating = AgeRatingFilter::Everyone;
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                        cx.notify();
                    });
                }),
            )
        });

        let ws_active_chips = render_active_filter_chips(
            "ws",
            &self.workshop.selected_tags,
            self.workshop.age_rating,
            Rc::new({
                let e = cx.entity().clone();
                move |tag, _, cx| {
                    e.update(cx, |this, cx| {
                        this.workshop.selected_tags.retain(|t| t != &tag);
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                        cx.notify();
                    });
                }
            }),
            Rc::new({
                let e = cx.entity().clone();
                move |_, _, cx| {
                    e.update(cx, |this, cx| {
                        this.workshop.age_rating = AgeRatingFilter::All;
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                        cx.notify();
                    });
                }
            }),
            Rc::new({
                let e = cx.entity().clone();
                move |_, _, cx| {
                    e.update(cx, |this, cx| {
                        this.workshop.selected_tags.clear();
                        this.workshop.age_rating = AgeRatingFilter::Everyone;
                        this.workshop.page = 1;
                        this.trigger_workshop_query(cx);
                        cx.notify();
                    });
                }
            }),
        );

        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(top_row)
            .child(filters_row)
            .when_some(ws_filter_drawer, |d, drawer| d.child(drawer))
            .when_some(ws_active_chips, |d, chips| d.child(chips))
            .when_some(self.workshop.query_error.clone(), |d, err| {
                d.child(primitives::notice_banner(
                    NoticeTone::Error,
                    format!("Workshop query error: {err}"),
                    Vec::new(),
                    None,
                    None,
                ))
            })
            .when_some(self.info_notice.clone(), |d, note| {
                d.child(primitives::notice_banner(
                    NoticeTone::Info,
                    note,
                    Vec::new(),
                    None,
                    None,
                ))
            })
            .child(grid)
            .child(pagination)
    }
}

fn build_page_window(cur: u32, total: u32) -> Vec<Option<u32>> {
    let total = total.max(1);
    if total <= 7 {
        return (1..=total).map(Some).collect();
    }
    let mut pages = vec![1];
    let left = cur.saturating_sub(1).max(2);
    let right = (cur + 1).min(total - 1);
    if left > 2 {
        pages.push(0); // sentinel for ellipsis
    }
    for p in left..=right {
        pages.push(p);
    }
    if right < total - 1 {
        pages.push(0);
    }
    pages.push(total);
    pages
        .into_iter()
        .map(|p| if p == 0 { None } else { Some(p) })
        .collect()
}
