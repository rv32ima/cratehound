use crate::db::TrackInfo;
use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone)]
pub struct LidarrClient {
    base_url: String,
    api_key: String,
    http: Client,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStatus {
    pub version: Option<String>,
    pub app_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WantedPage {
    pub total_records: i64,
    pub records: Vec<LidarrAlbum>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LidarrAlbum {
    pub id: i64,
    pub artist_id: i64,
    pub title: String,
    pub release_date: Option<String>,
    pub artist: Option<LidarrArtist>,
    pub statistics: Option<AlbumStatistics>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LidarrArtist {
    pub artist_name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumStatistics {
    pub track_file_count: Option<i64>,
    pub percent_of_tracks: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LidarrTrack {
    pub title: Option<String>,
    pub absolute_track_number: Option<u32>,
    pub medium_number: Option<u32>,
    pub duration: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LidarrCommand {
    pub id: i64,
    pub status: String,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualImportItem {
    pub path: Option<String>,
    pub artist: Option<ManualImportRef>,
    pub album: Option<ManualImportRef>,
    pub album_release_id: Option<i64>,
    pub tracks: Option<Vec<ManualImportTrack>>,
    pub quality: Option<serde_json::Value>,
    pub rejections: Option<Vec<ManualImportRejection>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManualImportRef {
    pub id: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualImportTrack {
    pub id: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualImportRejection {
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ManualImportSummary {
    pub file_count: usize,
    pub rejections: Vec<String>,
    pub items: Vec<ManualImportItem>,
}

impl LidarrClient {
    pub fn new(base_url: String, api_key: String) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            http,
        })
    }

    pub async fn system_status(&self) -> Result<SystemStatus> {
        let url = format!("{}/api/v1/system/status", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await
            .context("lidarr system/status request failed")?;
        if !resp.status().is_success() {
            bail!("lidarr system/status returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn get_wanted(&self, cutoff: bool) -> Result<Vec<LidarrAlbum>> {
        let endpoint = if cutoff { "cutoff" } else { "missing" };
        let mut all = Vec::new();
        let mut page = 1i64;
        let page_size = 100i64;

        loop {
            let url = format!(
                "{}/api/v1/wanted/{}?page={}&pageSize={}&includeArtist=true",
                self.base_url, endpoint, page, page_size
            );
            let resp = self
                .http
                .get(&url)
                .header("X-Api-Key", &self.api_key)
                .send()
                .await
                .with_context(|| format!("lidarr wanted/{endpoint} page {page} failed"))?;
            if !resp.status().is_success() {
                bail!("lidarr wanted/{endpoint} returned {}", resp.status());
            }
            let body: WantedPage = resp.json().await?;
            let count = body.records.len() as i64;
            all.extend(body.records);
            if count == 0 || (page * page_size) >= body.total_records {
                break;
            }
            page += 1;
        }
        Ok(all)
    }

    pub async fn get_album_tracks(&self, album_id: i64) -> Result<Vec<TrackInfo>> {
        let url = format!("{}/api/v1/track?albumId={}", self.base_url, album_id);
        let resp = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("lidarr track?albumId={album_id} returned {}", resp.status());
        }
        let tracks: Vec<LidarrTrack> = resp.json().await?;
        Ok(tracks
            .into_iter()
            .enumerate()
            .map(|(idx, t)| TrackInfo {
                title: t.title.unwrap_or_default(),
                track_number: t.absolute_track_number.unwrap_or((idx + 1) as u32),
                disc_number: t.medium_number.unwrap_or(1),
                duration_ms: t.duration,
            })
            .collect())
    }

    pub async fn get_album(&self, album_id: i64) -> Result<LidarrAlbum> {
        let url = format!("{}/api/v1/album/{}", self.base_url, album_id);
        let resp = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("lidarr album/{album_id} returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    /// Returns normalized `(artist, album)` pairs for every album in Lidarr that
    /// already has at least one imported track file on disk.
    pub async fn get_owned_album_keys(&self) -> Result<std::collections::HashSet<(String, String)>> {
        let url = format!("{}/api/v1/album", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("lidarr /api/v1/album returned {}", resp.status());
        }
        let albums: Vec<LidarrAlbum> = resp.json().await?;
        let mut owned = std::collections::HashSet::new();
        for alb in albums {
            let has_files = alb
                .statistics
                .as_ref()
                .and_then(|s| s.track_file_count)
                .map(|c| c > 0)
                .unwrap_or(false);
            if has_files
                && let Some(artist) = alb.artist.as_ref()
            {
                owned.insert((
                    crate::matcher::normalize_text(&artist.artist_name),
                    crate::matcher::normalize_text(&alb.title),
                ));
            }
        }
        Ok(owned)
    }

    pub async fn trigger_downloaded_albums_scan(&self, path: &str) -> Result<LidarrCommand> {
        let url = format!("{}/api/v1/command", self.base_url);
        let payload = serde_json::json!({
            "name": "DownloadedAlbumsScan",
            "path": path,
            "importMode": "Move"
        });
        let resp = self
            .http
            .post(&url)
            .header("X-Api-Key", &self.api_key)
            .json(&payload)
            .send()
            .await
            .context("lidarr DownloadedAlbumsScan request failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("lidarr DownloadedAlbumsScan failed ({status}): {text}");
        }
        Ok(resp.json().await?)
    }

    pub async fn get_command(&self, command_id: i64) -> Result<LidarrCommand> {
        let url = format!("{}/api/v1/command/{}", self.base_url, command_id);
        let resp = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("lidarr command/{command_id} returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn get_manual_import(
        &self,
        folder: &str,
        artist_id: Option<i64>,
    ) -> Result<ManualImportSummary> {
        let url = format!("{}/api/v1/manualimport", self.base_url);
        let mut params = vec![
            ("folder".to_string(), folder.to_string()),
            ("filterExistingFiles".to_string(), "false".to_string()),
        ];
        if let Some(aid) = artist_id {
            params.push(("artistId".to_string(), aid.to_string()));
        }
        let resp = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .query(&params)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("lidarr manualimport returned {status}: {text}");
        }
        let items: Vec<ManualImportItem> = resp.json().await?;
        let mut rejections = Vec::new();
        for item in &items {
            for r in item.rejections.as_deref().unwrap_or(&[]) {
                if let Some(reason) = &r.reason
                    && !rejections.contains(reason)
                {
                    rejections.push(reason.clone());
                }
            }
        }
        Ok(ManualImportSummary {
            file_count: items.len(),
            rejections,
            items,
        })
    }

    pub async fn trigger_manual_import(
        &self,
        artist_id: i64,
        album_id: i64,
        items: &[ManualImportItem],
    ) -> Result<LidarrCommand> {
        let files: Vec<serde_json::Value> = items
            .iter()
            .filter_map(|it| {
                let path = it.path.as_ref()?;
                let track_ids: Vec<i64> = it
                    .tracks
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(|t| t.id)
                    .collect();
                if track_ids.is_empty() {
                    return None;
                }
                Some(serde_json::json!({
                    "path": path,
                    "artistId": artist_id,
                    "albumId": album_id,
                    "albumReleaseId": it.album_release_id.unwrap_or(0),
                    "trackIds": track_ids,
                    "quality": it.quality,
                    "disableReleaseSwitching": false,
                }))
            })
            .collect();
        if files.is_empty() {
            bail!("no track-matched files available for ManualImport");
        }
        let url = format!("{}/api/v1/command", self.base_url);
        let payload = serde_json::json!({
            "name": "ManualImport",
            "files": files,
            "importMode": "Move",
            "replaceExistingFiles": false,
        });
        let resp = self
            .http
            .post(&url)
            .header("X-Api-Key", &self.api_key)
            .json(&payload)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("lidarr ManualImport command failed ({status}): {text}");
        }
        Ok(resp.json().await?)
    }

    /// Ensures the artist exists in Lidarr (adding via MusicBrainz lookup with
    /// `monitor: "none"` if absent) and monitors the specific matching album.
    pub async fn ensure_artist_and_monitor_album(
        &self,
        artist_name: &str,
        album_title: &str,
    ) -> Result<Option<(i64, Option<i64>)>> {
        let norm_target_artist = crate::matcher::normalize_text(artist_name);
        let norm_target_album = crate::matcher::normalize_text(album_title);

        // 1. Check existing artists in Lidarr.
        let existing_resp = self
            .http
            .get(format!("{}/api/v1/artist", self.base_url))
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        let existing: Vec<serde_json::Value> = if existing_resp.status().is_success() {
            existing_resp.json().await.unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut artist_id = existing.iter().find_map(|a| {
            let name = a.get("artistName")?.as_str()?;
            if crate::matcher::normalize_text(name) == norm_target_artist {
                a.get("id")?.as_i64()
            } else {
                None
            }
        });

        // 2. If artist is not in Lidarr, look up via MusicBrainz and add with monitor="none".
        if artist_id.is_none() {
            let lookup_resp = self
                .http
                .get(format!("{}/api/v1/artist/lookup", self.base_url))
                .header("X-Api-Key", &self.api_key)
                .query(&[("term", artist_name)])
                .send()
                .await?;
            if !lookup_resp.status().is_success() {
                return Ok(None);
            }
            let candidates: Vec<serde_json::Value> = lookup_resp.json().await.unwrap_or_default();
            let best = candidates.into_iter().max_by(|a, b| {
                let sa = a
                    .get("artistName")
                    .and_then(|v| v.as_str())
                    .map(|n| strsim::normalized_levenshtein(&norm_target_artist, &crate::matcher::normalize_text(n)))
                    .unwrap_or(0.0);
                let sb = b
                    .get("artistName")
                    .and_then(|v| v.as_str())
                    .map(|n| strsim::normalized_levenshtein(&norm_target_artist, &crate::matcher::normalize_text(n)))
                    .unwrap_or(0.0);
                sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
            });

            let Some(mut artist_obj) = best else {
                return Ok(None);
            };
            let best_sim = artist_obj
                .get("artistName")
                .and_then(|v| v.as_str())
                .map(|n| strsim::normalized_levenshtein(&norm_target_artist, &crate::matcher::normalize_text(n)))
                .unwrap_or(0.0);
            if best_sim < 0.75 {
                return Ok(None);
            }

            let root_folder = self.first_root_folder().await?;
            let quality_profile_id = self.first_profile_id("qualityprofile").await?;
            let metadata_profile_id = self.first_profile_id("metadataprofile").await?;

            if let Some(obj) = artist_obj.as_object_mut() {
                obj.insert("monitored".into(), serde_json::json!(true));
                obj.insert("rootFolderPath".into(), serde_json::json!(root_folder));
                obj.insert("qualityProfileId".into(), serde_json::json!(quality_profile_id));
                obj.insert("metadataProfileId".into(), serde_json::json!(metadata_profile_id));
                obj.insert(
                    "addOptions".into(),
                    serde_json::json!({
                        "monitor": "none",
                        "searchForMissingAlbums": false,
                    }),
                );
            }

            let add_resp = self
                .http
                .post(format!("{}/api/v1/artist", self.base_url))
                .header("X-Api-Key", &self.api_key)
                .json(&artist_obj)
                .send()
                .await?;
            if add_resp.status().is_success() {
                let created: serde_json::Value = add_resp.json().await?;
                artist_id = created.get("id").and_then(|v| v.as_i64());
                // Give Lidarr a moment to populate the artist's albums from MusicBrainz.
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }

        let Some(aid) = artist_id else {
            return Ok(None);
        };

        // 3. Find and monitor the matching album under this artist.
        let albums_resp = self
            .http
            .get(format!("{}/api/v1/album", self.base_url))
            .header("X-Api-Key", &self.api_key)
            .query(&[("artistId", aid.to_string())])
            .send()
            .await?;
        let mut matched_album_id = None;
        if albums_resp.status().is_success() {
            let albums: Vec<serde_json::Value> = albums_resp.json().await.unwrap_or_default();
            let best_album = albums.into_iter().max_by(|a, b| {
                let sa = a
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|t| strsim::normalized_levenshtein(&norm_target_album, &crate::matcher::normalize_text(t)))
                    .unwrap_or(0.0);
                let sb = b
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|t| strsim::normalized_levenshtein(&norm_target_album, &crate::matcher::normalize_text(t)))
                    .unwrap_or(0.0);
                sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
            });

            if let Some(mut alb_obj) = best_album {
                let sim = alb_obj
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|t| strsim::normalized_levenshtein(&norm_target_album, &crate::matcher::normalize_text(t)))
                    .unwrap_or(0.0);
                if sim >= 0.70
                    && let Some(alb_id) = alb_obj.get("id").and_then(|v| v.as_i64())
                {
                    matched_album_id = Some(alb_id);
                    let already_monitored = alb_obj
                        .get("monitored")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if !already_monitored {
                        if let Some(obj) = alb_obj.as_object_mut() {
                            obj.insert("monitored".into(), serde_json::json!(true));
                        }
                        let _ = self
                            .http
                            .put(format!("{}/api/v1/album/{alb_id}", self.base_url))
                            .header("X-Api-Key", &self.api_key)
                            .json(&alb_obj)
                            .send()
                            .await;
                    }
                }
            }
        }

        Ok(Some((aid, matched_album_id)))
    }

    async fn first_root_folder(&self) -> Result<String> {
        let resp = self
            .http
            .get(format!("{}/api/v1/rootfolder", self.base_url))
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        let folders: Vec<serde_json::Value> = resp.json().await?;
        folders
            .first()
            .and_then(|f| f.get("path"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow::anyhow!("no root folders configured in lidarr"))
    }

    async fn first_profile_id(&self, endpoint: &str) -> Result<i64> {
        let resp = self
            .http
            .get(format!("{}/api/v1/{endpoint}", self.base_url))
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        let profiles: Vec<serde_json::Value> = resp.json().await?;
        profiles
            .first()
            .and_then(|p| p.get("id"))
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow::anyhow!("no {endpoint} configured in lidarr"))
    }
}
