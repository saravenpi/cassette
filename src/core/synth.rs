//! A pre-allocated, allocation-free polyphonic synthesizer.
//!
//! Voices are stored in fixed-size arrays so the audio callback only ever
//! mutates existing memory. Envelope increments are derived from the
//! [`Instrument`] and the sample rate whenever an instrument changes.

use rtrb::{Consumer, Producer};

use crate::core::effects::{EffectHandoff, EffectInstance, TrackEffects};
use crate::core::meter::LevelMeter;
use crate::core::render::MirroredAutomation;
use crate::core::sample::{NO_SLOT, SampleMsg, SamplePool, SampleTable, Slot};
use crate::core::{MAX_TRACKS, MAX_VOICES};
use crate::models::instrument::{FilterMode, LfoTarget};
use crate::models::{EffectChain, Instrument, WarpMode, Waveform};
use crate::utils::frequency::note_to_freq;

const TWO_PI: f32 = std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// Per-sample envelope increments, precomputed once per instrument.
#[derive(Clone, Copy, Debug)]
struct EnvRates {
    attack: f32,
    decay: f32,
    release: f32,
}

impl EnvRates {
    fn from(instrument: &Instrument, sample_rate: f32) -> Self {
        let attack = if instrument.attack > 1e-6 {
            1.0 / (instrument.attack * sample_rate)
        } else {
            1.0
        };
        let decay = if instrument.decay > 1e-6 {
            (1.0 - instrument.sustain).max(0.0) / (instrument.decay * sample_rate)
        } else {
            1.0
        };
        let release = if instrument.release > 1e-6 {
            1.0 / (instrument.release * sample_rate)
        } else {
            1.0
        };
        Self {
            attack,
            decay,
            release,
        }
    }
}

/// A single oscillator + envelope. `gate_left` counts frames until release;
/// `HELD` means the note is held until an explicit note-off.
#[derive(Clone, Copy, Debug)]
struct Voice {
    stage: Stage,
    note: u8,
    velocity: f32,
    base_inc: f32,
    target_base_inc: f32,
    glide_coeff: f32,
    phases: [f32; 7],
    phase_incs: [f32; 7],
    sub_phase: f32,
    mod_phase: f32,
    osc2_phase: f32,
    osc2_ratio: f32,
    lfo_phase: f32,
    pitch_shift: f32,
    pitch_decay_coeff: f32,
    s1: f32,
    s2: f32,
    s1_r: f32,
    s2_r: f32,
    env: f32,
    gate_left: u32,
}

const HELD: u32 = u32::MAX;

impl Voice {
    const IDLE: Voice = Voice {
        stage: Stage::Idle,
        note: 0,
        velocity: 0.0,
        base_inc: 0.0,
        target_base_inc: 0.0,
        glide_coeff: 0.0,
        phases: [0.0; 7],
        phase_incs: [0.0; 7],
        sub_phase: 0.0,
        mod_phase: 0.0,
        osc2_phase: 0.0,
        osc2_ratio: 1.0,
        lfo_phase: 0.0,
        pitch_shift: 0.0,
        pitch_decay_coeff: 1.0,
        s1: 0.0,
        s2: 0.0,
        s1_r: 0.0,
        s2_r: 0.0,
        env: 0.0,
        gate_left: 0,
    };

    fn is_idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    fn apply_unison_incs(&mut self, instrument: &Instrument) {
        let unison = instrument.unison.clamp(1, 7) as usize;
        let detune = instrument.detune.clamp(0.0, 100.0);
        if unison <= 1 || detune <= 0.0 {
            self.phase_incs[0] = self.base_inc;
        } else {
            for i in 0..unison {
                let t = -0.5 + (i as f32) / (unison - 1) as f32;
                let cents = t * detune;
                let ratio = 2.0f32.powf(cents / 1200.0);
                self.phase_incs[i] = (self.base_inc * ratio).clamp(0.0, 0.49);
            }
        }
    }

    fn start(
        &mut self,
        pitch: u8,
        velocity: u8,
        instrument: &Instrument,
        sr: f32,
        gate: u32,
        prev_pitch: Option<u8>,
    ) {
        let freq = note_to_freq(pitch as f32 + instrument.octave as f32 * 12.0);
        let target_inc = (freq / sr).clamp(0.0, 0.49);
        self.stage = Stage::Attack;
        self.note = pitch;
        self.velocity = velocity as f32 / 127.0;
        self.target_base_inc = target_inc;
        if instrument.glide > 0.0 {
            if let Some(prev) = prev_pitch {
                let start_freq = note_to_freq(prev as f32 + instrument.octave as f32 * 12.0);
                self.base_inc = (start_freq / sr).clamp(0.0, 0.49);
                self.glide_coeff = (-1.0 / (sr * instrument.glide.clamp(0.001, 1.0))).exp();
            } else {
                self.base_inc = target_inc;
                self.glide_coeff = 0.0;
            }
        } else {
            self.base_inc = target_inc;
            self.glide_coeff = 0.0;
        }
        self.env = 0.0;
        self.gate_left = gate;
        self.s1 = 0.0;
        self.s2 = 0.0;
        self.s1_r = 0.0;
        self.s2_r = 0.0;
        self.sub_phase = 0.0;
        self.mod_phase = 0.0;
        self.osc2_phase = 0.0;
        self.lfo_phase = 0.0;
        self.osc2_ratio = 2.0f32.powf(
            instrument.osc2_octave.clamp(-3, 3) as f32
                + instrument.osc2_detune.clamp(-50.0, 50.0) / 1200.0,
        );

        let unison = instrument.unison.clamp(1, 7) as usize;
        let detune = instrument.detune.clamp(0.0, 100.0);
        if unison <= 1 || detune <= 0.0 {
            self.phases[0] = 0.0;
        } else {
            for (i, phase) in self.phases.iter_mut().enumerate().take(unison) {
                *phase = (i as f32) / (unison as f32);
            }
        }
        self.apply_unison_incs(instrument);

        if instrument.pitch_env > 0.0 {
            self.pitch_shift = instrument.pitch_env.clamp(0.0, 48.0);
            let decay_sec = instrument.pitch_decay.clamp(0.001, 10.0);
            self.pitch_decay_coeff = (-1.0 / (sr * decay_sec)).exp();
        } else {
            self.pitch_shift = 0.0;
            self.pitch_decay_coeff = 1.0;
        }
    }

    fn retune(&mut self, instrument: &Instrument, sr: f32) {
        if self.is_idle() {
            return;
        }
        let freq = note_to_freq(self.note as f32 + instrument.octave as f32 * 12.0);
        let target_inc = (freq / sr).clamp(0.0, 0.49);
        self.target_base_inc = target_inc;
        if instrument.glide <= 0.0 {
            self.base_inc = target_inc;
            self.glide_coeff = 0.0;
        }
        self.osc2_ratio = 2.0f32.powf(
            instrument.osc2_octave.clamp(-3, 3) as f32
                + instrument.osc2_detune.clamp(-50.0, 50.0) / 1200.0,
        );
        self.apply_unison_incs(instrument);
    }

