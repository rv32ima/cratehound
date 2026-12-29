use crate::bandcamp::BandcampClient;
use crate::config::{Config, SourceKind, TranscodeAction};
use crate::db::{AlbumRecord, CandidateRecord, Database, DownloadRecord};
use crate::lidarr::LidarrClient;
use crate::matcher::{
    build_search_query, score_bandcamp_items, score_slskd_responses, score_tidal_results,
};
use crate::metrics::Metrics;
use crate::notify::{AlertSeverity, DiscordNotifier};
use crate::rate_limit::SearchRateLimiter;
use crate::slskd::SlskdClient;
use crate::tagger;
use crate::tidal::TidalClient;
use crate::transcode;
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::time::{Duration, sleep};
use tracing::{error, info, warn};

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub db: Database,
    pub lidarr: LidarrClient,
    pub slskd: Option<SlskdClient>,
    pub tidal: TidalClient,
    pub bandcamp: BandcampClient,
    pub limiter: SearchRateLimiter,
    pub notifier: DiscordNotifier,
    pub metrics: Arc<Metrics>,
    pub sync_notify: Arc<Notify>,
    pub bandcamp_sync_notify: Arc<Notify>,
}

impl AppState {
    pub async fn sync_lidarr_once(&self) -> Result<usize> {
        let mut wanted = self.lidarr.get_wanted(false).await?;
        if self.cfg.lidarr.include_cutoff_unmet {
            let cutoff = self.lidarr.get_wanted(true).await?;
            wanted.extend(cutoff);
        }

        let mut active_ids = Vec::with_capacity(wanted.len());
        let mut seen = std::collections::HashSet::new();

        for album in wanted {
            if !seen.insert(album.id) {
                continue;
            }
            active_ids.push(album.id);
            let artist_name = album
                .artist
                .as_ref()
                .map(|a| a.artist_name.clone())
                .unwrap_or_else(|| "Unknown Artist".to_string());

            // Only fetch tracks if we don't already have them indexed.
            let existing_has_tracks = self
                .db
                .get_album(album.id)
                .ok()
                .flatten()
                .map(|a| !a.tracks.is_empty())
                .unwrap_or(false);

            let tracks = if existing_has_tracks {
                Vec::new()
            } else {
                match self.lidarr.get_album_tracks(album.id).await {
                    Ok(t) => t,
                    Err(e) => {
                        warn!(album_id = album.id, error = %e, "failed to fetch album tracks from lidarr");
                        Vec::new()
                    }
                }
            };

            let has_files_in_lidarr = album
                .statistics
                .as_ref()
                .and_then(|s| s.track_file_count)
                .map(|c| c > 0)
                .unwrap_or(false);

            self.db.upsert_wanted_album(
                album.id,
                album.artist_id,
                &artist_name,
                &album.title,
                album.release_date.as_deref(),
                &tracks,
                has_files_in_lidarr,
            )?;
        }

        let imported = self.db.mark_missing_no_longer_wanted(&active_ids)?;
        if imported > 0 {
            self.db.log_event(
                "info",
                None,
                &format!("lidarr sync: {imported} album(s) no longer missing (marked imported)"),
            );
        }
        if self.bandcamp.is_enabled() {
            match self.lidarr.get_owned_album_keys().await {
                Ok(owned) => {
                    self.bandcamp.set_lidarr_owned(owned);
                }
                Err(e) => {
                    warn!(error = %e, "failed fetching owned lidarr albums for bandcamp status");
                }
            }
        }
        info!(wanted = active_ids.len(), imported, "lidarr wanted sync complete");
        Ok(active_ids.len())
    }

