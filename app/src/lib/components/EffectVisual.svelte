<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import {
		VIS_H,
		VIS_W,
		buildCrusherVisual,
		buildDelayVisual,
		buildEqCurve,
		buildLfoVisual,
		buildPhaserPath,
		buildPitchVisual,
		buildReverbVisual
	} from '$lib/effectVisual';
	import { trackColor } from '$lib/palette';
	import { session } from '$lib/session.svelte';
	import { MASTER_TRACK, type EffectView } from '$lib/wire';

	interface Props {
		effect: EffectView;
		index: number;
	}

	let { effect, index }: Props = $props();

	const accent = $derived(
		index === MASTER_TRACK
			? 'var(--green)'
			: trackColor(session.snapshot?.tracks[index]?.colorIndex ?? 0)
	);
	const animated = $derived(
		effect.kind === 'chorus' || effect.kind === 'phaser' || effect.kind === 'autoPan'
	);

	let phase = $state(0);
	let animId: number | null = null;
	let lastTime = performance.now();

	function step(now: number): void {
		const dt = Math.min(0.05, Math.max(0.001, (now - lastTime) / 1000));
		lastTime = now;
		if (effect.enabled) {
			const hz =
				effect.kind === 'autoPan'
					? (session.snapshot?.bpm ?? 120) / 60 / Math.max(0.125, effect.params[1] ?? 1)
					: Math.max(0.05, effect.params[0] ?? 0.8);
			phase = (phase + dt * hz) % 1;
		}
		animId = requestAnimationFrame(step);
	}

	onMount(() => {
		if (!animated) return;
		lastTime = performance.now();
		animId = requestAnimationFrame(step);
	});

	onDestroy(() => {
		if (animId !== null) cancelAnimationFrame(animId);
	});

	const eqCurve = $derived(effect.kind === 'eq' ? buildEqCurve(effect.params) : null);
	const delayTaps = $derived(effect.kind === 'delay' ? buildDelayVisual(effect.params) : null);
	const reverbShape = $derived(effect.kind === 'reverb' ? buildReverbVisual(effect.params) : null);
	const lfoWave = $derived(
		effect.kind === 'chorus' || effect.kind === 'autoPan'
			? buildLfoVisual(effect.kind, effect.params, phase)
			: null
	);
	const phaserCurve = $derived(
		effect.kind === 'phaser' ? buildPhaserPath(effect.params, phase) : null
	);
	const crusherCurve = $derived(
		effect.kind === 'bitCrusher' ? buildCrusherVisual(effect.params) : null
	);
	const pitchVis = $derived(
		effect.kind === 'pitchShifter' ? buildPitchVisual(effect.params) : null
	);
</script>

