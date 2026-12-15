//! Per-track parameter automation lanes: targets, breakpoints, and curve evaluation.

mod eval;

pub use eval::{apply_curve, clamp_curve, clamp_point, evaluate_points, normalized_to_pan};

use serde::{Deserialize, Serialize};

use super::{Instrument, MAX_START_BEATS};

/// Which built-in synth voice parameter an automation lane modulates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SynthParam {
    Cutoff,
    Resonance,
    FilterEnv,
    Detune,
    Sub,
    Osc2Level,
    PulseWidth,
    Glide,
    LfoRate,
    LfoDepth,
    Decay,
    Release,
}

impl SynthParam {
    /// Apply a normalized `0.0..=1.0` automation value onto `instrument`.
    pub fn apply(self, instrument: &mut Instrument, normalized: f32) {
        let v = normalized.clamp(0.0, 1.0);
        match self {
            Self::Cutoff => instrument.cutoff = 20.0 * (1000.0_f32).powf(v),
            Self::Resonance => instrument.resonance = v,
            Self::FilterEnv => instrument.filter_env = v * 8.0,
            Self::Detune => instrument.detune = v * 100.0,
            Self::Sub => instrument.sub = v,
            Self::Osc2Level => instrument.osc2_level = v,
            Self::PulseWidth => instrument.pulse_width = 0.05 + v * 0.9,
            Self::Glide => instrument.glide = v,
            Self::LfoRate => instrument.lfo_rate = 0.1 * (200.0_f32).powf(v),
            Self::LfoDepth => instrument.lfo_depth = v,
            Self::Decay => instrument.decay = 0.001 + v * 1.999,
            Self::Release => instrument.release = 0.001 + v * 3.999,
        }
    }
}

/// Most automation lanes allowed on a single track.
pub const MAX_AUTOMATION_LANES: usize = 128;

/// Most breakpoints allowed in a single automation lane.
pub const MAX_AUTOMATION_POINTS: usize = 4096;

const BEAT_EPSILON: f32 = 1e-4;

/// Which parameter on a track an automation lane modulates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AutomationTarget {
    TrackVolume,
    TrackPan,
    SynthParam {
        param: SynthParam,
    },
    EffectParam {
        effect_index: usize,
        param_index: usize,
    },
}

/// One breakpoint on an automation curve.
///
/// `value` is normalized to `0.0..=1.0` for every target (`TrackVolume` maps
/// linearly to `0.0..=1.0`, `TrackPan` maps linearly to `-1.0..=1.0`, and
/// `EffectParam` maps through the parameter's `ParamSpec::from_normalized`).
/// `curve` sits in `-1.0..=1.0` where `0.0` is linear interpolation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationPoint {
    pub beat: f32,
    pub value: f32,
    #[serde(default)]
    pub curve: f32,
}

/// A single automation lane on a track, holding points sorted by `beat`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationLane {
    pub target: AutomationTarget,
    #[serde(default)]
    pub points: Vec<AutomationPoint>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

const fn default_enabled() -> bool {
    true
}

impl AutomationLane {
    /// Create an empty, enabled automation lane for `target`.
    pub fn new(target: AutomationTarget) -> Self {
        Self {
            target,
            points: Vec::new(),
            enabled: true,
        }
    }

    /// Evaluate the normalized curve value (`0.0..=1.0`) at `beat`.
    ///
    /// Returns `None` when the lane is disabled or has no points.
    pub fn evaluate(&self, beat: f32) -> Option<f32> {
        if !self.enabled {
            return None;
        }
        evaluate_points(&self.points, beat)
    }

    /// Insert a breakpoint or update an existing one at the same beat, keeping
    /// `points` sorted by `beat`. Returns the point's index.
    pub fn insert_or_update_point(&mut self, beat: f32, value: f32, curve: f32) -> usize {
        let point = clamp_point(beat, value, curve);
        if let Some(index) = self
            .points
            .iter()
            .position(|existing| (existing.beat - point.beat).abs() <= BEAT_EPSILON)
        {
            self.points[index] = point;
            return index;
        }
        if self.points.len() >= MAX_AUTOMATION_POINTS {
            let last = self.points.len() - 1;
            self.points[last] = point;
            self.points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
            return self
                .points
                .iter()
                .position(|existing| (existing.beat - point.beat).abs() <= BEAT_EPSILON)
                .unwrap_or(last);
        }
        let index = self
            .points
            .partition_point(|existing| existing.beat < point.beat);
        self.points.insert(index, point);
        index
    }

    /// Move the point at `index` to `(beat, value)`, preserving its curve and
    /// keeping `points` sorted by `beat`. Returns its new index.
    pub fn move_point(&mut self, index: usize, beat: f32, value: f32) -> Option<usize> {
        let current = *self.points.get(index)?;
        let updated = clamp_point(beat, value, current.curve);
        self.points.remove(index);
        let new_index = self
            .points
            .partition_point(|existing| existing.beat < updated.beat);
        self.points.insert(new_index, updated);
        Some(new_index)
    }

    /// Update the outgoing segment curve on the point at `index`.
    pub fn set_segment_curve(&mut self, index: usize, curve: f32) -> bool {
        let Some(point) = self.points.get_mut(index) else {
            return false;
        };
        point.curve = clamp_curve(curve);
        true
    }

    /// Remove and return the point at `index`.
    pub fn remove_point(&mut self, index: usize) -> Option<AutomationPoint> {
        (index < self.points.len()).then(|| self.points.remove(index))
    }

    /// Validate and clamp deserialized breakpoints, sorting by beat and capping
    /// at [`MAX_AUTOMATION_POINTS`]. Returns `Ok(true)` if anything was adjusted.
    pub fn sanitize(&mut self) -> Result<bool, String> {
        if self
            .points
            .iter()
            .any(|p| !p.beat.is_finite() || !p.value.is_finite() || !p.curve.is_finite())
        {
            return Err("automation lane holds a non-finite number".into());
        }
        let mut changed = false;
        for point in &mut self.points {
            let clamped = clamp_point(point.beat, point.value, point.curve);
            if *point != clamped {
                *point = clamped;
                changed = true;
            }
        }
        if !self.points.windows(2).all(|pair| pair[0].beat <= pair[1].beat) {
            self.points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
            changed = true;
        }
        if self.points.len() > MAX_AUTOMATION_POINTS {
            self.points.truncate(MAX_AUTOMATION_POINTS);
            changed = true;
        }
        Ok(changed)
    }
}
