use serde::{Deserialize, Serialize};

use crate::models::Instrument;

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
