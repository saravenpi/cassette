//! The built-in insert effects, as allocation-free stereo processors.
//!
//! [`TrackEffects`] holds one instance of every [`EffectKind`] for a track, with
//! the delay and reverb buffers sized at construction for the engine's sample
//! rate. [`TrackEffects::process`], [`TrackEffects::set_chain`] and
//! [`TrackEffects::set_tempo`] run in the red zone: they never allocate, lock,
//! do I/O or panic.

use crate::core::MAX_TRACKS;
use crate::core::render::MirroredAutomation;
use crate::models::{AutomationTarget, Effect, EffectChain, EffectKind, MAX_EFFECTS};
use rtrb::Producer;

const SILENCE: f32 = 1e-5;
const DENORMAL: f32 = 1e-20;
const SMOOTH_SECONDS: f32 = 0.01;
const GLIDE_SECONDS: f32 = 0.05;
const TAIL_HOLD_SECONDS: f32 = 0.1;
const DELAY_SECONDS: f32 = 4.0;
const PITCH_CHUNK_FRAMES: usize = 128;
const DEFAULT_BPM: f32 = 120.0;
const REFERENCE_RATE: f32 = 44_100.0;
const COMB_TUNINGS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNINGS: [usize; 4] = [556, 441, 341, 225];
const STEREO_SPREAD: usize = 23;
const FIXED_GAIN: f32 = 0.015;
const ALLPASS_FEEDBACK: f32 = 0.5;
const SCALE_WET: f32 = 3.0;
const SCALE_DAMP: f32 = 0.4;
const SCALE_ROOM: f32 = 0.28;
const OFFSET_ROOM: f32 = 0.7;
const MIN_Q: f32 = 0.5;
const MAX_Q: f32 = 12.0;
const EQ_MID_Q: f64 = 0.7;
const SHELF_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn flush(x: f32) -> f32 {
    if x.abs() < DENORMAL { 0.0 } else { x }
}

/// `x`, or silence when it is not finite, so it cannot poison a spectral state.
fn finite_or_zero(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

fn smoothing(seconds: f32, sample_rate: f32) -> f32 {
    1.0 - (-1.0 / (seconds * sample_rate).max(1.0)).exp()
}

fn ms_coefficient(ms: f32, sample_rate: f32) -> f32 {
    (-1.0 / (ms * 0.001 * sample_rate).max(1.0)).exp()
}

/// Parameter `index` of `effect`, clamped to its spec, or the default when it
/// is not a finite number.
fn param(effect: &Effect, index: usize) -> f32 {
    let Some(spec) = effect.kind.spec().get(index) else {
        return 0.0;
    };
    match effect.params.get(index) {
        Some(value) if value.is_finite() => value.clamp(spec.min, spec.max),
        _ => spec.default,
    }
}

fn automated_effect(
    mut effective: Effect,
    effect_index: usize,
    automation: Option<&MirroredAutomation>,
    beat: f32,
) -> (Effect, bool) {
    let Some(auto) = automation else {
        return (effective, false);
    };
    let mut modulated = false;
    for lane in auto.lanes.iter() {
        let AutomationTarget::EffectParam {
            effect_index: target_fx,
            param_index,
        } = lane.target
        else {
            continue;
        };
        if target_fx != effect_index {
            continue;
        }
        let Some(norm) = auto.evaluate_lane(lane, beat) else {
            continue;
        };
        if let Some(spec) = effective.kind.spec().get(param_index) {
            effective.params[param_index] = spec.from_normalized(norm);
            modulated = true;
        }
    }
    (effective, modulated)
}

/// A value that glides toward its target with a one-pole filter.
#[derive(Clone, Copy, Debug)]
struct Smoothed {
    value: f32,
    target: f32,
}

impl Smoothed {
    const fn at(value: f32) -> Self {
        Self {
            value,
            target: value,
        }
    }

    fn set(&mut self, target: f32) {
        self.target = target;
    }

    fn snap(&mut self) {
        self.value = self.target;
    }

    fn next(&mut self, k: f32) -> f32 {
        self.value += (self.target - self.value) * k;
        self.value
    }

    /// Like [`Self::next`], but lands exactly on a zero target once it is close.
    fn next_settling(&mut self, k: f32) -> f32 {
        if self.next(k).abs() <= 1e-4 && self.target == 0.0 {
            self.value = 0.0;
        }
        self.value
    }
}

/// Which RBJ cookbook response a biquad takes.
#[derive(Clone, Copy, Debug)]
enum Shape {
    LowPass,
    HighPass,
    BandPass,
    Peak,
    LowShelf,
    HighShelf,
    Notch,
}

/// Normalised `[b0, b1, b2, a1, a2]` for one RBJ cookbook biquad.
fn rbj(shape: Shape, freq: f32, q: f32, gain_db: f32, sample_rate: f32) -> [f32; 5] {
    let nyquist = f64::from(sample_rate) * 0.5;
    let freq = f64::from(freq).clamp(10.0, nyquist * 0.9);
    let w0 = std::f64::consts::TAU * freq / f64::from(sample_rate);
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * f64::from(q).max(0.01));
    let a = 10f64.powf(f64::from(gain_db) / 40.0);
    let root = 2.0 * a.sqrt() * alpha;
    let [b0, b1, b2, a0, a1, a2] = match shape {
        Shape::LowPass => [
            (1.0 - cos) / 2.0,
            1.0 - cos,
            (1.0 - cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        ],
        Shape::HighPass => [
            (1.0 + cos) / 2.0,
            -(1.0 + cos),
            (1.0 + cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        ],
        Shape::BandPass => [alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        Shape::Peak => [
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        ],
        Shape::LowShelf => [
            a * ((a + 1.0) - (a - 1.0) * cos + root),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - root),
            (a + 1.0) + (a - 1.0) * cos + root,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - root,
        ],
        Shape::HighShelf => [
            a * ((a + 1.0) + (a - 1.0) * cos + root),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - root),
            (a + 1.0) - (a - 1.0) * cos + root,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - root,
        ],
        Shape::Notch => [1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha],
    };
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0].map(|c| c as f32)
}

/// One transposed direct form II section on one channel.
fn tick(state: &mut [f32; 2], c: &[f32; 5], x: f32) -> f32 {
    let y = c[0] * x + state[0];
    state[0] = flush(c[1] * x - c[3] * y + state[1]);
    state[1] = flush(c[2] * x - c[4] * y);
    y
}

/// A stereo biquad whose coefficients glide toward their target, so a moving
/// cutoff or gain does not click.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    coeffs: [f32; 5],
    target: [f32; 5],
    left: [f32; 2],
    right: [f32; 2],
}

impl Biquad {
    const IDENTITY: Biquad = Biquad {
        coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
        target: [1.0, 0.0, 0.0, 0.0, 0.0],
        left: [0.0; 2],
        right: [0.0; 2],
    };

    fn reset(&mut self) {
        self.coeffs = self.target;
        self.left = [0.0; 2];
        self.right = [0.0; 2];
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        for (c, t) in self.coeffs.iter_mut().zip(self.target) {
            *c += (t - *c) * k;
        }
        (
            tick(&mut self.left, &self.coeffs, l),
            tick(&mut self.right, &self.coeffs, r),
        )
    }
}

/// EQ Three: a low shelf, a mid peak and a high shelf.
#[derive(Clone, Copy, Debug)]
/// An EQ with low shelf, peak mid and high shelf bands.
pub struct EqThree {
    bands: [Biquad; 3],
}

impl EqThree {
    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        let (low, mid, high) = (param(effect, 0), param(effect, 1), param(effect, 2));
        let (low_freq, high_freq) = (param(effect, 3), param(effect, 4));
        let mid_freq = (low_freq * high_freq).sqrt();
        let [lo, mi, hi] = &mut self.bands;
        lo.target = rbj(Shape::LowShelf, low_freq, SHELF_Q as f32, low, sample_rate);
        mi.target = rbj(Shape::Peak, mid_freq, EQ_MID_Q as f32, mid, sample_rate);
        hi.target = rbj(
            Shape::HighShelf,
            high_freq,
            SHELF_Q as f32,
            high,
            sample_rate,
        );
    }

    fn reset(&mut self) {
        self.bands.iter_mut().for_each(Biquad::reset);
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        self.bands
            .iter_mut()
            .fold((l, r), |(l, r), band| band.process(l, r, k))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EqEight {
    bands: [Biquad; 8],
}

impl EqEight {
    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        for (b, band) in self.bands.iter_mut().enumerate() {
            let base = b * 4;
            let freq = param(effect, base);
            let gain = param(effect, base + 1);
            let q = param(effect, base + 2);
            let shape = match param(effect, base + 3).round() as u8 {
                0 => Shape::HighPass,
                1 => Shape::LowShelf,
                2 => Shape::Peak,
                3 => Shape::HighShelf,
                4 => Shape::LowPass,
                5 => Shape::Notch,
                _ => Shape::Peak,
            };
            band.target = rbj(shape, freq, q, gain, sample_rate);
        }
    }

    fn reset(&mut self) {
        self.bands.iter_mut().for_each(Biquad::reset);
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        self.bands
            .iter_mut()
            .fold((l, r), |(l, r), band| band.process(l, r, k))
    }
}

/// Filter: a resonant low-, high- or band-pass biquad.
#[derive(Clone, Copy, Debug)]
/// A multi-mode biquad filter.
pub struct Filter {
    biquad: Biquad,
}

impl Filter {
    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        let shape = match param(effect, 0).round() as u8 {
            1 => Shape::HighPass,
            2 => Shape::BandPass,
            _ => Shape::LowPass,
        };
        let q = MIN_Q * (MAX_Q / MIN_Q).powf(param(effect, 2));
        self.biquad.target = rbj(shape, param(effect, 1), q, 0.0, sample_rate);
    }

    fn reset(&mut self) {
        self.biquad.reset();
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        self.biquad.process(l, r, k)
    }
}

/// Saturator: multi-model analog saturation stage with tone control.
#[derive(Clone, Copy, Debug)]
pub struct Saturator {
    drive: Smoothed,
    output: Smoothed,
    mix: Smoothed,
    model: u8,
    tone: Smoothed,
    sample_rate: f32,
    tone_l: f32,
    tone_r: f32,
    tape_warmth_l: f32,
    tape_warmth_r: f32,
    tape_shelf_l: f32,
    tape_shelf_r: f32,
}

