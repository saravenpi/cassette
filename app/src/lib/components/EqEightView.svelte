<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { scope } from '$lib/api';
	import {
		clampBandQ,
		computeCompositeCurve,
		computeScopeSpectrum,
		EQ_FILTER_TYPES,
		fineDragScale,
		formatFreq,
		FREQ_GRID,
		freqToX,
		GAIN_GRID,
		gainToY,
		isBandActive,
		unpackBands,
		xToFreq,
		yToGain,
		type EqBand
	} from '$lib/eqEight';
	import { isEffectParamAutomated } from '$lib/automation';
	import { specFor } from '$lib/chain';
	import { trackColor } from '$lib/palette';
	import { session } from '$lib/session.svelte';
	import { MASTER_TRACK, type EffectView } from '$lib/wire';
	import Knob from './Knob.svelte';

	const SPECTRUM_BINS = 36;

	interface Props {
		effect: EffectView;
		index: number;
		at: number;
	}

	let { effect, index, at }: Props = $props();

	let displayWidth = $state(380);
	let displayHeight = $state(130);
	const WIDTH = $derived(Math.max(120, displayWidth));
	const HEIGHT = $derived(Math.max(80, displayHeight));

	let selectedBand = $state(2);
	let dragging = $state<{
		band: number;
		startX: number;
		startY: number;
		startFreq: number;
		startGain: number;
		startQ: number;
		startFine: boolean;
	} | null>(null);
	let svgElem = $state<SVGSVGElement | null>(null);
	let lastWheelAt = 0;

	const catalog = $derived(session.snapshot?.effectCatalog ?? []);
	const spec = $derived(specFor(catalog, effect.kind));
	const bands = $derived(unpackBands(effect.params));
	const curve = $derived(computeCompositeCurve(bands, WIDTH, HEIGHT));
	const currentBand = $derived(bands[selectedBand] ?? bands[0]);
	const accentColor = $derived.by(() => {
		if (index === MASTER_TRACK) return 'var(--silver)';
		const colorIndex = session.snapshot?.tracks[index]?.colorIndex;
		return colorIndex !== undefined ? trackColor(colorIndex) : 'var(--silver)';
	});
	const curveGradId = $derived(`eq-curve-grad-${index}-${at}`);
	const specGradId = $derived(`eq-spec-grad-${index}-${at}`);

	const freqSpec = $derived(spec?.params[selectedBand * 4]);
	const gainSpec = $derived(spec?.params[selectedBand * 4 + 1]);
	const qSpec = $derived(spec?.params[selectedBand * 4 + 2]);

	let spectrum = $state<number[]>(new Array(SPECTRUM_BINS).fill(0));
	let peakSpectrum = $state<number[]>(new Array(SPECTRUM_BINS).fill(0));
	let hover = $state<{ x: number; y: number; freq: number; gain: number } | null>(null);
	let animId: number | null = null;
	let latestSpectrum: number[] | null = null;
	let waitingScope = false;
	let destroyed = false;

	const currentLevel = $derived.by(() => {
		if (index === MASTER_TRACK) {
			return session.snapshot?.masterLevel ?? 0;
		}
		return session.snapshot?.tracks[index]?.level ?? 0;
	});

	const isPlaying = $derived(session.snapshot?.playing ?? false);
	const activeScope = $derived(
		isPlaying && (index === session.snapshot?.cursor.track || currentLevel > 0.002)
	);

	function animateSpectrum(): void {
		if (destroyed) return;
		const active = activeScope;
		if (active && !waitingScope) {
			waitingScope = true;
			scope()
				.then((frames) => {
					if (!destroyed) {
						latestSpectrum = computeScopeSpectrum(
							frames,
							session.snapshot?.sampleRate ?? 44100,
							SPECTRUM_BINS
						);
					}
				})
				.catch(() => {})
				.finally(() => {
					waitingScope = false;
				});
		} else if (!active) {
			latestSpectrum = null;
		}

		const next = spectrum.slice();
		const nextPeak = peakSpectrum.slice();
		for (let i = 0; i < SPECTRUM_BINS; i++) {
			if (active && latestSpectrum !== null) {
				const target = latestSpectrum[i] ?? 0;
				next[i] += (target - next[i]) * 0.3;
				nextPeak[i] = Math.max(next[i], nextPeak[i] * 0.985);
			} else {
				next[i] *= 0.84;
				nextPeak[i] *= 0.94;
				if (next[i] < 0.0005) next[i] = 0;
				if (nextPeak[i] < 0.0005) nextPeak[i] = 0;
			}
		}
		spectrum = next;
		peakSpectrum = nextPeak;
		animId = requestAnimationFrame(animateSpectrum);
	}

	onMount(() => {
		animId = requestAnimationFrame(animateSpectrum);
	});

	onDestroy(() => {
		destroyed = true;
		if (animId !== null) cancelAnimationFrame(animId);
		stopDrag();
	});

	const spectrumPath = $derived.by(() => {
		if (spectrum.every((v) => v < 0.001)) return '';
		const pts: [number, number][] = [];
		for (let i = 0; i < SPECTRUM_BINS; i++) {
			const frac = i / (SPECTRUM_BINS - 1);
			const f = 30 * Math.pow(18000 / 30, frac);
			const x = freqToX(f, WIDTH);
			const amp = Math.min(1.0, spectrum[i]);
			const y = HEIGHT - amp * (HEIGHT - 10);
			pts.push([x, y]);
		}
		let d = `M ${pts[0][0].toFixed(1)} ${HEIGHT}`;
		d += ` L ${pts[0][0].toFixed(1)} ${pts[0][1].toFixed(1)}`;
		for (let i = 1; i < pts.length; i++) {
			d += ` L ${pts[i][0].toFixed(1)} ${pts[i][1].toFixed(1)}`;
		}
		d += ` L ${pts[pts.length - 1][0].toFixed(1)} ${HEIGHT} Z`;
		return d;
	});

	const peakSpectrumLine = $derived.by(() => {
		if (peakSpectrum.every((v) => v < 0.002)) return '';
		let d = '';
		for (let i = 0; i < SPECTRUM_BINS; i++) {
			const frac = i / (SPECTRUM_BINS - 1);
			const f = 30 * Math.pow(18000 / 30, frac);
			const x = freqToX(f, WIDTH);
			const amp = Math.min(1.0, peakSpectrum[i]);
			const y = HEIGHT - amp * (HEIGHT - 10);
			d += i === 0 ? `M ${x.toFixed(1)} ${y.toFixed(1)}` : ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
		}
		return d;
	});

	function onSvgPointerMove(event: PointerEvent): void {
		if (!svgElem) return;
		const rect = svgElem.getBoundingClientRect();
		const x = Math.max(0, Math.min(WIDTH, ((event.clientX - rect.left) / rect.width) * WIDTH));
		const y = Math.max(0, Math.min(HEIGHT, ((event.clientY - rect.top) / rect.height) * HEIGHT));
		hover = { x, y, freq: xToFreq(x, WIDTH), gain: yToGain(y, HEIGHT) };
	}

	function onSvgPointerLeave(): void {
		hover = null;
	}

	function nodePos(band: EqBand): { x: number; y: number } {
		const x = freqToX(band.freq, WIDTH);
		const y = band.type === 0 || band.type === 4 || band.type === 5 ? gainToY(0, HEIGHT) : gainToY(band.gain, HEIGHT);
		return { x, y };
	}

	function onNodePointerDown(event: PointerEvent, b: number): void {
		if (event.button !== 0) return;
		selectedBand = b;
		if (event.detail === 2) return;
		session.dispatch('checkpoint');
		event.preventDefault();
		event.stopPropagation();
		const band = bands[b];
		dragging = {
			band: b,
			startX: event.clientX,
			startY: event.clientY,
			startFreq: band?.freq ?? 1000,
			startGain: band?.gain ?? 0,
			startQ: band?.q ?? 1.0,
			startFine: event.shiftKey
		};
		window.addEventListener('pointermove', onPointerMove);
		window.addEventListener('pointerup', onPointerUp);
		window.addEventListener('pointercancel', onPointerUp);
	}

	function onPointerMove(event: PointerEvent): void {
		if (dragging === null || svgElem === null) return;
		const rect = svgElem.getBoundingClientRect();
		if (rect.width <= 0 || rect.height <= 0) return;
		const b = dragging.band;
		const band = bands[b];
		if (!band) return;

		if (event.shiftKey !== dragging.startFine) {
			dragging = {
				band: b,
				startX: event.clientX,
				startY: event.clientY,
				startFreq: band.freq,
				startGain: band.gain,
				startQ: band.q,
				startFine: event.shiftKey
			};
		}

		const scale = fineDragScale(event.shiftKey);
		const dxSvg = ((event.clientX - dragging.startX) / rect.width) * WIDTH * scale;
		const dySvg = ((event.clientY - dragging.startY) / rect.height) * HEIGHT * scale;
		const anchorX = freqToX(dragging.startFreq, WIDTH);
		const newFreq = Math.round(xToFreq(Math.max(0, Math.min(WIDTH, anchorX + dxSvg)), WIDTH));
		session.queueEffectParam(index, at, b * 4, newFreq);

		if (band.type === 0 || band.type === 4) {
			const dy = (dragging.startY - event.clientY) * scale;
			const newQ = clampBandQ(dragging.startQ * (1 + dy * 0.01));
			session.queueEffectParam(index, at, b * 4 + 2, newQ);
		} else if (band.type !== 5) {
			const anchorY = gainToY(dragging.startGain, HEIGHT);
			const newGain = +yToGain(Math.max(0, Math.min(HEIGHT, anchorY + dySvg)), HEIGHT).toFixed(1);
			session.queueEffectParam(index, at, b * 4 + 1, newGain);
		}
	}

	function onPointerUp(): void {
		stopDrag();
	}

	function stopDrag(): void {
		dragging = null;
		window.removeEventListener('pointermove', onPointerMove);
		window.removeEventListener('pointerup', onPointerUp);
		window.removeEventListener('pointercancel', onPointerUp);
	}

	function onNodeDoubleClick(event: MouseEvent, b: number): void {
		event.preventDefault();
		event.stopPropagation();
		const band = bands[b];
		if (!band) return;
		selectedBand = b;
		session.dispatch('checkpoint');
		if (band.type === 0 || band.type === 4 || band.type === 5) {
			session.queueEffectParam(index, at, b * 4 + 2, 1.0);
		} else {
			session.queueEffectParam(index, at, b * 4 + 1, 0);
		}
	}

	function onNodeKeyDown(event: KeyboardEvent, b: number): void {
		const band = bands[b];
		if (!band) return;
		if (event.key === 'Enter' || event.key === ' ') {
			event.preventDefault();
			event.stopPropagation();
			selectedBand = b;
			return;
		}
		if (
			event.key !== 'ArrowLeft' &&
			event.key !== 'ArrowRight' &&
			event.key !== 'ArrowUp' &&
			event.key !== 'ArrowDown'
		) {
			return;
		}
		event.preventDefault();
		event.stopPropagation();
		selectedBand = b;
		if (!event.repeat) session.dispatch('checkpoint');
		const bFreqSpec = spec?.params[b * 4];
		const bGainSpec = spec?.params[b * 4 + 1];
		if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
			const factor = event.shiftKey ? 1.01 : 1.06;
			const raw = event.key === 'ArrowRight' ? band.freq * factor : band.freq / factor;
			const minF = bFreqSpec?.min ?? 20;
			const maxF = bFreqSpec?.max ?? 20000;
			const nextFreq = Math.max(minF, Math.min(maxF, Math.round(raw)));
			session.queueEffectParam(index, at, b * 4, nextFreq);
			return;
		}
		const dir = event.key === 'ArrowUp' ? 1 : -1;
		if (band.type === 0 || band.type === 4) {
			const qFactor = event.shiftKey ? 1.02 : 1.08;
			const nextQ = clampBandQ(dir > 0 ? band.q * qFactor : band.q / qFactor);
			session.queueEffectParam(index, at, b * 4 + 2, nextQ);
		} else if (band.type !== 5) {
			const step = event.shiftKey ? 0.1 : 0.5;
			const minG = bGainSpec?.min ?? -24;
			const maxG = bGainSpec?.max ?? 24;
			const nextGain = Number(Math.max(minG, Math.min(maxG, band.gain + dir * step)).toFixed(1));
			session.queueEffectParam(index, at, b * 4 + 1, nextGain);
		}
	}

	function onBandWheel(event: WheelEvent, b: number): void {
		if (event.deltaY === 0) return;
		event.preventDefault();
		event.stopPropagation();
		const band = bands[b];
		if (!band) return;
		const now = performance.now();
		if (now - lastWheelAt > 300) {
			session.dispatch('checkpoint');
		}
		lastWheelAt = now;
		const factor = event.deltaY > 0 ? 0.92 : 1.08;
		const nextQ = clampBandQ(band.q * factor);
		session.queueEffectParam(index, at, b * 4 + 2, nextQ);
	}

	function commitParamInput(
		input: HTMLInputElement,
		offset: number,
		fallback: number,
		min: number,
		max: number,
		decimals: number
	): void {
		const raw = input.value.trim();
		const parsed = raw === '' ? Number.NaN : Number(raw);
		if (!Number.isFinite(parsed)) {
			input.value = String(fallback);
			return;
		}
		const clamped = Math.max(min, Math.min(max, Number(parsed.toFixed(decimals))));
		input.value = String(clamped);
		session.dispatch('checkpoint');
		session.queueEffectParam(index, at, selectedBand * 4 + offset, clamped);
	}

	function onParamKeyDown(event: KeyboardEvent, currentValue: number): void {
		event.stopPropagation();
		const target = event.currentTarget;
		if (!(target instanceof HTMLInputElement)) return;
		if (event.key === 'Enter') {
			target.blur();
		} else if (event.key === 'Escape') {
			target.value = String(currentValue);
			target.blur();
		}
	}

	function setBandType(t: number): void {
		session.dispatch('checkpoint');
		session.queueEffectParam(index, at, selectedBand * 4 + 3, t);
	}
