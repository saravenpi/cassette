use cassette::app::App;
use cassette::core::DEFAULT_SAMPLE_RATE;
use cassette::core::render::{MirroredNote, RenderCore, RtCommand};
use cassette::events::Event;
use cassette::models::{AutomationLane, AutomationTarget, Effect, EffectKind, Song};

#[test]
fn evaluate_empty_disabled_single_and_bounds() {
    let mut lane = AutomationLane::new(AutomationTarget::TrackVolume);
    assert_eq!(lane.evaluate(0.0), None);
    lane.insert_or_update_point(2.0, 0.75, 0.0);
    assert_eq!(lane.evaluate(0.0), Some(0.75));
    assert_eq!(lane.evaluate(2.0), Some(0.75));
    assert_eq!(lane.evaluate(8.0), Some(0.75));
    lane.enabled = false;
    assert_eq!(lane.evaluate(2.0), None);
}

#[test]
fn evaluate_linear_and_curved_interpolation() {
    let mut lane = AutomationLane::new(AutomationTarget::TrackVolume);
    lane.insert_or_update_point(4.0, 0.8, 0.0);
    lane.insert_or_update_point(2.0, 0.2, 0.0);
    assert_eq!(lane.evaluate(0.0), Some(0.2));
    assert_eq!(lane.evaluate(10.0), Some(0.8));
    assert!((lane.evaluate(3.0).unwrap() - 0.5).abs() < 1e-5);

    let mut curved = AutomationLane::new(AutomationTarget::TrackPan);
    curved.insert_or_update_point(0.0, 0.0, 0.5);
    curved.insert_or_update_point(4.0, 1.0, 0.0);
    let concave = curved.evaluate(2.0).unwrap();
    assert!(concave < 0.5);
    assert!(curved.set_segment_curve(0, -0.5));
    let convex = curved.evaluate(2.0).unwrap();
    assert!(convex > 0.5);
    assert!((concave + convex - 1.0).abs() < 1e-5);

    let fx = AutomationTarget::EffectParam {
        effect_index: 1,
        param_index: 2,
    };
    assert_eq!(
        serde_json::to_value(fx).unwrap(),
        serde_json::json!({ "effectParam": { "effectIndex": 1, "paramIndex": 2 } })
    );
}

#[test]
fn lane_point_editing_keeps_sorted_order() {
    let mut lane = AutomationLane::new(AutomationTarget::TrackPan);
    lane.insert_or_update_point(8.0, 1.0, 0.0);
    lane.insert_or_update_point(2.0, 0.25, 0.2);
    lane.insert_or_update_point(2.0, 0.5, 0.4);
    assert_eq!(lane.points.len(), 2);
    assert_eq!(lane.points[0].value, 0.5);

    assert_eq!(lane.move_point(0, 12.0, 0.9), Some(1));
    assert_eq!(lane.points[0].beat, 8.0);
    assert_eq!(lane.points[1].beat, 12.0);
    assert_eq!(lane.points[1].curve, 0.4);
    assert_eq!(lane.remove_point(0).map(|p| p.beat), Some(8.0));
    lane.clear();
    assert!(lane.points.is_empty());
}

#[test]
fn automation_events_edit_and_undo_cleanly() {
    let mut app = App::new_silent().expect("silent app");
    let target = AutomationTarget::TrackVolume;
    app.submit(Event::SetAutomationPoint { track: 0, target, beat: 0.0, value: 0.2, curve: 0.0 });
    app.submit(Event::SetAutomationPoint { track: 0, target, beat: 4.0, value: 0.9, curve: 0.0 });
    app.submit(Event::MoveAutomationPoint { track: 0, target, index: 1, beat: 6.0, value: 0.7 });
    app.submit(Event::MoveAutomationPoint { track: 0, target, index: 1, beat: 8.0, value: 0.5 });
    assert_eq!(app.ui_state().tracks[0].automation_lanes[0].points[1].beat, 8.0);

    app.submit(Event::Undo);
    assert_eq!(app.ui_state().tracks[0].automation_lanes[0].points[1].beat, 4.0);
    app.submit(Event::SetAutomationLaneEnabled { track: 0, target, enabled: false });
    assert!(!app.ui_state().tracks[0].automation_lanes[0].enabled);
    app.submit(Event::DeleteAutomationPoint { track: 0, target, index: 0 });
    assert_eq!(app.ui_state().tracks[0].automation_lanes[0].points.len(), 1);
    app.submit(Event::ClearAutomationLane { track: 0, target });
    assert!(app.ui_state().tracks[0].automation_lanes[0].points.is_empty());
}

