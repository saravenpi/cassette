//! Audio samples: decoding a file, giving it a slot on the audio side, and
//! turning it into a block on a lane.
//!
//! Decoding is a control-thread job. The frames then travel down an `rtrb` ring
//! into memory the audio thread allocated before the stream started, so a load
//! never blocks the render path.

use std::path::Path;
use std::sync::Arc;

use rtrb::Producer;

use super::App;
use crate::core::sample::{SampleMsg, SampleTable, Slot, detect_transients};
use crate::core::wav::{self, Sample};
use crate::models::{Block, TrackKind, WarpMode};
use crate::ui::view::Cursor;

/// Shortest audio, in seconds, that a fresh block warps to the song's tempo.
/// Shorter material is a one-shot, and stretching a hit only smears it.
pub(super) const WARP_MIN_SECONDS: f64 = 2.0;

/// Buckets [`peaks`] reduces a waveform to by default.
pub const WAVEFORM_BUCKETS: usize = 256;
/// Log-spaced frequency bins computed for an audio clip spectrum.
pub const SPECTRUM_BINS: usize = 36;
/// Time slices computed across an audio clip for live playhead spectrum lookup.
pub const SPECTRUM_SLICES: usize = 48;

/// Spectral profile of an audio sample: overall frequency distribution and time-sliced frames.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSpectrum {
    pub overall: Vec<f32>,
    pub slices: Vec<Vec<f32>>,
    pub duration_seconds: f32,
}

