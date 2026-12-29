use crate::config::TranscodeCheckConfig;
use anyhow::{Context, Result};
use rustfft::{FftPlanner, num_complex::Complex};
use std::f32::consts::PI;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

const FFT_SIZE: usize = 4096;
const FRAMES_PER_TRACK: usize = 20;

#[derive(Debug, Clone)]
pub enum TrackVerdict {
    Lossless,
    Inconclusive,
    SuspectedTranscode { cutoff_hz: f64 },
}

#[derive(Debug, Clone)]
pub struct AlbumSpectralReport {
    pub suspected_transcode: bool,
    pub summary: String,
}

/// Inspects lossless audio files (FLAC, WAV, AIFF, ALAC) in `dir` (and 1 level of
/// disc subdirectories) for lossy-to-lossless spectral brickwall cutoffs. Lossy
/// albums (MP3/OGG/etc.) pass through cleanly.
pub fn analyze_album_dir(dir: &Path, cfg: &TranscodeCheckConfig) -> Result<AlbumSpectralReport> {
    let mut files = collect_lossless_files(dir)?;
    files.sort();

    if files.is_empty() {
        return Ok(AlbumSpectralReport {
            suspected_transcode: false,
            summary: "no lossless files to analyze".to_string(),
        });
    }

    let chosen = pick_evenly_spaced(&files, cfg.sample_tracks.max(1));
    let mut conclusive = 0usize;
    let mut suspected = 0usize;
    let mut cutoffs = Vec::new();

    for path in &chosen {
        match analyze_lossless_file(path, cfg) {
            Ok(TrackVerdict::Lossless) => conclusive += 1,
            Ok(TrackVerdict::Inconclusive) => {}
            Ok(TrackVerdict::SuspectedTranscode { cutoff_hz }) => {
                conclusive += 1;
                suspected += 1;
                cutoffs.push(cutoff_hz);
            }
            Err(e) => {
                tracing::debug!(path = %path.display(), error = %e, "skipping unreadable lossless file during spectral check");
            }
        }
    }

    let is_fake = suspected > 0 && (suspected * 2 >= conclusive);
    let avg_cutoff = if cutoffs.is_empty() {
        None
    } else {
        Some(cutoffs.iter().sum::<f64>() / cutoffs.len() as f64)
    };

    let summary = if is_fake {
        format!(
            "suspected fake lossless: brickwall cutoff ~{:.1} kHz on {}/{} sampled tracks",
            avg_cutoff.unwrap_or(0.0) / 1000.0,
            suspected,
            conclusive
        )
    } else {
        format!(
            "spectral check ok ({}/{} conclusive tracks clean)",
            conclusive.saturating_sub(suspected),
            conclusive
        )
    };

    Ok(AlbumSpectralReport {
        suspected_transcode: is_fake,
        summary,
    })
}

fn collect_lossless_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !root.exists() {
        return Ok(out);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && is_candidate_lossless(&path) {
            out.push(path);
        } else if path.is_dir()
            && let Ok(sub) = fs::read_dir(&path)
        {
            for sub_entry in sub.flatten() {
                let sp = sub_entry.path();
                if sp.is_file() && is_candidate_lossless(&sp) {
                    out.push(sp);
                }
            }
        }
    }
    Ok(out)
}

fn is_candidate_lossless(path: &Path) -> bool {
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "flac" | "wav" | "aiff" | "aif" | "alac"
            )
        })
        .unwrap_or(false);
    if !ext_ok {
        return false;
    }
    // Skip tiny <500 KB interludes/skits.
    fs::metadata(path)
        .map(|m| m.len() >= 500_000)
        .unwrap_or(false)
}

fn pick_evenly_spaced<T: Clone>(items: &[T], count: usize) -> Vec<T> {
    if items.len() <= count {
        return items.to_vec();
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let idx = (i * (items.len() - 1)) / (count - 1).max(1);
        out.push(items[idx].clone());
    }
    out
}

