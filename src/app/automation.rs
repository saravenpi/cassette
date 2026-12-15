//! Per-track parameter automation edits and engine mirroring.

use super::App;
use crate::models::{AutomationLane, AutomationPoint, AutomationTarget, MAX_AUTOMATION_LANES};

impl App {
    /// Insert or update a breakpoint on `track`'s lane for `target`.
    pub(crate) fn set_automation_point(
        &mut self,
        track: usize,
        target: AutomationTarget,
        point: AutomationPoint,
    ) {
        if !point.beat.is_finite() || !point.value.is_finite() || !point.curve.is_finite() {
            self.status = "automation point needs finite numbers".into();
            return;
        }
        if !self.validate_automation_target(track, target) {
            return;
        }
        let lanes = &mut self.song.tracks[track].automation_lanes;
        let lane = if let Some(pos) = lanes.iter().position(|lane| lane.target == target) {
            &mut lanes[pos]
        } else if lanes.len() >= MAX_AUTOMATION_LANES {
            self.status = format!(
                "track {} already holds {MAX_AUTOMATION_LANES} automation lanes",
                track + 1
            );
            return;
        } else {
            lanes.push(AutomationLane::new(target));
            lanes.last_mut().expect("lane just pushed")
        };
        lane.insert_or_update_point(point.beat, point.value, point.curve);
        self.push_automation(track);
        self.status = format!("automation point set on track {}", track + 1);
    }

    /// Move an existing breakpoint on `track`'s lane for `target`.
    pub(crate) fn move_automation_point(
        &mut self,
        track: usize,
        target: AutomationTarget,
        index: usize,
        point: AutomationPoint,
    ) {
        if !point.beat.is_finite() || !point.value.is_finite() {
            self.status = "automation point needs finite numbers".into();
            return;
        }
        let Some(lane) = self
            .song
            .tracks
            .get_mut(track)
            .and_then(|t| t.automation_lanes.iter_mut().find(|l| l.target == target))
        else {
            self.status = "no automation lane there".into();
            return;
        };
        if lane.move_point(index, point.beat, point.value).is_none() {
            self.status = "no automation point there".into();
            return;
        }
        self.push_automation(track);
        self.status = format!("automation point moved on track {}", track + 1);
    }

    /// Set the outgoing curve tension (`-1.0..=1.0`) of a breakpoint.
    pub(crate) fn set_automation_segment_curve(
        &mut self,
        track: usize,
        target: AutomationTarget,
        index: usize,
        curve: f32,
    ) {
        if !curve.is_finite() {
            self.status = "automation curve needs a finite number".into();
            return;
        }
        let Some(lane) = self
            .song
            .tracks
            .get_mut(track)
            .and_then(|t| t.automation_lanes.iter_mut().find(|l| l.target == target))
        else {
            self.status = "no automation lane there".into();
            return;
        };
        if !lane.set_segment_curve(index, curve) {
            self.status = "no automation point there".into();
            return;
        }
        self.push_automation(track);
        self.status = format!("automation curve updated on track {}", track + 1);
    }

    /// Delete one breakpoint by index.
    pub(crate) fn delete_automation_point(
        &mut self,
        track: usize,
        target: AutomationTarget,
        index: usize,
    ) {
        let Some(lane) = self
            .song
            .tracks
            .get_mut(track)
            .and_then(|t| t.automation_lanes.iter_mut().find(|l| l.target == target))
        else {
            self.status = "no automation lane there".into();
            return;
        };
        if lane.remove_point(index).is_none() {
            self.status = "no automation point there".into();
            return;
        }
        self.push_automation(track);
        self.status = format!("automation point deleted on track {}", track + 1);
    }

    /// Remove every breakpoint from one automation lane.
    pub(crate) fn clear_automation_lane(&mut self, track: usize, target: AutomationTarget) {
        let Some(lane) = self
            .song
            .tracks
            .get_mut(track)
            .and_then(|t| t.automation_lanes.iter_mut().find(|l| l.target == target))
        else {
            self.status = "no automation lane there".into();
            return;
        };
        lane.clear();
        self.push_automation(track);
        self.status = format!("automation lane cleared on track {}", track + 1);
    }

    /// Enable or bypass one automation lane.
    pub(crate) fn set_automation_lane_enabled(
        &mut self,
        track: usize,
        target: AutomationTarget,
        enabled: bool,
    ) {
        if !self.validate_automation_target(track, target) {
            return;
        }
        let Some(lane) = self.song.tracks[track]
            .automation_lanes
            .iter_mut()
            .find(|l| l.target == target)
        else {
            self.status = "no automation lane there".into();
            return;
        };
        lane.enabled = enabled;
        self.push_automation(track);
        self.status = format!(
            "automation {} on track {}",
            if enabled { "enabled" } else { "bypassed" },
            track + 1
        );
    }

    /// Push one track's automation lanes to the audio thread.
    pub(crate) fn push_automation(&mut self, track: usize) {
        let Some(lane) = self.song.tracks.get(track) else {
            return;
        };
        if !self.engine.set_automation(track, &lane.automation_lanes) {
            self.resync_pending = true;
        }
    }

    fn validate_automation_target(&mut self, track: usize, target: AutomationTarget) -> bool {
        let Some(lane) = self.song.tracks.get(track) else {
            self.status = "no track there".into();
            return false;
        };
        if let AutomationTarget::EffectParam {
            effect_index,
            param_index,
        } = target
        {
            let Some(effect) = lane.effects.get(effect_index) else {
                self.status = "no effect there".into();
                return false;
            };
            if param_index >= effect.kind.spec().len() {
                self.status = format!(
                    "{} has no parameter {}",
                    effect.kind.name(),
                    param_index + 1
                );
                return false;
            }
        }
        true
    }
}