    pub async fn grab_candidate(&self, candidate: &CandidateRecord) -> Result<i64> {
        self.db.mark_candidate_selected(candidate.id)?;
        match candidate.source.as_str() {
            "bandcamp" => {
                let redownload_url = candidate
                    .external_id
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("bandcamp candidate missing redownload_url"))?;
                self.start_bandcamp_download(
                    candidate.lidarr_album_id,
                    Some(candidate.id),
                    redownload_url,
                )
                .await
            }
            "tidal" => {
                let ext_id = candidate
                    .external_id
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("tidal candidate missing external_id"))?;
                self.start_tidal_download(candidate.lidarr_album_id, Some(candidate.id), ext_id)
                    .await
            }
            "slskd" => {
                let slskd = self
                    .slskd
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("slskd is not enabled"))?;
                slskd
                    .enqueue_download(&candidate.username, &candidate.files)
                    .await?;
                let dl_id = self.db.create_download(
                    candidate.lidarr_album_id,
                    Some(candidate.id),
                    "slskd",
                    &candidate.username,
                    &candidate.directory,
                    None,
                    &candidate.files,
                    candidate.total_bytes,
                )?;
                self.db
                    .set_album_status(candidate.lidarr_album_id, "downloading", None)?;
                self.db.log_event(
                    "info",
                    Some(candidate.lidarr_album_id),
                    &format!(
                        "enqueued slskd download from {} ({} files, {})",
                        candidate.username, candidate.total_files, candidate.format_summary
                    ),
                );
                Ok(dl_id)
            }
            other => bail!("unknown candidate source: {other}"),
        }
    }

    pub async fn start_tidal_download(
        &self,
        album_id: i64,
        candidate_id: Option<i64>,
        tidal_id_or_url: &str,
    ) -> Result<i64> {
        if !self.tidal.is_enabled() {
            bail!("tidal integration is not enabled in config");
        }
        let dl_id = self.db.create_download(
            album_id,
            candidate_id,
            "tidal",
            "tidal",
            tidal_id_or_url,
            Some(tidal_id_or_url),
            &[],
            0,
        )?;
        self.db.set_album_status(album_id, "downloading", None)?;
        self.db.log_event(
            "info",
            Some(album_id),
            &format!("starting tiddl download for {tidal_id_or_url}"),
        );

        let state = self.clone();
        let target = tidal_id_or_url.to_string();
        tokio::spawn(async move {
            let staging_local = state
                .cfg
                .tidal
                .download_dir
                .join(format!("album-{album_id}-dl-{dl_id}"));
            let staging_for_lidarr = state
                .cfg
                .lidarr_tidal_download_dir()
                .join(format!("album-{album_id}-dl-{dl_id}"));

            match state.tidal.download_album(&target, &staging_local).await {
                Ok(rel_audio_dir) => {
                    let local_audio_dir = if rel_audio_dir.as_os_str().is_empty() {
                        staging_local.clone()
                    } else {
                        staging_local.join(&rel_audio_dir)
                    };
                    if let Ok(Some(alb)) = state.db.get_album(album_id) {
                        let artist = alb.artist_name.clone();
                        let title = alb.album_title.clone();
                        let dir_for_tag = local_audio_dir.clone();
                        if let Ok(Ok(n)) = tokio::task::spawn_blocking(move || {
                            tagger::fixup_album_tags(&dir_for_tag, &artist, &title)
                        })
                        .await
                        {
                            tracing::info!(album_id, updated_files = n, "normalized tidal audio tags");
                        }
                    }

                    let import_dir = if rel_audio_dir.as_os_str().is_empty() {
                        staging_for_lidarr
                    } else {
                        staging_for_lidarr.join(&rel_audio_dir)
                    };
                    let import_path = import_dir.display().to_string();
                    state.db.log_event(
                        "info",
                        Some(album_id),
                        &format!("tiddl finished {target}, triggering lidarr import on {import_path}"),
                    );
                    match state.lidarr.trigger_downloaded_albums_scan(&import_path).await {
                        Ok(cmd) => {
                            let _ = state
                                .db
                                .set_download_importing(dl_id, &import_path, cmd.id);
                            let _ = state.db.set_album_status(album_id, "importing", None);
                        }
                        Err(e) => {
                            let msg = format!("lidarr scan trigger failed: {e}");
                            let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                            let _ = state.db.set_album_status(album_id, "failed", Some(&msg));
                            state.db.log_event("error", Some(album_id), &msg);
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("tiddl download failed: {e}");
                    let is_429 = msg.contains("429") || msg.to_lowercase().contains("too many requests");
                    if state.limiter.record_tidal_failure(is_429) {
                        state.metrics.inc_circuit_trip("tidal");
                        state.db.log_event(
                            "error",
                            Some(album_id),
                            "tidal circuit breaker tripped after tiddl error / 429",
                        );
                        state.notifier.notify(
                            "tidal_circuit_open",
                            AlertSeverity::Error,
                            "Tidal circuit breaker tripped",
                            &format!(
                                "Tidal paused for {}m after download error: {msg}",
                                state.cfg.tidal.circuit_breaker_cooldown_secs / 60
                            ),
                        );
                    }
                    let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                    let _ = state.db.set_album_status(album_id, "failed", Some(&msg));
                    state.db.log_event("error", Some(album_id), &msg);
                }
            }
        });

        Ok(dl_id)
    }

    pub async fn start_bandcamp_download(
        &self,
        album_id: i64,
        candidate_id: Option<i64>,
        redownload_url: &str,
    ) -> Result<i64> {
        if !self.bandcamp.is_enabled() {
            bail!("bandcamp integration is not enabled in config");
        }
        let label = self
            .db
            .get_album(album_id)
            .ok()
            .flatten()
            .map(|a| format!("{} - {}", a.artist_name, a.album_title))
            .unwrap_or_else(|| "bandcamp collection".to_string());
        let dl_id = self.db.create_download(
            album_id,
            candidate_id,
            "bandcamp",
            "bandcamp",
            &label,
            Some(redownload_url),
            &[],
            0,
        )?;
        self.db.set_album_status(album_id, "downloading", None)?;
        self.db.log_event(
            "info",
            Some(album_id),
            "starting bandcamp collection FLAC download",
        );

        let state = self.clone();
        let url = redownload_url.to_string();
        tokio::spawn(async move {
            let folder_name = format!("album-{album_id}-dl-{dl_id}");
            let staging_local = state.cfg.bandcamp.download_dir.join(&folder_name);
            let staging_for_lidarr = state.cfg.lidarr_bandcamp_download_dir().join(&folder_name);

            match state.bandcamp.download_album(&url, &staging_local).await {
                Ok(_) => {
                    if let Ok(Some(alb)) = state.db.get_album(album_id) {
                        let artist = alb.artist_name.clone();
                        let title = alb.album_title.clone();
                        let dir_for_tag = staging_local.clone();
                        if let Ok(Ok(n)) = tokio::task::spawn_blocking(move || {
                            tagger::fixup_album_tags(&dir_for_tag, &artist, &title)
                        })
                        .await
                        {
                            tracing::info!(album_id, updated_files = n, "normalized bandcamp audio tags");
                        }
                    }

                    let import_path = staging_for_lidarr.display().to_string();
                    state.db.log_event(
                        "info",
                        Some(album_id),
                        &format!("bandcamp download extracted, triggering lidarr import on {import_path}"),
                    );
                    match state.lidarr.trigger_downloaded_albums_scan(&import_path).await {
                        Ok(cmd) => {
                            let _ = state.db.set_download_importing(dl_id, &import_path, cmd.id);
                            let _ = state.db.set_album_status(album_id, "importing", None);
                        }
                        Err(e) => {
                            let msg = format!("lidarr scan trigger failed: {e}");
                            let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                            let _ = state.db.set_album_status(album_id, "failed", Some(&msg));
                            state.db.log_event("error", Some(album_id), &msg);
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("bandcamp download failed: {e}");
                    let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                    let _ = state.db.set_album_status(album_id, "failed", Some(&msg));
                    state.db.log_event("error", Some(album_id), &msg);
                }
            }
        });

        Ok(dl_id)
    }

    pub async fn reimport_download(&self, download_id: i64) -> Result<i64> {
        let dl = self
            .db
            .get_download(download_id)?
            .ok_or_else(|| anyhow::anyhow!("download #{download_id} not found"))?;

        let (local_dir, import_dir) = if let Some(ref existing) = dl.import_path {
            let p = PathBuf::from(existing);
            (p.clone(), p)
        } else if dl.source == "slskd" {
            let local = resolve_slskd_import_path(&self.cfg.slskd.download_dir, &dl.directory);
            let lidarr = resolve_slskd_import_path(&self.cfg.lidarr.slskd_download_dir, &dl.directory);
            (local, lidarr)
        } else {
            let staging = self
                .cfg
                .tidal
                .download_dir
                .join(format!("album-{}-dl-{}", dl.lidarr_album_id, dl.id));
            let lidarr_staging = self
                .cfg
                .lidarr_tidal_download_dir()
                .join(format!("album-{}-dl-{}", dl.lidarr_album_id, dl.id));
            (staging, lidarr_staging)
        };

        if !local_dir.exists() {
            bail!(
                "download directory {} no longer exists on disk",
                local_dir.display()
            );
        }

        if dl.source == "slskd" && self.cfg.transcode_check.enabled {
            let tc_cfg = self.cfg.transcode_check.clone();
            let dir_for_check = local_dir.clone();
            let report = tokio::task::spawn_blocking(move || {
                transcode::analyze_album_dir(&dir_for_check, &tc_cfg)
            })
            .await;

            if let Ok(Ok(rep)) = report
                && rep.suspected_transcode
            {
                match self.cfg.transcode_check.action {
                    TranscodeAction::Reject => {
                        let _ = self.db.finish_download(dl.id, "failed", Some(&rep.summary));
                        let _ = self.db.add_denylist(
                            "directory",
                            &dl.username,
                            Some(&dl.directory),
                            &rep.summary,
                        );
                        let _ = self.db.set_album_status(
                            dl.lidarr_album_id,
                            "wanted",
                            Some(&rep.summary),
                        );
                        self.db.log_event(
                            "warn",
                            Some(dl.lidarr_album_id),
                            &format!(
                                "reimport rejected {} ({}): {} — denylisted & requeued",
                                dl.username, dl.directory, rep.summary
                            ),
                        );
                        bail!("{}", rep.summary);
                    }
                    TranscodeAction::Warn => {
                        self.db.log_event(
                            "warn",
                            Some(dl.lidarr_album_id),
                            &format!(
                                "reimport warning for {} ({}): {}",
                                dl.username, dl.directory, rep.summary
                            ),
                        );
                    }
                }
            }
        }

        if let Ok(Some(alb)) = self.db.get_album(dl.lidarr_album_id) {
            let artist = alb.artist_name.clone();
            let title = alb.album_title.clone();
            let dir_for_tag = local_dir.clone();
            if let Ok(Ok(n)) = tokio::task::spawn_blocking(move || {
                tagger::fixup_album_tags(&dir_for_tag, &artist, &title)
            })
            .await
            {
                tracing::info!(
                    download_id,
                    album_id = dl.lidarr_album_id,
                    updated_files = n,
                    "normalized audio tags before reimport"
                );
            }
        }

        let import_str = import_dir.display().to_string();
        let cmd = self
            .lidarr
            .trigger_downloaded_albums_scan(&import_str)
            .await?;
        self.db
            .set_download_importing(dl.id, &import_str, cmd.id)?;
        self.db
            .set_album_status(dl.lidarr_album_id, "importing", None)?;
        self.db.log_event(
            "info",
            Some(dl.lidarr_album_id),
            &format!("manual reimport triggered on {import_str} (command #{})", cmd.id),
        );
        Ok(cmd.id)
    }

    /// Downloads a purchased Bandcamp album directly into `<music_dir>/<Artist>/<Album>/`,
    /// bypassing Lidarr/MusicBrainz completely for obscure releases.
    pub async fn pull_bandcamp_direct(&self, item_key: &str) -> Result<String> {
        if !self.bandcamp.is_enabled() {
            bail!("bandcamp integration is not enabled in config");
        }
        let item = self
            .bandcamp
            .cached_items()
            .into_iter()
            .find(|it| it.item_key == item_key)
            .ok_or_else(|| anyhow::anyhow!("bandcamp item '{item_key}' not found in collection cache"))?;

        let dest_dir = self.bandcamp.library_dest_for(&item);
        let dest_str = dest_dir.display().to_string();
        let label = format!("{} - {}", item.band_name, item.album_title);
        let dl_id = self.db.create_download(
            0,
            None,
            "bandcamp",
            "bandcamp",
            &label,
            Some(&item.redownload_url),
            &[],
            0,
        )?;

        self.db.log_event(
            "info",
            None,
            &format!("bandcamp direct pull: downloading '{label}' -> {dest_str}"),
        );

        let state = self.clone();
        let dest_for_task = dest_dir.clone();
        tokio::spawn(async move {
            match state
                .bandcamp
                .download_album(&item.redownload_url, &dest_for_task)
                .await
            {
                Ok(_) => {
                    let artist = item.band_name.clone();
                    let title = item.album_title.clone();
                    let dir_for_tag = dest_for_task.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        tagger::fixup_album_tags(&dir_for_tag, &artist, &title)
                    })
                    .await;
                    let _ = state.db.finish_download(dl_id, "imported", None);
                    state.db.log_event(
                        "info",
                        None,
                        &format!(
                            "bandcamp direct pull complete: '{} - {}' saved to {}",
                            item.band_name,
                            item.album_title,
                            dest_for_task.display()
                        ),
                    );
                }
                Err(e) => {
                    let msg = format!("bandcamp direct pull failed: {e}");
                    let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                    state.db.log_event(
                        "error",
                        None,
                        &format!("{} ({} - {})", msg, item.band_name, item.album_title),
                    );
                }
            }
        });

        Ok(dest_str)
    }

    /// Downloads a purchased Bandcamp album into Bandcamp's download staging dir,
    /// runs lofty tag fixup, and triggers Lidarr's DownloadedAlbumsScan so Lidarr
    /// organizes and tracks the release.
    pub async fn pull_bandcamp_via_lidarr(&self, item_key: &str) -> Result<String> {
        if !self.bandcamp.is_enabled() {
            bail!("bandcamp integration is not enabled in config");
        }
        let item = self
            .bandcamp
            .cached_items()
            .into_iter()
            .find(|it| it.item_key == item_key)
            .ok_or_else(|| {
                anyhow::anyhow!("bandcamp item '{item_key}' not found in collection cache")
            })?;

        let label = format!("{} - {}", item.band_name, item.album_title);
        let folder_name = format!(
            "{} - {}",
            crate::bandcamp::sanitize_path_segment(&item.band_name),
            crate::bandcamp::sanitize_path_segment(&item.album_title)
        );
        let staging_local = self.cfg.bandcamp.download_dir.join(&folder_name);
        let staging_for_lidarr = self.cfg.lidarr_bandcamp_download_dir().join(&folder_name);
        let import_str = staging_for_lidarr.display().to_string();

        let dl_id = self.db.create_download(
            0,
            None,
            "bandcamp",
            "bandcamp",
            &label,
            Some(&item.redownload_url),
            &[],
            0,
        )?;

        self.db.log_event(
            "info",
            None,
            &format!("bandcamp lidarr pull: downloading '{label}' -> {import_str}"),
        );

        let state = self.clone();
        tokio::spawn(async move {
            match state
                .bandcamp
                .download_album(&item.redownload_url, &staging_local)
                .await
            {
                Ok(_) => {
                    let artist = item.band_name.clone();
                    let title = item.album_title.clone();
                    let dir_for_tag = staging_local.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        tagger::fixup_album_tags(&dir_for_tag, &artist, &title)
                    })
                    .await;

                    match state
                        .lidarr
                        .ensure_artist_and_monitor_album(&item.band_name, &item.album_title)
                        .await
                    {
                        Ok(Some((aid, alb_id))) => {
                            state.db.log_event(
                                "info",
                                alb_id,
                                &format!(
                                    "bandcamp lidarr pull: ensured artist #{aid} & monitored album {:?} for '{} - {}'",
                                    alb_id, item.band_name, item.album_title
                                ),
                            );
                        }
                        Ok(None) => {
                            state.db.log_event(
                                "warn",
                                None,
                                &format!(
                                    "bandcamp lidarr pull: '{}' not found on MusicBrainz; attempting scan anyway",
                                    item.band_name
                                ),
                            );
                        }
                        Err(e) => {
                            state.db.log_event(
                                "warn",
                                None,
                                &format!("bandcamp lidarr ensure_artist error: {e}"),
                            );
                        }
                    }

                    let path_str = staging_for_lidarr.display().to_string();
                    match state.lidarr.trigger_downloaded_albums_scan(&path_str).await {
                        Ok(cmd) => {
                            let _ = state.db.set_download_importing(dl_id, &path_str, cmd.id);
                            state.db.log_event(
                                "info",
                                None,
                                &format!(
                                    "bandcamp lidarr pull: triggered Lidarr scan #{} for '{} - {}' at {}",
                                    cmd.id, item.band_name, item.album_title, path_str
                                ),
                            );
                        }
                        Err(e) => {
                            let msg = format!("bandcamp lidarr scan trigger failed: {e}");
                            let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                            state.db.log_event("error", None, &msg);
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("bandcamp lidarr pull failed: {e}");
                    let _ = state.db.finish_download(dl_id, "failed", Some(&msg));
                    state.db.log_event(
                        "error",
                        None,
                        &format!("{} ({} - {})", msg, item.band_name, item.album_title),
                    );
                }
            }
        });

        Ok(import_str)
    }
}

pub async fn lidarr_sync_loop(state: AppState) {
    loop {
        match state.sync_lidarr_once().await {
            Ok(_) => state.metrics.record_sync("lidarr", true),
            Err(e) => {
                state.metrics.record_sync("lidarr", false);
                error!(error = %e, "lidarr sync error");
                state
                    .db
                    .log_event("error", None, &format!("lidarr sync failed: {e}"));
            }
        }
        let interval = Duration::from_secs(state.cfg.lidarr.sync_interval_secs.max(30));
        tokio::select! {
            _ = sleep(interval) => {}
            _ = state.sync_notify.notified() => {}
        }
    }
}

pub async fn bandcamp_sync_loop(state: AppState) {
    if !state.bandcamp.is_enabled() {
        return;
    }
    loop {
        match state.bandcamp.sync_collection().await {
            Ok(count) => {
                state.metrics.record_sync("bandcamp", true);
                state.db.log_event(
                    "info",
                    None,
                    &format!("bandcamp collection synced ({count} albums)"),
                );
            }
            Err(e) => {
                state.metrics.record_sync("bandcamp", false);
                let msg = format!("bandcamp collection sync failed: {e}");
                error!(error = %e, "bandcamp sync error");
                state.db.log_event("warn", None, &msg);
                state.notifier.notify(
                    "bandcamp_sync_error",
                    AlertSeverity::Warn,
                    "Bandcamp collection sync failed",
                    &msg,
                );
            }
        }
        let interval = Duration::from_secs(state.cfg.bandcamp.sync_interval_secs.max(60));
        tokio::select! {
            _ = sleep(interval) => {}
            _ = state.bandcamp_sync_notify.notified() => {}
        }
    }
}

pub async fn search_worker_loop(state: AppState) {
    loop {
        sleep(Duration::from_secs(3)).await;

        if state.limiter.is_paused() {
            continue;
        }
        let active_dls = state.db.active_download_count().unwrap_or(0);
        if active_dls >= state.cfg.matching.max_concurrent_downloads {
            continue;
        }

        let album = match state.db.next_eligible_album() {
            Ok(Some(a)) => a,
            Ok(None) => continue,
            Err(e) => {
                error!(error = %e, "failed querying next eligible album");
                continue;
            }
        };

        if let Err(e) = process_album_search(&state, &album).await {
            let msg = e.to_string();
            error!(album_id = album.lidarr_album_id, error = %msg, "search worker error");
            state.db.log_event(
                "warn",
                Some(album.lidarr_album_id),
                &format!("search/grab error: {msg}"),
            );
            // Never leave an album stuck in 'searching' if enqueue/search errored.
            let _ = state.db.apply_album_backoff(
                album.lidarr_album_id,
                &state.cfg.rate_limit.backoff_hours,
                &msg,
            );
        }
    }
}

async fn process_album_search(state: &AppState, album: &AlbumRecord) -> Result<()> {
    let query = build_search_query(&album.artist_name, &album.album_title);
    let mut tried_any = false;

    for source in &state.cfg.sources {
        match source {
            SourceKind::Bandcamp => {
                if !state.bandcamp.is_enabled() {
                    continue;
                }
                let cached = state.bandcamp.cached_items();
                if cached.is_empty() {
                    continue;
                }
                let search_id =
                    state
                        .db
                        .record_search_start(album.lidarr_album_id, "bandcamp", &query, None)?;
                let mut scored = score_bandcamp_items(
                    album,
                    search_id,
                    &cached,
                    state.cfg.bandcamp.min_match_score,
                    &state.cfg.bandcamp.format,
                );
                for c in &mut scored {
                    if c.rejected_reason.is_none()
                        && let Some(ext) = c.external_id.as_deref()
                        && state
                            .db
                            .has_attempted_external_id(album.lidarr_album_id, "bandcamp", ext)
                            .unwrap_or(false)
                    {
                        c.rejected_reason = Some("already attempted for this album".to_string());
                    }
                }
                let best_idx = scored.iter().position(|c| c.rejected_reason.is_none());
                if let Some(i) = best_idx {
                    scored[i].selected = true;
                }
                let ids = state.db.replace_candidates_for_source(
                    album.lidarr_album_id,
                    "bandcamp",
                    &scored,
                )?;
                let outcome = if best_idx.is_some() {
                    "picked"
                } else {
                    "no_match"
                };
                let _ = state.db.record_search_finish(
                    search_id,
                    cached.len() as i64,
                    scored.len() as i64,
                    outcome,
                    None,
                );
                if let Some(i) = best_idx {
                    let cand_id = ids[i];
                    if let Ok(Some(cand)) = state.db.get_candidate(cand_id) {
                        state.db.mark_album_searched(album.lidarr_album_id)?;
                        state.grab_candidate(&cand).await?;
                        return Ok(());
                    }
                }
            }
            SourceKind::Tidal => {
                if !state.tidal.is_enabled() {
                    continue;
                }
                // Avoid hammering Tidal repeatedly for an album we already know isn't on Tidal
                // while waiting for slskd cooldown/reconnection.
                if !album.manual_priority
                    && state
                        .db
                        .had_recent_source_no_match(album.lidarr_album_id, "tidal", 6 * 3600)
                        .unwrap_or(false)
                {
                    continue;
                }
                if state.limiter.try_acquire_tidal_slot().is_err() {
                    return Ok(());
                }
                tried_any = true;
                state
                    .db
                    .set_album_status(album.lidarr_album_id, "searching", None)?;

                let search_id =
                    state
                        .db
                        .record_search_start(album.lidarr_album_id, "tidal", &query, None)?;
                match state.tidal.search_albums(&query).await {
                    Ok(items) => {
                        state.limiter.record_tidal_success();
                        let mut scored = score_tidal_results(
                            album,
                            search_id,
                            &items,
                            state.cfg.tidal.min_match_score,
                            &state.cfg.tidal.quality,
                        );
                        for c in &mut scored {
                            if c.rejected_reason.is_none()
                                && let Some(ext) = c.external_id.as_deref()
                                && state
                                    .db
                                    .has_attempted_external_id(album.lidarr_album_id, "tidal", ext)
                                    .unwrap_or(false)
                            {
                                c.rejected_reason =
                                    Some("already attempted for this album".to_string());
                            }
                        }
                        let best_idx = scored.iter().position(|c| c.rejected_reason.is_none());
                        if let Some(i) = best_idx {
                            scored[i].selected = true;
                        }
                        let ids = state.db.replace_candidates_for_source(
                            album.lidarr_album_id,
                            "tidal",
                            &scored,
                        )?;
                        let outcome = if best_idx.is_some() {
                            "picked"
                        } else {
                            "no_match"
                        };
                        let _ = state.db.record_search_finish(
                            search_id,
                            items.len() as i64,
                            scored.len() as i64,
                            outcome,
                            None,
                        );

                        if let Some(i) = best_idx {
                            let cand_id = ids[i];
                            if let Ok(Some(cand)) = state.db.get_candidate(cand_id) {
                                state.db.mark_album_searched(album.lidarr_album_id)?;
                                state.grab_candidate(&cand).await?;
                                return Ok(());
                            }
                        }
                        state.db.log_event(
                            "info",
                            Some(album.lidarr_album_id),
                            &format!(
                                "tidal: no match for '{}' ({} results), falling through",
                                query,
                                items.len()
                            ),
                        );
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let is_429 = msg.contains("429") || msg.to_lowercase().contains("too many requests");
                        let is_auth = msg.contains("401")
                            || msg.contains("403")
                            || msg.contains("auth.json")
                            || msg.to_lowercase().contains("auth refresh failed");
                        if is_auth {
                            state.notifier.notify(
                                "tidal_auth_error",
                                AlertSeverity::Error,
                                "Tidal auth / account error",
                                &format!("Tidal search failed with auth error: {msg}"),
                            );
                        }
                        if state.limiter.record_tidal_failure(is_429) {
                            state.metrics.inc_circuit_trip("tidal");
                            state.db.log_event(
                                "error",
                                Some(album.lidarr_album_id),
                                "tidal circuit breaker tripped after search error / 429",
                            );
                            state.notifier.notify(
                                "tidal_circuit_open",
                                AlertSeverity::Error,
                                "Tidal circuit breaker tripped",
                                &format!(
                                    "Tidal paused for {}m after search error: {msg}",
                                    state.cfg.tidal.circuit_breaker_cooldown_secs / 60
                                ),
                            );
                        }
                        let _ = state
                            .db
                            .record_search_finish(search_id, 0, 0, "error", Some(&msg));
                        state.db.log_event(
                            "warn",
                            Some(album.lidarr_album_id),
                            &format!("tidal search error for '{}': {msg}", query),
                        );
                    }
                }
            }
            SourceKind::Slskd => {
                let Some(slskd) = &state.slskd else {
                    continue;
                };
                // Check Soulseek server connection BEFORE consuming a rate-limit slot.
                match slskd.is_connected_and_logged_in().await {
                    Ok(true) => {
                        state.metrics.set_slskd_connected(true);
                    }
                    Ok(false) => {
                        state.metrics.set_slskd_connected(false);
                        warn!("slskd is not connected/logged into soulseek; deferring album");
                        state.notifier.notify(
                            "slskd_disconnected",
                            AlertSeverity::Warn,
                            "Soulseek (slskd) disconnected",
                            "slskd is not connected or logged into Soulseek; searches are paused until it reconnects.",
                        );
                        state.db.defer_album(
                            album.lidarr_album_id,
                            600,
                            "waiting for slskd connection",
                        )?;
                        return Ok(());
                    }
                    Err(e) => {
                        state.metrics.set_slskd_connected(false);
                        warn!(error = %e, "failed to check slskd state");
                        state.notifier.notify(
                            "slskd_unreachable",
                            AlertSeverity::Error,
                            "slskd unreachable",
                            &format!("Failed to reach slskd API: {e}"),
                        );
                        state.db.defer_album(
                            album.lidarr_album_id,
                            600,
                            "slskd unreachable",
                        )?;
                        return Ok(());
                    }
                }

                // Enforce strict Soulseek rate limit.
                if let Err(reason) = state.limiter.try_acquire_slskd_slot() {
                    // Defer briefly so the worker can keep pulling other albums via Bandcamp/Tidal
                    // instead of looping on this album while slskd cools down.
                    state.db.defer_album(
                        album.lidarr_album_id,
                        600,
                        &format!("waiting for slskd rate budget ({reason})"),
                    )?;
                    return Ok(());
                }

                tried_any = true;
                state
                    .db
                    .set_album_status(album.lidarr_album_id, "searching", None)?;

                let ext_search_id = match slskd
                    .start_search(&query, state.cfg.slskd.search_timeout_ms)
                    .await
                {
                    Ok(id) => id,
                    Err(e) => {
                        let msg = e.to_string();
                        let search_id = state.db.record_search_start(
                            album.lidarr_album_id,
                            "slskd",
                            &query,
                            None,
                        )?;
                        let _ = state
                            .db
                            .record_search_finish(search_id, 0, 0, "error", Some(&msg));
                        let tripped = state.limiter.record_slskd_failure();
                        if tripped {
                            state.metrics.inc_circuit_trip("slskd");
                            state.db.log_event(
                                "error",
                                Some(album.lidarr_album_id),
                                "slskd circuit breaker tripped after consecutive search failures",
                            );
                            state.notifier.notify(
                                "slskd_circuit_open",
                                AlertSeverity::Error,
                                "Soulseek (slskd) circuit breaker tripped",
                                &format!(
                                    "Soulseek searches paused for {}m after consecutive errors: {msg}",
                                    state.cfg.rate_limit.circuit_breaker_cooldown_secs / 60
                                ),
                            );
                        }
                        state.db.set_album_status(
                            album.lidarr_album_id,
                            "wanted",
                            Some(&msg),
                        )?;
                        return Ok(());
                    }
                };

                let search_id = state.db.record_search_start(
                    album.lidarr_album_id,
                    "slskd",
                    &query,
                    Some(&ext_search_id),
                )?;

                // Poll slskd until search completes (bounded by timeout + buffer).
                let max_wait = Duration::from_millis(state.cfg.slskd.search_timeout_ms + 5000);
                let start = tokio::time::Instant::now();
                while start.elapsed() < max_wait {
                    sleep(Duration::from_secs(1)).await;
                    if let Ok(st) = slskd.get_search(&ext_search_id).await
                        && st.is_complete.unwrap_or(false)
                    {
                        break;
                    }
                }

                let responses = match slskd.get_search_responses(&ext_search_id).await {
                    Ok(r) => {
                        state.limiter.record_slskd_success();
                        r
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let _ = state
                            .db
                            .record_search_finish(search_id, 0, 0, "error", Some(&msg));
                        if state.limiter.record_slskd_failure() {
                            state.metrics.inc_circuit_trip("slskd");
                        }
                        if state.cfg.slskd.delete_searches {
                            let _ = slskd.delete_search(&ext_search_id).await;
                        }
                        state.db.set_album_status(
                            album.lidarr_album_id,
                            "wanted",
                            Some(&msg),
                        )?;
                        return Ok(());
                    }
                };

                if state.cfg.slskd.delete_searches {
                    let _ = slskd.delete_search(&ext_search_id).await;
                }

                let mut scored = score_slskd_responses(
                    album,
                    search_id,
                    &responses,
                    &state.cfg.matching,
                    |u, d| state.db.is_denylisted(u, d).ok().flatten(),
                );
                let best_idx = scored.iter().position(|c| c.rejected_reason.is_none());
                if let Some(i) = best_idx {
                    scored[i].selected = true;
                }

                let ids = state.db.replace_candidates_for_source(
                    album.lidarr_album_id,
                    "slskd",
                    &scored,
                )?;
                let outcome = if best_idx.is_some() {
                    "picked"
                } else {
                    "no_match"
                };
                let _ = state.db.record_search_finish(
                    search_id,
                    responses.len() as i64,
                    scored.len() as i64,
                    outcome,
                    None,
                );

                if let Some(i) = best_idx {
                    let cand_id = ids[i];
                    if let Ok(Some(cand)) = state.db.get_candidate(cand_id) {
                        state.db.mark_album_searched(album.lidarr_album_id)?;
                        state.grab_candidate(&cand).await?;
                        return Ok(());
                    }
                }
            }
        }
    }

    if tried_any {
        let next = state.db.apply_album_backoff(
            album.lidarr_album_id,
            &state.cfg.rate_limit.backoff_hours,
            "no matching candidates found",
        )?;
        state.db.log_event(
            "info",
            Some(album.lidarr_album_id),
            &format!(
                "no match for '{} - {}', backing off until {}",
                album.artist_name,
                album.album_title,
                next.format("%Y-%m-%d %H:%M UTC")
            ),
        );
    }

    Ok(())
}

pub async fn download_monitor_loop(state: AppState) {
    loop {
        sleep(Duration::from_secs(10)).await;
        let Some(slskd) = &state.slskd else {
            continue;
        };

        let active = match state.db.list_downloads(true, 100) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let slskd_dls: Vec<DownloadRecord> = active
            .into_iter()
            .filter(|d| d.source == "slskd" && d.status == "downloading")
            .collect();
        if slskd_dls.is_empty() {
            continue;
        }

        let transfers = match slskd.get_downloads().await {
            Ok(t) => t,
            Err(e) => {
                warn!(error = %e, "failed polling slskd downloads");
                continue;
            }
        };

        // Index transfers by (username, filename).
        let mut by_file: HashMap<(String, String), (String, u64, u64, String)> = HashMap::new();
        for user in transfers {
            for dir in user.directories {
                for f in dir.files {
                    by_file.insert(
                        (user.username.clone(), f.filename.clone()),
                        (f.id, f.bytes_transferred, f.size, f.state),
                    );
                }
            }
        }

        let now = Utc::now();
        for dl in slskd_dls {
            let mut total_bytes: u64 = 0;
            let mut done_bytes: u64 = 0;
            let mut all_succeeded = !dl.files.is_empty();
            let mut any_failed = false;
            let mut any_queued = false;
            let mut transfer_ids = Vec::new();

            for f in &dl.files {
                total_bytes += f.size;
                if let Some((tid, xfer, _sz, st)) =
                    by_file.get(&(dl.username.clone(), f.filename.clone()))
                {
                    transfer_ids.push(tid.clone());
                    done_bytes += *xfer;
                    let lower = st.to_lowercase();
                    if lower.contains("succeeded") {
                        // ok
                    } else if lower.contains("errored")
                        || lower.contains("rejected")
                        || lower.contains("cancelled")
                        || lower.contains("timedout")
                    {
                        all_succeeded = false;
                        any_failed = true;
                    } else {
                        all_succeeded = false;
                        if lower.contains("queued") {
                            any_queued = true;
                        }
                    }
                } else {
                    all_succeeded = false;
                }
            }

            let made_progress = (done_bytes as i64) > dl.bytes_transferred;
            let _ = state.db.update_download_progress(
                dl.id,
                done_bytes as i64,
                total_bytes as i64,
                made_progress,
            );

            if all_succeeded {
                let local_dir = resolve_slskd_import_path(&state.cfg.slskd.download_dir, &dl.directory);
                if state.cfg.transcode_check.enabled {
                    let tc_cfg = state.cfg.transcode_check.clone();
                    let dir_for_check = local_dir.clone();
                    let report = tokio::task::spawn_blocking(move || {
                        transcode::analyze_album_dir(&dir_for_check, &tc_cfg)
                    })
                    .await;

                    match report {
                        Ok(Ok(rep)) if rep.suspected_transcode => {
                            match state.cfg.transcode_check.action {
                                TranscodeAction::Reject => {
                                    state.metrics.inc_transcode_check("reject");
                                    let _ = state.db.finish_download(dl.id, "failed", Some(&rep.summary));
                                    let _ = state.db.add_denylist(
                                        "directory",
                                        &dl.username,
                                        Some(&dl.directory),
                                        &rep.summary,
                                    );
                                    let _ = state.db.set_album_status(
                                        dl.lidarr_album_id,
                                        "wanted",
                                        Some(&rep.summary),
                                    );
                                    state.db.log_event(
                                        "warn",
                                        Some(dl.lidarr_album_id),
                                        &format!(
                                            "rejected {} ({}): {} — denylisted & requeued",
                                            dl.username, dl.directory, rep.summary
                                        ),
                                    );
                                    continue;
                                }
                                TranscodeAction::Warn => {
                                    state.metrics.inc_transcode_check("warn");
                                    state.db.log_event(
                                        "warn",
                                        Some(dl.lidarr_album_id),
                                        &format!(
                                            "warning for {} ({}): {} (continuing import)",
                                            dl.username, dl.directory, rep.summary
                                        ),
                                    );
                                }
                            }
                        }
                        Ok(Ok(_)) => {
                            state.metrics.inc_transcode_check("pass");
                        }
                        _ => {
                            state.metrics.inc_transcode_check("error");
                        }
                    }
                }

                if let Ok(Some(alb)) = state.db.get_album(dl.lidarr_album_id) {
                    let artist = alb.artist_name.clone();
                    let title = alb.album_title.clone();
                    let dir_for_tag = local_dir.clone();
                    if let Ok(Ok(n)) = tokio::task::spawn_blocking(move || {
                        tagger::fixup_album_tags(&dir_for_tag, &artist, &title)
                    })
                    .await
                    {
                        tracing::info!(
                            album_id = dl.lidarr_album_id,
                            updated_files = n,
                            "normalized slskd audio tags"
                        );
                    }
                }

                let import_path = resolve_slskd_import_path(&state.cfg.lidarr.slskd_download_dir, &dl.directory);
                let import_str = import_path.display().to_string();
                match state.lidarr.trigger_downloaded_albums_scan(&import_str).await {
                    Ok(cmd) => {
                        let _ = state.db.set_download_importing(dl.id, &import_str, cmd.id);
                        let _ = state.db.set_album_status(dl.lidarr_album_id, "importing", None);
                        state.db.log_event(
                            "info",
                            Some(dl.lidarr_album_id),
                            &format!("slskd download complete, triggered lidarr scan on {import_str}"),
                        );
                    }
                    Err(e) => {
                        let msg = format!("lidarr scan trigger failed: {e}");
                        let _ = state.db.finish_download(dl.id, "failed", Some(&msg));
                        let _ = state.db.set_album_status(dl.lidarr_album_id, "failed", Some(&msg));
                        state.db.log_event("error", Some(dl.lidarr_album_id), &msg);
                    }
                }
                continue;
            }

            let last_prog = DateTime::parse_from_rfc3339(&dl.last_progress_at)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(now);
            let idle_secs = (now - last_prog).num_seconds().max(0) as u64;
            let timeout = if any_queued && done_bytes == 0 {
                state.cfg.slskd.remote_queue_timeout_secs
            } else {
                state.cfg.slskd.stalled_timeout_secs
            };

            if any_failed || idle_secs >= timeout {
                let reason = if any_failed {
                    "slskd transfer failed/rejected"
                } else {
                    "slskd transfer stalled/timed out"
                };
                for tid in transfer_ids {
                    let _ = slskd.cancel_download(&dl.username, &tid).await;
                }
                let _ = state.db.finish_download(dl.id, "failed", Some(reason));
                let _ = state.db.add_denylist(
                    "directory",
                    &dl.username,
                    Some(&dl.directory),
                    reason,
                );
                let _ = state
                    .db
                    .set_album_status(dl.lidarr_album_id, "wanted", Some(reason));
                state.db.log_event(
                    "warn",
                    Some(dl.lidarr_album_id),
                    &format!("{} for {} ({}); denylisted directory & requeued", reason, dl.username, dl.directory),
                );
            }
        }
    }
}

pub async fn import_monitor_loop(state: AppState) {
    loop {
        sleep(Duration::from_secs(10)).await;
        let active = match state.db.list_downloads(true, 100) {
            Ok(d) => d,
            Err(_) => continue,
        };
        for dl in active.into_iter().filter(|d| d.status == "importing") {
            let Some(cmd_id) = dl.lidarr_command_id else {
                continue;
            };
            match state.lidarr.get_command(cmd_id).await {
                Ok(cmd) => {
                    let st = cmd.status.to_lowercase();
                    if st == "completed" {
                        // Treat as imported if Lidarr's command message explicitly reports
                        // importing >= 1 file (e.g. "Manually imported 1 files") OR if
                        // Lidarr's album statistics show >= 50% tracks present.
                        let msg_says_imported = cmd
                            .message
                            .as_deref()
                            .map(|m| {
                                let lower = m.to_lowercase();
                                !lower.contains("failed")
                                    && !lower.contains("imported 0")
                                    && (lower.contains("manually imported ")
                                        || lower.contains("imported "))
                            })
                            .unwrap_or(false);
                        let imported_ok = if dl.lidarr_album_id == 0 {
                            // For manual Bandcamp -> Lidarr pulls not tracked in `albums`,
                            // trust Lidarr's import message or an emptied staging directory.
                            msg_says_imported
                                || dl
                                    .import_path
                                    .as_deref()
                                    .map(|p| {
                                        std::fs::read_dir(p)
                                            .map(|mut rd| rd.next().is_none())
                                            .unwrap_or(true)
                                    })
                                    .unwrap_or(false)
                        } else {
                            // For tracked Lidarr albums, always verify the TARGET album itself
                            // actually received tracks — Lidarr's "Manually imported N files"
                            // can mean files were imported into a DIFFERENT album (e.g. EP2 vs EP1).
                            match state.lidarr.get_album(dl.lidarr_album_id).await {
                                Ok(alb) => alb
                                    .statistics
                                    .map(|s| {
                                        s.percent_of_tracks.unwrap_or(0.0) >= 50.0
                                            || s.track_file_count.unwrap_or(0) > 0
                                    })
                                    .unwrap_or(false),
                                Err(_) => false,
                            }
                        };
                        if imported_ok {
                            let _ = state.db.finish_download(dl.id, "imported", None);
                            let _ = state
                                .db
                                .set_album_status(dl.lidarr_album_id, "imported", None);
                            state.db.log_event(
                                "info",
                                Some(dl.lidarr_album_id),
                                &format!("imported '{} - {}' via {}", dl.artist_name, dl.album_title, dl.source),
                            );
                        } else {
                            let artist_id = state
                                .db
                                .get_album(dl.lidarr_album_id)
                                .ok()
                                .flatten()
                                .map(|a| a.lidarr_artist_id);
                            let mut parts = Vec::new();
                            if let Some(m) = cmd.message.as_deref()
                                && !m.trim().is_empty()
                            {
                                parts.push(format!("lidarr: {m}"));
                            }
                            let mut fallback_started = false;
                            if let Some(path) = dl.import_path.as_deref() {
                                match state.lidarr.get_manual_import(path, artist_id).await {
                                    Ok(mi) => {
                                        // Allow ManualImport fallback when Lidarr matched tracks and only
                                        // raised soft matching rejections (e.g. extra file in folder -> "Has unmatched tracks").
                                        let only_soft_rejections = mi.rejections.iter().all(|r| {
                                            let l = r.to_lowercase();
                                            l.contains("unmatched tracks")
                                                || l.contains("missing tracks")
                                                || l.contains("match is not close enough")
                                        });
                                        let matched_files = mi
                                            .items
                                            .iter()
                                            .filter(|it| {
                                                it.tracks
                                                    .as_deref()
                                                    .map(|t| !t.is_empty())
                                                    .unwrap_or(false)
                                            })
                                            .count();
                                        let effective_artist_id = artist_id.or_else(|| {
                                            mi.items
                                                .iter()
                                                .find_map(|it| it.artist.as_ref().map(|a| a.id))
                                        });
                                        let effective_album_id = if dl.lidarr_album_id > 0 {
                                            Some(dl.lidarr_album_id)
                                        } else {
                                            mi.items
                                                .iter()
                                                .find_map(|it| it.album.as_ref().map(|a| a.id))
                                        };
                                        if let (Some(aid), Some(albid)) =
                                            (effective_artist_id, effective_album_id)
                                            && matched_files > 0
                                            && only_soft_rejections
                                            && !dl
                                                .error_message
                                                .as_deref()
                                                .unwrap_or("")
                                                .contains("manual_import_retry")
                                            && let Ok(mi_cmd) = state
                                                .lidarr
                                                .trigger_manual_import(aid, albid, &mi.items)
                                                .await
                                        {
                                            state.metrics.inc_manual_import_retry();
                                            let _ = state
                                                .db
                                                .set_download_manual_importing(dl.id, path, mi_cmd.id);
                                            state.db.log_event(
                                                "info",
                                                Some(albid),
                                                &format!(
                                                    "DownloadedAlbumsScan did not import; retrying via ManualImport ({matched_files}/{} files matched)",
                                                    mi.file_count
                                                ),
                                            );
                                            fallback_started = true;
                                        }
                                        if !fallback_started {
                                            if !mi.rejections.is_empty() {
                                                parts.push(format!(
                                                    "rejections ({} files): {}",
                                                    mi.file_count,
                                                    mi.rejections.join("; ")
                                                ));
                                            } else {
                                                parts.push(format!(
                                                    "manualimport saw {} files at {path} with no rejections",
                                                    mi.file_count
                                                ));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        parts.push(format!("manualimport err: {e} (path: {path})"));
                                    }
                                }
                            }
                            if fallback_started {
                                continue;
                            }
                            let msg = if parts.is_empty() {
                                "lidarr scan completed but album tracks were not imported".to_string()
                            } else {
                                format!("import did not match tracks ({})", parts.join(" | "))
                            };
                            let _ = state.db.finish_download(dl.id, "failed", Some(&msg));
                            if dl.source == "slskd" {
                                let _ = state.db.add_denylist(
                                    "directory",
                                    &dl.username,
                                    Some(&dl.directory),
                                    &msg,
                                );
                            }
                            let _ = state
                                .db
                                .set_album_status(dl.lidarr_album_id, "failed", Some(&msg));
                            state.db.log_event("warn", Some(dl.lidarr_album_id), &msg);
                        }
                    } else if st == "failed" || st == "aborted" {
                        let msg = cmd.message.unwrap_or_else(|| format!("lidarr import {st}"));
                        let _ = state.db.finish_download(dl.id, "failed", Some(&msg));
                        let _ = state
                            .db
                            .set_album_status(dl.lidarr_album_id, "failed", Some(&msg));
                        state.db.log_event("error", Some(dl.lidarr_album_id), &msg);
                    }
                }
                Err(e) => {
                    warn!(command_id = cmd_id, error = %e, "failed polling lidarr command");
                }
            }
        }
    }
}

fn resolve_slskd_import_path(base_download_dir: &std::path::Path, remote_dir: &str) -> PathBuf {
    // slskd stores downloads under `<download_dir>/<leaf_directory_name>`.
    let leaf = remote_dir
        .rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(remote_dir);
    base_download_dir.join(leaf)
}
