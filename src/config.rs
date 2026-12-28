use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub database: DatabaseConfig,
    pub lidarr: LidarrConfig,
    #[serde(default)]
    pub slskd: SlskdConfig,
    #[serde(default)]
    pub tidal: TidalConfig,
    #[serde(default)]
    pub bandcamp: BandcampConfig,
    #[serde(default)]
    pub rate_limit: RateLimitConfig,
    #[serde(default)]
    pub matching: MatchingConfig,
    #[serde(default)]
    pub transcode_check: TranscodeCheckConfig,
    #[serde(default)]
    pub notifications: NotificationsConfig,
    /// Ordered list of enabled sources to try for each album, e.g. ["tidal", "slskd"].
    #[serde(default = "default_sources")]
    pub sources: Vec<SourceKind>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NotificationsConfig {
    pub discord_webhook_url: Option<String>,
    pub discord_webhook_url_file: Option<PathBuf>,
    /// Label included in alert titles (e.g. "peer2peer", "pawpatch").
    pub hostname: Option<String>,
    /// Minimum seconds between duplicate alerts of the same alert key.
    #[serde(default = "default_notify_cooldown_secs")]
    pub cooldown_secs: u64,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            discord_webhook_url: None,
            discord_webhook_url_file: None,
            hostname: None,
            cooldown_secs: default_notify_cooldown_secs(),
        }
    }
}

fn default_notify_cooldown_secs() -> u64 {
    900
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscodeAction {
    Reject,
    Warn,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TranscodeCheckConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_transcode_action")]
    pub action: TranscodeAction,
    /// Flag FLACs with a sharp brickwall spectral cutoff below this frequency (Hz).
    #[serde(default = "default_min_cutoff_hz")]
    pub min_cutoff_hz: f64,
    /// Minimum dB drop across the cutoff shelf to consider it a lossy brickwall.
    #[serde(default = "default_min_cliff_db")]
    pub min_cliff_db: f64,
    /// Post-cutoff band must be at or below this dBFS level.
    #[serde(default = "default_max_noise_floor_db")]
    pub max_noise_floor_db: f64,
    /// Reference 12-15 kHz band must be at least this loud (dBFS) to judge a track.
    #[serde(default = "default_min_reference_db")]
    pub min_reference_db: f64,
    /// Number of FLAC tracks per album to sample.
    #[serde(default = "default_sample_tracks")]
    pub sample_tracks: usize,
}

impl Default for TranscodeCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            action: default_transcode_action(),
            min_cutoff_hz: default_min_cutoff_hz(),
            min_cliff_db: default_min_cliff_db(),
            max_noise_floor_db: default_max_noise_floor_db(),
            min_reference_db: default_min_reference_db(),
            sample_tracks: default_sample_tracks(),
        }
    }
}

fn default_transcode_action() -> TranscodeAction {
    TranscodeAction::Reject
}
fn default_min_cutoff_hz() -> f64 {
    19_500.0
}
fn default_min_cliff_db() -> f64 {
    28.0
}
fn default_max_noise_floor_db() -> f64 {
    -72.0
}
fn default_min_reference_db() -> f64 {
    -55.0
}
fn default_sample_tracks() -> usize {
    3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Bandcamp,
    Tidal,
    Slskd,
}

fn default_sources() -> Vec<SourceKind> {
    vec![SourceKind::Tidal, SourceKind::Slskd]
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    #[serde(default = "default_listen")]
    pub listen: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
        }
    }
}

fn default_listen() -> String {
    "127.0.0.1:8265".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DatabaseConfig {
    #[serde(default = "default_db_path")]
    pub path: PathBuf,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: default_db_path(),
        }
    }
}

