//! Project audio export and file recording.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use super::App;
use crate::core::meter::MeterBank;
use crate::core::render::{RenderCore, RtCommand};
use crate::core::sample::{SampleMsg, SampleTable};
use crate::core::wav;
use crate::models::{EffectChain, Song};
use crate::ui::view::Cursor;

pub(super) const EXPORT_SAMPLE_RATE: u32 = 44_100;
const MAX_EXPORT_SECONDS: f32 = 600.0;

impl App {
    pub(super) fn report_export_progress(&mut self, progress: Option<f32>) {
        self.export_progress = progress;
        if let Some(reporter) = &self.progress_reporter {
            reporter(progress);
        }
    }

    pub(crate) fn export_audio(&mut self, target_path: Option<String>) {
        self.end_take();
        self.send(RtCommand::Stop);
        self.send(RtCommand::Seek {
            beats: self.marker_beats,
        });
        let path = target_path
            .map(PathBuf::from)
            .unwrap_or_else(|| default_export_path("export", "wav"));
        self.status = match self.render_to(&path) {
            Ok(truncated) => format!(
                "exported audio to {}{}",
                path.display(),
                if truncated {
                    " (cut at 10 minutes)"
                } else {
                    ""
                }
            ),
            Err(error) => format!("export audio failed: {error:#}"),
        };
        self.report_export_progress(None);
    }

    pub(crate) fn export_stems(&mut self, dir: Option<String>) {
        self.end_take();
        self.send(RtCommand::Stop);
        self.send(RtCommand::Seek {
            beats: self.marker_beats,
        });
        let base_dir = dir
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_directory().join("stems"));
        if let Err(e) = std::fs::create_dir_all(&base_dir) {
            self.status = format!("export stems failed: {e}");
            return;
        }

