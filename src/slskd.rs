use crate::db::CandidateFile;
use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone)]
pub struct SlskdClient {
    base_url: String,
    api_key: String,
    http: Client,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationState {
    pub version: Option<SlskdVersion>,
    pub server: Option<SlskdServerState>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdVersion {
    pub current: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdServerState {
    pub state: Option<String>,
    pub is_connected: Option<bool>,
    pub is_logged_in: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchState {
    pub is_complete: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub username: String,
    #[serde(default)]
    pub has_free_upload_slot: bool,
    #[serde(default)]
    pub upload_speed: u64,
    #[serde(default)]
    pub queue_length: u32,
    #[serde(default)]
    pub files: Vec<SlskdFile>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdFile {
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    pub bit_rate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
    pub length: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserTransfers {
    pub username: String,
    #[serde(default)]
    pub directories: Vec<DirectoryTransfer>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryTransfer {
    #[serde(default)]
    pub files: Vec<FileTransfer>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTransfer {
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub bytes_transferred: u64,
    #[serde(default)]
    pub state: String,
}

impl SlskdClient {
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

    pub async fn application_state(&self) -> Result<ApplicationState> {
        let url = format!("{}/api/v0/application", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await
            .context("slskd application state request failed")?;
        if !resp.status().is_success() {
            bail!("slskd /api/v0/application returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn is_connected_and_logged_in(&self) -> Result<bool> {
        let st = self.application_state().await?;
        let srv = st.server.unwrap_or(SlskdServerState {
            state: None,
            is_connected: Some(false),
            is_logged_in: Some(false),
        });
        Ok(srv.is_connected.unwrap_or(false) && srv.is_logged_in.unwrap_or(false))
    }

    pub async fn start_search(&self, search_text: &str, timeout_ms: u64) -> Result<String> {
        let id = Uuid::new_v4().to_string();
        let url = format!("{}/api/v0/searches", self.base_url);
        let payload = serde_json::json!({
            "id": id,
            "searchText": search_text,
            "searchTimeout": timeout_ms,
            "filterResponses": true
        });
        let resp = self
            .http
            .post(&url)
            .header("X-API-Key", &self.api_key)
            .json(&payload)
            .send()
            .await
            .context("slskd start_search request failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("slskd start_search failed ({status}): {text}");
        }
        Ok(id)
    }

    pub async fn get_search(&self, search_id: &str) -> Result<SearchState> {
        let url = format!("{}/api/v0/searches/{}", self.base_url, search_id);
        let resp = self
            .http
            .get(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("slskd get_search returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn get_search_responses(&self, search_id: &str) -> Result<Vec<SearchResponse>> {
        let url = format!("{}/api/v0/searches/{}/responses", self.base_url, search_id);
        let resp = self
            .http
            .get(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("slskd get_search_responses returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn delete_search(&self, search_id: &str) -> Result<()> {
        let url = format!("{}/api/v0/searches/{}", self.base_url, search_id);
        let _ = self
            .http
            .delete(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await;
        Ok(())
    }

    pub async fn enqueue_download(&self, username: &str, files: &[CandidateFile]) -> Result<()> {
        let url = format!(
            "{}/api/v0/transfers/downloads/{}",
            self.base_url,
            urlencoding_segment(username)
        );
        let payload: Vec<serde_json::Value> = files
            .iter()
            .map(|f| serde_json::json!({ "filename": f.filename, "size": f.size }))
            .collect();
        let resp = self
            .http
            .post(&url)
            .header("X-API-Key", &self.api_key)
            .json(&payload)
            .send()
            .await
            .context("slskd enqueue_download failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("slskd enqueue_download failed ({status}): {text}");
        }
        Ok(())
    }

    pub async fn get_downloads(&self) -> Result<Vec<UserTransfers>> {
        let url = format!("{}/api/v0/transfers/downloads", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("slskd get_downloads returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn cancel_download(&self, username: &str, transfer_id: &str) -> Result<()> {
        let url = format!(
            "{}/api/v0/transfers/downloads/{}/{}?remove=true",
            self.base_url,
            urlencoding_segment(username),
            transfer_id
        );
        let _ = self
            .http
            .delete(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await;
        Ok(())
    }
}

fn urlencoding_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
