<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { isEffectParamAutomated } from '$lib/automation';
	import { specFor } from '$lib/chain';
	import { trackColor } from '$lib/palette';
	import { session } from '$lib/session.svelte';
	import {
		UTIL_CX,
		UTIL_CY,
		UTIL_H,
		UTIL_R,
		UTIL_W,
		buildUtilityField,
		estimateCorrelation
	} from '$lib/utilityVisual';
	import { MASTER_TRACK, type EffectView } from '$lib/wire';
	import Knob from './Knob.svelte';

	interface Props {
		effect: EffectView;
		index: number;
		at: number;
	}

	let { effect, index, at }: Props = $props();

	const MODES = [
		{ label: 'ST', value: 0 },
		{ label: 'L', value: 2 },
		{ label: 'R', value: 3 },
		{ label: 'SWAP', value: 4 }
	];

	const catalog = $derived(session.snapshot?.effectCatalog ?? []);
	const spec = $derived(specFor(catalog, effect.kind));
	const accent = $derived(
		index === MASTER_TRACK
			? 'var(--green)'
			: trackColor(session.snapshot?.tracks[index]?.colorIndex ?? 0)
	);

	const gainDb = $derived(effect.params[0] ?? 0);
	const width = $derived(effect.params[1] ?? 1);
	const balance = $derived(effect.params[2] ?? 0);
	const mode = $derived(Math.round(effect.params[3] ?? 0));
	const bassFreq = $derived(effect.params[4] ?? 120);
	const monoOn = $derived((effect.params[5] ?? 0) >= 0.5 || mode === 1);
	const bassMonoOn = $derived((effect.params[6] ?? 0) >= 0.5);
	const phaseL = $derived((effect.params[7] ?? 0) >= 0.5);
	const phaseR = $derived((effect.params[8] ?? 0) >= 0.5);
	const dcOn = $derived((effect.params[9] ?? 0) >= 0.5);

	let animLevel = $state(0);
	let animPhase = $state(0);
	let animId: number | null = null;
	let destroyed = false;

	const rawLevel = $derived.by(() => {
		if (index === MASTER_TRACK) {
			return Math.max(
				session.snapshot?.masterLevelL ?? session.snapshot?.masterLevel ?? 0,
				session.snapshot?.masterLevelR ?? 0
			);
		}
		return session.snapshot?.tracks[index]?.level ?? 0;
	});

	const liveCorrelation = $derived(
		estimateCorrelation(
			monoOn,
			width,
			mode,
			phaseL !== phaseR,
			index === MASTER_TRACK ? session.snapshot?.masterCorrelation : undefined
		)
	);
	const phaseWarning = $derived(phaseL !== phaseR || liveCorrelation < -0.1);
	const field = $derived(
		buildUtilityField({ gainDb, width, balance, mode, monoOn, bassMonoOn, bassFreq, level: animLevel })
	);
	const pulseR = $derived(
		animLevel > 0.01 ? UTIL_R * (0.22 + animLevel * 0.72 * (0.94 + 0.06 * Math.sin(animPhase))) : 0
	);
	const corrPct = $derived(((liveCorrelation + 1) * 0.5) * 100);

	function animate(): void {
		if (destroyed) return;
		const target = Math.min(1, rawLevel * Math.pow(10, gainDb / 20));
		animLevel = animLevel + (target - animLevel) * (target > animLevel ? 0.35 : 0.12);
		if (animLevel < 0.002) animLevel = 0;
		animPhase = (animPhase + 0.06) % (Math.PI * 2);
		animId = requestAnimationFrame(animate);
	}

	onMount(() => {
		animId = requestAnimationFrame(animate);
	});

	onDestroy(() => {
		destroyed = true;
		if (animId !== null) cancelAnimationFrame(animId);
	});

	function setParam(param: number, value: number): void {
		session.queueEffectParam(index, at, param, value);
	}

	function toggleParam(param: number, active: boolean): void {
		session.dispatch('checkpoint');
		setParam(param, active ? 0 : 1);
	}

	function toggleMono(): void {
		session.dispatch('checkpoint');
		if (monoOn) {
			if (mode === 1) setParam(3, 0);
			setParam(5, 0);
		} else {
			setParam(5, 1);
		}
	}
</script>

