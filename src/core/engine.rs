//! The control-side audio engine.
//!
//! [`AudioEngine`] owns the backend and a lock-free producer into the audio
//! thread. Every mutation is expressed as an [`RtCommand`]; the audio thread
//! owns the authoritative synthesis state and publishes a [`SharedState`]
//! snapshot back for the UI to read.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Result;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::core::audio::{
    AudioBackend, BackendPreference, LIVE_INPUT_RING_CAPACITY, LiveInputStream, NullBackend,
    RenderFn, SharedState, select_backend, select_backend_for_device,
};
use crate::core::effects::{EFFECT_RING_CAPACITY, EffectHandoff, EffectInstance};
use crate::core::render::{
    MirroredAutomation, MirroredBlock, MirroredNote, RenderCore, RtCommand,
};
use crate::core::sample::{
    NO_SLOT, SAMPLE_RETURN_CAPACITY, SAMPLE_RING_CAPACITY, SampleMsg, SampleTable,
};
use crate::core::{DEFAULT_SAMPLE_RATE, MAX_TRACKS, RT_COMMAND_CAPACITY};
use crate::models::{AutomationLane, EffectChain, Song};

/// Everything the audio thread owns: the render core, the command consumer and
/// the shared snapshot it publishes. The sample ring's consumer lives inside the
/// render core, which drains it into the sample slots.
struct AudioThread {
    core: RenderCore,
    consumer: Consumer<RtCommand>,
    shared: Arc<SharedState>,
    master_level: Arc<AtomicU32>,
    master_metrics: Arc<[AtomicU32; 7]>,
}

impl AudioThread {
    /// Fill `out`, taking in anything the control thread has sent first.
    ///
    /// Samples are drained before commands, so a load pushed a moment ago is
    /// audible in this callback and a block can trigger it in the same one.
    fn process(&mut self, out: &mut [f32]) {
        self.core.drain_samples();
        self.core.drain_effects();
        self.core.drain_live_input();
        while let Ok(command) = self.consumer.pop() {
            self.core.apply(command);
        }
        let peaks = self.core.process(out);
        self.master_level
            .store(self.core.master_level().to_bits(), Ordering::Relaxed);
        let m = self.core.master_metrics();
        self.master_metrics[0].store(m.level_l.to_bits(), Ordering::Relaxed);
        self.master_metrics[1].store(m.level_r.to_bits(), Ordering::Relaxed);
        self.master_metrics[2].store(m.peak_l.to_bits(), Ordering::Relaxed);
        self.master_metrics[3].store(m.peak_r.to_bits(), Ordering::Relaxed);
        self.master_metrics[4].store(m.rms_l.to_bits(), Ordering::Relaxed);
        self.master_metrics[5].store(m.rms_r.to_bits(), Ordering::Relaxed);
        self.master_metrics[6].store(m.correlation.to_bits(), Ordering::Relaxed);
        self.shared.publish(
            self.core.position_frames(),
            self.core.is_playing(),
            self.core.is_looping(),
            self.core.count_in_frames(),
            &peaks,
        );
    }
}

struct EffectControl {
    producer: Producer<EffectHandoff>,
    return_consumer: Consumer<Box<EffectInstance>>,
    last_chains: Box<[EffectChain]>,
    last_master_chain: EffectChain,
}

/// Handle to the running audio thread.
pub struct AudioEngine {
    backend: Box<dyn AudioBackend>,
    producer: Mutex<Producer<RtCommand>>,
    retired: Mutex<Vec<Arc<[MirroredBlock]>>>,
    retired_notes: Mutex<Vec<Arc<[MirroredNote]>>>,
    retired_automation: Mutex<Vec<Arc<MirroredAutomation>>>,
    sample_producer: Option<Producer<SampleMsg>>,
    sample_returns: Option<Consumer<Box<SampleTable>>>,
    effects: Mutex<EffectControl>,
    live_input: Option<LiveInputStream>,
    live_input_handoff: Producer<Consumer<f32>>,
    live_input_returns: Consumer<Consumer<f32>>,
    shared: Arc<SharedState>,
    master_level: Arc<AtomicU32>,
    master_metrics: Arc<[AtomicU32; 7]>,
    sample_rate: u32,
    backend_name: &'static str,
    stream_port: Option<u16>,
    note: String,
}