impl Saturator {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            drive: Smoothed::at(db_to_gain(6.0)),
            output: Smoothed::at(1.0),
            mix: Smoothed::at(1.0),
            model: 0,
            tone: Smoothed::at(0.0),
            sample_rate: sample_rate.max(1.0),
            tone_l: 0.0,
            tone_r: 0.0,
            tape_warmth_l: 0.0,
            tape_warmth_r: 0.0,
            tape_shelf_l: 0.0,
            tape_shelf_r: 0.0,
        }
    }

    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
        self.drive.set(db_to_gain(param(effect, 0)));
        self.output.set(db_to_gain(param(effect, 1)));
        self.mix.set(param(effect, 2));
        self.model = param(effect, 3).round().clamp(0.0, 3.0) as u8;
        self.tone.set(param(effect, 4));
    }

    fn reset(&mut self) {
        self.drive.snap();
        self.output.snap();
        self.mix.snap();
        self.tone.snap();
        self.tone_l = 0.0;
        self.tone_r = 0.0;
        self.tape_warmth_l = 0.0;
        self.tape_warmth_r = 0.0;
        self.tape_shelf_l = 0.0;
        self.tape_shelf_r = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let drive = self.drive.next(k);
        let output = self.output.next(k);
        let mix = self.mix.next(k);
        let tone = self.tone.next(k);
        let tone_gain = db_to_gain(tone);
        let sample_rate = self.sample_rate;
        let model = self.model;

        let alpha_tone = 1.0 - (-std::f32::consts::TAU * 3_500.0 / sample_rate).exp();
        let alpha_warmth = 1.0 - (-std::f32::consts::TAU * 150.0 / sample_rate).exp();
        let fc_shelf = (18_000.0 - 500.0 * drive.max(1.0).log2()).clamp(6_000.0, 18_000.0);
        let alpha_shelf = 1.0 - (-std::f32::consts::TAU * fc_shelf / sample_rate).exp();
        let roll_amount = (0.10 + 0.05 * drive.max(1.0).log2()).clamp(0.10, 0.40);

        let process_channel =
            |x: f32, tone_state: &mut f32, warmth_state: &mut f32, shelf_state: &mut f32| -> f32 {
                let sat = match model {
                    1 => {
                        if x >= 0.0 {
                            1.0 - (-x * drive).clamp(-50.0, 0.0).exp()
                        } else {
                            -(1.0 - (x * drive * 0.75).clamp(-50.0, 0.0).exp()) * 1.3
                        }
                    }
                    2 => {
                        let v = (x * drive).clamp(-1.5, 1.5);
                        1.5 * v - 0.5 * v.powi(3)
                    }
                    3 => {
                        let v = x * drive;
                        let a = v.abs();
                        if a < 0.6 {
                            v
                        } else {
                            v.signum()
                                * (0.6 + 0.4 * (1.0 - (-(a - 0.6) / 0.4).clamp(-50.0, 0.0).exp()))
                        }
                    }
                    _ => {
                        *warmth_state =
                            flush(*warmth_state + alpha_warmth * (x * drive - *warmth_state));
                        let warmed = x * drive + 0.15 * *warmth_state;
                        let s = warmed / (1.0 + warmed.powi(2)).sqrt();
                        *shelf_state = flush(*shelf_state + alpha_shelf * (s - *shelf_state));
                        s * (1.0 - roll_amount) + *shelf_state * roll_amount
                    }
                };

                *tone_state = flush(*tone_state + alpha_tone * (sat - *tone_state));
                let hp = sat - *tone_state;
                let toned = *tone_state + hp * tone_gain;
                let wet = toned * output;
                x * (1.0 - mix) + wet * mix
            };

        (
            process_channel(
                l,
                &mut self.tone_l,
                &mut self.tape_warmth_l,
                &mut self.tape_shelf_l,
            ),
            process_channel(
                r,
                &mut self.tone_r,
                &mut self.tape_warmth_r,
                &mut self.tape_shelf_r,
            ),
        )
    }
}

/// Compressor: a feed-forward peak detector linked across both channels.
#[derive(Clone, Copy, Debug)]
/// A downward compressor with sidechain support.
pub struct Compressor {
    threshold: f32,
    slope: f32,
    attack: f32,
    release: f32,
    makeup: Smoothed,
    envelope: f32,
}

impl Compressor {
    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        self.threshold = param(effect, 0);
        self.slope = 1.0 - 1.0 / param(effect, 1).max(1.0);
        self.attack = ms_coefficient(param(effect, 2), sample_rate);
        self.release = ms_coefficient(param(effect, 3), sample_rate);
        self.makeup.set(param(effect, 4));
    }

    fn reset(&mut self) {
        self.makeup.snap();
        self.envelope = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, k: f32, sidechain_key: Option<(f32, f32)>) -> (f32, f32) {
        let (key_l, key_r) = sidechain_key.unwrap_or((l, r));
        let level = key_l.abs().max(key_r.abs());
        let coefficient = if level > self.envelope {
            self.attack
        } else {
            self.release
        };
        self.envelope = flush(level + (self.envelope - level) * coefficient);
        let db = 20.0 * self.envelope.max(1e-9).log10();
        let reduction = (db - self.threshold).max(0.0) * self.slope;
        let gain = db_to_gain(self.makeup.next(k) - reduction);
        (l * gain, r * gain)
    }
}

/// The sample `delay` frames behind `write` in a ring, linearly interpolated.
fn read_behind(buffer: &[f32], write: usize, delay: f32) -> f32 {
    let len = buffer.len();
    let whole = (delay as usize).min(len.saturating_sub(2));
    let frac = delay - whole as f32;
    let near = (write + len - whole) % len.max(1);
    let far = (write + len - whole - 1) % len.max(1);
    let a = buffer.get(near).copied().unwrap_or(0.0);
    let b = buffer.get(far).copied().unwrap_or(0.0);
    a + (b - a) * frac
}

/// Delay: a tempo-synced stereo or ping-pong echo with a gliding time.
pub struct Delay {
    left: Box<[f32]>,
    right: Box<[f32]>,
    write: usize,
    beats: f32,
    time: Smoothed,
    feedback: Smoothed,
    mix: Smoothed,
    ping_pong: Smoothed,
    glide: f32,
}

impl Delay {
    fn new(sample_rate: f32) -> Self {
        let len = (sample_rate * DELAY_SECONDS).ceil() as usize + 4;
        Self {
            left: vec![0.0; len].into_boxed_slice(),
            right: vec![0.0; len].into_boxed_slice(),
            write: 0,
            beats: 0.0,
            time: Smoothed::at(1.0),
            feedback: Smoothed::at(0.0),
            mix: Smoothed::at(0.0),
            ping_pong: Smoothed::at(0.0),
            glide: smoothing(GLIDE_SECONDS, sample_rate),
        }
    }

    fn configure(&mut self, effect: &Effect, frames_per_beat: f32) {
        self.beats = param(effect, 0);
        self.feedback.set(param(effect, 1));
        self.mix.set(param(effect, 2));
        self.ping_pong
            .set(if param(effect, 3) >= 0.5 { 1.0 } else { 0.0 });
        self.retime(frames_per_beat);
    }

    fn retime(&mut self, frames_per_beat: f32) {
        let longest = self.left.len().saturating_sub(2) as f32;
        self.time
            .set((self.beats * frames_per_beat).clamp(1.0, longest.max(1.0)));
    }

    fn longest_frames(&self) -> f32 {
        self.time.value.max(self.time.target)
    }

    fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.time.snap();
        self.feedback.snap();
        self.mix.snap();
        self.ping_pong.snap();
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let time = self.time.next(self.glide);
        let feedback = self.feedback.next(k);
        let mix = self.mix.next(k);
        let echo_l = read_behind(&self.left, self.write, time);
        let echo_r = read_behind(&self.right, self.write, time);
        let pp = self.ping_pong.next(k);
        let stereo_l = l + echo_l * feedback;
        let stereo_r = r + echo_r * feedback;
        let pong_l = 0.5 * (l + r) + echo_r * feedback;
        let pong_r = echo_l * feedback;
        if let Some(slot) = self.left.get_mut(self.write) {
            *slot = flush(stereo_l + (pong_l - stereo_l) * pp);
        }
        if let Some(slot) = self.right.get_mut(self.write) {
            *slot = flush(stereo_r + (pong_r - stereo_r) * pp);
        }
        self.write += 1;
        if self.write >= self.left.len() {
            self.write = 0;
        }
        (l + (echo_l - l) * mix, r + (echo_r - r) * mix)
    }
}

/// A Freeverb lowpass-feedback comb filter.
struct Comb {
    buffer: Box<[f32]>,
    index: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buffer: vec![0.0; len.max(1)].into_boxed_slice(),
            index: 0,
            store: 0.0,
        }
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.store = 0.0;
    }

    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let Some(slot) = self.buffer.get_mut(self.index) else {
            return 0.0;
        };
        let output = *slot;
        self.store = flush(output * (1.0 - damp) + self.store * damp);
        *slot = flush(input + self.store * feedback);
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

/// A Freeverb Schroeder allpass with a fixed feedback of one half.
struct Allpass {
    buffer: Box<[f32]>,
    index: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buffer: vec![0.0; len.max(1)].into_boxed_slice(),
            index: 0,
        }
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
    }

    fn process(&mut self, input: f32) -> f32 {
        let Some(slot) = self.buffer.get_mut(self.index) else {
            return input;
        };
        let stored = *slot;
        *slot = flush(input + stored * ALLPASS_FEEDBACK);
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        stored - input
    }
}

/// One channel of Freeverb: eight parallel combs into four series allpasses.
struct FreeverbChannel {
    combs: [Comb; 8],
    allpasses: [Allpass; 4],
}

impl FreeverbChannel {
    fn new(sample_rate: f32, spread: usize) -> Self {
        let scale = |len: usize| ((len + spread) as f32 * sample_rate / REFERENCE_RATE).round();
        Self {
            combs: COMB_TUNINGS.map(|len| Comb::new(scale(len) as usize)),
            allpasses: ALLPASS_TUNINGS.map(|len| Allpass::new(scale(len) as usize)),
        }
    }

    fn reset(&mut self) {
        self.combs.iter_mut().for_each(Comb::reset);
        self.allpasses.iter_mut().for_each(Allpass::reset);
    }

    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let wet: f32 = self
            .combs
            .iter_mut()
            .map(|comb| comb.process(input, feedback, damp))
            .sum();
        self.allpasses
            .iter_mut()
            .fold(wet, |signal, allpass| allpass.process(signal))
    }
}

/// Reverb: Freeverb with a stereo spread of 23 samples at 44.1 kHz.
///
/// Reference: https://ccrma.stanford.edu/~jos/pasp/Freeverb.html
/// Freeverb-style stereo reverberator.
pub struct Reverb {
    left: FreeverbChannel,
    right: FreeverbChannel,
    feedback: f32,
    damp: f32,
    mix: Smoothed,
    sample_rate: f32,
}

impl Reverb {
    fn new(sample_rate: f32) -> Self {
        Self {
            left: FreeverbChannel::new(sample_rate, 0),
            right: FreeverbChannel::new(sample_rate, STEREO_SPREAD),
            feedback: OFFSET_ROOM,
            damp: 0.0,
            mix: Smoothed::at(0.0),
            sample_rate,
        }
    }

    fn longest_frames(&self) -> f32 {
        self.sample_rate * 2.0
    }

    fn configure(&mut self, effect: &Effect) {
        self.feedback = OFFSET_ROOM + SCALE_ROOM * param(effect, 0);
        self.damp = SCALE_DAMP * param(effect, 1);
        self.mix.set(param(effect, 2));
    }

    fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
        self.mix.snap();
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let mix = self.mix.next(k);
        let input = (l + r) * FIXED_GAIN;
        let wet_l = self.left.process(input, self.feedback, self.damp);
        let wet_r = self.right.process(input, self.feedback, self.damp);
        let (dry, wet) = (1.0 - mix, mix * SCALE_WET);
        (l * dry + wet_l * wet, r * dry + wet_r * wet)
    }
}