fn analyze_lossless_file(path: &Path, cfg: &TranscodeCheckConfig) -> Result<TrackVerdict> {
    let file = File::open(path).with_context(|| format!("failed opening {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }

    let probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow::anyhow!("no default track in audio file"))?;
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| anyhow::anyhow!("missing sample_rate"))?;
    if sample_rate < 44_100 {
        return Ok(TrackVerdict::Inconclusive);
    }
    let track_id = track.id;

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())?;

    // Decode up to ~60s of mono audio (enough for well-spaced spectral frames without eating RAM).
    let max_samples = (sample_rate as usize) * 60;
    let mut mono = Vec::with_capacity(max_samples.min(sample_rate as usize * 30));

    while mono.len() < max_samples {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sbuf.copy_interleaved_ref(decoded);
        let samples = sbuf.samples();
        for frame in samples.chunks(channels) {
            let sum: f32 = frame.iter().copied().sum();
            mono.push(sum / channels as f32);
        }
    }

    if mono.len() < FFT_SIZE * 2 {
        return Ok(TrackVerdict::Inconclusive);
    }

    Ok(classify_mono_track(&mono, sample_rate, cfg))
}

/// Evaluates each Hann-windowed FFT frame independently so loud hard-clipped
/// choruses cannot mask dead-black lossy brickwall shelves in quieter sections.
pub fn classify_mono_track(
    mono: &[f32],
    sample_rate: u32,
    cfg: &TranscodeCheckConfig,
) -> TrackVerdict {
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);

    let hann: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE as f32 - 1.0)).cos()))
        .collect();

    let start_offset = (mono.len() * 15) / 100;
    let end_offset = (mono.len() * 85) / 100;
    let span = end_offset.saturating_sub(start_offset).saturating_sub(FFT_SIZE);
    let num_frames = FRAMES_PER_TRACK.min((span / FFT_SIZE).max(1));

    let half = FFT_SIZE / 2;
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); FFT_SIZE];
    let mut power = vec![0.0f64; half];

    let mut active_frames = 0usize;
    let mut transcode_cutoffs = Vec::new();

    for f in 0..num_frames {
        let pos = if num_frames == 1 {
            start_offset
        } else {
            start_offset + (f * span) / (num_frames - 1)
        };
        if pos + FFT_SIZE > mono.len() {
            break;
        }
        for i in 0..FFT_SIZE {
            buf[i] = Complex::new(mono[pos + i] * hann[i], 0.0);
        }
        fft.process(&mut buf);
        let norm = (FFT_SIZE as f64) * 0.5;
        for k in 0..half {
            let mag = (buf[k].norm() as f64) / norm;
            power[k] = mag * mag;
        }

        match classify_spectrum(&power, sample_rate, cfg) {
            TrackVerdict::Lossless => active_frames += 1,
            TrackVerdict::Inconclusive => {}
            TrackVerdict::SuspectedTranscode { cutoff_hz } => {
                active_frames += 1;
                transcode_cutoffs.push(cutoff_hz);
            }
        }
    }

    if active_frames == 0 {
        return TrackVerdict::Inconclusive;
    }

    // If at least 30% of active frames show a brickwall shelf, flag the track.
    if transcode_cutoffs.len() * 10 >= active_frames * 3 {
        transcode_cutoffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_cutoff = transcode_cutoffs[transcode_cutoffs.len() / 2];
        TrackVerdict::SuspectedTranscode {
            cutoff_hz: median_cutoff,
        }
    } else {
        TrackVerdict::Lossless
    }
}

