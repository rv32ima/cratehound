use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    notify_tx: broadcast::Sender<()>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackInfo {
    pub title: String,
    pub track_number: u32,
    pub disc_number: u32,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumRecord {
    pub lidarr_album_id: i64,
    pub lidarr_artist_id: i64,
    pub artist_name: String,
    pub album_title: String,
    pub release_date: Option<String>,
    pub track_count: i64,
    pub status: String,
    pub search_attempts: i64,
    pub last_searched_at: Option<String>,
    pub next_eligible_at: Option<String>,
    pub manual_priority: bool,
    pub last_error: Option<String>,
    pub tracks: Vec<TrackInfo>,
    pub updated_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateFile {
    pub filename: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub format_score: f64,
    pub track_match_score: f64,
    pub track_count_score: f64,
    pub speed_score: f64,
    pub slot_score: f64,
    pub queue_penalty: f64,
    pub total: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateRecord {
    pub id: i64,
    pub lidarr_album_id: i64,
    pub search_id: i64,
    pub source: String,
    pub username: String,
    pub directory: String,
    pub external_id: Option<String>,
    pub files: Vec<CandidateFile>,
    pub score: f64,
    pub score_breakdown: ScoreBreakdown,
    pub format_summary: String,
    pub track_match_ratio: f64,
    pub matched_tracks: i64,
    pub total_files: i64,
    pub total_bytes: i64,
    pub upload_speed: i64,
    pub queue_length: i64,
    pub has_free_slot: bool,
    pub selected: bool,
    pub rejected_reason: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHistoryRecord {
    pub id: i64,
    pub lidarr_album_id: i64,
    pub source: String,
    pub query: String,
    pub external_search_id: Option<String>,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub response_count: i64,
    pub candidate_count: i64,
    pub outcome: String,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub id: i64,
    pub lidarr_album_id: i64,
    pub artist_name: String,
    pub album_title: String,
    pub candidate_id: Option<i64>,
    pub source: String,
    pub username: String,
    pub directory: String,
    pub external_id: Option<String>,
    pub files: Vec<CandidateFile>,
    pub status: String,
    pub bytes_total: i64,
    pub bytes_transferred: i64,
    pub import_path: Option<String>,
    pub lidarr_command_id: Option<i64>,
    pub started_at: String,
    pub last_progress_at: String,
    pub completed_at: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DenylistEntry {
    pub id: i64,
    pub kind: String,
    pub username: String,
    pub directory: Option<String>,
    pub reason: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub level: String,
    pub album_id: Option<i64>,
    pub message: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusCounts {
    pub wanted: i64,
    pub searching: i64,
    pub downloading: i64,
    pub importing: i64,
    pub imported: i64,
    pub backoff: i64,
    pub ignored: i64,
    pub failed: i64,
    pub total: i64,
}

#[derive(Debug, Clone)]
pub struct DbMetricsSnapshot {
    pub albums: StatusCounts,
    pub searches_by_source_outcome: Vec<(String, String, i64)>,
    pub downloads_by_source_status: Vec<(String, String, i64)>,
    pub bytes_transferred_by_source: Vec<(String, i64)>,
    pub denylist_by_kind: Vec<(String, i64)>,
}

pub struct NewCandidate {
    pub lidarr_album_id: i64,
    pub search_id: i64,
    pub source: String,
    pub username: String,
    pub directory: String,
    pub external_id: Option<String>,
    pub files: Vec<CandidateFile>,
    pub score: f64,
    pub score_breakdown: ScoreBreakdown,
    pub format_summary: String,
    pub track_match_ratio: f64,
    pub matched_tracks: i64,
    pub total_files: i64,
    pub total_bytes: i64,
    pub upload_speed: i64,
    pub queue_length: i64,
    pub has_free_slot: bool,
    pub selected: bool,
    pub rejected_reason: Option<String>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create db dir {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;

        let (notify_tx, _) = broadcast::channel(64);
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            notify_tx,
        };
        db.migrate()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let (notify_tx, _) = broadcast::channel(64);
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            notify_tx,
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.notify_tx.subscribe()
    }

    pub fn notify(&self) {
        let _ = self.notify_tx.send(());
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS albums (
                lidarr_album_id INTEGER PRIMARY KEY,
                lidarr_artist_id INTEGER NOT NULL,
                artist_name TEXT NOT NULL,
                album_title TEXT NOT NULL,
                release_date TEXT,
                track_count INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'wanted',
                search_attempts INTEGER NOT NULL DEFAULT 0,
                last_searched_at TEXT,
                next_eligible_at TEXT,
                manual_priority INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                tracks_json TEXT NOT NULL DEFAULT '[]',
                updated_at TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_albums_status_next ON albums(status, next_eligible_at);

            CREATE TABLE IF NOT EXISTS search_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                lidarr_album_id INTEGER NOT NULL,
                source TEXT NOT NULL,
                query TEXT NOT NULL,
                external_search_id TEXT,
                started_at TEXT NOT NULL,
                completed_at TEXT,
                response_count INTEGER NOT NULL DEFAULT 0,
                candidate_count INTEGER NOT NULL DEFAULT 0,
                outcome TEXT NOT NULL DEFAULT 'running',
                error_message TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_search_history_source_started ON search_history(source, started_at);
            CREATE INDEX IF NOT EXISTS idx_search_history_album ON search_history(lidarr_album_id);

            CREATE TABLE IF NOT EXISTS candidates (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                lidarr_album_id INTEGER NOT NULL,
                search_id INTEGER NOT NULL,
                source TEXT NOT NULL,
                username TEXT NOT NULL,
                directory TEXT NOT NULL,
                external_id TEXT,
                files_json TEXT NOT NULL,
                score REAL NOT NULL,
                score_breakdown_json TEXT NOT NULL,
                format_summary TEXT NOT NULL,
                track_match_ratio REAL NOT NULL,
                matched_tracks INTEGER NOT NULL,
                total_files INTEGER NOT NULL,
                total_bytes INTEGER NOT NULL,
                upload_speed INTEGER NOT NULL,
                queue_length INTEGER NOT NULL,
                has_free_slot INTEGER NOT NULL,
                selected INTEGER NOT NULL DEFAULT 0,
                rejected_reason TEXT,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_candidates_album ON candidates(lidarr_album_id, score DESC);

            CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                lidarr_album_id INTEGER NOT NULL,
                candidate_id INTEGER,
                source TEXT NOT NULL,
                username TEXT NOT NULL,
                directory TEXT NOT NULL,
                external_id TEXT,
                files_json TEXT NOT NULL,
                status TEXT NOT NULL,
                bytes_total INTEGER NOT NULL DEFAULT 0,
                bytes_transferred INTEGER NOT NULL DEFAULT 0,
                import_path TEXT,
                lidarr_command_id INTEGER,
                started_at TEXT NOT NULL,
                last_progress_at TEXT NOT NULL,
                completed_at TEXT,
                error_message TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_downloads_status ON downloads(status);
            CREATE INDEX IF NOT EXISTS idx_downloads_album ON downloads(lidarr_album_id);

            CREATE TABLE IF NOT EXISTS denylist (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                username TEXT NOT NULL,
                directory TEXT,
                reason TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_denylist_unique ON denylist(kind, username, COALESCE(directory, ''));

            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                level TEXT NOT NULL,
                album_id INTEGER,
                message TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_created ON events(id DESC);
            "#,
        )?;
        Ok(())
    }

    pub fn log_event(&self, level: &str, album_id: Option<i64>, message: &str) {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO events (level, album_id, message, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![level, album_id, message, now],
        );
        // Keep the rolling log bounded to the last 2000 rows.
        let _ = conn.execute(
            "DELETE FROM events WHERE id NOT IN (SELECT id FROM events ORDER BY id DESC LIMIT 2000)",
            [],
        );
        drop(conn);
        self.notify();
    }

    pub fn list_events(&self, limit: i64) -> Result<Vec<EventRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, level, album_id, message, created_at FROM events ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |row| {
            Ok(EventRecord {
                id: row.get(0)?,
                level: row.get(1)?,
                album_id: row.get(2)?,
                message: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_wanted_album(
        &self,
        lidarr_album_id: i64,
        lidarr_artist_id: i64,
        artist_name: &str,
        album_title: &str,
        release_date: Option<&str>,
        tracks: &[TrackInfo],
        has_files_in_lidarr: bool,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let tracks_json = serde_json::to_string(tracks)?;
        let track_count = tracks.len() as i64;
        let has_files_int: i64 = if has_files_in_lidarr { 1 } else { 0 };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO albums (
                lidarr_album_id, lidarr_artist_id, artist_name, album_title,
                release_date, track_count, status, tracks_json, updated_at, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'wanted', ?7, ?8, ?8)
            ON CONFLICT(lidarr_album_id) DO UPDATE SET
                lidarr_artist_id = excluded.lidarr_artist_id,
                artist_name = excluded.artist_name,
                album_title = excluded.album_title,
                release_date = excluded.release_date,
                track_count = CASE WHEN excluded.track_count > 0 THEN excluded.track_count ELSE albums.track_count END,
                tracks_json = CASE WHEN excluded.track_count > 0 THEN excluded.tracks_json ELSE albums.tracks_json END,
                status = CASE WHEN albums.status = 'imported' AND ?9 = 0 THEN 'wanted' ELSE albums.status END,
                updated_at = excluded.updated_at
            "#,
            params![
                lidarr_album_id,
                lidarr_artist_id,
                artist_name,
                album_title,
                release_date,
                track_count,
                tracks_json,
                now,
                has_files_int
            ],
        )?;
        Ok(())
    }

    pub fn mark_missing_no_longer_wanted(&self, active_ids: &[i64]) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT lidarr_album_id FROM albums WHERE status NOT IN ('imported', 'ignored')",
        )?;
        let existing: Vec<i64> = stmt
            .query_map([], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        drop(stmt);

        let active_set: std::collections::HashSet<i64> = active_ids.iter().copied().collect();
        let mut updated = 0usize;
        for id in existing {
            if !active_set.contains(&id) {
                conn.execute(
                    "UPDATE albums SET status = 'imported', last_error = NULL, manual_priority = 0, updated_at = ?1 WHERE lidarr_album_id = ?2",
                    params![now, id],
                )?;
                updated += 1;
            }
        }
        Ok(updated)
    }

    pub fn get_album(&self, lidarr_album_id: i64) -> Result<Option<AlbumRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT lidarr_album_id, lidarr_artist_id, artist_name, album_title, release_date,
                   track_count, status, search_attempts, last_searched_at, next_eligible_at,
                   manual_priority, last_error, tracks_json, updated_at, created_at
            FROM albums WHERE lidarr_album_id = ?1
            "#,
            params![lidarr_album_id],
            row_to_album,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_albums(
        &self,
        status: Option<&str>,
        query: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AlbumRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            r#"
            SELECT lidarr_album_id, lidarr_artist_id, artist_name, album_title, release_date,
                   track_count, status, search_attempts, last_searched_at, next_eligible_at,
                   manual_priority, last_error, tracks_json, updated_at, created_at
            FROM albums WHERE 1=1
            "#,
        );
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status
            && !st.is_empty()
            && st != "all"
        {
            sql.push_str(" AND status = ?");
            bind_vals.push(st.to_string().into());
        }
        if let Some(q) = query
            && !q.trim().is_empty()
        {
            sql.push_str(" AND (LOWER(artist_name) LIKE ? OR LOWER(album_title) LIKE ?)");
            let pat = format!("%{}%", q.trim().to_lowercase());
            bind_vals.push(pat.clone().into());
            bind_vals.push(pat.into());
        }
        sql.push_str(
            " ORDER BY manual_priority DESC, CASE status WHEN 'searching' THEN 0 WHEN 'downloading' THEN 1 WHEN 'importing' THEN 2 WHEN 'wanted' THEN 3 WHEN 'backoff' THEN 4 WHEN 'failed' THEN 5 WHEN 'ignored' THEN 6 ELSE 7 END, updated_at DESC LIMIT ? OFFSET ?",
        );
        bind_vals.push(limit.into());
        bind_vals.push(offset.into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_vals), row_to_album)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn next_eligible_album(&self) -> Result<Option<AlbumRecord>> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT lidarr_album_id, lidarr_artist_id, artist_name, album_title, release_date,
                   track_count, status, search_attempts, last_searched_at, next_eligible_at,
                   manual_priority, last_error, tracks_json, updated_at, created_at
            FROM albums
            WHERE (status IN ('wanted', 'backoff') AND (next_eligible_at IS NULL OR next_eligible_at <= ?1))
               OR (manual_priority = 1 AND status NOT IN ('searching', 'downloading', 'importing', 'imported', 'ignored'))
            ORDER BY manual_priority DESC,
                     CASE WHEN search_attempts = 0 THEN 0 ELSE 1 END,
                     COALESCE(next_eligible_at, '1970-01-01T00:00:00Z') ASC,
                     created_at ASC
            LIMIT 1
            "#,
            params![now],
            row_to_album,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_album_status(
        &self,
        lidarr_album_id: i64,
        status: &str,
        last_error: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE albums SET status = ?1, last_error = ?2, updated_at = ?3 WHERE lidarr_album_id = ?4",
            params![status, last_error, now, lidarr_album_id],
        )?;
        drop(conn);
        self.notify();
        Ok(())
    }

    pub fn apply_album_backoff(
        &self,
        lidarr_album_id: i64,
        backoff_hours: &[u64],
        reason: &str,
    ) -> Result<DateTime<Utc>> {
        let now = Utc::now();
        let conn = self.conn.lock().unwrap();
        let attempts: i64 = conn
            .query_row(
                "SELECT search_attempts FROM albums WHERE lidarr_album_id = ?1",
                params![lidarr_album_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let next_attempts = attempts + 1;
        let idx = ((next_attempts - 1).max(0) as usize)
            .min(backoff_hours.len().saturating_sub(1));
        let hours = backoff_hours.get(idx).copied().unwrap_or(24) as i64;
        let next_eligible = now + Duration::hours(hours);

        conn.execute(
            r#"
            UPDATE albums
            SET status = 'backoff',
                search_attempts = ?1,
                last_searched_at = ?2,
                next_eligible_at = ?3,
                manual_priority = 0,
                last_error = ?4,
                updated_at = ?2
            WHERE lidarr_album_id = ?5
            "#,
            params![
                next_attempts,
                now.to_rfc3339(),
                next_eligible.to_rfc3339(),
                reason,
                lidarr_album_id
            ],
        )?;
        Ok(next_eligible)
    }

    pub fn defer_album(
        &self,
        lidarr_album_id: i64,
        defer_secs: i64,
        reason: &str,
    ) -> Result<()> {
        let now = Utc::now();
        let next_eligible = now + Duration::seconds(defer_secs.max(30));
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            UPDATE albums
            SET status = 'wanted',
                next_eligible_at = ?1,
                manual_priority = 0,
                last_error = ?2,
                updated_at = ?3
            WHERE lidarr_album_id = ?4
            "#,
            params![
                next_eligible.to_rfc3339(),
                reason,
                now.to_rfc3339(),
                lidarr_album_id
            ],
        )?;
        drop(conn);
        self.notify();
        Ok(())
    }

    pub fn had_recent_source_no_match(
        &self,
        lidarr_album_id: i64,
        source: &str,
        within_secs: i64,
    ) -> Result<bool> {
        let cutoff = (Utc::now() - Duration::seconds(within_secs)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            r#"
            SELECT COUNT(*) FROM search_history
            WHERE lidarr_album_id = ?1
              AND source = ?2
              AND outcome = 'no_match'
              AND started_at >= ?3
            "#,
            params![lidarr_album_id, source, cutoff],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    /// Returns true if we have already attempted a download of this exact
    /// `(source, external_id)` for this `lidarr_album_id`, preventing infinite
    /// re-download loops when a mismatched release imports into the wrong album.
    pub fn has_attempted_external_id(
        &self,
        lidarr_album_id: i64,
        source: &str,
        external_id: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            r#"
            SELECT COUNT(*) FROM downloads
            WHERE lidarr_album_id = ?1
              AND source = ?2
              AND (external_id = ?3 OR directory = ?3)
            "#,
            params![lidarr_album_id, source, external_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn mark_album_searched(&self, lidarr_album_id: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE albums SET search_attempts = search_attempts + 1, last_searched_at = ?1, manual_priority = 0, updated_at = ?1 WHERE lidarr_album_id = ?2",
            params![now, lidarr_album_id],
        )?;
        Ok(())
    }

    pub fn queue_album_manual(&self, lidarr_album_id: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE albums SET status = 'wanted', manual_priority = 1, next_eligible_at = NULL, last_error = NULL, updated_at = ?1 WHERE lidarr_album_id = ?2",
            params![now, lidarr_album_id],
        )?;
        Ok(())
    }

    pub fn reset_album_backoff(&self, lidarr_album_id: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE albums SET status = 'wanted', search_attempts = 0, next_eligible_at = NULL, last_error = NULL, updated_at = ?1 WHERE lidarr_album_id = ?2",
            params![now, lidarr_album_id],
        )?;
        Ok(())
    }

    pub fn set_album_ignored(&self, lidarr_album_id: i64, ignored: bool) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let status = if ignored { "ignored" } else { "wanted" };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE albums SET status = ?1, manual_priority = 0, updated_at = ?2 WHERE lidarr_album_id = ?3",
            params![status, now, lidarr_album_id],
        )?;
        Ok(())
    }

    /// Marks in-process downloads (`tidal`, `bandcamp`) left in `downloading` state
    /// after a process restart as `failed` and resets their albums to `wanted` so
    /// concurrency slots are never wedged across restarts.
    pub fn recover_orphaned_downloads(&self) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, lidarr_album_id FROM downloads WHERE status = 'downloading' AND source IN ('tidal', 'bandcamp')",
        )?;
        let orphaned: Vec<(i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        drop(stmt);

        for (dl_id, album_id) in &orphaned {
            conn.execute(
                "UPDATE downloads SET status = 'failed', completed_at = ?1, error_message = 'interrupted by cratehound restart' WHERE id = ?2",
                params![now, dl_id],
            )?;
            if *album_id > 0 {
                conn.execute(
                    "UPDATE albums SET status = 'wanted', next_eligible_at = NULL, last_error = 'download interrupted by restart; requeued', updated_at = ?1 WHERE lidarr_album_id = ?2 AND status = 'downloading'",
                    params![now, album_id],
                )?;
            }
        }
        let count = orphaned.len();
        drop(conn);
        if count > 0 {
            self.notify();
        }
        Ok(count)
    }

    pub fn status_counts(&self) -> Result<StatusCounts> {
        let conn = self.conn.lock().unwrap();
        let mut counts = StatusCounts {
            wanted: 0,
            searching: 0,
            downloading: 0,
            importing: 0,
            imported: 0,
            backoff: 0,
            ignored: 0,
            failed: 0,
            total: 0,
        };
        let mut stmt = conn.prepare("SELECT status, COUNT(*) FROM albums GROUP BY status")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows.flatten() {
            counts.total += row.1;
            match row.0.as_str() {
                "wanted" => counts.wanted = row.1,
                "searching" => counts.searching = row.1,
                "downloading" => counts.downloading = row.1,
                "importing" => counts.importing = row.1,
                "imported" => counts.imported = row.1,
                "backoff" => counts.backoff = row.1,
                "ignored" => counts.ignored = row.1,
                "failed" => counts.failed = row.1,
                _ => {}
            }
        }
        Ok(counts)
    }

    pub fn record_search_start(
        &self,
        lidarr_album_id: i64,
        source: &str,
        query: &str,
        external_search_id: Option<&str>,
    ) -> Result<i64> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO search_history (lidarr_album_id, source, query, external_search_id, started_at, outcome) VALUES (?1, ?2, ?3, ?4, ?5, 'running')",
            params![lidarr_album_id, source, query, external_search_id, now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn record_search_finish(
        &self,
        search_id: i64,
        response_count: i64,
        candidate_count: i64,
        outcome: &str,
        error_message: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE search_history SET completed_at = ?1, response_count = ?2, candidate_count = ?3, outcome = ?4, error_message = ?5 WHERE id = ?6",
            params![now, response_count, candidate_count, outcome, error_message, search_id],
        )?;
        Ok(())
    }

    pub fn searches_in_last_secs(&self, source: &str, secs: i64) -> Result<u32> {
        let since = (Utc::now() - Duration::seconds(secs)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM search_history WHERE source = ?1 AND started_at >= ?2",
            params![source, since],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u32)
    }

    pub fn last_search_at(&self, source: &str) -> Result<Option<DateTime<Utc>>> {
        let conn = self.conn.lock().unwrap();
        let ts: Option<String> = conn
            .query_row(
                "SELECT started_at FROM search_history WHERE source = ?1 ORDER BY id DESC LIMIT 1",
                params![source],
                |r| r.get(0),
            )
            .optional()?;
        Ok(ts.and_then(|s| DateTime::parse_from_rfc3339(&s).ok().map(|d| d.with_timezone(&Utc))))
    }

    pub fn list_album_searches(&self, lidarr_album_id: i64) -> Result<Vec<SearchHistoryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, lidarr_album_id, source, query, external_search_id, started_at, completed_at, response_count, candidate_count, outcome, error_message FROM search_history WHERE lidarr_album_id = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let rows = stmt.query_map(params![lidarr_album_id], |r| {
            Ok(SearchHistoryRecord {
                id: r.get(0)?,
                lidarr_album_id: r.get(1)?,
                source: r.get(2)?,
                query: r.get(3)?,
                external_search_id: r.get(4)?,
                started_at: r.get(5)?,
                completed_at: r.get(6)?,
                response_count: r.get(7)?,
                candidate_count: r.get(8)?,
                outcome: r.get(9)?,
                error_message: r.get(10)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn replace_candidates_for_source(
        &self,
        lidarr_album_id: i64,
        source: &str,
        candidates: &[NewCandidate],
    ) -> Result<Vec<i64>> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM candidates WHERE lidarr_album_id = ?1 AND source = ?2",
            params![lidarr_album_id, source],
        )?;
        let mut ids = Vec::with_capacity(candidates.len());
        for c in candidates {
            let files_json = serde_json::to_string(&c.files)?;
            let breakdown_json = serde_json::to_string(&c.score_breakdown)?;
            conn.execute(
                r#"
                INSERT INTO candidates (
                    lidarr_album_id, search_id, source, username, directory, external_id,
                    files_json, score, score_breakdown_json, format_summary, track_match_ratio,
                    matched_tracks, total_files, total_bytes, upload_speed, queue_length,
                    has_free_slot, selected, rejected_reason, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                "#,
                params![
                    c.lidarr_album_id,
                    c.search_id,
                    c.source,
                    c.username,
                    c.directory,
                    c.external_id,
                    files_json,
                    c.score,
                    breakdown_json,
                    c.format_summary,
                    c.track_match_ratio,
                    c.matched_tracks,
                    c.total_files,
                    c.total_bytes,
                    c.upload_speed,
                    c.queue_length,
                    if c.has_free_slot { 1 } else { 0 },
                    if c.selected { 1 } else { 0 },
                    c.rejected_reason,
                    now
                ],
            )?;
            ids.push(conn.last_insert_rowid());
        }
        Ok(ids)
    }

    pub fn list_album_candidates(&self, lidarr_album_id: i64) -> Result<Vec<CandidateRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, lidarr_album_id, search_id, source, username, directory, external_id,
                   files_json, score, score_breakdown_json, format_summary, track_match_ratio,
                   matched_tracks, total_files, total_bytes, upload_speed, queue_length,
                   has_free_slot, selected, rejected_reason, created_at
            FROM candidates WHERE lidarr_album_id = ?1
            ORDER BY selected DESC, score DESC
            LIMIT 50
            "#,
        )?;
        let rows = stmt.query_map(params![lidarr_album_id], row_to_candidate)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn get_candidate(&self, candidate_id: i64) -> Result<Option<CandidateRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT id, lidarr_album_id, search_id, source, username, directory, external_id,
                   files_json, score, score_breakdown_json, format_summary, track_match_ratio,
                   matched_tracks, total_files, total_bytes, upload_speed, queue_length,
                   has_free_slot, selected, rejected_reason, created_at
            FROM candidates WHERE id = ?1
            "#,
            params![candidate_id],
            row_to_candidate,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn mark_candidate_selected(&self, candidate_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE candidates SET selected = 1 WHERE id = ?1",
            params![candidate_id],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_download(
        &self,
        lidarr_album_id: i64,
        candidate_id: Option<i64>,
        source: &str,
        username: &str,
        directory: &str,
        external_id: Option<&str>,
        files: &[CandidateFile],
        bytes_total: i64,
    ) -> Result<i64> {
        let now = Utc::now().to_rfc3339();
        let files_json = serde_json::to_string(files)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO downloads (
                lidarr_album_id, candidate_id, source, username, directory, external_id,
                files_json, status, bytes_total, bytes_transferred, started_at, last_progress_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'downloading', ?8, 0, ?9, ?9)
            "#,
            params![
                lidarr_album_id,
                candidate_id,
                source,
                username,
                directory,
                external_id,
                files_json,
                bytes_total,
                now
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn active_download_count(&self) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM downloads WHERE status IN ('queued', 'downloading', 'importing')",
            [],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn active_download_count_for_source(&self, source: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM downloads WHERE source = ?1 AND status IN ('queued', 'downloading')",
            params![source],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn downloads_in_last_secs(&self, source: &str, secs: i64) -> Result<u32> {
        let since = (Utc::now() - Duration::seconds(secs)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM downloads WHERE source = ?1 AND started_at >= ?2",
            params![source, since],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u32)
    }

    pub fn list_downloads(&self, active_only: bool, limit: i64) -> Result<Vec<DownloadRecord>> {
        let conn = self.conn.lock().unwrap();
        let where_clause = if active_only {
            "WHERE d.status IN ('queued', 'downloading', 'importing')"
        } else {
            ""
        };
        let sql = format!(
            r#"
            SELECT d.id, d.lidarr_album_id, COALESCE(a.artist_name, ''), COALESCE(a.album_title, ''),
                   d.candidate_id, d.source, d.username, d.directory, d.external_id, d.files_json,
                   d.status, d.bytes_total, d.bytes_transferred, d.import_path, d.lidarr_command_id,
                   d.started_at, d.last_progress_at, d.completed_at, d.error_message
            FROM downloads d
            LEFT JOIN albums a ON a.lidarr_album_id = d.lidarr_album_id
            {where_clause}
            ORDER BY d.id DESC
            LIMIT ?1
            "#
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit], row_to_download)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn get_download(&self, download_id: i64) -> Result<Option<DownloadRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT d.id, d.lidarr_album_id, COALESCE(a.artist_name, ''), COALESCE(a.album_title, ''),
                   d.candidate_id, d.source, d.username, d.directory, d.external_id, d.files_json,
                   d.status, d.bytes_total, d.bytes_transferred, d.import_path, d.lidarr_command_id,
                   d.started_at, d.last_progress_at, d.completed_at, d.error_message
            FROM downloads d
            LEFT JOIN albums a ON a.lidarr_album_id = d.lidarr_album_id
            WHERE d.id = ?1
            "#,
            params![download_id],
            row_to_download,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn update_download_progress(
        &self,
        download_id: i64,
        bytes_transferred: i64,
        bytes_total: i64,
        made_progress: bool,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        if made_progress {
            conn.execute(
                "UPDATE downloads SET bytes_transferred = ?1, bytes_total = CASE WHEN ?2 > 0 THEN ?2 ELSE bytes_total END, last_progress_at = ?3 WHERE id = ?4",
                params![bytes_transferred, bytes_total, now, download_id],
            )?;
            drop(conn);
            self.notify();
        } else {
            conn.execute(
                "UPDATE downloads SET bytes_transferred = ?1, bytes_total = CASE WHEN ?2 > 0 THEN ?2 ELSE bytes_total END WHERE id = ?3",
                params![bytes_transferred, bytes_total, download_id],
            )?;
        }
        Ok(())
    }

    pub fn set_download_importing(
        &self,
        download_id: i64,
        import_path: &str,
        lidarr_command_id: i64,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE downloads SET status = 'importing', import_path = ?1, lidarr_command_id = ?2, completed_at = NULL, error_message = NULL, last_progress_at = ?3 WHERE id = ?4",
            params![import_path, lidarr_command_id, now, download_id],
        )?;
        drop(conn);
        self.notify();
        Ok(())
    }

    pub fn set_download_manual_importing(
        &self,
        download_id: i64,
        import_path: &str,
        lidarr_command_id: i64,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE downloads SET status = 'importing', import_path = ?1, lidarr_command_id = ?2, error_message = 'manual_import_retry', last_progress_at = ?3 WHERE id = ?4",
            params![import_path, lidarr_command_id, now, download_id],
        )?;
        Ok(())
    }

    pub fn finish_download(
        &self,
        download_id: i64,
        status: &str,
        error_message: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE downloads SET status = ?1, completed_at = ?2, error_message = ?3 WHERE id = ?4",
            params![status, now, error_message, download_id],
        )?;
        drop(conn);
        self.notify();
        Ok(())
    }

    pub fn add_denylist(
        &self,
        kind: &str,
        username: &str,
        directory: Option<&str>,
        reason: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO denylist (kind, username, directory, reason, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, username, directory, reason, now],
        )?;
        Ok(())
    }

    pub fn remove_denylist(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM denylist WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_denylist(&self) -> Result<Vec<DenylistEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, username, directory, reason, created_at FROM denylist ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(DenylistEntry {
                id: r.get(0)?,
                kind: r.get(1)?,
                username: r.get(2)?,
                directory: r.get(3)?,
                reason: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn is_denylisted(&self, username: &str, directory: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let res: Option<String> = conn
            .query_row(
                "SELECT reason FROM denylist WHERE (kind = 'user' AND LOWER(username) = LOWER(?1)) OR (kind = 'directory' AND LOWER(username) = LOWER(?1) AND directory = ?2) LIMIT 1",
                params![username, directory],
                |r| r.get(0),
            )
            .optional()?;
        Ok(res)
    }

    /// On startup, recover any albums stuck in 'searching' from a previous crash/restart.
    pub fn recover_stuck_searching(&self) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE albums SET status = 'wanted', updated_at = ?1 WHERE status = 'searching'",
            params![now],
        )?;
        Ok(n)
    }

    pub fn metrics_snapshot(&self) -> Result<DbMetricsSnapshot> {
        let conn = self.conn.lock().unwrap();

        let mut albums = StatusCounts {
            wanted: 0,
            searching: 0,
            downloading: 0,
            importing: 0,
            imported: 0,
            backoff: 0,
            ignored: 0,
            failed: 0,
            total: 0,
        };
        {
            let mut stmt = conn.prepare("SELECT status, COUNT(*) FROM albums GROUP BY status")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows.flatten() {
                albums.total += row.1;
                match row.0.as_str() {
                    "wanted" => albums.wanted = row.1,
                    "searching" => albums.searching = row.1,
                    "downloading" => albums.downloading = row.1,
                    "importing" => albums.importing = row.1,
                    "imported" => albums.imported = row.1,
                    "backoff" => albums.backoff = row.1,
                    "ignored" => albums.ignored = row.1,
                    "failed" => albums.failed = row.1,
                    _ => {}
                }
            }
        }

        let searches_by_source_outcome = {
            let mut stmt = conn.prepare(
                "SELECT source, outcome, COUNT(*) FROM search_history GROUP BY source, outcome ORDER BY source, outcome",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let downloads_by_source_status = {
            let mut stmt = conn.prepare(
                "SELECT source, status, COUNT(*) FROM downloads GROUP BY source, status ORDER BY source, status",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let bytes_transferred_by_source = {
            let mut stmt = conn.prepare(
                "SELECT source, COALESCE(SUM(bytes_transferred), 0) FROM downloads GROUP BY source ORDER BY source",
            )?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let denylist_by_kind = {
            let mut stmt =
                conn.prepare("SELECT kind, COUNT(*) FROM denylist GROUP BY kind ORDER BY kind")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            rows.filter_map(|r| r.ok()).collect()
        };

        Ok(DbMetricsSnapshot {
            albums,
            searches_by_source_outcome,
            downloads_by_source_status,
            bytes_transferred_by_source,
            denylist_by_kind,
        })
    }
}

fn row_to_album(row: &rusqlite::Row<'_>) -> rusqlite::Result<AlbumRecord> {
    let tracks_json: String = row.get(12)?;
    let tracks: Vec<TrackInfo> = serde_json::from_str(&tracks_json).unwrap_or_default();
    Ok(AlbumRecord {
        lidarr_album_id: row.get(0)?,
        lidarr_artist_id: row.get(1)?,
        artist_name: row.get(2)?,
        album_title: row.get(3)?,
        release_date: row.get(4)?,
        track_count: row.get(5)?,
        status: row.get(6)?,
        search_attempts: row.get(7)?,
        last_searched_at: row.get(8)?,
        next_eligible_at: row.get(9)?,
        manual_priority: row.get::<_, i64>(10)? != 0,
        last_error: row.get(11)?,
        tracks,
        updated_at: row.get(13)?,
        created_at: row.get(14)?,
    })
}

fn row_to_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<CandidateRecord> {
    let files_json: String = row.get(7)?;
    let breakdown_json: String = row.get(9)?;
    Ok(CandidateRecord {
        id: row.get(0)?,
        lidarr_album_id: row.get(1)?,
        search_id: row.get(2)?,
        source: row.get(3)?,
        username: row.get(4)?,
        directory: row.get(5)?,
        external_id: row.get(6)?,
        files: serde_json::from_str(&files_json).unwrap_or_default(),
        score: row.get(8)?,
        score_breakdown: serde_json::from_str(&breakdown_json).unwrap_or(ScoreBreakdown {
            format_score: 0.0,
            track_match_score: 0.0,
            track_count_score: 0.0,
            speed_score: 0.0,
            slot_score: 0.0,
            queue_penalty: 0.0,
            total: 0.0,
        }),
        format_summary: row.get(10)?,
        track_match_ratio: row.get(11)?,
        matched_tracks: row.get(12)?,
        total_files: row.get(13)?,
        total_bytes: row.get(14)?,
        upload_speed: row.get(15)?,
        queue_length: row.get(16)?,
        has_free_slot: row.get::<_, i64>(17)? != 0,
        selected: row.get::<_, i64>(18)? != 0,
        rejected_reason: row.get(19)?,
        created_at: row.get(20)?,
    })
}

fn row_to_download(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRecord> {
    let files_json: String = row.get(9)?;
    Ok(DownloadRecord {
        id: row.get(0)?,
        lidarr_album_id: row.get(1)?,
        artist_name: row.get(2)?,
        album_title: row.get(3)?,
        candidate_id: row.get(4)?,
        source: row.get(5)?,
        username: row.get(6)?,
        directory: row.get(7)?,
        external_id: row.get(8)?,
        files: serde_json::from_str(&files_json).unwrap_or_default(),
        status: row.get(10)?,
        bytes_total: row.get(11)?,
        bytes_transferred: row.get(12)?,
        import_path: row.get(13)?,
        lidarr_command_id: row.get(14)?,
        started_at: row.get(15)?,
        last_progress_at: row.get(16)?,
        completed_at: row.get(17)?,
        error_message: row.get(18)?,
    })
}