impl App {
    /// Load a WAV onto a track as an audio block.
    ///
    /// A dropped sample is what makes a track an audio track, so a MIDI track is
    /// flipped first. A load the ring refuses is dropped whole rather than
    /// blocking: the slot goes back and the status says so.
    pub(crate) fn import_sample(&mut self, track: usize, path: String, start_beats: f32) {
        if self.song.tracks.is_empty() {
            return;
        }
        let track_index = track.min(self.song.tracks.len() - 1);
        if !self.samples.contains_key(&path) && self.producer.is_none() {
            self.status = "the audio thread takes no samples".into();
            return;
        }
        let loaded = match self.ensure_loaded(&path) {
            Ok(loaded) => loaded,
            Err(message) => {
                self.status = message;
                return;
            }
        };
        let length_beats =
            (loaded.frames as f64 / loaded.rate as f64 / (60.0 / self.song.bpm() as f64)) as f32;
        let name = Path::new(&path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Sample")
            .to_string();
        let old_kind = self.song.tracks[track_index].kind;
        let flipped = old_kind != TrackKind::Audio;
        self.song.tracks[track_index].kind = TrackKind::Audio;
        if flipped {
            self.sync_default_track_name(track_index, old_kind);
        }
        let seconds = loaded.frames as f64 / loaded.rate as f64;
        let mut block = Block::new(
            name.clone(),
            TrackKind::Audio,
            start_beats,
            length_beats,
            path,
        );
        if seconds >= WARP_MIN_SECONDS {
            block.source_bpm = self.song.bpm();
            block.warp_mode = WarpMode::Beats;
        }
        let index = self.song.tracks[track_index].insert_block(block);
        self.cursor = Cursor {
            track: track_index,
            block: index,
        };
        self.push_mirror(track_index);
        self.status = if flipped {
            format!("loaded {name}: track {} is now AUDIO", track_index + 1)
        } else {
            format!("loaded {name} into track {}", track_index + 1)
        };
        if let Some(note) = loaded.note {
            self.status = format!("{}; {note}", self.status);
        }
    }

    fn ensure_loaded(&mut self, path: &str) -> Result<Loaded, String> {
        if let Some(&slot) = self.samples.get(path) {
            let rate = match self.sample_rates.get(&slot).copied() {
                Some(rate) => rate,
                None => wav::sample_rate(Path::new(path))
                    .map_err(|error| format!("cannot read {path}: {error:#}"))?,
            };
            let frames = self
                .loaded_samples
                .get(&slot)
                .map_or(0, |frames| frames.len());
            return Ok(Loaded {
                slot,
                frames,
                rate,
                note: None,
            });
        }
        let sample = wav::decode(Path::new(path), wav::MAX_DECODED_FRAMES)
            .map_err(|error| format!("cannot read {path}: {error:#}"))?;
        let slot = self
            .slots
            .alloc()
            .ok_or_else(|| "no sample slot is left".to_string())?;
        if let Err(message) = self.grow_for(slot) {
            self.slots.release(slot);
            return Err(message);
        }
        let note = decode_note(&sample);
        let rate = sample.sample_rate;
        let frames: Arc<[f32]> = Arc::from(sample.frames);
        let transients = detect_transients(&frames, rate);
        let count = frames.len();
        if let Some(producer) = self.producer.as_mut()
            && !push_load(producer, slot, rate, frames.clone(), transients)
        {
            let _ = producer.push(SampleMsg::FreeInto {
                slot,
                table: Box::new(SampleTable::with_capacity(1)),
            });
            self.slots.release(slot);
            return Err(format!(
                "{path} dropped: another load is still in flight, try again in a moment"
            ));
        }
        self.loaded_samples.insert(slot, frames);
        self.sample_rates.insert(slot, rate);
        self.samples.insert(path.to_string(), slot);
        Ok(Loaded {
            slot,
            frames: count,
            rate,
            note,
        })
    }

    fn drain_sample_returns(&mut self) {
        if let Some(returns) = self.sample_returns.as_mut() {
            while returns.pop().is_ok() {}
        }
    }

    fn grow_for(&mut self, slot: Slot) -> Result<(), String> {
        self.drain_sample_returns();
        let Some(table) = self.slots.growth_for(slot) else {
            return Ok(());
        };
        let Some(producer) = self.producer.as_mut() else {
            return Ok(());
        };
        let grown = table.capacity();
        if producer.push(SampleMsg::Grow { table }).is_err() {
            return Err(format!(
                "cannot grow the sample table to {grown} slots: try again in a moment"
            ));
        }
        self.slots.commit_growth(grown);
        Ok(())
    }

    pub(crate) fn load_sample_source(&mut self, path: &str) -> Option<Slot> {
        if let Some(&slot) = self.samples.get(path) {
            return Some(slot);
        }
        let loaded = self.ensure_loaded(path).ok()?;
        if let Some(note) = loaded.note {
            self.status = format!("{path}: {note}");
        }
        Some(loaded.slot)
    }

    pub(crate) fn garbage_collect_samples(&mut self) {
        self.drain_sample_returns();
        let referenced: std::collections::HashSet<&str> = self
            .song
            .tracks
            .iter()
            .flat_map(|t| t.blocks.iter().map(|b| b.source.as_str()))
            .filter(|s| !s.is_empty())
            .collect();
        let to_remove: Vec<(String, Slot)> = self
            .samples
            .iter()
            .filter(|(path, _)| !referenced.contains(path.as_str()))
            .map(|(path, &slot)| (path.clone(), slot))
            .collect();
        for (path, slot) in to_remove {
            self.samples.remove(&path);
            self.loaded_samples.remove(&slot);
            self.sample_rates.remove(&slot);
            self.slots.release(slot);
            if let Some(producer) = self.producer.as_mut() {
                let _ = producer.push(SampleMsg::FreeInto {
                    slot,
                    table: Box::new(SampleTable::with_capacity(1)),
                });
            }
        }
    }

    pub(crate) fn missing_samples(&self) -> Vec<String> {
        let mut missing: Vec<String> = self
            .song
            .tracks
            .iter()
            .flat_map(|t| t.blocks.iter())
            .filter(|b| !b.source.is_empty() && !self.samples.contains_key(&b.source))
            .map(|b| b.source.clone())
            .collect();
        missing.sort_unstable();
        missing.dedup();
        missing
    }

    pub(crate) fn replace_sample_source(&mut self, old_path: &str, new_path: &str) -> bool {
        let mut changed = false;
        for track in &mut self.song.tracks {
            for block in &mut track.blocks {
                if block.source == old_path {
                    block.source = new_path.to_string();
                    changed = true;
                }
            }
        }
        changed
    }

    pub(crate) fn relink_sample(&mut self, old_path: &str, new_path: &str) {
        if self.load_sample_source(new_path).is_none() {
            self.status = format!("cannot load {new_path}");
            return;
        }
        if !self.replace_sample_source(old_path, new_path) {
            self.garbage_collect_samples();
            self.status = format!("no blocks reference {}", file_label(old_path));
            return;
        }
        self.garbage_collect_samples();
        self.repush_lanes();
        self.status = format!(
            "relinked {} -> {}",
            file_label(old_path),
            file_label(new_path)
        );
    }

    pub(crate) fn search_missing_samples(&mut self, folder: &str) {
        let missing = self.missing_samples();
        if missing.is_empty() {
            self.status = "no missing samples to recover".into();
            return;
        }
        let root = Path::new(folder);
        if !root.is_dir() {
            self.status = format!("folder not found: {folder}");
            return;
        }
        let mut index: std::collections::HashMap<String, Vec<std::path::PathBuf>> =
            std::collections::HashMap::new();
        collect_audio_files(root, 0, &mut index);

        let mut recovered = 0usize;
        for old_path in &missing {
            let Some(candidate) = best_candidate(old_path, &index) else {
                continue;
            };
            let new_path = candidate.to_string_lossy().into_owned();
            if self.load_sample_source(&new_path).is_some()
                && self.replace_sample_source(old_path, &new_path)
            {
                recovered += 1;
            }
        }
        if recovered > 0 {
            self.garbage_collect_samples();
            self.repush_lanes();
            self.status = format!(
                "recovered {recovered} of {} missing sample(s)",
                missing.len()
            );
        } else {
            self.status = format!("no matching samples found in {folder}");
        }
    }

    pub(super) fn try_auto_relink(&self, project_dir: &Path, old_path: &str) -> Option<String> {
        let old = Path::new(old_path);
        let file_name = old.file_name()?;
        let mut candidates = vec![
            project_dir.join(file_name),
            project_dir.join("Samples").join(file_name),
            project_dir.join("samples").join(file_name),
        ];
        let parts: Vec<_> = old
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => Some(s),
                _ => None,
            })
            .collect();
        for depth in [2usize, 3] {
            if parts.len() >= depth {
                let mut rel = project_dir.to_path_buf();
                for part in &parts[parts.len() - depth..] {
                    rel.push(part);
                }
                candidates.push(rel);
            }
        }
        candidates
            .into_iter()
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
    }
}