fn default_db_path() -> PathBuf {
    PathBuf::from("/var/lib/cratehound/cratehound.db")
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LidarrConfig {
    pub url: String,
    pub api_key: Option<String>,
    pub api_key_file: Option<PathBuf>,
    /// Path where Lidarr sees slskd completed downloads (often same as slskd.download_dir).
    pub slskd_download_dir: PathBuf,
    /// Path where Lidarr sees tiddl completed downloads (defaults to tidal.download_dir).
    pub tidal_download_dir: Option<PathBuf>,
    /// Path where Lidarr sees bandcamp extracted downloads (defaults to bandcamp.download_dir).
    pub bandcamp_download_dir: Option<PathBuf>,
    #[serde(default = "default_sync_interval_secs")]
    pub sync_interval_secs: u64,
    #[serde(default)]
    pub include_cutoff_unmet: bool,
}

fn default_sync_interval_secs() -> u64 {
    300
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SlskdConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_slskd_url")]
    pub url: String,
    pub api_key: Option<String>,
    pub api_key_file: Option<PathBuf>,
    #[serde(default = "default_slskd_download_dir")]
    pub download_dir: PathBuf,
    #[serde(default = "default_search_timeout_ms")]
    pub search_timeout_ms: u64,
    #[serde(default = "default_true")]
    pub delete_searches: bool,
    #[serde(default = "default_stalled_timeout_secs")]
    pub stalled_timeout_secs: u64,
    #[serde(default = "default_remote_queue_timeout_secs")]
    pub remote_queue_timeout_secs: u64,
}

impl Default for SlskdConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            url: default_slskd_url(),
            api_key: None,
            api_key_file: None,
            download_dir: default_slskd_download_dir(),
            search_timeout_ms: default_search_timeout_ms(),
            delete_searches: true,
            stalled_timeout_secs: default_stalled_timeout_secs(),
            remote_queue_timeout_secs: default_remote_queue_timeout_secs(),
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_slskd_url() -> String {
    "http://127.0.0.1:5030".to_string()
}
fn default_slskd_download_dir() -> PathBuf {
    PathBuf::from("/media/downloads/slskd/complete")
}
fn default_search_timeout_ms() -> u64 {
    15_000
}
fn default_stalled_timeout_secs() -> u64 {
    1800
}
fn default_remote_queue_timeout_secs() -> u64 {
    600
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TidalConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Path to the `tiddl` binary (defaults to "tiddl" on PATH).
    #[serde(default = "default_tiddl_bin")]
    pub tiddl_bin: PathBuf,
    /// Directory containing tiddl's `auth.json` and `config.toml` (passed as TIDDL_PATH).
    #[serde(default = "default_tiddl_path")]
    pub tiddl_path: PathBuf,
    /// Directory where tiddl downloads albums before Lidarr imports them.
    #[serde(default = "default_tidal_download_dir")]
    pub download_dir: PathBuf,
    /// Quality passed to `tiddl`: low, normal, high (16-bit FLAC), max (Hi-Res FLAC).
    #[serde(default = "default_tidal_quality")]
    pub quality: String,
    /// ISO country code for Tidal search API (e.g. "US").
    #[serde(default = "default_tidal_country")]
    pub country_code: String,
    /// Minimum seconds between Tidal API searches/downloads.
    #[serde(default = "default_tidal_search_interval_secs")]
    pub min_search_interval_secs: u64,
    /// Additional random jitter (0..=jitter_secs) added to each Tidal interval.
    #[serde(default = "default_jitter_secs")]
    pub jitter_secs: u64,
    /// Hard cap on Tidal downloads per rolling 60-minute window.
    #[serde(default = "default_tidal_max_dls_per_hour")]
    pub max_downloads_per_hour: u32,
    /// Hard cap on Tidal downloads per rolling 24-hour window.
    #[serde(default = "default_tidal_max_dls_per_day")]
    pub max_downloads_per_day: u32,
    /// Maximum concurrent `tiddl` download processes.
    #[serde(default = "default_tidal_max_concurrent")]
    pub max_concurrent_downloads: usize,
    /// Consecutive Tidal errors before tripping the Tidal circuit breaker.
    #[serde(default = "default_circuit_breaker_failures")]
    pub circuit_breaker_failures: u32,
    /// Seconds to pause Tidal after the circuit breaker trips (or on HTTP 429).
    #[serde(default = "default_tidal_cooldown_secs")]
    pub circuit_breaker_cooldown_secs: u64,
    /// Minimum title+artist similarity score (0.0..1.0) to accept a Tidal album match.
    #[serde(default = "default_tidal_min_match_score")]
    pub min_match_score: f64,
}

impl Default for TidalConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            tiddl_bin: default_tiddl_bin(),
            tiddl_path: default_tiddl_path(),
            download_dir: default_tidal_download_dir(),
            quality: default_tidal_quality(),
            country_code: default_tidal_country(),
            min_search_interval_secs: default_tidal_search_interval_secs(),
            jitter_secs: default_jitter_secs(),
            max_downloads_per_hour: default_tidal_max_dls_per_hour(),
            max_downloads_per_day: default_tidal_max_dls_per_day(),
            max_concurrent_downloads: default_tidal_max_concurrent(),
            circuit_breaker_failures: default_circuit_breaker_failures(),
            circuit_breaker_cooldown_secs: default_tidal_cooldown_secs(),
            min_match_score: default_tidal_min_match_score(),
        }
    }
}