pub fn classify_spectrum(
    power_bins: &[f64],
    sample_rate: u32,
    cfg: &TranscodeCheckConfig,
) -> TrackVerdict {
    let nyquist = sample_rate as f64 / 2.0;
    let bin_hz = nyquist / power_bins.len() as f64;

    // Average linear power across the band first, then convert to dBFS.
    let band_db = |lo_hz: f64, hi_hz: f64| -> f64 {
        let lo = ((lo_hz / bin_hz).floor() as usize).min(power_bins.len().saturating_sub(1));
        let hi = ((hi_hz / bin_hz).ceil() as usize).min(power_bins.len());
        if hi <= lo {
            return -120.0;
        }
        let mean_power: f64 = power_bins[lo..hi].iter().copied().sum::<f64>() / (hi - lo) as f64;
        10.0 * mean_power.max(1e-12).log10()
    };

    // Require real musical energy in the 12-15 kHz reference band so dark/lo-fi
    // recordings aren't falsely flagged as lossy transcodes.
    let ref_db = band_db(12_000.0, 15_000.0);
    if ref_db < cfg.min_reference_db {
        return TrackVerdict::Inconclusive;
    }

    // Scan for a sharp narrow-band brickwall drop below cfg.min_cutoff_hz.
    let mut fc = 15_500.0;
    let max_fc = cfg.min_cutoff_hz.min(nyquist - 1_500.0);
    while fc <= max_fc {
        let below_db = band_db(fc - 1_200.0, fc - 200.0);
        let above_hi = (fc + 2_000.0).min(nyquist - 400.0);
        let above_db = band_db(fc + 300.0, above_hi);
        let cliff = below_db - above_db;

        let classic_shelf = cliff >= cfg.min_cliff_db && above_db <= cfg.max_noise_floor_db;
        // Even hard-clipped fake FLACs show a razor-sharp >= 25 dB vertical drop right at the cutoff.
        let clipped_shelf = cliff >= 25.0 && above_db <= -55.0;

        if below_db >= cfg.min_reference_db && (classic_shelf || clipped_shelf) {
            return TrackVerdict::SuspectedTranscode { cutoff_hz: fc };
        }
        fc += 250.0;
    }

    TrackVerdict::Lossless
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_signal(sample_rate: u32, duration_secs: usize, max_freq_hz: f64) -> Vec<f32> {
        let total = sample_rate as usize * duration_secs;
        let mut out = vec![0.0f32; total];
        // Sum tones every 250 Hz from 1 kHz up to max_freq_hz.
        let mut freqs = Vec::new();
        let mut f = 1000.0;
        while f <= max_freq_hz {
            freqs.push(f);
            f += 250.0;
        }
        let amp = 0.5 / (freqs.len() as f32).sqrt();
        for (i, sample) in out.iter_mut().enumerate() {
            let t = i as f64 / sample_rate as f64;
            let mut v = 0.0f32;
            for &freq in &freqs {
                v += (2.0 * std::f64::consts::PI * freq * t).sin() as f32;
            }
            *sample = v * amp;
        }
        out
    }

    #[test]
    fn real_broadband_signal_passes() {
        let cfg = TranscodeCheckConfig::default();
        let sig = synth_signal(44_100, 3, 21_500.0);
        assert!(matches!(
            classify_mono_track(&sig, 44_100, &cfg),
            TrackVerdict::Lossless
        ));
    }

    #[test]
    fn brickwall_16khz_transcode_is_caught() {
        let cfg = TranscodeCheckConfig::default();
        let sig = synth_signal(44_100, 3, 15_800.0);
        match classify_mono_track(&sig, 44_100, &cfg) {
            TrackVerdict::SuspectedTranscode { cutoff_hz } => {
                assert!((15_500.0..=17_000.0).contains(&cutoff_hz));
            }
            other => panic!("expected SuspectedTranscode, got {other:?}"),
        }
    }

    #[test]
    fn clipped_16khz_transcode_is_caught() {
        let cfg = TranscodeCheckConfig::default();
        let mut sig = synth_signal(44_100, 4, 15_800.0);
        // Hard-clip the middle third (simulating a redlined chorus splashing harmonics >16 kHz).
        let len = sig.len();
        for sample in &mut sig[len / 3..(len * 2) / 3] {
            *sample = (*sample * 4.0).clamp(-1.0, 1.0);
        }
        match classify_mono_track(&sig, 44_100, &cfg) {
            TrackVerdict::SuspectedTranscode { cutoff_hz } => {
                assert!((15_500.0..=17_000.0).contains(&cutoff_hz));
            }
            other => panic!("expected SuspectedTranscode on clipped 16kHz rip, got {other:?}"),
        }
    }

    #[test]
    fn dark_lofi_signal_is_inconclusive_not_false_positive() {
        let cfg = TranscodeCheckConfig::default();
        let sig = synth_signal(44_100, 3, 8_000.0);
        assert!(matches!(
            classify_mono_track(&sig, 44_100, &cfg),
            TrackVerdict::Inconclusive
        ));
    }
}