/// Stereo chorus with quadrature LFO modulation.
pub struct Chorus {
    left: Box<[f32]>,
    right: Box<[f32]>,
    write: usize,
    sample_rate: f32,
    rate: f32,
    depth: Smoothed,
    delay_ms: Smoothed,
    mix: Smoothed,
    phase: f32,
}

impl Chorus {
    fn new(sample_rate: f32) -> Self {
        let len = (0.050 * sample_rate).ceil() as usize + 8;
        Self {
            left: vec![0.0; len].into_boxed_slice(),
            right: vec![0.0; len].into_boxed_slice(),
            write: 0,
            sample_rate,
            rate: 0.8,
            depth: Smoothed::at(0.5),
            delay_ms: Smoothed::at(12.0),
            mix: Smoothed::at(0.5),
            phase: 0.0,
        }
    }

    fn configure(&mut self, effect: &Effect, _sample_rate: f32) {
        self.rate = param(effect, 0);
        self.depth.set(param(effect, 1));
        self.delay_ms.set(param(effect, 2));
        self.mix.set(param(effect, 3));
    }

    fn reset(&mut self) {
        self.depth.snap();
        self.delay_ms.snap();
        self.mix.snap();
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.phase = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let depth = self.depth.next(k);
        let delay_ms = self.delay_ms.next(k);
        let mix = self.mix.next(k);
        self.phase += self.rate / self.sample_rate;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        let lfo_l = (self.phase * std::f32::consts::TAU).sin();
        let lfo_r = (self.phase * std::f32::consts::TAU + std::f32::consts::FRAC_PI_2).sin();
        let base_delay = delay_ms * 0.001 * self.sample_rate;
        let mod_depth = depth * base_delay.min(self.sample_rate * 0.010);
        let mod_l = (base_delay + mod_depth * lfo_l).clamp(1.0, (self.left.len() - 2) as f32);
        let mod_r = (base_delay + mod_depth * lfo_r).clamp(1.0, (self.right.len() - 2) as f32);
        let wet_l = read_behind(&self.left, self.write, mod_l);
        let wet_r = read_behind(&self.right, self.write, mod_r);
        self.left[self.write] = l;
        self.right[self.write] = r;
        self.write = (self.write + 1) % self.left.len();
        (l * (1.0 - mix) + wet_l * mix, r * (1.0 - mix) + wet_r * mix)
    }

    fn longest_frames(&self) -> f32 {
        self.sample_rate * 0.050
    }
}

/// Six-stage stereo phaser with swept allpass stages.
pub struct Phaser {
    stages_l: [(f32, f32); 6],
    stages_r: [(f32, f32); 6],
    fb_l: f32,
    fb_r: f32,
    sample_rate: f32,
    rate: f32,
    depth: Smoothed,
    feedback: Smoothed,
    mix: Smoothed,
    phase: f32,
}

impl Phaser {
    fn new(sample_rate: f32) -> Self {
        Self {
            stages_l: [(0.0, 0.0); 6],
            stages_r: [(0.0, 0.0); 6],
            fb_l: 0.0,
            fb_r: 0.0,
            sample_rate,
            rate: 0.5,
            depth: Smoothed::at(0.7),
            feedback: Smoothed::at(0.5),
            mix: Smoothed::at(0.5),
            phase: 0.0,
        }
    }

    fn configure(&mut self, effect: &Effect, _sample_rate: f32) {
        self.rate = param(effect, 0);
        self.depth.set(param(effect, 1));
        self.feedback.set(param(effect, 2));
        self.mix.set(param(effect, 3));
    }

    fn reset(&mut self) {
        self.depth.snap();
        self.feedback.snap();
        self.mix.snap();
        self.stages_l = [(0.0, 0.0); 6];
        self.stages_r = [(0.0, 0.0); 6];
        self.fb_l = 0.0;
        self.fb_r = 0.0;
        self.phase = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let depth = self.depth.next(k);
        let fb = self.feedback.next(k);
        let mix = self.mix.next(k);
        self.phase += self.rate / self.sample_rate;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        let lfo_l = 0.5 * (1.0 + (self.phase * std::f32::consts::TAU).sin());
        let lfo_r =
            0.5 * (1.0 + (self.phase * std::f32::consts::TAU + std::f32::consts::FRAC_PI_2).sin());
        let freq_l = 200.0 * 16.0f32.powf(depth * lfo_l);
        let freq_r = 200.0 * 16.0f32.powf(depth * lfo_r);
        let w_l = (std::f32::consts::PI * freq_l / self.sample_rate).tan();
        let a_l = ((w_l - 1.0) / (w_l + 1.0)).clamp(-0.999, 0.999);
        let w_r = (std::f32::consts::PI * freq_r / self.sample_rate).tan();
        let a_r = ((w_r - 1.0) / (w_r + 1.0)).clamp(-0.999, 0.999);

        let in_l = flush(l + self.fb_l * fb);
        let in_r = flush(r + self.fb_r * fb);

        let mut x_l = in_l;
        for (x1, y1) in &mut self.stages_l {
            let y = flush(-a_l * x_l + *x1 + a_l * *y1);
            *x1 = x_l;
            *y1 = y;
            x_l = y;
        }
        self.fb_l = x_l;

        let mut x_r = in_r;
        for (x1, y1) in &mut self.stages_r {
            let y = flush(-a_r * x_r + *x1 + a_r * *y1);
            *x1 = x_r;
            *y1 = y;
            x_r = y;
        }
        self.fb_r = x_r;

        (l * (1.0 - mix) + x_l * mix, r * (1.0 - mix) + x_r * mix)
    }

    fn longest_frames(&self) -> f32 {
        self.sample_rate * 0.200
    }
}

/// Tempo-synced auto pan and tremolo effect.
pub struct AutoPan {
    mode: f32,
    rate: f32,
    depth: Smoothed,
    phase: f32,
    frames_per_beat: f32,
}

impl AutoPan {
    fn new(sample_rate: f32) -> Self {
        Self {
            mode: 0.0,
            rate: 1.0,
            depth: Smoothed::at(0.5),
            phase: 0.0,
            frames_per_beat: sample_rate * 60.0 / DEFAULT_BPM,
        }
    }

    fn configure(&mut self, effect: &Effect, frames_per_beat: f32) {
        self.mode = param(effect, 0).round();
        self.rate = param(effect, 1).max(0.001);
        self.depth.set(param(effect, 2));
        self.frames_per_beat = frames_per_beat.max(1.0);
    }

    fn reset(&mut self) {
        self.depth.snap();
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let depth = self.depth.next(k);
        let period = (self.rate * self.frames_per_beat).max(1.0);
        self.phase += 1.0 / period;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        let lfo = (self.phase * std::f32::consts::TAU).sin();
        if self.mode >= 0.5 {
            let gain = 1.0 - depth * 0.5 * (1.0 + lfo);
            (l * gain, r * gain)
        } else {
            let pan = lfo * depth;
            let angle = (pan + 1.0) * (std::f32::consts::PI * 0.25);
            let gain_l = angle.cos() * std::f32::consts::SQRT_2;
            let gain_r = angle.sin() * std::f32::consts::SQRT_2;
            (l * gain_l, r * gain_r)
        }
    }
}

/// Bit reduction and sample rate reduction.
pub struct BitCrusher {
    bits: f32,
    downsample: f32,
    mix: Smoothed,
    counter: f32,
    held_l: f32,
    held_r: f32,
}

impl BitCrusher {
    fn new() -> Self {
        Self {
            bits: 8.0,
            downsample: 4.0,
            mix: Smoothed::at(1.0),
            counter: 0.0,
            held_l: 0.0,
            held_r: 0.0,
        }
    }

    fn configure(&mut self, effect: &Effect) {
        self.bits = param(effect, 0).clamp(2.0, 16.0);
        self.downsample = param(effect, 1).clamp(1.0, 32.0);
        self.mix.set(param(effect, 2));
    }

    fn reset(&mut self) {
        self.mix.snap();
        self.counter = 0.0;
        self.held_l = 0.0;
        self.held_r = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let mix = self.mix.next(k);
        self.counter += 1.0;
        if self.counter >= self.downsample {
            self.counter = 0.0;
            self.held_l = l;
            self.held_r = r;
        }
        let steps = 2.0f32.powf(self.bits - 1.0);
        let wet_l = (self.held_l * steps).round() / steps;
        let wet_r = (self.held_r * steps).round() / steps;
        (l * (1.0 - mix) + wet_l * mix, r * (1.0 - mix) + wet_r * mix)
    }
}

/// Gain, stereo width, channel routing, phase, bass mono and DC utility.
pub struct Utility {
    gain: Smoothed,
    width: Smoothed,
    pan: Smoothed,
    mode: u8,
    mono: bool,
    bass_mono: bool,
    bass_hp: Biquad,
    phase_l: bool,
    phase_r: bool,
    dc_filter: bool,
    dc_r: f32,
    dc_x_l: f32,
    dc_y_l: f32,
    dc_x_r: f32,
    dc_y_r: f32,
}

impl Utility {
    fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let mut bass_hp = Biquad::IDENTITY;
        bass_hp.target = rbj(Shape::HighPass, 120.0, SHELF_Q as f32, 0.0, sr);
        bass_hp.reset();
        Self {
            gain: Smoothed::at(1.0),
            width: Smoothed::at(1.0),
            pan: Smoothed::at(0.0),
            mode: 0,
            mono: false,
            bass_mono: false,
            bass_hp,
            phase_l: false,
            phase_r: false,
            dc_filter: false,
            dc_r: 1.0 - (std::f32::consts::TAU * 5.0 / sr).min(0.5),
            dc_x_l: 0.0,
            dc_y_l: 0.0,
            dc_x_r: 0.0,
            dc_y_r: 0.0,
        }
    }

    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        let sr = sample_rate.max(1.0);
        self.gain.set(db_to_gain(param(effect, 0)));
        self.width.set(param(effect, 1).clamp(0.0, 2.0));
        self.pan.set(param(effect, 2).clamp(-1.0, 1.0));
        self.mode = param(effect, 3).round().clamp(0.0, 4.0) as u8;
        let bass_freq = param(effect, 4).clamp(50.0, 500.0);
        self.bass_hp.target = rbj(Shape::HighPass, bass_freq, SHELF_Q as f32, 0.0, sr);
        self.mono = param(effect, 5) >= 0.5;
        self.bass_mono = param(effect, 6) >= 0.5;
        self.phase_l = param(effect, 7) >= 0.5;
        self.phase_r = param(effect, 8) >= 0.5;
        self.dc_filter = param(effect, 9) >= 0.5;
        self.dc_r = 1.0 - (std::f32::consts::TAU * 5.0 / sr).min(0.5);
    }

    fn reset(&mut self) {
        self.gain.snap();
        self.width.snap();
        self.pan.snap();
        self.bass_hp.reset();
        self.dc_x_l = 0.0;
        self.dc_y_l = 0.0;
        self.dc_x_r = 0.0;
        self.dc_y_r = 0.0;
    }

    fn apply_dc(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.dc_filter {
            return (l, r);
        }
        let yl = flush(l - self.dc_x_l + self.dc_r * self.dc_y_l);
        let yr = flush(r - self.dc_x_r + self.dc_r * self.dc_y_r);
        self.dc_x_l = l;
        self.dc_y_l = yl;
        self.dc_x_r = r;
        self.dc_y_r = yr;
        (yl, yr)
    }

    fn apply_stereo(&mut self, l: f32, r: f32, width: f32, k: f32) -> (f32, f32) {
        if self.mono || self.mode == 1 {
            let m = (l + r) * 0.5;
            return (m, m);
        }
        if self.mode == 2 || self.mode == 3 {
            return (l, r);
        }
        let mid = (l + r) * 0.5;
        let mut side = (l - r) * 0.5;
        if self.bass_mono {
            side = self.bass_hp.process(side, 0.0, k).0;
        }
        side *= width;
        (mid + side, mid - side)
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let width = self.width.next(k);
        let pan = self.pan.next(k);
        let gain = self.gain.next(k);
        let (l, r) = self.apply_dc(l, r);
        let l = if self.phase_l { -l } else { l };
        let r = if self.phase_r { -r } else { r };
        let (l, r) = match self.mode {
            1 => ((l + r) * 0.5, (l + r) * 0.5),
            2 => (l, 0.0),
            3 => (0.0, r),
            4 => (r, l),
            _ => (l, r),
        };
        let (ms_l, ms_r) = self.apply_stereo(l, r, width, k);
        let pan_l = if pan > 0.0 { 1.0 - pan } else { 1.0 };
        let pan_r = if pan < 0.0 { 1.0 + pan } else { 1.0 };
        (ms_l * pan_l * gain, ms_r * pan_r * gain)
    }
}

