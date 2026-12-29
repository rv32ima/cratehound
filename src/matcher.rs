use crate::bandcamp::BandcampItem;
use crate::config::MatchingConfig;
use crate::db::{AlbumRecord, CandidateFile, NewCandidate, ScoreBreakdown};
use crate::slskd::{SearchResponse, SlskdFile};
use crate::tidal::TidalAlbumItem;
use std::collections::{BTreeMap, HashMap, HashSet};
use strsim::normalized_levenshtein;

/// Build a clean, Soulseek-friendly search query from artist + album title.
pub fn build_search_query(artist: &str, album: &str) -> String {
    let clean_artist = strip_noise(artist);
    let clean_album = strip_noise(album);
    let combined = format!("{clean_artist} {clean_album}");
    combined
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalize strings for fuzzy comparison (lowercase, strip edition suffixes & punctuation).
pub fn normalize_text(s: &str) -> String {
    let stripped = strip_noise(s);
    let mut out = String::with_capacity(stripped.len());
    let mut prev_space = true;
    for ch in stripped.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn strip_noise(s: &str) -> String {
    // Drop parenthetical / bracketed edition tags like (Deluxe Edition), [Remastered 2020], etc.
    let mut out = String::with_capacity(s.len());
    let mut depth_paren = 0u32;
    let mut depth_bracket = 0u32;
    for ch in s.chars() {
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren = depth_paren.saturating_sub(1),
            '[' => depth_bracket += 1,
            ']' => depth_bracket = depth_bracket.saturating_sub(1),
            _ if depth_paren == 0 && depth_bracket == 0 => out.push(ch),
            _ => {}
        }
    }
    let out = out.trim();
    if out.is_empty() {
        s.to_string()
    } else {
        out.to_string()
    }
}

pub fn file_extension(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?;
    let (_, ext) = name.rsplit_once('.')?;
    Some(ext.to_lowercase())
}

pub fn file_stem(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => name.to_string(),
    }
}

/// Extract directory path from a Soulseek backslash-separated filename.
/// Collapses common multi-disc leaf folders (CD1, Disc 2, etc.) into their parent album directory.
pub fn album_directory(path: &str) -> String {
    let parts: Vec<&str> = path.split(['\\', '/']).collect();
    if parts.len() <= 1 {
        return String::new();
    }
    let dir_parts = &parts[..parts.len() - 1];
    if dir_parts.len() >= 2 && is_disc_subdir(dir_parts[dir_parts.len() - 1]) {
        dir_parts[..dir_parts.len() - 1].join("\\")
    } else {
        dir_parts.join("\\")
    }
}

fn is_disc_subdir(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    let trimmed = lower
        .trim_start_matches("cd")
        .trim_start_matches("disc")
        .trim_start_matches("disk")
        .trim_start_matches([' ', '-', '_', '.']);
    (lower.starts_with("cd") || lower.starts_with("disc") || lower.starts_with("disk"))
        && !trimmed.is_empty()
        && trimmed.chars().all(|c| c.is_ascii_digit())
}

