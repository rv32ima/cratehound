use crate::config::TidalConfig;
use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

#[derive(Clone)]
pub struct TidalClient {
    cfg: TidalConfig,
    http: Client,
}

#[derive(Debug, Clone, Serialize)]
pub struct TidalHealth {
    pub enabled: bool,
    pub auth_present: bool,
    pub tiddl_bin: String,
    pub quality: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TiddlAuthFile {
    token: Option<String>,
    access_token: Option<String>,
    country_code: Option<String>,
    expires_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct TidalSearchResponse {
    #[serde(default)]
    items: Vec<TidalAlbumItem>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct TidalMediaMetadata {
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalAlbumItem {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub number_of_tracks: u32,
    pub audio_quality: Option<String>,
    #[serde(default)]
    pub audio_modes: Vec<String>,
    #[serde(default)]
    pub media_metadata: TidalMediaMetadata,
    pub release_date: Option<String>,
    pub artist: Option<TidalArtist>,
    #[serde(default)]
    pub artists: Vec<TidalArtist>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TidalArtist {
    pub name: String,
}

impl TidalAlbumItem {
    pub fn primary_artist(&self) -> String {
        if let Some(a) = &self.artist {
            return a.name.clone();
        }
        if let Some(a) = self.artists.first() {
            return a.name.clone();
        }
        String::new()
    }
}

impl TidalClient {
    pub fn new(cfg: TidalConfig) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self { cfg, http })
    }

    pub fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    fn auth_file_path(&self) -> PathBuf {
        self.cfg.tiddl_path.join("auth.json")
    }

    fn load_auth(&self) -> Result<(String, String, Option<i64>)> {
        let path = self.auth_file_path();
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("missing tiddl auth file at {}", path.display()))?;
        let parsed: TiddlAuthFile = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;
        let token = parsed
            .token
            .or(parsed.access_token)
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("no token/access_token in {}", path.display()))?;
        let cc = parsed
            .country_code
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| self.cfg.country_code.clone());
        Ok((token, cc, parsed.expires_at))
    }

    pub async fn refresh_auth(&self) -> Result<()> {
        let output = Command::new(&self.cfg.tiddl_bin)
            .env("TIDDL_PATH", &self.cfg.tiddl_path)
            .args(["auth", "refresh", "--force"])
            .output()
            .await
            .with_context(|| {
                format!(
                    "failed to spawn tiddl binary '{}' for auth refresh",
                    self.cfg.tiddl_bin.display()
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            bail!(
                "tiddl auth refresh failed ({}): {} {}",
                output.status,
                stderr.trim(),
                stdout.trim()
            );
        }
        Ok(())
    }

    pub fn health(&self) -> TidalHealth {
        if !self.cfg.enabled {
            return TidalHealth {
                enabled: false,
                auth_present: false,
                tiddl_bin: self.cfg.tiddl_bin.display().to_string(),
                quality: self.cfg.quality.clone(),
                error: None,
            };
        }
        match self.load_auth() {
            Ok(_) => TidalHealth {
                enabled: true,
                auth_present: true,
                tiddl_bin: self.cfg.tiddl_bin.display().to_string(),
                quality: self.cfg.quality.clone(),
                error: None,
            },
            Err(e) => TidalHealth {
                enabled: true,
                auth_present: false,
                tiddl_bin: self.cfg.tiddl_bin.display().to_string(),
                quality: self.cfg.quality.clone(),
                error: Some(e.to_string()),
            },
        }
    }

    pub async fn search_albums(&self, query: &str) -> Result<Vec<TidalAlbumItem>> {
        let (mut token, mut country_code, expires_at) = self.load_auth()?;

        // Proactively refresh if token expires within 5 minutes.
        if let Some(exp) = expires_at
            && chrono::Utc::now().timestamp() + 300 >= exp
        {
            tracing::info!("tidal access token expiring soon, running tiddl auth refresh");
            if let Err(e) = self.refresh_auth().await {
                tracing::warn!(error = %e, "proactive tiddl auth refresh failed");
            } else if let Ok((t, cc, _)) = self.load_auth() {
                token = t;
                country_code = cc;
            }
        }

        let resp = self
            .http
            .get("https://api.tidal.com/v1/search/albums")
            .header("Authorization", format!("Bearer {token}"))
            .query(&[
                ("query", query),
                ("countryCode", country_code.as_str()),
                ("limit", "10"),
            ])
            .send()
            .await
            .context("tidal album search request failed")?;

        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            tracing::info!("tidal search returned 401, refreshing token via tiddl and retrying");
            self.refresh_auth().await?;
            let (new_token, new_cc, _) = self.load_auth()?;
            let retry = self
                .http
                .get("https://api.tidal.com/v1/search/albums")
                .header("Authorization", format!("Bearer {new_token}"))
                .query(&[
                    ("query", query),
                    ("countryCode", new_cc.as_str()),
                    ("limit", "10"),
                ])
                .send()
                .await
                .context("tidal album search retry failed")?;
            if !retry.status().is_success() {
                let status = retry.status();
                let text = retry.text().await.unwrap_or_default();
                bail!("tidal search returned {status} after token refresh: {text}");
            }
            let body: TidalSearchResponse = retry.json().await?;
            return Ok(body.items);
        }

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("tidal search returned {status}: {text}");
        }
        let body: TidalSearchResponse = resp.json().await?;
        Ok(body.items)
    }

