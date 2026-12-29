use crate::workers::AppState;
use chrono::Utc;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI8, AtomicU64, Ordering};
use std::time::Instant;

pub const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

pub struct Metrics {
    started_at: Instant,

    lidarr_sync_ok: AtomicU64,
    lidarr_sync_err: AtomicU64,
    lidarr_sync_last_ok_ts: AtomicU64,

    bandcamp_sync_ok: AtomicU64,
    bandcamp_sync_err: AtomicU64,
    bandcamp_sync_last_ok_ts: AtomicU64,

    slskd_circuit_trips: AtomicU64,
    tidal_circuit_trips: AtomicU64,

    transcode_pass: AtomicU64,
    transcode_warn: AtomicU64,
    transcode_reject: AtomicU64,
    transcode_error: AtomicU64,

    manual_import_retries: AtomicU64,

    /// -1 = unknown / disabled, 0 = disconnected / unreachable, 1 = connected
    slskd_connected: AtomicI8,

    http_requests: Mutex<BTreeMap<(String, u16), u64>>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            lidarr_sync_ok: AtomicU64::new(0),
            lidarr_sync_err: AtomicU64::new(0),
            lidarr_sync_last_ok_ts: AtomicU64::new(0),
            bandcamp_sync_ok: AtomicU64::new(0),
            bandcamp_sync_err: AtomicU64::new(0),
            bandcamp_sync_last_ok_ts: AtomicU64::new(0),
            slskd_circuit_trips: AtomicU64::new(0),
            tidal_circuit_trips: AtomicU64::new(0),
            transcode_pass: AtomicU64::new(0),
            transcode_warn: AtomicU64::new(0),
            transcode_reject: AtomicU64::new(0),
            transcode_error: AtomicU64::new(0),
            manual_import_retries: AtomicU64::new(0),
            slskd_connected: AtomicI8::new(-1),
            http_requests: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn record_sync(&self, source: &str, ok: bool) {
        let now_ts = Utc::now().timestamp().max(0) as u64;
        match (source, ok) {
            ("lidarr", true) => {
                self.lidarr_sync_ok.fetch_add(1, Ordering::Relaxed);
                self.lidarr_sync_last_ok_ts.store(now_ts, Ordering::Relaxed);
            }
            ("lidarr", false) => {
                self.lidarr_sync_err.fetch_add(1, Ordering::Relaxed);
            }
            ("bandcamp", true) => {
                self.bandcamp_sync_ok.fetch_add(1, Ordering::Relaxed);
                self.bandcamp_sync_last_ok_ts
                    .store(now_ts, Ordering::Relaxed);
            }
            ("bandcamp", false) => {
                self.bandcamp_sync_err.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    pub fn inc_circuit_trip(&self, source: &str) {
        match source {
            "slskd" => {
                self.slskd_circuit_trips.fetch_add(1, Ordering::Relaxed);
            }
            "tidal" => {
                self.tidal_circuit_trips.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    pub fn inc_transcode_check(&self, result: &str) {
        match result {
            "pass" => {
                self.transcode_pass.fetch_add(1, Ordering::Relaxed);
            }
            "warn" => {
                self.transcode_warn.fetch_add(1, Ordering::Relaxed);
            }
            "reject" => {
                self.transcode_reject.fetch_add(1, Ordering::Relaxed);
            }
            "error" => {
                self.transcode_error.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    pub fn inc_manual_import_retry(&self) {
        self.manual_import_retries.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_slskd_connected(&self, connected: bool) {
        self.slskd_connected
            .store(if connected { 1 } else { 0 }, Ordering::Relaxed);
    }

    pub fn record_http_request(&self, method: &str, status: u16) {
        let mut map = self.http_requests.lock().unwrap();
        *map.entry((method.to_string(), status)).or_insert(0) += 1;
    }

    pub fn render(&self, state: &AppState) -> String {
        let mut out = String::with_capacity(4096);

        // Build info & uptime
        write_header(
            &mut out,
            "cratehound_info",
            "Cratehound build and version metadata.",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_info{{version=\"{}\"}} 1",
            escape_label(env!("CARGO_PKG_VERSION"))
        );

        write_header(
            &mut out,
            "cratehound_uptime_seconds",
            "Process uptime in seconds.",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_uptime_seconds {:.3}",
            self.started_at.elapsed().as_secs_f64()
        );

        // SQLite snapshot
        if let Ok(snap) = state.db.metrics_snapshot() {
            write_header(
                &mut out,
                "cratehound_albums",
                "Current number of indexed Lidarr albums by status.",
                "gauge",
            );
            for (status, count) in [
                ("wanted", snap.albums.wanted),
                ("searching", snap.albums.searching),
                ("downloading", snap.albums.downloading),
                ("importing", snap.albums.importing),
                ("imported", snap.albums.imported),
                ("backoff", snap.albums.backoff),
                ("ignored", snap.albums.ignored),
                ("failed", snap.albums.failed),
            ] {
                let _ = writeln!(out, "cratehound_albums{{status=\"{status}\"}} {count}");
            }

            write_header(
                &mut out,
                "cratehound_albums_total",
                "Total number of indexed Lidarr albums.",
                "gauge",
            );
            let _ = writeln!(out, "cratehound_albums_total {}", snap.albums.total);

            // Persisted search history counts (strictly monotonic for completed outcomes)
            write_header(
                &mut out,
                "cratehound_searches_total",
                "Total completed searches recorded in SQLite by source and outcome.",
                "counter",
            );
            for (source, outcome, count) in &snap.searches_by_source_outcome {
                if outcome == "running" {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "cratehound_searches_total{{source=\"{}\",outcome=\"{}\"}} {}",
                    escape_label(source),
                    escape_label(outcome),
                    count
                );
            }

            // Downloads: active gauge + terminal counters
            let mut active_by_source: BTreeMap<&str, i64> = BTreeMap::new();
            for src in ["bandcamp", "tidal", "slskd"] {
                active_by_source.insert(src, 0);
            }
            for (source, status, count) in &snap.downloads_by_source_status {
                if status == "downloading" || status == "importing" {
                    *active_by_source.entry(source.as_str()).or_insert(0) += *count;
                }
            }

            write_header(
                &mut out,
                "cratehound_downloads_active",
                "Currently active downloads (downloading or importing) by source.",
                "gauge",
            );
            for (source, count) in active_by_source {
                let _ = writeln!(
                    out,
                    "cratehound_downloads_active{{source=\"{}\"}} {}",
                    escape_label(source),
                    count
                );
            }

            write_header(
                &mut out,
                "cratehound_downloads_max_concurrent",
                "Configured maximum concurrent downloads.",
                "gauge",
            );
            let _ = writeln!(
                out,
                "cratehound_downloads_max_concurrent {}",
                state.cfg.matching.max_concurrent_downloads
            );

            write_header(
                &mut out,
                "cratehound_downloads_completed_total",
                "Total completed downloads recorded in SQLite by source and terminal status.",
                "counter",
            );
            for (source, status, count) in &snap.downloads_by_source_status {
                if status != "imported" && status != "failed" {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "cratehound_downloads_completed_total{{source=\"{}\",status=\"{}\"}} {}",
                    escape_label(source),
                    escape_label(status),
                    count
                );
            }

            write_header(
                &mut out,
                "cratehound_download_bytes_transferred_total",
                "Total bytes transferred across downloads by source.",
                "counter",
            );
            for (source, bytes) in &snap.bytes_transferred_by_source {
                let _ = writeln!(
                    out,
                    "cratehound_download_bytes_transferred_total{{source=\"{}\"}} {}",
                    escape_label(source),
                    (*bytes).max(0)
                );
            }

            // Denylist entries
            let mut deny_counts: BTreeMap<&str, i64> = BTreeMap::new();
            deny_counts.insert("user", 0);
            deny_counts.insert("directory", 0);
            for (kind, count) in &snap.denylist_by_kind {
                deny_counts.insert(kind.as_str(), *count);
            }
            write_header(
                &mut out,
                "cratehound_denylist_entries",
                "Number of entries in the denylist by kind.",
                "gauge",
            );
            for (kind, count) in deny_counts {
                let _ = writeln!(
                    out,
                    "cratehound_denylist_entries{{kind=\"{}\"}} {}",
                    escape_label(kind),
                    count
                );
            }
        }

        // Rate limiter & circuit breakers
        let rl = state.limiter.status();
        write_header(
            &mut out,
            "cratehound_paused",
            "Whether automated searching is currently paused (1 = paused, 0 = active).",
            "gauge",
        );
        let _ = writeln!(out, "cratehound_paused {}", bool_to_u8(rl.paused));

        write_header(
            &mut out,
            "cratehound_source_ready",
            "Whether a source is currently eligible to accept work (1 = ready, 0 = blocked/cooling down).",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_source_ready{{source=\"slskd\"}} {}",
            bool_to_u8(rl.ready_for_slskd)
        );
        let _ = writeln!(
            out,
            "cratehound_source_ready{{source=\"tidal\"}} {}",
            bool_to_u8(rl.tidal.ready)
        );

        write_header(
            &mut out,
            "cratehound_circuit_breaker_open",
            "Whether a source circuit breaker is currently open (1 = open, 0 = closed).",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_circuit_breaker_open{{source=\"slskd\"}} {}",
            bool_to_u8(rl.circuit_open)
        );
        let _ = writeln!(
            out,
            "cratehound_circuit_breaker_open{{source=\"tidal\"}} {}",
            bool_to_u8(rl.tidal.circuit_open)
        );

        write_header(
            &mut out,
            "cratehound_circuit_breaker_consecutive_failures",
            "Current consecutive failure count for each source circuit breaker.",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_circuit_breaker_consecutive_failures{{source=\"slskd\"}} {}",
            rl.consecutive_failures
        );
        let _ = writeln!(
            out,
            "cratehound_circuit_breaker_consecutive_failures{{source=\"tidal\"}} {}",
            rl.tidal.consecutive_failures
        );

        write_header(
            &mut out,
            "cratehound_circuit_breaker_trips_total",
            "Total number of times a source circuit breaker has tripped since process start.",
            "counter",
        );
        let _ = writeln!(
            out,
            "cratehound_circuit_breaker_trips_total{{source=\"slskd\"}} {}",
            self.slskd_circuit_trips.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_circuit_breaker_trips_total{{source=\"tidal\"}} {}",
            self.tidal_circuit_trips.load(Ordering::Relaxed)
        );

        write_header(
            &mut out,
            "cratehound_rate_limit_used",
            "Current rolling-window rate limit usage (slskd searches / tidal downloads).",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_used{{source=\"slskd\",window=\"hour\"}} {}",
            rl.searches_last_hour
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_used{{source=\"slskd\",window=\"day\"}} {}",
            rl.searches_last_day
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_used{{source=\"tidal\",window=\"hour\"}} {}",
            rl.tidal.downloads_last_hour
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_used{{source=\"tidal\",window=\"day\"}} {}",
            rl.tidal.downloads_last_day
        );

        write_header(
            &mut out,
            "cratehound_rate_limit_max",
            "Configured rolling-window rate limit cap.",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_max{{source=\"slskd\",window=\"hour\"}} {}",
            rl.max_searches_per_hour
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_max{{source=\"slskd\",window=\"day\"}} {}",
            rl.max_searches_per_day
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_max{{source=\"tidal\",window=\"hour\"}} {}",
            rl.tidal.max_downloads_per_hour
        );
        let _ = writeln!(
            out,
            "cratehound_rate_limit_max{{source=\"tidal\",window=\"day\"}} {}",
            rl.tidal.max_downloads_per_day
        );

        // Source configuration / cached health (no live upstream HTTP calls on scrape)
        let tidal_health = state.tidal.health();
        let bandcamp_health = state.bandcamp.health();

        write_header(
            &mut out,
            "cratehound_source_enabled",
            "Whether each download source is enabled in configuration.",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_source_enabled{{source=\"slskd\"}} {}",
            bool_to_u8(state.slskd.is_some())
        );
        let _ = writeln!(
            out,
            "cratehound_source_enabled{{source=\"tidal\"}} {}",
            bool_to_u8(tidal_health.enabled)
        );
        let _ = writeln!(
            out,
            "cratehound_source_enabled{{source=\"bandcamp\"}} {}",
            bool_to_u8(bandcamp_health.enabled)
        );

        let slskd_conn = self.slskd_connected.load(Ordering::Relaxed);
        if slskd_conn >= 0 {
            write_header(
                &mut out,
                "cratehound_slskd_connected",
                "Last observed slskd Soulseek connection state (1 = connected, 0 = disconnected/unreachable).",
                "gauge",
            );
            let _ = writeln!(out, "cratehound_slskd_connected {slskd_conn}");
        }

        write_header(
            &mut out,
            "cratehound_bandcamp_collection_items",
            "Number of albums cached from the Bandcamp collection.",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_bandcamp_collection_items {}",
            bandcamp_health.collection_count
        );

        // Sync loops
        write_header(
            &mut out,
            "cratehound_sync_runs_total",
            "Total sync loop executions by source and result.",
            "counter",
        );
        let _ = writeln!(
            out,
            "cratehound_sync_runs_total{{source=\"lidarr\",result=\"ok\"}} {}",
            self.lidarr_sync_ok.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_sync_runs_total{{source=\"lidarr\",result=\"error\"}} {}",
            self.lidarr_sync_err.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_sync_runs_total{{source=\"bandcamp\",result=\"ok\"}} {}",
            self.bandcamp_sync_ok.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_sync_runs_total{{source=\"bandcamp\",result=\"error\"}} {}",
            self.bandcamp_sync_err.load(Ordering::Relaxed)
        );

        write_header(
            &mut out,
            "cratehound_sync_last_success_timestamp_seconds",
            "Unix timestamp of the last successful sync (0 if none since startup).",
            "gauge",
        );
        let _ = writeln!(
            out,
            "cratehound_sync_last_success_timestamp_seconds{{source=\"lidarr\"}} {}",
            self.lidarr_sync_last_ok_ts.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_sync_last_success_timestamp_seconds{{source=\"bandcamp\"}} {}",
            self.bandcamp_sync_last_ok_ts.load(Ordering::Relaxed)
        );

        // Transcode checks & manual import retries
        write_header(
            &mut out,
            "cratehound_transcode_checks_total",
            "Total FLAC spectral transcode checks performed by outcome.",
            "counter",
        );
        let _ = writeln!(
            out,
            "cratehound_transcode_checks_total{{result=\"pass\"}} {}",
            self.transcode_pass.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_transcode_checks_total{{result=\"warn\"}} {}",
            self.transcode_warn.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_transcode_checks_total{{result=\"reject\"}} {}",
            self.transcode_reject.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "cratehound_transcode_checks_total{{result=\"error\"}} {}",
            self.transcode_error.load(Ordering::Relaxed)
        );

        write_header(
            &mut out,
            "cratehound_manual_import_retries_total",
            "Total Lidarr ManualImport fallback retries triggered.",
            "counter",
        );
        let _ = writeln!(
            out,
            "cratehound_manual_import_retries_total {}",
            self.manual_import_retries.load(Ordering::Relaxed)
        );

        // HTTP requests
        let http_map = self.http_requests.lock().unwrap();
        if !http_map.is_empty() {
            write_header(
                &mut out,
                "cratehound_http_requests_total",
                "Total HTTP requests handled by the web server.",
                "counter",
            );
            for ((method, status), count) in http_map.iter() {
                let _ = writeln!(
                    out,
                    "cratehound_http_requests_total{{method=\"{}\",status=\"{}\"}} {}",
                    escape_label(method),
                    status,
                    count
                );
            }
        }

        out
    }
}

fn write_header(out: &mut String, name: &str, help: &str, kind: &str) {
    let _ = writeln!(out, "# HELP {name} {help}");
    let _ = writeln!(out, "# TYPE {name} {kind}");
}

fn bool_to_u8(b: bool) -> u8 {
    if b { 1 } else { 0 }
}

fn escape_label(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            c => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bandcamp::BandcampClient;
    use crate::config::{Config, LidarrConfig};
    use crate::db::Database;
    use crate::lidarr::LidarrClient;
    use crate::notify::DiscordNotifier;
    use crate::rate_limit::SearchRateLimiter;
    use crate::tidal::TidalClient;
    use std::path::PathBuf;
    use std::sync::Arc;
    use tokio::sync::Notify;

    fn test_state() -> AppState {
        let cfg = Arc::new(Config {
            server: Default::default(),
            database: Default::default(),
            lidarr: LidarrConfig {
                url: "http://127.0.0.1:8686".to_string(),
                api_key: Some("test-key".to_string()),
                api_key_file: None,
                slskd_download_dir: PathBuf::from("/tmp/slskd"),
                tidal_download_dir: None,
                bandcamp_download_dir: None,
                sync_interval_secs: 300,
                include_cutoff_unmet: false,
            },
            slskd: Default::default(),
            tidal: Default::default(),
            bandcamp: Default::default(),
            rate_limit: Default::default(),
            matching: Default::default(),
            transcode_check: Default::default(),
            notifications: Default::default(),
            sources: vec![],
        });
        let db = Database::open_in_memory().unwrap();
        let lidarr = LidarrClient::new(cfg.lidarr.url.clone(), "test-key".to_string()).unwrap();
        let tidal = TidalClient::new(cfg.tidal.clone()).unwrap();
        let bandcamp = BandcampClient::new(cfg.bandcamp.clone()).unwrap();
        let limiter = SearchRateLimiter::new(cfg.rate_limit.clone(), cfg.tidal.clone(), db.clone());
        let notifier = DiscordNotifier::new(&cfg.notifications, None);
        let metrics = Arc::new(Metrics::new());

        AppState {
            cfg,
            db,
            lidarr,
            slskd: None,
            tidal,
            bandcamp,
            limiter,
            notifier,
            metrics,
            sync_notify: Arc::new(Notify::new()),
            bandcamp_sync_notify: Arc::new(Notify::new()),
        }
    }

    #[test]
    fn escapes_prometheus_labels() {
        assert_eq!(escape_label("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }

    #[test]
    fn renders_db_and_in_process_metrics() {
        let state = test_state();
        state
            .db
            .upsert_wanted_album(1, 10, "Jane Remover", "Revengeseekerz", None, &[], false)
            .unwrap();
        let sid = state
            .db
            .record_search_start(1, "slskd", "jane remover revengeseekerz", None)
            .unwrap();
        state
            .db
            .record_search_finish(sid, 4, 2, "picked", None)
            .unwrap();
        let dl_id = state
            .db
            .create_download(1, None, "slskd", "peer1", "/music/album", None, &[], 1000)
            .unwrap();
        state
            .db
            .update_download_progress(dl_id, 1000, 1000, true)
            .unwrap();
        state.db.finish_download(dl_id, "imported", None).unwrap();
        state
            .db
            .add_denylist("user", "badpeer", None, "transcode")
            .unwrap();

        state.metrics.record_sync("lidarr", true);
        state.metrics.inc_circuit_trip("slskd");
        state.metrics.inc_transcode_check("reject");
        state.metrics.inc_manual_import_retry();
        state.metrics.set_slskd_connected(true);
        state.metrics.record_http_request("GET", 200);

        let body = state.metrics.render(&state);

        assert!(body.contains("cratehound_albums{status=\"wanted\"} 1\n"));
        assert!(body.contains("cratehound_albums_total 1\n"));
        assert!(body.contains("cratehound_searches_total{source=\"slskd\",outcome=\"picked\"} 1\n"));
        assert!(
            body.contains("cratehound_downloads_completed_total{source=\"slskd\",status=\"imported\"} 1\n")
        );
        assert!(body.contains("cratehound_download_bytes_transferred_total{source=\"slskd\"} 1000\n"));
        assert!(body.contains("cratehound_denylist_entries{kind=\"user\"} 1\n"));
        assert!(body.contains("cratehound_sync_runs_total{source=\"lidarr\",result=\"ok\"} 1\n"));
        assert!(body.contains("cratehound_circuit_breaker_trips_total{source=\"slskd\"} 1\n"));
        assert!(body.contains("cratehound_transcode_checks_total{result=\"reject\"} 1\n"));
        assert!(body.contains("cratehound_manual_import_retries_total 1\n"));
        assert!(body.contains("cratehound_slskd_connected 1\n"));
        assert!(body.contains("cratehound_http_requests_total{method=\"GET\",status=\"200\"} 1\n"));
    }
}