/// Score all Soulseek search responses into ranked candidates grouped by (username, album_directory).
pub fn score_slskd_responses(
    album: &AlbumRecord,
    search_id: i64,
    responses: &[SearchResponse],
    cfg: &MatchingConfig,
    is_denylisted: impl Fn(&str, &str) -> Option<String>,
) -> Vec<NewCandidate> {
    let allowed: HashSet<String> = cfg
        .allowed_extensions
        .iter()
        .map(|e| e.to_lowercase())
        .collect();
    let ignored_users: HashSet<String> = cfg
        .ignored_users
        .iter()
        .map(|u| u.to_lowercase())
        .collect();

    let wanted_tracks: Vec<String> = album
        .tracks
        .iter()
        .map(|t| normalize_text(&t.title))
        .filter(|t| !t.is_empty())
        .collect();
    let norm_album = normalize_text(&album.album_title);

    let mut candidates = Vec::new();

    for resp in responses {
        // Group allowed audio files by album directory.
        let mut by_dir: BTreeMap<String, Vec<&SlskdFile>> = BTreeMap::new();
        for f in &resp.files {
            if let Some(ext) = file_extension(&f.filename)
                && allowed.contains(&ext)
            {
                let dir = album_directory(&f.filename);
                by_dir.entry(dir).or_default().push(f);
            }
        }

        for (dir, files) in by_dir {
            if files.is_empty() {
                continue;
            }

            let mut rejected_reason = None;
            if ignored_users.contains(&resp.username.to_lowercase()) {
                rejected_reason = Some("ignored user in config".to_string());
            } else if let Some(reason) = is_denylisted(&resp.username, &dir) {
                rejected_reason = Some(format!("denylisted: {reason}"));
            } else if resp.upload_speed < cfg.min_peer_upload_speed {
                rejected_reason = Some(format!(
                    "upload speed {} < min {}",
                    resp.upload_speed, cfg.min_peer_upload_speed
                ));
            } else if resp.queue_length > cfg.max_peer_queue {
                rejected_reason = Some(format!(
                    "queue length {} > max {}",
                    resp.queue_length, cfg.max_peer_queue
                ));
            }

            // Compute format summary & format score (0..=40).
            let mut ext_counts: HashMap<String, usize> = HashMap::new();
            let mut total_bytes: u64 = 0;
            for f in &files {
                total_bytes += f.size;
                if let Some(ext) = file_extension(&f.filename) {
                    *ext_counts.entry(ext).or_default() += 1;
                }
            }
            let dominant_ext = ext_counts
                .iter()
                .max_by_key(|(_, c)| *c)
                .map(|(e, _)| e.clone())
                .unwrap_or_else(|| "unknown".to_string());
            let format_score = format_preference_score(&dominant_ext, &cfg.preferred_extensions);

            // Pre-download fake-FLAC sanity check: if slskd reports track durations,
            // reject FLAC folders whose average implied bitrate is absurdly low (< 350 kbps).
            if rejected_reason.is_none() && dominant_ext == "flac" {
                let mut timed_bytes: u64 = 0;
                let mut timed_secs: u64 = 0;
                for f in &files {
                    if let Some(len) = f.length
                        && len >= 60
                    {
                        timed_bytes += f.size;
                        timed_secs += len as u64;
                    }
                }
                if timed_secs >= 60 {
                    let avg_bps = (timed_bytes * 8) / timed_secs;
                    if avg_bps < 350_000 {
                        rejected_reason = Some(format!(
                            "suspiciously low FLAC bitrate ({} kbps)",
                            avg_bps / 1000
                        ));
                    }
                }
            }

            // Track matching (0..=35).
            let (matched_tracks, track_match_ratio) = if !wanted_tracks.is_empty() {
                match_tracks(&wanted_tracks, &files)
            } else {
                // Fallback to directory name similarity when Lidarr track list isn't populated.
                let dir_norm = normalize_text(&dir);
                let sim = normalized_levenshtein(&norm_album, &dir_norm);
                (files.len(), sim)
            };

            if rejected_reason.is_none() && track_match_ratio < cfg.min_track_match_ratio {
                rejected_reason = Some(format!(
                    "track match {:.0}% < min {:.0}%",
                    track_match_ratio * 100.0,
                    cfg.min_track_match_ratio * 100.0
                ));
            }

            let track_match_score = track_match_ratio * 35.0;

            // Track count closeness (0..=15).
            let expected_count = album.track_count.max(wanted_tracks.len() as i64) as usize;
            let track_count_score = if expected_count > 0 {
                let diff = files.len().abs_diff(expected_count) as f64;
                (15.0 * (1.0 - (diff / expected_count as f64).min(1.0))).max(0.0)
            } else {
                7.5
            };

            // Peer health: upload speed (0..=5), free slot (0..=5), queue penalty (-10..=0).
            let speed_mb = (resp.upload_speed as f64) / 1_000_000.0;
            let speed_score = (speed_mb.min(5.0) / 5.0) * 5.0;
            let slot_score = if resp.has_free_upload_slot { 5.0 } else { 0.0 };
            let queue_penalty = -((resp.queue_length as f64 / cfg.max_peer_queue.max(1) as f64)
                .min(1.0)
                * 10.0);

            let total = (format_score
                + track_match_score
                + track_count_score
                + speed_score
                + slot_score
                + queue_penalty)
                .max(0.0);

            let candidate_files: Vec<CandidateFile> = files
                .iter()
                .map(|f| CandidateFile {
                    filename: f.filename.clone(),
                    size: f.size,
                })
                .collect();

            candidates.push(NewCandidate {
                lidarr_album_id: album.lidarr_album_id,
                search_id,
                source: "slskd".to_string(),
                username: resp.username.clone(),
                directory: dir,
                external_id: None,
                total_files: candidate_files.len() as i64,
                files: candidate_files,
                score: (total * 100.0).round() / 100.0,
                score_breakdown: ScoreBreakdown {
                    format_score,
                    track_match_score,
                    track_count_score,
                    speed_score,
                    slot_score,
                    queue_penalty,
                    total,
                },
                format_summary: dominant_ext.to_uppercase(),
                track_match_ratio,
                matched_tracks: matched_tracks as i64,
                total_bytes: total_bytes as i64,
                upload_speed: resp.upload_speed as i64,
                queue_length: resp.queue_length as i64,
                has_free_slot: resp.has_free_upload_slot,
                selected: false,
                rejected_reason,
            });
        }
    }

    candidates.sort_by(|a, b| {
        let a_ok = a.rejected_reason.is_none();
        let b_ok = b.rejected_reason.is_none();
        b_ok.cmp(&a_ok)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
    });
    candidates
}

