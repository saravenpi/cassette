//! The red-zone contract, enforced in debug builds.
//!
//! `core::RenderCore::process` runs inside the audio callback, where an
//! allocation is a dropout. These tests register the checking global allocator
//! so the `assert_no_alloc` guard has something to verify against.
//!
//! `assert_no_alloc` compiles its checks out in release and does not even export
//! `AllocDisabler` there, so the whole module is debug-only.

#[cfg(debug_assertions)]
mod red_zone {
    use cassette::core::DEFAULT_SAMPLE_RATE;
    use cassette::core::MAX_TRACKS;
    use cassette::core::audio::SharedState;
    use cassette::core::effects::{EffectHandoff, EffectInstance};
    use cassette::core::render::{MirroredBlock, MirroredNote, NO_SCOPE, RenderCore, RtCommand};
    use cassette::core::sample::{NO_SLOT, SampleMsg, SampleTable, Slot};
    use cassette::models::{Effect, EffectChain, EffectKind, Song};
    use std::sync::Arc;

    #[global_allocator]
    static GLOBAL_ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

    /// One MIDI lane's worth of mirror, built before the guard goes up.
    fn lane() -> Arc<[MirroredBlock]> {
        Arc::from(vec![
            MirroredBlock {
                start_beats: 0.0,
                end_beats: 4.0,
                slot: NO_SLOT,
                gain: 0.0,
                offset_seconds: 0.0,
                rate: 1.0,
                source_bpm: 0.0,
                warp_mode: cassette::models::WarpMode::Off,
                transpose_semitones: 0.0,
                reverse: false,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
            },
            MirroredBlock {
                start_beats: 8.0,
                end_beats: 12.0,
                slot: NO_SLOT,
                gain: 0.0,
                offset_seconds: 0.0,
                rate: 1.0,
                source_bpm: 0.0,
                warp_mode: cassette::models::WarpMode::Off,
                transpose_semitones: 0.0,
                reverse: false,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
            },
        ])
    }

