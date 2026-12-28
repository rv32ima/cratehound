use anyhow::Result;
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::prelude::{Accessor, ItemKey, TagExt};
use lofty::tag::Tag;
use std::fs;
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

/// Normalizes `AlbumArtist` and `AlbumTitle` tags on all audio files in `dir`
/// (and 1 level of disc subdirectories) to match Lidarr's expected artist & album names.
/// Returns the number of files successfully updated.
pub fn fixup_album_tags(dir: &Path, artist: &str, album: &str) -> Result<usize> {
    let files = collect_audio_files(dir)?;
    let mut updated = 0usize;

    for path in files {
        match tag_single_file(&path, artist, album) {
            Ok(true) => updated += 1,
            Ok(false) => {}
            Err(e) => {
                warn!(path = %path.display(), error = %e, "failed updating audio tags");
            }
        }
    }

    debug!(dir = %dir.display(), updated, artist, album, "tag fixup complete");
    Ok(updated)
}

fn tag_single_file(path: &Path, artist: &str, album: &str) -> Result<bool> {
    let mut tagged = lofty::read_from_path(path)?;
    let tag_type = tagged.primary_tag_type();
    let tag = match tagged.primary_tag_mut() {
        Some(t) => t,
        None => {
            tagged.insert_tag(Tag::new(tag_type));
            match tagged.primary_tag_mut() {
                Some(t) => t,
                None => return Ok(false),
            }
        }
    };

    tag.insert_text(ItemKey::AlbumArtist, artist.to_string());
    tag.insert_text(ItemKey::AlbumTitle, album.to_string());
    if tag.artist().map(|a| a.trim().is_empty()).unwrap_or(true) {
        tag.insert_text(ItemKey::TrackArtist, artist.to_string());
    }

    tag.save_to_path(path, WriteOptions::default())?;
    Ok(true)
}

fn collect_audio_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !root.exists() {
        return Ok(out);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && is_taggable_audio(&path) {
            out.push(path);
        } else if path.is_dir()
            && let Ok(sub) = fs::read_dir(&path)
        {
            for sub_entry in sub.flatten() {
                let sp = sub_entry.path();
                if sp.is_file() && is_taggable_audio(&sp) {
                    out.push(sp);
                }
            }
        }
    }
    Ok(out)
}

fn is_taggable_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_lowercase().as_str(),
                "flac" | "mp3" | "m4a" | "ogg" | "opus" | "wav" | "aiff"
            )
        })
        .unwrap_or(false)
}