/// Score Tidal search results against the wanted Lidarr album.
pub fn score_tidal_results(
    album: &AlbumRecord,
    search_id: i64,
    items: &[TidalAlbumItem],
    min_match_score: f64,
    quality: &str,
) -> Vec<NewCandidate> {
    let norm_artist = normalize_text(&album.artist_name);
    let norm_title = normalize_text(&album.album_title);

    let mut out = Vec::new();
    for item in items {
        let item_artist = normalize_text(&item.primary_artist());
        let item_title = normalize_text(&item.title);

        let artist_sim = normalized_levenshtein(&norm_artist, &item_artist);
        let title_sim = normalized_levenshtein(&norm_title, &item_title);
        let combined_sim = artist_sim * 0.45 + title_sim * 0.55;

        let expected = album.track_count.max(album.tracks.len() as i64) as usize;
        let track_count_score = if expected > 0 && item.number_of_tracks > 0 {
            let diff = (item.number_of_tracks as usize).abs_diff(expected) as f64;
            (15.0 * (1.0 - (diff / expected as f64).min(1.0))).max(0.0)
        } else {
            10.0
        };

        let has_stereo_mode = item
            .audio_modes
            .iter()
            .any(|m| m.eq_ignore_ascii_case("STEREO"));

        // Only reject albums that explicitly have NO stereo stream at all.
        // Dual stereo+Atmos albums download cleanly as stereo FLAC when tiddl sends immersiveaudio=false.
        let is_non_stereo_only = !item.audio_modes.is_empty() && !has_stereo_mode;

        let format_score = match item.audio_quality.as_deref() {
            Some("HI_RES_LOSSLESS") | Some("HI_RES") => 40.0,
            Some("LOSSLESS") => 38.0,
            _ => 25.0,
        };
        let track_match_score = combined_sim * 35.0;
        let total = (format_score + track_match_score + track_count_score + 10.0).max(0.0);

        let rejected_reason = if is_non_stereo_only {
            Some(format!(
                "non-stereo only edition (modes: {:?})",
                item.audio_modes
            ))
        } else if let Some(msg) = title_qualifier_mismatch(&norm_title, &item_title) {
            Some(msg)
        } else if let Some(msg) = track_count_mismatch(album.track_count, item.number_of_tracks as i64) {
            Some(msg)
        } else if combined_sim < min_match_score {
            Some(format!(
                "artist/title match {:.0}% < min {:.0}%",
                combined_sim * 100.0,
                min_match_score * 100.0
            ))
        } else {
            None
        };

        out.push(NewCandidate {
            lidarr_album_id: album.lidarr_album_id,
            search_id,
            source: "tidal".to_string(),
            username: "tidal".to_string(),
            directory: format!("{} - {}", item.primary_artist(), item.title),
            external_id: Some(item.id.to_string()),
            files: Vec::new(),
            score: (total * 100.0).round() / 100.0,
            score_breakdown: ScoreBreakdown {
                format_score,
                track_match_score,
                track_count_score,
                speed_score: 5.0,
                slot_score: 5.0,
                queue_penalty: 0.0,
                total,
            },
            format_summary: format!(
                "{} [{}] ({})",
                item.audio_quality.as_deref().unwrap_or("TIDAL"),
                if !item.media_metadata.tags.is_empty() {
                    item.media_metadata.tags.join(",")
                } else {
                    item.audio_modes.join(",")
                },
                quality.to_uppercase()
            ),
            track_match_ratio: combined_sim,
            matched_tracks: item.number_of_tracks as i64,
            total_files: item.number_of_tracks as i64,
            total_bytes: 0,
            upload_speed: 0,
            queue_length: 0,
            has_free_slot: true,
            selected: false,
            rejected_reason,
        });
    }

    out.sort_by(|a, b| {
        let a_ok = a.rejected_reason.is_none();
        let b_ok = b.rejected_reason.is_none();
        b_ok.cmp(&a_ok)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
    });
    out
}

