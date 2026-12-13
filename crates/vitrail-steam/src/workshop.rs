use crate::auth::AuthenticatedSteam;
use crate::project::{WorkshopWallpaperType, resolve_confined_path};
use crate::vdf::{WALLPAPER_ENGINE_APP_ID_U32, default_managed_workshop_dir};
use anyhow::{Context, Result, bail};
use prost::Message as _;
use serde::{Deserialize, Serialize};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use steamroom::cdn::{CdnClient, CdnServer, CdnServerPool};
use steamroom::depot::manifest::DepotManifest;
use steamroom::depot::{AppId, CellId, DepotId, DepotKey, ManifestId};
use steamroom::generated::{
    CCloudGetFileDetailsRequest, CCloudGetFileDetailsResponse, CPublishedFileGetDetailsRequest,
    CPublishedFileGetDetailsResponse, CPublishedFileGetUserFilesRequest,
    CPublishedFileGetUserFilesResponse, CPublishedFileQueryFilesRequest,
    CPublishedFileQueryFilesResponse, CPublishedFileSubscribeRequest,
    CPublishedFileUnsubscribeRequest, PublishedFileDetails,
};
use steamroom_client::download::{CdnChunkFetcher, DepotJob};
use steamroom_client::event::DownloadEvent;
use tokio::io::AsyncWriteExt as _;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopSortOrder {
    #[default]
    PopularTrend,
    TopRated,
    MostRecent,
    MostSubscribed,
    TextSearch,
}

impl WorkshopSortOrder {
    pub fn as_query_type(self) -> u32 {
        match self {
            Self::PopularTrend => 3,   // k_PublishedFileQueryType_RankedByTrend
            Self::TopRated => 0,       // k_PublishedFileQueryType_RankedByVote
            Self::MostRecent => 1,     // k_PublishedFileQueryType_RankedByPublicationDate
            Self::MostSubscribed => 9, // k_PublishedFileQueryType_RankedByTotalUniqueSubscriptions
            Self::TextSearch => 12,    // k_PublishedFileQueryType_RankedByTextSearch
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::PopularTrend => "Trending",
            Self::TopRated => "Top Rated",
            Self::MostRecent => "Recent",
            Self::MostSubscribed => "Subscribed",
            Self::TextSearch => "Relevance",
        }
    }