fn file_label(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}

fn is_audio_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "wav"
            | "mp3"
            | "flac"
            | "m4a"
            | "aac"
            | "ogg"
            | "oga"
            | "opus"
            | "aiff"
            | "aif"
            | "caf"
            | "alac"
            | "wma"
    )
}

fn collect_audio_files(
    dir: &Path,
    depth: usize,
    index: &mut std::collections::HashMap<String, Vec<std::path::PathBuf>>,
) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || name_str == "node_modules" || name_str == "target" {
            continue;
        }
        if path.is_dir() {
            collect_audio_files(&path, depth + 1, index);
        } else if path.is_file() && is_audio_path(&path) {
            index
                .entry(name_str.to_ascii_lowercase())
                .or_default()
                .push(path);
        }
    }
}

fn best_candidate<'a>(
    old_path: &str,
    index: &'a std::collections::HashMap<String, Vec<std::path::PathBuf>>,
) -> Option<&'a std::path::PathBuf> {
    let old = Path::new(old_path);
    let exact_name = old.file_name()?.to_string_lossy();
    let lower_name = exact_name.to_ascii_lowercase();
    let candidates = index.get(&lower_name)?;
    let old_parent = old
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_ascii_lowercase());

    let same_parent = |p: &&std::path::PathBuf| {
        old_parent.as_ref().is_some_and(|want| {
            p.parent()
                .and_then(|par| par.file_name())
                .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase() == *want)
        })
    };
    let same_case = |p: &&std::path::PathBuf| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy() == exact_name)
    };

    candidates
        .iter()
        .find(|p| same_case(p) && same_parent(p))
        .or_else(|| candidates.iter().find(|p| same_case(p)))
        .or_else(|| candidates.iter().find(|p| same_parent(p)))
        .or_else(|| candidates.first())
}