<div class="fx-vis" style="--fx-accent: {accent}">
	<svg viewBox="0 0 {VIS_W} {VIS_H}" class="vis-svg" aria-hidden="true">
		{#if eqCurve !== null}
			<line x1="0" y1={eqCurve.zeroY} x2={VIS_W} y2={eqCurve.zeroY} class="grid" />
			<line x1={eqCurve.lowX} y1="4" x2={eqCurve.lowX} y2={VIS_H - 4} class="grid" />
			<line x1={eqCurve.highX} y1="4" x2={eqCurve.highX} y2={VIS_H - 4} class="grid" />
			<path d={eqCurve.fill} class="area" />
			<path d={eqCurve.line} class="stroke" />
			<text x="5" y="11" class="tag">EQ 3</text>
		{:else if delayTaps !== null}
			{#each [0.25, 0.5, 0.75] as frac (frac)}
				<line x1={12 + frac * (VIS_W - 22)} y1="4" x2={12 + frac * (VIS_W - 22)} y2={VIS_H - 4} class="grid" />
			{/each}
			<line x1="6" y1={delayTaps.midY} x2={VIS_W - 6} y2={delayTaps.midY} class="grid" />
			{#each delayTaps.taps as tap, i (i)}
				<line x1={tap.x} y1={tap.y1} x2={tap.x} y2={tap.y2} class={tap.side === 'dry' ? 'tap-dry' : tap.side === 'r' ? 'tap-r' : 'tap-l'} />
			{/each}
			{#if delayTaps.pingPong}
				<text x="5" y="11" class="tag">L</text>
				<text x="5" y={VIS_H - 4} class="tag">R</text>
				<text x="16" y="11" class="tag">PING-PONG</text>
			{:else}
				<text x="5" y="11" class="tag">STEREO</text>
			{/if}
			<text x={VIS_W - 5} y="11" text-anchor="end" class="tag">FB {Math.round(delayTaps.fb * 100)}%</text>
		{:else if reverbShape !== null}
			{#each [0.33, 0.66] as frac (frac)}
				<line x1={8 + frac * (VIS_W - 16)} y1="4" x2={8 + frac * (VIS_W - 16)} y2={VIS_H - 4} class="grid" />
			{/each}
			<line x1="8" y1={reverbShape.base} x2={VIS_W - 8} y2={reverbShape.base} class="grid" />
			<path d={reverbShape.fill} class="area" />
			<path d={reverbShape.line} class="stroke" />
			<path d={reverbShape.dampLine} class="secondary" />
			<text x="6" y="11" class="tag">DECAY</text>
			<text x={VIS_W - 6} y="11" text-anchor="end" class="tag">~{reverbShape.rt60}s</text>
		{:else if lfoWave !== null}
			<line x1="6" y1={lfoWave.midY} x2={VIS_W - 6} y2={lfoWave.midY} class="grid" />
			<line x1={VIS_W / 2} y1="4" x2={VIS_W / 2} y2={VIS_H - 4} class="grid" />
			{#if lfoWave.pathR}
				<path d={lfoWave.pathR} class="secondary" />
			{/if}
			<path d={lfoWave.pathL} class="stroke" />
			<text x="5" y="11" class="tag">{lfoWave.tag}</text>
		{:else if phaserCurve !== null}
			<line x1="6" y1={phaserCurve.midY} x2={VIS_W - 6} y2={phaserCurve.midY} class="grid" />
			<line x1={VIS_W * 0.33} y1="4" x2={VIS_W * 0.33} y2={VIS_H - 4} class="grid" />
			<line x1={VIS_W * 0.66} y1="4" x2={VIS_W * 0.66} y2={VIS_H - 4} class="grid" />
			<path d={phaserCurve.line} class="stroke" />
			<text x="5" y="11" class="tag">6-STAGE NOTCH</text>
		{:else if crusherCurve !== null}
			<line x1="6" y1={crusherCurve.midY} x2={VIS_W - 6} y2={crusherCurve.midY} class="grid" />
			<path d={crusherCurve.clean} class="ref-wave" />
			<path d={crusherCurve.crushed} class="stroke" />
			<text x="5" y="11" class="tag">{crusherCurve.bits}B / {crusherCurve.ds}X</text>
		{:else if pitchVis !== null}
			<line x1="6" y1={pitchVis.midY} x2={VIS_W - 6} y2={pitchVis.midY} class="grid" />
			<path d={pitchVis.refWave} class="ref-wave" />
			<path d={pitchVis.shiftedWave} class="stroke" />
			<text x="5" y="11" class="tag">{pitchVis.pitchTag}</text>
			<text x={VIS_W - 5} y="11" text-anchor="end" class="tag">{pitchVis.formantTag}</text>
		{/if}
	</svg>
</div>

<style>
	.fx-vis {
		height: 68px;
		margin-bottom: 8px;
		background: #090909;
		border: 1px solid var(--border-subtle);
		overflow: hidden;
	}
	.vis-svg { width: 100%; height: 100%; display: block; }
	.grid { stroke: var(--grid-major); stroke-width: 0.75; stroke-dasharray: 2 2; }
	.area { fill: var(--fx-accent); opacity: 0.16; }
	.stroke { fill: none; stroke: var(--fx-accent); stroke-width: 1.5; }
	.secondary { fill: none; stroke: var(--text-subtle); stroke-width: 1.1; stroke-dasharray: 3 2; }
	.ref-wave { fill: none; stroke: var(--border); stroke-width: 1; stroke-dasharray: 2 2; }
	.tap-dry { stroke: var(--text-subtle); stroke-width: 2; }
	.tap-l { stroke: var(--fx-accent); stroke-width: 2.5; }
	.tap-r { stroke: var(--fx-accent); stroke-width: 2.5; opacity: 0.65; }
	.tag { font-size: 8px; fill: var(--dim); pointer-events: none; }
</style>
