<script lang="ts">
	/**
	 * The voice editor for one MIDI track, laid out for the Instrument device: the
	 * preset and its oscillator with the envelope on the left, and gain, octave
	 * and the four envelope stages on the right, each sent through
	 * `setInstrument` at most once per frame, with the envelope drawn from the
	 * values the sliders show. Above the envelope, the oscillator: the shape the
	 * settings draw, or, while this track is selected and playing, a scope of its
	 * instrument output held still on a rising zero crossing.
	 */

	import { onDestroy } from 'svelte';
	import { scope } from '$lib/api';
	import { envelopePoints, rangePercent } from '$lib/geometry';
	import { KeyedQueue } from '$lib/queue';
	import { session } from '$lib/session.svelte';
	import type { Voice } from '$lib/session.svelte';
	import type { FilterMode, LfoTarget, OscillatorShape, ParamSpecView, TrackView } from '$lib/wire';
	import { normalize, peakOf, SILENCE, triggerWindow, voiceShape, waveAreaPath, wavePoints } from '$lib/voice';
	import Knob from './Knob.svelte';

	const CUTOFF_SPEC: ParamSpecView = {
		name: 'Cutoff',
		min: 20,
		max: 20000,
		default: 20000,
		unit: 'hertz',
		log: true,
		choices: []
	};

	const RESONANCE_SPEC: ParamSpecView = {
		name: 'Reson',
		min: 0,
		max: 1,
		default: 0,
		unit: 'percent',
		log: false,
		choices: []
	};

	const DETUNE_SPEC: ParamSpecView = {
		name: 'Detune',
		min: 0,
		max: 100,
		default: 0,
		unit: 'percent',
		log: false,
		choices: []
	};

	const SUB_SPEC: ParamSpecView = {
		name: 'Sub',
		min: 0,
		max: 1,
		default: 0,
		unit: 'percent',
		log: false,
		choices: []
	};

	const FILTER_ENV_SPEC: ParamSpecView = {
		name: 'F.Env',
		min: 0,
		max: 8,
		default: 0,
		unit: 'ratio',
		log: false,
		choices: []
	};

	const PW_SPEC: ParamSpecView = {
		name: 'PW',
		min: 0.05,
		max: 0.95,
		default: 0.25,
		unit: 'percent',
		log: false,
		choices: []
	};

	const UNISON_SPEC: ParamSpecView = {
		name: 'Unison',
		min: 0,
		max: 6,
		default: 0,
		unit: 'choice',
		log: false,
		choices: ['1', '2', '3', '4', '5', '6', '7']
	};

	const SPREAD_SPEC: ParamSpecView = {
		name: 'Spread',
		min: 0,
		max: 1,
		default: 0,
		unit: 'percent',
		log: false,
		choices: []
	};

	const GLIDE_SPEC: ParamSpecView = {
		name: 'Glide',
		min: 0,
		max: 1000,
		default: 0,
		unit: 'milliseconds',
		log: false,
		choices: []
	};

	const FM_RATIO_SPEC: ParamSpecView = {
		name: 'FM Rat',
		min: 0.01,
		max: 32,
		default: 1,
		unit: 'ratio',
		log: true,
		choices: []
	};

	const FM_INDEX_SPEC: ParamSpecView = {
		name: 'FM Idx',
		min: 0,
		max: 10,
		default: 0,
		unit: 'ratio',
		log: false,
		choices: []
	};

	const OSC2_LEVEL_SPEC: ParamSpecView = {
		name: 'Level',
		min: 0,
		max: 1,
		default: 0,
		unit: 'percent',
		log: false,
		choices: []
	};

	const OSC2_OCT_SPEC: ParamSpecView = {
		name: 'Oct',
		min: 0,
		max: 6,
		default: 3,
		unit: 'choice',
		log: false,
		choices: ['-3', '-2', '-1', '0', '+1', '+2', '+3']
	};

	const OSC2_DETUNE_SPEC: ParamSpecView = {
		name: 'Fine',
		min: 0,
		max: 100,
		default: 50,
		unit: 'choice',
		log: false,
		choices: Array.from({ length: 101 }, (_, i) => `${i - 50} ct`)
	};

	const LFO_RATE_SPEC: ParamSpecView = {
		name: 'Rate',
		min: 0.1,
		max: 20,
		default: 2,
		unit: 'hertz',
		log: true,
		choices: []
	};

	const LFO_DEPTH_SPEC: ParamSpecView = {
		name: 'Depth',
		min: 0,
		max: 1,
		default: 0,
		unit: 'percent',
		log: false,
		choices: []
	};

	const SHAPES: OscillatorShape[] = ['sine', 'square', 'saw', 'triangle', 'pulse', 'noise'];
	const FILTER_MODES: { id: FilterMode; label: string }[] = [
		{ id: 'lowPass', label: 'LP' },
		{ id: 'highPass', label: 'HP' },
		{ id: 'bandPass', label: 'BP' }
	];
	const LFO_TARGETS: { id: LfoTarget; label: string }[] = [
		{ id: 'off', label: 'Off' },
		{ id: 'pitch', label: 'Pitch' },
		{ id: 'cutoff', label: 'Cutoff' },
		{ id: 'pwm', label: 'PWM' }
	];

	const WIDTH = 240;
	const HEIGHT = 64;
	const SUSTAIN_WIDTH = 72;
	const DEFAULT_GAIN = 0.45;
	const SCOPE_WINDOW = 512;
	const TONE_SETTLE_MS = 300;

	type SliderSpec = {
		id: keyof Voice;
		label: string;
		min: number;
		max: number;
		step: number;
		unit: string;
		default: number;
	};

	const SLIDERS: SliderSpec[] = [
			{ id: 'gain', label: 'Gain', min: 0, max: 1, step: 0.01, unit: '', default: 0.45 },
			{ id: 'octave', label: 'Octave', min: -3, max: 3, step: 1, unit: '', default: 0 },
			{ id: 'attack', label: 'Attack', min: 0, max: 2, step: 0.005, unit: 's', default: 0.01 },
			{ id: 'decay', label: 'Decay', min: 0, max: 2, step: 0.005, unit: 's', default: 0.12 },
			{ id: 'sustain', label: 'Sustain', min: 0, max: 1, step: 0.01, unit: '', default: 0.6 },
			{ id: 'release', label: 'Release', min: 0, max: 3, step: 0.005, unit: 's', default: 0.15 }
		];

	interface Props {
		track: TrackView;
		index: number;
	}

	let { track, index }: Props = $props();

	let editing = $state(false);
	let gain = $state(DEFAULT_GAIN);
	let voice = $state<Omit<Voice, 'gain'>>({
		octave: 0,
		attack: 0.01,
		decay: 0.12,
		sustain: 0.6,
		release: 0.15
	});

	type SynthState = {
		unison: number;
		unisonSpread: number;
		filterMode: FilterMode;
		filterEnv: number;
		fmRatio: number;
		fmIndex: number;
		pulseWidth: number;
		glide: number;
		osc2Waveform: OscillatorShape;
		osc2Octave: number;
		osc2Detune: number;
		osc2Level: number;
		lfoRate: number;
		lfoDepth: number;
		lfoTarget: LfoTarget;
	};

	let tone = $state<Pick<TrackView, 'cutoff' | 'resonance' | 'detune' | 'sub'> | null>(null);
	let synth = $state<SynthState | null>(null);
	let toneSettle: ReturnType<typeof setTimeout> | null = null;
	let synthSettle: ReturnType<typeof setTimeout> | null = null;
	let scopeFrames = $state.raw<number[] | null>(null);
	const synthQueue = new KeyedQueue<{ track: number; state: SynthState }>();
	let synthFrame: number | null = null;

	function flushSynthQueue(): void {
		synthFrame = null;
		for (const item of synthQueue.drain()) {
			session.dispatch({ setInstrumentSynth: { track: item.track, ...item.state } });
		}
	}

	function queueSynth(trackIndex: number, next: SynthState): void {
		synthQueue.set(trackIndex, { track: trackIndex, state: next });
		if (synthFrame === null) {
			synthFrame = requestAnimationFrame(flushSynthQueue);
		}
	}

	onDestroy(() => {
		if (synthFrame !== null) {
			cancelAnimationFrame(synthFrame);
			flushSynthQueue();
		}
	});

	function synthFromTrack(t: TrackView): SynthState {
		return {
			unison: t.unison,
			unisonSpread: t.unisonSpread ?? 0,
			filterMode: t.filterMode ?? 'lowPass',
			filterEnv: t.filterEnv ?? 0,
			fmRatio: t.fmRatio,
			fmIndex: t.fmIndex,
			pulseWidth: t.pulseWidth ?? 0.25,
			glide: t.glide ?? 0,
			osc2Waveform: (t.osc2Waveform ?? 'sine').toLowerCase() as OscillatorShape,
			osc2Octave: t.osc2Octave ?? 0,
			osc2Detune: t.osc2Detune ?? 0,
			osc2Level: t.osc2Level ?? 0,
			lfoRate: t.lfoRate ?? 2,
			lfoDepth: t.lfoDepth ?? 0,
			lfoTarget: t.lfoTarget ?? 'off'
		};
	}

	const shownTone = $derived(tone ?? track);
	const shownSynth = $derived(synth ?? synthFromTrack(track));
	const shape = $derived(voiceShape({ ...track, ...shownTone, ...shownSynth }));
	const live = $derived(
		session.snapshot?.playing === true && session.snapshot.cursor.track === index
	);
	const scopeWave = $derived.by(() => {
		if (!live || scopeFrames === null) return null;
		const window = triggerWindow(scopeFrames, SCOPE_WINDOW);
		return peakOf(window) > SILENCE ? normalize(window) : null;
	});
	const activeWave = $derived(scopeWave ?? shape);
	const wave = $derived(wavePoints(activeWave, WIDTH, HEIGHT));
	const waveArea = $derived(waveAreaPath(activeWave, WIDTH, HEIGHT));

	$effect(() => {
		if (!live) {
			scopeFrames = null;
			return;
		}
		let frame = 0;
		let waiting = false;
		let stopped = false;
		const poll = () => {
			if (!waiting) {
				waiting = true;
				scope()
					.then((frames) => {
						if (!stopped) scopeFrames = frames;
					})
					.catch(() => {})
					.finally(() => (waiting = false));
			}
			frame = requestAnimationFrame(poll);
		};
		frame = requestAnimationFrame(poll);
		return () => {
			stopped = true;
			cancelAnimationFrame(frame);
		};
	});

	$effect(() => {
		void index;
		tone = null;
		synth = null;
		if (toneSettle !== null) {
			clearTimeout(toneSettle);
			toneSettle = null;
		}
		if (synthSettle !== null) {
			clearTimeout(synthSettle);
			synthSettle = null;
		}
		return () => {
			if (toneSettle !== null) clearTimeout(toneSettle);
			if (synthSettle !== null) clearTimeout(synthSettle);
		};
	});

	const envelope = $derived(
		envelopePoints(voice.attack, voice.decay, voice.sustain, voice.release, WIDTH, HEIGHT, SUSTAIN_WIDTH)
	);

	$effect(() => {
		if (editing) return;
		gain = track.gain;
		voice = {
			octave: track.octave,
			attack: track.attack,
			decay: track.decay,
			sustain: track.sustain,
			release: track.release
		};
	});

	function valueOf(id: keyof Voice): number {
		switch (id) {
			case 'gain':
				return gain;
			case 'octave':
				return voice.octave;
			case 'attack':
				return voice.attack;
			case 'decay':
				return voice.decay;
			case 'sustain':
				return voice.sustain;
			case 'release':
				return voice.release;
		}
	}

	function onSlider(id: keyof Voice, raw: string): void {
		const value = Number(raw);
		editing = true;
		if (id === 'gain') gain = value;
		else if (id === 'octave') voice = { ...voice, octave: value };
		else if (id === 'attack') voice = { ...voice, attack: value };
		else if (id === 'decay') voice = { ...voice, decay: value };
		else if (id === 'sustain') voice = { ...voice, sustain: value };
		else voice = { ...voice, release: value };
		session.queueVoice(index, { gain, ...voice });
	}

	function resetSlider(id: keyof Voice): void {
		const spec = SLIDERS.find((s) => s.id === id);
		if (!spec) return;
		session.dispatch('checkpoint');
		onSlider(id, String(spec.default));
		editing = false;
	}

	function onSliderKeyDown(
		event: KeyboardEvent,
		id: keyof Voice,
		min: number,
		max: number,
		step: number
	): void {
		if (
			event.key !== 'ArrowUp' &&
			event.key !== 'ArrowRight' &&
			event.key !== 'ArrowDown' &&
			event.key !== 'ArrowLeft'
		) {
			return;
		}
		event.preventDefault();
		event.stopPropagation();
		if (!event.repeat) session.dispatch('checkpoint');
		const dir = event.key === 'ArrowUp' || event.key === 'ArrowRight' ? 1 : -1;
		const cur = valueOf(id);
		const precision = step < 0.01 ? 3 : step < 1 ? 2 : 0;
		const next = Math.max(min, Math.min(max, Number((cur + dir * step).toFixed(precision))));
		onSlider(id, String(next));
	}

	function pickShape(waveform: OscillatorShape): void {
		session.dispatch('checkpoint');
		session.dispatch({ setInstrumentWaveform: { track: index, waveform } });
	}

	function onToneChange(which: 'cutoff' | 'resonance' | 'detune' | 'sub', value: number): void {
		const cutoff = which === 'cutoff' ? value : shownTone.cutoff;
		const resonance = which === 'resonance' ? value : shownTone.resonance;
		const detune = which === 'detune' ? value : shownTone.detune;
		const sub = which === 'sub' ? value : shownTone.sub;
		tone = { cutoff, resonance, detune, sub };
		if (toneSettle !== null) clearTimeout(toneSettle);
		toneSettle = setTimeout(() => {
			tone = null;
			toneSettle = null;
		}, TONE_SETTLE_MS);
		session.queueInstrumentTone(index, cutoff, resonance, detune, sub);
	}

	function onSynthChange(patch: Partial<SynthState>): void {
		const next: SynthState = { ...shownSynth, ...patch };
		synth = next;
		if (synthSettle !== null) clearTimeout(synthSettle);
		synthSettle = setTimeout(() => {
			synth = null;
			synthSettle = null;
		}, TONE_SETTLE_MS);
		queueSynth(index, next);
	}