struct Loaded {
    slot: Slot,
    frames: usize,
    rate: u32,
    note: Option<String>,
}

fn decode_note(sample: &Sample) -> Option<String> {
    let mut notes = Vec::new();
    if sample.truncated {
        notes.push(format!(
            "truncated to the first {} frames",
            wav::MAX_DECODED_FRAMES
        ));
    }
    if let Some(error) = &sample.error {
        notes.push(format!("stopped early: {error}"));
    }
    (!notes.is_empty()).then(|| notes.join(", "))
}

fn push_load(
    producer: &mut Producer<SampleMsg>,
    slot: Slot,
    rate: u32,
    frames: Arc<[f32]>,
    transients: Arc<[u32]>,
) -> bool {
    producer
        .push(SampleMsg::LoadWithTransients {
            slot,
            frames,
            transients,
            rate: rate as f32,
        })
        .is_ok()
}

/// Reduce mono frames to `buckets` peak values in `0..=1`, for drawing an audio
/// block's waveform.
pub fn peaks(frames: &[f32], buckets: usize) -> Vec<f32> {
    if frames.is_empty() || buckets == 0 {
        return Vec::new();
    }
    (0..buckets)
        .map(|bucket| {
            let start = bucket * frames.len() / buckets;
            let end = ((bucket + 1) * frames.len() / buckets)
                .max(start + 1)
                .min(frames.len());
            frames[start..end]
                .iter()
                .fold(0.0f32, |peak, frame| peak.max(frame.abs()))
                .min(1.0)
        })
        .collect()
}