<div class="utility-view" style="--fx-accent: {accent}">
	<div class="vis-column">
		<div class="scope-box">
			<svg viewBox="0 0 {UTIL_W} {UTIL_H}" class="scope-svg" aria-label="Stereo field visualization">
				<path d="M {UTIL_CX - UTIL_R} {UTIL_CY} A {UTIL_R} {UTIL_R} 0 0 1 {UTIL_CX + UTIL_R} {UTIL_CY}" class="grid" />
				<path d="M {UTIL_CX - UTIL_R * 0.55} {UTIL_CY} A {UTIL_R * 0.55} {UTIL_R * 0.55} 0 0 1 {UTIL_CX + UTIL_R * 0.55} {UTIL_CY}" class="grid" />
				<line x1={UTIL_CX} y1={UTIL_CY} x2={UTIL_CX} y2={UTIL_CY - UTIL_R - 4} class="grid" />
				<line x1={UTIL_CX} y1={UTIL_CY} x2={UTIL_CX - UTIL_R * 0.707} y2={UTIL_CY - UTIL_R * 0.707} class="grid" />
				<line x1={UTIL_CX} y1={UTIL_CY} x2={UTIL_CX + UTIL_R * 0.707} y2={UTIL_CY - UTIL_R * 0.707} class="grid" />
				<line x1="8" y1={UTIL_CY} x2={UTIL_W - 8} y2={UTIL_CY} class="base-line" />
				{#if pulseR > 1}
					<path d="M {UTIL_CX - pulseR} {UTIL_CY} A {pulseR} {pulseR} 0 0 1 {UTIL_CX + pulseR} {UTIL_CY}" class="pulse-arc" />
				{/if}
				{#if field.isBeam}
					<path d={field.lobePath} class="mono-beam" class:warn={phaseWarning} />
				{:else}
					<path d={field.lobePath} class="stereo-fill" class:warn={phaseWarning} />
					<path d={field.lobePath} class="stereo-stroke" class:warn={phaseWarning} />
				{/if}
				{#if field.bassLine !== null}
					<line x1={UTIL_CX} y1={UTIL_CY} x2={field.bassLine.x2} y2={field.bassLine.y2} class="bass-core" />
				{/if}
				<text x="10" y={UTIL_CY - 3} class="axis-tag">L</text>
				<text x={UTIL_CX} y="10" text-anchor="middle" class="axis-tag">M</text>
				<text x={UTIL_W - 10} y={UTIL_CY - 3} text-anchor="end" class="axis-tag">R</text>
				<text x="6" y="11" class="readout">{monoOn ? 'MONO' : `W ${Math.round(width * 100)}%`}</text>
				<text x={UTIL_W - 6} y="11" text-anchor="end" class="readout">{gainDb > 0 ? `+${gainDb.toFixed(1)}` : gainDb.toFixed(1)} dB</text>
			</svg>
		</div>
		<div class="corr-row" title="Phase correlation: {liveCorrelation.toFixed(2)}">
			<span class="corr-end">-1</span>
			<div class="corr-track">
				<span class="corr-zero"></span>
				<span class="corr-dot" class:warn={phaseWarning} style="left: {corrPct.toFixed(1)}%"></span>
			</div>
			<span class="corr-end">+1</span>
		</div>
	</div>
	<div class="controls-column">
		<div class="top-switches">
			<div class="seg-group" role="group" aria-label="Channel mode">
				{#each MODES as item (item.value)}
					<button
						type="button"
						class="sw-btn"
						aria-pressed={mode === item.value}
						onclick={() => {
							session.dispatch('checkpoint');
							setParam(3, item.value);
						}}
					>
						{item.label}
					</button>
				{/each}
			</div>
			<div class="toggle-row" role="group" aria-label="Utility toggles">
				<button type="button" class="sw-btn" aria-pressed={monoOn} onclick={toggleMono}>MONO</button>
				<button type="button" class="sw-btn" aria-pressed={bassMonoOn} onclick={() => toggleParam(6, bassMonoOn)}>BASS</button>
				<button type="button" class="sw-btn" class:phase-btn={phaseL} aria-pressed={phaseL} title="Invert left phase" onclick={() => toggleParam(7, phaseL)}>ØL</button>
				<button type="button" class="sw-btn" class:phase-btn={phaseR} aria-pressed={phaseR} title="Invert right phase" onclick={() => toggleParam(8, phaseR)}>ØR</button>
				<button type="button" class="sw-btn" aria-pressed={dcOn} title="DC offset filter" onclick={() => toggleParam(9, dcOn)}>DC</button>
			</div>
		</div>
		{#if spec !== null}
			<div class="knobs-row">
				{#if spec.params[0]}
					<Knob spec={spec.params[0]} label="Utility Gain" value={gainDb} automated={isEffectParamAutomated(session.snapshot?.tracks[index], at, 0)} automationColor={accent} onShowAutomation={index === MASTER_TRACK ? undefined : () => session.showAutomationFor(index, { effectParam: { effectIndex: at, paramIndex: 0 } })} onbegin={() => session.dispatch('checkpoint')} oninput={(v) => setParam(0, v)} />
				{/if}
				{#if spec.params[1]}
					<Knob spec={spec.params[1]} label="Utility Width" value={width} disabled={monoOn || mode === 2 || mode === 3} automated={isEffectParamAutomated(session.snapshot?.tracks[index], at, 1)} automationColor={accent} onShowAutomation={index === MASTER_TRACK ? undefined : () => session.showAutomationFor(index, { effectParam: { effectIndex: at, paramIndex: 1 } })} onbegin={() => session.dispatch('checkpoint')} oninput={(v) => setParam(1, v)} />
				{/if}
				{#if spec.params[2]}
					<Knob spec={spec.params[2]} label="Utility Balance" value={balance} automated={isEffectParamAutomated(session.snapshot?.tracks[index], at, 2)} automationColor={accent} onShowAutomation={index === MASTER_TRACK ? undefined : () => session.showAutomationFor(index, { effectParam: { effectIndex: at, paramIndex: 2 } })} onbegin={() => session.dispatch('checkpoint')} oninput={(v) => setParam(2, v)} />
				{/if}
				{#if spec.params[4]}
					<Knob spec={spec.params[4]} label="Utility Bass Mono Frequency" value={bassFreq} disabled={!bassMonoOn || monoOn} automated={isEffectParamAutomated(session.snapshot?.tracks[index], at, 4)} automationColor={accent} onShowAutomation={index === MASTER_TRACK ? undefined : () => session.showAutomationFor(index, { effectParam: { effectIndex: at, paramIndex: 4 } })} onbegin={() => session.dispatch('checkpoint')} oninput={(v) => setParam(4, v)} />
				{/if}
			</div>
		{/if}
	</div>
</div>

<style>
	.utility-view { display: flex; gap: 8px; height: 100%; min-width: 472px; user-select: none; }
	.vis-column { display: flex; flex-direction: column; gap: 4px; width: 196px; flex: none; }
	.scope-box { flex: 1; min-height: 82px; background: #090909; border: 1px solid var(--border); overflow: hidden; }
	.scope-svg { width: 100%; height: 100%; display: block; }
	.grid { fill: none; stroke: var(--grid-major); stroke-width: 0.75; stroke-dasharray: 2 2; }
	.base-line { stroke: var(--border); stroke-width: 0.75; }
	.pulse-arc { fill: none; stroke: var(--fx-accent); stroke-width: 0.75; opacity: 0.25; }
	.stereo-fill { fill: var(--fx-accent); opacity: 0.2; }
	.stereo-stroke { fill: none; stroke: var(--fx-accent); stroke-width: 1.5; }
	.mono-beam { fill: none; stroke: var(--fx-accent); stroke-width: 2; }
	.stereo-fill.warn { fill: var(--amber); }
	.stereo-stroke.warn, .mono-beam.warn { stroke: var(--amber); }
	.bass-core { stroke: var(--text); stroke-width: 2; opacity: 0.75; }
	.axis-tag { font-size: 8px; fill: var(--dim); pointer-events: none; }
	.readout { font-size: 8px; fill: var(--text-subtle); pointer-events: none; }
	.corr-row { display: flex; align-items: center; gap: 4px; height: 14px; padding: 0 2px; background: #090909; border: 1px solid var(--border-subtle); }
	.corr-end { font-size: 8px; color: var(--dim); font-variant-numeric: tabular-nums; }
	.corr-track { position: relative; flex: 1; height: 4px; background: var(--surface); }
	.corr-zero { position: absolute; left: 50%; top: -2px; bottom: -2px; width: 1px; background: var(--border); }
	.corr-dot { position: absolute; top: 50%; width: 6px; height: 6px; background: var(--fx-accent); transform: translate(-50%, -50%); }
	.corr-dot.warn { background: var(--amber); }
	.controls-column { display: flex; flex-direction: column; justify-content: space-between; gap: 6px; flex: none; }
	.top-switches { display: flex; flex-direction: column; gap: 4px; }
	.seg-group, .toggle-row { display: flex; gap: 2px; }
	.sw-btn { flex: 1; height: 20px; padding: 0 6px; font-size: 9px; letter-spacing: 0.08em; background: #090909; border: 1px solid var(--border-subtle); color: var(--dim); cursor: pointer; }
	.sw-btn:hover:not(:disabled) { filter: none; color: var(--text); border-color: var(--border); }
	.sw-btn[aria-pressed='true'] { background: var(--fx-accent); border-color: var(--fx-accent); color: var(--on-green); }
	.sw-btn.phase-btn[aria-pressed='true'] { background: var(--amber); border-color: var(--amber); color: var(--on-green); }
	.knobs-row { display: flex; align-items: center; gap: 4px; }
</style>