impl AudioEngine {
    /// Start audio for `song`, selecting the best available backend.
    pub fn start(song: &Song) -> Result<Self> {
        Self::start_preferred(song, BackendPreference::Auto)
    }

    /// Start audio for `song`, streaming raw PCM over loopback TCP.
    ///
    /// Pair with an SSH port forward to hear the session on your local machine.
    pub fn start_streaming(song: &Song, port: u16) -> Result<Self> {
        Self::start_preferred(song, BackendPreference::Stream { port })
    }

    /// Start audio for `song` with an explicit backend preference.
    pub fn start_preferred(song: &Song, preference: BackendPreference) -> Result<Self> {
        let choice = select_backend(preference);
        Self::start_with(song, choice.backend, choice.sample_rate, choice.note)
    }

    /// Start audio for `song` using a specific output device name (or default when `None`).
    pub fn start_with_device(song: &Song, output_device: Option<&str>) -> Result<Self> {
        let choice = select_backend_for_device(BackendPreference::Auto, output_device);
        Self::start_with(song, choice.backend, choice.sample_rate, choice.note)
    }

    /// Start with the engine clock running but no audio output.
    pub fn start_silent(song: &Song) -> Result<Self> {
        Self::start_with(
            song,
            Box::new(NullBackend::new(DEFAULT_SAMPLE_RATE)),
            DEFAULT_SAMPLE_RATE,
            "silent engine (no device)".into(),
        )
    }

    pub(crate) fn start_with(
        song: &Song,
        mut backend: Box<dyn AudioBackend>,
        sample_rate: u32,
        note: String,
    ) -> Result<Self> {
        let shared = Arc::new(SharedState::new(sample_rate));
        let (producer, consumer) = RingBuffer::<RtCommand>::new(RT_COMMAND_CAPACITY);
        let (sample_producer, sample_consumer) = RingBuffer::<SampleMsg>::new(SAMPLE_RING_CAPACITY);
        let (sample_return_producer, sample_return_consumer) =
            RingBuffer::<Box<SampleTable>>::new(SAMPLE_RETURN_CAPACITY);
        let (effect_producer, effect_consumer) =
            RingBuffer::<EffectHandoff>::new(EFFECT_RING_CAPACITY);
        let (return_producer, return_consumer) =
            RingBuffer::<Box<EffectInstance>>::new(EFFECT_RING_CAPACITY);
        let (live_input_handoff, live_input_handoff_consumer) = RingBuffer::<Consumer<f32>>::new(4);
        let (live_input_return_producer, live_input_returns) = RingBuffer::<Consumer<f32>>::new(4);

        let mut core = RenderCore::new(song, sample_rate);
        core.set_sample_ring(sample_consumer, sample_return_producer);
        core.set_effect_rings(effect_consumer, return_producer);
        core.set_live_input_rings(live_input_handoff_consumer, live_input_return_producer);
        core.set_scope(shared.clone());
        let master_level = Arc::new(AtomicU32::new(0));
        let master_metrics = Arc::new([
            AtomicU32::new(0),
            AtomicU32::new(0),
            AtomicU32::new(0),
            AtomicU32::new(0),
            AtomicU32::new(0),
            AtomicU32::new(0),
            AtomicU32::new(1.0f32.to_bits()),
        ]);
        let mut thread = AudioThread {
            core,
            consumer,
            shared: shared.clone(),
            master_level: master_level.clone(),
            master_metrics: master_metrics.clone(),
        };
        let render: RenderFn = Box::new(move |out: &mut [f32]| thread.process(out));
        backend.start(render)?;

        let mut last_chains = vec![EffectChain::EMPTY; MAX_TRACKS].into_boxed_slice();
        for (i, track) in song.tracks.iter().take(MAX_TRACKS).enumerate() {
            let mut chain = EffectChain::from_effects(&track.effects);
            for (idx, slot) in chain.slots[..chain.len as usize].iter_mut().enumerate() {
                if slot.id == 0 {
                    slot.id = (idx as u32 + 1) | 0x8000_0000;
                }
            }
            last_chains[i] = chain;
        }

        let mut last_master_chain = EffectChain::from_effects(&song.master_effects);
        for (idx, slot) in last_master_chain.slots[..last_master_chain.len as usize]
            .iter_mut()
            .enumerate()
        {
            if slot.id == 0 {
                slot.id = (idx as u32 + 1) | 0x8000_0000;
            }
        }

        Ok(Self {
            backend_name: backend.name(),
            stream_port: backend.stream_port(),
            backend,
            producer: Mutex::new(producer),
            retired: Mutex::new(Vec::new()),
            retired_notes: Mutex::new(Vec::new()),
            retired_automation: Mutex::new(Vec::new()),
            sample_producer: Some(sample_producer),
            sample_returns: Some(sample_return_consumer),
            effects: Mutex::new(EffectControl {
                producer: effect_producer,
                return_consumer,
                last_chains,
                last_master_chain,
            }),
            live_input: None,
            live_input_handoff,
            live_input_returns,
            shared,
            master_level,
            master_metrics,
            sample_rate,
            note,
        })
    }

