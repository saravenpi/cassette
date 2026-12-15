use cassette::app::App;
use cassette::events::Event;
use cassette::models::{AutomationLane, AutomationTarget, EffectKind};

fn set_pt(app: &mut App, target: AutomationTarget, beat: f32, value: f32) {
    app.submit(Event::SetAutomationPoint {
        track: 0,
        target,
        beat,
        value,
        curve: 0.0,
    });
}

fn lane_targets(app: &App) -> Vec<AutomationTarget> {
    app.ui_state().tracks[0]
        .automation_lanes
        .iter()
        .map(|l| l.target)
        .collect()
}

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
fn automation_move_undoes_as_one_gesture() {
    let mut app = App::new_silent().expect("silent app");
    let target = AutomationTarget::TrackVolume;
    set_pt(&mut app, target, 0.0, 0.2);
    set_pt(&mut app, target, 4.0, 0.9);
    for (beat, value) in [(6.0, 0.7), (8.0, 0.5)] {
        app.submit(Event::MoveAutomationPoint {
            track: 0,
            target,
            index: 1,
            beat,
            value,
        });
    }
    let pt1_beat = |a: &App| a.ui_state().tracks[0].automation_lanes[0].points[1].beat;
    assert_eq!(pt1_beat(&app), 8.0);
    app.submit(Event::Undo);
    assert_eq!(pt1_beat(&app), 4.0);
}

#[test]
fn automation_disable_delete_and_clear() {
    let mut app = App::new_silent().expect("silent app");
    let target = AutomationTarget::TrackVolume;
    set_pt(&mut app, target, 0.0, 0.2);
    set_pt(&mut app, target, 4.0, 0.9);
    app.submit(Event::SetAutomationLaneEnabled {
        track: 0,
        target,
        enabled: false,
    });
    assert!(!app.ui_state().tracks[0].automation_lanes[0].enabled);
    app.submit(Event::DeleteAutomationPoint {
        track: 0,
        target,
        index: 0,
    });
    assert_eq!(app.ui_state().tracks[0].automation_lanes[0].points.len(), 1);
    app.submit(Event::ClearAutomationLane { track: 0, target });
    assert!(
        app.ui_state().tracks[0].automation_lanes[0]
            .points
            .is_empty()
    );
}

#[test]
fn effect_removal_and_reordering_sync_automation_targets() {
    let mut app = App::new_silent().expect("silent app");
    for kind in [EffectKind::Eq, EffectKind::Filter, EffectKind::Reverb] {
        app.submit(Event::AddEffect {
            track: 0,
            kind,
            index: None,
        });
    }
    let fx = |ei, pi| AutomationTarget::EffectParam {
        effect_index: ei,
        param_index: pi,
    };
    set_pt(&mut app, fx(1, 1), 0.0, 0.5);
    set_pt(&mut app, fx(2, 2), 0.0, 0.75);
    app.submit(Event::MoveEffect {
        track: 0,
        from: 2,
        to: 0,
    });
    assert_eq!(lane_targets(&app), vec![fx(2, 1), fx(0, 2)]);
    app.submit(Event::RemoveEffect { track: 0, index: 0 });
    assert_eq!(lane_targets(&app), vec![fx(1, 1)]);
    app.submit(Event::AddEffect {
        track: 0,
        kind: EffectKind::Delay,
        index: Some(0),
    });
    assert_eq!(lane_targets(&app), vec![fx(2, 1)]);
}