        let tracks_with_blocks: Vec<(usize, String)> = self
            .song
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.blocks.is_empty())
            .map(|(i, t)| (i, t.name.clone()))
            .collect();

        if tracks_with_blocks.is_empty() {
            self.status = "no tracks to export stems for".into();
            return;
        }

        let mut exported = 0;
        for (track_idx, track_name) in &tracks_with_blocks {
            let safe_name = file_safe(track_name);
            let file_name = if safe_name.is_empty() {
                format!("track_{}", track_idx + 1)
            } else {
                safe_name
            };
            let stem_path = base_dir.join(format!("{file_name}.wav"));
            match self.render_tracks_to(Some(*track_idx), &stem_path) {
                Ok(_) => exported += 1,
                Err(error) => {
                    self.status = format!("export stems failed: {error:#}");
                    self.report_export_progress(None);
                    return;
                }
            }
        }

        self.status = format!("exported {exported} stems to {}", base_dir.display());
        self.report_export_progress(None);
    }

    fn render_to(&mut self, path: &Path) -> Result<bool> {
        self.render_tracks_to(None, path)
    }

    fn render_tracks_to(&mut self, solo_track: Option<usize>, path: &Path) -> Result<bool> {
        let sample_rate = EXPORT_SAMPLE_RATE;
        let max_end_beats = self
            .song
            .tracks
            .iter()
            .flat_map(|t| t.blocks.iter())
            .map(|b| b.end_beats())
            .fold(0.0f32, f32::max);
        let active_beats = if max_end_beats > 0.0 {
            max_end_beats
        } else {
            16.0
        };
        let bpm = self.song.bpm();
        let tail_beats = (2.0 * bpm / 60.0).max(2.0);
        let total_beats = active_beats + tail_beats;
        let wanted = total_beats * (60.0 / bpm);
        let seconds = wanted.min(MAX_EXPORT_SECONDS);
        let total_frames = (seconds * sample_rate as f32) as usize;

        let mut core = RenderCore::new(&self.song, sample_rate);
        self.load_samples_into(&mut core);
        for track in 0..self.song.tracks.len() {
            core.set_blocks(track, self.mirror(track));
            core.set_notes(track, self.mirror_notes(track));
            core.apply(RtCommand::SetEffects {
                track: track as u8,
                chain: EffectChain::from_effects(&self.song.tracks[track].effects),
            });
            if let Some(solo_idx) = solo_track {
                let is_solo = track == solo_idx;
                core.apply(RtCommand::SetTrackMix {
                    track: track as u8,
                    volume: self.song.tracks[track].volume,
                    pan: self.song.tracks[track].pan,
                    muted: !is_solo,
                    solo: is_solo,
                });
            }
        }
        if solo_track.is_some() {
            core.apply(RtCommand::SetMasterVolume { volume: 1.0 });
            core.apply(RtCommand::SetMasterEffects {
                chain: EffectChain::EMPTY,
            });
        } else {
            core.apply(RtCommand::SetMasterVolume {
                volume: self.song.master_volume,
            });
            core.apply(RtCommand::SetMasterEffects {
                chain: EffectChain::from_effects(&self.song.master_effects),
            });
        }

        core.apply(RtCommand::SetLooping { looping: false });
        core.apply(RtCommand::Seek { beats: 0.0 });
        core.apply(RtCommand::Play);

        let output = self.render_frames(&mut core, total_frames);
        write_atomic(path, |temp| {
            wav::encode_pcm16(temp, &output, 2, sample_rate)
        })?;
        Ok(wanted > MAX_EXPORT_SECONDS)
    }

    /// Hand an offline render core every loaded sample, at its own rate.
    pub(super) fn load_samples_into(&self, core: &mut RenderCore) {
        if let Some(highest) = self.loaded_samples.keys().max() {
            core.push_sample(SampleMsg::Grow {
                table: Box::new(SampleTable::with_capacity(*highest as usize + 1)),
            });
        }
        for (&slot, frames) in &self.loaded_samples {
            let rate = self
                .sample_rates
                .get(&slot)
                .map(|&rate| rate as f32)
                .unwrap_or(core.sample_rate() as f32);
            core.push_sample(SampleMsg::Load {
                slot,
                frames: Arc::clone(frames),
                rate,
            });
        }
    }

    /// Run a playing render core for `total_frames` stereo frames, reporting
    /// progress as it goes. The caller clears the progress once it is done.
    pub(super) fn render_frames(&mut self, core: &mut RenderCore, total_frames: usize) -> Vec<f32> {
        self.report_export_progress(Some(0.0));

        let mut output = Vec::with_capacity(total_frames * 2);
        let mut buffer = [0.0f32; 1024];
        let mut frames_rendered = 0;
        let mut last_pct = 0;

        while frames_rendered < total_frames {
            let chunk_frames = (total_frames - frames_rendered).min(buffer.len() / 2);
            let slice = &mut buffer[..chunk_frames * 2];
            slice.fill(0.0);
            core.process(slice);
            output.extend_from_slice(slice);
            frames_rendered += chunk_frames;

            if let Some(pct) = (frames_rendered * 100).checked_div(total_frames) {
                let pct = pct as u32;
                if pct != last_pct {
                    last_pct = pct;
                    self.report_export_progress(Some(pct as f32 / 100.0));
                }
            }
        }
        output
    }

    pub(crate) fn export_project(&mut self, target_path: Option<String>) {
        let path = if let Some(target) = target_path {
            let mut p = PathBuf::from(target);
            if p.extension().is_none() {
                p.set_extension("cassette");
            }
            p
        } else if let Some(remembered) = self.project_path.clone() {
            remembered
        } else {
            default_export_path("project", "cassette")
        };
        let json = match serde_json::to_string_pretty(&self.song) {
            Ok(json) => json,
            Err(error) => {
                self.status = format!("serializing project failed: {error}");
                return;
            }
        };
        self.status = match write_atomic(&path, |temp| {
            std::fs::write(temp, json).with_context(|| format!("writing {}", temp.display()))
        }) {
            Ok(()) => {
                self.project_path = Some(path.clone());
                self.saved_revision = self.edit_revision;
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("project.cassette");
                format!("saved {file_name}")
            }
            Err(error) => format!("export project failed: {error:#}"),
        };
    }

    pub(crate) fn load_project(&mut self, target_path: Option<String>) {
        let path = if let Some(target) = target_path {
            let mut p = PathBuf::from(target);
            if p.extension().is_none() {
                if !p.exists()
                    && !p.with_extension("cassette").exists()
                    && p.with_extension("json").exists()
                {
                    p.set_extension("json");
                } else {
                    p.set_extension("cassette");
                }
            }
            Some(p)
        } else {
            latest_project_path()
        };
        let Some(path) = path else {
            self.status = "no saved project found to load".into();
            return;
        };
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                self.status = format!("load project failed: {error}");
                return;
            }
        };
        let mut song: Song = match serde_json::from_str(&content) {
            Ok(song) => song,
            Err(error) => {
                self.status = format!("parsing project failed: {error}");
                return;
            }
        };
        let problems = match song.sanitize() {
            Ok(problems) => problems,
            Err(error) => {
                self.status = format!("project rejected: {error}");
                return;
            }
        };

        self.reset_session();
        self.song = song;
        self.meters = MeterBank::new(self.song.tracks.len());

        let mut sources: Vec<String> = self
            .song
            .tracks
            .iter()
            .flat_map(|t| t.blocks.iter())
            .filter(|b| !b.source.is_empty())
            .map(|b| b.source.clone())
            .collect();
        sources.sort_unstable();
        sources.dedup();
        let project_dir = path.parent();
        let mut relinked = 0usize;
        let mut missing = Vec::new();
        for source in sources {
            if self.load_sample_source(&source).is_some() {
                continue;
            }
            if let Some(dir) = project_dir
                && let Some(found) = self.try_auto_relink(dir, &source)
                && self.load_sample_source(&found).is_some()
            {
                self.replace_sample_source(&source, &found);
                relinked += 1;
                continue;
            }
            missing.push(source);
        }

        self.resync();

        self.project_path = Some(path.clone());
        self.saved_revision = self.edit_revision;

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project.cassette");
        let mut status = format!("loaded {file_name}");
        if !problems.is_empty() {
            status.push_str(&format!("; fixed: {}", problems.join(", ")));
        }
        if relinked > 0 {
            status.push_str(&format!("; relinked {relinked} sample(s)"));
        }
        if !missing.is_empty() {
            status.push_str(&format!(
                "; {} sample(s) could not be loaded: {}",
                missing.len(),
                missing.join(", ")
            ));
        }
        self.status = status;
    }

    fn reset_session(&mut self) {
        self.held.clear();
        self.rename = None;
        self.cursor = Cursor::default();
        self.send(RtCommand::AllNotesOff);
        self.send(RtCommand::Stop);
        self.engine.reset_effect_chains();
        if let Some(producer) = self.producer.as_mut() {
            for &slot in self.samples.values() {
                let _ = producer.push(SampleMsg::Free { slot });
            }
        }
        self.samples.clear();
        self.loaded_samples.clear();
        self.sample_rates.clear();
        self.slots.clear();
    }
}