    /// Sample rate the engine is running at.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Name of the backend in use (`"cpal"`, `"ffplay"` or `"silent"`).
    pub fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    /// Human-readable explanation of the backend choice.
    pub fn note(&self) -> &str {
        &self.note
    }

    /// Port being streamed on, when the streaming backend is active.
    pub fn stream_port(&self) -> Option<u16> {
        self.stream_port
    }

    /// The state snapshot published by the audio thread.
    pub fn shared(&self) -> &Arc<SharedState> {
        &self.shared
    }

    /// Push a command to the audio thread. Returns `false` if the queue is full
    /// (the caller should then [`AudioEngine::resync`]).
    /// Replace one track's insert chain. The control side owns building each
    /// effect's state, so a new effect costs the audio thread no allocation.
    pub fn set_effects(&self, track: usize, chain: &EffectChain) -> bool {
        if track >= MAX_TRACKS {
            return false;
        }
        self.collect_garbage();
        let mut effects = match self.effects.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };

        let mut assigned_chain = *chain;
        for (i, effect) in assigned_chain.slots[..assigned_chain.len as usize]
            .iter_mut()
            .enumerate()
        {
            if effect.id == 0 {
                effect.id = (i as u32 + 1) | 0x8000_0000;
            }
        }

        let old_chain = effects.last_chains[track];
        for effect in assigned_chain.effects() {
            let exists = old_chain
                .effects()
                .iter()
                .any(|old| old.id == effect.id && old.kind == effect.kind);
            if !exists {
                let mut inst = Box::new(EffectInstance::new(effect.kind, self.sample_rate as f32));
                inst.configure(
                    effect,
                    self.sample_rate as f32,
                    self.sample_rate as f32 * 60.0 / 120.0,
                );
                let handoff = EffectHandoff {
                    track: track as u8,
                    id: effect.id,
                    instance: inst,
                };
                if effects.producer.push(handoff).is_err() {
                    return false;
                }
            }
        }

        if !self.send_internal(RtCommand::SetEffects {
            track: track as u8,
            chain: assigned_chain,
        }) {
            return false;
        }