/// Peak limiter with ceiling and variable release.
pub struct Limiter {
    gain: Smoothed,
    ceiling_linear: f32,
    release_coeff: f32,
    envelope: f32,
}

impl Limiter {
    fn new(sample_rate: f32) -> Self {
        Self {
            gain: Smoothed::at(1.0),
            ceiling_linear: db_to_gain(-0.3),
            release_coeff: ms_coefficient(100.0, sample_rate),
            envelope: 0.0,
        }
    }

    fn configure(&mut self, effect: &Effect, sample_rate: f32) {
        self.gain.set(db_to_gain(param(effect, 0)));
        let ceiling_db = param(effect, 1).clamp(-12.0, 0.0);
        self.ceiling_linear = db_to_gain(ceiling_db);
        let release_ms = param(effect, 2).clamp(10.0, 1_000.0);
        self.release_coeff = ms_coefficient(release_ms, sample_rate);
    }

    fn reset(&mut self) {
        self.gain.snap();
        self.envelope = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let in_gain = self.gain.next(k);
        let in_l = l * in_gain;
        let in_r = r * in_gain;
        let peak = in_l.abs().max(in_r.abs());
        if peak > self.envelope {
            self.envelope = peak;
        } else {
            self.envelope = peak + (self.envelope - peak) * self.release_coeff;
        }
        let ceil = self.ceiling_linear;
        let gr = if self.envelope > ceil {
            ceil / self.envelope
        } else {
            1.0
        };
        let out_l = (in_l * gr).clamp(-ceil, ceil);
        let out_r = (in_r * gr).clamp(-ceil, ceil);
        (out_l, out_r)
    }
}

/// Stereo pitch shifter with formant control backed by Signalsmith Stretch.
pub struct PitchShifter {
    stretch: signalsmith_stretch::Stretch,
    in_buf: Box<[f32]>,
    out_buf: Box<[f32]>,
    dry_l: Box<[f32]>,
    dry_r: Box<[f32]>,
    dry_write: usize,
    dry_delay: usize,
    pos: usize,
    pitch: Smoothed,
    formant: Smoothed,
    preserve: bool,
    mix: Smoothed,
    wet_active: Smoothed,
    chunk_k: f32,
}

impl PitchShifter {
    fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let stretch = signalsmith_stretch::Stretch::preset_default(2, sr as u32);
        let dry_delay = stretch.input_latency() + stretch.output_latency() + PITCH_CHUNK_FRAMES;
        let dry_len = dry_delay + 4;
        Self {
            stretch,
            in_buf: vec![0.0; PITCH_CHUNK_FRAMES * 2].into_boxed_slice(),
            out_buf: vec![0.0; PITCH_CHUNK_FRAMES * 2].into_boxed_slice(),
            dry_l: vec![0.0; dry_len].into_boxed_slice(),
            dry_r: vec![0.0; dry_len].into_boxed_slice(),
            dry_write: 0,
            dry_delay,
            pos: 0,
            pitch: Smoothed::at(0.0),
            formant: Smoothed::at(0.0),
            preserve: true,
            mix: Smoothed::at(1.0),
            wet_active: Smoothed::at(0.0),
            chunk_k: smoothing(SMOOTH_SECONDS, sr / PITCH_CHUNK_FRAMES as f32),
        }
    }

    fn configure(&mut self, effect: &Effect) {
        let total_pitch = (param(effect, 0) + param(effect, 1) / 100.0).clamp(-24.5, 24.5);
        let formant = param(effect, 2).clamp(-12.0, 12.0);
        let preserve = param(effect, 3) >= 0.5;
        let mix = param(effect, 4);
        let active = if total_pitch.abs() > 1e-4 || formant.abs() > 1e-4 {
            1.0
        } else {
            0.0
        };
        self.pitch.set(total_pitch);
        self.formant.set(formant);
        self.preserve = preserve;
        self.mix.set(mix);
        self.wet_active.set(active);
    }

    fn reset(&mut self) {
        self.stretch.reset();
        self.in_buf.fill(0.0);
        self.out_buf.fill(0.0);
        self.dry_l.fill(0.0);
        self.dry_r.fill(0.0);
        self.dry_write = 0;
        self.pos = 0;
        self.pitch.snap();
        self.formant.snap();
        self.mix.snap();
        self.wet_active.snap();
    }

    fn longest_frames(&self) -> f32 {
        self.dry_delay as f32
    }

    /// Run the filled input chunk through the stretcher at the gliding settings.
    fn shift_chunk(&mut self) {
        let pitch = self.pitch.next_settling(self.chunk_k);
        let formant = self.formant.next_settling(self.chunk_k);
        self.stretch.set_transpose_factor_semitones(pitch, None);
        self.stretch
            .set_formant_factor_semitones(formant, self.preserve);
        self.stretch.process(&self.in_buf, &mut self.out_buf);
    }

    fn process(&mut self, l: f32, r: f32, k: f32) -> (f32, f32) {
        let len = self.dry_l.len();
        let read = (self.dry_write + len - self.dry_delay) % len;
        let delayed_l = self.dry_l[read];
        let delayed_r = self.dry_r[read];
        self.dry_l[self.dry_write] = l;
        self.dry_r[self.dry_write] = r;
        self.dry_write += 1;
        if self.dry_write >= len {
            self.dry_write = 0;
        }

        let base = self.pos * 2;
        let wet_l = flush(self.out_buf[base]);
        let wet_r = flush(self.out_buf[base + 1]);
        self.in_buf[base] = finite_or_zero(l);
        self.in_buf[base + 1] = finite_or_zero(r);
        self.pos += 1;

        if self.pos == PITCH_CHUNK_FRAMES {
            self.shift_chunk();
            self.pos = 0;
        }

        let eff_mix = self.mix.next(k) * self.wet_active.next(k);
        (
            delayed_l + (wet_l - delayed_l) * eff_mix,
            delayed_r + (wet_r - delayed_r) * eff_mix,
        )
    }
}

/// An allocated instance of one insert effect.
#[allow(clippy::large_enum_variant)]
pub enum EffectInstance {
    Eq(EqThree),
    EqEight(EqEight),
    Filter(Filter),
    Saturator(Saturator),
    Compressor(Compressor),
    Delay(Delay),
    Reverb(Reverb),
    Chorus(Chorus),
    Phaser(Phaser),
    AutoPan(AutoPan),
    BitCrusher(BitCrusher),
    Utility(Utility),
    Limiter(Limiter),
    PitchShifter(PitchShifter),
}

impl EffectInstance {
    /// Allocate an effect instance for `kind` at `sample_rate`.
    pub fn new(kind: EffectKind, sample_rate: f32) -> Self {
        match kind {
            EffectKind::Eq => Self::Eq(EqThree {
                bands: [Biquad::IDENTITY; 3],
            }),
            EffectKind::EqEight => Self::EqEight(EqEight {
                bands: [Biquad::IDENTITY; 8],
            }),
            EffectKind::Filter => Self::Filter(Filter {
                biquad: Biquad::IDENTITY,
            }),
            EffectKind::Saturator => Self::Saturator(Saturator::new(sample_rate)),
            EffectKind::Compressor => Self::Compressor(Compressor {
                threshold: 0.0,
                slope: 0.0,
                attack: 0.0,
                release: 0.0,
                makeup: Smoothed::at(0.0),
                envelope: 0.0,
            }),
            EffectKind::Delay => Self::Delay(Delay::new(sample_rate)),
            EffectKind::Reverb => Self::Reverb(Reverb::new(sample_rate)),
            EffectKind::Chorus => Self::Chorus(Chorus::new(sample_rate)),
            EffectKind::Phaser => Self::Phaser(Phaser::new(sample_rate)),
            EffectKind::AutoPan => Self::AutoPan(AutoPan::new(sample_rate)),
            EffectKind::BitCrusher => Self::BitCrusher(BitCrusher::new()),
            EffectKind::Utility => Self::Utility(Utility::new(sample_rate)),
            EffectKind::Limiter => Self::Limiter(Limiter::new(sample_rate)),
            EffectKind::PitchShifter => Self::PitchShifter(PitchShifter::new(sample_rate)),
        }
    }

    /// The kind of effect this instance represents.
    pub fn kind(&self) -> EffectKind {
        match self {
            Self::Eq(_) => EffectKind::Eq,
            Self::EqEight(_) => EffectKind::EqEight,
            Self::Filter(_) => EffectKind::Filter,
            Self::Saturator(_) => EffectKind::Saturator,
            Self::Compressor(_) => EffectKind::Compressor,
            Self::Delay(_) => EffectKind::Delay,
            Self::Reverb(_) => EffectKind::Reverb,
            Self::Chorus(_) => EffectKind::Chorus,
            Self::Phaser(_) => EffectKind::Phaser,
            Self::AutoPan(_) => EffectKind::AutoPan,
            Self::BitCrusher(_) => EffectKind::BitCrusher,
            Self::Utility(_) => EffectKind::Utility,
            Self::Limiter(_) => EffectKind::Limiter,
            Self::PitchShifter(_) => EffectKind::PitchShifter,
        }
    }

