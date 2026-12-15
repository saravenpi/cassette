//! Automation curve evaluation and value mapping helpers.

use super::{AutomationLane, AutomationPoint, MAX_START_BEATS};

impl AutomationLane {
    /// Remove every breakpoint from this lane.
    pub fn clear(&mut self) {
        self.points.clear();
    }
}

const CURVE_EXPONENT_SCALE: f32 = 3.0;

/// Clamp a breakpoint's beat, normalized value, and curve tension into valid bounds.
pub fn clamp_point(beat: f32, value: f32, curve: f32) -> AutomationPoint {
    AutomationPoint {
        beat: if beat.is_finite() {
            beat.clamp(0.0, MAX_START_BEATS)
        } else {
            0.0
        },
        value: if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        },
        curve: clamp_curve(curve),
    }
}

/// Clamp curve tension into `-1.0..=1.0`, falling back to `0.0` for non-finite input.
pub fn clamp_curve(curve: f32) -> f32 {
    if curve.is_finite() {
        curve.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Shape a normalized segment progress `t` in `0.0..=1.0` with curve tension in `-1.0..=1.0`.
pub fn apply_curve(t: f32, curve: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let curve = clamp_curve(curve);
    if curve.abs() <= 1e-6 {
        return t;
    }
    let exponent = 2.0f32.powf(curve.abs() * CURVE_EXPONENT_SCALE);
    if curve > 0.0 {
        t.powf(exponent)
    } else {
        1.0 - (1.0 - t).powf(exponent)
    }
}

/// Evaluate a sorted slice of breakpoints at `beat`, returning a normalized
/// value in `0.0..=1.0`, or `None` when empty.
pub fn evaluate_points(points: &[AutomationPoint], beat: f32) -> Option<f32> {
    let first = points.first()?;
    if points.len() == 1 || !beat.is_finite() || beat <= first.beat {
        return Some(first.value);
    }
    let last = points.last()?;
    if beat >= last.beat {
        return Some(last.value);
    }
    let right = points.partition_point(|point| point.beat <= beat);
    if right == 0 {
        return Some(first.value);
    }
    if right >= points.len() {
        return Some(last.value);
    }
    let p0 = points[right - 1];
    let p1 = points[right];
    let span = p1.beat - p0.beat;
    if span <= 1e-6 {
        return Some(p1.value);
    }
    let t = ((beat - p0.beat) / span).clamp(0.0, 1.0);
    Some((p0.value + (p1.value - p0.value) * apply_curve(t, p0.curve)).clamp(0.0, 1.0))
}

/// Convert a normalized automation value (`0.0..=1.0`) to a track pan (`-1.0..=1.0`).
pub fn normalized_to_pan(norm: f32) -> f32 {
    let t = if norm.is_finite() {
        norm.clamp(0.0, 1.0)
    } else {
        0.5
    };
    (t * 2.0 - 1.0).clamp(-1.0, 1.0)
}