    #[test]
    fn the_render_loop_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        core.apply(RtCommand::Play);
        let initial = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: initial.clone(),
        });
        core.apply(RtCommand::NoteOn {
            track: 0,
            pitch: 60,
            velocity: 100,
        });

        // Everything the loop touches is allocated here, outside the guard.
        let mut out = vec![0.0f32; 1024 * 2];
        let mut peaks = [0.0f32; MAX_TRACKS];

        assert_no_alloc::assert_no_alloc(|| {
            for _ in 0..64 {
                peaks = core.process(&mut out);
            }
        });

        assert!(
            peaks.iter().any(|peak| *peak > 0.0),
            "the loop did run and produced signal"
        );
    }

    #[test]
    fn applying_commands_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let blocks = lane();

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(RtCommand::SetBpm { bpm: 128.0 });
            core.apply(RtCommand::SetLooping { looping: true });
            core.apply(RtCommand::SetBlocks {
                track: 0,
                blocks: blocks.clone(),
            });
            core.apply(RtCommand::NoteOn {
                track: 0,
                pitch: 64,
                velocity: 90,
            });
            core.apply(RtCommand::NoteOff {
                track: 0,
                pitch: 64,
            });
            core.apply(RtCommand::SetMasterVolume { volume: 0.8 });
            core.apply(RtCommand::SetMasterEffects {
                chain: EffectChain::EMPTY,
            });
            core.apply(RtCommand::Stop);
        });

        assert_eq!(core.block_count(0), 2);
    }

    #[test]
    fn replacing_a_non_empty_mirror_allocates_and_frees_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let initial = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: initial.clone(),
        });
        let keep = lane();
        let replacement: Arc<[MirroredBlock]> = Arc::from(vec![MirroredBlock {
            start_beats: 16.0,
            end_beats: 20.0,
            slot: NO_SLOT,
            gain: 0.0,
            offset_seconds: 0.0,
            rate: 1.0,
            source_bpm: 0.0,
            warp_mode: cassette::models::WarpMode::Off,
            transpose_semitones: 0.0,
            reverse: false,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
        }]);
        let command = RtCommand::SetBlocks {
            track: 0,
            blocks: replacement.clone(),
        };

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(command);
            core.apply(RtCommand::SetBlocks {
                track: 0,
                blocks: keep.clone(),
            });
            core.apply(RtCommand::Seek { beats: 1.0 });
        });

        assert_eq!(core.block_count(0), 2);
        assert_eq!(replacement.len(), 1);
    }

    #[test]
    fn mirroring_and_playing_notes_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let initial = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: initial.clone(),
        });
        let notes: Arc<[MirroredNote]> = (0..32)
            .map(|i| MirroredNote {
                start_beats: i as f32 * 0.125,
                end_beats: i as f32 * 0.125 + 0.5,
                pitch: 48 + i as u8,
                velocity: 100,
            })
            .collect();
        let keep = notes.clone();
        let mut out = vec![0.0f32; 1024 * 2];
        let mut loudest = 0.0f32;

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(RtCommand::SetNotes { track: 0, notes });
            core.apply(RtCommand::Play);
            for _ in 0..64 {
                loudest = loudest.max(core.process(&mut out)[0]);
            }
            core.apply(RtCommand::Stop);
        });

        assert_eq!(core.note_count(0), keep.len());
        assert!(loudest > 0.0, "the mirrored notes played");
    }

    #[test]
    fn reordering_a_track_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let initial = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: initial.clone(),
        });

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(RtCommand::MoveTrack { from: 0, to: 2 });
            core.apply(RtCommand::MoveTrack { from: 2, to: 0 });
        });

        assert_eq!(core.block_count(0), 2);
    }

    /// Fill one slot with `frames` frames of a constant value. The returned
    /// clone is the sender's, so the audio side never frees the buffer.
    fn load_slot(core: &mut RenderCore, slot: Slot, frames: usize) -> Arc<[f32]> {
        let held: Arc<[f32]> = vec![0.5; frames].into();
        core.push_sample(SampleMsg::Load {
            slot,
            frames: held.clone(),
            rate: 44_100.0,
        });
        held
    }

    #[test]
    fn growing_the_sample_table_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let (mut producer, consumer) = rtrb::RingBuffer::<SampleMsg>::new(16);
        let (returns, mut returned) = rtrb::RingBuffer::<Box<SampleTable>>::new(4);
        core.set_sample_ring(consumer, returns);
        let first: Arc<[f32]> = vec![0.5; 64].into();
        let second: Arc<[f32]> = vec![0.25; 64].into();
        producer
            .push(SampleMsg::Load {
                slot: 3,
                frames: first.clone(),
                rate: 44_100.0,
            })
            .expect("room");
        producer
            .push(SampleMsg::Grow {
                table: Box::new(SampleTable::with_capacity(64)),
            })
            .expect("room");
        producer
            .push(SampleMsg::Load {
                slot: 40,
                frames: second.clone(),
                rate: 44_100.0,
            })
            .expect("room");

        assert_no_alloc::assert_no_alloc(|| {
            core.drain_samples();
        });

        assert_eq!(core.sample_slots_ready(), 2);
        assert!(returned.pop().is_ok(), "the old table came back");
    }

    #[test]
    fn playing_a_mirrored_sample_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let _held = load_slot(&mut core, 0, 4_096);
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: Arc::from(vec![MirroredBlock {
                start_beats: 0.0,
                end_beats: 4.0,
                slot: 0,
                gain: 0.5,
                offset_seconds: 0.0,
                rate: 1.0,
                source_bpm: 0.0,
                warp_mode: cassette::models::WarpMode::Off,
                transpose_semitones: 0.0,
                reverse: false,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
            }]),
        });
        core.apply(RtCommand::Play);

        let mut out = vec![0.0f32; 1024 * 2];

        assert_no_alloc::assert_no_alloc(|| {
            for _ in 0..64 {
                let _ = core.process(&mut out);
            }
        });

        assert!(core.position_frames() > 0, "the loop did run");
    }

    /// Eight effects including duplicates and a sidechain.
    fn eight_effects() -> EffectChain {
        let mut effects = [
            Effect::new(EffectKind::Delay),
            Effect::new(EffectKind::Utility),
            Effect::new(EffectKind::Filter),
            Effect::new(EffectKind::EqEight),
            Effect::new(EffectKind::Reverb),
            Effect::new(EffectKind::Eq),
            Effect::new(EffectKind::Saturator),
            Effect::new(EffectKind::Compressor),
        ];
        for (i, effect) in effects.iter_mut().enumerate() {
            effect.id = (i + 1) as u32;
        }
        effects[7].sidechain = Some(1);
        EffectChain::from_effects(&effects)
    }

    #[test]
    fn every_effect_on_a_track_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let (mut handoff_prod, handoff_cons) =
            rtrb::RingBuffer::<cassette::core::effects::EffectHandoff>::new(256);
        let (return_prod, mut _return_cons) =
            rtrb::RingBuffer::<Box<cassette::core::effects::EffectInstance>>::new(256);
        core.set_effect_rings(handoff_cons, return_prod);
        let initial = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: initial.clone(),
        });
        let chain = eight_effects();
        for effect in chain.effects() {
            let instance = Box::new(cassette::core::effects::EffectInstance::new(
                effect.kind,
                DEFAULT_SAMPLE_RATE as f32,
            ));
            handoff_prod
                .push(cassette::core::effects::EffectHandoff {
                    track: 0,
                    id: effect.id,
                    instance,
                })
                .expect("handoff push");
        }
        let mut moved = chain;
        moved.slots.reverse();
        moved.slots[0].params[1] = 0.9;
        let mut bypassed = moved;
        bypassed.slots[2].enabled = false;
        let mut out = vec![0.0f32; 1024 * 2];
        let mut loudest = 0.0f32;

        assert_no_alloc::assert_no_alloc(|| {
            core.drain_effects();
            core.apply(RtCommand::SetEffects { track: 0, chain });
            core.apply(RtCommand::Play);
            core.apply(RtCommand::NoteOn {
                track: 0,
                pitch: 60,
                velocity: 100,
            });
            for block in 0..64 {
                if block == 16 {
                    core.apply(RtCommand::SetEffects {
                        track: 0,
                        chain: moved,
                    });
                }
                if block == 32 {
                    core.apply(RtCommand::SetEffects {
                        track: 0,
                        chain: bypassed,
                    });
                    core.apply(RtCommand::NoteOff {
                        track: 0,
                        pitch: 60,
                    });
                }
                loudest = loudest.max(core.process(&mut out)[0]);
            }
            core.apply(RtCommand::SetEffects {
                track: 0,
                chain: EffectChain::EMPTY,
            });
        });

        assert!(
            out.iter().all(|sample| sample.is_finite()),
            "the chain stayed finite"
        );
        assert!(
            loudest > 0.0,
            "the note reached the meter through the chain"
        );
    }

    #[test]
    fn every_effect_on_master_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let (mut handoff_prod, handoff_cons) =
            rtrb::RingBuffer::<cassette::core::effects::EffectHandoff>::new(256);
        let (return_prod, mut _return_cons) =
            rtrb::RingBuffer::<Box<cassette::core::effects::EffectInstance>>::new(256);
        core.set_effect_rings(handoff_cons, return_prod);
        let initial = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: initial.clone(),
        });
        let chain = eight_effects();
        for effect in chain.effects() {
            let instance = Box::new(cassette::core::effects::EffectInstance::new(
                effect.kind,
                DEFAULT_SAMPLE_RATE as f32,
            ));
            handoff_prod
                .push(cassette::core::effects::EffectHandoff {
                    track: 255,
                    id: effect.id,
                    instance,
                })
                .expect("handoff push");
        }
        let mut moved = chain;
        moved.slots.reverse();
        let mut out = vec![0.0f32; 1024 * 2];
        let mut loudest = 0.0f32;

        assert_no_alloc::assert_no_alloc(|| {
            core.drain_effects();
            core.apply(RtCommand::SetMasterEffects { chain });
            core.apply(RtCommand::SetMasterVolume { volume: 0.85 });
            core.apply(RtCommand::Play);
            core.apply(RtCommand::NoteOn {
                track: 0,
                pitch: 60,
                velocity: 100,
            });
            for block in 0..64 {
                if block == 16 {
                    core.apply(RtCommand::SetMasterEffects { chain: moved });
                }
                if block == 32 {
                    core.apply(RtCommand::NoteOff {
                        track: 0,
                        pitch: 60,
                    });
                }
                loudest = loudest.max(core.process(&mut out)[0]);
            }
            core.apply(RtCommand::SetMasterEffects {
                chain: EffectChain::EMPTY,
            });
        });

        assert!(
            out.iter().all(|sample| sample.is_finite()),
            "the master chain stayed finite"
        );
        assert!(loudest > 0.0, "the note reached the output");
        assert!(core.master_level() > 0.0, "the master meter read signal");
    }

    #[test]
    fn deleting_a_track_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let keep0 = lane();
        let keep1 = lane();
        core.apply(RtCommand::SetBlocks {
            track: 0,
            blocks: keep0.clone(),
        });
        core.apply(RtCommand::SetBlocks {
            track: 1,
            blocks: keep1.clone(),
        });

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(RtCommand::DeleteTrack { track: 0 });
        });
    }

    #[test]
    fn writing_the_scope_allocates_nothing() {
        let song = Song::new();
        let mut core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let shared = Arc::new(SharedState::new(DEFAULT_SAMPLE_RATE));
        core.set_scope(shared.clone());
        core.apply(RtCommand::NoteOn {
            track: 0,
            pitch: 60,
            velocity: 100,
        });
        let mut out = vec![0.0f32; 512 * 2];

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(RtCommand::SetScopeTrack { track: 0 });
            for _ in 0..8 {
                core.process(&mut out);
            }
            core.apply(RtCommand::SetScopeTrack { track: NO_SCOPE });
            core.process(&mut out);
        });

        assert!(
            shared.scope.read().iter().any(|frame| frame.abs() > 0.0),
            "the scoped track's frames reached the ring"
        );
    }

    fn sample_automation_mirror() -> Arc<cassette::core::render::MirroredAutomation> {
        use cassette::core::render::MirroredAutomation;
        use cassette::models::{AutomationLane, AutomationTarget};
        let mut vol = AutomationLane::new(AutomationTarget::TrackVolume);
        vol.insert_or_update_point(0.0, 0.2, 0.0);
        vol.insert_or_update_point(2.0, 0.9, 0.4);
        let target = AutomationTarget::EffectParam {
            effect_index: 0,
            param_index: 1,
        };
        let mut cutoff = AutomationLane::new(target);
        cutoff.insert_or_update_point(0.0, 0.1, 0.0);
        cutoff.insert_or_update_point(2.0, 0.9, -0.3);
        Arc::new(MirroredAutomation::from_lanes(&[vol, cutoff]))
    }

    fn automation_core_and_mirrors() -> (
        RenderCore,
        Arc<cassette::core::render::MirroredAutomation>,
        Arc<cassette::core::render::MirroredAutomation>,
    ) {
        use cassette::core::render::MirroredAutomation;
        use cassette::models::{Effect, EffectKind};
        let mut song = Song::new();
        let mut filter = Effect::new(EffectKind::Filter);
        filter.id = 1;
        song.tracks[0].effects.push(filter);
        let core = RenderCore::new(&song, DEFAULT_SAMPLE_RATE);
        let a = sample_automation_mirror();
        let b = Arc::new(MirroredAutomation::from_lanes(&[]));
        (core, a, b)
    }

    #[test]
    fn mirroring_and_evaluating_automation_allocates_nothing() {
        let (mut core, mirror_a, mirror_b) = automation_core_and_mirrors();
        let (_keep_a, _keep_b) = (mirror_a.clone(), mirror_b.clone());
        let mut out = vec![0.0f32; 512 * 2];
        let (cmd_a, cmd_b) = (
            RtCommand::SetAutomation {
                track: 0,
                automation: mirror_a,
            },
            RtCommand::SetAutomation {
                track: 0,
                automation: mirror_b,
            },
        );
        let note = RtCommand::NoteOn {
            track: 0,
            pitch: 60,
            velocity: 100,
        };

        assert_no_alloc::assert_no_alloc(|| {
            core.apply(cmd_a);
            core.apply(note);
            core.apply(RtCommand::Play);
            for _ in 0..8 {
                core.process(&mut out);
            }
            core.apply(cmd_b);
            core.process(&mut out);
        });
        assert!(out.iter().any(|s| s.abs() > 0.0));
    }

    /// A pitch shifter into a classic delay, both away from their defaults.
    fn pitch_and_delay_chain() -> EffectChain {
        let mut pitch = Effect::new(EffectKind::PitchShifter);
        pitch.id = 1;
        pitch.params[..5].copy_from_slice(&[7.0, 15.0, -3.0, 1.0, 0.8]);
        let mut delay = Effect::new(EffectKind::Delay);
        delay.id = 2;
        delay.params[..4].copy_from_slice(&[0.25, 0.5, 0.5, 0.0]);
        EffectChain::from_effects(&[pitch, delay])
    }

    /// The edits to send while `chain` plays, each with the block it lands on:
    /// new settings, a bypass, then an empty chain.
    fn pitch_and_delay_edits(chain: EffectChain) -> [(usize, EffectChain); 3] {
        let mut updated = chain;
        updated.slots[0].params[0] = -5.0;
        updated.slots[0].params[2] = 4.0;
        updated.slots[0].params[3] = 0.0;
        updated.slots[1].params[3] = 1.0;
        let mut bypassed = updated;
        bypassed.slots[0].enabled = false;
        bypassed.slots[1].enabled = false;
        [(12, updated), (24, bypassed), (36, EffectChain::EMPTY)]
    }

    /// Push a running instance of every effect in `chain` to track 0.
    fn hand_off(chain: &EffectChain, producer: &mut rtrb::Producer<EffectHandoff>) {
        for effect in chain.effects() {
            let instance = Box::new(EffectInstance::new(effect.kind, DEFAULT_SAMPLE_RATE as f32));
            producer
                .push(EffectHandoff {
                    track: 0,
                    id: effect.id,
                    instance,
                })
                .expect("handoff push");
        }
    }

    #[test]
    fn pitch_shifter_and_classic_delay_allocate_nothing() {
        let mut core = RenderCore::new(&Song::new(), DEFAULT_SAMPLE_RATE);
        let (mut handoff_prod, handoff_cons) = rtrb::RingBuffer::new(16);
        let (return_prod, _return_cons) = rtrb::RingBuffer::new(16);
        core.set_effect_rings(handoff_cons, return_prod);
        let chain = pitch_and_delay_chain();
        let edits = pitch_and_delay_edits(chain);
        hand_off(&chain, &mut handoff_prod);
        let note = RtCommand::NoteOn {
            track: 0,
            pitch: 60,
            velocity: 100,
        };
        let mut out = vec![0.0f32; 1024 * 2];
        let mut loudest = 0.0f32;

        assert_no_alloc::assert_no_alloc(|| {
            core.drain_effects();
            core.apply(RtCommand::SetEffects { track: 0, chain });
            core.apply(RtCommand::Play);
            core.apply(note);
            for block in 0..48 {
                for (_, chain) in edits.into_iter().filter(|(at, _)| *at == block) {
                    core.apply(RtCommand::SetEffects { track: 0, chain });
                }
                loudest = loudest.max(core.process(&mut out)[0]);
            }
        });

        assert!(out.iter().all(|sample| sample.is_finite()));
        assert!(loudest > 0.0);
    }
}
