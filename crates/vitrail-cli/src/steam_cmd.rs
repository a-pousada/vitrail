use anyhow::{Context, Result, bail};
use clap::Subcommand;
use std::collections::BTreeMap;
use std::io::{self, BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use vitrail_catalog::Catalog;
use vitrail_proto::{
    OutputAssignment, OutputTarget, Request, Response, VideoFitMode, WallpaperSpec, send_request,
};
use vitrail_steam::WorkshopWallpaperType;
use vitrail_steam::auth::{
    CredentialsStep, begin_credentials_login, begin_qr_login, connect_with_saved_token,
    import_local_steam_login, render_qr_terminal_utf8,
};
use vitrail_steam::keyring_store::{KeyringStatus, KeyringStore};
use vitrail_steam::runtime::block_on;
use vitrail_steam::workshop::{WorkshopDownloadProgress, WorkshopQuery, WorkshopSortOrder};

#[derive(Debug, Subcommand)]
pub enum SteamCommand {
    /// Show Linux Secret Service keyring state, active Steam account, and local Steam users.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Sign in to Steam natively (QR code by default, credentials + Steam Guard, or local import).
    Login {
        /// Sign in using a Steam Mobile App QR code (default when --account is omitted).
        #[arg(long)]
        qr: bool,
        /// Import cached token from a local Linux Steam client installation into system keyring.
        #[arg(long)]
        import_local: bool,
        /// Steam account name for credentials + Steam Guard login (or account override for --import-local).
        #[arg(long)]
        account: Option<String>,
        /// Read password from stdin instead of prompting interactively on /dev/tty.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Remove the saved Steam refresh token from the system keyring.
    Logout {
        #[arg(long)]
        account: Option<String>,
    },
    /// Browse or search Wallpaper Engine (431960) Steam Workshop items.
    Search {
        /// Optional search keywords.
        query: Option<String>,
        /// Sort order: trend, top, recent, subscriptions, relevance.
        #[arg(long, default_value = "trend")]
        sort: String,
        /// Filter by type tag: all, video, scene, web.
        #[arg(long, default_value = "all")]
        r#type: String,
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[arg(long, default_value_t = 20)]
        per_page: u32,
        /// List the signed-in account's subscribed Wallpaper Engine items instead of global search.
        #[arg(long)]
        subscribed: bool,
        /// Include items tagged Mature.
        #[arg(long)]
        show_mature: bool,
        #[arg(long)]
        json: bool,
    },
    /// Fetch remote metadata for a single Workshop item (delivery mode, size, tags, hcontent/file_url).
    Info {
        item_id: u64,
        #[arg(long)]
        json: bool,
    },
    /// Download a Wallpaper Engine Workshop item (SteamPipe hcontent_file + legacy file_url fallback).
    Download {
        item_id: u64,
        /// Optional custom output root (defaults to ~/.local/share/vitrail/workshop/content/431960).
        #[arg(long)]
        output: Option<PathBuf>,
        /// Also subscribe to the item on Steam Workshop.
        #[arg(long)]
        subscribe: bool,
        /// Immediately apply the downloaded wallpaper to the running vitraild daemon.
        #[arg(long)]
        apply: bool,
        /// Target monitor when --apply is set (`all` or output name like `DP-3`).
        #[arg(long, default_value = "all")]
        monitor: String,
        #[arg(long, default_value = "cover")]
        fit: VideoFitMode,
    },
    /// Subscribe to a Wallpaper Engine Workshop item on Steam.
    Subscribe { item_id: u64 },
    /// Unsubscribe from a Wallpaper Engine Workshop item on Steam.
    Unsubscribe { item_id: u64 },
}

pub fn handle_steam_command(action: SteamCommand, socket: &Path) -> Result<()> {
    let store = KeyringStore::default();
    match action {
        SteamCommand::Status { json } => {
            let report = block_on(store.status_report());
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let kr_label = match &report.keyring {
                    KeyringStatus::Available => "Secret Service (unlocked)".to_string(),
                    KeyringStatus::Locked => "Secret Service (locked)".to_string(),
                    KeyringStatus::Unavailable(e) => format!("Unavailable ({e})"),
                };
                println!("Keyring: {kr_label}");
                match &report.active_account {
                    Some(acc) => {
                        let sid = acc
                            .steam_id
                            .map(|id| id.to_string())
                            .unwrap_or_else(|| "unknown".to_string());
                        println!("Active account: {} (SteamID64={sid})", acc.account_name);
                    }
                    None => println!("Active account: (not signed in)"),
                }
                println!(
                    "Managed Workshop dir: {}",
                    report.managed_workshop_dir.display()
                );
                if !report.local_steam_users.is_empty() {
                    println!("Local Steam users (loginusers.vdf):");
                    for u in &report.local_steam_users {
                        let marker = if u.most_recent { " [most recent]" } else { "" };
                        println!(
                            "  - {} ({}, SteamID64={}){marker}",
                            u.account_name, u.persona_name, u.steam_id
                        );
                    }
                }
            }
        }
        SteamCommand::Login {
            qr,
            import_local,
            account,
            password_stdin,
        } => {
            if import_local {
                let (_, saved) = block_on(import_local_steam_login(&store, account.as_deref()))?;
                println!(
                    "Imported Steam session for '{}' into system keyring.",
                    saved.account_name
                );
                return Ok(());
            }

            if let Some(acc) = account.filter(|_| !qr) {
                let password = if password_stdin {
                    read_line_from_stdin()?
                } else {
                    prompt_password(&format!("Steam password for '{acc}': "))?
                };
                let step = block_on(begin_credentials_login(&acc, &password, &store))?;
                match step {
                    CredentialsStep::LoggedIn(_, saved) => {
                        println!(
                            "Signed in as '{}' and stored refresh token in system keyring.",
                            saved.account_name
                        );
                    }
                    CredentialsStep::NeedsMobileConfirmation(mobile) => {
                        println!(
                            "Waiting for Steam Mobile App sign-in confirmation for '{acc}'..."
                        );
                        let (_, saved) = block_on(mobile.wait_and_save(&store))?;
                        println!(
                            "Signed in as '{}' and stored refresh token in system keyring.",
                            saved.account_name
                        );
                    }
                    CredentialsStep::NeedsGuardCode { kind, challenge } => {
                        let mut current = Some(challenge);
                        while let Some(ch) = current.take() {
                            let code = prompt_line(&format!("{}: ", kind.label()))?;
                            match block_on(ch.submit_code(&code, &store)) {
                                Ok((_, saved)) => {
                                    println!(
                                        "Signed in as '{}' and stored refresh token in system keyring.",
                                        saved.account_name
                                    );
                                    break;
                                }
                                Err(err_box) => match *err_box {
                                    (Some(retry_ch), err) => {
                                        eprintln!("{err}");
                                        current = Some(retry_ch);
                                    }
                                    (None, err) => return Err(err),
                                },
                            }
                        }
                    }
                }
            } else {
                let pending = block_on(begin_qr_login(None))?;
                let qr_art = render_qr_terminal_utf8(pending.challenge_url())?;
                println!("{qr_art}");
                println!("Scan with the Steam Mobile App to sign in to Vitrail.");
                println!("Challenge URL: {}", pending.challenge_url());
                println!("Waiting for approval...");
                let (_, saved) = block_on(pending.wait_and_save(&store))?;
                println!(
                    "Signed in as '{}' and stored refresh token in system keyring.",
                    saved.account_name
                );
            }
        }
        SteamCommand::Logout { account } => {
            block_on(store.logout(account.as_deref()))?;
            println!("Cleared saved Steam session from system keyring.");
        }
        SteamCommand::Search {
            query,
            sort,
            r#type,
            page,
            per_page,
            subscribed,
            show_mature,
            json,
        } => {
            let sort_order = WorkshopSortOrder::parse_cli(&sort)?;
            let mut required_tags = Vec::new();
            match r#type.trim().to_ascii_lowercase().as_str() {
                "" | "all" => {}
                "video" => required_tags.push("Video".to_string()),
                "scene" => required_tags.push("Scene".to_string()),
                "web" => required_tags.push("Web".to_string()),
                other => bail!("unknown --type '{other}' (expected: all, video, scene, web)"),
            }
            let excluded_tags = if show_mature {
                Vec::new()
            } else {
                vec!["Mature".to_string()]
            };

            let q = WorkshopQuery {
                search_text: query.unwrap_or_default(),
                sort: sort_order,
                required_tags,
                excluded_tags,
                page,
                per_page,
                subscribed_only: subscribed,
            };

            let result = block_on(async {
                let session = connect_with_saved_token(&store).await?;
                session.query_workshop(&q).await
            })?;

            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "Workshop 431960 page {} ({} shown / {} total):",
                    result.page,
                    result.items.len(),
                    result.total
                );
                for it in &result.items {
                    let mb = it.file_size_bytes as f64 / (1024.0 * 1024.0);
                    println!(
                        "  {:>10}  [{:<5}]  {:>6.1} MB  [{:<10}]  {} (subs={})",
                        it.published_file_id,
                        it.inferred_type.as_str(),
                        mb,
                        it.delivery.short_label(),
                        it.title,
                        it.subscriptions
                    );
                }
            }
        }
        SteamCommand::Info { item_id, json } => {
            let item = block_on(async {
                let session = connect_with_saved_token(&store).await?;
                session.get_item_details(item_id).await
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&item)?);
            } else {
                let mb = item.file_size_bytes as f64 / (1024.0 * 1024.0);
                println!("ID: {}", item.published_file_id);
                println!("Title: {}", item.title);
                println!("Type: {}", item.inferred_type);
                println!("Size: {mb:.2} MB ({} bytes)", item.file_size_bytes);
                println!("Delivery: {:?}", item.delivery);
                println!("Tags: {}", item.tags.join(", "));
                println!("Subscriptions: {}", item.subscriptions);
            }
        }
        SteamCommand::Download {
            item_id,
            output,
            subscribe,
            apply,
            monitor,
            fit,
        } => {
            let outcome = block_on(async {
                let session = connect_with_saved_token(&store).await?;
                if subscribe {
                    let _ = session.subscribe_item(item_id).await;
                }
                let mut last_pct = 101u64;
                session
                    .download_workshop_item(item_id, output.as_deref(), move |prog| match prog {
                        WorkshopDownloadProgress::FetchingMetadata => {
                            eprintln!("Fetching metadata for Workshop #{item_id}...");
                        }
                        WorkshopDownloadProgress::ConnectingCdn => {
                            eprintln!("Connecting to Steam CDN...");
                        }
                        WorkshopDownloadProgress::Downloading {
                            bytes_done,
                            bytes_total,
                            files_done,
                            files_total,
                        } => {
                            let pct = bytes_done
                                .saturating_mul(100)
                                .checked_div(bytes_total)
                                .map(|v| v.min(100))
                                .unwrap_or(0);
                            if pct != last_pct && (pct % 10 == 0 || pct == 100) {
                                last_pct = pct;
                                eprintln!(
                                    "  {pct:>3}% ({:.1} / {:.1} MB, files {files_done}/{files_total})",
                                    bytes_done as f64 / (1024.0 * 1024.0),
                                    bytes_total as f64 / (1024.0 * 1024.0)
                                );
                            }
                        }
                        WorkshopDownloadProgress::Extracting => {
                            eprintln!("Extracting archive...");
                        }
                        WorkshopDownloadProgress::Indexing
                        | WorkshopDownloadProgress::Completed { .. } => {}
                    })
                    .await
            })?;

            let mut catalog = Catalog::open_default()?;
            let entry = catalog.upsert_workshop_dir(&outcome.install_dir)?;

            println!(
                "Downloaded '{}' (#{}) via {} -> {} ({} files, {:.2} MB)",
                outcome.item.title,
                outcome.item.published_file_id,
                outcome.delivery_used.short_label(),
                outcome.install_dir.display(),
                outcome.files_written,
                outcome.bytes_downloaded as f64 / (1024.0 * 1024.0),
            );

            if apply {
                let Some(entry) = entry else {
                    bail!(
                        "downloaded item at {} has no parseable project.json to apply",
                        outcome.install_dir.display()
                    );
                };
                let wallpaper = match entry.wallpaper_type {
                    WorkshopWallpaperType::Video => WallpaperSpec::Video {
                        path: entry.entry_path,
                        fit,
                        align_x: 0.5,
                        align_y: 0.5,
                        speed: 1.0,
                        muted: true,
                        volume: 0.7,
                    },
                    WorkshopWallpaperType::Scene => WallpaperSpec::Scene {
                        path: entry.root_dir,
                        fit,
                        align_x: 0.5,
                        align_y: 0.5,
                        properties: BTreeMap::new(),
                        muted: false,
                        volume: 1.0,
                    },
                    WorkshopWallpaperType::Web => {
                        let entry_html = entry
                            .entry_path
                            .strip_prefix(&entry.root_dir)
                            .map(PathBuf::from)
                            .unwrap_or_else(|_| entry.entry_path.clone());
                        WallpaperSpec::Web {
                            path: entry.root_dir,
                            entry_html,
                            fit,
                            properties: BTreeMap::new(),
                            muted: false,
                            volume: 1.0,
                        }
                    }
                    other => bail!(
                        "downloaded wallpaper '{}' is type '{other}' (only Video, Scene, and Web are supported)",
                        entry.title
                    ),
                };
                let target = if monitor.eq_ignore_ascii_case("all") {
                    OutputTarget::All
                } else {
                    OutputTarget::Output(monitor)
                };
                let assignment = OutputAssignment {
                    wallpaper,
                    render_scale: 1.0,
                    fps_limit: 0,
                    span_region: None,
                    quality_override: None,
                };
                match send_request(
                    socket,
                    &Request::SetOutput {
                        target,
                        assignment,
                        transition: None,
                        prefs: vitrail_proto::SetOutputPrefsOptions::default(),
                    },
                )? {
                    Response::Ack => println!("Applied '{}' to daemon.", entry.title),
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
        }
        SteamCommand::Subscribe { item_id } => {
            block_on(async {
                let session = connect_with_saved_token(&store).await?;
                session.subscribe_item(item_id).await
            })?;
            println!("Subscribed to Workshop #{item_id}.");
        }
        SteamCommand::Unsubscribe { item_id } => {
            block_on(async {
                let session = connect_with_saved_token(&store).await?;
                session.unsubscribe_item(item_id).await
            })?;
            println!("Unsubscribed from Workshop #{item_id}.");
        }
    }
    Ok(())
}

fn read_line_from_stdin() -> Result<String> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn prompt_line(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    read_line_from_stdin()
}

struct EchoGuard;

impl Drop for EchoGuard {
    fn drop(&mut self) {
        let _ = ProcessCommand::new("stty").arg("echo").status();
    }
}

fn prompt_password(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    let disabled = ProcessCommand::new("stty")
        .arg("-echo")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let _guard = disabled.then_some(EchoGuard);
    let pw = read_line_from_stdin().context("reading password")?;
    eprintln!();
    Ok(pw)
}