    fn next_sample(
        &mut self,
        instrument: &Instrument,
        rates: &EnvRates,
        sr: f32,
        rng: &mut u32,
    ) -> (f32, f32, bool) {
        if self.is_idle() {
            return (0.0, 0.0, false);
        }

        if self.gate_left != HELD {
            if self.gate_left == 0 {
                if self.stage != Stage::Release {
                    self.stage = Stage::Release;
                }
            } else {
                self.gate_left -= 1;
            }
        }

        match self.stage {
            Stage::Attack => {
                self.env += rates.attack;
                if self.env >= 1.0 {
                    self.env = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.env -= rates.decay;
                if self.env <= instrument.sustain {
                    self.env = instrument.sustain;
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => {
                self.env = instrument.sustain;
            }
            Stage::Release => {
                self.env = (self.env - rates.release).max(0.0);
            }
            Stage::Idle => {}
        }

        if self.glide_coeff > 0.0 && (self.base_inc - self.target_base_inc).abs() > 1e-7 {
            self.base_inc =
                self.target_base_inc + (self.base_inc - self.target_base_inc) * self.glide_coeff;
            if (self.base_inc - self.target_base_inc).abs() <= 1e-7 {
                self.base_inc = self.target_base_inc;
                self.glide_coeff = 0.0;
            }
            self.apply_unison_incs(instrument);
        }

        let lfo_val = if instrument.lfo_target != LfoTarget::Off && instrument.lfo_depth > 0.0 {
            let v = (self.lfo_phase * TWO_PI).sin();
            let inc = (instrument.lfo_rate.clamp(0.1, 20.0) / sr).clamp(0.0, 0.49);
            self.lfo_phase += inc;
            if self.lfo_phase >= 1.0 {
                self.lfo_phase -= 1.0;
            }
            v
        } else {
            0.0
        };

        let lfo_depth = instrument.lfo_depth.clamp(0.0, 1.0);
        let lfo_pitch_ratio = if instrument.lfo_target == LfoTarget::Pitch && lfo_depth > 0.0 {
            2.0f32.powf((lfo_val * lfo_depth * 2.0) / 12.0)
        } else {
            1.0
        };
        let lfo_cutoff_oct = if instrument.lfo_target == LfoTarget::Cutoff && lfo_depth > 0.0 {
            lfo_val * lfo_depth * 3.0
        } else {
            0.0
        };
        let pw = if instrument.lfo_target == LfoTarget::Pwm && lfo_depth > 0.0 {
            (instrument.pulse_width + lfo_val * lfo_depth * 0.4).clamp(0.05, 0.95)
        } else {
            instrument.pulse_width.clamp(0.05, 0.95)
        };

        let pitch_env_ratio = if self.pitch_shift > 1e-4 {
            let semitones = self.pitch_shift;
            self.pitch_shift *= self.pitch_decay_coeff;
            2.0f32.powf(semitones / 12.0)
        } else {
            1.0
        };
        let pitch_ratio = pitch_env_ratio * lfo_pitch_ratio;

        let phase_mod = if instrument.fm_index > 0.0 {
            let fm_index = instrument.fm_index.clamp(0.0, 10.0);
            let fm_ratio = instrument.fm_ratio.clamp(0.01, 32.0);
            let mod_inc = (self.base_inc * fm_ratio * pitch_ratio).clamp(0.0, 0.49);
            let mod_sample = (self.mod_phase * TWO_PI).sin();
            self.mod_phase += mod_inc;
            if self.mod_phase >= 1.0 {
                self.mod_phase -= 1.0;
            }
            mod_sample * (fm_index / TWO_PI)
        } else {
            0.0
        };

        let unison = instrument.unison.clamp(1, 7) as usize;
        let stereo_unison = unison > 1 && instrument.detune > 0.0 && instrument.unison_spread > 0.0;
        let (mut osc_l, mut osc_r) = if unison <= 1 || instrument.detune <= 0.0 {
            let inc = if pitch_ratio != 1.0 {
                (self.phase_incs[0] * pitch_ratio).clamp(0.0, 0.49)
            } else {
                self.phase_incs[0]
            };
            self.phases[0] += inc;
            if self.phases[0] >= 1.0 {
                self.phases[0] -= 1.0;
            }
            let p = if phase_mod != 0.0 {
                (self.phases[0] + phase_mod).rem_euclid(1.0)
            } else {
                self.phases[0]
            };
            let s = waveform(instrument.waveform, p, pw, rng);
            (s, s)
        } else if !stereo_unison {
            let mut sum = 0.0f32;
            for i in 0..unison {
                let inc = if pitch_ratio != 1.0 {
                    (self.phase_incs[i] * pitch_ratio).clamp(0.0, 0.49)
                } else {
                    self.phase_incs[i]
                };
                self.phases[i] += inc;
                if self.phases[i] >= 1.0 {
                    self.phases[i] -= 1.0;
                }
                let p = if phase_mod != 0.0 {
                    (self.phases[i] + phase_mod).rem_euclid(1.0)
                } else {
                    self.phases[i]
                };
                sum += waveform(instrument.waveform, p, pw, rng);
            }
            let s = sum / (unison as f32).sqrt();
            (s, s)
        } else {
            let spread = instrument.unison_spread.clamp(0.0, 1.0);
            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;
            for i in 0..unison {
                let inc = if pitch_ratio != 1.0 {
                    (self.phase_incs[i] * pitch_ratio).clamp(0.0, 0.49)
                } else {
                    self.phase_incs[i]
                };
                self.phases[i] += inc;
                if self.phases[i] >= 1.0 {
                    self.phases[i] -= 1.0;
                }
                let p = if phase_mod != 0.0 {
                    (self.phases[i] + phase_mod).rem_euclid(1.0)
                } else {
                    self.phases[i]
                };
                let s = waveform(instrument.waveform, p, pw, rng);
                let t = -0.5 + (i as f32) / (unison - 1) as f32;
                let pan = t * 2.0 * spread;
                let gain_l = ((1.0 - pan) * 0.5).sqrt() * std::f32::consts::SQRT_2;
                let gain_r = ((1.0 + pan) * 0.5).sqrt() * std::f32::consts::SQRT_2;
                sum_l += s * gain_l;
                sum_r += s * gain_r;
            }
            let norm = (unison as f32).sqrt();
            (sum_l / norm, sum_r / norm)
        };

        if instrument.osc2_level > 0.0 {
            let osc2_inc = (self.base_inc * self.osc2_ratio * pitch_ratio).clamp(0.0, 0.49);
            self.osc2_phase += osc2_inc;
            if self.osc2_phase >= 1.0 {
                self.osc2_phase -= 1.0;
            }
            let p2 = if phase_mod != 0.0 {
                (self.osc2_phase + phase_mod).rem_euclid(1.0)
            } else {
                self.osc2_phase
            };
            let osc2 = instrument.osc2_level.clamp(0.0, 1.0)
                * waveform(instrument.osc2_waveform, p2, pw, rng);
            osc_l += osc2;
            osc_r += osc2;
        }

        if instrument.sub > 0.0 {
            let sub_amount = instrument.sub.clamp(0.0, 1.0);
            let sub_inc = (self.base_inc * 0.5 * pitch_ratio).clamp(0.0, 0.49);
            let sub_sample = (self.sub_phase * TWO_PI).sin();
            self.sub_phase += sub_inc;
            if self.sub_phase >= 1.0 {
                self.sub_phase -= 1.0;
            }
            let sub_val = sub_amount * sub_sample;
            osc_l += sub_val;
            osc_r += sub_val;
        }

        let bypass_filter = instrument.filter_mode == FilterMode::LowPass
            && instrument.cutoff >= 20_000.0
            && instrument.filter_env <= 0.0
            && lfo_cutoff_oct == 0.0;
        let (filtered_l, filtered_r) = if bypass_filter {
            (osc_l, osc_r)
        } else {
            let env_octaves = instrument.filter_env.clamp(0.0, 8.0) * self.env.clamp(0.0, 1.0);
            let cutoff = (instrument.cutoff.clamp(20.0, 20_000.0)
                * 2.0f32.powf(env_octaves + lfo_cutoff_oct))
            .clamp(20.0, sr * 0.49);
            let g = (std::f32::consts::PI * cutoff / sr).tan();
            let k = 2.0 * (1.0 - instrument.resonance.clamp(0.0, 1.0) * 0.98);
            let denom = 1.0 + k * g + g * g;
            let fl = svf_step(
                osc_l,
                g,
                k,
                denom,
                instrument.filter_mode,
                &mut self.s1,
                &mut self.s2,
            );
            let fr = if stereo_unison {
                svf_step(
                    osc_r,
                    g,
                    k,
                    denom,
                    instrument.filter_mode,
                    &mut self.s1_r,
                    &mut self.s2_r,
                )
            } else {
                fl
            };
            (fl, fr)
        };

        let amp = self.env * self.velocity;
        let sample_l = filtered_l * amp;
        let sample_r = filtered_r * amp;

        if self.stage == Stage::Release && self.env <= 0.0 {
            self.env = 0.0;
            self.stage = Stage::Idle;
            self.s1 = 0.0;
            self.s2 = 0.0;
            self.s1_r = 0.0;
            self.s2_r = 0.0;
            return (sample_l, sample_r, true);
        }
        (sample_l, sample_r, false)
    }
}

#[inline]
fn svf_step(
    input: f32,
    g: f32,
    k: f32,
    denom: f32,
    mode: FilterMode,
    s1: &mut f32,
    s2: &mut f32,
) -> f32 {
    let hp = (input - (k + g) * *s1 - *s2) / denom;
    let bp = g * hp + *s1;
    let lp = g * bp + *s2;
    *s1 = 2.0 * bp - *s1;
    *s2 = 2.0 * lp - *s2;
    if s1.abs() < 1e-15 {
        *s1 = 0.0;
    }
    if s2.abs() < 1e-15 {
        *s2 = 0.0;
    }
    match mode {
        FilterMode::LowPass => lp,
        FilterMode::HighPass => hp,
        FilterMode::BandPass => bp,
    }
}

/// Where a sample voice enters its slot and how fast it runs.
///
/// `offset_seconds` is where the block starts reading its material and
/// `elapsed_frames` is how far, in engine frames, the playhead already is past
/// the block's start. `rate` scales the material's own speed, so a block
/// stretched to twice its length plays at half rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleCue {
    pub offset_seconds: f32,
    pub elapsed_frames: f64,
    pub rate: f32,
    /// Tempo the material was laid out at; above zero the voice time-stretches
    /// to follow the song's tempo without changing pitch.
    pub source_bpm: f32,
    pub warp_mode: WarpMode,
    pub transpose_semitones: f32,
    pub reverse: bool,
    pub block_frames: f64,
    pub fade_in_frames: f64,
    pub fade_out_frames: f64,
}

impl SampleCue {
    /// The top of the material, at its own speed.
    pub const START: SampleCue = SampleCue {
        offset_seconds: 0.0,
        elapsed_frames: 0.0,
        rate: 1.0,
        source_bpm: 0.0,
        warp_mode: WarpMode::Off,
        transpose_semitones: 0.0,
        reverse: false,
        block_frames: 0.0,
        fade_in_frames: 0.0,
        fade_out_frames: 0.0,
    };
}

/// Tempo ratios closer to one than this play unstretched.
const WARP_DEAD_ZONE: f64 = 0.002;
/// Output chunk size for the `signalsmith-stretch` complex stretcher.
const COMPLEX_OUT_CHUNK: usize = 256;
/// Pre-allocated input scratch capacity for the complex stretcher.
const COMPLEX_IN_CAP: usize = 2048;

/// Four-point cubic Hermite (Catmull-Rom) interpolated frame at `pos`, or
/// silence outside the material.
fn read_at(frames: &[f32], pos: f64) -> f32 {
    let len = frames.len();
    if len == 0 {
        return 0.0;
    }
    let at = pos.floor();
    if at < 0.0 || at >= len as f64 {
        return 0.0;
    }
    let i = at as usize;
    let t = (pos - at) as f32;
    let y0 = frames[i.saturating_sub(1)];
    let y1 = frames[i];
    let y2 = frames[(i + 1).min(len - 1)];
    let y3 = frames[(i + 2).min(len - 1)];
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

fn read_directional(frames: &[f32], pos: f64, reverse: bool, offset: f64, reverse_end: f64) -> f32 {
    let actual = if reverse {
        reverse_end - (pos - offset)
    } else {
        pos
    };
    read_at(frames, actual)
}

/// Pre-allocated `signalsmith-stretch` instance and scratch buffers for one track.
struct StretchCtx<'a> {
    frames: &'a [f32],
    ratio: f64,
    warp: f64,
    reverse_end: f64,
}

struct ComplexStretcher {
    stretch: signalsmith_stretch::Stretch,
    in_buf: Box<[f32]>,
    out_buf: Box<[f32]>,
    out_read: usize,
    out_len: usize,
    in_pos: f64,
    in_accum: f64,
    primed: bool,
    last_transpose: f32,
    last_slot: Slot,
    last_reverse: bool,
}

impl ComplexStretcher {
    fn new(sample_rate: u32) -> Self {
        Self {
            stretch: signalsmith_stretch::Stretch::preset_default(1, sample_rate.max(1)),
            in_buf: vec![0.0; COMPLEX_IN_CAP].into_boxed_slice(),
            out_buf: vec![0.0; COMPLEX_OUT_CHUNK].into_boxed_slice(),
            out_read: 0,
            out_len: 0,
            in_pos: 0.0,
            in_accum: 0.0,
            primed: false,
            last_transpose: 0.0,
            last_slot: NO_SLOT,
            last_reverse: false,
        }
    }

    fn reset(&mut self) {
        self.primed = false;
        self.out_read = 0;
        self.out_len = 0;
        self.in_accum = 0.0;
        self.last_slot = NO_SLOT;
    }

    fn prime(&mut self, ctx: &StretchCtx<'_>, player: &SamplePlayer, in_rate: f64) {
        self.stretch.reset();
        self.stretch
            .set_transpose_factor_semitones(player.transpose_semitones, None);
        self.last_transpose = player.transpose_semitones;
        self.last_slot = player.slot;
        self.last_reverse = player.reverse;
        let pre_roll = (self.stretch.input_latency() + 256).min(self.in_buf.len());
        let start = player.position - pre_roll as f64 * ctx.ratio;
        for k in 0..pre_roll {
            self.in_buf[k] = read_directional(
                ctx.frames,
                start + k as f64 * ctx.ratio,
                player.reverse,
                player.offset,
                ctx.reverse_end,
            );
        }
        self.stretch.seek(&self.in_buf[..pre_roll], in_rate);
        self.in_pos = player.position;
        self.in_accum = 0.0;
        self.out_read = 0;
        self.out_len = 0;
        self.primed = true;
    }

    fn refill(&mut self, ctx: &StretchCtx<'_>, player: &SamplePlayer, in_rate: f64) {
        let out_n = COMPLEX_OUT_CHUNK;
        self.in_accum += out_n as f64 * in_rate;
        let in_n = (self.in_accum.floor() as usize).min(self.in_buf.len());
        self.in_accum -= in_n as f64;
        for k in 0..in_n {
            self.in_buf[k] = read_directional(
                ctx.frames,
                self.in_pos + k as f64 * ctx.ratio,
                player.reverse,
                player.offset,
                ctx.reverse_end,
            );
        }
        self.in_pos += in_n as f64 * ctx.ratio;
        self.stretch
            .process(&self.in_buf[..in_n], &mut self.out_buf[..out_n]);
        self.out_read = 0;
        self.out_len = out_n;
    }

    fn next_frame(&mut self, ctx: &StretchCtx<'_>, player: &SamplePlayer) -> f32 {
        let in_rate = (player.rate * ctx.warp).clamp(0.125, 8.0);
        let max_drift = (COMPLEX_OUT_CHUNK as f64) * player.step * ctx.warp * 2.0 + 64.0;
        if !self.primed
            || self.last_slot != player.slot
            || self.last_reverse != player.reverse
            || (self.in_pos - player.position).abs() > max_drift
        {
            self.prime(ctx, player, in_rate);
        } else if (player.transpose_semitones - self.last_transpose).abs() > 1e-4 {
            self.stretch
                .set_transpose_factor_semitones(player.transpose_semitones, None);
            self.last_transpose = player.transpose_semitones;
        }
        if self.out_read >= self.out_len {
            self.refill(ctx, player, in_rate);
        }
        let sample = self.out_buf[self.out_read];
        self.out_read += 1;
        sample
    }
}

/// One track's sample voice: where its slot is playing, and how fast it moves.
///
/// The position is a phase in the slot's own frames, so a rate ratio of one
/// advances one source frame per engine frame. It is `f64` so a long sample
/// never loses the fractional part that the interpolation reads.
#[derive(Clone, Copy, Debug)]
struct SamplePlayer {
    slot: Slot,
    position: f64,
    offset: f64,
    step: f64,
    rate: f64,
    gain: f32,
    pitch: u8,
    /// Which block started this voice, so a block's end cannot release another
    /// block's sample.
    tag: u32,
    /// Remaining amplitude of the release fade, 1.0 while held.
    level: f32,
    /// Per-frame change in `level`; negative once the voice is releasing.
    level_step: f32,
    /// Tempo the material was laid out at, or zero to play unwarped.
    warp_base: f32,
    warp_mode: WarpMode,
    transpose_semitones: f32,
    reverse: bool,
    elapsed_frames: f64,
    block_frames: f64,
    fade_in_frames: f64,
    fade_out_frames: f64,
    stretch_mix: f32,
    beats_slice_start: f64,
    beats_slice_end: f64,
    beats_play_pos: f64,
    beats_xfade_pos: f64,
    beats_xfade_left: u32,
    beats_xfade_total: u32,
    beats_active: bool,
}

impl SamplePlayer {
    /// A player with nothing loaded.
    const IDLE: SamplePlayer = SamplePlayer {
        slot: NO_SLOT,
        position: 0.0,
        offset: 0.0,
        step: 1.0,
        rate: 1.0,
        gain: 0.0,
        pitch: 0,
        tag: 0,
        level: 1.0,
        level_step: 0.0,
        warp_base: 0.0,
        warp_mode: WarpMode::Off,
        transpose_semitones: 0.0,
        reverse: false,
        elapsed_frames: 0.0,
        block_frames: 0.0,
        fade_in_frames: 0.0,
        fade_out_frames: 0.0,
        stretch_mix: 0.0,
        beats_slice_start: 0.0,
        beats_slice_end: 0.0,
        beats_play_pos: 0.0,
        beats_xfade_pos: 0.0,
        beats_xfade_left: 0,
        beats_xfade_total: 1,
        beats_active: false,
    };

    fn fade_envelope(&self) -> f32 {
        let mut gain = 1.0f32;
        if self.fade_in_frames > 0.0 && self.elapsed_frames < self.fade_in_frames {
            let t = (self.elapsed_frames / self.fade_in_frames).clamp(0.0, 1.0) as f32;
            gain *= t * t * (3.0 - 2.0 * t);
        }
        if self.fade_out_frames > 0.0
            && self.block_frames > 0.0
            && self.elapsed_frames > self.block_frames - self.fade_out_frames
        {
            let rem = (self.block_frames - self.elapsed_frames).max(0.0);
            let t = (rem / self.fade_out_frames).clamp(0.0, 1.0) as f32;
            gain *= t * t * (3.0 - 2.0 * t);
        }
        gain
    }

    /// How much faster than real time the material's position must advance to
    /// stay on the grid at `tempo`, or one when the voice is not warped.
    fn warp_factor(&self, tempo: f32) -> f64 {
        if self.warp_mode != WarpMode::Off
            && self.warp_base > 0.0
            && tempo.is_finite()
            && tempo > 0.0
        {
            (f64::from(tempo) / f64::from(self.warp_base)).clamp(0.125, 8.0)
        } else {
            1.0
        }
    }

    fn pitch_factor(&self) -> f64 {
        if self.transpose_semitones.is_finite() && self.transpose_semitones.abs() > 1e-5 {
            2.0f64.powf(f64::from(self.transpose_semitones) / 12.0)
        } else {
            1.0
        }
    }

    fn reverse_end(&self, frames_len: usize, warp: f64) -> f64 {
        let len = frames_len as f64;
        if len <= 0.0 {
            return 0.0;
        }
        let span = if self.block_frames > 0.0 {
            let speed = match self.warp_mode {
                WarpMode::Off => self.step * self.pitch_factor(),
                WarpMode::RePitch => self.step * warp * self.pitch_factor(),
                WarpMode::Beats | WarpMode::Complex => self.step * warp,
            };
            self.block_frames * speed
        } else {
            (len - self.offset).max(0.0)
        };
        ((self.offset + span).min(len) - 1.0).max(0.0)
    }

    fn want_stretch(&self, warp: f64) -> bool {
        match self.warp_mode {
            WarpMode::Off | WarpMode::RePitch => false,
            WarpMode::Beats => (warp - 1.0).abs() > WARP_DEAD_ZONE,
            WarpMode::Complex => {
                (warp - 1.0).abs() > WARP_DEAD_ZONE || self.transpose_semitones.abs() > 1e-3
            }
        }
    }

    fn slice_bounds(&self, pos: f64, len: f64, transients: &[u32], slot_rate: f64) -> (f64, f64) {
        if transients.len() > 1 {
            let pp = transients.partition_point(|&t| f64::from(t) <= pos);
            let idx = pp.saturating_sub(1);
            let start = f64::from(transients[idx]);
            let end = transients.get(idx + 1).map_or(len, |&t| f64::from(t));
            return (start, end.max(start + 1.0));
        }
        let base_bpm = if self.warp_base > 0.0 {
            f64::from(self.warp_base)
        } else {
            120.0
        };
        let grid = (60.0 / base_bpm * slot_rate * 0.25).clamp(1024.0, 22_050.0);
        let idx = (pos / grid).floor().max(0.0);
        let start = idx * grid;
        (start, ((idx + 1.0) * grid).min(len).max(start + 1.0))
    }

    fn update_beats_slice(&mut self, s_start: f64, s_end: f64, pos: f64, xfade_len: u32) {
        if !self.beats_active {
            self.beats_slice_start = s_start;
            self.beats_slice_end = s_end;
            self.beats_play_pos = pos;
            self.beats_xfade_left = 0;
            self.beats_xfade_total = xfade_len;
            self.beats_active = true;
        } else if (s_start - self.beats_slice_start).abs() > 0.5 {
            self.beats_xfade_pos = self.beats_play_pos;
            self.beats_xfade_total = xfade_len;
            self.beats_xfade_left = xfade_len;
            self.beats_slice_start = s_start;
            self.beats_slice_end = s_end;
            self.beats_play_pos = s_start;
        }
    }

    fn read_beats_current(&mut self, ctx: &StretchCtx<'_>, slot_rate: f64, slice_step: f64) -> f32 {
        if self.beats_play_pos >= self.beats_slice_end {
            return 0.0;
        }
        let raw = read_directional(
            ctx.frames,
            self.beats_play_pos,
            self.reverse,
            self.offset,
            ctx.reverse_end,
        );
        let slice_len = (self.beats_slice_end - self.beats_slice_start).max(1.0);
        let tail_fade = (slot_rate * 0.005).min(slice_len * 0.25);
        let rem = self.beats_slice_end - self.beats_play_pos;
        let env = if tail_fade > 1.0 && rem < tail_fade {
            let t = (rem / tail_fade).clamp(0.0, 1.0) as f32;
            t * t * (3.0 - 2.0 * t)
        } else {
            1.0
        };
        self.beats_play_pos = (self.beats_play_pos + slice_step).min(self.beats_slice_end);
        raw * env
    }

    fn beats_frame(&mut self, ctx: &StretchCtx<'_>, transients: &[u32], sample_rate: f32) -> f32 {
        let len = ctx.frames.len() as f64;
        let slot_rate = (ctx.ratio * f64::from(sample_rate)).max(1.0);
        let pos = self.position.clamp(0.0, len);
        let (s_start, s_end) = self.slice_bounds(pos, len, transients, slot_rate);
        let slice_step = self.step * self.pitch_factor();
        let xfade_len = ((sample_rate * 0.004).round() as u32).max(16);
        self.update_beats_slice(s_start, s_end, pos, xfade_len);
        let current = self.read_beats_current(ctx, slot_rate, slice_step);
        if self.beats_xfade_left > 0 {
            let old = read_directional(
                ctx.frames,
                self.beats_xfade_pos,
                self.reverse,
                self.offset,
                ctx.reverse_end,
            );
            self.beats_xfade_pos += slice_step;
            let t = 1.0 - (self.beats_xfade_left as f32 / self.beats_xfade_total.max(1) as f32);
            let s = t * t * (3.0 - 2.0 * t);
            self.beats_xfade_left -= 1;
            return old * (1.0 - s) + current * s;
        }
        current
    }

    fn apply_cue_fields(&mut self, tag: u32, cue: SampleCue, gain: f32, ratio: f64) -> bool {
        let rate = if cue.rate.is_finite() && cue.rate > 0.0 {
            f64::from(cue.rate)
        } else {
            1.0
        };
        let reset = self.warp_mode != cue.warp_mode || self.reverse != cue.reverse;
        self.tag = tag;
        self.rate = rate;
        self.step = ratio * rate;
        self.gain = gain.max(0.0);
        self.warp_base = if cue.source_bpm.is_finite() && cue.source_bpm > 0.0 {
            cue.source_bpm
        } else {
            0.0
        };
        self.warp_mode = cue.warp_mode;
        self.transpose_semitones = if cue.transpose_semitones.is_finite() {
            cue.transpose_semitones.clamp(-48.0, 48.0)
        } else {
            0.0
        };
        self.reverse = cue.reverse;
        self.elapsed_frames = cue.elapsed_frames.max(0.0);
        self.block_frames = cue.block_frames.max(0.0);
        self.fade_in_frames = cue.fade_in_frames.max(0.0);
        self.fade_out_frames = cue.fade_out_frames.max(0.0);
        reset
    }

    /// Whether the player currently has a slot to read.
    fn playing(&self) -> bool {
        self.slot != NO_SLOT
    }
}

/// The interpolated frame the player sits on, or `None` once it has run out.
fn sample_at(player: &SamplePlayer, pool: &SamplePool, reverse_end: f64) -> Option<f32> {
    let frames = pool.frames(player.slot);
    let actual = if player.reverse {
        reverse_end - (player.position - player.offset)
    } else {
        player.position
    };
    let at = actual.floor();
    if at < 0.0 || at >= frames.len() as f64 {
        return None;
    }
    Some(read_at(frames, actual))
}

/// One track's voices, insert chain and mixer state.
struct TrackVoices {
    voices: [Voice; MAX_VOICES],
    sample: SamplePlayer,
    stretcher: ComplexStretcher,
    effects: TrackEffects,
    base_instrument: Instrument,
    instrument: Instrument,
    rates: EnvRates,
    volume: f32,
    pan: f32,
    auto_volume: Option<f32>,
    auto_pan: Option<f32>,
    smoothed_volume: f32,
    smoothed_pan: f32,
    muted: bool,
    solo: bool,
    monitor: bool,
    enabled_gain: f32,
    last_pitch: Option<u8>,
}

impl TrackVoices {
    fn new(instrument: Instrument, sample_rate: f32) -> Self {
        Self {
            voices: [Voice::IDLE; MAX_VOICES],
            sample: SamplePlayer::IDLE,
            stretcher: ComplexStretcher::new(sample_rate as u32),
            effects: TrackEffects::new(sample_rate),
            base_instrument: instrument,
            instrument,
            rates: EnvRates::from(&instrument, sample_rate),
            volume: 0.8,
            pan: 0.0,
            auto_volume: None,
            auto_pan: None,
            smoothed_volume: 0.8,
            smoothed_pan: 0.0,
            muted: false,
            solo: false,
            monitor: false,
            enabled_gain: if instrument.enabled { 1.0 } else { 0.0 },
            last_pitch: None,
        }
    }

    fn set_instrument(&mut self, instrument: Instrument, sample_rate: f32) {
        self.base_instrument = instrument;
        self.instrument = instrument;
        self.rates = EnvRates::from(&instrument, sample_rate);
        for voice in &mut self.voices {
            voice.retune(&instrument, sample_rate);
        }
    }
}

/// Next pseudo-random sample in `[-1, 1]` from a xorshift32 state.
fn next_noise(rng: &mut u32) -> f32 {
    let mut x = *rng;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *rng = x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

fn waveform(shape: Waveform, phase: f32, pulse_width: f32, rng: &mut u32) -> f32 {
    match shape {
        Waveform::Sine => (phase * TWO_PI).sin(),
        Waveform::Square => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        Waveform::Saw => 2.0 * phase - 1.0,
        Waveform::Triangle => {
            if phase < 0.5 {
                4.0 * phase - 1.0
            } else {
                3.0 - 4.0 * phase
            }
        }
        Waveform::Pulse => {
            if phase < pulse_width {
                1.0
            } else {
                -1.0
            }
        }
        Waveform::Noise => next_noise(rng),
    }
}

/// Frames a released sample voice takes to fade out, so a cut does not click.
pub const RELEASE_FADE_FRAMES: u32 = 221;

/// A fixed-array polyphonic synthesizer for up to [`MAX_TRACKS`] tracks.
///
/// Each track carries both its synth voices and one sample voice; the two are
/// summed into the track's mono mix.
/// Real-time stereo master bus metering values.
#[derive(Clone, Copy, Debug, Default)]
pub struct MasterMetrics {
    pub level_l: f32,
    pub level_r: f32,
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub correlation: f32,
}

/// A pre-allocated, allocation-free polyphonic synthesizer.
pub struct SynthEngine {
    sample_rate: f32,
    tracks: Box<[TrackVoices]>,
    track_count: usize,
    active_voices: usize,
    any_solo: bool,
    master: f32,
    master_effects: TrackEffects,
    master_meter: LevelMeter,
    master_meter_l: LevelMeter,
    master_meter_r: LevelMeter,
    master_peak: f32,
    master_peak_l: f32,
    master_peak_r: f32,
    master_sum_l2: f32,
    master_sum_r2: f32,
    master_sum_lr: f32,
    master_rms_l: f32,
    master_rms_r: f32,
    master_correlation: f32,
    meter_frames: usize,
    rng: u32,
    pool: SamplePool,
    sample_consumer: Option<Consumer<SampleMsg>>,
    tempo: f32,
    effect_consumer: Option<Consumer<EffectHandoff>>,
    return_producer: Option<Producer<Box<EffectInstance>>>,
    last_frame_outputs: [(f32, f32); MAX_TRACKS],
    current_frame_outputs: [(f32, f32); MAX_TRACKS],
    scope_track: Option<usize>,
    scope_sample: f32,
    mix_smooth: f32,
}

impl SynthEngine {
    /// Build an engine with silent tracks and no active voices.
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        let default = Instrument::preset("Lead");
        Self {
            sample_rate: sr,
            tracks: (0..MAX_TRACKS)
                .map(|_| TrackVoices::new(default, sr))
                .collect(),
            track_count: 0,
            active_voices: 0,
            any_solo: false,
            master: 0.85,
            master_effects: TrackEffects::new(sr),
            master_meter: LevelMeter::default(),
            master_meter_l: LevelMeter::default(),
            master_meter_r: LevelMeter::default(),
            master_peak: 0.0,
            master_peak_l: 0.0,
            master_peak_r: 0.0,
            master_sum_l2: 0.0,
            master_sum_r2: 0.0,
            master_sum_lr: 0.0,
            master_rms_l: 0.0,
            master_rms_r: 0.0,
            master_correlation: 1.0,
            meter_frames: 0,
            rng: 0x1234_5678,
            pool: SamplePool::new(sr),
            sample_consumer: None,
            tempo: 120.0,
            effect_consumer: None,
            return_producer: None,
            last_frame_outputs: [(0.0, 0.0); MAX_TRACKS],
            current_frame_outputs: [(0.0, 0.0); MAX_TRACKS],
            scope_track: None,
            scope_sample: 0.0,
            mix_smooth: 1.0 - (-1.0 / (0.005 * sr).max(1.0)).exp(),
        }
    }

    /// Choose the track whose instrument output [`SynthEngine::scoped`] reports,
    /// or none.
    pub fn set_scope_track(&mut self, track: Option<usize>) {
        self.scope_track = track.filter(|track| *track < MAX_TRACKS);
        self.scope_sample = 0.0;
    }

    /// The scoped track's last frame, when a track is scoped: its instrument
    /// output (synth voices plus sample voice) before insert effects and fader.
    pub fn scoped(&self) -> Option<f32> {
        self.scope_track.map(|_| self.scope_sample)
    }

    /// Sample rate the engine was built for.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate as u32
    }

    pub fn active_voices(&self) -> usize {
        self.active_voices
    }

    /// Number of tracks currently audible.
    pub fn track_count(&self) -> usize {
        self.track_count
    }

    /// Set how many tracks are active (`<= MAX_TRACKS`).
    pub fn set_track_count(&mut self, count: usize) {
        let count = count.min(MAX_TRACKS);
        for track in &mut self.tracks[count..self.track_count.max(count)] {
            track.voices = [Voice::IDLE; MAX_VOICES];
            track.sample = SamplePlayer::IDLE;
            track
                .effects
                .set_chain_with_return(&EffectChain::EMPTY, self.return_producer.as_mut());
        }
        self.track_count = count;
        self.recompute_active_voices();
    }

    pub fn delete_track(&mut self, track: usize) {
        if track >= self.track_count || self.track_count <= 1 {
            return;
        }
        self.tracks[track]
            .effects
            .set_chain_with_return(&EffectChain::EMPTY, self.return_producer.as_mut());
        self.tracks[track].voices = [Voice::IDLE; MAX_VOICES];
        self.tracks[track].sample = SamplePlayer::IDLE;

        for i in track..(self.track_count - 1) {
            self.tracks.swap(i, i + 1);
            self.last_frame_outputs[i] = self.last_frame_outputs[i + 1];
            self.current_frame_outputs[i] = self.current_frame_outputs[i + 1];
        }
        let last = self.track_count - 1;
        self.last_frame_outputs[last] = (0.0, 0.0);
        self.current_frame_outputs[last] = (0.0, 0.0);
        self.track_count -= 1;
        self.update_solo();
        self.recompute_active_voices();
    }

    pub fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.track_count || to >= self.track_count || from == to {
            return;
        }
        if from < to {
            self.tracks[from..=to].rotate_left(1);
            self.last_frame_outputs[from..=to].rotate_left(1);
            self.current_frame_outputs[from..=to].rotate_left(1);
        } else {
            self.tracks[to..=from].rotate_right(1);
            self.last_frame_outputs[to..=from].rotate_right(1);
            self.current_frame_outputs[to..=from].rotate_right(1);
        }
        self.update_solo();
    }