/// Rejects obvious numbered-title or remix mismatches that high Levenshtein similarity
/// misses (e.g. "EP1" vs "EP2", or wanting "crush (Syzy Remix)" and matching original "crush").
fn title_qualifier_mismatch(wanted_norm: &str, cand_norm: &str) -> Option<String> {
    let extract_nums = |s: &str| -> Vec<String> {
        let mut nums = Vec::new();
        let mut cur = String::new();
        for ch in s.chars() {
            if ch.is_ascii_digit() {
                cur.push(ch);
            } else if !cur.is_empty() {
                nums.push(std::mem::take(&mut cur));
            }
        }
        if !cur.is_empty() {
            nums.push(cur);
        }
        nums
    };
    let w_nums = extract_nums(wanted_norm);
    let c_nums = extract_nums(cand_norm);
    if !w_nums.is_empty() && !c_nums.is_empty() && w_nums != c_nums {
        return Some(format!(
            "title number mismatch: wanted {:?}, candidate {:?}",
            w_nums, c_nums
        ));
    }
    if wanted_norm.contains("remix") && !cand_norm.contains("remix") {
        return Some("wanted remix edition, candidate is not a remix".to_string());
    }
    None
}

/// Rejects obvious single-vs-album mismatches (e.g. matching a 13-track LP to a 2-track single
/// that shares the same title, or vice versa).
fn track_count_mismatch(expected: i64, got: i64) -> Option<String> {
    if expected <= 0 || got <= 0 {
        return None;
    }
    if expected <= 3 && got >= expected * 2 + 2 {
        return Some(format!(
            "track count mismatch: wanted {expected}-track single, candidate has {got} tracks"
        ));
    }
    if expected >= 5 && got <= 2 {
        return Some(format!(
            "track count mismatch: wanted {expected}-track album, candidate has {got} tracks"
        ));
    }
    None
}

