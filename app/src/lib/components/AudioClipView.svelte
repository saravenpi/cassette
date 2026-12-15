<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { loadSpectrum, loadWaveform, scope } from '$lib/api';
	import {
		clipFadeGain,
		computeScopeSpectrum,
		formatFreq,
		FREQ_GRID,
		freqToX,
		interpolatePlayheadBeats,
		sampleSpectrumSlice,
		scaleSpectrumBin
	} from '$lib/eqEight';
	import { clipWaveformPolygons, effectiveBpm, waveWindow } from '$lib/geometry';
	import { trackColor } from '$lib/palette';
	import { session } from '$lib/session.svelte';
	import type { BlockView, ClipSpectrum, TrackView, WarpMode, Waveform } from '$lib/wire';

	const BINS = 36;
	const DB_GRID = [-12, -24, -36, -48];
	const WARP_MODES: { id: WarpMode; label: string }[] = [
		{ id: 'off', label: 'Off' },
		{ id: 'rePitch', label: 'RePitch' },
		{ id: 'beats', label: 'Beats' },
		{ id: 'complex', label: 'Complex' }
	];

	interface Props {
		track: number;
		blockIndex: number;
		block: BlockView;
		trackView: TrackView;
	}

	let { track, blockIndex, block, trackView }: Props = $props();

	let wave = $state<Waveform | null>(null);
	let specData = $state<ClipSpectrum | null>(null);
	let wavePaneEl = $state<HTMLDivElement | null>(null);
	let specPaneEl = $state<HTMLDivElement | null>(null);
	let specWidth = $state(360);
	let specHeight = $state(160);
	let waveWidth = $state(360);
	let waveHeight = $state(144);
	let liveBins = $state<number[]>(new Array(BINS).fill(0));
	let peakBins = $state<number[]>(new Array(BINS).fill(0));
	let playheadBeats = $state(0);
	let animId: number | null = null;
	let resizeObserver: ResizeObserver | null = null;
	let anchorBeats = 0;
	let anchorTime = 0;
	let latestScopeBins: number[] | null = null;
	let waitingScope = false;
	let destroyed = false;

	const fillColor = $derived(trackColor(trackView.colorIndex));
	const specGradId = $derived(`clip-spec-grad-${track}-${blockIndex}`);
	const bpm = $derived(session.snapshot?.bpm ?? 120);
	const isPlaying = $derived(session.snapshot?.playing ?? false);
	const fadeInBeats = $derived(block.fadeInBeats ?? 0);
	const fadeOutBeats = $derived(block.fadeOutBeats ?? 0);
	const warpMode = $derived<WarpMode>(block.warpMode ?? 'off');
	const sourceBpm = $derived(block.sourceBpm ?? 120);
	const gainDb = $derived(block.gainDb ?? 0);
	const transposeSemitones = $derived(block.transposeSemitones ?? 0);
	const reverse = $derived(block.reverse ?? false);

	const playheadInClip = $derived(
		playheadBeats >= block.startBeats && playheadBeats <= block.startBeats + block.lengthBeats
	);
	const clipProgress = $derived(
		block.lengthBeats > 0
			? Math.max(0, Math.min(1, (playheadBeats - block.startBeats) / block.lengthBeats))
			: 0
	);

	const waveBpm = $derived(effectiveBpm(bpm, warpMode, sourceBpm));

	const visible = $derived(
		wave === null
			? null
			: waveWindow(
					block.offsetSeconds,
					block.lengthBeats,
					waveBpm,
					block.rate,
					wave.seconds,
					wave.peaks.length
				)
	);

	const fileName = $derived.by(() => {
		if (!block.source) return 'No source';
		const parts = block.source.split(/[/\\]/);
		return parts[parts.length - 1] ?? block.source;
	});

	$effect(() => {
		const snapBeats = session.snapshot?.transportPositionBeats ?? 0;
		void isPlaying;
		anchorBeats = snapBeats;
		anchorTime = performance.now();
		playheadBeats = snapBeats;
	});

	$effect(() => {
		const source = block.source;
		if (!source) {
			wave = null;
			specData = null;
			return;
		}
		let active = true;
		void loadWaveform(source)
			.then((w) => {
				if (active) wave = w;
			})
			.catch(() => {
				if (active) wave = null;
			});
		void loadSpectrum(source)
			.then((s) => {
				if (active) {
					specData = s;
					const scaled = s.overall.slice(0, BINS).map((v) => scaleSpectrumBin(v, gainDb, 1));
					liveBins = scaled;
					peakBins = scaled.slice();
				}
			})
			.catch(() => {
				if (active) specData = null;
			});
		return () => {
			active = false;
		};
	});

	function pollLiveScope(active: boolean): void {
		if (!active) {
			latestScopeBins = null;
			return;
		}
		if (waitingScope) return;
		waitingScope = true;
		scope()
			.then((frames) => {
				if (!destroyed) {
					latestScopeBins = computeScopeSpectrum(
						frames,
						session.snapshot?.sampleRate ?? 44100,
						BINS
					);
				}
			})
			.catch(() => {})
			.finally(() => {
				waitingScope = false;
			});
	}

	function targetSpectrum(beats: number, playing: boolean): number[] | null {
		const inClip = beats >= block.startBeats && beats <= block.startBeats + block.lengthBeats;
		if (playing && inClip) {
			if (latestScopeBins !== null && latestScopeBins.some((v) => v > 0.01)) {
				return latestScopeBins;
			}
			if (specData !== null && specData.slices.length > 0) {
				const progress =
					block.lengthBeats > 0
						? Math.max(0, Math.min(1, (beats - block.startBeats) / block.lengthBeats))
						: 0;
				const pos = reverse ? 1 - progress : progress;
				const clipSec = (block.lengthBeats * 60 * block.rate) / Math.max(20, waveBpm);
				const currentSec = block.offsetSeconds + pos * clipSec;
				const fadeGain = clipFadeGain(
					beats - block.startBeats,
					block.lengthBeats,
					fadeInBeats,
					fadeOutBeats
				);
				return sampleSpectrumSlice(
					specData.slices,
					currentSec / Math.max(0.01, specData.durationSeconds),
					BINS,
					gainDb,
					fadeGain
				);
			}
			return null;
		}
		if (specData === null) return null;
		return specData.overall.slice(0, BINS).map((v) => scaleSpectrumBin(v, gainDb, 1));
	}

	function updateRealtime(): void {
		if (destroyed) return;
		const loop = session.snapshot?.looping ? (session.snapshot?.loopRegion ?? null) : null;
		const nextBeats = isPlaying
			? interpolatePlayheadBeats(anchorBeats, (performance.now() - anchorTime) / 1000, bpm, loop)
			: anchorBeats;
		playheadBeats = nextBeats;
		const inClip =
			nextBeats >= block.startBeats && nextBeats <= block.startBeats + block.lengthBeats;
		const live = isPlaying && inClip;
		pollLiveScope(live && track === session.snapshot?.cursor.track);
		const target = targetSpectrum(nextBeats, isPlaying);
		if (target !== null) {
			const next = liveBins.slice();
			const peaks = peakBins.slice();
			const decay = live ? 0.985 : 0.95;
			for (let i = 0; i < BINS; i++) {
				const goal = target[i] ?? 0;
				const rate = live ? (goal > next[i] ? 0.45 : 0.22) : 0.25;
				next[i] += (goal - next[i]) * rate;
				peaks[i] = Math.max(peaks[i] * decay, next[i]);
			}
			liveBins = next;
			peakBins = peaks;
		}
		animId = requestAnimationFrame(updateRealtime);
	}

	onMount(() => {
		const waveRect = wavePaneEl?.getBoundingClientRect();
		if (waveRect && waveRect.width > 0) waveWidth = waveRect.width;
		if (waveRect && waveRect.height > 0) waveHeight = waveRect.height;
		const specRect = specPaneEl?.getBoundingClientRect();
		if (specRect && specRect.width > 0) specWidth = specRect.width;
		if (specRect && specRect.height > 0) specHeight = specRect.height;
		if (typeof ResizeObserver !== 'undefined') {
			resizeObserver = new ResizeObserver((entries) => {
				for (const entry of entries) {
					const { width, height } = entry.contentRect;
					if (entry.target === wavePaneEl && width > 0) waveWidth = width;
					if (entry.target === wavePaneEl && height > 0) waveHeight = height;
					if (entry.target === specPaneEl && width > 0) specWidth = width;
					if (entry.target === specPaneEl && height > 0) specHeight = height;
				}
			});
			if (wavePaneEl) resizeObserver.observe(wavePaneEl);
			if (specPaneEl) resizeObserver.observe(specPaneEl);
		}
		animId = requestAnimationFrame(updateRealtime);
	});

	onDestroy(() => {
		destroyed = true;
		if (animId !== null) cancelAnimationFrame(animId);
		resizeObserver?.disconnect();
	});

	const W = $derived(Math.max(160, specWidth));
	const H = $derived(Math.max(90, specHeight));
	const waveSvgWidth = $derived(Math.max(120, waveWidth));
	const waveSvgHeight = $derived(Math.max(60, waveHeight - 24));

	const spectrumPaths = $derived.by(() => {
		const pts: [number, number][] = [];
		const peakPts: [number, number][] = [];
		for (let i = 0; i < BINS; i++) {
			const frac = i / (BINS - 1);
			const f = 30 * Math.pow(18000 / 30, frac);
			const x = freqToX(f, W);
			const amp = Math.max(0, Math.min(1, liveBins[i] ?? 0));
			const pk = Math.max(0, Math.min(1, peakBins[i] ?? 0));
			const y = H - 16 - amp * (H - 26);
			const py = H - 16 - pk * (H - 26);
			pts.push([x, y]);
			peakPts.push([x, py]);
		}
		if (pts.length === 0) return { area: '', line: '', peak: '' };
		let line = `M ${pts[0][0].toFixed(1)} ${pts[0][1].toFixed(1)}`;
		let peak = `M ${peakPts[0][0].toFixed(1)} ${peakPts[0][1].toFixed(1)}`;
		for (let i = 1; i < pts.length; i++) {
			line += ` L ${pts[i][0].toFixed(1)} ${pts[i][1].toFixed(1)}`;
			peak += ` L ${peakPts[i][0].toFixed(1)} ${peakPts[i][1].toFixed(1)}`;
		}
		const area = `${line} L ${pts[pts.length - 1][0].toFixed(1)} ${H - 16} L ${pts[0][0].toFixed(1)} ${H - 16} Z`;
		return { area, line, peak };
	});

	const linearGain = $derived(Math.pow(10, gainDb / 20));
	const wavePolygons = $derived.by(() => {
		if (wave === null || visible === null) {
			return { peakPoints: '', rmsPoints: '', clips: false };
		}
		return clipWaveformPolygons({
			peaks: wave.peaks,
			window: visible,
			width: waveSvgWidth,
			height: waveSvgHeight,
			linearGain,
			reverse
		});
	});
	const clipOver = $derived(wavePolygons.clips);

	function setFade(edge: 'in' | 'out', event: Event): void {
		const val = Number((event.currentTarget as HTMLInputElement).value);
		if (!Number.isFinite(val)) return;
		const fadeIn = edge === 'in' ? Math.max(0, Math.min(block.lengthBeats - fadeOutBeats, val)) : fadeInBeats;
		const fadeOut = edge === 'out' ? Math.max(0, Math.min(block.lengthBeats - fadeInBeats, val)) : fadeOutBeats;
		session.dispatch({ setBlockFades: { track, block: blockIndex, fadeInBeats: fadeIn, fadeOutBeats: fadeOut } });
	}

	function setWarpMode(mode: WarpMode): void {
		session.dispatch('checkpoint');
		session.dispatch({ setBlockWarpMode: { track, block: blockIndex, warpMode: mode } });
	}

	function setGain(event: Event): void {
		const val = Number((event.currentTarget as HTMLInputElement).value);
		if (!Number.isFinite(val)) return;
		const clamped = Math.max(-24, Math.min(24, Number(val.toFixed(1))));
		session.dispatch({ setBlockGain: { track, block: blockIndex, gainDb: clamped } });
	}

	function setTranspose(event: Event): void {
		const val = Number((event.currentTarget as HTMLInputElement).value);
		if (!Number.isFinite(val)) return;
		const clamped = Math.max(-24, Math.min(24, Math.round(val)));
		session.dispatch({ setBlockTranspose: { track, block: blockIndex, transposeSemitones: clamped } });
	}

	function toggleReverse(): void {
		session.dispatch('checkpoint');
		session.dispatch({ setBlockReverse: { track, block: blockIndex, reverse: !reverse } });
	}
