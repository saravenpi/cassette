<script lang="ts">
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

	const W = 132;
	const H = 96;
	const MODELS = ['Tape', 'Tube', 'Console', 'Diode'];

	const catalog = $derived(session.snapshot?.effectCatalog ?? []);
	const spec = $derived(specFor(catalog, effect.kind));
	const accent = $derived(
		index === MASTER_TRACK
			? 'var(--green)'
			: trackColor(session.snapshot?.tracks[index]?.colorIndex ?? 0)
	);
	const driveDb = $derived(effect.params[0] ?? 6);
	const mix = $derived(effect.params[2] ?? 1);
	const model = $derived(Math.round(effect.params[3] ?? 0));

	function shape(x: number): number {
		const drive = Math.pow(10, driveDb / 20);
		const d = x * drive;
		let wet = d;
		if (model === 0) {
			wet = Math.tanh(d);
		} else if (model === 1) {
			wet = d >= 0 ? Math.tanh(d * 1.15) : d / (1 + Math.abs(d) * 0.85);
		} else if (model === 2) {
			wet = (2 / Math.PI) * Math.atan(d * 1.3);
		} else {
			wet = d >= 0 ? Math.tanh(d * 1.6) : Math.tanh(d * 0.7);
		}
		return Math.max(-1, Math.min(1, x * (1 - mix) + wet * mix));
	}

	const curvePath = $derived.by(() => {
		const steps = 48;
		let d = '';
		for (let i = 0; i <= steps; i++) {
			const norm = (i / steps) * 2 - 1;
			const x = 6 + ((norm + 1) * 0.5) * (W - 12);
			const y = 6 + ((1 - shape(norm)) * 0.5) * (H - 12);
			d += i === 0 ? `M ${x.toFixed(1)} ${y.toFixed(1)}` : ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
		}
		return d;
	});

	function setParam(param: number, value: number): void {
		session.queueEffectParam(index, at, param, value);
	}
</script>

<div class="saturator-view" style="--fx-accent: {accent}">
	<div class="top-row">
		<div class="graph-box">
			<svg viewBox="0 0 {W} {H}" class="shaper-svg" aria-label="Saturator transfer curve">
				<line x1="6" y1={H / 2} x2={W - 6} y2={H / 2} class="axis" />
				<line x1={W / 2} y1="6" x2={W / 2} y2={H - 6} class="axis" />
				<line x1="6" y1={H - 6} x2={W - 6} y2="6" class="unity" />
				<path d={curvePath} class="curve" />
				<text x="6" y="13" class="tag">{MODELS[model] ?? 'Tape'}</text>
			</svg>
		</div>
		<div class="model-col" role="group" aria-label="Saturation model">
			{#each MODELS as label, m (label)}
				<button
					type="button"
					class="model-btn"
					aria-pressed={model === m}
					onclick={() => {
						session.dispatch('checkpoint');
						setParam(3, m);
					}}
				>
					{label}
				</button>
			{/each}
		</div>
	</div>

	{#if spec !== null}
		<div class="knobs">
			{#each [0, 1, 2, 4] as p (p)}
				{#if spec.params[p]}
					<Knob
						spec={spec.params[p]}
						label={spec.params[p].name}
						value={effect.params[p] ?? spec.params[p].default}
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
				{/if}
			{/each}
		</div>
	{/if}
</div>

<style>
	.saturator-view {
		display: flex;
		flex-direction: column;
		gap: 6px;
		height: 100%;
		min-width: 218px;
	}

	.top-row {
		display: flex;
		gap: 6px;
		flex: 1;
		min-height: 70px;
	}

	.graph-box {
		flex: 1;
		background: #090909;
		border: 1px solid var(--border-subtle);
		overflow: hidden;
	}

	.shaper-svg {
		width: 100%;
		height: 100%;
		display: block;
	}

	.axis {
		stroke: var(--grid-minor);
		stroke-width: 0.75;
		stroke-dasharray: 2 2;
	}

	.unity {
		stroke: var(--grid-major);
		stroke-width: 0.75;
		stroke-dasharray: 2 2;
	}

	.curve {
		fill: none;
		stroke: var(--fx-accent);
		stroke-width: 1.75;
	}

	.tag {
		font-size: 8px;
		fill: var(--dim);
	}

	.model-col {
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		gap: 2px;
	}

	.model-btn {
		height: 20px;
		padding: 0 6px;
		font-size: 9px;
		color: var(--dim);
		background: #090909;
		border: 1px solid var(--border-subtle);
		cursor: pointer;
	}

	.model-btn:hover:not(:disabled) {
		filter: none;
		color: var(--text);
		border-color: var(--border);
	}

	.model-btn[aria-pressed='true'] {
		color: var(--on-green);
		background: var(--fx-accent);
		border-color: var(--fx-accent);
	}

	.knobs {
		display: flex;
		align-items: center;
		justify-content: space-around;
		gap: 2px;
		flex: none;
	}
</style>