</script>

<div class="voice">
	<div class="shape">
		<p class="preset">
			<span class="strong">{track.preset}</span> on a {track.waveform.toLowerCase()} oscillator
		</p>
		<div class="shapes" role="group" aria-label="Oscillator of {track.name}">
			{#each SHAPES as shape (shape)}
				<button
					type="button"
					class="shape-btn"
					aria-pressed={track.waveform.toLowerCase() === shape}
					onclick={() => pickShape(shape)}
				>
					{shape}
				</button>
			{/each}
		</div>
		<h3 class="eyebrow">
			Oscillator{#if scopeWave}<span class="live">live</span>{/if}
		</h3>
		<svg
			class="envelope"
			viewBox="0 0 {WIDTH} {HEIGHT}"
			preserveAspectRatio="none"
			role="img"
			aria-label={scopeWave ? 'Live scope of the instrument' : 'One cycle of the oscillator'}
		>
			<line class="guide" x1="0" x2={WIDTH} y1={HEIGHT / 2} y2={HEIGHT / 2} />
			<path class="wave-fill" d={waveArea} />
			<polyline points={wave} />
		</svg>
		<h3 class="eyebrow">Envelope</h3>
		<svg
			class="envelope"
			viewBox="0 0 {WIDTH} {HEIGHT}"
			preserveAspectRatio="none"
			role="img"
			aria-label="Attack, decay, sustain and release envelope"
		>
			{#each [0.25, 0.5, 0.75] as level (level)}
				<line class="guide" x1="0" x2={WIDTH} y1={HEIGHT * level} y2={HEIGHT * level} />
			{/each}
			<polyline points={envelope} />
		</svg>
	</div>

	<div class="sliders" role="group" aria-label="Voice of {track.name}">
		{#each SLIDERS as slider (slider.id)}
			<label class="slider">
				<span class="label">{slider.label}</span>
				<input
					type="range"
					min={slider.min}
					max={slider.max}
					step={slider.step}
					value={valueOf(slider.id)}
					style="--filled: {rangePercent(valueOf(slider.id), slider.min, slider.max)}"
					oninput={(event) => onSlider(slider.id, event.currentTarget.value)}
					onkeydown={(event) => onSliderKeyDown(event, slider.id, slider.min, slider.max, slider.step)}
					onkeyup={() => (editing = false)}
					onpointerdown={(event) => {
						if (event.detail === 2) {
							event.preventDefault();
							return;
						}
						session.dispatch('checkpoint');
						editing = true;
					}}
					onpointerup={() => (editing = false)}
					onpointercancel={() => (editing = false)}
					onchange={() => (editing = false)}
					ondblclick={() => resetSlider(slider.id)}
					onblur={() => (editing = false)}
				/>
				<span class="value">
					{valueOf(slider.id).toFixed(slider.step < 1 ? 2 : 0)}{slider.unit}
				</span>
			</label>
		{/each}
	</div>

	<div class="synth-panels">
		<div class="synth-group">
			<div class="group-head">
				<h3 class="eyebrow">Filter &amp; Tone</h3>
				<div class="seg" role="group" aria-label="Filter mode of {track.name}">
					{#each FILTER_MODES as mode (mode.id)}
						<button
							type="button"
							class="shape-btn"
							aria-pressed={shownSynth.filterMode === mode.id}
							onclick={() => {
								session.dispatch('checkpoint');
								onSynthChange({ filterMode: mode.id });
							}}
						>
							{mode.label}
						</button>
					{/each}
				</div>
			</div>
			<div class="tone-knobs" role="group" aria-label="Tone of {track.name}">
				<Knob
					spec={CUTOFF_SPEC}
					value={shownTone.cutoff}
					label="Cutoff of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onToneChange('cutoff', val)}
				/>
				<Knob
					spec={RESONANCE_SPEC}
					value={shownTone.resonance}
					label="Resonance of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onToneChange('resonance', val)}
				/>
				<Knob
					spec={FILTER_ENV_SPEC}
					value={shownSynth.filterEnv}
					label="Filter envelope of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ filterEnv: val })}
				/>
				<Knob
					spec={SUB_SPEC}
					value={shownTone.sub}
					label="Sub oscillator of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onToneChange('sub', val)}
				/>
				<Knob
					spec={PW_SPEC}
					value={shownSynth.pulseWidth}
					label="Pulse width of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ pulseWidth: val })}
				/>
			</div>
		</div>

		<div class="synth-group">
			<h3 class="eyebrow">Voice &amp; FM</h3>
			<div class="tone-knobs" role="group" aria-label="Unison and FM of {track.name}">
				<Knob
					spec={UNISON_SPEC}
					value={shownSynth.unison - 1}
					label="Unison voices of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ unison: Math.round(val) + 1 })}
				/>
				<Knob
					spec={DETUNE_SPEC}
					value={shownTone.detune}
					label="Detune of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onToneChange('detune', val)}
				/>
				<Knob
					spec={SPREAD_SPEC}
					value={shownSynth.unisonSpread}
					label="Unison spread of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ unisonSpread: val })}
				/>
				<Knob
					spec={GLIDE_SPEC}
					value={shownSynth.glide * 1000}
					label="Glide of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ glide: val / 1000 })}
				/>
				<Knob
					spec={FM_RATIO_SPEC}
					value={shownSynth.fmRatio}
					label="FM ratio of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ fmRatio: val })}
				/>
				<Knob
					spec={FM_INDEX_SPEC}
					value={shownSynth.fmIndex}
					label="FM index of {track.name}"
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(val) => onSynthChange({ fmIndex: val })}
				/>
			</div>
		</div>

		<div class="synth-row">
			<div class="synth-group">
				<div class="group-head">
					<h3 class="eyebrow">Osc B</h3>
					<div class="seg" role="group" aria-label="Oscillator B of {track.name}">
						{#each SHAPES as shape (shape)}
							<button
								type="button"
								class="shape-btn"
								aria-pressed={shownSynth.osc2Waveform === shape}
								onclick={() => {
									session.dispatch('checkpoint');
									onSynthChange({ osc2Waveform: shape });
								}}
							>
								{shape.slice(0, 3)}
							</button>
						{/each}
					</div>
				</div>
				<div class="tone-knobs">
					<Knob
						spec={OSC2_LEVEL_SPEC}
						value={shownSynth.osc2Level}
						label="Oscillator B level of {track.name}"
						onbegin={() => session.dispatch('checkpoint')}
						oninput={(val) => onSynthChange({ osc2Level: val })}
					/>
					<Knob
						spec={OSC2_OCT_SPEC}
						value={shownSynth.osc2Octave + 3}
						label="Oscillator B octave of {track.name}"
						onbegin={() => session.dispatch('checkpoint')}
						oninput={(val) => onSynthChange({ osc2Octave: Math.round(val) - 3 })}
					/>
					<Knob
						spec={OSC2_DETUNE_SPEC}
						value={Math.round(shownSynth.osc2Detune) + 50}
						label="Oscillator B detune of {track.name}"
						onbegin={() => session.dispatch('checkpoint')}
						oninput={(val) => onSynthChange({ osc2Detune: Math.round(val) - 50 })}
					/>
				</div>
			</div>

			<div class="synth-group">
				<div class="group-head">
					<h3 class="eyebrow">LFO</h3>
					<div class="seg" role="group" aria-label="LFO target of {track.name}">
						{#each LFO_TARGETS as target (target.id)}
							<button
								type="button"
								class="shape-btn"
								aria-pressed={shownSynth.lfoTarget === target.id}
								onclick={() => {
									session.dispatch('checkpoint');
									onSynthChange({ lfoTarget: target.id });
								}}
							>
								{target.label}
							</button>
						{/each}
					</div>
				</div>
				<div class="tone-knobs">
					<Knob
						spec={LFO_RATE_SPEC}
						value={shownSynth.lfoRate}
						label="LFO rate of {track.name}"
						onbegin={() => session.dispatch('checkpoint')}
						oninput={(val) => onSynthChange({ lfoRate: val })}
					/>
					<Knob
						spec={LFO_DEPTH_SPEC}
						value={shownSynth.lfoDepth}
						label="LFO depth of {track.name}"
						onbegin={() => session.dispatch('checkpoint')}
						oninput={(val) => onSynthChange({ lfoDepth: val })}
					/>
				</div>
			</div>
		</div>
	</div>
</div>

<style>
	.voice {
		display: grid;
		grid-template-columns: 180px 220px auto;
		gap: 16px;
		align-items: start;
	}

	.shapes {
		display: flex;
		flex-wrap: wrap;
		gap: 2px;
		margin-bottom: 8px;
	}

	.shape-btn {
		padding: 2px 6px;
		font-size: 9px;
		text-transform: uppercase;
		letter-spacing: 0.08em;
		color: var(--text-subtle);
	}

	.shape-btn[aria-pressed='true'] {
		color: var(--on-green);
		background: var(--green);
	}

	.synth-panels {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}

	.synth-row {
		display: flex;
		flex-wrap: wrap;
		gap: 16px;
		align-items: flex-start;
	}

	.synth-group {
		display: flex;
		flex-direction: column;
	}

	.group-head {
		display: flex;
		align-items: center;
		gap: 8px;
		margin-bottom: 6px;
	}

	.group-head .eyebrow {
		margin: 0;
	}

	.seg {
		display: flex;
		flex-wrap: wrap;
		gap: 2px;
	}

	.tone-knobs {
		display: flex;
		align-items: flex-start;
		gap: 6px;
	}

	.preset {
		margin-bottom: 10px;
		font-size: 11px;
		line-height: 1.5;
		color: var(--dim);
	}

	.strong {
		color: var(--text);
	}

	.eyebrow {
		margin: 0 0 8px;
		font-size: 11px;
		letter-spacing: 0.14em;
		text-transform: uppercase;
		color: var(--text-subtle);
	}

	.live {
		margin-left: 6px;
		color: var(--green);
	}

	.envelope {
		display: block;
		overflow: hidden;
		margin-bottom: 10px;
		width: 100%;
		height: 64px;
		background: var(--bg);
		box-shadow: inset 0 0 0 1px var(--border-subtle);
	}

	.guide {
		stroke: var(--grid-minor);
		stroke-width: 1;
		vector-effect: non-scaling-stroke;
	}

	.wave-fill {
		fill: var(--green);
		fill-opacity: 0.12;
		stroke: none;
	}

	.envelope polyline {
		fill: none;
		stroke: var(--green);
		stroke-width: 1.5;
		stroke-linejoin: round;
		stroke-linecap: round;
		vector-effect: non-scaling-stroke;
	}

	.sliders {
		display: flex;
		flex-direction: column;
	}

	.slider {
		display: grid;
		grid-template-columns: 60px 1fr 48px;
		align-items: center;
		gap: 10px;
		height: 28px;
		border-bottom: 1px solid var(--border-subtle);
		font-size: 11px;
	}

	.slider:first-child {
		border-top: 1px solid var(--border-subtle);
	}

	.label {
		letter-spacing: 0.06em;
		text-transform: uppercase;
		color: var(--text-subtle);
	}

	.value {
		text-align: right;
		color: var(--text);
		font-variant-numeric: tabular-nums;
	}

	input[type='range'] {
		width: 100%;
	}
</style>