    /// Replace a track's instrument and mixer settings.
    pub fn configure_track(
        &mut self,
        track: usize,
        instrument: Instrument,
        volume: f32,
        pan: f32,
        muted: bool,
        solo: bool,
    ) {
        if track >= MAX_TRACKS {
            return;
        }
        let sr = self.sample_rate;
        let t = &mut self.tracks[track];
        t.set_instrument(instrument, sr);
        t.volume = volume.clamp(0.0, 1.0);
        t.pan = pan.clamp(-1.0, 1.0);
        t.auto_volume = None;
        t.auto_pan = None;
        t.smoothed_volume = t.volume;
        t.smoothed_pan = t.pan;
        t.muted = muted;
        t.solo = solo;
        self.update_solo();
    }

    /// Replace a track's instrument while preserving its mixer settings.
    pub fn set_track_instrument(&mut self, track: usize, instrument: Instrument) {
        if track >= MAX_TRACKS {
            return;
        }
        let sr = self.sample_rate;
        self.tracks[track].set_instrument(instrument, sr);
    }

    /// Toggle a single mixer field without touching the instrument.
    pub fn set_track_mix(&mut self, track: usize, volume: f32, pan: f32, muted: bool, solo: bool) {
        if track >= MAX_TRACKS {
            return;
        }
        let t = &mut self.tracks[track];
        t.volume = volume.clamp(0.0, 1.0);
        t.pan = pan.clamp(-1.0, 1.0);
        if t.auto_volume.is_none() {
            t.smoothed_volume = t.volume;
        }
        if t.auto_pan.is_none() {
            t.smoothed_pan = t.pan;
        }
        t.muted = muted;
        t.solo = solo;
        self.update_solo();
    }