    /// Configure parameters from `effect`.
    pub fn configure(&mut self, effect: &Effect, sample_rate: f32, frames_per_beat: f32) {
        match self {
            Self::Eq(e) => e.configure(effect, sample_rate),
            Self::EqEight(e) => e.configure(effect, sample_rate),
            Self::Filter(f) => f.configure(effect, sample_rate),
            Self::Saturator(s) => s.configure(effect, sample_rate),
            Self::Compressor(c) => c.configure(effect, sample_rate),
            Self::Delay(d) => d.configure(effect, frames_per_beat),
            Self::Reverb(r) => r.configure(effect),
            Self::Chorus(ch) => ch.configure(effect, sample_rate),
            Self::Phaser(p) => p.configure(effect, sample_rate),
            Self::AutoPan(ap) => ap.configure(effect, frames_per_beat),
            Self::BitCrusher(bc) => bc.configure(effect),
            Self::Utility(u) => u.configure(effect, sample_rate),
            Self::Limiter(lim) => lim.configure(effect, sample_rate),
            Self::PitchShifter(ps) => ps.configure(effect),
        }
    }

    /// Reset internal filter state.
    pub fn reset(&mut self) {
        match self {
            Self::Eq(e) => e.reset(),
            Self::EqEight(e) => e.reset(),
            Self::Filter(f) => f.reset(),
            Self::Saturator(s) => s.reset(),
            Self::Compressor(c) => c.reset(),
            Self::Delay(d) => d.reset(),
            Self::Reverb(r) => r.reset(),
            Self::Chorus(ch) => ch.reset(),
            Self::Phaser(p) => p.reset(),
            Self::AutoPan(ap) => ap.reset(),
            Self::BitCrusher(bc) => bc.reset(),
            Self::Utility(u) => u.reset(),
            Self::Limiter(lim) => lim.reset(),
            Self::PitchShifter(ps) => ps.reset(),
        }
    }

    /// Process one stereo sample.
    pub fn process(
        &mut self,
        l: f32,
        r: f32,
        k: f32,
        sidechain_key: Option<(f32, f32)>,
    ) -> (f32, f32) {
        match self {
            Self::Eq(e) => e.process(l, r, k),
            Self::EqEight(e) => e.process(l, r, k),
            Self::Filter(f) => f.process(l, r, k),
            Self::Saturator(s) => s.process(l, r, k),
            Self::Compressor(c) => c.process(l, r, k, sidechain_key),
            Self::Delay(d) => d.process(l, r, k),
            Self::Reverb(r_fx) => r_fx.process(l, r, k),
            Self::Chorus(ch) => ch.process(l, r, k),
            Self::Phaser(p) => p.process(l, r, k),
            Self::AutoPan(ap) => ap.process(l, r, k),
            Self::BitCrusher(bc) => bc.process(l, r, k),
            Self::Utility(u) => u.process(l, r, k),
            Self::Limiter(lim) => lim.process(l, r, k),
            Self::PitchShifter(ps) => ps.process(l, r, k),
        }
    }

    /// Longest echo duration in frames for ringing check.
    pub fn longest_frames(&self) -> f32 {
        match self {
            Self::Delay(d) => d.longest_frames(),
            Self::Reverb(r) => r.longest_frames(),
            Self::Chorus(ch) => ch.longest_frames(),
            Self::Phaser(p) => p.longest_frames(),
            Self::PitchShifter(ps) => ps.longest_frames(),
            _ => 0.0,
        }
    }

    /// Whether this effect can have a tail.
    pub fn has_tail(&self) -> bool {
        self.kind().has_tail()
    }
}

/// A new effect instance handed to the audio thread.
pub struct EffectHandoff {
    pub track: u8,
    pub id: u32,
    pub instance: Box<EffectInstance>,
}

/// Capacity of the effect handoff and return ring buffers.
pub const EFFECT_RING_CAPACITY: usize = (MAX_TRACKS + 1) * crate::models::effect::MAX_EFFECTS;

/// One populated slot in a track's insert chain.
pub struct EffectSlot {
    pub id: u32,
    pub effect: Effect,
    pub instance: Box<EffectInstance>,
    pub automated: bool,
}

/// One track's insert chain: up to [`MAX_EFFECTS`] running instances.
pub struct TrackEffects {
    sample_rate: f32,
    frames_per_beat: f32,
    smooth: f32,
    slots: [Option<EffectSlot>; MAX_EFFECTS],
    len: usize,
    incoming: [Option<EffectHandoff>; MAX_EFFECTS],
    quiet: u32,
    hold: u32,
}

