<script lang="ts">
	import { isEffectParamAutomated } from '$lib/automation';
	import { specFor } from '$lib/chain';
	import { formatFreq, freqToX, xToFreq } from '$lib/eqEight';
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
	const H = 96;
	const MODES = ['LP', 'HP', 'BP'];

	const catalog = $derived(session.snapshot?.effectCatalog ?? []);
	const spec = $derived(specFor(catalog, effect.kind));
	const accent = $derived(
		index === MASTER_TRACK
			? 'var(--green)'
			: trackColor(session.snapshot?.tracks[index]?.colorIndex ?? 0)
	);
	const mode = $derived(Math.round(effect.params[0] ?? 0));
	const cutoff = $derived(effect.params[1] ?? 2000);
	const resonance = $derived(effect.params[2] ?? 0.2);

	let svgEl = $state<SVGSVGElement | null>(null);
	let dragging = $state(false);

	function responseDb(freq: number): number {
		const ratio = freq / Math.max(20, cutoff);
		const q = 0.707 + resonance * 9.0;
		const r2 = ratio * ratio;
		const denomRe = 1 - r2;
		const denomIm = ratio / q;
		const denomMag = Math.sqrt(denomRe * denomRe + denomIm * denomIm);
		let mag = 1;
		if (mode === 0) {
			mag = 1 / Math.max(1e-4, denomMag);
		} else if (mode === 1) {
			mag = r2 / Math.max(1e-4, denomMag);
		} else {
			mag = (ratio / q) / Math.max(1e-4, denomMag);
		}
		return Math.max(-24, Math.min(18, 20 * Math.log10(Math.max(1e-4, mag))));
	}

	function dbToY(db: number): number {
		return 8 + ((18 - db) / 42) * (H - 16);
	}

	const curvePath = $derived.by(() => {
		const steps = 64;
		let d = '';
		for (let i = 0; i <= steps; i++) {
			const x = (i / steps) * W;
			const f = xToFreq(x, W);
			const y = dbToY(responseDb(f));
			d += i === 0 ? `M ${x.toFixed(1)} ${y.toFixed(1)}` : ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
		}
		return d;
	});

	const areaPath = $derived(`${curvePath} L ${W} ${H} L 0 ${H} Z`);
	const nodeX = $derived(freqToX(cutoff, W));
	const nodeY = $derived(dbToY(responseDb(cutoff)));

	function setParam(param: number, value: number): void {
		session.queueEffectParam(index, at, param, value);
	}

	function updateFromPointer(event: PointerEvent): void {
		if (!svgEl) return;
		const rect = svgEl.getBoundingClientRect();
		const x = Math.max(0, Math.min(W, ((event.clientX - rect.left) / rect.width) * W));
		const y = Math.max(0, Math.min(H, ((event.clientY - rect.top) / rect.height) * H));
		const nextFreq = Math.max(20, Math.min(20000, xToFreq(x, W)));
		const nextRes = Math.max(0, Math.min(1, 1 - y / H));
		setParam(1, nextFreq);
		setParam(2, nextRes);
	}

	function onPointerDown(event: PointerEvent): void {
		if (event.button !== 0) return;
		session.dispatch('checkpoint');
		dragging = true;
		(event.currentTarget as Element).setPointerCapture(event.pointerId);
		updateFromPointer(event);
	}

	function onPointerMove(event: PointerEvent): void {
		if (!dragging) return;
		updateFromPointer(event);
	}

	function onPointerUp(): void {
		dragging = false;
	}
</script>

<div class="filter-view" style="--fx-accent: {accent}">
	<div class="graph-box">
		<svg
			bind:this={svgEl}
			viewBox="0 0 {W} {H}"
			class="filter-svg"
			role="application"
			aria-label="Filter frequency response"
			onpointerdown={onPointerDown}
			onpointermove={onPointerMove}
			onpointerup={onPointerUp}
			onpointercancel={onPointerUp}
		>
			{#each [100, 1000, 10000] as hz (hz)}
				<line x1={freqToX(hz, W)} y1="0" x2={freqToX(hz, W)} y2={H} class="grid-line" />
			{/each}
			<line x1="0" y1={dbToY(0)} x2={W} y2={dbToY(0)} class="zero-line" />
			<path d={areaPath} class="curve-fill" />
			<path d={curvePath} class="curve-stroke" />
			<circle cx={nodeX} cy={nodeY} r="4.5" class="node" />
			<text x="4" y={H - 4} class="readout">{MODES[mode] ?? 'LP'} {formatFreq(cutoff)}</text>
			<text x={W - 4} y={H - 4} text-anchor="end" class="readout">Q {(resonance * 100).toFixed(0)}%</text>
		</svg>
	</div>

	<div class="controls">
		<div class="mode-seg" role="group" aria-label="Filter mode">
			{#each MODES as label, m (label)}
				<button
					type="button"
					class="mode-btn"
					aria-pressed={mode === m}
					onclick={() => {
						session.dispatch('checkpoint');
						setParam(0, m);
					}}
				>
					{label}
				</button>
			{/each}
		</div>
		{#if spec !== null}
			<div class="knobs">
				{#each [1, 2] as p (p)}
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
</div>

<style>
	.filter-view { display: flex; flex-direction: column; gap: 6px; height: 100%; min-width: 214px; }
	.graph-box { flex: 1; min-height: 70px; background: #090909; border: 1px solid var(--border-subtle); overflow: hidden; }
	.filter-svg { width: 100%; height: 100%; display: block; cursor: crosshair; }
	.grid-line { stroke: var(--grid-minor); stroke-width: 0.75; stroke-dasharray: 2 2; }
	.zero-line { stroke: var(--grid-major); stroke-width: 0.75; stroke-dasharray: 2 2; }
	.curve-fill { fill: var(--fx-accent); opacity: 0.16; }
	.curve-stroke { fill: none; stroke: var(--fx-accent); stroke-width: 1.5; }
	.node { fill: var(--fx-accent); stroke: #090909; stroke-width: 1.5; }
	.readout { font-size: 8px; fill: var(--dim); pointer-events: none; }
	.controls { display: flex; align-items: center; justify-content: space-between; gap: 6px; flex: none; }
	.mode-seg { display: flex; flex-direction: column; gap: 2px; }
	.mode-btn { height: 20px; padding: 0 6px; font-size: 9px; color: var(--dim); background: #090909; border: 1px solid var(--border-subtle); cursor: pointer; }
	.mode-btn:hover:not(:disabled) { filter: none; color: var(--text); border-color: var(--border); }
	.mode-btn[aria-pressed='true'] { color: var(--on-green); background: var(--fx-accent); border-color: var(--fx-accent); }
	.knobs { display: flex; align-items: center; gap: 6px; }
</style>