</script>

<div class="audio-clip-view" style="--clip-color: {fillColor}">
	<aside class="clip-sidebar">
		<div class="clip-meta">
			<span class="clip-title" title={block.name}>{block.name}</span>
			<span class="clip-file" title={block.source}>{fileName}</span>
		</div>

		<div class="clip-stats">
			<div class="stat-row">
				<span class="stat-label">START</span>
				<span class="stat-val">{block.startBeats.toFixed(2)} b</span>
			</div>
			<div class="stat-row">
				<span class="stat-label">LENGTH</span>
				<span class="stat-val">{block.lengthBeats.toFixed(2)} b</span>
			</div>
			<div class="stat-row">
				<span class="stat-label">RATE</span>
				<span class="stat-val">{block.rate.toFixed(2)}x</span>
			</div>
			<div class="stat-row">
				<span class="stat-label">OFFSET</span>
				<span class="stat-val">{block.offsetSeconds.toFixed(2)}s</span>
			</div>
		</div>

		<div class="clip-controls">
			<div class="warp-section">
				<div class="section-row">
					<span class="fade-label">WARP</span>
					{#if warpMode !== 'off'}
						<span class="source-bpm">{sourceBpm.toFixed(1)} bpm</span>
					{/if}
					<button
						type="button"
						class="rev-btn"
						aria-pressed={reverse}
						title="Reverse clip audio"
						onclick={toggleReverse}
					>
						Rev
					</button>
				</div>
				<div class="warp-seg" role="group" aria-label="Warp mode">
					{#each WARP_MODES as mode (mode.id)}
						<button
							type="button"
							class="warp-btn"
							aria-pressed={warpMode === mode.id}
							onclick={() => setWarpMode(mode.id)}
						>
							{mode.label}
						</button>
					{/each}
				</div>
			</div>

			<div class="fade-controls">
				<label class="fade-row">
					<span class="fade-label">GAIN</span>
					<input
						type="range"
						min="-24"
						max="24"
						step="0.5"
						value={gainDb}
						title="Clip gain (double-click to reset)"
						onpointerdown={(event) => {
							if (event.detail === 2) {
								event.preventDefault();
								return;
							}
							session.dispatch('checkpoint');
						}}
						ondblclick={() => {
							session.dispatch('checkpoint');
							session.dispatch({ setBlockGain: { track, block: blockIndex, gainDb: 0 } });
						}}
						oninput={setGain}
					/>
					<span class="fade-val">{gainDb > 0 ? `+${gainDb.toFixed(1)}` : gainDb.toFixed(1)}dB</span>
				</label>
				<label class="fade-row">
					<span class="fade-label">PITCH</span>
					<input
						type="range"
						min="-24"
						max="24"
						step="1"
						value={transposeSemitones}
						title="Transpose in semitones (double-click to reset)"
						onpointerdown={(event) => {
							if (event.detail === 2) {
								event.preventDefault();
								return;
							}
							session.dispatch('checkpoint');
						}}
						ondblclick={() => {
							session.dispatch('checkpoint');
							session.dispatch({ setBlockTranspose: { track, block: blockIndex, transposeSemitones: 0 } });
						}}
						oninput={setTranspose}
					/>
					<span class="fade-val">
						{transposeSemitones > 0 ? `+${Math.round(transposeSemitones)}` : Math.round(transposeSemitones)}st
					</span>
				</label>
				<label class="fade-row">
					<span class="fade-label">FADE IN</span>
					<input
						type="range"
						min="0"
						max={Math.max(0.25, block.lengthBeats - fadeOutBeats)}
						step="0.05"
						value={fadeInBeats}
						onpointerdown={() => session.dispatch('checkpoint')}
						oninput={(e) => setFade('in', e)}
					/>
					<span class="fade-val">{fadeInBeats.toFixed(2)}b</span>
				</label>
				<label class="fade-row">
					<span class="fade-label">FADE OUT</span>
					<input
						type="range"
						min="0"
						max={Math.max(0.25, block.lengthBeats - fadeInBeats)}
						step="0.05"
						value={fadeOutBeats}
						onpointerdown={() => session.dispatch('checkpoint')}
						oninput={(e) => setFade('out', e)}
					/>
					<span class="fade-val">{fadeOutBeats.toFixed(2)}b</span>
				</label>
			</div>
		</div>
	</aside>

	<div class="wave-pane" bind:this={wavePaneEl}>
		<div class="pane-label">
			<span>WAVEFORM &amp; FADES</span>
			<span class="pane-flags">
				{#if reverse}
					<span class="pane-mode">REV</span>
				{/if}
				{#if clipOver}
					<span class="clip-warn">OVER 0 dBFS</span>
				{/if}
			</span>
		</div>
		{#if wave !== null && visible !== null && wavePolygons.peakPoints !== ''}
			{@const w = waveSvgWidth}
			{@const inW = (fadeInBeats / Math.max(0.001, block.lengthBeats)) * w}
			{@const outW = (fadeOutBeats / Math.max(0.001, block.lengthBeats)) * w}
			{@const outStart = w - outW}
			<svg
				class="clip-wave-svg"
				viewBox="0 0 {w} {waveSvgHeight}"
				preserveAspectRatio="none"
			>
				<line x1="0" y1={waveSvgHeight / 2} x2={w} y2={waveSvgHeight / 2} class="wave-zero" />
				<polygon
					points={wavePolygons.peakPoints}
					fill={clipOver ? 'var(--alert)' : fillColor}
					fill-opacity="0.45"
					stroke={clipOver ? 'var(--alert)' : fillColor}
					stroke-width="0.6"
				/>
				<polygon points={wavePolygons.rmsPoints} fill={fillColor} fill-opacity="0.88" />
			</svg>
			<svg class="clip-fade-svg" viewBox="0 0 {w} 100" preserveAspectRatio="none">
				{#if inW > 0.5}
					<path
						class="fade-shade"
						d="M 0 0 L {inW.toFixed(1)} 0 C {(inW * 0.5).toFixed(1)} 0, {(inW * 0.5).toFixed(1)} 100, 0 100 Z"
					/>
					<path
						class="fade-line"
						d="M 0 100 C {(inW * 0.5).toFixed(1)} 100, {(inW * 0.5).toFixed(1)} 0, {inW.toFixed(1)} 0"
					/>
				{/if}
				{#if outW > 0.5}
					<path
						class="fade-shade"
						d="M {outStart.toFixed(1)} 0 L {w.toFixed(1)} 0 L {w.toFixed(1)} 100 C {(outStart + outW * 0.5).toFixed(1)} 100, {(outStart + outW * 0.5).toFixed(1)} 0, {outStart.toFixed(1)} 0 Z"
					/>
					<path
						class="fade-line"
						d="M {outStart.toFixed(1)} 0 C {(outStart + outW * 0.5).toFixed(1)} 0, {(outStart + outW * 0.5).toFixed(1)} 100, {w.toFixed(1)} 100"
					/>
				{/if}
				{#if playheadInClip}
					<line
						x1={clipProgress * w}
						y1="0"
						x2={clipProgress * w}
						y2="100"
						class="playhead-line"
					/>
				{/if}
			</svg>
		{:else}
			<div class="empty-msg">Loading waveform...</div>
		{/if}
	</div>

	<div class="spectrum-pane" bind:this={specPaneEl}>
		<div class="pane-label">
			<span>AUDIO SPECTRUM</span>
			<span class="pane-mode">{isPlaying && playheadInClip ? 'LIVE' : 'CLIP'}</span>
		</div>
		<svg class="spectrum-svg" viewBox="0 0 {W} {H}">
			<defs>
				<linearGradient id={specGradId} x1="0" y1="0" x2="0" y2="1">
					<stop offset="0%" stop-color={fillColor} stop-opacity="0.45" />
					<stop offset="100%" stop-color={fillColor} stop-opacity="0.03" />
				</linearGradient>
			</defs>

			{#each DB_GRID as db, idx}
				{@const y = 10 + ((idx + 1) / (DB_GRID.length + 1)) * (H - 26)}
				<line x1="0" y1={y} x2={W} y2={y} class="grid-line" />
				<text x={W - 4} y={y - 2} class="grid-text db-label">{db} dB</text>
			{/each}

			{#each FREQ_GRID as freq}
				{@const x = freqToX(freq, W)}
				<line x1={x} y1="0" x2={x} y2={H - 16} class="grid-line" />
				<text x={x} y={H - 4} class="grid-text freq-label">{formatFreq(freq)}</text>
			{/each}

			{#if spectrumPaths.area}
				<path d={spectrumPaths.area} fill="url(#{specGradId})" />
			{/if}
			{#if spectrumPaths.peak}
				<path d={spectrumPaths.peak} class="spec-peak" stroke={fillColor} />
			{/if}
			{#if spectrumPaths.line}
				<path d={spectrumPaths.line} class="spec-line" stroke={fillColor} />
			{/if}
		</svg>
	</div>
</div>

<style>
	.audio-clip-view {
		display: flex;
		gap: 8px;
		height: 100%;
		padding: 8px;
		background: var(--bg);
		user-select: none;
		overflow-x: auto;
		overflow-y: hidden;
	}

	.clip-sidebar {
		flex: none;
		width: 224px;
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 8px;
		background: var(--surface);
		border: 1px solid var(--border);
		border-left: 2px solid var(--clip-color);
		overflow-y: auto;
	}

	.clip-meta {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.clip-title {
		font-size: 11px;
		color: var(--text);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.clip-file {
		font-size: 9px;
		color: var(--dim);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.clip-stats {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 4px 8px;
		padding: 6px 0;
		border-top: 1px solid var(--border-subtle);
		border-bottom: 1px solid var(--border-subtle);
	}

	.stat-row {
		display: flex;
		justify-content: space-between;
		font-size: 9px;
	}

	.stat-label {
		color: var(--dim);
	}

	.stat-val {
		color: var(--text);
		font-variant-numeric: tabular-nums;
	}

	.clip-controls {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.warp-section {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.section-row {
		display: flex;
		align-items: center;
		gap: 6px;
		font-size: 9px;
	}

	.source-bpm {
		color: var(--clip-color);
		font-variant-numeric: tabular-nums;
	}

	.rev-btn {
		margin-left: auto;
		height: 18px;
		padding: 0 6px;
		font-size: 9px;
		letter-spacing: 0.08em;
		background: var(--bg);
		border: 1px solid var(--border);
		color: var(--text-subtle);
	}

	.rev-btn[aria-pressed='true'] {
		background: var(--clip-color);
		border-color: var(--clip-color);
		color: var(--on-green);
	}

	.warp-seg {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		gap: 2px;
	}

	.warp-btn {
		height: 18px;
		padding: 0 2px;
		font-size: 8px;
		letter-spacing: 0.04em;
		background: var(--bg);
		border: 1px solid var(--border);
		color: var(--text-subtle);
	}

	.warp-btn[aria-pressed='true'] {
		background: var(--green);
		border-color: var(--green);
		color: var(--on-green);
	}

	.fade-controls {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.fade-row {
		display: grid;
		grid-template-columns: 48px 1fr 40px;
		align-items: center;
		gap: 4px;
		font-size: 9px;
	}

	.fade-label {
		color: var(--dim);
	}

	.fade-val {
		text-align: right;
		color: var(--text);
		font-variant-numeric: tabular-nums;
	}

	.fade-row input[type='range'] {
		width: 100%;
		accent-color: var(--clip-color);
	}

	.wave-pane,
	.spectrum-pane {
		position: relative;
		flex: 1;
		min-width: 160px;
		background: #090909;
		border: 1px solid var(--border);
		overflow: hidden;
	}

	.pane-label {
		position: absolute;
		top: 4px;
		left: 6px;
		right: 6px;
		display: flex;
		justify-content: space-between;
		font-size: 9px;
		letter-spacing: 0.06em;
		color: var(--dim);
		z-index: 3;
		pointer-events: none;
	}

	.pane-flags {
		display: inline-flex;
		align-items: center;
		gap: 8px;
	}

	.pane-mode {
		color: var(--clip-color);
	}

	.clip-wave-svg {
		position: absolute;
		inset: 18px 0 6px;
		width: 100%;
		height: calc(100% - 24px);
		opacity: 0.85;
	}

	.wave-zero {
		stroke: var(--grid-major);
		stroke-width: 1;
		stroke-dasharray: 2 2;
		vector-effect: non-scaling-stroke;
	}

	.clip-warn {
		color: var(--alert);
		font-weight: 700;
	}

	.clip-fade-svg,
	.spectrum-svg {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		display: block;
	}

	.fade-shade {
		fill: rgba(0, 0, 0, 0.5);
	}

	.fade-line {
		fill: none;
		stroke: var(--text);
		stroke-width: 1.5;
		vector-effect: non-scaling-stroke;
	}

	.playhead-line {
		stroke: var(--text);
		stroke-width: 1.5;
		vector-effect: non-scaling-stroke;
	}

	.grid-line {
		stroke: var(--grid-minor);
		stroke-width: 1;
		stroke-dasharray: 2 2;
		shape-rendering: crispEdges;
	}

	.grid-text {
		fill: var(--dim);
		font-size: 8px;
	}

	.db-label {
		text-anchor: end;
	}

	.freq-label {
		text-anchor: middle;
	}

	.spec-line {
		fill: none;
		stroke-width: 1.5;
		vector-effect: non-scaling-stroke;
	}

	.spec-peak {
		fill: none;
		stroke-width: 1;
		stroke-opacity: 0.4;
		stroke-dasharray: 2 2;
		vector-effect: non-scaling-stroke;
	}

	.empty-msg {
		display: flex;
		align-items: center;
		justify-content: center;
		height: 100%;
		font-size: 10px;
		color: var(--dim);
	}
</style>
