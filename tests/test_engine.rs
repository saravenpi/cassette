//! Integration tests for the audio engine's control surface.

use std::io::Read;
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};

use cassette::core::engine::AudioEngine;
use cassette::core::render::{MirroredBlock, MirroredNote, RtCommand};
use cassette::core::sample::{NO_SLOT, SampleMsg};
use cassette::models::Song;

#[test]
fn silent_engine_starts_cleanly() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert_eq!(engine.backend_name(), "silent");
    assert_eq!(engine.sample_rate(), 44_100);
}

#[test]
fn transport_position_advances_while_playing() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    engine.send(RtCommand::Play);

    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.position_frames() == 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
    }
    assert!(
        engine.position_frames() > 0,
        "position should advance once playing"
    );
    assert!(engine.is_playing());
}

#[test]
fn stop_rewinds_the_transport() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    engine.send(RtCommand::Play);
    sleep(Duration::from_millis(60));
    engine.send(RtCommand::Stop);

    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.position_frames() != 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
    }
    assert_eq!(engine.position_frames(), 0);
    assert!(!engine.is_playing());
}

#[test]
fn resync_succeeds_for_a_full_song() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.resync(&song));
}

#[test]
fn streaming_only_renders_once_a_client_connects() {
    let song = Song::new();
    let engine = AudioEngine::start_streaming(&song, 0).expect("engine should start");
    let port = engine.stream_port().expect("a stream port");
    engine.send(RtCommand::Play);

    // With nobody listening there is no sink to pace against, so the
    // transport must not run away on its own.
    sleep(Duration::from_millis(150));
    assert_eq!(engine.position_frames(), 0, "no client, no rendering");

    let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect to the stream");
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");

    let mut buffer = vec![0u8; 32 * 1024];
    let started = Instant::now();
    let deadline = started + Duration::from_millis(800);
    while Instant::now() < deadline {
        if client.read(&mut buffer).is_err() {
            break;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    let position = engine.position_frames();

    assert!(
        position > 0,
        "transport should advance while a client reads the stream"
    );
    // A fast reader must not drag the transport past real time. Allow 2x for
    // scheduling jitter; the unfixed bug ran ~26x.
    let ceiling = (elapsed * 44_100.0 * 2.0) as u64;
    assert!(
        position <= ceiling,
        "transport ran ahead of real time: {position} frames in {elapsed:.2}s (ceiling {ceiling})"
    );
}

#[test]
fn block_edits_can_be_pushed_while_running() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    let pushed = engine.set_blocks(
        0,
        vec![MirroredBlock {
            start_beats: 0.0,
            end_beats: 4.0,
            slot: 0,
            gain: 1.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    );
    assert!(pushed, "command queue should accept the edit");
    assert!(engine.send(RtCommand::SetTrackCount { count: 4 }));
}

#[test]
fn a_resync_pushes_the_block_mirror() {
    let mut song = Song::new();
    song.tracks[0].add_block(0.0, 4.0);
    song.tracks[0].add_block(8.0, 4.0);
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.resync(&song), "a resync should fit in the queue");
}

#[test]
fn the_sample_producer_is_handed_out_once() {
    let song = Song::new();
    let mut engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.take_sample_producer().is_some());
    assert!(
        engine.take_sample_producer().is_none(),
        "the audio thread keeps the only consumer"
    );
}

/// Push a one second, constant sample into slot 0 through the ring. The
/// returned clone is the sender's, kept so the audio thread never frees it.
fn push_sample(producer: &mut rtrb::Producer<SampleMsg>) -> std::sync::Arc<[f32]> {
    let frames: std::sync::Arc<[f32]> = vec![0.5; 44_100].into();
    producer
        .push(SampleMsg::Load {
            slot: 0,
            frames: frames.clone(),
            rate: 44_100.0,
        })
        .expect("room for the load");
    frames
}

/// A block the playhead crosses straight away sounds, and its sample reaches
/// the track meter.
///
/// The block sits a hair past the top of the song because the audio side starts
/// a block only when the playhead crosses its start, and a block at beat zero
/// is behind the playhead by the time the first buffer is rendered.
#[test]
fn a_block_under_the_playhead_reaches_the_meter() {
    let song = Song::new();
    let mut engine = AudioEngine::start_silent(&song).expect("engine should start");
    let mut producer = engine.take_sample_producer().expect("a sample producer");
    let _held = push_sample(&mut producer);

    assert!(engine.set_blocks(
        0,
        vec![MirroredBlock {
            start_beats: 0.01,
            end_beats: 4.0,
            slot: 0,
            gain: 1.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    ));
    engine.send(RtCommand::Play);

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut peak = 0.0f32;
    while peak <= 0.01 && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
        peak = engine.shared().peaks()[0];
    }
    assert!(
        peak > 0.01,
        "the sample should sound, the meter read {peak}"
    );
}

/// A block later in the song stays silent while the playhead is at the top.
#[test]
fn a_block_later_in_the_song_stays_silent() {
    let song = Song::new();
    let mut engine = AudioEngine::start_silent(&song).expect("engine should start");
    let mut producer = engine.take_sample_producer().expect("a sample producer");
    let _held = push_sample(&mut producer);

    assert!(engine.set_blocks(
        0,
        vec![MirroredBlock {
            start_beats: 64.0,
            end_beats: 68.0,
            slot: 0,
            gain: 1.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    ));
    engine.send(RtCommand::Play);
    sleep(Duration::from_millis(200));

    let peaks = engine.shared().peaks();
    assert_eq!(peaks[0], 0.0, "a block at beat 64 must not fire early");
    assert_eq!(peaks.iter().fold(0.0f32, |max, p| max.max(*p)), 0.0);
}

/// A note in a MIDI block's mirror sounds on its track once the playhead
/// reaches it, and not before.
#[test]
fn a_mirrored_note_sounds_at_its_start() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.set_blocks(
        0,
        vec![MirroredBlock {
            start_beats: 0.0,
            end_beats: 4.0,
            slot: NO_SLOT,
            gain: 0.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    ));
    assert!(engine.set_notes(
        0,
        vec![MirroredNote {
            start_beats: 1.0,
            end_beats: 2.0,
            pitch: 60,
            velocity: 100,
        }],
    ));
    engine.send(RtCommand::Play);

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut peak = 0.0f32;
    while peak <= 0.01 && Instant::now() < deadline {
        sleep(Duration::from_millis(2));
        peak = engine.shared().peaks()[0];
    }
    let position = engine.position_frames();
    assert!(peak > 0.01, "the note should sound, the meter read {peak}");
    assert!(
        position >= 22_050 / 512 * 512,
        "beat one is frame 22050, yet the note sounded at frame {position}"
    );
}

/// Dropping a sample on a track makes it audible, through the app's own
/// import path: decode, allocate a slot, push the frames, mirror the block.
///
/// This is the test the whole sample feature rests on. It goes through `App`
/// rather than `AudioEngine`, so a wrong gain on the mirror or a block the
/// transport never reaches fails here and not only in the unit tests.
#[test]
fn a_dropped_sample_reaches_the_meter_end_to_end() {
    let file_path = std::env::temp_dir().join("cassette_test_dropped_sample.wav");
    let frames = vec![0.5f32; 44_100 * 2 * 2];
    cassette::core::wav::encode_pcm16(&file_path, &frames, 2, 44_100)
        .expect("encoding temp sample should succeed");
    let path = file_path.to_string_lossy().into_owned();
    let mut app = cassette::app::App::new_silent().expect("silent app should build");

    app.submit(cassette::events::Event::ImportSample {
        track: 0,
        path: path.clone(),
        start_beats: 0.0,
    });
    let state = app.ui_state();
    let blocks = &state.tracks[0].blocks;
    assert_eq!(blocks.len(), 1, "the sample should land as one block");
    assert_eq!(blocks[0].source, path);
    assert!(
        blocks[0].length_beats > 0.0,
        "an audio block is sized from the file"
    );
    assert_ne!(
        state.tracks[0].kind,
        cassette::models::TrackKind::Midi,
        "dropping a sample makes the track an audio track"
    );

    app.submit(cassette::events::Event::TogglePlay);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut level = 0.0f32;
    while level <= 0.01 && Instant::now() < deadline {
        app.tick();
        sleep(Duration::from_millis(10));
        level = app.ui_state().tracks[0].level;
    }
    let _ = std::fs::remove_file(&file_path);
    assert!(
        level > 0.01,
        "the dropped sample should be audible, the meter read {level}"
    );
}

#[test]
fn a_count_in_publishes_its_frames_then_plays() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    engine.send(RtCommand::SetBpm { bpm: 400.0 });
    engine.send(RtCommand::PlayAfterCountIn { beats: 2 });

    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.count_in_frames() == 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(5));
    }
    let counting = engine.count_in_frames();
    assert!(counting > 0, "the pre-roll is published");
    assert!(counting <= 2 * 6_615, "two beats at 400 bpm");
    assert!(!engine.is_playing());

    let deadline = Instant::now() + Duration::from_secs(3);
    while engine.count_in_frames() > 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(5));
    }
    assert_eq!(engine.count_in_frames(), 0, "the pre-roll counts down to 0");
    assert!(
        engine.is_playing(),
        "the transport starts after the count-in"
    );
}