#[test]
fn effect_removal_and_reordering_sync_automation_targets() {
    let mut app = App::new_silent().expect("silent app");
    for kind in [EffectKind::Eq, EffectKind::Filter, EffectKind::Reverb] {
        app.submit(Event::AddEffect { track: 0, kind, index: None });
    }
    let fx1 = AutomationTarget::EffectParam { effect_index: 1, param_index: 1 };
    let fx2 = AutomationTarget::EffectParam { effect_index: 2, param_index: 2 };
    app.submit(Event::SetAutomationPoint { track: 0, target: fx1, beat: 0.0, value: 0.5, curve: 0.0 });
    app.submit(Event::SetAutomationPoint { track: 0, target: fx2, beat: 0.0, value: 0.75, curve: 0.0 });

    app.submit(Event::MoveEffect { track: 0, from: 2, to: 0 });
    let targets = |a: &App| -> Vec<AutomationTarget> {
        a.ui_state().tracks[0].automation_lanes.iter().map(|l| l.target).collect()
    };
    assert_eq!(
        targets(&app),
        vec![
            AutomationTarget::EffectParam { effect_index: 2, param_index: 1 },
            AutomationTarget::EffectParam { effect_index: 0, param_index: 2 },
        ]
    );

    app.submit(Event::RemoveEffect { track: 0, index: 0 });
    assert_eq!(targets(&app), vec![AutomationTarget::EffectParam { effect_index: 1, param_index: 1 }]);
    app.submit(Event::AddEffect { track: 0, kind: EffectKind::Delay, index: Some(0) });
    assert_eq!(targets(&app), vec![AutomationTarget::EffectParam { effect_index: 2, param_index: 1 }]);
}

#[test]
fn offline_render_modulates_volume_and_pan() {
    let mut song = Song::new();
    let mut vol = AutomationLane::new(AutomationTarget::TrackVolume);
    vol.insert_or_update_point(0.0, 0.0, 0.0);
    vol.insert_or_update_point(1.0, 1.0, 0.0);
    let mut pan = AutomationLane::new(AutomationTarget::TrackPan);
    pan.insert_or_update_point(0.0, 0.0, 0.0);
    pan.insert_or_update_point(2.0, 1.0, 0.0);
    song.tracks[0].automation_lanes = vec![vol, pan];

    let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
    core.apply(RtCommand::SetLooping { looping: false });
    core.set_notes(0, [MirroredNote { start_beats: 0.0, end_beats: 4.0, pitch: 60, velocity: 100 }]);
    core.apply(RtCommand::Play);

    let mut beat1 = vec![0.0; 22_050 * 2];
    let mut beat2 = vec![0.0; 22_050 * 2];
    core.process(&mut beat1);
    core.process(&mut beat2);

    let early_peak = beat1[..512].iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let late_peak = beat2[beat2.len() - 2048..].iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(late_peak > early_peak * 4.0 && late_peak > 0.05);

    let (l_sum, r_sum) = beat2[beat2.len() - 2048..]
        .chunks_exact(2)
        .fold((0.0f32, 0.0f32), |(l, r), f| (l + f[0].abs(), r + f[1].abs()));
    assert!(r_sum > l_sum * 3.0);
}

#[test]
fn offline_render_modulates_effect_param_and_restores_static() {
    let mut song = Song::new();
    let mut utility = Effect::new(EffectKind::Utility);
    utility.id = 1;
    utility.params[0] = 0.0;
    song.tracks[0].effects.push(utility);

    let mut fx_lane = AutomationLane::new(AutomationTarget::EffectParam { effect_index: 0, param_index: 0 });
    fx_lane.insert_or_update_point(0.0, 0.0, 0.0);
    fx_lane.insert_or_update_point(2.0, 1.0, 0.0);
    song.tracks[0].automation_lanes = vec![fx_lane.clone()];

    let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
    core.apply(RtCommand::SetLooping { looping: false });
    core.set_notes(0, [MirroredNote { start_beats: 0.0, end_beats: 4.0, pitch: 60, velocity: 100 }]);
    core.apply(RtCommand::Play);
    let mut quiet = vec![0.0; 4096 * 2];
    core.process(&mut quiet);

    fx_lane.enabled = false;
    core.set_automation(0, &[fx_lane]);
    core.apply(RtCommand::Seek { beats: 0.0 });
    core.apply(RtCommand::Play);
    let mut restored = vec![0.0; 4096 * 2];
    core.process(&mut restored);

    let quiet_peak = quiet[quiet.len() - 1024..].iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let base_peak = restored[restored.len() - 1024..].iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(base_peak > quiet_peak * 3.0);
}