    /// Set automated volume and pan overrides for one track without mutating
    /// its static mixer settings. When `snap` is true, smoothers jump directly
    /// to the target value.
    pub fn set_track_automation_mix(
        &mut self,
        track: usize,
        volume: Option<f32>,
        pan: Option<f32>,
        snap: bool,
    ) {
        if track >= MAX_TRACKS {
            return;
        }
        let t = &mut self.tracks[track];
        t.auto_volume = volume.map(|v| v.clamp(0.0, 1.0));
        t.auto_pan = pan.map(|p| p.clamp(-1.0, 1.0));
        if snap {
            t.smoothed_volume = t.auto_volume.unwrap_or(t.volume);
            t.smoothed_pan = t.auto_pan.unwrap_or(t.pan);
        }
    }

    /// Apply effect parameter automation for one track at `beat`.
    pub fn apply_track_effect_automation(
        &mut self,
        track: usize,
        automation: Option<&MirroredAutomation>,
        beat: f32,
    ) {
        if track >= MAX_TRACKS {
            return;
        }
        self.tracks[track]
            .effects
            .apply_automation(automation, beat);
    }

    /// Apply synth voice parameter automation for one track at `beat`.
    pub fn apply_track_synth_automation(
        &mut self,
        track: usize,
        automation: Option<&MirroredAutomation>,
        beat: f32,
    ) {
        if track >= MAX_TRACKS {
            return;
        }
        let t = &mut self.tracks[track];
        let mut inst = t.base_instrument;
        if let Some(auto) = automation {
            for lane in &auto.lanes {
                if let crate::models::AutomationTarget::SynthParam { param } = lane.target
                    && let Some(norm) = auto.evaluate_lane(lane, beat)
                {
                    param.apply(&mut inst, norm);
                }
            }
        }
        t.instrument = inst;
        t.rates = EnvRates::from(&inst, self.sample_rate);
    }

    /// Hand the engine the control thread's end of the sample ring.
    ///
    /// [`SynthEngine::drain_samples`] then applies the messages to the slots.
    /// Without a consumer the ring is not read, and samples arrive only through
    /// [`SynthEngine::push_sample`].
    pub fn set_sample_ring(
        &mut self,
        consumer: Consumer<SampleMsg>,
        returns: Producer<Box<SampleTable>>,
    ) {
        self.sample_consumer = Some(consumer);
        self.pool.set_return_ring(returns);
    }

    /// Apply everything waiting on the sample ring to the slots.
    ///
    /// Allocation-free: a load swaps in a handle the sender keeps a clone of.
    pub fn drain_samples(&mut self) {
        let SynthEngine {
            pool,
            sample_consumer,
            ..
        } = self;
        if let Some(consumer) = sample_consumer.as_mut() {
            pool.drain(consumer);
        }
    }

    /// Apply one sample message straight to the pool, for tests and for a
    /// control side that feeds the engine a message at a time.
    pub fn push_sample(&mut self, message: SampleMsg) {
        self.pool.push(message);
    }

    fn release_fade_frames(&self) -> f32 {
        (self.sample_rate * 0.005).round().max(1.0)
    }