#[test]
fn stop_cancels_a_published_count_in() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    engine.send(RtCommand::PlayAfterCountIn { beats: 16 });
    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.count_in_frames() == 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(5));
    }
    assert!(engine.count_in_frames() > 0);
    engine.send(RtCommand::Stop);
    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.count_in_frames() > 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(5));
    }
    assert_eq!(engine.count_in_frames(), 0);
    assert!(!engine.is_playing());
}

#[test]
fn resync_pushes_a_song_with_effects() {
    let mut song = Song::new();
    song.tracks[0].effects = vec![cassette::models::Effect::new(
        cassette::models::EffectKind::Reverb,
    )];
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.resync(&song));
}

#[test]
fn delete_track_preserves_playback_on_surviving_tracks() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.set_blocks(
        1,
        vec![MirroredBlock {
            start_beats: 0.0,
            end_beats: 16.0,
            slot: NO_SLOT,
            gain: 0.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    ));
    assert!(engine.set_notes(
        1,
        vec![MirroredNote {
            start_beats: 0.0,
            end_beats: 16.0,
            pitch: 60,
            velocity: 100,
        }],
    ));
    engine.send(RtCommand::Play);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut peak = 0.0f32;
    while peak <= 0.01 && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
        peak = engine.shared().peaks()[1];
    }
    assert!(peak > 0.01, "track 1 should sound");
    assert!(engine.delete_track(0));
    sleep(Duration::from_millis(50));
    let peak_after = engine.shared().peaks()[0];
    assert!(
        peak_after > 0.01,
        "track 0 (shifted from track 1) should still sound, was {peak_after}"
    );
}