fn default_tiddl_bin() -> PathBuf {
    PathBuf::from("tiddl")
}
fn default_tiddl_path() -> PathBuf {
    PathBuf::from("/var/lib/cratehound/tiddl")
}
fn default_tidal_download_dir() -> PathBuf {
    PathBuf::from("/media/downloads/tiddl")
}
fn default_tidal_quality() -> String {
    "high".to_string()
}
fn default_tidal_country() -> String {
    "US".to_string()
}
fn default_tidal_search_interval_secs() -> u64 {
    30
}
fn default_tidal_max_dls_per_hour() -> u32 {
    20
}
fn default_tidal_max_dls_per_day() -> u32 {
    150
}
fn default_tidal_max_concurrent() -> usize {
    1
}
fn default_tidal_cooldown_secs() -> u64 {
    1800
}
fn default_tidal_min_match_score() -> f64 {
    0.80
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BandcampConfig {
    #[serde(default)]
    pub enabled: bool,
    pub identity_cookie: Option<String>,
    pub identity_cookie_file: Option<PathBuf>,
    #[serde(default = "default_bandcamp_download_dir")]
    pub download_dir: PathBuf,
    /// Root music library directory for direct (non-Lidarr) Bandcamp pulls.
    #[serde(default = "default_bandcamp_music_dir")]
    pub music_dir: PathBuf,
    /// Preferred download format: flac, wav, alac, mp3-320.
    #[serde(default = "default_bandcamp_format")]
    pub format: String,
    #[serde(default = "default_bandcamp_sync_interval_secs")]
    pub sync_interval_secs: u64,
    #[serde(default = "default_tidal_min_match_score")]
    pub min_match_score: f64,
}

impl Default for BandcampConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            identity_cookie: None,
            identity_cookie_file: None,
            download_dir: default_bandcamp_download_dir(),
            music_dir: default_bandcamp_music_dir(),
            format: default_bandcamp_format(),
            sync_interval_secs: default_bandcamp_sync_interval_secs(),
            min_match_score: default_tidal_min_match_score(),
        }
    }
}

fn default_bandcamp_download_dir() -> PathBuf {
    PathBuf::from("/media/downloads/bandcamp")
}
fn default_bandcamp_music_dir() -> PathBuf {
    PathBuf::from("/media/music")
}
fn default_bandcamp_format() -> String {
    "flac".to_string()
}
fn default_bandcamp_sync_interval_secs() -> u64 {
    900
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RateLimitConfig {
    /// Minimum seconds between consecutive Soulseek searches.
    #[serde(default = "default_min_search_interval_secs")]
    pub min_search_interval_secs: u64,
    /// Additional random jitter (0..=jitter_secs) added to each Soulseek search interval.
    #[serde(default = "default_jitter_secs")]
    pub jitter_secs: u64,
    /// Hard cap on Soulseek searches per rolling 60-minute window.
    #[serde(default = "default_max_searches_per_hour")]
    pub max_searches_per_hour: u32,
    /// Hard cap on Soulseek searches per rolling 24-hour window.
    #[serde(default = "default_max_searches_per_day")]
    pub max_searches_per_day: u32,
    /// Consecutive slskd search errors before tripping the circuit breaker.
    #[serde(default = "default_circuit_breaker_failures")]
    pub circuit_breaker_failures: u32,
    /// Seconds to pause Soulseek searching after the circuit breaker trips.
    #[serde(default = "default_circuit_breaker_cooldown_secs")]
    pub circuit_breaker_cooldown_secs: u64,
    /// Per-album exponential backoff schedule in hours on search misses.
    #[serde(default = "default_backoff_hours")]
    pub backoff_hours: Vec<u64>,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            min_search_interval_secs: default_min_search_interval_secs(),
            jitter_secs: default_jitter_secs(),
            max_searches_per_hour: default_max_searches_per_hour(),
            max_searches_per_day: default_max_searches_per_day(),
            circuit_breaker_failures: default_circuit_breaker_failures(),
            circuit_breaker_cooldown_secs: default_circuit_breaker_cooldown_secs(),
            backoff_hours: default_backoff_hours(),
        }
    }
}

