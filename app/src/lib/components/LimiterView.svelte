<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { isEffectParamAutomated } from '$lib/automation';
	import { specFor } from '$lib/chain';
	import { trackColor } from '$lib/palette';
	import { session } from '$lib/session.svelte';
	import { MASTER_TRACK, type EffectView } from '$lib/wire';
	import Knob from './Knob.svelte';

	interface Props {
		effect: EffectView;
		index: number;
		at: number;
	}

	let { effect, index, at }: Props = $props();

	const W = 210;
	const H = 104;
	const HISTORY = 48;

	const catalog = $derived(session.snapshot?.effectCatalog ?? []);
	const spec = $derived(specFor(catalog, effect.kind));
	const accent = $derived(
		index === MASTER_TRACK
			? 'var(--green)'
			: trackColor(session.snapshot?.tracks[index]?.colorIndex ?? 0)
	);
	const gainDb = $derived(effect.params[0] ?? 0);
	const ceilingDb = $derived(effect.params[1] ?? -0.3);
	const releaseMs = $derived(effect.params[2] ?? 100);

	const level = $derived.by(() => {
		if (index === MASTER_TRACK) {
			return Math.max(
				session.snapshot?.masterLevelL ?? session.snapshot?.masterLevel ?? 0,
				session.snapshot?.masterLevelR ?? 0
			);
		}
		return session.snapshot?.tracks[index]?.level ?? 0;
	});

	let grHistory = $state<number[]>(new Array(HISTORY).fill(0));
	let currentGrDb = $state(0);
	let animId: number | null = null;
	let destroyed = false;

	function animate(): void {
		if (destroyed) return;
		const inDb = level > 1e-4 ? 20 * Math.log10(level) + gainDb : -60;
		const targetGr = inDb > ceilingDb ? Math.min(24, inDb - ceilingDb) : 0;
		const coeff = targetGr > currentGrDb ? 0.55 : Math.max(0.05, Math.min(0.4, 25 / Math.max(10, releaseMs)));
		currentGrDb = currentGrDb + (targetGr - currentGrDb) * coeff;
		if (currentGrDb < 0.02) currentGrDb = 0;

		const next = grHistory.slice(1);
		next.push(currentGrDb);
		grHistory = next;
		animId = requestAnimationFrame(animate);
	}

	onMount(() => {
		animId = requestAnimationFrame(animate);
	});

	onDestroy(() => {
		destroyed = true;
		if (animId !== null) cancelAnimationFrame(animId);
	});

	const ceilingY = $derived(8 + (Math.max(0, Math.min(12, -ceilingDb)) / 12) * (H - 22));
	const grPath = $derived.by(() => {
		let d = `M 0 0`;
		for (let i = 0; i < grHistory.length; i++) {
			const x = (i / (grHistory.length - 1)) * W;
			const y = (Math.min(18, grHistory[i]) / 18) * (H - 14);
			d += ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
		}
		return `${d} L ${W} 0 Z`;
	});

	const grLine = $derived.by(() => {
		let d = '';
		for (let i = 0; i < grHistory.length; i++) {
			const x = (i / (grHistory.length - 1)) * W;
			const y = (Math.min(18, grHistory[i]) / 18) * (H - 14);
			d += i === 0 ? `M ${x.toFixed(1)} ${y.toFixed(1)}` : ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
		}
		return d;
	});

	const grBarPct = $derived(Math.min(100, (currentGrDb / 18) * 100));

	function setParam(param: number, value: number): void {
		session.queueEffectParam(index, at, param, value);
	}
</script>

<div class="limiter-view" style="--fx-accent: {accent}">
	<div class="meter-row">
		<div class="graph-box">
			<svg viewBox="0 0 {W} {H}" class="gr-svg" aria-label="Limiter gain reduction history">
				{#each [0.33, 0.66] as frac (frac)}
					<line x1="0" y1={frac * H} x2={W} y2={frac * H} class="grid-line" />
				{/each}
				<line x1="0" y1={ceilingY} x2={W} y2={ceilingY} class="ceil-line" />
				<path d={grPath} class="gr-fill" />
				<path d={grLine} class="gr-stroke" />
				<text x="4" y={Math.max(10, ceilingY - 3)} class="svg-label">CEIL {ceilingDb.toFixed(1)} dB</text>
				<text x={W - 4} y={H - 4} text-anchor="end" class="gr-readout">
					{currentGrDb > 0.05 ? `-${currentGrDb.toFixed(1)} dB GR` : '0.0 dB GR'}
				</text>
			</svg>
		</div>
		<div class="gr-strip" title="Gain reduction">
			<div class="gr-bar" style="height: {grBarPct}%"></div>
		</div>
	</div>

	{#if spec !== null}
		<div class="knobs">
			{#each spec.params as param, p (param.name)}
				<Knob
					spec={param}
					label={param.name}
					value={effect.params[p] ?? param.default}
					automated={isEffectParamAutomated(session.snapshot?.tracks[index], at, p)}
					automationColor={accent}
					onShowAutomation={index === MASTER_TRACK
						? undefined
						: () =>
								session.showAutomationFor(index, {
									effectParam: { effectIndex: at, paramIndex: p }
								})}
					onbegin={() => session.dispatch('checkpoint')}
					oninput={(value) => setParam(p, value)}
				/>
			{/each}
		</div>
	{/if}
</div>

<style>
	.limiter-view {
		display: flex;
		flex-direction: column;
		gap: 6px;
		height: 100%;
		min-width: 228px;
	}

	.meter-row {
		display: flex;
		gap: 4px;
		flex: 1;
		min-height: 72px;
	}

	.graph-box {
		flex: 1;
		background: #090909;
		border: 1px solid var(--border-subtle);
		overflow: hidden;
	}

	.gr-svg {
		width: 100%;
		height: 100%;
		display: block;
	}

	.grid-line {
		stroke: var(--grid-minor);
		stroke-width: 0.75;
		stroke-dasharray: 2 2;
	}

	.ceil-line {
		stroke: var(--fx-accent);
		stroke-width: 1;
		stroke-dasharray: 3 2;
		opacity: 0.8;
	}

	.gr-fill {
		fill: var(--amber);
		opacity: 0.24;
	}

	.gr-stroke {
		fill: none;
		stroke: var(--amber);
		stroke-width: 1.5;
	}

	.svg-label {
		font-size: 8px;
		fill: var(--dim);
	}

	.gr-readout {
		font-size: 9px;
		fill: var(--amber);
	}

	.gr-strip {
		width: 8px;
		background: #090909;
		border: 1px solid var(--border-subtle);
		position: relative;
		overflow: hidden;
	}

	.gr-bar {
		position: absolute;
		top: 0;
		left: 0;
		right: 0;
		background: var(--amber);
		transition: height 40ms linear;
	}

	.knobs {
		display: flex;
		align-items: center;
		justify-content: space-around;
		gap: 4px;
		flex: none;
	}
</style>
