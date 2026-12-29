use crate::config::BandcampConfig;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{debug, info};

#[derive(Clone)]
pub struct BandcampClient {
    cfg: BandcampConfig,
    http: Client,
    cache: Arc<Mutex<BandcampCache>>,
}

#[derive(Default)]
struct BandcampCache {
    items: Vec<BandcampItem>,
    lidarr_owned: HashSet<(String, String)>,
    last_sync: Option<DateTime<Utc>>,
    last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BandcampItem {
    pub item_key: String,
    pub band_name: String,
    pub album_title: String,
    pub item_url: Option<String>,
    pub redownload_url: String,
    pub num_tracks: Option<u32>,
    pub is_preorder: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BandcampCollectionEntry {
    pub item_key: String,
    pub band_name: String,
    pub album_title: String,
    pub item_url: Option<String>,
    pub num_tracks: Option<u32>,
    pub is_preorder: bool,
    pub in_library: bool,
    pub library_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BandcampHealth {
    pub enabled: bool,
    pub cookie_present: bool,
    pub collection_count: usize,
    pub last_sync: Option<String>,
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct CollectionSummaryResp {
    fan_id: Option<u64>,
}

#[derive(Deserialize)]
struct CollectionItemsResp {
    #[serde(default)]
    items: Vec<RawCollectionItem>,
    #[serde(default)]
    redownload_urls: HashMap<String, String>,
    #[serde(default)]
    more_available: bool,
    last_token: Option<String>,
}

#[derive(Deserialize)]
struct RawCollectionItem {
    sale_item_type: Option<String>,
    sale_item_id: Option<u64>,
    band_name: Option<String>,
    item_title: Option<String>,
    album_title: Option<String>,
    item_url: Option<String>,
    num_streamable_tracks: Option<u32>,
    is_preorder: Option<bool>,
    token: Option<String>,
}

impl BandcampClient {
    pub fn new(cfg: BandcampConfig) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(600))
            .user_agent("cratehound/0.1 (+https://github.com/rv32ima/cratehound)")
            .build()?;
        Ok(Self {
            cfg,
            http,
            cache: Arc::new(Mutex::new(BandcampCache::default())),
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    fn load_cookie(&self) -> Result<String> {
        let raw = if let Some(path) = &self.cfg.identity_cookie_file {
            fs::read_to_string(path).with_context(|| {
                format!(
                    "failed to read bandcamp identity_cookie_file {}",
                    path.display()
                )
            })?
        } else if let Some(inline) = &self.cfg.identity_cookie {
            inline.clone()
        } else {
            bail!("bandcamp requires identity_cookie or identity_cookie_file");
        };
        let trimmed = raw.trim();
        let val = trimmed.strip_prefix("identity=").unwrap_or(trimmed).trim();
        if val.is_empty() {
            bail!("bandcamp identity cookie is empty");
        }
        Ok(val.to_string())
    }

    pub fn health(&self) -> BandcampHealth {
        if !self.cfg.enabled {
            return BandcampHealth {
                enabled: false,
                cookie_present: false,
                collection_count: 0,
                last_sync: None,
                error: None,
            };
        }
        let cookie_res = self.load_cookie();
        let cache = self.cache.lock().unwrap();
        BandcampHealth {
            enabled: true,
            cookie_present: cookie_res.is_ok(),
            collection_count: cache.items.len(),
            last_sync: cache.last_sync.map(|t| t.to_rfc3339()),
            error: cache
                .last_error
                .clone()
                .or_else(|| cookie_res.err().map(|e| e.to_string())),
        }
    }

    pub fn cached_items(&self) -> Vec<BandcampItem> {
        self.cache.lock().unwrap().items.clone()
    }

    pub fn set_lidarr_owned(&self, owned: HashSet<(String, String)>) {
        self.cache.lock().unwrap().lidarr_owned = owned;
    }

    pub fn library_dest_for(&self, item: &BandcampItem) -> PathBuf {
        self.cfg
            .music_dir
            .join(sanitize_path_segment(&item.band_name))
            .join(sanitize_path_segment(&item.album_title))
    }

    pub fn list_collection(
        &self,
        query: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> (Vec<BandcampCollectionEntry>, usize) {
        let q = query.map(|s| s.trim().to_lowercase()).unwrap_or_default();
        let cache = self.cache.lock().unwrap();
        let filtered: Vec<&BandcampItem> = cache
            .items
            .iter()
            .filter(|it| {
                q.is_empty()
                    || it.band_name.to_lowercase().contains(&q)
                    || it.album_title.to_lowercase().contains(&q)
            })
            .collect();
        let total = filtered.len();
        let items = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|it| {
                let dest = self.library_dest_for(it);
                let norm_artist = crate::matcher::normalize_text(&it.band_name);
                let norm_title = crate::matcher::normalize_text(&it.album_title);
                let in_library = dest.exists()
                    || cache
                        .lidarr_owned
                        .contains(&(norm_artist.clone(), norm_title.clone()))
                    || disk_album_dir_exists(&self.cfg.music_dir, &it.band_name, &norm_title);
                BandcampCollectionEntry {
                    item_key: it.item_key.clone(),
                    band_name: it.band_name.clone(),
                    album_title: it.album_title.clone(),
                    item_url: it.item_url.clone(),
                    num_tracks: it.num_tracks,
                    is_preorder: it.is_preorder,
                    in_library,
                    library_path: dest.display().to_string(),
                }
            })
            .collect();
        (items, total)
    }

    /// Refreshes the in-memory cache of purchased Bandcamp albums using the `identity` cookie.
    pub async fn sync_collection(&self) -> Result<usize> {
        let cookie = match self.load_cookie() {
            Ok(c) => c,
            Err(e) => {
                self.cache.lock().unwrap().last_error = Some(e.to_string());
                return Err(e);
            }
        };
        let cookie_header = format!("identity={cookie}");

        let summary_resp = self
            .http
            .get("https://bandcamp.com/api/fan/2/collection_summary")
            .header("Cookie", &cookie_header)
            .send()
            .await
            .context("bandcamp collection_summary request failed")?;
        if !summary_resp.status().is_success() {
            let msg = format!(
                "bandcamp collection_summary returned {} (cookie may be expired)",
                summary_resp.status()
            );
            self.cache.lock().unwrap().last_error = Some(msg.clone());
            bail!(msg);
        }
        let summary: CollectionSummaryResp = summary_resp.json().await?;
        let Some(fan_id) = summary.fan_id else {
            let msg = "bandcamp collection_summary returned no fan_id (invalid or expired identity cookie)".to_string();
            self.cache.lock().unwrap().last_error = Some(msg.clone());
            bail!(msg);
        };

        let mut all_items = Vec::new();
        let mut seen_keys = HashSet::new();
        let mut older_than_token = format!("{}:0:a::", Utc::now().timestamp() + 86_400);

        for _ in 0..200 {
            let payload = serde_json::json!({
                "fan_id": fan_id,
                "older_than_token": older_than_token,
                "count": 100,
            });
            let resp = self
                .http
                .post("https://bandcamp.com/api/fancollection/1/collection_items")
                .header("Cookie", &cookie_header)
                .json(&payload)
                .send()
                .await
                .context("bandcamp collection_items request failed")?;
            if !resp.status().is_success() {
                let msg = format!("bandcamp collection_items returned {}", resp.status());
                self.cache.lock().unwrap().last_error = Some(msg.clone());
                bail!(msg);
            }
            let page: CollectionItemsResp = resp.json().await?;
            let page_empty = page.items.is_empty();
            // Bandcamp's top-level `last_token` can lag behind the actual end of the page
            // (it sometimes points to item #20 even when `count: 100` returns 100 items),
            // causing 80-item overlaps on every page. Prefer the last item's own token and
            // deduplicate by `item_key` as a belt-and-suspenders guard.
            let last_item_token = page.items.iter().rev().find_map(|i| i.token.clone());
            for raw in page.items {
                let Some(st) = raw.sale_item_type else {
                    continue;
                };
                let Some(sid) = raw.sale_item_id else {
                    continue;
                };
                let key = format!("{st}{sid}");
                if !seen_keys.insert(key.clone()) {
                    continue;
                }
                let Some(redownload_url) = page.redownload_urls.get(&key).cloned() else {
                    continue;
                };
                let band_name = raw.band_name.unwrap_or_default();
                let album_title = raw.album_title.or(raw.item_title).unwrap_or_default();
                if band_name.is_empty() || album_title.is_empty() {
                    continue;
                }
                all_items.push(BandcampItem {
                    item_key: key,
                    band_name,
                    album_title,
                    item_url: raw.item_url,
                    redownload_url,
                    num_tracks: raw.num_streamable_tracks,
                    is_preorder: raw.is_preorder.unwrap_or(false),
                });
            }

            if !page.more_available || page_empty {
                break;
            }
            let Some(next_token) = last_item_token.or(page.last_token) else {
                break;
            };
            if next_token == older_than_token {
                break;
            }
            older_than_token = next_token;
        }

        let count = all_items.len();
        {
            let mut cache = self.cache.lock().unwrap();
            cache.items = all_items;
            cache.last_sync = Some(Utc::now());
            cache.last_error = None;
        }
        info!(count, "bandcamp collection sync complete");
        Ok(count)
    }

    /// Downloads and extracts a purchased Bandcamp album from its `redownload_url` into `staging_dir`.
    pub async fn download_album(&self, redownload_url: &str, staging_dir: &Path) -> Result<PathBuf> {
        let cookie = self.load_cookie()?;
        let cookie_header = format!("identity={cookie}");

        let page_resp = self
            .http
            .get(redownload_url)
            .header("Cookie", &cookie_header)
            .send()
            .await
            .context("failed fetching bandcamp redownload page")?;
        if !page_resp.status().is_success() {
            bail!(
                "bandcamp redownload page returned {}",
                page_resp.status()
            );
        }
        let html = page_resp.text().await?;
        let blob_json = extract_data_blob(&html)
            .ok_or_else(|| anyhow::anyhow!("failed to locate data-blob JSON on bandcamp download page"))?;
        let blob: serde_json::Value = serde_json::from_str(&blob_json)
            .context("invalid JSON in bandcamp data-blob")?;

        let dl_url = pick_download_url(&blob, &self.cfg.format).ok_or_else(|| {
            anyhow::anyhow!(
                "no download url found for format '{}' in bandcamp data-blob",
                self.cfg.format
            )
        })?;

        debug!(url = %dl_url, "resolved bandcamp download url");
        let resolved_url = resolve_statdownload(&self.http, &cookie_header, &dl_url).await?;

        fs::create_dir_all(staging_dir)?;
        let dl_resp = self
            .http
            .get(&resolved_url)
            .header("Cookie", &cookie_header)
            .send()
            .await
            .context("failed downloading bandcamp archive")?;
        if !dl_resp.status().is_success() {
            bail!("bandcamp archive download returned {}", dl_resp.status());
        }

        let content_type = dl_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let bytes = dl_resp.bytes().await?;

        // Single-track purchases on Bandcamp sometimes download directly as a raw .flac/.mp3 instead of a .zip.
        let is_zip = content_type.contains("zip")
            || (bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04");

        if is_zip {
            let zip_path = staging_dir.join("bandcamp.zip");
            fs::write(&zip_path, &bytes)?;
            let dir_owned = staging_dir.to_path_buf();
            let zip_owned = zip_path.clone();
            tokio::task::spawn_blocking(move || extract_zip(&zip_owned, &dir_owned)).await??;
            let _ = fs::remove_file(&zip_path);
        } else {
            let ext = if self.cfg.format.starts_with("mp3") {
                "mp3"
            } else {
                &self.cfg.format
            };
            let track_path = staging_dir.join(format!("01 - track.{ext}"));
            fs::write(&track_path, &bytes)?;
        }

        Ok(staging_dir.to_path_buf())
    }
}

async fn resolve_statdownload(http: &Client, cookie_header: &str, url: &str) -> Result<String> {
    // Bandcamp's download URLs can be polled via statdownload if they're being generated on-demand.
    if !url.contains("/download/") {
        return Ok(url.to_string());
    }
    let stat_url = url.replacen("/download/", "/statdownload/", 1);
    for _ in 0..10 {
        let resp = http
            .get(&stat_url)
            .header("Cookie", cookie_header)
            .header("Accept", "application/json")
            .send()
            .await;
        if let Ok(r) = resp
            && r.status().is_success()
            && let Ok(val) = r.json::<serde_json::Value>().await
        {
            if let Some(ready) = val.get("download_url").and_then(|v| v.as_str()) {
                return Ok(ready.to_string());
            }
            if val.get("result").and_then(|v| v.as_str()) == Some("ok") {
                return Ok(url.to_string());
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    Ok(url.to_string())
}

fn pick_download_url(blob: &serde_json::Value, preferred: &str) -> Option<String> {
    let items = blob.get("digital_items")?.as_array()?;
    let downloads = items.first()?.get("downloads")?.as_object()?;
    let order = [preferred, "flac", "wav", "alac", "mp3-320"];
    for fmt in order {
        if let Some(url) = downloads
            .get(fmt)
            .and_then(|v| v.get("url"))
            .and_then(|v| v.as_str())
        {
            return Some(url.to_string());
        }
    }
    None
}

fn extract_data_blob(html: &str) -> Option<String> {
    let marker = "data-blob=\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let raw = &rest[..end];
    Some(
        raw.replace("&quot;", "\"")
            .replace("&amp;", "&")
            .replace("&#39;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">"),
    )
}

fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = dest_dir.join(name);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out_file = File::create(&out_path)?;
        io::copy(&mut entry, &mut out_file)?;
    }
    Ok(())
}

pub fn sanitize_path_segment(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "Unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Checks if `<music_dir>/<Artist>/` contains an album folder matching `norm_title`
/// (ignoring Lidarr's `(YYYY)` suffix via `normalize_text`).
fn disk_album_dir_exists(music_dir: &Path, artist: &str, norm_title: &str) -> bool {
    let artist_dir = music_dir.join(sanitize_path_segment(artist));
    let Ok(entries) = fs::read_dir(&artist_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        if entry.path().is_dir()
            && let Some(name) = entry.file_name().to_str()
            && crate::matcher::normalize_text(name) == norm_title
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_unescapes_data_blob() {
        let html = r#"<div id="pagedata" data-blob="{&quot;digital_items&quot;:[{&quot;downloads&quot;:{&quot;flac&quot;:{&quot;url&quot;:&quot;https://p4.bcbits.com/download/album?a=1&amp;b=2&quot;}}}]}"></div>"#;
        let blob_str = extract_data_blob(html).unwrap();
        let val: serde_json::Value = serde_json::from_str(&blob_str).unwrap();
        assert_eq!(
            pick_download_url(&val, "flac").as_deref(),
            Some("https://p4.bcbits.com/download/album?a=1&b=2")
        );
    }
}