        effects.last_chains[track] = assigned_chain;
        drop(effects);
        self.collect_garbage();
        true
    }

    /// Replace the master bus insert chain. The control side owns building each
    /// effect's state, so a new effect costs the audio thread no allocation.
    pub fn set_master_effects(&self, chain: &EffectChain) -> bool {
        self.collect_garbage();
        let mut effects = match self.effects.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };

        let mut assigned_chain = *chain;
        for (i, effect) in assigned_chain.slots[..assigned_chain.len as usize]
            .iter_mut()
            .enumerate()
        {
            if effect.id == 0 {
                effect.id = (i as u32 + 1) | 0x8000_0000;
            }
        }

        let old_chain = effects.last_master_chain;
        for effect in assigned_chain.effects() {
            let exists = old_chain
                .effects()
                .iter()
                .any(|old| old.id == effect.id && old.kind == effect.kind);
            if !exists {
                let mut inst = Box::new(EffectInstance::new(effect.kind, self.sample_rate as f32));
                inst.configure(
                    effect,
                    self.sample_rate as f32,
                    self.sample_rate as f32 * 60.0 / 120.0,
                );
                let handoff = EffectHandoff {
                    track: 255,
                    id: effect.id,
                    instance: inst,
                };
                if effects.producer.push(handoff).is_err() {
                    return false;
                }
            }
        }

        if !self.send_internal(RtCommand::SetMasterEffects {
            chain: assigned_chain,
        }) {
            return false;
        }

        effects.last_master_chain = assigned_chain;
        drop(effects);
        self.collect_garbage();
        true
    }

    /// Set the master volume level.
    pub fn set_master_volume(&self, volume: f32) -> bool {
        self.send_internal(RtCommand::SetMasterVolume { volume })
    }

    /// Current smoothed master level.
    pub fn master_level(&self) -> f32 {
        f32::from_bits(self.master_level.load(Ordering::Relaxed))
    }

    /// Read stereo master bus peak, RMS, and phase correlation metrics.
    pub fn master_metrics(&self) -> crate::core::synth::MasterMetrics {
        crate::core::synth::MasterMetrics {
            level_l: f32::from_bits(self.master_metrics[0].load(Ordering::Relaxed)),
            level_r: f32::from_bits(self.master_metrics[1].load(Ordering::Relaxed)),
            peak_l: f32::from_bits(self.master_metrics[2].load(Ordering::Relaxed)),
            peak_r: f32::from_bits(self.master_metrics[3].load(Ordering::Relaxed)),
            rms_l: f32::from_bits(self.master_metrics[4].load(Ordering::Relaxed)),
            rms_r: f32::from_bits(self.master_metrics[5].load(Ordering::Relaxed)),
            correlation: f32::from_bits(self.master_metrics[6].load(Ordering::Relaxed)),
        }
    }

    /// Start or stop the low-latency live audio input stream for monitored tracks.
    pub fn set_live_input(&mut self, active: bool, device: Option<&str>) -> Result<()> {
        while let Ok(old) = self.live_input_returns.pop() {
            drop(old);
        }
        self.live_input = None;
        if !active {
            return Ok(());
        }
        let (producer, consumer) = RingBuffer::<f32>::new(LIVE_INPUT_RING_CAPACITY);
        let stream = LiveInputStream::open(device, producer)?;
        let _ = self.live_input_handoff.push(consumer);
        self.live_input = Some(stream);
        Ok(())
    }

    /// Free any effect instances returned by the audio thread.
    pub fn collect_garbage(&self) {
        if let Ok(mut effects) = self.effects.lock() {
            while let Ok(instance) = effects.return_consumer.pop() {
                drop(instance);
            }
        }
        if let Ok(mut retired) = self.retired_automation.lock() {
            retired.retain(|held| Arc::strong_count(held) > 1);
        }
    }

    fn send_internal(&self, command: RtCommand) -> bool {
        match self.producer.lock() {
            Ok(mut producer) => producer.push(command).is_ok(),
            Err(_) => false,
        }
    }

    pub fn send(&self, command: RtCommand) -> bool {
        self.collect_garbage();
        self.send_internal(command)
    }

    /// Take the sample ring's producer, once.
    ///
    /// Returns `None` from then on. Pushing [`SampleMsg`]s into it is how decoded
    /// frames reach the audio thread without it ever allocating; the control side
    /// owns the producer for the life of the session, and dropping it tells the
    /// audio thread the ring is closed.
    pub fn take_sample_producer(&mut self) -> Option<Producer<SampleMsg>> {
        self.sample_producer.take()
    }

    /// Take the consumer of tables the audio thread replaced after a
    /// [`SampleMsg::Grow`], once. The control side drops what it pops, so the
    /// audio thread never frees a table.
    pub fn take_sample_returns(&mut self) -> Option<Consumer<Box<SampleTable>>> {
        self.sample_returns.take()
    }

    /// Replace one track's block mirror on the audio thread. Returns `false` if
    /// the command queue is full.
    ///
    /// The engine keeps a clone of each mirror until the audio thread has let go
    /// of it, so the audio thread never frees one.
    pub fn set_blocks(&self, track: usize, blocks: Vec<MirroredBlock>) -> bool {
        let blocks: Arc<[MirroredBlock]> = blocks.into();
        match self.retired.lock() {
            Ok(mut retired) => {
                retired.retain(|held| Arc::strong_count(held) > 1);
                retired.push(blocks.clone());
            }
            Err(_) => return false,
        }
        self.send(RtCommand::SetBlocks {
            track: track as u8,
            blocks,
        })
    }

    /// Replace one track's note mirror on the audio thread. Returns `false` if
    /// the command queue is full. Kept alive like [`AudioEngine::set_blocks`].
    pub fn set_notes(&self, track: usize, notes: Vec<MirroredNote>) -> bool {
        let notes: Arc<[MirroredNote]> = notes.into();
        match self.retired_notes.lock() {
            Ok(mut retired) => {
                retired.retain(|held| Arc::strong_count(held) > 1);
                retired.push(notes.clone());
            }
            Err(_) => return false,
        }
        self.send(RtCommand::SetNotes {
            track: track as u8,
            notes,
        })
    }

    /// Replace one track's automation mirror on the audio thread. Returns `false`
    /// if the command queue is full. Kept alive like [`AudioEngine::set_blocks`].
    pub fn set_automation(&self, track: usize, lanes: &[AutomationLane]) -> bool {
        let automation = Arc::new(MirroredAutomation::from_lanes(lanes));
        match self.retired_automation.lock() {
            Ok(mut retired) => {
                retired.retain(|held| Arc::strong_count(held) > 1);
                retired.push(automation.clone());
            }
            Err(_) => return false,
        }
        self.send(RtCommand::SetAutomation {
            track: track as u8,
            automation,
        })
    }

    pub fn delete_track(&self, track: usize) -> bool {
        if track >= MAX_TRACKS {
            return false;
        }
        if let Ok(mut effects) = self.effects.lock() {
            for i in track..(MAX_TRACKS - 1) {
                effects.last_chains[i] = effects.last_chains[i + 1];
            }
            effects.last_chains[MAX_TRACKS - 1] = EffectChain::EMPTY;
        }
        self.send(RtCommand::DeleteTrack { track: track as u8 })
    }

    pub fn move_track(&self, from: usize, to: usize) -> bool {
        if from >= MAX_TRACKS || to >= MAX_TRACKS || from == to {
            return false;
        }
        if let Ok(mut effects) = self.effects.lock() {
            if from < to {
                effects.last_chains[from..=to].rotate_left(1);
            } else {
                effects.last_chains[to..=from].rotate_right(1);
            }
        }
        self.send(RtCommand::MoveTrack {
            from: from as u8,
            to: to as u8,
        })
    }

    /// Reset cached effect chains so subsequent updates allocate fresh DSP state.
    pub fn reset_effect_chains(&self) {
        if let Ok(mut effects) = self.effects.lock() {
            effects.last_chains.fill(EffectChain::EMPTY);
            effects.last_master_chain = EffectChain::EMPTY;
        }
    }

    /// Re-send the entire song to the audio thread. Recovery path when the
    /// command queue has overflowed, and used after bulk edits.
    ///
    /// The block mirror is rebuilt from the song's blocks. Only the song is
    /// available here, so the slots are left empty: the app knows which sample
    /// each block points at and pushes the real mirror with
    /// [`AudioEngine::set_blocks`].
    pub fn resync(&self, song: &Song) -> bool {
        let count = song.tracks.len().min(MAX_TRACKS);
        if let Ok(mut effects) = self.effects.lock() {
            effects.last_chains[count..MAX_TRACKS].fill(EffectChain::EMPTY);
        }
        let mut ok = true;
        ok &= self.send(RtCommand::SetTrackCount { count: count as u8 });
        ok &= self.send(RtCommand::SetBpm { bpm: song.bpm() });
        ok &= self.send(RtCommand::loop_region(song.loop_region()));
        ok &= self.set_master_volume(song.master_volume);
        ok &= self.set_master_effects(&EffectChain::from_effects(&song.master_effects));
        for (track_index, track) in song.tracks.iter().take(count).enumerate() {
            let track_id = track_index as u8;
            ok &= self.send(RtCommand::SetTrackInstrument {
                track: track_id,
                instrument: track.instrument,
            });
            ok &= self.send(RtCommand::SetTrackMix {
                track: track_id,
                volume: track.volume,
                pan: track.pan,
                muted: track.muted,
                solo: track.solo,
            });
            ok &= self.send(RtCommand::SetTrackMonitor {
                track: track_id,
                enabled: track.monitor,
            });
            ok &= self.set_effects(track_index, &EffectChain::from_effects(&track.effects));
            ok &= self.set_automation(track_index, &track.automation_lanes);
            let blocks: Vec<MirroredBlock> = track
                .blocks
                .iter()
                .map(|block| MirroredBlock {
                    start_beats: block.start_beats,
                    end_beats: block.start_beats + block.length_beats,
                    slot: NO_SLOT,
                    gain: block.linear_gain(),
                    offset_seconds: block.offset_seconds,
                    rate: block.rate,
                    source_bpm: block.source_bpm,
                    warp_mode: block.effective_warp_mode(),
                    transpose_semitones: block.transpose_semitones,
                    reverse: block.reverse,
                    fade_in_beats: block.fade_in_beats,
                    fade_out_beats: block.fade_out_beats,
                })
                .collect();
            ok &= self.set_blocks(track_index, blocks);
        }
        ok
    }

    /// Read the transport position in frames.
    pub fn position_frames(&self) -> u64 {
        self.shared.position_frames.load(Ordering::Relaxed)
    }

    /// Whether the transport is running according to the audio thread.
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// Frames of count-in pre-roll still to run, according to the audio thread.
    pub fn count_in_frames(&self) -> u64 {
        self.shared.count_in_frames.load(Ordering::Relaxed)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.backend.stop();
        self.collect_garbage();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Song;

    #[test]
    fn engine_starts_and_stops() {
        let song = Song::new();
        let engine = AudioEngine::start(&song).expect("engine should start");
        assert!(engine.sample_rate() > 0);
        assert!(!engine.backend_name().is_empty());
        drop(engine);
    }

    #[test]
    fn resync_pushes_the_whole_song() {
        let song = Song::new();
        let engine = AudioEngine::start(&song).expect("engine should start");
        assert!(engine.resync(&song));
    }

    #[test]
    fn engine_handles_master_bus_commands() {
        let song = Song::new();
        let engine = AudioEngine::start_silent(&song).expect("engine should start");
        assert!(engine.set_master_volume(0.8));
        let chain = EffectChain::from_effects(&[crate::models::Effect::new(
            crate::models::EffectKind::Limiter,
        )]);
        assert!(engine.set_master_effects(&chain));
        assert!(engine.master_level() >= 0.0);
    }

    #[test]
    fn streaming_engine_uses_the_stream_backend() {
        let song = Song::new();
        // Port 0 lets the OS pick, so parallel tests can never clash.
        let engine = AudioEngine::start_streaming(&song, 0).expect("engine should start");
        assert_eq!(engine.backend_name(), "stream");
        assert!(engine.stream_port().is_some());
        assert!(engine.note().contains("streaming"));
    }

    #[test]
    fn resync_clears_removed_track_effect_chains_and_reset_clears_all() {
        let mut song = Song::new();
        let mut fx = crate::models::Effect::new(crate::models::EffectKind::Delay);
        fx.id = 7;
        song.tracks[3].effects.push(fx);
        song.master_effects.push(fx);
        let engine = AudioEngine::start_silent(&song).expect("engine should start");

        song.tracks.truncate(2);
        assert!(engine.resync(&song));
        {
            let effects = engine.effects.lock().unwrap();
            assert_eq!(effects.last_chains[3].len, 0);
            assert_eq!(effects.last_master_chain.len, 1);
        }

        engine.reset_effect_chains();
        {
            let effects = engine.effects.lock().unwrap();
            assert!(effects.last_chains.iter().all(|c| c.len == 0));
            assert_eq!(effects.last_master_chain.len, 0);
        }
    }
}