fn default_min_search_interval_secs() -> u64 {
    45
}
fn default_jitter_secs() -> u64 {
    15
}
fn default_max_searches_per_hour() -> u32 {
    40
}
fn default_max_searches_per_day() -> u32 {
    400
}
fn default_circuit_breaker_failures() -> u32 {
    3
}
fn default_circuit_breaker_cooldown_secs() -> u64 {
    900
}
fn default_backoff_hours() -> Vec<u64> {
    vec![24, 72, 168, 336, 720]
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MatchingConfig {
    #[serde(default = "default_allowed_extensions")]
    pub allowed_extensions: Vec<String>,
    /// Ordered from highest preference to lowest.
    #[serde(default = "default_allowed_extensions")]
    pub preferred_extensions: Vec<String>,
    #[serde(default = "default_min_track_match_ratio")]
    pub min_track_match_ratio: f64,
    #[serde(default = "default_min_peer_upload_speed")]
    pub min_peer_upload_speed: u64,
    #[serde(default = "default_max_peer_queue")]
    pub max_peer_queue: u32,
    #[serde(default = "default_max_concurrent_downloads")]
    pub max_concurrent_downloads: usize,
    #[serde(default)]
    pub ignored_users: Vec<String>,
}

impl Default for MatchingConfig {
    fn default() -> Self {
        Self {
            allowed_extensions: default_allowed_extensions(),
            preferred_extensions: default_allowed_extensions(),
            min_track_match_ratio: default_min_track_match_ratio(),
            min_peer_upload_speed: default_min_peer_upload_speed(),
            max_peer_queue: default_max_peer_queue(),
            max_concurrent_downloads: default_max_concurrent_downloads(),
            ignored_users: Vec::new(),
        }
    }
}

fn default_allowed_extensions() -> Vec<String> {
    vec![
        "flac".to_string(),
        "wav".to_string(),
        "mp3".to_string(),
        "m4a".to_string(),
    ]
}
fn default_min_track_match_ratio() -> f64 {
    0.55
}
fn default_min_peer_upload_speed() -> u64 {
    500_000
}
fn default_max_peer_queue() -> u32 {
    50
}
fn default_max_concurrent_downloads() -> usize {
    4
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("failed to parse TOML config {}", path.display()))?;
        Ok(cfg)
    }

    pub fn lidarr_api_key(&self) -> Result<String> {
        resolve_secret(&self.lidarr.api_key, &self.lidarr.api_key_file, "lidarr")
    }

    pub fn slskd_api_key(&self) -> Result<String> {
        resolve_secret(&self.slskd.api_key, &self.slskd.api_key_file, "slskd")
    }

    pub fn discord_webhook_url(&self) -> Result<Option<String>> {
        if self.notifications.discord_webhook_url.is_none()
            && self.notifications.discord_webhook_url_file.is_none()
        {
            return Ok(None);
        }
        resolve_secret(
            &self.notifications.discord_webhook_url,
            &self.notifications.discord_webhook_url_file,
            "discord_webhook_url",
        )
        .map(Some)
    }

    pub fn lidarr_tidal_download_dir(&self) -> PathBuf {
        self.lidarr
            .tidal_download_dir
            .clone()
            .unwrap_or_else(|| self.tidal.download_dir.clone())
    }

    pub fn lidarr_bandcamp_download_dir(&self) -> PathBuf {
        self.lidarr
            .bandcamp_download_dir
            .clone()
            .unwrap_or_else(|| self.bandcamp.download_dir.clone())
    }
}

fn resolve_secret(inline: &Option<String>, file: &Option<PathBuf>, label: &str) -> Result<String> {
    if let Some(path) = file {
        let s = fs::read_to_string(path)
            .with_context(|| format!("failed to read {label} api_key_file {}", path.display()))?;
        let trimmed = s.trim().to_string();
        if trimmed.is_empty() {
            bail!("{label} api_key_file {} is empty", path.display());
        }
        return Ok(trimmed);
    }
    if let Some(k) = inline {
        let trimmed = k.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    bail!("{label} requires either api_key or api_key_file");
}