    pub fn parse_cli(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "trend" | "trending" | "popular" => Ok(Self::PopularTrend),
            "top" | "vote" | "rated" => Ok(Self::TopRated),
            "recent" | "new" | "newest" => Ok(Self::MostRecent),
            "sub" | "subs" | "subscriptions" | "subscribed" => Ok(Self::MostSubscribed),
            "text" | "relevance" | "search" => Ok(Self::TextSearch),
            other => bail!(
                "unknown sort '{other}' (expected: trend, top, recent, subscriptions, relevance)"
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkshopQuery {
    pub search_text: String,
    pub sort: WorkshopSortOrder,
    pub required_tags: Vec<String>,
    pub excluded_tags: Vec<String>,
    pub page: u32,
    pub per_page: u32,
    pub subscribed_only: bool,
}

impl Default for WorkshopQuery {
    fn default() -> Self {
        Self {
            search_text: String::new(),
            sort: WorkshopSortOrder::PopularTrend,
            required_tags: Vec::new(),
            excluded_tags: vec!["Mature".to_string()],
            page: 1,
            per_page: 24,
            subscribed_only: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum WorkshopDeliveryKind {
    SteamPipeManifest { hcontent_file: u64 },
    LegacyDirectUrl,
    Unavailable,
}

impl WorkshopDeliveryKind {
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::SteamPipeManifest { .. } => "SteamPipe",
            Self::LegacyDirectUrl => "Direct URL",
            Self::Unavailable => "Unavailable",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteWorkshopItem {
    pub published_file_id: u64,
    pub title: String,
    pub short_description: String,
    pub creator_steam_id: u64,
    pub consumer_app_id: u32,
    pub file_size_bytes: u64,
    pub hcontent_file: u64,
    pub file_url: Option<String>,
    pub filename: Option<String>,
    pub preview_url: Option<String>,
    pub tags: Vec<String>,
    pub inferred_type: WorkshopWallpaperType,
    pub delivery: WorkshopDeliveryKind,
    pub score: f32,
    pub subscriptions: u32,
    pub time_updated: u32,
    pub mature_content: bool,
}

impl RemoteWorkshopItem {
    pub fn from_proto(d: &PublishedFileDetails) -> Option<Self> {
        let published_file_id = d.publishedfileid.filter(|&id| id > 0)?;
        let title = d
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Workshop #{published_file_id}"));
        let short_description = d
            .short_description
            .as_deref()
            .or(d.file_description.as_deref())
            .unwrap_or("")
            .trim()
            .to_string();

        let tags: Vec<String> = d
            .tags
            .iter()
            .filter_map(|t| t.tag.as_deref().or(t.display_name.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        let filename = d
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let file_url = d
            .file_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let preview_url = d
            .preview_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let hcontent_file = d.hcontent_file.unwrap_or(0);
        let has_manifest = hcontent_file > 0 && hcontent_file != u64::MAX;
        let delivery = if has_manifest {
            WorkshopDeliveryKind::SteamPipeManifest { hcontent_file }
        } else if file_url.is_some() {
            WorkshopDeliveryKind::LegacyDirectUrl
        } else {
            WorkshopDeliveryKind::Unavailable
        };

        let inferred_type = infer_type_from_tags_or_filename(&tags, filename.as_deref());
        let mature_content = d.maybe_inappropriate_sex.unwrap_or(false)
            || !d.content_descriptorids.is_empty()
            || tags.iter().any(|t| {
                t.eq_ignore_ascii_case("mature") || t.eq_ignore_ascii_case("questionable")
            });

        Some(Self {
            published_file_id,
            title,
            short_description,
            creator_steam_id: d.creator.unwrap_or(0),
            consumer_app_id: d.consumer_appid.unwrap_or(WALLPAPER_ENGINE_APP_ID_U32),
            file_size_bytes: d.file_size.unwrap_or(0),
            hcontent_file,
            file_url,
            filename,
            preview_url,
            tags,
            inferred_type,
            delivery,
            score: d.vote_data.as_ref().and_then(|v| v.score).unwrap_or(0.0),
            subscriptions: d.subscriptions.unwrap_or(0),
            time_updated: d.time_updated.unwrap_or(0),
            mature_content,
        })
    }
}

fn infer_type_from_tags_or_filename(
    tags: &[String],
    filename: Option<&str>,
) -> WorkshopWallpaperType {
    for tag in tags {
        match tag.trim().to_ascii_lowercase().as_str() {
            "scene" => return WorkshopWallpaperType::Scene,
            "video" => return WorkshopWallpaperType::Video,
            "web" => return WorkshopWallpaperType::Web,
            "application" | "app" => return WorkshopWallpaperType::Application,
            _ => {}
        }
    }
    WorkshopWallpaperType::from_type_str(None, filename.unwrap_or(""))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkshopQueryPage {
    pub total: u32,
    pub page: u32,
    pub items: Vec<RemoteWorkshopItem>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone)]
pub enum WorkshopDownloadProgress {
    FetchingMetadata,
    ConnectingCdn,
    Downloading {
        bytes_done: u64,
        bytes_total: u64,
        files_done: u32,
        files_total: u32,
    },
    Extracting,
    Indexing,
    Completed {
        install_dir: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkshopDownloadOutcome {
    pub item: RemoteWorkshopItem,
    pub install_dir: PathBuf,
    pub delivery_used: WorkshopDeliveryKind,
    pub files_written: u64,
    pub bytes_downloaded: u64,
}

impl AuthenticatedSteam {
    /// Queries Wallpaper Engine (`431960`) Steam Workshop items via `PublishedFile.QueryFiles#1`
    /// or the signed-in user's subscriptions via `PublishedFile.GetUserFiles#1`.
    pub async fn query_workshop(&self, query: &WorkshopQuery) -> Result<WorkshopQueryPage> {
        let page = query.page.max(1);
        let per_page = query.per_page.clamp(1, 50);

        if query.subscribed_only {
            let steam_id = self.steam_id.context(
                "signed-in Steam session does not carry a SteamID64 claim; sign in again to list subscriptions",
            )?;
            let req = CPublishedFileGetUserFilesRequest {
                steamid: Some(steam_id),
                appid: Some(WALLPAPER_ENGINE_APP_ID_U32),
                page: Some(page),
                numperpage: Some(per_page),
                r#type: Some("subscribed".to_string()),
                sortmethod: Some("lastupdated".to_string()),
                requiredtags: query.required_tags.clone(),
                excludedtags: query.excluded_tags.clone(),
                return_vote_data: Some(true),
                return_tags: Some(true),
                return_kv_tags: Some(true),
                return_previews: Some(true),
                return_short_description: Some(true),
                return_metadata: Some(true),
                strip_description_bbcode: Some(true),
                ..Default::default()
            };
            let resp = self
                .client
                .call_service_method("PublishedFile.GetUserFiles#1", &req.encode_to_vec())
                .await
                .context("calling PublishedFile.GetUserFiles#1")?;
            let decoded: CPublishedFileGetUserFilesResponse =
                resp.decode().context("decoding GetUserFiles response")?;
            let mut items: Vec<RemoteWorkshopItem> = decoded
                .publishedfiledetails
                .iter()
                .filter_map(RemoteWorkshopItem::from_proto)
                .collect();
            let search_lc = query.search_text.trim().to_ascii_lowercase();
            if !search_lc.is_empty() {
                items.retain(|it| {
                    it.title.to_ascii_lowercase().contains(&search_lc)
                        || it
                            .tags
                            .iter()
                            .any(|t| t.to_ascii_lowercase().contains(&search_lc))
                        || it.published_file_id.to_string().contains(&search_lc)
                });
            }
            return Ok(WorkshopQueryPage {
                total: decoded.total.unwrap_or(items.len() as u32),
                page,
                items,
                next_cursor: None,
            });
        }

        let search_trimmed = query.search_text.trim();
        let query_type =
            if !search_trimmed.is_empty() && query.sort == WorkshopSortOrder::PopularTrend {
                WorkshopSortOrder::TextSearch.as_query_type()
            } else {
                query.sort.as_query_type()
            };
        let days = if query_type == WorkshopSortOrder::PopularTrend.as_query_type() {
            Some(7)
        } else {
            None
        };

        let req = CPublishedFileQueryFilesRequest {
            query_type: Some(query_type),
            page: Some(page),
            numperpage: Some(per_page),
            creator_appid: Some(WALLPAPER_ENGINE_APP_ID_U32),
            appid: Some(WALLPAPER_ENGINE_APP_ID_U32),
            requiredtags: query.required_tags.clone(),
            excludedtags: query.excluded_tags.clone(),
            match_all_tags: Some(true),
            search_text: (!search_trimmed.is_empty()).then(|| search_trimmed.to_string()),
            days,
            return_vote_data: Some(true),
            return_tags: Some(true),
            return_kv_tags: Some(true),
            return_previews: Some(true),
            return_short_description: Some(true),
            return_metadata: Some(true),
            return_details: Some(true),
            strip_description_bbcode: Some(true),
            ..Default::default()
        };

        let resp = self
            .client
            .call_service_method("PublishedFile.QueryFiles#1", &req.encode_to_vec())
            .await
            .context("calling PublishedFile.QueryFiles#1")?;
        let decoded: CPublishedFileQueryFilesResponse =
            resp.decode().context("decoding QueryFiles response")?;

        let items = decoded
            .publishedfiledetails
            .iter()
            .filter_map(RemoteWorkshopItem::from_proto)
            .collect();

        Ok(WorkshopQueryPage {
            total: decoded.total.unwrap_or(0),
            page,
            items,
            next_cursor: decoded.next_cursor.filter(|s| !s.is_empty()),
        })
    }

    /// Fetches full details for a single Steam Workshop item via `PublishedFile.GetDetails#1`.
    pub async fn get_item_details(&self, published_file_id: u64) -> Result<RemoteWorkshopItem> {
        let req = CPublishedFileGetDetailsRequest {
            publishedfileids: vec![published_file_id],
            includetags: Some(true),
            includeadditionalpreviews: Some(true),
            includechildren: Some(true),
            includekvtags: Some(true),
            includevotes: Some(true),
            short_description: Some(false),
            includemetadata: Some(true),
            appid: Some(WALLPAPER_ENGINE_APP_ID_U32),
            strip_description_bbcode: Some(true),
            ..Default::default()
        };
        let resp = self
            .client
            .call_service_method("PublishedFile.GetDetails#1", &req.encode_to_vec())
            .await
            .context("calling PublishedFile.GetDetails#1")?;
        let decoded: CPublishedFileGetDetailsResponse =
            resp.decode().context("decoding GetDetails response")?;
        let detail = decoded
            .publishedfiledetails
            .first()
            .with_context(|| format!("Workshop item {published_file_id} not found"))?;
        RemoteWorkshopItem::from_proto(detail)
            .with_context(|| format!("Workshop item {published_file_id} returned empty details"))
    }

    pub async fn subscribe_item(&self, published_file_id: u64) -> Result<()> {
        let req = CPublishedFileSubscribeRequest {
            publishedfileid: Some(published_file_id),
            list_type: Some(1),
            appid: Some(WALLPAPER_ENGINE_APP_ID_U32 as i32),
            notify_client: Some(false),
            include_dependencies: Some(false),
        };
        self.client
            .call_service_method("PublishedFile.Subscribe#1", &req.encode_to_vec())
            .await
            .with_context(|| format!("subscribing to Workshop item {published_file_id}"))?;
        Ok(())
    }

    pub async fn unsubscribe_item(&self, published_file_id: u64) -> Result<()> {
        let req = CPublishedFileUnsubscribeRequest {
            publishedfileid: Some(published_file_id),
            list_type: Some(1),
            appid: Some(WALLPAPER_ENGINE_APP_ID_U32 as i32),
            notify_client: Some(false),
        };
        self.client
            .call_service_method("PublishedFile.Unsubscribe#1", &req.encode_to_vec())
            .await
            .with_context(|| format!("unsubscribing from Workshop item {published_file_id}"))?;
        Ok(())
    }

    /// Downloads a Steam Workshop item using Path A (SteamPipe `hcontent_file` Depot `431960`
    /// manifest) with automatic Path B fallback (legacy direct HTTP `file_url` / `Cloud.GetFileDetails`).
    pub async fn download_workshop_item<F>(
        &self,
        published_file_id: u64,
        dest_root: Option<&Path>,
        mut on_progress: F,
    ) -> Result<WorkshopDownloadOutcome>
    where
        F: FnMut(WorkshopDownloadProgress) + Send,
    {
        on_progress(WorkshopDownloadProgress::FetchingMetadata);
        let item = self.get_item_details(published_file_id).await?;
        let base_root = dest_root
            .map(Path::to_path_buf)
            .unwrap_or_else(default_managed_workshop_dir);
        let target_dir = base_root.join(published_file_id.to_string());
        std::fs::create_dir_all(&target_dir)
            .with_context(|| format!("creating target directory {}", target_dir.display()))?;

        let http = reqwest::Client::builder()
            .build()
            .context("creating HTTP client")?;

        let has_manifest = item.hcontent_file > 0 && item.hcontent_file != u64::MAX;
        let mut steampipe_err: Option<anyhow::Error> = None;

        if has_manifest {
            match self
                .download_via_steampipe(&item, &target_dir, &mut on_progress)
                .await
            {
                Ok((files_written, bytes_downloaded)) => {
                    post_download_normalize(&http, &item, &target_dir).await;
                    on_progress(WorkshopDownloadProgress::Completed {
                        install_dir: target_dir.clone(),
                    });
                    return Ok(WorkshopDownloadOutcome {
                        delivery_used: WorkshopDeliveryKind::SteamPipeManifest {
                            hcontent_file: item.hcontent_file,
                        },
                        item,
                        install_dir: target_dir,
                        files_written,
                        bytes_downloaded,
                    });
                }
                Err(err) => {
                    warn!(
                        item_id = published_file_id,
                        hcontent = item.hcontent_file,
                        %err,
                        "SteamPipe manifest download failed; checking legacy HTTP/Cloud UGC fallbacks"
                    );
                    steampipe_err = Some(err);
                }
            }
        }

        // Path B: Legacy direct `file_url`, or `Cloud.GetFileDetails#1` lookup when `hcontent_file`
        // points to a legacy Steam Cloud UGC object.
        let mut fallback_url = item.file_url.clone();
        if fallback_url.is_none()
            && has_manifest
            && let Ok(Some(cloud_url)) = self
                .resolve_cloud_ugc_url(item.hcontent_file, item.consumer_app_id)
                .await
        {
            info!(
                item_id = published_file_id,
                "resolved legacy Steam Cloud UGC URL via Cloud.GetFileDetails#1"
            );
            fallback_url = Some(cloud_url);
        }

        if let Some(url) = fallback_url {
            let (files_written, bytes_downloaded) = download_from_direct_url_with_client(
                &http,
                &item,
                &url,
                &target_dir,
                &mut on_progress,
            )
            .await?;
            post_download_normalize(&http, &item, &target_dir).await;
            on_progress(WorkshopDownloadProgress::Completed {
                install_dir: target_dir.clone(),
            });
            return Ok(WorkshopDownloadOutcome {
                delivery_used: WorkshopDeliveryKind::LegacyDirectUrl,
                item,
                install_dir: target_dir,
                files_written,
                bytes_downloaded,
            });
        }

        if let Some(err) = steampipe_err {
            return Err(err.context(format!(
                "SteamPipe download failed for Workshop item {published_file_id} and no legacy file_url fallback was available"
            )));
        }

        bail!(
            "Workshop item {published_file_id} ('{}') has neither a SteamPipe hcontent_file manifest nor a legacy file_url",
            item.title
        )
    }

    async fn resolve_cloud_ugc_url(&self, ugc_id: u64, app_id: u32) -> Result<Option<String>> {
        let req = CCloudGetFileDetailsRequest {
            ugcid: Some(ugc_id),
            appid: Some(app_id),
        };
        let resp = self
            .client
            .call_service_method("Cloud.GetFileDetails#1", &req.encode_to_vec())
            .await
            .context("calling Cloud.GetFileDetails#1")?;
        let decoded: CCloudGetFileDetailsResponse = resp
            .decode()
            .context("decoding Cloud.GetFileDetails response")?;
        Ok(decoded
            .details
            .and_then(|d| d.url)
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty()))
    }

    async fn download_via_steampipe<F>(
        &self,
        item: &RemoteWorkshopItem,
        target_dir: &Path,
        on_progress: &mut F,
    ) -> Result<(u64, u64)>
    where
        F: FnMut(WorkshopDownloadProgress) + Send,
    {
        on_progress(WorkshopDownloadProgress::ConnectingCdn);
        let app_id = AppId(item.consumer_app_id);
        let depot_id = DepotId(item.consumer_app_id);
        let manifest_id = ManifestId(item.hcontent_file);

        let depot_key = match self.client.get_depot_decryption_key(depot_id, app_id).await {
            Ok(key) => key,
            Err(cm_err) => {
                // Fallback to cached local Steam config.vdf key if present.
                let local_key = steamroom_client::steam_creds::steam_dir()
                    .and_then(|d| steamroom_client::steam_creds::read_config(&d))
                    .and_then(|cfg| steamroom_client::steam_creds::find_depot_key(&cfg, depot_id));
                match local_key {
                    Some(k) => {
                        debug!(
                            depot = depot_id.0,
                            "using cached local config.vdf depot key"
                        );
                        k
                    }
                    None => {
                        return Err(cm_err).with_context(|| {
                            format!(
                                "requesting depot decryption key for app {} / depot {} (does this Steam account own Wallpaper Engine?)",
                                app_id.0, depot_id.0
                            )
                        });
                    }
                }
            }
        };

        let cdn_servers = self
            .client
            .get_cdn_servers(CellId(0), Some(12))
            .await
            .context("fetching SteamPipe CDN server directory")?;
        if cdn_servers.is_empty() {
            bail!("Steam returned an empty CDN server list");
        }
        let cdn_pool = CdnServerPool::new(cdn_servers.clone());
        let cdn = CdnClient::new().context("initializing Steam CDN HTTP client")?;

        let request_code = match self
            .client
            .get_manifest_request_code(app_id, depot_id, manifest_id, None, None)
            .await
        {
            Ok(Some(code)) => code,
            Ok(None) => 0,
            Err(err) => {
                debug!(%err, manifest = manifest_id.0, "manifest request code unavailable, trying 0");
                0
            }
        };

        // Try pooled manifest download without CDN auth token first (standard SteamPipe/Akamai
        // accepts request_code across any pooled host); retry with host-specific token on 401/403.
        let (raw_manifest, cdn_auth_token) = match cdn
            .download_manifest_pooled(&cdn_pool, depot_id, manifest_id, request_code, None)
            .await
        {
            Ok(bytes) => (bytes, None),
            Err(steamroom::Error::CdnStatus { status, .. })
                if status == reqwest::StatusCode::UNAUTHORIZED
                    || status == reqwest::StatusCode::FORBIDDEN =>
            {
                let (picked, _) = cdn_pool.pick();
                let token = self
                    .client
                    .get_cdn_auth_token(app_id, depot_id, &picked.host)
                    .await
                    .ok()
                    .and_then(|t| t.token);
                let bytes = cdn
                    .download_manifest(
                        picked,
                        depot_id,
                        manifest_id,
                        request_code,
                        token.as_deref(),
                    )
                    .await
                    .context("downloading authenticated SteamPipe manifest")?;
                (bytes, token)
            }
            Err(err) => {
                return Err(err).context("downloading SteamPipe workshop manifest");
            }
        };

        let manifest_bytes = decompress_manifest_bytes(&raw_manifest)?;
        let mut manifest =
            DepotManifest::parse(&manifest_bytes).context("parsing SteamPipe DepotManifest")?;
        if manifest.filenames_encrypted {
            manifest
                .decrypt_filenames(&depot_key)
                .context("decrypting SteamPipe manifest filenames")?;
        }

        download_steampipe_manifest_from_pool(
            depot_id,
            depot_key,
            &manifest,
            cdn_servers,
            cdn_auth_token,
            target_dir,
            on_progress,
        )
        .await
    }
}

/// Runs a `DepotJob` download against a provided CDN server list and parsed manifest.
/// Exposed for both production SteamPipe downloads and offline loopback mock tests.
pub async fn download_steampipe_manifest_from_pool<F>(
    depot_id: DepotId,
    depot_key: DepotKey,
    manifest: &DepotManifest,
    cdn_servers: Vec<CdnServer>,
    cdn_auth_token: Option<String>,
    target_dir: &Path,
    on_progress: &mut F,
) -> Result<(u64, u64)>
where
    F: FnMut(WorkshopDownloadProgress) + Send,
{
    std::fs::create_dir_all(target_dir)
        .with_context(|| format!("creating {}", target_dir.display()))?;
    let cdn = CdnClient::new().context("creating Steam CDN HTTP client")?;
    let pool = CdnServerPool::new(cdn_servers);
    let fetcher = Arc::new(CdnChunkFetcher::new(cdn, pool, cdn_auth_token));

    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let job = DepotJob::builder()
        .depot_id(depot_id)
        .depot_key(depot_key)
        .install_dir(target_dir.to_path_buf())
        .verify(true)
        .event_sender(event_tx)
        .build()
        .context("building SteamPipe DepotJob")?;

    let download_fut = job.download(manifest, fetcher);
    tokio::pin!(download_fut);

    let mut bytes_done = 0u64;
    let mut bytes_total = manifest.total_uncompressed_size.unwrap_or(0);
    let mut files_done = 0u32;
    let mut files_total = manifest.files.len() as u32;

    let stats = loop {
        tokio::select! {
            res = &mut download_fut => {
                break res.map_err(|r| anyhow::anyhow!("SteamPipe depot download failed: {r}"))?;
            }
            maybe_ev = event_rx.recv() => {
                if let Some(ev) = maybe_ev {
                    match ev {
                        DownloadEvent::DownloadStarted { total_bytes, total_files } => {
                            bytes_total = total_bytes;
                            files_total = total_files as u32;
                            on_progress(WorkshopDownloadProgress::Downloading {
                                bytes_done,
                                bytes_total,
                                files_done,
                                files_total,
                            });
                        }
                        DownloadEvent::ChunkCompleted { bytes } => {
                            bytes_done = bytes_done.saturating_add(bytes);
                            on_progress(WorkshopDownloadProgress::Downloading {
                                bytes_done,
                                bytes_total,
                                files_done,
                                files_total,
                            });
                        }
                        DownloadEvent::FileCompleted { .. } => {
                            files_done = files_done.saturating_add(1);
                            on_progress(WorkshopDownloadProgress::Downloading {
                                bytes_done,
                                bytes_total,
                                files_done,
                                files_total,
                            });
                        }
                        DownloadEvent::DepotProgress { completed_bytes, total_bytes } => {
                            bytes_done = completed_bytes;
                            bytes_total = total_bytes;
                            on_progress(WorkshopDownloadProgress::Downloading {
                                bytes_done,
                                bytes_total,
                                files_done,
                                files_total,
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    };

    Ok((stats.files_completed, stats.bytes_downloaded))
}

/// Downloads a legacy Workshop payload from a direct HTTP `file_url` (or `Cloud.GetFileDetails` URL),
/// safely extracting ZIP archives with Zip-Slip confinement or placing single files directly.
pub async fn download_from_direct_url_with_client<F>(
    http: &reqwest::Client,
    item: &RemoteWorkshopItem,
    url: &str,
    target_dir: &Path,
    on_progress: &mut F,
) -> Result<(u64, u64)>
where
    F: FnMut(WorkshopDownloadProgress) + Send,
{
    std::fs::create_dir_all(target_dir)
        .with_context(|| format!("creating {}", target_dir.display()))?;

    on_progress(WorkshopDownloadProgress::ConnectingCdn);
    let mut resp = http.get(url).send().await.with_context(|| {
        format!(
            "requesting legacy Workshop URL for item {}",
            item.published_file_id
        )
    })?;
    if !resp.status().is_success() {
        bail!(
            "legacy Workshop download failed with HTTP {}",
            resp.status().as_u16()
        );
    }

    let total_bytes = resp.content_length().unwrap_or(item.file_size_bytes);
    let tmp_path = target_dir.join(".vitrail-download.part");
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .with_context(|| format!("creating temp download file {}", tmp_path.display()))?;

    let mut bytes_done = 0u64;
    let mut head_magic = Vec::with_capacity(8);

    while let Some(chunk) = resp
        .chunk()
        .await
        .context("reading legacy Workshop HTTP stream")?
    {
        if head_magic.len() < 8 {
            let take = (8 - head_magic.len()).min(chunk.len());
            head_magic.extend_from_slice(&chunk[..take]);
        }
        file.write_all(&chunk).await?;
        bytes_done = bytes_done.saturating_add(chunk.len() as u64);
        on_progress(WorkshopDownloadProgress::Downloading {
            bytes_done,
            bytes_total: total_bytes.max(bytes_done),
            files_done: 0,
            files_total: 1,
        });
    }
    file.flush().await?;
    drop(file);

    let is_zip = head_magic.starts_with(&[0x50, 0x4B, 0x03, 0x04]);
    let files_written = if is_zip {
        on_progress(WorkshopDownloadProgress::Extracting);
        let extracted = extract_zip_confined(&tmp_path, target_dir)?;
        let _ = std::fs::remove_file(&tmp_path);
        extracted
    } else {
        let safe_name = sanitize_legacy_filename(item, &head_magic);
        let final_path = target_dir.join(safe_name);
        std::fs::rename(&tmp_path, &final_path)
            .with_context(|| format!("moving downloaded payload into {}", final_path.display()))?;
        1
    };

    Ok((files_written, bytes_done))
}

const MAX_ZIP_ENTRIES: usize = 8_192;
const MAX_ZIP_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

fn extract_zip_confined(zip_path: &Path, target_dir: &Path) -> Result<u64> {
    extract_zip_confined_with_limits(
        zip_path,
        target_dir,
        MAX_ZIP_ENTRIES,
        MAX_ZIP_ENTRY_BYTES,
        MAX_ZIP_TOTAL_BYTES,
    )
}

fn extract_zip_confined_with_limits(
    zip_path: &Path,
    target_dir: &Path,
    max_entries: usize,
    max_entry_bytes: u64,
    max_total_bytes: u64,
) -> Result<u64> {
    use std::io::Read as _;

    let reader = std::fs::File::open(zip_path)
        .with_context(|| format!("opening ZIP archive {}", zip_path.display()))?;
    let mut archive =
        zip::ZipArchive::new(reader).context("reading legacy Workshop ZIP archive")?;
    archive
        .validate_header_consistency()
        .context("validating Workshop ZIP header consistency")?;
    if archive.len() > max_entries {
        anyhow::bail!(
            "Workshop ZIP entry count {} exceeds safety limit {max_entries}",
            archive.len()
        );
    }

    let mut written = 0u64;
    let mut total_bytes = 0u64;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).context("reading ZIP entry")?;
        let raw_name = entry.name().context("reading ZIP entry name")?.into_owned();
        if entry.is_symlink() {
            warn!(entry = %raw_name, "rejecting symlink entry inside Workshop ZIP");
            continue;
        }
        if entry.is_dir() {
            if let Some(dir_path) = resolve_confined_path(target_dir, &raw_name) {
                std::fs::create_dir_all(dir_path)?;
            }
            continue;
        }

        let Some(dest_path) = resolve_confined_path(target_dir, &raw_name) else {
            warn!(entry = %raw_name, "rejecting unsafe path traversal entry inside Workshop ZIP");
            continue;
        };
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let remaining_total = max_total_bytes.saturating_sub(total_bytes);
        let max_for_entry = max_entry_bytes.min(remaining_total);
        let mut out = std::fs::File::create(&dest_path)
            .with_context(|| format!("extracting {}", dest_path.display()))?;
        let copied = {
            let mut limited = (&mut entry).take(max_for_entry.saturating_add(1));
            std::io::copy(&mut limited, &mut out)?
        };
        if copied > max_for_entry {
            drop(out);
            let _ = std::fs::remove_file(&dest_path);
            anyhow::bail!(
                "Workshop ZIP entry '{raw_name}' exceeded extraction size limit ({max_for_entry} bytes)"
            );
        }
        total_bytes = total_bytes.saturating_add(copied);
        written += 1;
    }

    Ok(written)
}

fn sanitize_legacy_filename(item: &RemoteWorkshopItem, head_magic: &[u8]) -> String {
    if let Some(raw) = item.filename.as_deref() {
        let normalized = raw.replace('\\', "/");
        if let Some(base) = Path::new(&normalized).file_name().and_then(|n| n.to_str()) {
            let trimmed = base.trim();
            if !trimmed.is_empty() && trimmed != "." && trimmed != ".." {
                return trimmed.to_string();
            }
        }
    }
    if head_magic.starts_with(b"PKGV") || item.inferred_type == WorkshopWallpaperType::Scene {
        "scene.pkg".to_string()
    } else {
        "wallpaper.mp4".to_string()
    }
}

/// Ensures downloaded Workshop directories have a local preview image (from `preview_url`) and
/// a `project.json` manifest (synthesized only when legacy payloads omit one).
pub async fn post_download_normalize(
    http: &reqwest::Client,
    item: &RemoteWorkshopItem,
    target_dir: &Path,
) {
    let mut downloaded_preview_name: Option<String> = None;
    let has_preview = [
        "preview.gif",
        "preview.jpg",
        "preview.jpeg",
        "preview.png",
        "preview.webp",
    ]
    .iter()
    .any(|name| target_dir.join(name).is_file());

    if !has_preview
        && let Some(preview_url) = item.preview_url.as_deref()
        && let Ok(resp) = http.get(preview_url).send().await
        && resp.status().is_success()
        && let Ok(bytes) = resp.bytes().await
        && !bytes.is_empty()
    {
        let ext = detect_image_ext(&bytes);
        let filename = format!("preview.{ext}");
        if std::fs::write(target_dir.join(&filename), &bytes).is_ok() {
            downloaded_preview_name = Some(filename);
        }
    }

    let project_json_path = target_dir.join("project.json");
    if !project_json_path.is_file() {
        let entry_file = detect_primary_entry_file(target_dir)
            .unwrap_or_else(|| sanitize_legacy_filename(item, &[]));
        let wp_type = if item.inferred_type != WorkshopWallpaperType::Unknown {
            item.inferred_type
        } else {
            WorkshopWallpaperType::from_type_str(None, &entry_file)
        };
        let synthesized = serde_json::json!({
            "title": item.title,
            "description": item.short_description,
            "file": entry_file,
            "preview": downloaded_preview_name.unwrap_or_else(|| "preview.jpg".to_string()),
            "type": wp_type.as_str(),
            "tags": item.tags,
            "workshopid": item.published_file_id.to_string(),
        });
        if let Ok(text) = serde_json::to_string_pretty(&synthesized) {
            let _ = std::fs::write(project_json_path, text);
        }
    }
}

fn detect_image_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "jpg"
    }
}

fn detect_primary_entry_file(dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best_video: Option<String> = None;
    let mut best_scene: Option<String> = None;
    let mut best_web: Option<String> = None;

    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if lower == "project.json" || lower.starts_with("preview.") || lower.starts_with('.') {
            continue;
        }
        if lower == "scene.json" || lower == "gifscene.json" || lower.ends_with(".pkg") {
            best_scene = Some(name);
        } else if lower.ends_with(".mp4")
            || lower.ends_with(".webm")
            || lower.ends_with(".mkv")
            || lower.ends_with(".mov")
            || lower.ends_with(".avi")
            || lower.ends_with(".m4v")
        {
            best_video = Some(name);
        } else if lower == "index.html" || lower.ends_with(".html") {
            best_web = Some(name);
        }
    }

    best_scene.or(best_video).or(best_web)
}

fn decompress_manifest_bytes(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > 2 && data[0] == 0x50 && data[1] == 0x4B {
        let cursor = std::io::Cursor::new(data);
        let mut archive =
            zip::ZipArchive::new(cursor).context("opening ZIP-wrapped SteamPipe manifest")?;
        if archive.is_empty() {
            bail!("SteamPipe manifest ZIP archive is empty");
        }
        let mut file = archive
            .by_index(0)
            .context("reading SteamPipe manifest entry")?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(buf)
    } else {
        Ok(data.to_vec())
    }
}

/// Downloads and caches a batch of remote Workshop preview thumbnails sequentially on one
/// reused HTTP client, invoking `on_ready` for each cached `320x180` JPEG path.
pub async fn cache_remote_preview_thumbs_batch<F>(
    targets: Vec<(u64, String)>,
    cache_dir: PathBuf,
    mut on_ready: F,
) where
    F: FnMut(u64, PathBuf) + Send,
{
    let Ok(http) = reqwest::Client::builder().build() else {
        return;
    };
    for (item_id, url) in targets {
        if let Ok(path) = cache_remote_preview_thumb(&http, item_id, &url, &cache_dir).await {
            on_ready(item_id, path);
        }
    }
}

/// Downloads and caches a compact `320x180` JPEG preview thumbnail for a remote Workshop card.
/// Reuses existing cached files so browsing stays fast and VRAM stays bounded via `BoundedLruImageCache`.
pub async fn cache_remote_preview_thumb(
    http: &reqwest::Client,
    item_id: u64,
    preview_url: &str,
    cache_dir: &Path,
) -> Result<PathBuf> {
    let previews_dir = cache_dir.join("workshop_previews");
    std::fs::create_dir_all(&previews_dir)
        .with_context(|| format!("creating {}", previews_dir.display()))?;
    let out_path = previews_dir.join(format!("{item_id}.jpg"));
    if out_path.is_file() {
        return Ok(out_path);
    }

    let resp = http
        .get(preview_url)
        .send()
        .await
        .with_context(|| format!("fetching Workshop preview thumbnail {item_id}"))?;
    if !resp.status().is_success() {
        bail!("preview HTTP {}", resp.status().as_u16());
    }
    let bytes = resp.bytes().await?;
    let img = image::load_from_memory(&bytes)
        .with_context(|| format!("decoding remote preview for {item_id}"))?;
    let resized = img.resize_to_fill(320, 180, image::imageops::FilterType::Triangle);

    let tmp_path = previews_dir.join(format!("{item_id}.jpg.tmp"));
    let rgb = resized.to_rgb8();
    let mut out = std::fs::File::create(&tmp_path)?;
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    enc.encode_image(&rgb)?;
    drop(out);
    std::fs::rename(&tmp_path, &out_path)?;
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::parse_workshop_item_dir;
    use std::io::Write as _;
    use steamroom::depot::ChunkId;
    use steamroom::depot::manifest::{ManifestChunk, ManifestFile};
    use steamroom::util::checksum::{Sha1Hash, SteamAdler32};
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;

    async fn spawn_http_routes(
        routes: Vec<(String, Vec<u8>)>,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes = Arc::new(routes);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 4096];
                    let Ok(n) = sock.read(&mut req_buf).await else {
                        return;
                    };
                    let req_str = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req_str
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if let Some((_, body)) = routes.iter().find(|(p, _)| p == path) {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(head.as_bytes()).await;
                        let _ = sock.write_all(body).await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        });
        (port, handle)
    }

    fn encrypt_steam_chunk(plaintext: &[u8], key: &[u8; 32]) -> Vec<u8> {
        let iv = [0x42u8; 16];
        let enc_iv = steamroom::crypto::symmetric_encrypt_ecb_nopad(&iv, key).unwrap();
        let enc_body = steamroom::crypto::symmetric_encrypt_cbc(plaintext, key, &iv).unwrap();
        let mut out = Vec::with_capacity(enc_iv.len() + enc_body.len());
        out.extend_from_slice(&enc_iv);
        out.extend_from_slice(&enc_body);
        out
    }

    #[test]
    fn maps_proto_delivery_and_type() {
        let proto = PublishedFileDetails {
            publishedfileid: Some(123456),
            title: Some("Cyberpunk Neon".into()),
            hcontent_file: Some(987654321),
            consumer_appid: Some(431960),
            file_size: Some(4096),
            tags: vec![steamroom::generated::published_file_details::Tag {
                tag: Some("Scene".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mapped = RemoteWorkshopItem::from_proto(&proto).unwrap();
        assert_eq!(mapped.inferred_type, WorkshopWallpaperType::Scene);
        assert_eq!(
            mapped.delivery,
            WorkshopDeliveryKind::SteamPipeManifest {
                hcontent_file: 987654321
            }
        );
        assert!(!mapped.mature_content);

        let legacy = PublishedFileDetails {
            publishedfileid: Some(654321),
            title: Some("Legacy Video".into()),
            hcontent_file: Some(0),
            file_url: Some("http://127.0.0.1/file.zip".into()),
            filename: Some("clip.mp4".into()),
            maybe_inappropriate_sex: Some(true),
            ..Default::default()
        };
        let mapped_legacy = RemoteWorkshopItem::from_proto(&legacy).unwrap();
        assert_eq!(mapped_legacy.inferred_type, WorkshopWallpaperType::Video);
        assert_eq!(
            mapped_legacy.delivery,
            WorkshopDeliveryKind::LegacyDirectUrl
        );
        assert!(mapped_legacy.mature_content);
    }

    #[tokio::test]
    async fn downloads_steampipe_manifest_and_decrypts_chunks_over_loopback() {
        let depot_key = DepotKey([0x11u8; 32]);
        let payload = br#"{"title":"Synthetic Scene","file":"scene.json","type":"scene"}"#;
        let sha = Sha1Hash::compute(payload).0;
        let checksum = SteamAdler32::compute(payload).0;
        let chunk_id = ChunkId(sha);
        let encrypted_chunk = encrypt_steam_chunk(payload, &depot_key.0);

        let chunk_path = format!("/depot/431960/chunk/{chunk_id}");
        let (port, server_task) = spawn_http_routes(vec![(chunk_path, encrypted_chunk)]).await;

        let mut chunk = ManifestChunk::new(chunk_id, checksum, payload.len() as u32);
        chunk.offset = Some(0);
        let mut mf = ManifestFile::new("project.json".into(), payload.len() as u64);
        mf.sha_content = Some(sha);
        mf.chunks.push(chunk);
        let manifest = DepotManifest::new(vec![mf]);

        let server: CdnServer = serde_json::from_value(serde_json::json!({
            "host": "127.0.0.1",
            "port": port,
            "https": false,
            "vhost": "127.0.0.1"
        }))
        .unwrap();

        let tmp =
            std::env::temp_dir().join(format!("vitrail-steampipe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let mut saw_progress = false;
        let (files, bytes) = download_steampipe_manifest_from_pool(
            DepotId(431960),
            depot_key,
            &manifest,
            vec![server],
            None,
            &tmp,
            &mut |_| {
                saw_progress = true;
            },
        )
        .await
        .expect("steampipe mock download");

        assert_eq!(files, 1);
        assert_eq!(bytes, payload.len() as u64);
        assert!(saw_progress);
        assert_eq!(std::fs::read(tmp.join("project.json")).unwrap(), payload);

        server_task.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn downloads_legacy_zip_with_zipslip_rejection_and_synthesizes_project_json() {
        // Build a synthetic ZIP containing one valid video and one zip-slip traversal entry.
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("loop.mp4", opts).unwrap();
            zw.write_all(b"FAKE_MP4_DATA_123456").unwrap();
            zw.start_file("../../evil_escape.txt", opts).unwrap();
            zw.write_all(b"SHOULD_NEVER_BE_WRITTEN").unwrap();
            zw.finish().unwrap();
        }
        let zip_bytes = zip_buf.into_inner();

        // Build a tiny 4x4 PNG for preview_url.
        let mut png_bytes = Vec::new();
        {
            let img = image::RgbImage::from_pixel(4, 4, image::Rgb([30, 140, 220]));
            let mut cursor = std::io::Cursor::new(&mut png_bytes);
            img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
        }

        let (port, server_task) = spawn_http_routes(vec![
            ("/legacy.zip".into(), zip_bytes),
            ("/direct.mp4".into(), b"DIRECT_MP4_BYTES".to_vec()),
            ("/preview.png".into(), png_bytes),
        ])
        .await;

        let http = reqwest::Client::new();
        let tmp_base =
            std::env::temp_dir().join(format!("vitrail-legacy-url-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_base);

        // Case 1: ZIP legacy payload without project.json
        let zip_dir = tmp_base.join("777001");
        let item_zip = RemoteWorkshopItem {
            published_file_id: 777001,
            title: "Legacy Zip Wallpaper".into(),
            short_description: "Legacy description".into(),
            creator_steam_id: 0,
            consumer_app_id: 431960,
            file_size_bytes: 128,
            hcontent_file: 0,
            file_url: Some(format!("http://127.0.0.1:{port}/legacy.zip")),
            filename: Some("legacy.zip".into()),
            preview_url: Some(format!("http://127.0.0.1:{port}/preview.png")),
            tags: vec!["Video".into()],
            inferred_type: WorkshopWallpaperType::Video,
            delivery: WorkshopDeliveryKind::LegacyDirectUrl,
            score: 0.95,
            subscriptions: 42,
            time_updated: 1_700_000_000,
            mature_content: false,
        };
        let (files_z, _) = download_from_direct_url_with_client(
            &http,
            &item_zip,
            item_zip.file_url.as_deref().unwrap(),
            &zip_dir,
            &mut |_| {},
        )
        .await
        .expect("legacy zip download");
        post_download_normalize(&http, &item_zip, &zip_dir).await;

        assert_eq!(files_z, 1);
        assert!(zip_dir.join("loop.mp4").is_file());
        assert!(zip_dir.join("preview.png").is_file());
        assert!(zip_dir.join("project.json").is_file());
        assert!(!tmp_base.join("evil_escape.txt").exists());
        let parsed_z = parse_workshop_item_dir(&zip_dir).unwrap().unwrap();
        assert_eq!(parsed_z.title, "Legacy Zip Wallpaper");
        assert_eq!(parsed_z.wallpaper_type, WorkshopWallpaperType::Video);

        // Case 2: Direct single .mp4 legacy payload without project.json
        let mp4_dir = tmp_base.join("777002");
        let item_mp4 = RemoteWorkshopItem {
            published_file_id: 777002,
            title: "Legacy Bare MP4".into(),
            short_description: "".into(),
            creator_steam_id: 0,
            consumer_app_id: 431960,
            file_size_bytes: 16,
            hcontent_file: 0,
            file_url: Some(format!("http://127.0.0.1:{port}/direct.mp4")),
            filename: Some("anime_loop.mp4".into()),
            preview_url: Some(format!("http://127.0.0.1:{port}/preview.png")),
            tags: vec!["Video".into()],
            inferred_type: WorkshopWallpaperType::Video,
            delivery: WorkshopDeliveryKind::LegacyDirectUrl,
            score: 0.9,
            subscriptions: 10,
            time_updated: 1_700_000_000,
            mature_content: false,
        };
        let (files_m, _) = download_from_direct_url_with_client(
            &http,
            &item_mp4,
            item_mp4.file_url.as_deref().unwrap(),
            &mp4_dir,
            &mut |_| {},
        )
        .await
        .expect("legacy bare mp4 download");
        post_download_normalize(&http, &item_mp4, &mp4_dir).await;

        assert_eq!(files_m, 1);
        assert!(mp4_dir.join("anime_loop.mp4").is_file());
        let parsed_m = parse_workshop_item_dir(&mp4_dir).unwrap().unwrap();
        assert_eq!(parsed_m.title, "Legacy Bare MP4");
        assert_eq!(parsed_m.entry_path, mp4_dir.join("anime_loop.mp4"));

        server_task.abort();
        let _ = std::fs::remove_dir_all(&tmp_base);
    }

    #[test]
    fn extract_zip_confined_rejects_zip_bomb_over_limit() {
        use std::io::Write as _;

        let tmp_base =
            std::env::temp_dir().join(format!("vitrail_zip_bomb_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_base);
        std::fs::create_dir_all(&tmp_base).unwrap();
        let zip_path = tmp_base.join("bomb.zip");
        let out_dir = tmp_base.join("out");

        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("payload.bin", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&vec![0x41u8; 4096]).unwrap();
            writer.finish().unwrap();
        }

        let err = extract_zip_confined_with_limits(&zip_path, &out_dir, 64, 1024, 2048)
            .expect_err("oversized zip entry should be rejected");
        assert!(err.to_string().contains("exceeded extraction size limit"));
        assert!(!out_dir.join("payload.bin").exists());

        let _ = std::fs::remove_dir_all(&tmp_base);
    }

    #[test]
    fn extract_zip_confined_skips_symlinks_and_path_traversal() {
        use std::io::Write as _;

        let tmp_base =
            std::env::temp_dir().join(format!("vitrail_zip_symlink_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_base);
        std::fs::create_dir_all(&tmp_base).unwrap();
        let zip_path = tmp_base.join("mixed.zip");
        let out_dir = tmp_base.join("out");

        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("../evil.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"escape").unwrap();
            writer
                .add_symlink(
                    "link.txt",
                    "/etc/passwd",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer
                .start_file("scene.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(br#"{"ok":true}"#).unwrap();
            writer.finish().unwrap();
        }

        let extracted = extract_zip_confined(&zip_path, &out_dir).expect("safe entries extract");
        assert_eq!(extracted, 1);
        assert!(out_dir.join("scene.json").is_file());
        assert!(!out_dir.join("link.txt").exists());
        assert!(!tmp_base.join("evil.txt").exists());

        let _ = std::fs::remove_dir_all(&tmp_base);
    }
}
