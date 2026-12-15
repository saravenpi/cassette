use cassette::core::DEFAULT_SAMPLE_RATE;
use cassette::core::render::{MirroredNote, RenderCore, RtCommand};
use cassette::models::{AutomationLane, AutomationTarget, Effect, EffectKind, Song};

fn start_core_with_note(song: &Song, end_beats: f32) -> RenderCore {
    let mut core = RenderCore::new(song, DEFAULT_SAMPLE_RATE);
    core.apply(RtCommand::SetLooping { looping: false });
    let note = MirroredNote {
        start_beats: 0.0,
        end_beats,
        pitch: 60,
        velocity: 100,
    };
    core.set_notes(0, [note]);
    core.apply(RtCommand::Play);
    core
}

#[test]
fn offline_render_modulates_volume_and_pan() {
    let mut song = Song::new();
    song.set_bpm(120.0);
    song.tracks[0].volume = 0.8;
    song.tracks[0].pan = 0.0;
    let mut vol = AutomationLane::new(AutomationTarget::TrackVolume);
    vol.insert_or_update_point(0.0, 0.0, 0.0);
    vol.insert_or_update_point(2.0, 1.0, 0.0);
    let mut pan = AutomationLane::new(AutomationTarget::TrackPan);
    pan.insert_or_update_point(0.0, 0.5, 0.0);
    pan.insert_or_update_point(2.0, 1.0, 0.0);
    song.tracks[0].automation_lanes = vec![vol, pan];

    let mut core = start_core_with_note(&song, 4.0);
    let mut beat1 = vec![0.0; 22050 * 2];
    let mut beat2 = vec![0.0; 22050 * 2];
    core.process(&mut beat1);
    core.process(&mut beat2);

    let early = beat1[..512].iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let tail = &beat2[beat2.len() - 2048..];
    let late = tail.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(late > early * 4.0 && late > 0.05);
    let (l_sum, r_sum) = tail
        .as_chunks::<2>()
        .0
        .iter()
        .fold((0.0f32, 0.0f32), |(l, r), f| {
            (l + f[0].abs(), r + f[1].abs())
        });
    assert!(r_sum > l_sum * 3.0);
}

#[test]
fn offline_render_modulates_effect_param_and_restores_static() {
    let mut song = Song::new();
    let mut utility = Effect::new(EffectKind::Utility);
    utility.id = 1;
    utility.params[0] = 0.0;
    song.tracks[0].effects.push(utility);
    let target = AutomationTarget::EffectParam {
        effect_index: 0,
        param_index: 0,
    };
    let mut fx_lane = AutomationLane::new(target);
    fx_lane.insert_or_update_point(0.0, 0.0, 0.0);
    fx_lane.insert_or_update_point(2.0, 1.0, 0.0);
    song.tracks[0].automation_lanes = vec![fx_lane.clone()];

    let mut core = start_core_with_note(&song, 4.0);
    let mut quiet = vec![0.0; 4096 * 2];
    core.process(&mut quiet);

    fx_lane.enabled = false;
    core.set_automation(0, &[fx_lane]);
    let mut restored = vec![0.0; 4096 * 2];
    core.process(&mut restored);

    let q_peak = quiet[quiet.len() - 1024..]
        .iter()
        .fold(0.0f32, |a, s| a.max(s.abs()));
    let b_peak = restored[restored.len() - 1024..]
        .iter()
        .fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(b_peak > q_peak * 3.0);
}