#[test]
fn reorder_track_preserves_playback_on_moved_track() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.set_blocks(
        0,
        vec![MirroredBlock {
            start_beats: 0.0,
            end_beats: 16.0,
            slot: NO_SLOT,
            gain: 0.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    ));
    assert!(engine.set_notes(
        0,
        vec![MirroredNote {
            start_beats: 0.0,
            end_beats: 16.0,
            pitch: 60,
            velocity: 100,
        }],
    ));
    engine.send(RtCommand::Play);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut peak = 0.0f32;
    while peak <= 0.01 && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
        peak = engine.shared().peaks()[0];
    }
    assert!(peak > 0.01, "track 0 should sound");
    assert!(engine.move_track(0, 2));
    sleep(Duration::from_millis(50));
    let peak_at_new_slot = engine.shared().peaks()[2];
    assert!(
        peak_at_new_slot > 0.01,
        "track 2 (moved from track 0) should still sound without glitch, was {peak_at_new_slot}"
    );
}

#[test]
fn master_volume_and_effects_can_be_updated_while_running() {
    let song = Song::new();
    let engine = AudioEngine::start_silent(&song).expect("engine should start");
    assert!(engine.set_master_volume(0.6));
    assert!(engine.set_master_effects(&cassette::models::EffectChain::EMPTY));
    assert!(engine.set_blocks(
        0,
        vec![MirroredBlock {
            start_beats: 0.0,
            end_beats: 16.0,
            slot: NO_SLOT,
            gain: 0.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }],
    ));
    assert!(engine.set_notes(
        0,
        vec![MirroredNote {
            start_beats: 0.0,
            end_beats: 16.0,
            pitch: 60,
            velocity: 100,
        }],
    ));
    engine.send(RtCommand::Play);
    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.master_level() <= 0.001 && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
    }
    assert!(engine.master_level() > 0.001);
}
