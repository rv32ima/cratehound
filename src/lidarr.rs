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
    pub album_release_id: Option<i64>,
    pub tracks: Option<Vec<ManualImportTrack>>,
    pub quality: Option<serde_json::Value>,
    pub rejections: Option<Vec<ManualImportRejection>>,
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
}