impl TrackEffects {
    /// Construct empty track effects for `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        Self {
            sample_rate,
            frames_per_beat: sample_rate * 60.0 / DEFAULT_BPM,
            smooth: smoothing(SMOOTH_SECONDS, sample_rate),
            slots: std::array::from_fn(|_| None),
            len: 0,
            incoming: std::array::from_fn(|_| None),
            quiet: 0,
            hold: 0,
        }
    }

    /// Receive an allocated effect from the control thread into incoming staging.
    pub fn receive_handoff(
        &mut self,
        handoff: EffectHandoff,
        return_producer: Option<&mut Producer<Box<EffectInstance>>>,
    ) {
        for slot in &mut self.incoming {
            if slot.is_none() {
                *slot = Some(handoff);
                return;
            }
        }
        if let Some(prod) = return_producer
            && let Err(rtrb::PushError::Full(inst)) = prod.push(handoff.instance)
        {
            std::mem::forget(inst);
        }
    }

    /// Replace the chain with a new description.
    pub fn set_chain(&mut self, chain: &EffectChain) {
        self.set_chain_with_return(chain, None);
    }

    /// Replace the chain with a new description, pairing existing or incoming
    /// instances by id and returning removed instances to the return ring.
    pub fn set_chain_with_return(
        &mut self,
        chain: &EffectChain,
        mut return_producer: Option<&mut Producer<Box<EffectInstance>>>,
    ) {
        let count = (chain.len as usize).min(MAX_EFFECTS);
        let mut new_slots: [Option<EffectSlot>; MAX_EFFECTS] = std::array::from_fn(|_| None);

        for (i, effect) in chain.slots[..count].iter().enumerate() {
            let mut is_new = false;
            let mut found: Option<Box<EffectInstance>> = None;
            for old_slot in self.slots.iter_mut() {
                if let Some(slot) = old_slot
                    && slot.id == effect.id
                    && slot.instance.kind() == effect.kind
                {
                    found = Some(old_slot.take().unwrap().instance);
                    break;
                }
            }
            if found.is_none() {
                for inc in self.incoming.iter_mut() {
                    if let Some(h) = inc
                        && h.id == effect.id
                        && h.instance.kind() == effect.kind
                    {
                        found = Some(inc.take().unwrap().instance);
                        is_new = true;
                        break;
                    }
                }
            }
            if found.is_none() && return_producer.is_none() {
                let mut inst = Box::new(EffectInstance::new(effect.kind, self.sample_rate));
                inst.configure(effect, self.sample_rate, self.frames_per_beat);
                is_new = true;
                found = Some(inst);
            }
            if let Some(mut inst) = found {
                inst.configure(effect, self.sample_rate, self.frames_per_beat);
                if is_new {
                    inst.reset();
                }
                new_slots[i] = Some(EffectSlot {
                    id: effect.id,
                    effect: *effect,
                    instance: inst,
                    automated: false,
                });
            }
        }

        for old_slot in self.slots.iter_mut() {
            if let Some(slot) = old_slot.take()
                && let Some(ref mut prod) = return_producer
                && let Err(rtrb::PushError::Full(inst)) = prod.push(slot.instance)
            {
                std::mem::forget(inst);
            }
        }
        for inc in self.incoming.iter_mut() {
            if let Some(h) = inc.take()
                && let Some(ref mut prod) = return_producer
                && let Err(rtrb::PushError::Full(inst)) = prod.push(h.instance)
            {
                std::mem::forget(inst);
            }
        }

        self.slots = new_slots;
        self.len = count;
        self.update_hold();
    }

    /// Set the tempo the delay time follows, in beats per minute.
    pub fn set_tempo(&mut self, bpm: f32) {
        if !bpm.is_finite() || bpm <= 0.0 {
            return;
        }
        self.frames_per_beat = self.sample_rate * 60.0 / bpm;
        for slot in self.slots[..self.len].iter_mut().flatten() {
            slot.instance
                .configure(&slot.effect, self.sample_rate, self.frames_per_beat);
        }
        self.update_hold();
    }

    /// Apply active `EffectParam` automation lanes at `beat` without mutating
    /// each slot's static base parameters. Restores static values once a lane
    /// is disabled, emptied, or removed.
    pub fn apply_automation(&mut self, automation: Option<&MirroredAutomation>, beat: f32) {
        for (effect_index, slot_opt) in self.slots[..self.len].iter_mut().enumerate() {
            let Some(slot) = slot_opt else {
                continue;
            };
            let (effective, modulated) =
                automated_effect(slot.effect, effect_index, automation, beat);
            if modulated || slot.automated {
                slot.instance
                    .configure(&effective, self.sample_rate, self.frames_per_beat);
                slot.automated = modulated;
            }
        }
    }

    /// Run one stereo frame through the enabled effects, in chain order.
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        self.process_with_sidechain(l, r, &[(0.0, 0.0); MAX_TRACKS], 0, 1)
    }

    /// Run one stereo frame on the master bus with all tracks available as sidechain sources.
    pub fn process_master(
        &mut self,
        l: f32,
        r: f32,
        last_frame_outputs: &[(f32, f32); MAX_TRACKS],
        track_count: usize,
    ) -> (f32, f32) {
        self.process_with_sidechain(l, r, last_frame_outputs, usize::MAX, track_count)
    }

    /// Run one stereo frame through the enabled effects, resolving sidechains
    /// against [`last_frame_outputs`].
    pub fn process_with_sidechain(
        &mut self,
        l: f32,
        r: f32,
        last_frame_outputs: &[(f32, f32); MAX_TRACKS],
        own_track: usize,
        track_count: usize,
    ) -> (f32, f32) {
        let k = self.smooth;
        let mut out = (l, r);
        for slot in self.slots[..self.len].iter_mut().flatten() {
            if !slot.effect.enabled {
                continue;
            }
            let key = if slot.effect.kind.takes_sidechain() {
                slot.effect.sidechain.and_then(|src| {
                    let s = src as usize;
                    if s != own_track && s < track_count {
                        Some(last_frame_outputs[s])
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            out = slot.instance.process(out.0, out.1, k, key);
        }
        let level = out.0.abs().max(out.1.abs()).max(l.abs()).max(r.abs());
        self.quiet = if level > SILENCE {
            0
        } else {
            self.quiet.saturating_add(1)
        };
        out
    }

    /// Whether a delay or reverb tail may still be audible.
    pub fn is_ringing(&self) -> bool {
        self.quiet < self.hold
    }

    /// Size the silence that ends a tail. Delays in series add up, so the hold
    /// covers their sum.
    fn update_hold(&mut self) {
        let mut echo = 0.0f32;
        let mut any_tail = false;
        for slot in self.slots[..self.len].iter().flatten() {
            if slot.effect.enabled && slot.instance.has_tail() {
                any_tail = true;
                echo += slot.instance.longest_frames();
            }
        }
        self.hold = if any_tail {
            (self.sample_rate * TAIL_HOLD_SECONDS + echo) as u32
        } else {
            0
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::MAX_PARAMS;

    const SR: f32 = 44_100.0;

    fn effect(kind: EffectKind, params: &[f32]) -> Effect {
        let mut effect = Effect::new(kind);
        for (slot, value) in effect.params.iter_mut().zip(params) {
            *slot = *value;
        }
        effect
    }

    fn with(effects: &[Effect]) -> TrackEffects {
        let mut fx = TrackEffects::new(SR);
        fx.set_chain(&EffectChain::from_effects(effects));
        fx
    }

    fn sine(freq: f32, frame: usize) -> f32 {
        (std::f32::consts::TAU * freq * frame as f32 / SR).sin()
    }

    fn gain_at(fx: &mut TrackEffects, freq: f32, amplitude: f32) -> f32 {
        let frames = SR as usize;
        let mut sum = 0.0f32;
        for frame in 0..frames {
            let x = amplitude * sine(freq, frame);
            let (l, _) = fx.process(x, x);
            if frame >= frames / 2 {
                sum += l * l;
            }
        }
        let rms = (sum / (frames / 2) as f32).sqrt();
        rms / (amplitude * std::f32::consts::FRAC_1_SQRT_2)
    }

    #[test]
    fn a_low_pass_attenuates_a_high_sine() {
        let mut fx = with(&[effect(EffectKind::Filter, &[0.0, 500.0, 0.2])]);
        assert!(gain_at(&mut fx, 8_000.0, 0.5) < 0.05);
    }

    #[test]
    fn a_high_pass_attenuates_a_low_sine() {
        let mut fx = with(&[effect(EffectKind::Filter, &[1.0, 2_000.0, 0.2])]);
        assert!(gain_at(&mut fx, 100.0, 0.5) < 0.05);
    }

    #[test]
    fn a_band_pass_keeps_its_centre_and_cuts_the_sides() {
        let band = [effect(EffectKind::Filter, &[2.0, 1_000.0, 0.5])];
        assert!(gain_at(&mut with(&band), 1_000.0, 0.5) > 0.9);
        assert!(gain_at(&mut with(&band), 50.0, 0.5) < 0.1);
        assert!(gain_at(&mut with(&band), 15_000.0, 0.5) < 0.1);
    }

    #[test]
    fn a_cutoff_past_nyquist_stays_stable() {
        let mut fx = with(&[effect(EffectKind::Filter, &[0.0, 1.0e9, 1.0])]);
        let gain = gain_at(&mut fx, 440.0, 0.5);
        assert!(gain.is_finite() && gain < 2.0, "{gain}");
    }

    #[test]
    fn an_eq_low_boost_lifts_a_low_sine() {
        let mut fx = with(&[effect(EffectKind::Eq, &[12.0, 0.0, 0.0, 250.0, 2_500.0])]);
        let gain = gain_at(&mut fx, 60.0, 0.1);
        assert!(gain > 3.0, "+12 dB is about 4x, got {gain}");
    }

    #[test]
    fn a_flat_eq_leaves_a_sine_alone() {
        let mut fx = with(&[Effect::new(EffectKind::Eq)]);
        assert!((gain_at(&mut fx, 1_000.0, 0.5) - 1.0).abs() < 0.01);
    }

    #[test]
    fn the_saturator_bounds_its_output() {
        let mut fx = with(&[effect(EffectKind::Saturator, &[36.0, 0.0, 1.0])]);
        for frame in 0..4_410 {
            let x = 8.0 * sine(220.0, frame);
            let (l, r) = fx.process(x, x);
            assert!(l.abs() <= 1.0 && r.abs() <= 1.0, "{l} {r}");
        }
    }

    #[test]
    fn all_saturation_models_process_finite_across_inputs() {
        for model in 0..4 {
            for &tone in &[-12.0, 0.0, 12.0] {
                let mut fx = with(&[effect(
                    EffectKind::Saturator,
                    &[18.0, 0.0, 1.0, model as f32, tone],
                )]);
                for &input in &[
                    0.0, 1e-6, -1e-6, 0.5, -0.5, 1.0, -1.0, 10.0, -10.0, 100.0, -100.0,
                ] {
                    let (l, r) = fx.process(input, input);
                    assert!(
                        l.is_finite(),
                        "model {model} output l not finite for {input}"
                    );
                    assert!(
                        r.is_finite(),
                        "model {model} output r not finite for {input}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_compressor_lowers_a_loud_peak() {
        let mut fx = with(&[effect(
            EffectKind::Compressor,
            &[-30.0, 10.0, 1.0, 100.0, 0.0],
        )]);
        let mut peak = 0.0f32;
        for frame in 0..SR as usize {
            let (l, _) = fx.process(sine(1_000.0, frame), sine(1_000.0, frame));
            if frame > SR as usize / 2 {
                peak = peak.max(l.abs());
            }
        }
        assert!(peak < 0.2, "{peak}");
    }

    #[test]
    fn the_delay_echoes_one_time_value_later() {
        let mut fx = TrackEffects::new(SR);
        fx.set_tempo(90.0);
        fx.set_chain(&EffectChain::from_effects(&[effect(
            EffectKind::Delay,
            &[0.5, 0.0, 1.0],
        )]));
        let expected = (0.5 * SR * 60.0 / 90.0) as usize;
        let mut first = None;
        for frame in 0..2 * expected {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            let (l, _) = fx.process(x, x);
            if first.is_none() && l.abs() > 0.5 {
                first = Some(frame);
            }
        }
        assert_eq!(first, Some(expected));
    }

    #[test]
    fn the_delay_ping_pongs_to_the_right() {
        let mut fx = with(&[effect(EffectKind::Delay, &[0.5, 0.5, 1.0, 1.0])]);
        let step = (0.5 * SR * 60.0 / DEFAULT_BPM) as usize;
        let mut right = vec![0.0f32; 3 * step];
        for (frame, out) in right.iter_mut().enumerate() {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            *out = fx.process(x, x).1;
        }
        assert_eq!(right[step], 0.0, "the first echo is on the left");
        assert!(right[2 * step] > 0.4, "the second echo is on the right");
    }

    #[test]
    fn the_delay_defaults_to_classic_stereo_without_panning() {
        let mut centered = with(&[effect(EffectKind::Delay, &[0.5, 0.5, 1.0])]);
        let step = (0.5 * SR * 60.0 / DEFAULT_BPM) as usize;
        let mut out_centered = vec![(0.0f32, 0.0f32); 3 * step];
        for (frame, slot) in out_centered.iter_mut().enumerate() {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            *slot = centered.process(x, x);
        }
        assert!((out_centered[step].0 - 1.0).abs() < 1e-4);
        assert_eq!(out_centered[step].0, out_centered[step].1);
        assert!((out_centered[2 * step].0 - 0.5).abs() < 1e-3);
        assert_eq!(out_centered[2 * step].0, out_centered[2 * step].1);

        let mut left_only = with(&[effect(EffectKind::Delay, &[0.5, 0.5, 1.0])]);
        let mut out_left = vec![(0.0f32, 0.0f32); 3 * step];
        for (frame, slot) in out_left.iter_mut().enumerate() {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            *slot = left_only.process(x, 0.0);
        }
        assert!((out_left[step].0 - 1.0).abs() < 1e-4);
        assert!((out_left[2 * step].0 - 0.5).abs() < 1e-3);
        assert!(out_left.iter().all(|(_, r)| *r == 0.0));
    }

    #[test]
    fn re_adding_the_delay_starts_from_silence() {
        let delay = effect(EffectKind::Delay, &[0.5, 0.9, 1.0]);
        let mut fx = with(&[delay]);
        for frame in 0..1_000 {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            fx.process(x, x);
        }
        fx.set_chain(&EffectChain::EMPTY);
        fx.set_chain(&EffectChain::from_effects(&[delay]));
        let loudest = (0..SR as usize)
            .map(|_| fx.process(0.0, 0.0).0.abs())
            .fold(0.0, f32::max);
        assert_eq!(loudest, 0.0);
    }

    #[test]
    fn the_reverb_rings_after_an_impulse_then_falls_silent() {
        let mut fx = with(&[Effect::new(EffectKind::Reverb)]);
        let mut tail = 0.0f32;
        for frame in 0..SR as usize / 2 {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            let (l, r) = fx.process(x, x);
            if frame > 2_000 {
                tail = tail.max(l.abs().max(r.abs()));
            }
        }
        assert!(tail > 1e-3, "{tail}");
        assert!(fx.is_ringing());
        for _ in 0..20 * SR as usize {
            fx.process(0.0, 0.0);
        }
        assert!(!fx.is_ringing());
    }

    #[test]
    fn disabled_effects_pass_audio_through_bit_exact() {
        let effects = EffectKind::ALL.map(|kind| Effect {
            enabled: false,
            ..Effect::new(kind)
        });
        let mut fx = with(&effects);
        for frame in 0..4_096 {
            let (l, r) = (0.7 * sine(333.0, frame), -0.3 * sine(71.0, frame));
            assert_eq!(fx.process(l, r), (l, r));
        }
        assert!(!fx.is_ringing());
    }

    #[test]
    fn an_empty_chain_is_bit_exact_and_never_rings() {
        let mut fx = TrackEffects::new(SR);
        for frame in 0..1_024 {
            let x = sine(440.0, frame);
            assert_eq!(fx.process(x, x), (x, x));
        }
        assert!(!fx.is_ringing());
    }

    #[test]
    fn every_effect_on_stays_finite_under_garbage_params() {
        let effects = EffectKind::ALL.map(|kind| Effect {
            kind,
            enabled: true,
            params: [f32::NAN; MAX_PARAMS],
            ..Effect::new(kind)
        });
        let mut fx = with(&effects);
        for frame in 0..SR as usize {
            let x = sine(440.0, frame);
            let (l, r) = fx.process(x, x);
            assert!(l.is_finite() && r.is_finite());
        }
    }

    #[test]
    fn two_delays_on_one_track_both_run() {
        let mut d1 = effect(EffectKind::Delay, &[0.25, 0.0, 1.0]);
        d1.id = 1;
        let mut d2 = effect(EffectKind::Delay, &[0.50, 0.0, 1.0]);
        d2.id = 2;
        let mut fx = with(&[d1, d2]);
        let mut echoes = Vec::new();
        for frame in 0..SR as usize {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            let (l, _) = fx.process(x, x);
            if l.abs() > 0.05 {
                echoes.push(frame);
            }
        }
        assert!(echoes.len() >= 2);
    }

    #[test]
    fn a_reorder_keeps_a_reverb_tail() {
        let mut rev = Effect::new(EffectKind::Reverb);
        rev.id = 1;
        rev.params[0] = 0.9;
        rev.params[2] = 1.0;
        let mut sat = Effect::new(EffectKind::Saturator);
        sat.id = 2;
        let mut fx = with(&[rev, sat]);
        for frame in 0..1_000 {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            fx.process(x, x);
        }
        assert!(fx.is_ringing());
        fx.set_chain(&EffectChain::from_effects(&[sat, rev]));
        assert!(fx.is_ringing());
        let mut tail = 0.0f32;
        for _ in 0..2_000 {
            let (l, r) = fx.process(0.0, 0.0);
            tail = tail.max(l.abs().max(r.abs()));
        }
        assert!(tail > 1e-4);
    }

    #[test]
    fn removal_returns_the_box_to_the_control_side() {
        let mut fx = TrackEffects::new(SR);
        let (mut return_prod, mut return_cons) = rtrb::RingBuffer::<Box<EffectInstance>>::new(16);
        let mut del = Effect::new(EffectKind::Delay);
        del.id = 10;
        let inst = Box::new(EffectInstance::new(EffectKind::Delay, SR));
        fx.receive_handoff(
            EffectHandoff {
                track: 0,
                id: 10,
                instance: inst,
            },
            Some(&mut return_prod),
        );
        fx.set_chain_with_return(&EffectChain::from_effects(&[del]), Some(&mut return_prod));
        assert_eq!(return_cons.slots(), 0);
        fx.set_chain_with_return(&EffectChain::EMPTY, Some(&mut return_prod));
        assert_eq!(return_cons.slots(), 1);
        let returned = return_cons.pop().expect("returned instance");
        assert_eq!(returned.kind(), EffectKind::Delay);
    }

    #[test]
    fn chorus_modulates_stereo_and_has_tail() {
        let ch = effect(EffectKind::Chorus, &[1.0, 1.0, 15.0, 1.0, 0.0]);
        let mut fx = with(&[ch]);
        let mut different_channels = false;
        for frame in 0..4_000 {
            let x = sine(440.0, frame);
            let (l, r) = fx.process(x, x);
            if (l - r).abs() > 0.05 {
                different_channels = true;
            }
        }
        assert!(different_channels);
        assert!(fx.is_ringing());
    }

    #[test]
    fn phaser_sweeps_spectrum_and_has_tail() {
        let ph = effect(EffectKind::Phaser, &[1.0, 1.0, 0.8, 1.0, 0.0]);
        let mut fx = with(&[ph]);
        let mut peak = 0.0f32;
        for frame in 0..2_000 {
            let x = if frame == 0 { 1.0 } else { 0.0 };
            let (l, r) = fx.process(x, x);
            if frame > 10 {
                peak = peak.max(l.abs().max(r.abs()));
            }
        }
        assert!(peak > 1e-4);
        assert!(fx.is_ringing());
    }

    #[test]
    fn auto_pan_pans_and_tremolos() {
        let pan = effect(EffectKind::AutoPan, &[0.0, 1.0, 1.0, 0.0, 0.0]);
        let mut fx = with(&[pan]);
        let mut had_left_bias = false;
        let mut had_right_bias = false;
        for _ in 0..44_100 {
            let (l, r) = fx.process(0.5, 0.5);
            if l > 0.6 && r < 0.2 {
                had_left_bias = true;
            }
            if r > 0.6 && l < 0.2 {
                had_right_bias = true;
            }
        }
        assert!(had_left_bias && had_right_bias);

        let trem = effect(EffectKind::AutoPan, &[1.0, 1.0, 1.0, 0.0, 0.0]);
        let mut fx_trem = with(&[trem]);
        let mut min_gain = 1.0f32;
        let mut max_gain = 0.0f32;
        for _ in 0..44_100 {
            let (l, _) = fx_trem.process(1.0, 1.0);
            min_gain = min_gain.min(l);
            max_gain = max_gain.max(l);
        }
        assert!(min_gain < 0.1 && max_gain > 0.9);
    }

    #[test]
    fn bit_crusher_downsamples_and_quantizes() {
        let bc = effect(EffectKind::BitCrusher, &[4.0, 8.0, 1.0, 0.0, 0.0]);
        let mut fx = with(&[bc]);
        let mut prev = (0.0, 0.0);
        let mut held_count = 0;
        for frame in 0..100 {
            let x = frame as f32 * 0.01;
            let curr = fx.process(x, x);
            if curr == prev {
                held_count += 1;
            }
            prev = curr;
        }
        assert!(held_count > 50);
    }

    #[test]
    fn utility_controls_gain_width_and_pan() {
        let mono = effect(EffectKind::Utility, &[0.0, 0.0, 0.0, 0.0, 0.0]);
        let mut fx = with(&[mono]);
        let (l, r) = fx.process(1.0, -1.0);
        assert!((l - r).abs() < 1e-4);
        assert!(l.abs() < 1e-4);

        let boost = effect(EffectKind::Utility, &[6.0, 1.0, 0.0, 0.0, 0.0]);
        let mut fx_boost = with(&[boost]);
        let (l, _) = fx_boost.process(0.5, 0.5);
        assert!((l - 1.0).abs() < 0.05);

        let pan = effect(EffectKind::Utility, &[0.0, 1.0, -1.0, 0.0, 0.0]);
        let mut fx_pan = with(&[pan]);
        let (l, r) = fx_pan.process(0.5, 0.5);
        assert!((l - 0.5).abs() < 1e-4);
        assert!(r.abs() < 1e-4);
    }

    #[test]
    fn utility_left_right_and_swap_channel_modes() {
        let mut left = with(&[effect(EffectKind::Utility, &[0.0, 2.0, 0.0, 2.0, 120.0])]);
        let (l, r) = left.process(0.5, 0.2);
        assert!((l - 0.5).abs() < 1e-4 && r.abs() < 1e-4, "{l} {r}");

        let mut right = with(&[effect(EffectKind::Utility, &[0.0, 2.0, 0.0, 3.0, 120.0])]);
        let (l, r) = right.process(0.5, 0.2);
        assert!(l.abs() < 1e-4 && (r - 0.2).abs() < 1e-4, "{l} {r}");

        let mut swap = with(&[effect(EffectKind::Utility, &[0.0, 1.0, 0.0, 4.0, 120.0])]);
        let (l, r) = swap.process(0.7, -0.3);
        assert!(
            (l - (-0.3)).abs() < 1e-4 && (r - 0.7).abs() < 1e-4,
            "{l} {r}"
        );
    }

    #[test]
    fn utility_mono_mode_and_toggle() {
        let mut fx_mode = with(&[effect(EffectKind::Utility, &[0.0, 1.0, 0.0, 1.0, 120.0])]);
        let (l, r) = fx_mode.process(1.0, 0.0);
        assert!((l - 0.5).abs() < 1e-4 && (r - 0.5).abs() < 1e-4);

        let mut fx_toggle = with(&[effect(
            EffectKind::Utility,
            &[0.0, 2.0, 0.0, 0.0, 120.0, 1.0],
        )]);
        let (l, r) = fx_toggle.process(0.8, -0.2);
        assert!((l - 0.3).abs() < 1e-4 && (r - 0.3).abs() < 1e-4, "{l} {r}");
    }

    #[test]
    fn utility_bass_mono_crossover() {
        let side_diff_at = |freq: f32| {
            let mut fx = with(&[effect(
                EffectKind::Utility,
                &[0.0, 1.0, 0.0, 0.0, 200.0, 0.0, 1.0],
            )]);
            let mut diff = 0.0f32;
            for frame in 0..SR as usize {
                let x = sine(freq, frame);
                let (l, r) = fx.process(x, -x);
                if frame >= SR as usize / 2 {
                    diff += (l - r).abs();
                }
            }
            diff / (SR * 0.5)
        };
        assert!(side_diff_at(40.0) < 0.15, "low side should be mono");
        assert!(side_diff_at(2_000.0) > 1.0, "high side should stay wide");
    }

    #[test]
    fn utility_width_scales_the_side_signal_and_mono_ignores_it() {
        let mut unchanged = with(&[effect(EffectKind::Utility, &[0.0, 1.0, 0.0, 0.0, 120.0])]);
        let (l, r) = unchanged.process(0.5, 0.1);
        assert!((l - 0.5).abs() < 1e-4 && (r - 0.1).abs() < 1e-4, "{l} {r}");

        let mut wide = with(&[effect(EffectKind::Utility, &[0.0, 2.0, 0.0, 0.0, 120.0])]);
        let (l, r) = wide.process(0.5, 0.1);
        assert!((l - 0.7).abs() < 1e-4, "{l}");
        assert!((r - (-0.1)).abs() < 1e-4, "{r}");

        let mut narrow = with(&[effect(EffectKind::Utility, &[0.0, 0.0, 0.0, 0.0, 120.0])]);
        let (l, r) = narrow.process(0.8, -0.2);
        assert!((l - r).abs() < 1e-6);

        let mut mono = with(&[effect(
            EffectKind::Utility,
            &[0.0, 2.0, 0.0, 1.0, 120.0, 0.0, 1.0],
        )]);
        for frame in 0..SR as usize {
            let x = sine(220.0, frame);
            let (l, r) = mono.process(x, -0.3 * x);
            assert!((l - r).abs() < 1e-5);
        }
    }

    #[test]
    fn utility_phase_invert_and_dc_offset_filter() {
        let mut inv_l = with(&[effect(
            EffectKind::Utility,
            &[0.0, 1.0, 0.0, 0.0, 120.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        )]);
        let (l, r) = inv_l.process(0.4, 0.4);
        assert!((l - (-0.4)).abs() < 1e-5 && (r - 0.4).abs() < 1e-5);

        let mut inv_r = with(&[effect(
            EffectKind::Utility,
            &[0.0, 1.0, 0.0, 0.0, 120.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        )]);
        let (l, r) = inv_r.process(0.4, 0.4);
        assert!((l - 0.4).abs() < 1e-5 && (r - (-0.4)).abs() < 1e-5);

        let mut cancel = with(&[effect(
            EffectKind::Utility,
            &[0.0, 1.0, 0.0, 0.0, 120.0, 1.0, 0.0, 1.0, 0.0, 0.0],
        )]);
        let (l, r) = cancel.process(0.5, 0.5);
        assert!(l.abs() < 1e-5 && r.abs() < 1e-5);

        let mut dc = with(&[effect(
            EffectKind::Utility,
            &[0.0, 1.0, 0.0, 0.0, 120.0, 0.0, 0.0, 0.0, 0.0, 1.0],
        )]);
        let mut last = (1.0f32, 1.0f32);
        for _ in 0..(SR as usize * 2) {
            last = dc.process(0.5, -0.5);
        }
        assert!(last.0.abs() < 1e-3 && last.1.abs() < 1e-3, "{last:?}");
    }

    #[test]
    fn eq_eight_filters_bands() {
        let mut low_cut_params = [0.0; MAX_PARAMS];
        low_cut_params[0] = 500.0;
        low_cut_params[1] = 0.0;
        low_cut_params[2] = 0.71;
        low_cut_params[3] = 0.0;
        for i in 1..8 {
            low_cut_params[i * 4] = 1_000.0;
            low_cut_params[i * 4 + 1] = 0.0;
            low_cut_params[i * 4 + 2] = 1.0;
            low_cut_params[i * 4 + 3] = 2.0;
        }
        let mut fx_cut = with(&[effect(EffectKind::EqEight, &low_cut_params)]);
        assert!(gain_at(&mut fx_cut, 50.0, 0.5) < 0.05);

        let mut bell_params = [0.0; MAX_PARAMS];
        for i in 0..8 {
            bell_params[i * 4] = 1_000.0;
            bell_params[i * 4 + 1] = 0.0;
            bell_params[i * 4 + 2] = 1.0;
            bell_params[i * 4 + 3] = 2.0;
        }
        bell_params[2 * 4] = 1_000.0;
        bell_params[2 * 4 + 1] = 12.0;
        bell_params[2 * 4 + 2] = 2.0;
        bell_params[2 * 4 + 3] = 2.0;
        let mut fx_bell = with(&[effect(EffectKind::EqEight, &bell_params)]);
        let boosted = gain_at(&mut fx_bell, 1_000.0, 0.1);
        assert!(boosted > 2.5);

        let mut notch_params = [0.0; MAX_PARAMS];
        for i in 0..8 {
            notch_params[i * 4] = 1_000.0;
            notch_params[i * 4 + 1] = 0.0;
            notch_params[i * 4 + 2] = 1.0;
            notch_params[i * 4 + 3] = 2.0;
        }
        notch_params[3 * 4] = 1_000.0;
        notch_params[3 * 4 + 1] = 0.0;
        notch_params[3 * 4 + 2] = 5.0;
        notch_params[3 * 4 + 3] = 5.0;
        let mut fx_notch = with(&[effect(EffectKind::EqEight, &notch_params)]);
        let notched = gain_at(&mut fx_notch, 1_000.0, 0.5);
        assert!(notched < 0.1);
    }

    #[test]
    fn limiter_clamps_to_ceiling_and_never_exceeds() {
        let lim = effect(EffectKind::Limiter, &[12.0, -3.0, 50.0, 0.0, 0.0]);
        let mut fx = with(&[lim]);
        let ceil = 10f32.powf(-3.0 / 20.0);
        for frame in 0..4_410 {
            let x = 3.0 * sine(200.0, frame);
            let (l, r) = fx.process(x, x);
            assert!(l.abs() <= ceil + 1e-5, "{l} > {ceil}");
            assert!(r.abs() <= ceil + 1e-5, "{r} > {ceil}");
        }
    }

    fn estimate_frequency(samples: &[f32]) -> f32 {
        let mut crossings = 0usize;
        for pair in samples.windows(2) {
            if pair[0] <= 0.0 && pair[1] > 0.0 {
                crossings += 1;
            }
        }
        crossings as f32 * SR / samples.len() as f32
    }

    fn rms(samples: &[f32]) -> f32 {
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn pitch_shifter_shifts_octave_up_without_speeding_up() {
        let shifter = effect(EffectKind::PitchShifter, &[12.0, 0.0, 0.0, 0.0, 1.0]);
        let mut fx = with(&[shifter]);
        let total = (SR * 1.5) as usize;
        let mut out = Vec::with_capacity(total);
        for frame in 0..total {
            let x = 0.5 * sine(440.0, frame);
            let (l, r) = fx.process(x, x);
            assert!(l.is_finite() && r.is_finite());
            out.push(l);
        }
        let steady = &out[(SR * 0.4) as usize..];
        let freq = estimate_frequency(steady);
        assert!((freq - 880.0).abs() < 35.0, "expected ~880 Hz, got {freq}");
        let early_rms = rms(&out[(SR * 0.4) as usize..(SR * 0.8) as usize]);
        let late_rms = rms(&out[(SR * 1.0) as usize..(SR * 1.4) as usize]);
        assert!(early_rms > 0.1, "early_rms={early_rms}");
        assert!(
            (late_rms - early_rms).abs() < early_rms * 0.35,
            "early={early_rms} late={late_rms}"
        );
    }

    #[test]
    fn pitch_shifter_shifts_octave_down_without_slowing_down() {
        let shifter = effect(EffectKind::PitchShifter, &[-12.0, 0.0, 0.0, 0.0, 1.0]);
        let mut fx = with(&[shifter]);
        let total = (SR * 1.5) as usize;
        let mut out = Vec::with_capacity(total);
        for frame in 0..total {
            let x = 0.5 * sine(440.0, frame);
            let (l, r) = fx.process(x, x);
            assert!(l.is_finite() && r.is_finite());
            out.push(l);
        }
        let steady = &out[(SR * 0.4) as usize..];
        let freq = estimate_frequency(steady);
        assert!((freq - 220.0).abs() < 15.0, "expected ~220 Hz, got {freq}");
    }

    fn pitch_latency(fx: &TrackEffects) -> usize {
        match fx.slots[0].as_ref().unwrap().instance.as_ref() {
            EffectInstance::PitchShifter(ps) => ps.dry_delay,
            _ => unreachable!(),
        }
    }

    #[test]
    fn a_neutral_pitch_shifter_only_delays_by_its_latency() {
        let mut fx = with(&[Effect::new(EffectKind::PitchShifter)]);
        let delay = pitch_latency(&fx);
        let mut impulse_at = None;
        for frame in 0..(delay + 512) {
            let x = if frame == 0 { 0.8 } else { 0.0 };
            let (l, r) = fx.process(x, x);
            assert!(l.is_finite() && r.is_finite());
            if impulse_at.is_none() && l.abs() > 0.5 {
                impulse_at = Some(frame);
            }
        }
        assert_eq!(impulse_at, Some(delay));
    }

    #[test]
    fn a_half_mixed_neutral_pitch_shifter_gives_one_peak() {
        let mut fx = with(&[effect(EffectKind::PitchShifter, &[0.0, 0.0, 0.0, 1.0, 0.5])]);
        let delay = pitch_latency(&fx);
        let mut peaks = Vec::new();
        for frame in 0..(delay * 2 + 512) {
            let x = if frame == 0 { 0.8 } else { 0.0 };
            let (l, _) = fx.process(x, x);
            if l.abs() > 0.1 {
                peaks.push(frame);
            }
        }
        assert_eq!(peaks, vec![delay]);
    }

    #[test]
    fn pitch_shifter_survives_non_finite_params() {
        let mut fx = with(&[effect(EffectKind::PitchShifter, &[f32::NAN; MAX_PARAMS])]);
        for frame in 0..2_048 {
            let x = sine(440.0, frame);
            let (l, r) = fx.process(x, x);
            assert!(l.is_finite() && r.is_finite());
        }
    }

    #[test]
    fn pitch_shifter_recovers_from_a_non_finite_sample() {
        let mut fx = with(&[effect(EffectKind::PitchShifter, &[12.0, 0.0, 3.0])]);
        let mut late = Vec::new();
        for frame in 0..SR as usize {
            let x = if frame == 9_000 {
                f32::NAN
            } else {
                0.5 * sine(440.0, frame)
            };
            let (l, _) = fx.process(x, x);
            if frame > SR as usize / 2 {
                late.push(l);
            }
        }
        assert!(rms(&late) > 0.05, "rms {}", rms(&late));
    }

    #[test]
    fn pitch_shifter_shifts_an_octave_at_96_khz() {
        let rate = 96_000.0f32;
        let mut fx = TrackEffects::new(rate);
        fx.set_chain(&EffectChain::from_effects(&[effect(
            EffectKind::PitchShifter,
            &[12.0, 0.0, 0.0, 0.0, 1.0],
        )]));
        let out: Vec<f32> = (0..rate as usize)
            .map(|frame| {
                let x = 0.5 * sine(440.0 * SR / rate, frame);
                fx.process(x, x).0
            })
            .collect();
        let steady = &out[rate as usize / 2..];
        let freq = estimate_frequency(steady) * rate / SR;
        assert!((freq - 880.0).abs() < 35.0, "expected ~880 Hz, got {freq}");
        assert!(rms(steady) > 0.1);
    }

    #[test]
    fn pitch_shifters_in_series_ring_until_the_sound_emerges() {
        let mut chain = [Effect::new(EffectKind::PitchShifter); 3];
        for (id, shifter) in (1..).zip(&mut chain) {
            shifter.id = id;
        }
        let mut fx = with(&chain);
        let delay = pitch_latency(&fx) * chain.len();
        fx.process(0.8, 0.8);
        for frame in 1..delay {
            fx.process(0.0, 0.0);
            assert!(fx.is_ringing(), "the tail was cut at frame {frame}");
        }
        assert!(fx.process(0.0, 0.0).0 > 0.5);
    }

    fn rich(frame: usize) -> f32 {
        0.25 * (sine(310.0, frame) + sine(773.0, frame) + sine(1_931.0, frame) + sine(97.0, frame))
    }

    #[test]
    fn pitch_shifter_wet_path_is_aligned_with_the_dry_path() {
        let total = SR as usize * 2;
        let run = |params: &[f32]| {
            let mut fx = with(&[effect(EffectKind::PitchShifter, params)]);
            (0..total)
                .map(|frame| {
                    let x = rich(frame);
                    fx.process(x, x).0
                })
                .collect::<Vec<f32>>()
        };
        let dry = run(&[0.0, 0.0, 0.0, 1.0, 1.0]);
        let wet = run(&[0.0, 0.2, 0.0, 1.0, 1.0]);
        let region = SR as usize..SR as usize + 8_192;
        let corr = |lag: isize| -> f32 {
            region
                .clone()
                .map(|i| dry[i] * wet[(i as isize + lag) as usize])
                .sum()
        };
        let best = (-256isize..=256)
            .max_by(|a, b| corr(*a).total_cmp(&corr(*b)))
            .unwrap_or(0);
        assert!(best.abs() <= 64, "wet is {best} frames off the dry path");
    }

    #[test]
    fn pitch_shifter_keeps_the_stereo_channels_apart() {
        let mut fx = with(&[effect(
            EffectKind::PitchShifter,
            &[12.0, 0.0, 0.0, 0.0, 1.0],
        )]);
        let total = SR as usize;
        let mut left = Vec::with_capacity(total);
        let mut right = Vec::with_capacity(total);
        for frame in 0..total {
            let (l, r) = fx.process(0.5 * sine(440.0, frame), 0.0);
            left.push(l);
            right.push(r);
        }
        let from = SR as usize / 2;
        assert!(rms(&left[from..]) > 0.05);
        assert!(rms(&right[from..]) < rms(&left[from..]) * 0.05);
    }

    #[test]
    fn pitch_shifter_formant_and_preserve_stay_finite() {
        for preserve in [0.0, 1.0] {
            let mut fx = with(&[effect(
                EffectKind::PitchShifter,
                &[5.0, 10.0, 6.0, preserve, 1.0],
            )]);
            let mut energy = 0.0f32;
            for frame in 0..SR as usize {
                let (l, r) = fx.process(rich(frame), rich(frame));
                assert!(l.is_finite() && r.is_finite());
                if frame > SR as usize / 2 {
                    energy += l * l;
                }
            }
            assert!(energy > 1.0, "preserve={preserve} energy={energy}");
        }
    }

    #[test]
    fn delay_toggling_ping_pong_stays_continuous() {
        let mut fx = with(&[effect(EffectKind::Delay, &[0.5, 0.5, 1.0, 0.0])]);
        let toggled = effect(EffectKind::Delay, &[0.5, 0.5, 1.0, 1.0]);
        let at_a_peak = SR as usize / 2 + 50;
        let mut prev = (0.0f32, 0.0f32);
        let mut worst = 0.0f32;
        for frame in 0..SR as usize {
            if frame == at_a_peak {
                fx.set_chain(&EffectChain::from_effects(&[toggled]));
            }
            let x = 0.5 * sine(220.0, frame);
            let out = fx.process(x, x);
            worst = worst
                .max((out.0 - prev.0).abs())
                .max((out.1 - prev.1).abs());
            prev = out;
        }
        assert!(worst < 0.05, "worst step {worst}");
    }
}