/// Score purchased Bandcamp collection items against a wanted Lidarr album.
pub fn score_bandcamp_items(
    album: &AlbumRecord,
    search_id: i64,
    items: &[BandcampItem],
    min_match_score: f64,
    format: &str,
) -> Vec<NewCandidate> {
    let norm_artist = normalize_text(&album.artist_name);
    let norm_title = normalize_text(&album.album_title);

    let mut out = Vec::new();
    for item in items {
        let item_artist = normalize_text(&item.band_name);
        let item_title = normalize_text(&item.album_title);

        let artist_sim = normalized_levenshtein(&norm_artist, &item_artist);
        let title_sim = normalized_levenshtein(&norm_title, &item_title);
        let combined_sim = artist_sim * 0.45 + title_sim * 0.55;

        // Only keep plausibly related items so we don't store the whole collection per album.
        if combined_sim < 0.50 {
            continue;
        }

        let cand_tracks = item.num_tracks.unwrap_or(0) as i64;
        let format_score = 40.0;
        let track_match_score = combined_sim * 35.0;
        let track_count_score = if album.track_count > 0 && cand_tracks > 0 {
            let diff = (cand_tracks - album.track_count).abs();
            if diff == 0 {
                15.0
            } else if diff == 1 {
                10.0
            } else if diff <= 2 {
                5.0
            } else {
                0.0
            }
        } else {
            15.0
        };
        let total = format_score + track_match_score + track_count_score + 10.0;

        let rejected_reason = if item.is_preorder {
            Some("bandcamp preorder (not yet released)".to_string())
        } else if let Some(msg) = title_qualifier_mismatch(&norm_title, &item_title) {
            Some(msg)
        } else if let Some(msg) = track_count_mismatch(album.track_count, cand_tracks) {
            Some(msg)
        } else if combined_sim < min_match_score {
            Some(format!(
                "artist/title match {:.0}% < min {:.0}%",
                combined_sim * 100.0,
                min_match_score * 100.0
            ))
        } else {
            None
        };

        out.push(NewCandidate {
            lidarr_album_id: album.lidarr_album_id,
            search_id,
            source: "bandcamp".to_string(),
            username: "bandcamp".to_string(),
            directory: format!("{} - {}", item.band_name, item.album_title),
            external_id: Some(item.redownload_url.clone()),
            files: Vec::new(),
            score: (total * 100.0).round() / 100.0,
            score_breakdown: ScoreBreakdown {
                format_score,
                track_match_score,
                track_count_score,
                speed_score: 5.0,
                slot_score: 5.0,
                queue_penalty: 0.0,
                total,
            },
            format_summary: format!("BANDCAMP ({})", format.to_uppercase()),
            track_match_ratio: combined_sim,
            matched_tracks: item.num_tracks.unwrap_or(0) as i64,
            total_files: item.num_tracks.unwrap_or(0) as i64,
            total_bytes: 0,
            upload_speed: 0,
            queue_length: 0,
            has_free_slot: true,
            selected: false,
            rejected_reason,
        });
    }

    out.sort_by(|a, b| {
        let a_ok = a.rejected_reason.is_none();
        let b_ok = b.rejected_reason.is_none();
        b_ok.cmp(&a_ok)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
    });
    out
}

fn format_preference_score(ext: &str, preferred: &[String]) -> f64 {
    if preferred.is_empty() {
        return 20.0;
    }
    let idx = preferred
        .iter()
        .position(|p| p.eq_ignore_ascii_case(ext));
    match idx {
        Some(0) => 40.0,
        Some(i) => {
            let step = 30.0 / (preferred.len().max(1) as f64);
            (40.0 - (i as f64 * step)).max(10.0)
        }
        None => 10.0,
    }
}

fn match_tracks(wanted_tracks: &[String], files: &[&SlskdFile]) -> (usize, f64) {
    let file_stems: Vec<String> = files
        .iter()
        .map(|f| normalize_track_filename(&file_stem(&f.filename)))
        .collect();

    let mut matched = 0usize;
    let mut used = vec![false; file_stems.len()];

    for wanted in wanted_tracks {
        let mut best_idx = None;
        let mut best_sim = 0.0f64;
        for (idx, stem) in file_stems.iter().enumerate() {
            if used[idx] {
                continue;
            }
            let sim = if stem.contains(wanted.as_str()) || wanted.contains(stem.as_str()) {
                0.95
            } else {
                normalized_levenshtein(wanted, stem)
            };
            if sim > best_sim {
                best_sim = sim;
                best_idx = Some(idx);
            }
        }
        if best_sim >= 0.65
            && let Some(i) = best_idx
        {
            used[i] = true;
            matched += 1;
        }
    }

    let ratio = if wanted_tracks.is_empty() {
        0.0
    } else {
        matched as f64 / wanted_tracks.len() as f64
    };
    (matched, ratio)
}