    /// Runs `tiddl download` into a dedicated per-download staging folder.
    /// Returns the relative subdirectory inside `staging_dir` that directly contains
    /// the downloaded audio files (so Lidarr's DownloadedAlbumsScan gets a clean
    /// `<Artist> - <Album>` directory with audio files at top level).
    pub async fn download_album(&self, tidal_album_id_or_url: &str, staging_dir: &Path) -> Result<PathBuf> {
        fs::create_dir_all(staging_dir).with_context(|| {
            format!(
                "failed to create tidal staging dir {}",
                staging_dir.display()
            )
        })?;

        let target = normalize_tidal_target(tidal_album_id_or_url);
        let staging_str = staging_dir.display().to_string();

        let output = Command::new(&self.cfg.tiddl_bin)
            .env("TIDDL_PATH", &self.cfg.tiddl_path)
            .args([
                "download",
                "--track-quality",
                &self.cfg.quality,
                "--path",
                &staging_str,
                "--output",
                "{album.artist} - {album.title}/{item.volume:02d}-{item.number:02d} - {item.title}",
                "url",
                &target,
            ])
            .output()
            .await
            .with_context(|| {
                format!(
                    "failed to spawn tiddl binary '{}'",
                    self.cfg.tiddl_bin.display()
                )
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            bail!(
                "tiddl exited with {}: {} {}",
                output.status,
                stderr.trim(),
                stdout.trim()
            );
        }

        let audio_dir = find_audio_dir(staging_dir)?.ok_or_else(|| {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::anyhow!(
                "tiddl exited 0 but downloaded no audio files into {} (stdout: {}, stderr: {})",
                staging_dir.display(),
                stdout.trim(),
                stderr.trim()
            )
        })?;

        let rel = audio_dir
            .strip_prefix(staging_dir)
            .unwrap_or(Path::new(""))
            .to_path_buf();
        Ok(rel)
    }
}

fn find_audio_dir(root: &Path) -> Result<Option<PathBuf>> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut subdirs = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                subdirs.push(path);
            } else if is_audio_file(&path) {
                return Ok(Some(dir));
            }
        }
        stack.extend(subdirs);
    }
    Ok(None)
}

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_lowercase().as_str(),
                "flac" | "m4a" | "mp3" | "wav" | "ogg" | "opus" | "aac" | "alac"
            )
        })
        .unwrap_or(false)
}

pub fn normalize_tidal_target(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("album/")
    {
        trimmed.to_string()
    } else {
        format!("album/{trimmed}")
    }
}