/// Compute a log-spaced frequency spectrum (`30 Hz..18 kHz`) and time slices for `frames`.
pub fn clip_spectrum(frames: &[f32], sample_rate: u32) -> ClipSpectrum {
    let sr = sample_rate.max(1) as f32;
    let duration_seconds = frames.len() as f32 / sr;
    if frames.is_empty() {
        return ClipSpectrum {
            overall: vec![0.0; SPECTRUM_BINS],
            slices: Vec::new(),
            duration_seconds: 0.0,
        };
    }
    let window_len = 512usize.min(frames.len());
    let mut coeffs = [0.0f32; SPECTRUM_BINS];
    for (i, coeff) in coeffs.iter_mut().enumerate() {
        let frac = i as f32 / (SPECTRUM_BINS.saturating_sub(1).max(1)) as f32;
        let freq = (30.0 * (18_000.0f32 / 30.0).powf(frac)).min(sr * 0.48);
        let omega = std::f32::consts::TAU * freq / sr;
        *coeff = 2.0 * omega.cos();
    }
    let slice_count = SPECTRUM_SLICES.min(frames.len().max(1));
    let mut slices = Vec::with_capacity(slice_count);
    let mut overall_accum = vec![0.0f32; SPECTRUM_BINS];

    for s in 0..slice_count {
        let center = s * frames.len() / slice_count;
        let start = center.saturating_sub(window_len / 2);
        let end = (start + window_len).min(frames.len());
        let win = &frames[start..end];
        let n = win.len().max(1) as f32;
        let mut bins = Vec::with_capacity(SPECTRUM_BINS);
        for (b, &coeff) in coeffs.iter().enumerate() {
            let mut s1 = 0.0f32;
            let mut s2 = 0.0f32;
            for (k, &sample) in win.iter().enumerate() {
                let hann = 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / n).cos();
                let s0 = sample * hann + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
            let mag = (power.sqrt() / (n * 0.25)).max(1e-5);
            let db_norm = ((20.0 * mag.log10() + 54.0) / 54.0).clamp(0.0, 1.0);
            overall_accum[b] =
                overall_accum[b].max(db_norm * 0.85) + db_norm * (0.35 / slice_count as f32);
            bins.push(db_norm);
        }
        slices.push(bins);
    }

    for v in &mut overall_accum {
        *v = v.clamp(0.0, 1.0);
    }

    ClipSpectrum {
        overall: overall_accum,
        slices,
        duration_seconds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Event;

    /// A 16-bit mono WAV holding `frames` frames of a low square wave.
    fn write_wav(path: &Path, frames: usize) {
        let mut data = Vec::new();
        for frame in 0..frames {
            let value: i16 = if frame % 2 == 0 { 8_192 } else { -8_192 };
            data.extend_from_slice(&value.to_le_bytes());
        }
        let mut file = Vec::new();
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt ");
        file.extend_from_slice(&16u32.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&44_100u32.to_le_bytes());
        file.extend_from_slice(&88_200u32.to_le_bytes());
        file.extend_from_slice(&2u16.to_le_bytes());
        file.extend_from_slice(&16u16.to_le_bytes());
        file.extend_from_slice(b"data");
        file.extend_from_slice(&(data.len() as u32).to_le_bytes());
        file.extend_from_slice(&data);
        std::fs::write(path, file).expect("the test wav should be writable");
    }

    fn headless_app() -> App {
        App::new_silent().expect("silent app should build")
    }

    /// A sample path, written on demand, that the test removes afterwards.
    struct TempWav(std::path::PathBuf);

    impl TempWav {
        fn new(name: &str, frames: usize) -> Self {
            let path = std::env::temp_dir().join(format!("cassette-{name}.wav"));
            write_wav(&path, frames);
            Self(path)
        }

        fn path(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for TempWav {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn a_dropped_sample_becomes_an_audio_block() {
        let wav = TempWav::new("drop", 22_050);
        let mut app = headless_app();
        app.handle(Event::ImportSample {
            track: 2,
            path: wav.path(),
            start_beats: 4.0,
        });
        let block = &app.song.tracks[2].blocks[0];
        assert_eq!(block.kind, TrackKind::Audio);
        assert_eq!(block.source, wav.path());
        assert_eq!(block.name, "cassette-drop");
        assert_eq!(block.start_beats, 4.0);
        assert!(
            (block.length_beats - 1.0).abs() < 1e-3,
            "half a second at 120 bpm is one beat, got {}",
            block.length_beats
        );
        assert!(app.samples.contains_key(&wav.path()));
        assert!(app.status.contains("loaded"), "status: {}", app.status);
    }

    #[test]
    fn a_drop_makes_a_midi_track_an_audio_track() {
        let wav = TempWav::new("flip", 22_050);
        let mut app = headless_app();
        assert_eq!(app.song.tracks[0].kind, TrackKind::Midi);
        app.handle(Event::ImportSample {
            track: 0,
            path: wav.path(),
            start_beats: 0.0,
        });
        assert_eq!(app.song.tracks[0].kind, TrackKind::Audio);
        assert!(app.status.contains("AUDIO"), "status: {}", app.status);
    }

    #[test]
    fn dropping_the_same_file_twice_shares_one_slot() {
        let wav = TempWav::new("shared", 22_050);
        let mut app = headless_app();
        app.handle(Event::ImportSample {
            track: 2,
            path: wav.path(),
            start_beats: 0.0,
        });
        app.handle(Event::ImportSample {
            track: 3,
            path: wav.path(),
            start_beats: 0.0,
        });
        assert_eq!(app.samples.len(), 1);
        assert_eq!(app.mirror(2)[0].slot, app.mirror(3)[0].slot);
    }

    #[test]
    fn an_unreadable_file_reports_instead_of_loading() {
        let mut app = headless_app();
        app.handle(Event::ImportSample {
            track: 2,
            path: "/nonexistent/cassette.wav".into(),
            start_beats: 0.0,
        });
        assert!(app.song.tracks[2].blocks.is_empty());
        assert!(app.status.contains("cannot read"), "status: {}", app.status);
    }

    #[test]
    fn more_than_eight_samples_load_into_distinct_slots() {
        let wavs: Vec<TempWav> = (0..20)
            .map(|index| TempWav::new(&format!("many-{index}"), 2_205 + index))
            .collect();
        let mut app = headless_app();
        for (index, wav) in wavs.iter().enumerate() {
            app.handle(Event::ImportSample {
                track: 2,
                path: wav.path(),
                start_beats: index as f32 * 4.0,
            });
        }
        assert_eq!(app.song.tracks[2].blocks.len(), 20);
        assert_eq!(app.samples.len(), 20);
        let mut slots: Vec<Slot> = app.samples.values().copied().collect();
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), 20);
        assert_eq!(app.loaded_samples.len(), 20);
    }

    #[test]
    fn a_collected_sample_hands_its_slot_to_the_next_load() {
        let first = TempWav::new("recycle-a", 2_205);
        let second = TempWav::new("recycle-b", 2_205);
        let mut app = headless_app();
        app.handle(Event::ImportSample {
            track: 2,
            path: first.path(),
            start_beats: 0.0,
        });
        let slot = app.samples[&first.path()];
        app.song.tracks[2].blocks.clear();
        app.garbage_collect_samples();
        app.handle(Event::ImportSample {
            track: 2,
            path: second.path(),
            start_beats: 0.0,
        });
        assert_eq!(app.samples.get(&second.path()), Some(&slot));
    }

    #[test]
    fn a_truncated_or_cut_short_decode_is_reported() {
        let clean = Sample {
            frames: vec![0.0],
            sample_rate: 44_100,
            source_channels: 1,
            source_frames: 1,
            truncated: false,
            error: None,
        };
        assert_eq!(decode_note(&clean), None);
        let cut = Sample {
            truncated: true,
            error: Some("boom".into()),
            ..clean
        };
        let note = decode_note(&cut).expect("a note");
        assert!(
            note.contains("truncated") && note.contains("boom"),
            "{note}"
        );
    }

    #[test]
    fn a_sample_load_lands_in_the_lowest_free_slot() {
        let first = TempWav::new("lowest-a", 2_205);
        let second = TempWav::new("lowest-b", 2_205);
        let mut app = headless_app();
        for wav in [&first, &second] {
            app.handle(Event::ImportSample {
                track: 2,
                path: wav.path(),
                start_beats: 0.0,
            });
        }
        assert_eq!(app.samples.get(&first.path()), Some(&0));
        assert_eq!(app.samples.get(&second.path()), Some(&1));
    }

    #[test]
    fn peaks_reduce_a_waveform_to_unit_range() {
        let frames: Vec<f32> = (0..1_024).map(|frame| frame as f32 / 1_023.0).collect();
        let peaks = peaks(&frames, WAVEFORM_BUCKETS);
        assert_eq!(peaks.len(), WAVEFORM_BUCKETS);
        assert!(peaks.iter().all(|peak| (0.0..=1.0).contains(peak)));
        assert!(peaks.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(peaks[WAVEFORM_BUCKETS - 1], 1.0);
    }

    #[test]
    fn peaks_of_silence_are_flat() {
        assert_eq!(peaks(&[0.0; 64], 4), vec![0.0; 4]);
        assert!(peaks(&[], 8).is_empty());
    }

    #[test]
    fn peaks_survive_more_buckets_than_frames() {
        let peaks = peaks(&[0.5, 0.25], 8);
        assert_eq!(peaks.len(), 8);
        assert_eq!(peaks[7], 0.25);
    }
}