fn normalize_track_filename(stem: &str) -> String {
    let norm = normalize_text(stem);
    // Strip leading track numbers like "01 ", "1 02 ", etc.
    let trimmed = norm.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
    if trimmed.is_empty() {
        norm
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::TrackInfo;

    fn sample_album() -> AlbumRecord {
        AlbumRecord {
            lidarr_album_id: 1,
            lidarr_artist_id: 10,
            artist_name: "Jane Remover".to_string(),
            album_title: "Revengeseekerz (Deluxe Edition)".to_string(),
            release_date: None,
            track_count: 3,
            status: "wanted".to_string(),
            search_attempts: 0,
            last_searched_at: None,
            next_eligible_at: None,
            manual_priority: false,
            last_error: None,
            tracks: vec![
                TrackInfo {
                    title: "TWICE REMOVED".to_string(),
                    track_number: 1,
                    disc_number: 1,
                    duration_ms: None,
                },
                TrackInfo {
                    title: "Psychoboost".to_string(),
                    track_number: 2,
                    disc_number: 1,
                    duration_ms: None,
                },
                TrackInfo {
                    title: "Star people".to_string(),
                    track_number: 3,
                    disc_number: 1,
                    duration_ms: None,
                },
            ],
            updated_at: String::new(),
            created_at: String::new(),
        }
    }

    #[test]
    fn query_strips_edition_noise() {
        assert_eq!(
            build_search_query("Jane Remover", "Revengeseekerz (Deluxe Edition)"),
            "Jane Remover Revengeseekerz"
        );
    }

    #[test]
    fn collapses_multidisc_subdirs() {
        assert_eq!(
            album_directory(r"@@music\Artist\Album\CD 1\01 Track.flac"),
            r"@@music\Artist\Album"
        );
        assert_eq!(
            album_directory(r"@@music\Artist\Album\Disc2\01 Track.flac"),
            r"@@music\Artist\Album"
        );
    }

    #[test]
    fn flac_beats_mp3_and_denylist_filters() {
        let album = sample_album();
        let cfg = MatchingConfig::default();
        let responses = vec![
            SearchResponse {
                username: "mp3peer".to_string(),
                has_free_upload_slot: true,
                upload_speed: 2_000_000,
                queue_length: 0,
                files: vec![
                    SlskdFile { filename: r"music\Jane\01 Twice Removed.mp3".into(), size: 5_000_000, bit_rate: Some(320), bit_depth: None, sample_rate: None, length: None },
                    SlskdFile { filename: r"music\Jane\02 Psychoboost.mp3".into(), size: 5_000_000, bit_rate: Some(320), bit_depth: None, sample_rate: None, length: None },
                    SlskdFile { filename: r"music\Jane\03 Star people.mp3".into(), size: 5_000_000, bit_rate: Some(320), bit_depth: None, sample_rate: None, length: None },
                ],
            },
            SearchResponse {
                username: "flacpeer".to_string(),
                has_free_upload_slot: true,
                upload_speed: 2_000_000,
                queue_length: 0,
                files: vec![
                    SlskdFile { filename: r"lossless\Jane\01 Twice Removed.flac".into(), size: 30_000_000, bit_rate: None, bit_depth: Some(16), sample_rate: Some(44100), length: None },
                    SlskdFile { filename: r"lossless\Jane\02 Psychoboost.flac".into(), size: 30_000_000, bit_rate: None, bit_depth: Some(16), sample_rate: Some(44100), length: None },
                    SlskdFile { filename: r"lossless\Jane\03 Star people.flac".into(), size: 30_000_000, bit_rate: None, bit_depth: Some(16), sample_rate: Some(44100), length: None },
                ],
            },
        ];

        let scored = score_slskd_responses(&album, 1, &responses, &cfg, |_, _| None);
        assert_eq!(scored.len(), 2);
        assert_eq!(scored[0].username, "flacpeer");
        assert!(scored[0].rejected_reason.is_none());
        assert!(scored[0].score > scored[1].score);
    }
}