pub(super) fn write_atomic(path: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("creating directory {}", parent.display()))?;
    let name = path
        .file_name()
        .map_or_else(|| "out".into(), |n| n.to_string_lossy().into_owned());
    let temp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = write(&temp).and_then(|()| {
        std::fs::rename(&temp, path).with_context(|| format!("replacing {}", path.display()))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// A name with every character a file name may trip on replaced by `_`.
pub(super) fn file_safe(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn default_directory() -> PathBuf {
    let env_dir = std::env::var("CASSETTE_SAMPLES_DIR")
        .or_else(|_| std::env::var("ZBOUB_SAMPLES_DIR"))
        .ok();
    if let Some(dir) = env_dir
        && !dir.is_empty()
    {
        PathBuf::from(dir)
    } else if let Ok(home) = std::env::var("HOME") {
        let music = Path::new(&home).join("Music");
        if music.is_dir() {
            music
        } else {
            PathBuf::from(home)
        }
    } else {
        PathBuf::from(".")
    }
}

fn default_export_path(prefix: &str, ext: &str) -> PathBuf {
    let base = default_directory();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    base.join(format!("cassette-{prefix}-{timestamp}.{ext}"))
}

fn latest_project_path() -> Option<PathBuf> {
    let base = default_directory();
    let entries = std::fs::read_dir(&base).ok()?;
    let mut projects: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?;
            if (name.starts_with("cassette-project-") || name.starts_with("zboub69-project-"))
                && (name.ends_with(".cassette") || name.ends_with(".json"))
            {
                let mtime = e.metadata().ok()?.modified().ok()?;
                Some((mtime, path))
            } else {
                None
            }
        })
        .collect();
    projects.sort_by_key(|b| std::cmp::Reverse(b.0));
    projects.into_iter().next().map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn headless_app() -> App {
        App::new_silent().expect("silent app should build")
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "cassette-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn arg(&self, name: &str) -> Option<String> {
            Some(self.file(name).to_string_lossy().into_owned())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn audio_export_writes_valid_wav() {
        let mut app = headless_app();
        let dir = TempDir::new();
        app.export_audio(dir.arg("out.wav"));
        let meta = std::fs::metadata(dir.file("out.wav")).expect("metadata should exist");
        assert!(meta.len() > 44);
        assert!(app.status.contains("exported audio to"));
        let leftovers = std::fs::read_dir(&dir.0).expect("list").count();
        assert_eq!(leftovers, 1, "the temp file must be renamed away");
    }

    #[test]
    fn stems_export_renders_tracks_with_blocks() {
        let mut app = headless_app();
        let dir = TempDir::new();
        app.song.tracks[0].add_block(0.0, 4.0);
        app.song.tracks[1].add_block(0.0, 4.0);
        app.export_stems(Some(dir.0.to_string_lossy().into_owned()));
        assert!(app.status.contains("exported 2 stems"));
        assert!(dir.file("Midi_1.wav").exists());
        assert!(dir.file("Midi_2.wav").exists());
        assert!(!dir.file("Audio_1.wav").exists());
    }

    #[test]
    fn audio_export_reports_progress_and_clears_it_at_the_end() {
        let mut app = headless_app();
        let reported = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&reported);
        app.set_progress_reporter(move |p| {
            sink.lock().unwrap().push(p);
        });
        let dir = TempDir::new();
        app.export_audio(dir.arg("progress.wav"));
        let reports = reported.lock().unwrap().clone();
        assert!(!reports.is_empty());
        assert_eq!(reports.first().copied(), Some(Some(0.0)));
        assert_eq!(reports.last().copied(), Some(None));
        assert!(app.ui_state().export_progress.is_none());
    }

    #[test]
    fn audio_export_stops_playback_before_rendering() {
        let mut app = headless_app();
        app.toggle_play();
        let dir = TempDir::new();
        app.export_audio(dir.arg("out.wav"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while app.ui_state().playing && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!app.ui_state().playing);
    }

    #[test]
    fn a_failed_render_reports_failure_not_success() {
        let mut app = headless_app();
        let dir = TempDir::new();
        std::fs::write(dir.file("blocker"), b"x").expect("write blocker");
        app.export_audio(Some(
            dir.file("blocker/out.wav").to_string_lossy().into_owned(),
        ));
        assert!(app.status.contains("failed"), "{}", app.status);
    }

    #[test]
    fn project_export_writes_valid_json() {
        let mut app = headless_app();
        let dir = TempDir::new();
        app.export_project(dir.arg("nested/p.json"));
        let content = std::fs::read_to_string(dir.file("nested/p.json")).expect("read content");
        assert!(content.contains("tracks"));
        assert!(content.contains("bpm"));
        assert!(content.contains("\"version\""));
        assert!(app.status.contains("saved p.json"));
    }

    #[test]
    fn project_load_restores_song_and_tempo() {
        let mut app = headless_app();
        app.song.set_bpm(142.0);
        let dir = TempDir::new();
        app.export_project(dir.arg("p.json"));

        let mut fresh = headless_app();
        assert_eq!(fresh.song.bpm(), 120.0);
        fresh.load_project(dir.arg("p.json"));
        assert_eq!(fresh.song.bpm(), 142.0);
        assert!(fresh.status.contains("loaded p.json"));
    }

    #[test]
    fn a_loop_region_is_set_cleared_and_saved_with_the_project() {
        let mut app = headless_app();
        app.submit(crate::events::Event::SetLoopRegion {
            start_beats: 8.0,
            end_beats: 4.0,
        });
        let region = app.ui_state().loop_region.expect("a region is set");
        assert_eq!((region.start_beats, region.end_beats), (4.0, 8.0));

        let dir = TempDir::new();
        app.export_project(dir.arg("p.json"));
        let mut fresh = headless_app();
        fresh.load_project(dir.arg("p.json"));
        assert_eq!(fresh.song.loop_region(), Some(region));

        fresh.submit(crate::events::Event::SetLoopRegion {
            start_beats: 2.0,
            end_beats: 2.0,
        });
        assert_eq!(fresh.ui_state().loop_region, None, "a click clears it");
    }

    fn load_json(json: &str) -> App {
        let dir = TempDir::new();
        std::fs::write(dir.file("p.json"), json).expect("write project");
        let mut app = headless_app();
        app.load_project(dir.arg("p.json"));
        app
    }

    #[test]
    fn empty_and_garbage_files_are_refused_and_change_nothing() {
        for json in ["", "{}", "[]", "not json", "{\"bpm\":120,\"tracks\":[]}"] {
            let app = load_json(json);
            assert_eq!(app.song.tracks.len(), 4, "{json:?}");
            assert!(!app.status.contains("loaded"), "{json:?}: {}", app.status);
        }
    }

    #[test]
    fn hostile_numbers_are_refused_or_clamped() {
        let app = load_json("{\"bpm\":1e999,\"tracks\":[]}");
        assert!(!app.status.contains("loaded"));

        let mut song = Song::new();
        song.set_bpm(120.0);
        let mut value = serde_json::to_value(&song).expect("to value");
        value["bpm"] = serde_json::json!(-4.0);
        value["version"] = serde_json::json!(1);
        value["tracks"][0]["volume"] = serde_json::json!(99.0);
        value["tracks"][0]["pan"] = serde_json::json!(-99.0);
        let block = serde_json::json!({
            "name": "b", "kind": "midi", "startBeats": 1e30, "lengthBeats": -5.0, "source": ""
        });
        let late = serde_json::json!({
            "name": "a", "kind": "midi", "startBeats": 8.0, "lengthBeats": 1e30, "source": ""
        });
        value["tracks"][0]["blocks"] = serde_json::json!([block, late]);
        let app = load_json(&value.to_string());
        assert!(app.status.contains("loaded"), "{}", app.status);
        assert!(app.status.contains("fixed"), "{}", app.status);
        assert_eq!(app.song.bpm(), 20.0);
        let track = &app.song.tracks[0];
        assert_eq!(track.volume, 1.0);
        assert_eq!(track.pan, -1.0);
        assert_eq!(track.blocks[0].start_beats, 8.0);
        assert_eq!(
            track.blocks[0].length_beats,
            crate::models::MAX_LENGTH_BEATS
        );
        assert_eq!(track.blocks[1].start_beats, crate::models::MAX_START_BEATS);
    }

    #[test]
    fn too_many_blocks_and_future_versions_are_handled() {
        let mut value = serde_json::to_value(Song::new()).expect("to value");
        let blocks: Vec<_> = (0..200)
            .map(|i| {
                serde_json::json!({
                    "name": "b", "kind": "midi",
                    "startBeats": 200 - i, "lengthBeats": 1.0, "source": ""
                })
            })
            .collect();
        value["tracks"][1]["blocks"] = serde_json::Value::Array(blocks);
        let app = load_json(&value.to_string());
        let lane = &app.song.tracks[1].blocks;
        assert_eq!(lane.len(), 200);
        assert!(
            lane.windows(2)
                .all(|w| w[0].start_beats <= w[1].start_beats)
        );

        value["version"] = serde_json::json!(99);
        let app = load_json(&value.to_string());
        assert!(app.status.contains("rejected"), "{}", app.status);
    }

    #[test]
    fn loading_resets_session_state_and_reports_missing_samples() {
        let mut value = serde_json::to_value(Song::new()).expect("to value");
        value["tracks"][2]["blocks"] = serde_json::json!([{
            "name": "gone", "kind": "audio", "startBeats": 0.0,
            "lengthBeats": 4.0, "source": "/nonexistent/gone.wav"
        }]);
        let dir = TempDir::new();
        std::fs::write(dir.file("p.json"), value.to_string()).expect("write");
        let mut app = headless_app();
        app.handle(crate::events::Event::NoteOn {
            pitch: 60,
            velocity: 100,
        });
        app.rename = Some("half typed".into());
        app.cursor.track = 3;
        app.samples.insert("old.wav".into(), 5);
        app.loaded_samples.insert(5, Arc::from(vec![0.0f32; 4]));
        app.load_project(dir.arg("p.json"));
        assert!(app.held.is_empty());
        assert!(app.rename.is_none());
        assert_eq!(app.cursor, Cursor::default());
        assert!(app.samples.is_empty());
        assert!(app.loaded_samples.is_empty());
        assert!(app.status.contains("could not be loaded"), "{}", app.status);
        assert!(app.status.contains("gone.wav"));
    }

    fn add_note(app: &mut App, start_beats: f32) {
        app.submit(crate::events::Event::AddNote {
            track: 0,
            block: 0,
            pitch: 64,
            start_beats,
            length_beats: 1.0,
            velocity: 90,
        });
    }

    fn app_with_notes() -> App {
        let mut app = headless_app();
        app.submit(crate::events::Event::CreateBlock {
            track: 0,
            start_beats: 4.0,
            length_beats: 4.0,
        });
        add_note(&mut app, 2.0);
        add_note(&mut app, 0.5);
        app
    }

    #[test]
    fn notes_survive_a_save_and_load_in_drawing_order() {
        let app = app_with_notes();
        let saved = app.song.tracks[0].blocks[0].notes.clone();
        assert_eq!(saved.len(), 2);
        let mut source = app;
        let dir = TempDir::new();
        source.export_project(dir.arg("p.json"));
        let content = std::fs::read_to_string(dir.file("p.json")).expect("read content");
        assert!(content.contains("\"version\": 1"), "{content}");

        let mut fresh = headless_app();
        fresh.load_project(dir.arg("p.json"));
        assert!(fresh.status.contains("loaded"), "{}", fresh.status);
        assert!(!fresh.status.contains("fixed"), "{}", fresh.status);
        assert_eq!(fresh.song.tracks[0].blocks[0].notes, saved);
        assert_eq!(fresh.mirror_notes(0)[0].start_beats, 4.5);
    }

    #[test]
    fn an_effect_chain_survives_a_save_and_load() {
        use crate::models::EffectKind;
        let mut app = headless_app();
        for kind in [EffectKind::Delay, EffectKind::Filter] {
            app.submit(crate::events::Event::AddEffect {
                track: 0,
                kind,
                index: None,
            });
        }
        app.submit(crate::events::Event::SetEffectParam {
            track: 0,
            index: 1,
            param: 0,
            value: 2.0,
        });
        app.submit(crate::events::Event::SetEffectEnabled {
            track: 0,
            index: 0,
            enabled: false,
        });
        let dir = TempDir::new();
        app.export_project(dir.arg("p.json"));
        app.export_audio(dir.arg("out.wav"));
        assert!(app.status.contains("exported audio to"), "{}", app.status);

        let mut fresh = headless_app();
        fresh.load_project(dir.arg("p.json"));
        assert!(!fresh.status.contains("fixed"), "{}", fresh.status);
        assert_eq!(fresh.song.tracks[0].effects, app.song.tracks[0].effects);

        let mut value = serde_json::to_value(&app.song).expect("to value");
        value["tracks"][0]
            .as_object_mut()
            .expect("track")
            .remove("effects");
        let old = load_json(&value.to_string());
        assert!(old.status.contains("loaded"), "{}", old.status);
        assert!(old.song.tracks[0].effects.is_empty());
    }

    #[test]
    fn a_v0_7_0_project_without_notes_loads() {
        let mut value = serde_json::to_value(app_with_notes().song).expect("to value");
        for track in value["tracks"].as_array_mut().expect("tracks") {
            for block in track["blocks"].as_array_mut().expect("blocks") {
                block.as_object_mut().expect("block").remove("notes");
            }
        }
        assert!(!value.to_string().contains("notes"));
        let app = load_json(&value.to_string());
        assert!(app.status.contains("loaded"), "{}", app.status);
        assert_eq!(app.song.tracks[0].blocks.len(), 1);
        assert!(app.song.tracks[0].blocks[0].notes.is_empty());
    }

    #[test]
    fn an_exported_note_sounds_at_its_time_and_not_before() {
        let mut app = headless_app();
        app.submit(crate::events::Event::CreateBlock {
            track: 0,
            start_beats: 0.0,
            length_beats: 8.0,
        });
        add_note(&mut app, 4.0);
        let dir = TempDir::new();
        app.export_audio(dir.arg("out.wav"));
        assert!(app.status.contains("exported audio to"), "{}", app.status);

        let sample = wav::decode(&dir.file("out.wav"), usize::MAX).expect("decode export");
        let frames_per_beat = EXPORT_SAMPLE_RATE as f32 * 60.0 / app.song.bpm();
        let at = |beats: f32| (beats * frames_per_beat) as usize;
        let loudest = |from: f32, to: f32| {
            sample.frames[at(from)..at(to)]
                .iter()
                .fold(0.0f32, |peak, v| peak.max(v.abs()))
        };
        assert!(loudest(0.0, 3.9) < 0.001, "silent before the note");
        assert!(loudest(4.0, 5.0) > 0.01, "audible during the note");
    }

    #[test]
    fn an_added_delay_echoes_in_the_export() {
        let mut app = headless_app();
        app.submit(crate::events::Event::CreateBlock {
            track: 0,
            start_beats: 0.0,
            length_beats: 1.0,
        });
        add_note(&mut app, 0.0);
        app.submit(crate::events::Event::AddEffect {
            track: 0,
            kind: crate::models::EffectKind::Delay,
            index: None,
        });
        let dir = TempDir::new();
        app.export_audio(dir.arg("out.wav"));
        let sample = wav::decode(&dir.file("out.wav"), usize::MAX).expect("decode export");
        let frames_per_beat = EXPORT_SAMPLE_RATE as f32 * 60.0 / app.song.bpm();
        let tail = &sample.frames[(2.0 * frames_per_beat) as usize..];
        let peak = tail.iter().fold(0.0f32, |peak, v| peak.max(v.abs()));
        assert!(
            peak > 0.001,
            "the delay keeps sounding after the note: {peak}"
        );
    }

    #[test]
    fn an_added_sidechain_compressor_ducks_the_export() {
        let mut app = headless_app();
        app.submit(crate::events::Event::CreateBlock {
            track: 0,
            start_beats: 0.0,
            length_beats: 1.0,
        });
        add_note(&mut app, 0.0);
        app.submit(crate::events::Event::SetTrackMix {
            track: 0,
            volume: 1.0,
            pan: 0.0,
            muted: true,
            solo: false,
        });

        app.submit(crate::events::Event::CreateBlock {
            track: 1,
            start_beats: 0.0,
            length_beats: 4.0,
        });
        app.submit(crate::events::Event::AddNote {
            track: 1,
            block: 0,
            pitch: 60,
            start_beats: 0.0,
            length_beats: 4.0,
            velocity: 100,
        });
        app.submit(crate::events::Event::AddEffect {
            track: 1,
            kind: crate::models::EffectKind::Compressor,
            index: None,
        });
        app.submit(crate::events::Event::SetEffectSidechain {
            track: 1,
            index: 0,
            source: Some(0),
        });
        app.submit(crate::events::Event::SetEffectParam {
            track: 1,
            index: 0,
            param: 0,
            value: -20.0,
        });
        app.submit(crate::events::Event::SetEffectParam {
            track: 1,
            index: 0,
            param: 1,
            value: 10.0,
        });
        app.submit(crate::events::Event::SetEffectParam {
            track: 1,
            index: 0,
            param: 2,
            value: 0.1,
        });
        app.submit(crate::events::Event::SetEffectParam {
            track: 1,
            index: 0,
            param: 3,
            value: 50.0,
        });

        let dir = TempDir::new();
        app.export_audio(dir.arg("out.wav"));
        let sample = wav::decode(&dir.file("out.wav"), usize::MAX).expect("decode export");
        let frames_per_beat = (EXPORT_SAMPLE_RATE as f32 * 60.0 / app.song.bpm()) as usize;
        let ducked = &sample.frames[frames_per_beat / 4..frames_per_beat];
        let recovered = &sample.frames[2 * frames_per_beat..3 * frames_per_beat];
        let peak_ducked = ducked.iter().fold(0.0f32, |peak, v| peak.max(v.abs()));
        let peak_recovered = recovered.iter().fold(0.0f32, |peak, v| peak.max(v.abs()));
        assert!(peak_recovered > 0.05);
        assert!(peak_ducked < peak_recovered * 0.7);
    }

    fn audible_span(wav_path: &Path) -> (usize, usize, usize) {
        let sample = wav::decode(wav_path, usize::MAX).expect("decode export");
        let frames = &sample.frames;
        let first = frames.iter().position(|v| v.abs() > 0.01).unwrap_or(0);
        let last = frames.iter().rposition(|v| v.abs() > 0.01).unwrap_or(0);
        let crossings = frames[first..=last]
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        (first, last, crossings)
    }

    #[test]
    fn a_22k_sample_exports_at_its_own_speed_and_pitch() {
        let dir = TempDir::new();
        let source_rate = 22_050u32;
        let tone: Vec<f32> = (0..source_rate)
            .map(|i| (i as f32 / source_rate as f32 * 441.0 * std::f32::consts::TAU).sin() * 0.8)
            .collect();
        let stereo: Vec<f32> = tone.iter().flat_map(|&v| [v, v]).collect();
        wav::encode_pcm16(&dir.file("tone.wav"), &stereo, 2, source_rate).expect("write tone");

        let mut app = headless_app();
        app.submit(crate::events::Event::ImportSample {
            track: 2,
            path: dir.file("tone.wav").to_string_lossy().into_owned(),
            start_beats: 0.0,
        });
        assert_eq!(app.song.block_count(), 1, "{}", app.status);
        app.export_audio(dir.arg("out.wav"));
        assert!(app.status.contains("exported audio to"), "{}", app.status);

        let (first, last, crossings) = audible_span(&dir.file("out.wav"));
        let seconds = (last - first) as f32 / EXPORT_SAMPLE_RATE as f32;
        assert!((seconds - 1.0).abs() < 0.05, "played for {seconds} s");
        let hertz = crossings as f32 / 2.0 / seconds;
        assert!((hertz - 441.0).abs() < 15.0, "pitch was {hertz} Hz");
    }

    #[test]
    fn project_path_dirty_flag_and_cassette_extension() {
        let mut app = headless_app();
        let state = app.ui_state();
        assert_eq!(state.project_path, None);
        assert!(!state.project_dirty, "fresh app is clean");

        app.submit(crate::events::Event::CreateBlock {
            track: 0,
            start_beats: 0.0,
            length_beats: 4.0,
        });
        assert!(app.ui_state().project_dirty, "dirty after edit");

        let dir = TempDir::new();
        let base_name = dir.arg("my_session");
        app.export_project(base_name.clone());
        assert_eq!(app.status, "saved my_session.cassette");
        let expected_path = dir.file("my_session.cassette");
        assert!(expected_path.exists());
        assert_eq!(app.project_path, Some(expected_path.clone()));
        assert_eq!(
            app.ui_state().project_path,
            Some(expected_path.display().to_string())
        );
        assert!(!app.ui_state().project_dirty, "clean after save");

        app.submit(crate::events::Event::Undo);
        assert!(app.ui_state().project_dirty, "undo after save is dirty");

        app.export_project(None);
        assert_eq!(app.status, "saved my_session.cassette");
        assert!(
            !app.ui_state().project_dirty,
            "clean after saving again to remembered path"
        );

        let mut fresh = headless_app();
        fresh.load_project(base_name);
        assert_eq!(fresh.status, "loaded my_session.cassette");
        assert_eq!(fresh.project_path, Some(expected_path));
        assert!(!fresh.ui_state().project_dirty, "clean after loading");
    }

    struct CaptureBackend(
        std::sync::Arc<std::sync::Mutex<Option<crate::core::audio::RenderFn>>>,
        u32,
    );

    impl crate::core::audio::AudioBackend for CaptureBackend {
        fn name(&self) -> &'static str {
            "capture"
        }
        fn sample_rate(&self) -> u32 {
            self.1
        }
        fn start(&mut self, render: crate::core::audio::RenderFn) -> Result<()> {
            *self.0.lock().unwrap() = Some(render);
            Ok(())
        }
        fn stop(&mut self) {}
    }

    #[test]
    fn live_playback_matches_the_export_all_effects() {
        use crate::events::Event;
        use crate::models::EffectKind;
        for kind in EffectKind::ALL {
            let mut app = headless_app();
            app.song.set_bpm(95.0);
            app.resync();
            app.submit(Event::CreateBlock {
                track: 0,
                start_beats: 0.0,
                length_beats: 4.0,
            });
            for (i, start) in [0.0, 1.0, 2.0, 3.0].into_iter().enumerate() {
                app.submit(Event::AddNote {
                    track: 0,
                    block: 0,
                    pitch: 60 + i as u8 * 2,
                    start_beats: start,
                    length_beats: 0.75,
                    velocity: 100,
                });
            }
            app.submit(Event::AddEffect {
                track: 0,
                kind,
                index: None,
            });
            let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
            let song = app.song.clone();
            let engine = crate::core::engine::AudioEngine::start_with(
                &Song::new(),
                Box::new(CaptureBackend(slot.clone(), EXPORT_SAMPLE_RATE)),
                EXPORT_SAMPLE_RATE,
                String::new(),
            )
            .expect("capture engine");
            let mut live = App::with(song, engine);
            live.resync();
            live.send(RtCommand::Seek { beats: 0.0 });
            live.send(RtCommand::SetLooping { looping: false });
            live.send(RtCommand::Play);

            let dir = TempDir::new();
            app.export_audio(dir.arg("out.wav"));
            let exported = wav::decode(&dir.file("out.wav"), usize::MAX).expect("decode export");

            let mut render = slot.lock().unwrap().take().expect("render fn");
            let mut heard = Vec::new();
            let mut buffer = [0.0f32; 1024];
            while heard.len() < exported.frames.len() * 2 {
                render(&mut buffer);
                heard.extend_from_slice(&buffer);
            }
            let heard_mono: Vec<f32> = heard.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
            let worst = heard_mono
                .iter()
                .zip(&exported.frames)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 0.001, "{kind:?}: live and export differ by {worst}");
        }
    }

    #[test]
    fn missing_samples_are_auto_relinked_from_project_dir_and_recoverable_via_events() {
        let dir = TempDir::new();
        let samples_dir = dir.file("Samples");
        std::fs::create_dir_all(&samples_dir).expect("create samples dir");
        let moved_kick = samples_dir.join("kick.wav");
        let relocated_dir = dir.file("MovedLibrary");
        std::fs::create_dir_all(&relocated_dir).expect("create relocated dir");
        let moved_snare = relocated_dir.join("snare.wav");
        let tone: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        wav::encode_pcm16(&moved_kick, &tone, 1, 44_100).expect("write kick");
        wav::encode_pcm16(&moved_snare, &tone, 1, 44_100).expect("write snare");

        let mut song = Song::new();
        song.tracks[0].kind = crate::models::TrackKind::Audio;
        song.tracks[0].insert_block(crate::models::Block::new(
            "kick",
            crate::models::TrackKind::Audio,
            0.0,
            1.0,
            "/old/machine/OtherFolder/kick.wav",
        ));
        song.tracks[0].insert_block(crate::models::Block::new(
            "snare",
            crate::models::TrackKind::Audio,
            1.0,
            1.0,
            "/old/machine/Drums/snare.wav",
        ));
        let project_path = dir.file("beat.cassette");
        std::fs::write(&project_path, serde_json::to_string(&song).unwrap()).unwrap();

        let mut app = headless_app();
        app.load_project(Some(project_path.to_string_lossy().into_owned()));

        assert_eq!(app.missing_samples(), vec!["/old/machine/Drums/snare.wav"]);
        assert_eq!(
            app.song.tracks[0].blocks[0].source,
            moved_kick.to_string_lossy()
        );
        assert!(
            app.status.contains("relinked 1 sample(s)"),
            "{}",
            app.status
        );

        app.submit(crate::events::Event::SearchMissingSamples {
            folder: relocated_dir.to_string_lossy().into_owned(),
        });
        assert!(app.missing_samples().is_empty());
        assert_eq!(
            app.song.tracks[0].blocks[1].source,
            moved_snare.to_string_lossy()
        );
        assert!(app.edit_revision > app.saved_revision);

        let alt_snare = relocated_dir.join("snare_alt.wav");
        wav::encode_pcm16(&alt_snare, &tone, 1, 44_100).expect("write alt snare");
        app.submit(crate::events::Event::RelinkSample {
            old_path: moved_snare.to_string_lossy().into_owned(),
            new_path: alt_snare.to_string_lossy().into_owned(),
        });
        assert_eq!(
            app.song.tracks[0].blocks[1].source,
            alt_snare.to_string_lossy()
        );
    }

    #[test]
    fn stems_bypass_master_volume_and_fast_tempo_keeps_two_second_tail() {
        let mut app = headless_app();
        app.song.set_bpm(240.0);
        app.submit(crate::events::Event::CreateBlock {
            track: 0,
            start_beats: 0.0,
            length_beats: 1.0,
        });
        add_note(&mut app, 0.0);
        app.submit(crate::events::Event::SetMasterVolume { volume: 0.0 });
        let dir = TempDir::new();
        app.export_stems(Some(dir.0.to_string_lossy().into_owned()));
        let stem = wav::decode(&dir.file("Midi_1.wav"), usize::MAX).expect("decode stem");
        let peak = stem.frames.iter().fold(0.0f32, |p, v| p.max(v.abs()));
        assert!(peak > 0.01, "stem must bypass master volume: {peak}");
        let expected_min_seconds = 1.0 * (60.0 / 240.0) + 2.0;
        let actual_seconds = stem.frames.len() as f32 / EXPORT_SAMPLE_RATE as f32;
        assert!(
            actual_seconds + 0.01 >= expected_min_seconds,
            "expected at least {expected_min_seconds}s, got {actual_seconds}s"
        );
    }

    fn read_stereo_wav_pcm16(path: &Path) -> Vec<(f32, f32)> {
        let bytes = std::fs::read(path).expect("read exported wav");
        assert!(bytes.len() > 44);
        bytes[44..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                let l = i16::from_le_bytes([c[0], c[1]]) as f32 / 32767.0;
                let r = i16::from_le_bytes([c[2], c[3]]) as f32 / 32767.0;
                (l, r)
            })
            .collect()
    }

    fn render_realtime_stereo(app: &App, frames: usize) -> Vec<(f32, f32)> {
        let mut core = RenderCore::new(&app.song, EXPORT_SAMPLE_RATE);
        for track in 0..app.song.tracks.len() {
            core.set_blocks(track, app.mirror(track));
            core.set_notes(track, app.mirror_notes(track));
        }
        core.apply(RtCommand::SetLooping { looping: false });
        core.apply(RtCommand::Seek { beats: 0.0 });
        core.apply(RtCommand::Play);
        let mut out = vec![0.0f32; frames * 2];
        core.process(&mut out);
        out.as_chunks::<2>()
            .0
            .iter()
            .map(|f| (f[0], f[1]))
            .collect()
    }

    fn side_rms(stereo: &[(f32, f32)]) -> f32 {
        let sum: f32 = stereo
            .iter()
            .map(|(l, r)| {
                let s = (l - r) * 0.5;
                s * s
            })
            .sum();
        (sum / stereo.len().max(1) as f32).sqrt()
    }

    fn app_with_stereo_utility(params: &[f32]) -> App {
        use crate::models::{Block, Effect, EffectKind, Note, TrackKind};

        let mut app = headless_app();
        app.song.set_bpm(240.0);
        for (track, pitch, pan) in [(0, 60, -0.7), (1, 67, 0.7)] {
            let mut block = Block::new("b", TrackKind::Midi, 0.0, 1.0, "");
            block.notes.push(Note {
                pitch,
                start_beats: 0.0,
                length_beats: 1.0,
                velocity: 100,
            });
            app.song.tracks[track].blocks.push(block);
            app.song.tracks[track].pan = pan;
        }
        let mut utility = Effect::new(EffectKind::Utility);
        for (param, &value) in params.iter().enumerate() {
            utility.params[param] = value;
        }
        app.song.master_effects.push(utility);
        app
    }

    fn stereo_utility_export(dir: &TempDir, name: &str, params: &[f32]) -> Vec<(f32, f32)> {
        let mut app = app_with_stereo_utility(params);
        app.export_audio(dir.arg(name));
        let exported = read_stereo_wav_pcm16(&dir.file(name));
        let live = render_realtime_stereo(&app, exported.len());
        let err = exported
            .iter()
            .zip(&live)
            .map(|((el, er), (ll, lr))| (el - ll).abs().max((er - lr).abs()))
            .fold(0.0f32, f32::max);
        assert!(err < 0.001, "{name}: live vs export diff {err}");
        exported
    }

    #[test]
    fn utility_stereo_mono_and_width_match_export() {
        let dir = TempDir::new();
        let stereo = stereo_utility_export(&dir, "stereo.wav", &[0.0, 1.0, 0.0, 0.0, 120.0, 0.0]);
        let mono = stereo_utility_export(&dir, "mono.wav", &[0.0, 1.0, 0.0, 0.0, 120.0, 1.0]);
        let width0 = stereo_utility_export(&dir, "w0.wav", &[0.0, 0.0, 0.0, 0.0, 120.0, 0.0]);
        let width200 = stereo_utility_export(&dir, "w200.wav", &[0.0, 2.0, 0.0, 0.0, 120.0, 0.0]);

        let side_100 = side_rms(&stereo);
        assert!(side_100 > 0.01 && side_rms(&width200) > side_100 * 1.5);
        assert!(
            mono.iter()
                .map(|(l, r)| (l - r).abs())
                .fold(0.0f32, f32::max)
                < 0.001
        );
        assert!(
            width0
                .iter()
                .map(|(l, r)| (l - r).abs())
                .fold(0.0f32, f32::max)
                < 0.001
        );
    }

    #[test]
    fn utility_swap_left_and_phase_match_export() {
        let dir = TempDir::new();
        let stereo = stereo_utility_export(&dir, "s.wav", &[0.0, 1.0, 0.0, 0.0, 120.0, 0.0]);
        let swapped = stereo_utility_export(&dir, "sw.wav", &[0.0, 1.0, 0.0, 4.0, 120.0, 0.0]);
        let left_only = stereo_utility_export(&dir, "l.wav", &[0.0, 1.0, 0.0, 2.0, 120.0, 0.0]);
        let phase_l = stereo_utility_export(
            &dir,
            "pl.wav",
            &[0.0, 1.0, 0.0, 0.0, 120.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        );

        let swap_err = stereo
            .iter()
            .zip(&swapped)
            .map(|((sl, sr), (wl, wr))| (sl - wr).abs().max((sr - wl).abs()))
            .fold(0.0f32, f32::max);
        let phase_err = stereo
            .iter()
            .zip(&phase_l)
            .map(|((sl, sr), (pl, pr))| (sl + pl).abs().max((sr - pr).abs()))
            .fold(0.0f32, f32::max);
        assert!(swap_err < 0.001);
        assert!(
            left_only
                .iter()
                .map(|(_, r)| r.abs())
                .fold(0.0f32, f32::max)
                < 0.001
        );
        assert!(phase_err < 0.001);
    }
}