</script>

<div
	class="eq-eight"
	style="--eq-color: {accentColor}"
	role="region"
	aria-label="EQ Eight visual equalizer"
>
	<div class="display" bind:clientWidth={displayWidth} bind:clientHeight={displayHeight}>
		<svg
			bind:this={svgElem}
			viewBox="0 0 {WIDTH} {HEIGHT}"
			class="display-svg"
			role="img"
			aria-label="EQ Eight frequency response and spectrum"
			onwheel={(e) => onBandWheel(e, selectedBand)}
			onpointermove={onSvgPointerMove}
			onpointerleave={onSvgPointerLeave}
		>
			<defs>
				<linearGradient id={curveGradId} x1="0" y1="0" x2="0" y2="1">
					<stop offset="0%" stop-color={accentColor} stop-opacity="0.32" />
					<stop offset="100%" stop-color={accentColor} stop-opacity="0.02" />
				</linearGradient>
				<linearGradient id={specGradId} x1="0" y1="0" x2="0" y2="1">
					<stop offset="0%" stop-color={accentColor} stop-opacity="0.24" />
					<stop offset="100%" stop-color={accentColor} stop-opacity="0.02" />
				</linearGradient>
			</defs>

			<g class="grid-horizontal">
				{#each GAIN_GRID as gain}
					{@const y = gainToY(gain, HEIGHT)}
					<line
						x1="0"
						y1={y}
						x2={WIDTH}
						y2={y}
						class="grid-line"
						class:zero={gain === 0}
					/>
					<text x={WIDTH - 4} y={y - 2} class="grid-label gain-label">
						{gain > 0 ? `+${gain}` : `${gain}`}
					</text>
				{/each}
			</g>

			<g class="grid-vertical">
				{#each FREQ_GRID as freq}
					{@const x = freqToX(freq, WIDTH)}
					<line x1={x} y1="0" x2={x} y2={HEIGHT} class="grid-line" />
					<text x={x} y={HEIGHT - 4} class="grid-label freq-label">
						{formatFreq(freq)}
					</text>
				{/each}
			</g>

			{#if spectrumPath}
				<path d={spectrumPath} fill="url(#{specGradId})" />
			{/if}
			{#if peakSpectrumLine}
				<path d={peakSpectrumLine} class="spectrum-peak" />
			{/if}
			{#if hover !== null}
				<line x1={hover.x} y1="0" x2={hover.x} y2={HEIGHT} class="crosshair" />
				<line x1="0" y1={hover.y} x2={WIDTH} y2={hover.y} class="crosshair" />
				<text x="6" y="12" class="hover-readout">
					{formatFreq(hover.freq)} · {hover.gain >= 0 ? '+' : ''}{hover.gain.toFixed(1)} dB
				</text>
			{/if}

			{#if curve.area}
				<path d={curve.area} fill="url(#{curveGradId})" />
			{/if}

			{#if curve.path}
				<path d={curve.path} class="eq-curve" />
			{/if}

			<g class="nodes">
				{#each bands as band, b (b)}
					{@const pos = nodePos(band)}
					<g
						class="node"
						class:selected={selectedBand === b}
						class:active={isBandActive(band)}
						transform="translate({pos.x.toFixed(1)}, {pos.y.toFixed(1)})"
						onpointerdown={(e) => onNodePointerDown(e, b)}
						ondblclick={(e) => onNodeDoubleClick(e, b)}
						onwheel={(e) => onBandWheel(e, b)}
						onkeydown={(e) => onNodeKeyDown(e, b)}
						role="button"
						tabindex="0"
						aria-label="Band {b + 1}"
					>
						<circle r="9" class="node-bg" />
						<circle r="8" class="node-ring" />
						<text dy="3.5" class="node-text">{b + 1}</text>
					</g>
				{/each}
			</g>
		</svg>
	</div>

	<div class="controls-bar">
		<div class="band-selector" role="tablist" aria-label="Select band">
			{#each [1, 2, 3, 4, 5, 6, 7, 8] as num, b}
				<button
					type="button"
					role="tab"
					class="band-toggle"
					class:selected={selectedBand === b}
					class:active={isBandActive(bands[b])}
					onclick={() => (selectedBand = b)}
					aria-selected={selectedBand === b}
				>
					<span class="active-dot"></span>
					<span class="band-num">{num}</span>
				</button>
			{/each}
		</div>

		<div class="band-strip">
			<div class="types-row">
				{#each EQ_FILTER_TYPES as typeName, t}
					<button
						type="button"
						class="type-pill"
						class:selected={currentBand.type === t}
						onclick={() => setBandType(t)}
					>
						{typeName}
					</button>
				{/each}
			</div>

			<div class="dials-row">
				{#if freqSpec}
					<div class="dial-cell">
						<Knob
							spec={freqSpec}
							value={currentBand.freq}
							label="Band {selectedBand + 1} Freq"
							automated={isEffectParamAutomated(session.snapshot?.tracks[index], at, selectedBand * 4)}
							automationColor={accentColor}
							onShowAutomation={index === MASTER_TRACK
								? undefined
								: () =>
										session.showAutomationFor(index, {
											effectParam: { effectIndex: at, paramIndex: selectedBand * 4 }
										})}
							onbegin={() => session.dispatch('checkpoint')}
							oninput={(val) => session.queueEffectParam(index, at, selectedBand * 4, val)}
						/>
						<input
							type="number"
							class="param-input"
							aria-label="Band {selectedBand + 1} Freq value"
							min={freqSpec.min}
							max={freqSpec.max}
							step="1"
							value={Math.round(currentBand.freq)}
							onchange={(e) =>
								commitParamInput(
									e.currentTarget,
									0,
									Math.round(currentBand.freq),
									freqSpec.min,
									freqSpec.max,
									0
								)}
							onkeydown={(e) => onParamKeyDown(e, Math.round(currentBand.freq))}
						/>
					</div>
				{/if}

				{#if gainSpec}
					<div class="dial-cell">
						<Knob
							spec={gainSpec}
							value={currentBand.gain}
							disabled={currentBand.type === 0 || currentBand.type === 4 || currentBand.type === 5}
							label="Band {selectedBand + 1} Gain"
							automated={isEffectParamAutomated(
								session.snapshot?.tracks[index],
								at,
								selectedBand * 4 + 1
							)}
							automationColor={accentColor}
							onShowAutomation={index === MASTER_TRACK
								? undefined
								: () =>
										session.showAutomationFor(index, {
											effectParam: { effectIndex: at, paramIndex: selectedBand * 4 + 1 }
										})}
							onbegin={() => session.dispatch('checkpoint')}
							oninput={(val) => session.queueEffectParam(index, at, selectedBand * 4 + 1, val)}
						/>
						<input
							type="number"
							class="param-input"
							aria-label="Band {selectedBand + 1} Gain value"
							min={gainSpec.min}
							max={gainSpec.max}
							step="0.1"
							disabled={currentBand.type === 0 || currentBand.type === 4 || currentBand.type === 5}
							value={Number(currentBand.gain.toFixed(1))}
							onchange={(e) =>
								commitParamInput(
									e.currentTarget,
									1,
									Number(currentBand.gain.toFixed(1)),
									gainSpec.min,
									gainSpec.max,
									1
								)}
							onkeydown={(e) => onParamKeyDown(e, Number(currentBand.gain.toFixed(1)))}
						/>
					</div>
				{/if}

				{#if qSpec}
					<div class="dial-cell">
						<Knob
							spec={qSpec}
							value={currentBand.q}
							label="Band {selectedBand + 1} Q"
							automated={isEffectParamAutomated(
								session.snapshot?.tracks[index],
								at,
								selectedBand * 4 + 2
							)}
							automationColor={accentColor}
							onShowAutomation={index === MASTER_TRACK
								? undefined
								: () =>
										session.showAutomationFor(index, {
											effectParam: { effectIndex: at, paramIndex: selectedBand * 4 + 2 }
										})}
							onbegin={() => session.dispatch('checkpoint')}
							oninput={(val) => session.queueEffectParam(index, at, selectedBand * 4 + 2, val)}
						/>
						<input
							type="number"
							class="param-input"
							aria-label="Band {selectedBand + 1} Q value"
							min={qSpec.min}
							max={qSpec.max}
							step="0.01"
							value={Number(currentBand.q.toFixed(2))}
							onchange={(e) =>
								commitParamInput(
									e.currentTarget,
									2,
									Number(currentBand.q.toFixed(2)),
									qSpec.min,
									qSpec.max,
									2
								)}
							onkeydown={(e) => onParamKeyDown(e, Number(currentBand.q.toFixed(2)))}
						/>
					</div>
				{/if}
			</div>
		</div>
	</div>
</div>

<style>
	.eq-eight {
		display: flex;
		gap: 8px;
		width: 100%;
		min-width: 560px;
		height: 100%;
		user-select: none;
	}

	.display {
		position: relative;
		flex: 1;
		min-width: 300px;
		min-height: 100px;
		background: #090909;
		border: 1px solid var(--border);
		overflow: hidden;
	}

	.spectrum-peak {
		fill: none;
		stroke: var(--eq-color);
		stroke-width: 1;
		stroke-opacity: 0.4;
		stroke-dasharray: 2 2;
		vector-effect: non-scaling-stroke;
		pointer-events: none;
	}

	.crosshair {
		stroke: var(--dim);
		stroke-width: 0.75;
		stroke-dasharray: 2 2;
		pointer-events: none;
	}

	.hover-readout {
		font-size: 9px;
		fill: var(--text);
		pointer-events: none;
	}

	.display-svg {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		display: block;
	}

	.grid-line {
		stroke: var(--grid-minor);
		stroke-width: 1;
		stroke-dasharray: 2 2;
		shape-rendering: crispEdges;
	}

	.grid-line.zero {
		stroke: var(--grid-major);
		stroke-dasharray: 2 2;
	}

	.grid-label {
		fill: var(--dim);
		font-size: 8px;
		letter-spacing: 0.04em;
	}

	.gain-label {
		text-anchor: end;
	}

	.freq-label {
		text-anchor: middle;
	}

	.eq-curve {
		fill: none;
		stroke: var(--eq-color);
		stroke-width: 1.75;
		stroke-linecap: round;
		stroke-linejoin: round;
		vector-effect: non-scaling-stroke;
	}

	.node {
		cursor: grab;
	}

	.node:active {
		cursor: grabbing;
	}

	.node-bg {
		fill: var(--surface);
	}

	.node-ring {
		fill: transparent;
		stroke: var(--border);
		stroke-width: 1.5;
		transition: stroke 0.1s ease;
	}

	.node.active .node-ring {
		stroke: var(--eq-color);
	}

	.node.selected .node-bg {
		fill: var(--eq-color);
	}

	.node.selected .node-ring {
		stroke: var(--text);
		stroke-width: 2;
	}

	.node-text {
		font-size: 9px;
		fill: var(--text-subtle);
		text-anchor: middle;
		dominant-baseline: middle;
	}

	.node.active .node-text {
		fill: var(--text);
	}

	.node.selected .node-text {
		fill: var(--on-green);
	}

	.controls-bar {
		flex: none;
		width: 232px;
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		gap: 6px;
		min-height: 0;
		background: var(--surface);
		border: 1px solid var(--border);
		border-left: 2px solid var(--eq-color);
		padding: 6px;
	}

	.band-selector {
		display: flex;
		gap: 3px;
	}

	.band-toggle {
		flex: 1;
		height: 22px;
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 4px;
		background: transparent;
		border: 1px solid var(--border);
		color: var(--dim);
		font-size: 10px;
		padding: 0;
		cursor: pointer;
	}

	.band-toggle:hover {
		background: var(--surface-hover);
		color: var(--text);
	}

	.band-toggle.selected {
		background: var(--surface-hover);
		border-color: var(--eq-color);
		color: var(--text);
	}

	.active-dot {
		width: 4px;
		height: 4px;
		background: transparent;
		border-radius: 50% !important;
	}

	.band-toggle.active .active-dot {
		background: var(--eq-color);
	}

	.band-strip {
		display: flex;
		flex-direction: column;
		align-items: stretch;
		gap: 6px;
	}

	.types-row {
		display: flex;
		flex-wrap: wrap;
		gap: 2px;
	}

	.type-pill {
		height: 20px;
		padding: 0 6px;
		font-size: 9px;
		background: transparent;
		border: 1px solid var(--border);
		color: var(--dim);
		cursor: pointer;
	}

	.type-pill:hover {
		background: var(--surface-hover);
		color: var(--text);
	}

	.type-pill.selected {
		background: var(--eq-color);
		border-color: var(--eq-color);
		color: var(--on-green);
	}

	.dials-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 4px;
	}

	.dial-cell {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 2px;
	}

	.param-input {
		width: 58px;
		height: 18px;
		padding: 0 3px;
		background: var(--bg);
		border: 1px solid var(--border-subtle);
		color: var(--text);
		font-size: 10px;
		font-variant-numeric: tabular-nums;
		text-align: center;
		appearance: textfield;
		-moz-appearance: textfield;
	}

	.param-input::-webkit-outer-spin-button,
	.param-input::-webkit-inner-spin-button {
		-webkit-appearance: none;
		margin: 0;
	}

	.param-input:focus {
		outline: none;
		border-color: var(--eq-color);
	}

	.param-input:disabled {
		color: var(--dim);
		opacity: 0.5;
		cursor: default;
	}
</style>