    /// Start a sample voice on `track`, entered into `slot` where `cue` says.
    ///
    /// Returns `false`, changing nothing, when the track is not one of the
    /// engine's, when the slot is [`NO_SLOT`], when the slot holds no finished
    /// load, or when `gain` is not positive. A track holds one sample voice, so
    /// a new trigger replaces the one already playing; that voice is summed with
    /// the track's synth voices rather than replacing them.
    pub fn play_sample(
        &mut self,
        track: usize,
        pitch: u8,
        slot: Slot,
        cue: SampleCue,
        gain: f32,
        tag: u32,
    ) -> bool {
        self.play_sample_faded(track, pitch, slot, cue, gain, tag, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn play_sample_faded(
        &mut self,
        track: usize,
        pitch: u8,
        slot: Slot,
        cue: SampleCue,
        gain: f32,
        tag: u32,
        fade_in: bool,
    ) -> bool {
        if track >= self.track_count || slot == NO_SLOT || gain <= 0.0 || !self.pool.is_ready(slot)
        {
            return false;
        }
        let frames_len = self.pool.frames(slot).len();
        let ratio = f64::from(self.pool.ratio(slot));
        let rate = if cue.rate.is_finite() && cue.rate > 0.0 {
            f64::from(cue.rate)
        } else {
            1.0
        };
        let slot_rate = ratio * f64::from(self.sample_rate);
        let offset = f64::from(cue.offset_seconds.max(0.0)) * slot_rate;
        let source_bpm = if cue.source_bpm.is_finite() && cue.source_bpm > 0.0 {
            cue.source_bpm
        } else {
            0.0
        };
        let transpose = if cue.transpose_semitones.is_finite() {
            cue.transpose_semitones.clamp(-48.0, 48.0)
        } else {
            0.0
        };
        let warp = if cue.warp_mode != WarpMode::Off && source_bpm > 0.0 && self.tempo > 0.0 {
            (f64::from(self.tempo) / f64::from(source_bpm)).clamp(0.125, 8.0)
        } else {
            1.0
        };
        let pitch_factor = if transpose.abs() > 1e-5 {
            2.0f64.powf(f64::from(transpose) / 12.0)
        } else {
            1.0
        };
        let advance_per_frame = match cue.warp_mode {
            WarpMode::Off => ratio * rate * pitch_factor,
            WarpMode::RePitch => ratio * rate * warp * pitch_factor,
            WarpMode::Beats | WarpMode::Complex => ratio * rate * warp,
        };
        let position = offset + cue.elapsed_frames.max(0.0) * advance_per_frame;
        let fade_frames = self.release_fade_frames();
        let (level, level_step) = if fade_in {
            (0.0, 1.0 / fade_frames)
        } else {
            (1.0, 0.0)
        };
        let mut candidate = SamplePlayer {
            slot,
            position,
            offset,
            step: ratio * rate,
            rate,
            gain,
            pitch,
            tag,
            level,
            level_step,
            warp_base: source_bpm,
            warp_mode: cue.warp_mode,
            transpose_semitones: transpose,
            reverse: cue.reverse,
            elapsed_frames: cue.elapsed_frames.max(0.0),
            block_frames: cue.block_frames.max(0.0),
            fade_in_frames: cue.fade_in_frames.max(0.0),
            fade_out_frames: cue.fade_out_frames.max(0.0),
            stretch_mix: 0.0,
            beats_slice_start: 0.0,
            beats_slice_end: 0.0,
            beats_play_pos: 0.0,
            beats_xfade_pos: 0.0,
            beats_xfade_left: 0,
            beats_xfade_total: 1,
            beats_active: false,
        };
        let reverse_end = candidate.reverse_end(frames_len, warp);
        let initial_actual = if candidate.reverse {
            reverse_end - (candidate.position - candidate.offset)
        } else {
            candidate.position
        };
        if initial_actual < 0.0 || initial_actual >= frames_len as f64 {
            return false;
        }
        candidate.stretch_mix = if candidate.want_stretch(warp) {
            1.0
        } else {
            0.0
        };
        let track_voices = &mut self.tracks[track];
        let was_idle = !track_voices.sample.playing();
        track_voices.sample = candidate;
        track_voices.stretcher.reset();
        if was_idle {
            self.active_voices += 1;
        }
        true
    }

    /// Begin the release fade on `track`'s sample voice, if `tag` started it.
    ///
    /// The timeline calls this when the playhead passes a block's end, so a
    /// sample longer than its block is cut with the block rather than running
    /// on. A mismatch is ignored, which is what keeps a block ending from
    /// silencing the sample a later block started.
    pub fn release_sample(&mut self, track: usize, tag: u32) -> bool {
        if track >= self.track_count {
            return false;
        }
        let fade_frames = self.release_fade_frames();
        let player = &mut self.tracks[track].sample;
        if !player.playing() || player.tag != tag || player.level_step < 0.0 {
            return false;
        }
        player.level_step = -1.0 / fade_frames;
        true
    }

    /// Re-tag `track`'s sample voice, after the lane re-sorted under it.
    pub fn retag_sample(&mut self, track: usize, tag: u32) {
        if track < self.track_count {
            self.tracks[track].sample.tag = tag;
        }
    }

    /// Update fade envelope parameters on `track`'s active sample voice.
    pub fn set_sample_fades(
        &mut self,
        track: usize,
        block_frames: f64,
        fade_in_frames: f64,
        fade_out_frames: f64,
    ) {
        if track < self.track_count {
            let player = &mut self.tracks[track].sample;
            player.block_frames = block_frames.max(0.0);
            player.fade_in_frames = fade_in_frames.max(0.0);
            player.fade_out_frames = fade_out_frames.max(0.0);
        }
    }

    /// Sync live block edits and tempo changes onto `track`'s playing sample voice.
    pub fn sync_sample(&mut self, track: usize, tag: u32, cue: SampleCue, gain: f32) {
        if track >= self.track_count {
            return;
        }
        let slot = self.tracks[track].sample.slot;
        if slot == NO_SLOT {
            return;
        }
        let ratio = f64::from(self.pool.ratio(slot));
        let offset = f64::from(cue.offset_seconds.max(0.0)) * ratio * f64::from(self.sample_rate);
        let tv = &mut self.tracks[track];
        tv.sample.offset = offset;
        if tv.sample.apply_cue_fields(tag, cue, gain, ratio) {
            tv.sample.beats_active = false;
            tv.stretcher.reset();
        }
    }

    /// Begin the release fade on `track`'s sample voice, whichever block
    /// started it.
    pub fn release_playing_sample(&mut self, track: usize) {
        if track >= self.track_count {
            return;
        }
        let tag = self.tracks[track].sample.tag;
        self.release_sample(track, tag);
    }

    pub fn is_sample_playing(&self, track: usize) -> bool {
        if track >= self.track_count {
            return false;
        }
        self.tracks[track].sample.playing()
    }

    pub fn sample_slots_ready(&self) -> usize {
        self.pool.ready_count()
    }

    fn update_solo(&mut self) {
        self.any_solo = self.tracks[..self.track_count].iter().any(|t| t.solo);
    }

    fn recompute_active_voices(&mut self) {
        self.active_voices = self.tracks[..self.track_count]
            .iter()
            .map(|t| {
                t.voices.iter().filter(|v| !v.is_idle()).count() + usize::from(t.sample.playing())
            })
            .sum();
    }

    /// Replace one track's insert chain. Allocation-free.
    pub fn set_effects(&mut self, track: usize, chain: &EffectChain) {
        if let Some(t) = self.tracks.get_mut(track) {
            t.effects
                .set_chain_with_return(chain, self.return_producer.as_mut());
        }
    }

    /// Hand the engine the control thread's ends of the effect rings.
    pub fn set_effect_rings(
        &mut self,
        consumer: Consumer<EffectHandoff>,
        return_producer: Producer<Box<EffectInstance>>,
    ) {
        self.effect_consumer = Some(consumer);
        self.return_producer = Some(return_producer);
    }

    /// Replace the master bus insert chain. Allocation-free.
    pub fn set_master_effects(&mut self, chain: EffectChain) {
        self.master_effects
            .set_chain_with_return(&chain, self.return_producer.as_mut());
    }

    /// Set the master volume level.
    pub fn set_master_volume(&mut self, vol: f32) {
        self.master = vol.clamp(0.0, 1.0);
    }

    /// Smoothed level of the master bus.
    pub fn master_level(&self) -> f32 {
        self.master_meter.level()
    }

    /// Stereo peak, held peak, RMS, and phase correlation of the master bus.
    pub fn master_metrics(&self) -> MasterMetrics {
        MasterMetrics {
            level_l: self.master_meter_l.level(),
            level_r: self.master_meter_r.level(),
            peak_l: self.master_meter_l.peak(),
            peak_r: self.master_meter_r.peak(),
            rms_l: self.master_rms_l,
            rms_r: self.master_rms_r,
            correlation: self.master_correlation,
        }
    }

    /// Drain incoming effect instances into the tracks' incoming slots.
    pub fn drain_effects(&mut self) {
        if let Some(ref mut consumer) = self.effect_consumer {
            while let Ok(handoff) = consumer.pop() {
                let track = handoff.track as usize;
                if track == 255 {
                    self.master_effects
                        .receive_handoff(handoff, self.return_producer.as_mut());
                } else if track < MAX_TRACKS {
                    self.tracks[track]
                        .effects
                        .receive_handoff(handoff, self.return_producer.as_mut());
                } else if let Some(ref mut prod) = self.return_producer
                    && let Err(rtrb::PushError::Full(inst)) = prod.push(handoff.instance)
                {
                    std::mem::forget(inst);
                }
            }
        }
    }

    /// Push an effect instance directly into a track's incoming slots (for tests).
    pub fn push_handoff(&mut self, track: u8, id: u32, instance: Box<EffectInstance>) {
        let t = track as usize;
        if t == 255 {
            self.master_effects.receive_handoff(
                EffectHandoff {
                    track,
                    id,
                    instance,
                },
                self.return_producer.as_mut(),
            );
        } else if t < MAX_TRACKS {
            self.tracks[t].effects.receive_handoff(
                EffectHandoff {
                    track,
                    id,
                    instance,
                },
                self.return_producer.as_mut(),
            );
        }
    }

    /// Set the tempo every track's tempo-synced delay follows. Allocation-free.
    pub fn set_tempo(&mut self, bpm: f32) {
        self.tempo = bpm;
        for track in &mut self.tracks {
            track.effects.set_tempo(bpm);
        }
        self.master_effects.set_tempo(bpm);
    }

    /// Trigger a note. `gate` is the number of frames before release, or
    /// `HELD` to sustain until [`SynthEngine::note_off`].
    pub fn note_on(&mut self, track: usize, pitch: u8, velocity: u8, gate: u32) {
        if track >= self.track_count || velocity == 0 {
            return;
        }
        let sr = self.sample_rate;
        let t = &mut self.tracks[track];
        let instrument = t.instrument;

        // Preference order: idle voice, then same-note retrigger, then steal
        // the quietest voice.
        let slot = t
            .voices
            .iter()
            .position(|v| v.is_idle())
            .or_else(|| {
                t.voices
                    .iter()
                    .position(|v| !v.is_idle() && v.note == pitch)
            })
            .unwrap_or_else(|| {
                let mut best = 0;
                let mut best_env = f32::MAX;
                for (i, v) in t.voices.iter().enumerate() {
                    if v.env < best_env {
                        best_env = v.env;
                        best = i;
                    }
                }
                best
            });

        let was_idle = t.voices[slot].is_idle();
        let prev_pitch = t.last_pitch;
        t.voices[slot].start(pitch, velocity, &instrument, sr, gate, prev_pitch);
        t.last_pitch = Some(pitch);
        if was_idle {
            self.active_voices += 1;
        }
    }

    /// Release any voices playing `pitch` on `track`.
    ///
    /// A sample voice the timeline triggered carries
    /// [`crate::core::render::EVENT_PITCH`], which no keyboard sends, so it is
    /// never released this way; a sample player started at a real pitch is.
    pub fn note_off(&mut self, track: usize, pitch: u8) {
        if track >= self.track_count {
            return;
        }
        for voice in &mut self.tracks[track].voices {
            if !voice.is_idle() && voice.note == pitch {
                voice.gate_left = 0;
            }
        }
        let player = &mut self.tracks[track].sample;
        if player.playing() && player.pitch == pitch {
            *player = SamplePlayer::IDLE;
            self.active_voices = self.active_voices.saturating_sub(1);
        }
    }

    /// Release every synth voice and fade out every sample voice.
    pub fn all_notes_off(&mut self) {
        for track in &mut self.tracks[..self.track_count] {
            for voice in &mut track.voices {
                if !voice.is_idle() {
                    voice.gate_left = 0;
                }
            }
        }
        self.release_all_samples();
        self.recompute_active_voices();
    }

    /// Release only timeline-sequenced notes on loop wrap, preserving live held notes.
    pub fn release_timeline_notes(&mut self) {
        for track in &mut self.tracks[..self.track_count] {
            for voice in &mut track.voices {
                if !voice.is_idle() && voice.gate_left != HELD {
                    voice.gate_left = 0;
                }
            }
        }
        self.release_all_samples();
        self.recompute_active_voices();
    }

    pub fn follow_notes(
        &mut self,
        track: usize,
        beats: f64,
        frames_per_beat: f64,
        active_notes: &[crate::core::render::MirroredNote],
    ) {
        if track >= self.track_count {
            return;
        }
        for voice in &mut self.tracks[track].voices {
            if voice.is_idle() || voice.gate_left == HELD {
                continue;
            }
            let covering = active_notes.iter().find(|n| {
                n.pitch == voice.note
                    && f64::from(n.start_beats) <= beats
                    && beats < f64::from(n.end_beats)
            });
            match covering {
                Some(note) => {
                    let remaining_beats = f64::from(note.end_beats) - beats;
                    let remaining_frames =
                        (remaining_beats * frames_per_beat).round().max(0.0) as u32;
                    voice.gate_left = remaining_frames;
                }
                None => {
                    voice.gate_left = 0;
                }
            }
        }
        self.recompute_active_voices();
    }

    /// Begin the release fade on every playing sample voice.
    fn release_all_samples(&mut self) {
        let fade_frames = self.release_fade_frames();
        for track in &mut self.tracks[..self.track_count] {
            let player = &mut track.sample;
            if player.playing() && player.level_step >= 0.0 {
                player.level_step = -1.0 / fade_frames;
            }
        }
    }

    /// Whether any voice is currently producing sound.
    pub fn is_active(&self) -> bool {
        self.active_voices > 0
    }

    /// Enable or disable live input monitoring on one track.
    pub fn set_track_monitor(&mut self, track: usize, enabled: bool) {
        if let Some(slot) = self.tracks.get_mut(track) {
            slot.monitor = enabled;
        }
    }

    /// Whether any active track is monitoring live audio input.
    pub fn any_monitoring(&self) -> bool {
        self.tracks[..self.track_count]
            .iter()
            .any(|track| track.monitor)
    }

    /// Whether any track's delay or reverb tail may still be audible.
    pub fn is_ringing(&self) -> bool {
        self.tracks[..self.track_count]
            .iter()
            .any(|t| t.effects.is_ringing())
            || self.master_effects.is_ringing()
    }

    /// Render one stereo frame, accumulating per-track peaks into `peaks`.
    ///
    /// Returns `(left, right)` already clamped to `[-1, 1]`. Each track's sample
    /// voice, when it has one, is summed into the track's mono mix after the
    /// synth voices. The mono mix runs through the track's insert chain as a
    /// stereo pair, the meter reads the chain's output scaled by track volume, and
    /// then instrument gain and balance pan apply.
    ///
    /// Muted and non-solo tracks still run their chain and discard the result,
    /// so a tail keeps its state across a mute and a meter keeps moving.
    /// Rendering continues past the last voice while any chain still rings.
    pub fn process_frame(&mut self, peaks: &mut [f32; MAX_TRACKS]) -> (f32, f32) {
        self.process_frame_with_input(peaks, 0.0)
    }

    /// Render one stereo frame, mixing `live_input` into monitored tracks before insert effects.
    pub fn process_frame_with_input(
        &mut self,
        peaks: &mut [f32; MAX_TRACKS],
        live_input: f32,
    ) -> (f32, f32) {
        self.scope_sample = 0.0;
        if self.active_voices == 0 && !self.is_ringing() && !self.any_monitoring() {
            if self.master_meter.level() > 1e-4
                || self.master_peak > 0.0
                || self.master_rms_l > 1e-4
                || self.master_rms_r > 1e-4
            {
                self.meter_frames += 1;
                let chunk_frames = ((self.sample_rate / 60.0) as usize).max(1);
                if self.meter_frames >= chunk_frames {
                    self.meter_frames = 0;
                    self.master_meter.update(self.master_peak);
                    self.master_meter_l.update(self.master_peak_l);
                    self.master_meter_r.update(self.master_peak_r);
                    self.master_rms_l *= 0.85;
                    self.master_rms_r *= 0.85;
                    self.master_peak = 0.0;
                    self.master_peak_l = 0.0;
                    self.master_peak_r = 0.0;
                    self.master_sum_l2 = 0.0;
                    self.master_sum_r2 = 0.0;
                    self.master_sum_lr = 0.0;
                }
            } else {
                self.master_meter = LevelMeter::default();
                self.master_meter_l = LevelMeter::default();
                self.master_meter_r = LevelMeter::default();
                self.master_peak = 0.0;
                self.master_peak_l = 0.0;
                self.master_peak_r = 0.0;
                self.master_rms_l = 0.0;
                self.master_rms_r = 0.0;
                self.master_correlation = 1.0;
                self.master_sum_l2 = 0.0;
                self.master_sum_r2 = 0.0;
                self.master_sum_lr = 0.0;
                self.meter_frames = 0;
            }
            return (0.0, 0.0);
        }

        let SynthEngine {
            sample_rate,
            tracks,
            track_count,
            any_solo,
            master,
            master_effects,
            rng,
            active_voices,
            tempo,
            pool,
            mix_smooth,
            ..
        } = self;

        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        let mut finished = 0usize;

        for ti in 0..*track_count {
            let track = &mut tracks[ti];
            let instrument = track.instrument;
            let rates = track.rates;
            let mut v_l = 0.0f32;
            let mut v_r = 0.0f32;
            for voice in &mut track.voices {
                let (sl, sr_out, done) = voice.next_sample(&instrument, &rates, *sample_rate, rng);
                if done {
                    finished += 1;
                }
                v_l += sl;
                v_r += sr_out;
            }

            let target = if instrument.enabled { 1.0f32 } else { 0.0f32 };
            if track.enabled_gain < target {
                track.enabled_gain = (track.enabled_gain + (1.0 / 128.0)).min(target);
            } else if track.enabled_gain > target {
                track.enabled_gain = (track.enabled_gain - (1.0 / 128.0)).max(target);
            }
            v_l *= track.enabled_gain * instrument.gain;
            v_r *= track.enabled_gain * instrument.gain;

            if track.sample.playing() {
                let slot = track.sample.slot;
                let frames = pool.frames(slot);
                let warp = track.sample.warp_factor(*tempo);
                let reverse_end = track.sample.reverse_end(frames.len(), warp);
                match sample_at(&track.sample, pool, reverse_end) {
                    Some(direct_frame) => {
                        let want_stretch = track.sample.want_stretch(warp);
                        let xfade_step = 1.0 / (*sample_rate * 0.005).round().max(1.0);
                        if want_stretch {
                            track.sample.stretch_mix =
                                (track.sample.stretch_mix + xfade_step).min(1.0);
                        } else {
                            track.sample.stretch_mix =
                                (track.sample.stretch_mix - xfade_step).max(0.0);
                        }
                        let mix = track.sample.stretch_mix;
                        let frame = if mix <= 0.0 {
                            track.sample.beats_active = false;
                            track.stretcher.primed = false;
                            direct_frame
                        } else {
                            let ctx = StretchCtx {
                                frames,
                                ratio: f64::from(pool.ratio(slot)),
                                warp,
                                reverse_end,
                            };
                            let stretched = match track.sample.warp_mode {
                                WarpMode::Beats => track.sample.beats_frame(
                                    &ctx,
                                    pool.transients(slot),
                                    *sample_rate,
                                ),
                                WarpMode::Complex => {
                                    track.stretcher.next_frame(&ctx, &track.sample)
                                }
                                WarpMode::Off | WarpMode::RePitch => direct_frame,
                            };
                            if mix >= 1.0 {
                                stretched
                            } else {
                                direct_frame * (1.0 - mix) + stretched * mix
                            }
                        };
                        if track.sample.level_step > 0.0 {
                            track.sample.level =
                                (track.sample.level + track.sample.level_step).min(1.0);
                            if track.sample.level >= 1.0 {
                                track.sample.level_step = 0.0;
                            }
                        } else if track.sample.level_step < 0.0 {
                            track.sample.level =
                                (track.sample.level + track.sample.level_step).max(0.0);
                        }
                        if track.sample.level <= 0.0 {
                            track.sample = SamplePlayer::IDLE;
                            track.stretcher.reset();
                            finished += 1;
                        } else {
                            let fade_env = track.sample.fade_envelope();
                            let s = frame * track.sample.gain * track.sample.level * fade_env;
                            v_l += s;
                            v_r += s;
                            track.sample.elapsed_frames += 1.0;
                            let advance = match track.sample.warp_mode {
                                WarpMode::Off => track.sample.step * track.sample.pitch_factor(),
                                WarpMode::RePitch => {
                                    track.sample.step * warp * track.sample.pitch_factor()
                                }
                                WarpMode::Beats | WarpMode::Complex => track.sample.step * warp,
                            };
                            track.sample.position += advance;
                            let next_actual = if track.sample.reverse {
                                reverse_end - (track.sample.position - track.sample.offset)
                            } else {
                                track.sample.position
                            };
                            if next_actual < 0.0 || next_actual >= frames.len() as f64 {
                                track.sample = SamplePlayer::IDLE;
                                track.stretcher.reset();
                                finished += 1;
                            }
                        }
                    }
                    None => {
                        track.sample = SamplePlayer::IDLE;
                        track.stretcher.reset();
                        finished += 1;
                    }
                }
            }

            if track.monitor {
                v_l += live_input;
                v_r += live_input;
            }

            if self.scope_track == Some(ti) {
                self.scope_sample = 0.5 * (v_l + v_r);
            }

            let (l, r) = track.effects.process_with_sidechain(
                v_l,
                v_r,
                &self.last_frame_outputs,
                ti,
                *track_count,
            );
            self.current_frame_outputs[ti] = (l, r);
            let target_vol = track.auto_volume.unwrap_or(track.volume);
            let target_pan = track.auto_pan.unwrap_or(track.pan);
            track.smoothed_volume += (target_vol - track.smoothed_volume) * *mix_smooth;
            track.smoothed_pan += (target_pan - track.smoothed_pan) * *mix_smooth;

            let magnitude = l.abs().max(r.abs()) * track.smoothed_volume;
            if magnitude > peaks[ti] {
                peaks[ti] = magnitude;
            }

            let audible = !track.muted && (!*any_solo || track.solo);
            if audible {
                let gain = track.smoothed_volume;
                let pan = track.smoothed_pan;
                sum_l += l * gain * (0.5 * (1.0 - pan));
                sum_r += r * gain * (0.5 * (1.0 + pan));
            }
        }

        let active = *track_count;
        self.last_frame_outputs[..active].copy_from_slice(&self.current_frame_outputs[..active]);
        self.current_frame_outputs[..active].fill((0.0, 0.0));

        *active_voices = active_voices.saturating_sub(finished);
        let (m_l, m_r) =
            master_effects.process_master(sum_l, sum_r, &self.last_frame_outputs, active);
        let master = *master;
        let out_l = m_l * master;
        let out_r = m_r * master;
        self.update_master_meters(out_l, out_r);
        (out_l.clamp(-1.0, 1.0), out_r.clamp(-1.0, 1.0))
    }

    fn flush_master_chunk(&mut self, n: f32) {
        if self.master_peak == 0.0 && self.master_meter.level() < 1e-4 {
            self.master_meter = LevelMeter::default();
            self.master_meter_l = LevelMeter::default();
            self.master_meter_r = LevelMeter::default();
            self.master_rms_l = 0.0;
            self.master_rms_r = 0.0;
            self.master_correlation = 1.0;
            return;
        }
        self.master_meter.update(self.master_peak);
        self.master_meter_l.update(self.master_peak_l);
        self.master_meter_r.update(self.master_peak_r);
        self.master_rms_l += ((self.master_sum_l2 / n).sqrt() - self.master_rms_l) * 0.25;
        self.master_rms_r += ((self.master_sum_r2 / n).sqrt() - self.master_rms_r) * 0.25;
        let denom = (self.master_sum_l2 * self.master_sum_r2).sqrt();
        if denom > 1e-9 {
            let corr = (self.master_sum_lr / denom).clamp(-1.0, 1.0);
            self.master_correlation += (corr - self.master_correlation) * 0.2;
        }
    }

    fn update_master_meters(&mut self, out_l: f32, out_r: f32) {
        let (abs_l, abs_r) = (out_l.abs(), out_r.abs());
        self.master_peak = self.master_peak.max(abs_l.max(abs_r));
        self.master_peak_l = self.master_peak_l.max(abs_l);
        self.master_peak_r = self.master_peak_r.max(abs_r);
        self.master_sum_l2 += out_l * out_l;
        self.master_sum_r2 += out_r * out_r;
        self.master_sum_lr += out_l * out_r;
        self.meter_frames += 1;
        let chunk_frames = ((self.sample_rate / 60.0) as usize).max(1);
        if self.meter_frames >= chunk_frames {
            let n = self.meter_frames as f32;
            self.meter_frames = 0;
            self.flush_master_chunk(n);
            self.master_peak = 0.0;
            self.master_peak_l = 0.0;
            self.master_peak_r = 0.0;
            self.master_sum_l2 = 0.0;
            self.master_sum_r2 = 0.0;
            self.master_sum_lr = 0.0;
        } else if self.master_meter.level() == 0.0 && self.master_peak > 0.0 {
            self.master_meter.update(self.master_peak);
            self.master_meter_l.update(self.master_peak_l);
            self.master_meter_r.update(self.master_peak_r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Effect, EffectKind, Instrument, Waveform};
    use rtrb::RingBuffer;
    use std::sync::Arc;

    /// Pitch the timeline triggers sample voices at, as `render.rs` does.
    const EVENT: u8 = 255;

    fn unity_lead() -> Instrument {
        Instrument {
            gain: 1.0,
            ..Instrument::preset("Lead")
        }
    }

    fn engine() -> SynthEngine {
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(1);
        e.configure_track(0, unity_lead(), 1.0, 0.0, false, false);
        e
    }

    fn tracks(count: usize) -> SynthEngine {
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(count);
        for track in 0..count {
            e.configure_track(track, unity_lead(), 1.0, 0.0, false, false);
        }
        e
    }

    fn load(e: &mut SynthEngine, slot: Slot, frames: &[f32], rate: f32) {
        e.push_sample(SampleMsg::Load {
            slot,
            frames: Arc::from(frames),
            rate,
        });
    }

    fn constant(e: &mut SynthEngine, slot: Slot, count: usize, value: f32) {
        load(e, slot, &vec![value; count], 44_100.0);
    }

    fn run(e: &mut SynthEngine, frames: usize) -> [f32; MAX_TRACKS] {
        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..frames {
            e.process_frame(&mut peaks);
        }
        peaks
    }

    #[test]
    fn silence_until_a_note_is_triggered() {
        let mut e = engine();
        let mut peaks = [0.0; MAX_TRACKS];
        let (l, r) = e.process_frame(&mut peaks);
        assert_eq!((l, r), (0.0, 0.0));
    }

    #[test]
    fn a_note_produces_audio_and_shows_on_the_meter() {
        let mut e = engine();
        e.note_on(0, 69, 100, HELD);
        let mut peak = 0.0f32;
        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..2_000 {
            let (l, _) = e.process_frame(&mut peaks);
            peak = peak.max(l.abs());
        }
        assert!(peak > 0.01, "expected audible output, got {peak}");
        assert!(peaks[0] > 0.01);
    }

    #[test]
    fn gated_note_stops_after_the_gate() {
        let mut e = engine();
        e.note_on(0, 69, 100, 10);
        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..44_100 {
            e.process_frame(&mut peaks);
        }
        assert!(!e.is_active(), "voice should have been released and freed");
    }

    #[test]
    fn note_off_releases_a_held_note() {
        let mut e = engine();
        e.note_on(0, 60, 100, HELD);
        let mut peaks = [0.0; MAX_TRACKS];
        e.process_frame(&mut peaks);
        assert!(e.is_active());
        e.note_off(0, 60);
        for _ in 0..44_100 {
            e.process_frame(&mut peaks);
        }
        assert!(!e.is_active());
    }

    #[test]
    fn muted_tracks_are_silent_but_still_metered() {
        let mut e = engine();
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, true, false);
        e.note_on(0, 69, 120, HELD);
        let mut peaks = [0.0; MAX_TRACKS];
        let mut peak = 0.0f32;
        for _ in 0..500 {
            let (l, _) = e.process_frame(&mut peaks);
            peak = peak.max(l.abs());
        }
        assert_eq!(peak, 0.0);
        assert!(peaks[0] > 0.0, "meter reflects pre-mute level");
    }

    #[test]
    fn note_on_for_an_unknown_track_is_ignored() {
        let mut e = engine();
        e.note_on(9, 69, 100, HELD);
        assert!(!e.is_active());
    }

    #[test]
    fn pushed_slots_are_reported_ready() {
        let mut e = engine();
        assert_eq!(e.sample_slots_ready(), 0);
        constant(&mut e, 0, 8, 0.5);
        constant(&mut e, 1, 8, 0.5);
        assert_eq!(e.sample_slots_ready(), 2);
    }

    #[test]
    fn the_ring_feeds_the_pool() {
        let mut e = engine();
        let (mut producer, consumer) = RingBuffer::<SampleMsg>::new(16);
        let (returns, _kept) = RingBuffer::<Box<SampleTable>>::new(4);
        e.set_sample_ring(consumer, returns);
        producer
            .push(SampleMsg::Load {
                slot: 0,
                frames: Arc::from(&[0.5, 0.5][..]),
                rate: 44_100.0,
            })
            .expect("room for the load");
        e.drain_samples();
        assert_eq!(e.sample_slots_ready(), 1);
    }

    #[test]
    fn a_loaded_sample_sounds_on_its_track() {
        let mut e = engine();
        constant(&mut e, 0, 512, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let peaks = run(&mut e, 400);
        assert!(
            (peaks[0] - 0.5).abs() < 1e-6,
            "the sample reached the meter"
        );
        assert!(e.is_active(), "a sample voice keeps the engine awake");
    }

    #[test]
    fn a_sample_plays_only_on_its_own_track() {
        let mut e = tracks(2);
        constant(&mut e, 0, 512, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let mut peaks = [0.0; MAX_TRACKS];
        let mut other = 0.0f32;
        for _ in 0..400 {
            e.process_frame(&mut peaks);
            other = other.max(peaks[1]);
        }
        assert!(peaks[0] > 0.4, "the triggered track sounds");
        assert_eq!(other, 0.0, "the other track stays quiet");
    }

    #[test]
    fn an_empty_slot_is_refused_and_stays_silent() {
        let mut e = engine();
        assert!(
            !e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0),
            "nothing is loaded"
        );
        assert!(
            !e.play_sample(0, EVENT, NO_SLOT, SampleCue::START, 1.0, 0),
            "no slot at all"
        );
        assert!(
            !e.play_sample(9, EVENT, 0, SampleCue::START, 1.0, 0),
            "no such track"
        );
        constant(&mut e, 0, 512, 0.5);
        assert!(
            !e.play_sample(0, EVENT, 0, SampleCue::START, 0.0, 0),
            "silent gain"
        );
        assert!(!e.is_active());
        assert_eq!(run(&mut e, 64), [0.0; MAX_TRACKS]);
    }

    #[test]
    fn a_sample_enters_at_its_offset() {
        let mut e = engine();
        let mut frames = vec![0.25f32; 200];
        frames.extend_from_slice(&[0.75f32; 200]);
        load(&mut e, 0, &frames, 44_100.0);
        assert!(e.play_sample(
            0,
            EVENT,
            0,
            SampleCue {
                elapsed_frames: 200.0,
                ..SampleCue::START
            },
            1.0,
            0
        ));
        let peaks = run(&mut e, 1);
        assert!(
            (peaks[0] - 0.75).abs() < 1e-6,
            "the voice started on frame 200, got {}",
            peaks[0]
        );
    }

    #[test]
    fn the_rate_ratio_changes_how_fast_a_sample_runs() {
        let mut frames = vec![0.0f32; 100];
        frames.extend_from_slice(&[1.0f32; 100]);

        let mut fast = engine();
        load(&mut fast, 0, &frames, 44_100.0);
        assert!(fast.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let fast_peaks = run(&mut fast, 150);

        let mut slow = engine();
        load(&mut slow, 0, &frames, 22_050.0);
        assert!(slow.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let slow_peaks = run(&mut slow, 150);

        assert!(fast_peaks[0] > 0.5, "at engine rate it is half way through");
        assert_eq!(slow_peaks[0], 0.0, "at half rate it read half as far");
    }

    #[test]
    fn a_warped_sample_follows_the_tempo_and_keeps_its_pitch() {
        let sine: Vec<f32> = (0..88_200)
            .map(|n| (std::f32::consts::TAU * 440.0 * n as f32 / 44_100.0).sin())
            .collect();
        let mut e = engine();
        e.set_tempo(240.0);
        load(&mut e, 0, &sine, 44_100.0);
        let cue = SampleCue {
            source_bpm: 120.0,
            warp_mode: WarpMode::Complex,
            ..SampleCue::START
        };
        assert!(e.play_sample(0, EVENT, 0, cue, 1.0, 0));
        let mut peaks = [0.0; MAX_TRACKS];
        let mut out = Vec::new();
        while e.is_sample_playing(0) && out.len() < 88_200 {
            out.push(e.process_frame(&mut peaks).0);
        }
        assert!(
            (40_000..48_000).contains(&out.len()),
            "double tempo halves a two second loop, got {} frames",
            out.len()
        );
        let crossings = out[4_410..26_460]
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count();
        assert!(
            (180..=220).contains(&crossings),
            "half a second of 440 Hz is 220 cycles, got {crossings}"
        );
    }

    #[test]
    fn a_cue_offset_enters_the_material_in_seconds() {
        let mut frames = vec![0.0f32; 100];
        frames.extend_from_slice(&[1.0f32; 100]);
        let mut e = engine();
        load(&mut e, 0, &frames, 44_100.0);
        let cue = SampleCue {
            offset_seconds: 150.0 / 44_100.0,
            ..SampleCue::START
        };
        assert!(e.play_sample(0, EVENT, 0, cue, 1.0, 0));
        assert!(run(&mut e, 1)[0] > 0.5, "the voice started past frame 100");
    }

    #[test]
    fn a_cue_rate_scales_how_fast_the_material_runs() {
        let mut frames = vec![0.0f32; 100];
        frames.extend_from_slice(&[1.0f32; 100]);

        let mut double = engine();
        load(&mut double, 0, &frames, 44_100.0);
        let cue = SampleCue {
            rate: 2.0,
            ..SampleCue::START
        };
        assert!(double.play_sample(0, EVENT, 0, cue, 1.0, 0));
        let double_peaks = run(&mut double, 60);

        let mut normal = engine();
        load(&mut normal, 0, &frames, 44_100.0);
        assert!(normal.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let normal_peaks = run(&mut normal, 60);

        assert!(double_peaks[0] > 0.5, "at double rate it read 120 frames");
        assert_eq!(normal_peaks[0], 0.0, "at its own rate it read 60");
    }

    #[test]
    fn a_sample_and_a_synth_voice_on_one_track_sum() {
        let mut sample_only = engine();
        constant(&mut sample_only, 0, 512, 0.25);
        assert!(sample_only.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));

        let mut voice_only = engine();
        voice_only.note_on(0, 69, 100, HELD);

        let mut both = engine();
        constant(&mut both, 0, 512, 0.25);
        assert!(both.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        both.note_on(0, 69, 100, HELD);

        let sample_peak = run(&mut sample_only, 400)[0];
        let voice_peak = run(&mut voice_only, 400)[0];
        let sum_peak = run(&mut both, 400)[0];

        assert!(voice_peak > 0.01, "the synth voice sounds on its own");
        assert!(sample_peak > 0.24, "the sample sounds on its own");
        assert!(
            sum_peak > sample_peak,
            "the two add up: {sum_peak} against {sample_peak}"
        );
    }

    #[test]
    fn a_finished_sample_goes_idle_and_the_track_stops() {
        let mut e = engine();
        constant(&mut e, 0, 100, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        assert!(e.is_active());
        run(&mut e, 100);
        assert!(!e.is_active(), "the voice count was given back");
        assert_eq!(run(&mut e, 100), [0.0; MAX_TRACKS]);
    }

    #[test]
    fn all_notes_off_stops_a_sample_voice() {
        let mut e = engine();
        constant(&mut e, 0, 512, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        e.all_notes_off();
        assert!(e.is_active(), "the voice fades rather than cutting");
        run(&mut e, RELEASE_FADE_FRAMES as usize + 2);
        assert!(!e.is_active());
        let mut peaks = [0.0; MAX_TRACKS];
        assert_eq!(e.process_frame(&mut peaks), (0.0, 0.0));
    }

    #[test]
    fn a_new_trigger_replaces_the_playing_sample() {
        let mut e = engine();
        constant(&mut e, 0, 512, 0.25);
        constant(&mut e, 1, 512, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        assert!(e.play_sample(0, EVENT, 1, SampleCue::START, 1.0, 0));
        let peaks = run(&mut e, 1);
        assert!((peaks[0] - 0.5).abs() < 1e-6, "the newer slot is playing");
    }

    #[test]
    fn a_lower_track_count_releases_its_samples() {
        let mut e = tracks(2);
        constant(&mut e, 0, 512, 0.5);
        assert!(e.play_sample(1, EVENT, 0, SampleCue::START, 1.0, 0));
        e.set_track_count(1);
        assert!(!e.is_active());
        assert_eq!(run(&mut e, 32), [0.0; MAX_TRACKS]);
    }

    #[test]
    fn an_unloaded_slot_plays_nothing_once_it_is_freed() {
        let mut e = engine();
        constant(&mut e, 0, 512, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        e.push_sample(SampleMsg::Free { slot: 0 });
        assert_eq!(run(&mut e, 8), [0.0; MAX_TRACKS]);
        assert!(!e.is_active());
    }

    #[test]
    fn releasing_a_sample_fades_it_out_and_frees_the_voice() {
        let mut e = engine();
        constant(&mut e, 0, 2_000, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 7));
        assert!(e.release_sample(0, 7));
        let mut peak_before = 0.0f32;
        let mut peaks = [0.0; MAX_TRACKS];
        let (l, _) = e.process_frame(&mut peaks);
        peak_before = peak_before.max(l.abs());
        assert!(peak_before > 0.0, "the fade starts loud, not silent");
        for _ in 0..RELEASE_FADE_FRAMES + 2 {
            e.process_frame(&mut peaks);
        }
        assert!(!e.is_active(), "a released sample voice is freed");
        assert!(peak_before > 0.0);
    }

    #[test]
    fn a_release_for_another_blocks_tag_is_ignored() {
        let mut e = engine();
        constant(&mut e, 0, 2_000, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 3));
        assert!(!e.release_sample(0, 4), "a different block's end");
        assert!(!e.release_sample(9, 3), "no such track");
        assert!(e.is_active());
    }

    #[test]
    fn releasing_a_sample_twice_is_a_no_op() {
        let mut e = engine();
        constant(&mut e, 0, 2_000, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 1));
        assert!(e.release_sample(0, 1));
        assert!(!e.release_sample(0, 1), "already releasing");
    }

    fn chain(effects: &[Effect]) -> EffectChain {
        EffectChain::from_effects(effects)
    }

    #[test]
    fn an_empty_chain_mixes_exactly_as_the_plain_formula() {
        let mut e = engine();
        e.configure_track(0, Instrument::preset("Lead"), 0.7, 0.3, false, false);
        e.set_effects(0, &EffectChain::EMPTY);
        constant(&mut e, 0, 512, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let gain = 0.7;
        let pan = 0.3f32;
        let expected_l = (0.5 * gain * (0.5 * (1.0 - pan)) * e.master).clamp(-1.0, 1.0);
        let expected_r = (0.5 * gain * (0.5 * (1.0 + pan)) * e.master).clamp(-1.0, 1.0);
        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..256 {
            assert_eq!(e.process_frame(&mut peaks), (expected_l, expected_r));
        }
        assert!((peaks[0] - 0.35).abs() < 1e-6);
    }

    #[test]
    fn the_meter_reads_after_the_chain_and_scales_with_volume() {
        let mut e = engine();
        e.configure_track(0, Instrument::preset("Lead"), 0.5, 0.0, false, false);
        let mut quiet = Effect::new(EffectKind::Saturator);
        quiet.params[..5].copy_from_slice(&[0.0, -20.0, 1.0, 0.0, 0.0]);
        e.set_effects(0, &chain(&[quiet]));
        constant(&mut e, 0, 4_096, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let peaks = run(&mut e, 2_048);
        assert!(peaks[0] > 0.022 && peaks[0] < 0.028, "{}", peaks[0]);
    }

    #[test]
    fn master_bus_effects_volume_and_meter() {
        let mut e = engine();
        e.set_master_volume(0.5);
        constant(&mut e, 0, 4_096, 1.0);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let expected = 1.0 * 0.5 * 0.5;
        let mut peaks = [0.0; MAX_TRACKS];
        let (l, r) = e.process_frame(&mut peaks);
        assert!((l - expected).abs() < 1e-4);
        assert!((r - expected).abs() < 1e-4);
        assert!(e.master_level() > 0.0);
    }

    #[test]
    fn zero_volume_silences_the_meter() {
        let mut e = engine();
        e.configure_track(0, Instrument::preset("Lead"), 0.0, 0.0, false, false);
        constant(&mut e, 0, 4_096, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let peaks = run(&mut e, 2_048);
        assert_eq!(peaks[0], 0.0);
    }

    #[test]
    fn a_delay_tail_outlives_the_last_voice() {
        let mut e = engine();
        e.set_tempo(120.0);
        let mut delay = Effect::new(EffectKind::Delay);
        delay.params[..5].copy_from_slice(&[0.5, 0.0, 0.5, 0.0, 0.0]);
        e.set_effects(0, &chain(&[delay]));
        constant(&mut e, 0, 64, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        let mut peaks = [0.0; MAX_TRACKS];
        let mut echo = 0.0f32;
        for frame in 0..30_000 {
            let (l, _) = e.process_frame(&mut peaks);
            if frame > 1_000 {
                echo = echo.max(l.abs());
            }
        }
        assert!(!e.is_active(), "the sample voice ended long ago");
        assert!(echo > 0.01, "the echo still sounded: {echo}");
        run(&mut e, 44_100);
        assert!(!e.is_ringing(), "the tail ended");
        assert_eq!(e.process_frame(&mut peaks), (0.0, 0.0));
    }

    #[test]
    fn a_muted_track_keeps_running_its_chain() {
        let mut e = engine();
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, true, false);
        e.set_effects(0, &chain(&[Effect::new(EffectKind::Reverb)]));
        constant(&mut e, 0, 64, 0.5);
        assert!(e.play_sample(0, EVENT, 0, SampleCue::START, 1.0, 0));
        run(&mut e, 2_000);
        assert!(e.is_ringing());
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, false, false);
        let mut peaks = [0.0; MAX_TRACKS];
        let tail = (0..4_000)
            .map(|_| e.process_frame(&mut peaks).0.abs())
            .fold(0.0, f32::max);
        assert!(tail > 1e-4, "the tail built up while muted: {tail}");
    }

    #[test]
    fn sidechain_compressor_ducks_to_another_track() {
        let mut e = engine();
        e.set_track_count(2);
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, false, false);
        e.configure_track(1, Instrument::preset("Lead"), 1.0, 0.0, false, false);

        let mut comp = Effect::new(EffectKind::Compressor);
        comp.params[..5].copy_from_slice(&[-20.0, 10.0, 0.1, 50.0, 0.0]);
        comp.sidechain = Some(0);
        e.set_effects(1, &chain(&[comp]));

        e.note_on(1, 60, 100, HELD);
        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..5_000 {
            e.process_frame(&mut peaks);
        }
        let mut uncompressed_level = 0.0f32;
        for _ in 0..1_000 {
            let (_, r) = e.process_frame(&mut peaks);
            uncompressed_level = uncompressed_level.max(r.abs());
        }
        assert!(uncompressed_level > 0.05);

        e.note_on(0, 36, 127, 200);
        let mut ducked_level = 1.0f32;
        for _ in 0..200 {
            let (_, r) = e.process_frame(&mut peaks);
            ducked_level = ducked_level.min(r.abs());
        }
        assert!(ducked_level < uncompressed_level * 0.5);

        for _ in 0..10_000 {
            e.process_frame(&mut peaks);
        }
        let mut recovered_level = 0.0f32;
        for _ in 0..500 {
            let (_, r) = e.process_frame(&mut peaks);
            recovered_level = recovered_level.max(r.abs());
        }
        assert!(recovered_level > uncompressed_level * 0.85);
    }

    #[test]
    fn muted_source_track_still_drives_sidechain_ducking() {
        let mut e = engine();
        e.set_track_count(2);
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, true, false);
        e.configure_track(1, Instrument::preset("Lead"), 1.0, 0.0, false, false);

        let mut comp = Effect::new(EffectKind::Compressor);
        comp.params[..5].copy_from_slice(&[-20.0, 10.0, 0.1, 50.0, 0.0]);
        comp.sidechain = Some(0);
        e.set_effects(1, &chain(&[comp]));

        e.note_on(1, 60, 100, HELD);
        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..5_000 {
            e.process_frame(&mut peaks);
        }
        let mut normal_level = 0.0f32;
        for _ in 0..1_000 {
            let (l, _) = e.process_frame(&mut peaks);
            normal_level = normal_level.max(l.abs());
        }

        e.note_on(0, 36, 127, 200);
        let mut ducked_level = 1.0f32;
        for _ in 0..200 {
            let (l, _) = e.process_frame(&mut peaks);
            ducked_level = ducked_level.min(l.abs());
        }
        assert!(ducked_level < normal_level * 0.5);
    }

    #[test]
    fn sidechain_out_of_range_or_own_track_falls_back_to_self_detection() {
        let mut e = engine();
        e.set_track_count(2);
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, false, false);

        let mut comp_own = Effect::new(EffectKind::Compressor);
        comp_own.params[..5].copy_from_slice(&[-20.0, 10.0, 0.1, 50.0, 0.0]);
        comp_own.sidechain = Some(0);
        e.set_effects(0, &chain(&[comp_own]));

        e.note_on(0, 60, 100, HELD);
        let mut peaks = [0.0; MAX_TRACKS];
        let mut self_detected = 0.0f32;
        for _ in 0..1_000 {
            let (l, _) = e.process_frame(&mut peaks);
            self_detected = self_detected.max(l.abs());
        }
        assert!(self_detected > 0.0 && self_detected < 0.5);

        let mut comp_oor = Effect::new(EffectKind::Compressor);
        comp_oor.params[..5].copy_from_slice(&[-20.0, 10.0, 0.1, 50.0, 0.0]);
        comp_oor.sidechain = Some(99);
        e.set_effects(0, &chain(&[comp_oor]));
        for _ in 0..1_000 {
            let (l, _) = e.process_frame(&mut peaks);
            assert!(l.is_finite());
        }
    }

    #[test]
    fn old_presets_are_bit_exact() {
        let expected_lead = [
            0.00034147516,
            0.0006829503,
            0.0010244255,
            0.0013659006,
            0.0017073759,
            0.002048851,
            0.0023903262,
            0.0027318012,
            0.0030732765,
            0.0034147517,
        ];
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(1);
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, false, false);
        e.note_on(0, 60, 100, 200);
        let mut peaks = [0.0; MAX_TRACKS];
        for expected in expected_lead {
            let (l, _) = e.process_frame(&mut peaks);
            assert_eq!(l, expected);
        }
    }

    #[test]
    fn voice_unison_spreads_and_normalizes() {
        let mut e1 = SynthEngine::new(44_100);
        e1.set_track_count(1);
        let mut inst1 = Instrument::preset("Supersaw");
        inst1.unison = 1;
        inst1.detune = 0.0;
        e1.configure_track(0, inst1, 1.0, 0.0, false, false);
        e1.note_on(0, 60, 100, 500);

        let mut e7 = SynthEngine::new(44_100);
        e7.set_track_count(1);
        let inst7 = Instrument::preset("Supersaw");
        e7.configure_track(0, inst7, 1.0, 0.0, false, false);
        e7.note_on(0, 60, 100, 500);

        let mut peaks1 = [0.0; MAX_TRACKS];
        let mut peaks7 = [0.0; MAX_TRACKS];
        let mut differ = false;
        let mut max7 = 0.0f32;
        for _ in 0..500 {
            let (l1, _) = e1.process_frame(&mut peaks1);
            let (l7, _) = e7.process_frame(&mut peaks7);
            if (l1 - l7).abs() > 1e-4 {
                differ = true;
            }
            max7 = max7.max(l7.abs());
        }
        assert!(differ);
        assert!(max7 > 0.05 && max7 < 1.0);
    }

    #[test]
    fn voice_sub_adds_low_frequency() {
        let mut e_no_sub = SynthEngine::new(44_100);
        e_no_sub.set_track_count(1);
        let mut inst_no_sub = Instrument::preset("Sub Bass");
        inst_no_sub.sub = 0.0;
        e_no_sub.configure_track(0, inst_no_sub, 1.0, 0.0, false, false);
        e_no_sub.note_on(0, 48, 100, 500);

        let mut e_sub = SynthEngine::new(44_100);
        e_sub.set_track_count(1);
        let inst_sub = Instrument::preset("Sub Bass");
        e_sub.configure_track(0, inst_sub, 1.0, 0.0, false, false);
        e_sub.note_on(0, 48, 100, 500);

        let mut peaks = [0.0; MAX_TRACKS];
        let mut differ = false;
        for _ in 0..500 {
            let (l1, _) = e_no_sub.process_frame(&mut peaks);
            let (l2, _) = e_sub.process_frame(&mut peaks);
            if (l1 - l2).abs() > 1e-3 {
                differ = true;
            }
        }
        assert!(differ);
    }

    #[test]
    fn voice_filter_and_filter_env_attenuate_highs() {
        let mut e_open = SynthEngine::new(44_100);
        e_open.set_track_count(1);
        let mut inst_open = Instrument::preset("Lead");
        inst_open.waveform = Waveform::Saw;
        inst_open.cutoff = 20_000.0;
        inst_open.filter_env = 0.0;
        e_open.configure_track(0, inst_open, 1.0, 0.0, false, false);
        e_open.note_on(0, 84, 100, 1_000);

        let mut e_filtered = SynthEngine::new(44_100);
        e_filtered.set_track_count(1);
        let mut inst_filtered = inst_open;
        inst_filtered.cutoff = 200.0;
        inst_filtered.resonance = 0.0;
        inst_filtered.filter_env = 0.0;
        e_filtered.configure_track(0, inst_filtered, 1.0, 0.0, false, false);
        e_filtered.note_on(0, 84, 100, 1_000);

        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..500 {
            e_open.process_frame(&mut peaks);
            e_filtered.process_frame(&mut peaks);
        }
        let (mut prev_o, _) = e_open.process_frame(&mut peaks);
        let (mut prev_f, _) = e_filtered.process_frame(&mut peaks);
        let mut diff_open = 0.0f32;
        let mut diff_filtered = 0.0f32;
        for _ in 0..500 {
            let (lo, _) = e_open.process_frame(&mut peaks);
            let (lf, _) = e_filtered.process_frame(&mut peaks);
            diff_open += (lo - prev_o).abs();
            diff_filtered += (lf - prev_f).abs();
            prev_o = lo;
            prev_f = lf;
        }
        assert!(diff_filtered < diff_open * 0.1);
    }

    #[test]
    fn voice_pitch_env_sweeps_pitch_downward() {
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(1);
        let inst = Instrument::preset("808");
        e.configure_track(0, inst, 1.0, 0.0, false, false);
        e.note_on(0, 60, 127, 2_000);

        let mut peaks = [0.0; MAX_TRACKS];
        let mut zero_crossings_early = 0usize;
        let mut prev = 0.0f32;
        for _ in 0..400 {
            let (l, _) = e.process_frame(&mut peaks);
            if (prev <= 0.0 && l > 0.0) || (prev >= 0.0 && l < 0.0) {
                zero_crossings_early += 1;
            }
            prev = l;
        }
        for _ in 0..2_000 {
            e.process_frame(&mut peaks);
        }
        let mut zero_crossings_late = 0usize;
        for _ in 0..400 {
            let (l, _) = e.process_frame(&mut peaks);
            if (prev <= 0.0 && l > 0.0) || (prev >= 0.0 && l < 0.0) {
                zero_crossings_late += 1;
            }
            prev = l;
        }
        assert!(zero_crossings_early > zero_crossings_late);
    }

    #[test]
    fn voice_fm_modulates_carrier_phase() {
        let mut e_plain = SynthEngine::new(44_100);
        e_plain.set_track_count(1);
        let mut inst_plain = Instrument::preset("Keys");
        inst_plain.fm_index = 0.0;
        e_plain.configure_track(0, inst_plain, 1.0, 0.0, false, false);
        e_plain.note_on(0, 60, 100, 500);

        let mut e_fm = SynthEngine::new(44_100);
        e_fm.set_track_count(1);
        let inst_fm = Instrument::preset("Keys");
        e_fm.configure_track(0, inst_fm, 1.0, 0.0, false, false);
        e_fm.note_on(0, 60, 100, 500);

        let mut peaks = [0.0; MAX_TRACKS];
        let mut differ = false;
        for _ in 0..500 {
            let (l1, _) = e_plain.process_frame(&mut peaks);
            let (l2, _) = e_fm.process_frame(&mut peaks);
            if (l1 - l2).abs() > 1e-3 {
                differ = true;
            }
        }
        assert!(differ);
    }

    #[test]
    fn instrument_bypass_fades_to_silence() {
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(1);
        e.configure_track(0, Instrument::preset("Lead"), 1.0, 0.0, false, false);
        e.note_on(0, 60, 100, HELD);

        let mut peaks = [0.0; MAX_TRACKS];
        for _ in 0..500 {
            e.process_frame(&mut peaks);
        }
        let (active_l, _) = e.process_frame(&mut peaks);
        assert!(active_l.abs() > 0.01);

        let mut bypassed = Instrument::preset("Lead");
        bypassed.enabled = false;
        e.set_track_instrument(0, bypassed);

        for _ in 0..128 {
            e.process_frame(&mut peaks);
        }
        for _ in 0..100 {
            let (l, r) = e.process_frame(&mut peaks);
            assert_eq!((l, r), (0.0, 0.0));
        }
    }

    #[test]
    fn filter_modes_produce_distinct_responses() {
        let mut peaks = [0.0; MAX_TRACKS];
        let mut run = |mode: FilterMode| {
            let mut e = SynthEngine::new(44_100);
            e.set_track_count(1);
            let mut inst = Instrument::preset("Lead");
            inst.waveform = Waveform::Saw;
            inst.cutoff = 1_000.0;
            inst.filter_mode = mode;
            e.configure_track(0, inst, 1.0, 0.0, false, false);
            e.note_on(0, 48, 127, HELD);
            let mut energy = 0.0f32;
            for _ in 0..1_000 {
                let (l, _) = e.process_frame(&mut peaks);
                energy += l * l;
            }
            energy
        };
        let lp = run(FilterMode::LowPass);
        let hp = run(FilterMode::HighPass);
        let bp = run(FilterMode::BandPass);
        assert!(lp > 0.0 && hp > 0.0 && bp > 0.0);
        assert!((lp - hp).abs() > 0.1);
        assert!((lp - bp).abs() > 0.1);
    }

    #[test]
    fn unison_spread_pans_across_stereo() {
        let mut peaks = [0.0; MAX_TRACKS];
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(1);
        let mut inst = Instrument::preset("Supersaw");
        inst.unison_spread = 1.0;
        e.configure_track(0, inst, 1.0, 0.0, false, false);
        e.note_on(0, 60, 127, HELD);

        let mut stereo_diff = 0.0f32;
        for _ in 0..1_000 {
            let (l, r) = e.process_frame(&mut peaks);
            stereo_diff = stereo_diff.max((l - r).abs());
        }
        assert!(stereo_diff > 1e-3);
    }

    #[test]
    fn osc2_adds_second_oscillator() {
        let mut peaks = [0.0; MAX_TRACKS];
        let mut run = |osc2_level: f32| {
            let mut e = SynthEngine::new(44_100);
            e.set_track_count(1);
            let mut inst = Instrument::preset("Lead");
            inst.waveform = Waveform::Sine;
            inst.osc2_waveform = Waveform::Saw;
            inst.osc2_octave = 1;
            inst.osc2_level = osc2_level;
            e.configure_track(0, inst, 1.0, 0.0, false, false);
            e.note_on(0, 60, 127, HELD);
            (0..200)
                .map(|_| e.process_frame(&mut peaks).0)
                .collect::<Vec<_>>()
        };
        let a = run(0.0);
        let b = run(0.8);
        let diff: f32 = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum();
        assert!(diff > 1.0);
    }

    #[test]
    fn glide_smooths_pitch_between_notes() {
        let mut peaks = [0.0; MAX_TRACKS];
        let mut e = SynthEngine::new(44_100);
        e.set_track_count(1);
        let mut inst = Instrument::preset("Lead");
        inst.waveform = Waveform::Sine;
        inst.attack = 0.0;
        inst.glide = 0.2;
        e.configure_track(0, inst, 1.0, 0.0, false, false);
        e.note_on(0, 48, 127, 500);
        for _ in 0..600 {
            e.process_frame(&mut peaks);
        }
        e.note_on(0, 72, 127, 12_000);
        let mut zc_early = 0usize;
        let mut prev = 0.0f32;
        for _ in 0..400 {
            let (l, _) = e.process_frame(&mut peaks);
            if (prev <= 0.0 && l > 0.0) || (prev >= 0.0 && l < 0.0) {
                zc_early += 1;
            }
            prev = l;
        }
        for _ in 0..8_000 {
            e.process_frame(&mut peaks);
        }
        let mut zc_late = 0usize;
        for _ in 0..400 {
            let (l, _) = e.process_frame(&mut peaks);
            if (prev <= 0.0 && l > 0.0) || (prev >= 0.0 && l < 0.0) {
                zc_late += 1;
            }
            prev = l;
        }
        assert!(zc_late > zc_early);
    }

    #[test]
    fn lfo_pitch_modulates_oscillator() {
        let mut peaks = [0.0; MAX_TRACKS];
        let mut run = |depth: f32| {
            let mut e = SynthEngine::new(44_100);
            e.set_track_count(1);
            let mut inst = Instrument::preset("Lead");
            inst.waveform = Waveform::Sine;
            inst.lfo_rate = 8.0;
            inst.lfo_depth = depth;
            inst.lfo_target = LfoTarget::Pitch;
            e.configure_track(0, inst, 1.0, 0.0, false, false);
            e.note_on(0, 60, 127, HELD);
            (0..2_000)
                .map(|_| e.process_frame(&mut peaks).0)
                .collect::<Vec<_>>()
        };
        let dry = run(0.0);
        let wet = run(1.0);
        let diff: f32 = dry.iter().zip(&wet).map(|(x, y)| (x - y).abs()).sum();
        assert!(diff > 5.0);
    }
}
