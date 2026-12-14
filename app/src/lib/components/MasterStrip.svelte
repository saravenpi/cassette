<script lang="ts">
	/**
	 * The Master bus channel strip on the far right of the Mixer view:
	 * master volume fader, master stereo meter, and master effect chain chips.
	 * Selecting this strip opens the Master devices in DetailPane.
	 */

	import { onDestroy } from 'svelte';

	import { meterClips, meterPercent } from '$lib/geometry';
	import { KeyedQueue } from '$lib/queue';
	import { session } from '$lib/session.svelte';
	import { MASTER_TRACK } from '$lib/wire';

	interface Props {
		selected?: boolean;
		onselect?: () => void;
	}

	let { selected = false, onselect }: Props = $props();

	let draggedVolume = $state<number | null>(null);
	const volumeQueue = new KeyedQueue<number>();
	let volumeFrame = 0;

	const snapshot = $derived(session.snapshot);
	const masterVolume = $derived(draggedVolume ?? snapshot?.masterVolume ?? 0.85);
	const masterRaw = $derived(snapshot?.masterLevel ?? 0);
	const rawL = $derived(snapshot?.masterLevelL ?? masterRaw);
	const rawR = $derived(snapshot?.masterLevelR ?? masterRaw);
	const peakL = $derived(snapshot?.masterPeakL ?? rawL);
	const peakR = $derived(snapshot?.masterPeakR ?? rawR);
	const rmsL = $derived(snapshot?.masterRmsL ?? 0);
	const rmsR = $derived(snapshot?.masterRmsR ?? 0);
	const correlation = $derived(snapshot?.masterCorrelation ?? 1);
	const levelL = $derived(Math.round(meterPercent(rawL)));
	const levelR = $derived(Math.round(meterPercent(rawR)));
	const peakPctL = $derived(Math.round(meterPercent(peakL)));
	const peakPctR = $derived(Math.round(meterPercent(peakR)));
	const rmsPctL = $derived(Math.round(meterPercent(rmsL)));
	const rmsPctR = $derived(Math.round(meterPercent(rmsR)));
	const masterEffects = $derived(snapshot?.masterEffects ?? []);

	let clipped = $state(false);
	$effect(() => {
		if (meterClips(peakL) || meterClips(peakR) || meterClips(masterRaw)) {
			clipped = true;
		}
	});

	const lufsLabel = $derived.by(() => {
		const meanSq = 0.5 * (rmsL * rmsL + rmsR * rmsR);
		if (meanSq < 1e-8) return '-inf';
		const lufs = 10 * Math.log10(meanSq) - 0.691;
		return lufs.toFixed(1);
	});

	const corrPct = $derived(Math.max(0, Math.min(100, ((correlation + 1) * 0.5) * 100)));

	const volumeDb = $derived.by(() => {
		if (masterVolume <= 0.001) return '-inf';
		const db = Math.round(20 * Math.log10(masterVolume / 0.85) * 10) / 10;
		return db > 0 ? `+${db}` : `${db}`;
	});

	$effect(() => {
		if (
			draggedVolume !== null &&
			snapshot?.masterVolume !== undefined &&
			Math.abs(snapshot.masterVolume - draggedVolume) < 0.001
		) {
			draggedVolume = null;
		}
	});

	function flushMasterVolume(): void {
		if (volumeFrame !== 0) {
			cancelAnimationFrame(volumeFrame);
			volumeFrame = 0;
		}
		for (const volume of volumeQueue.drain()) {
			session.dispatch({ setMasterVolume: { volume } });
		}
	}

	function queueMasterVolume(volume: number): void {
		volumeQueue.set(0, volume);
		if (volumeFrame === 0) {
			volumeFrame = requestAnimationFrame(() => {
				volumeFrame = 0;
				for (const next of volumeQueue.drain()) {
					session.dispatch({ setMasterVolume: { volume: next } });
				}
			});
		}
	}

	onDestroy(flushMasterVolume);

	function releaseFader(): void {
		flushMasterVolume();
		draggedVolume = null;
	}

	function onVolumeInput(event: Event): void {
		const input = event.currentTarget;
		if (!(input instanceof HTMLInputElement)) return;
		const val = Number(input.value);
		draggedVolume = val;
		queueMasterVolume(val);
	}

	function resetVolume(): void {
		flushMasterVolume();
		session.dispatch('checkpoint');
		draggedVolume = 0.85;
		session.dispatch({ setMasterVolume: { volume: 0.85 } });
	}

	function selectMaster(): void {
		if (onselect) onselect();
		else session.selectTrack(MASTER_TRACK);
	}

	function toggleEffect(effIdx: number, currentEnabled: boolean): void {
		session.dispatch({
			setEffectEnabled: {
				track: MASTER_TRACK,
				index: effIdx,
				enabled: !currentEnabled
			}
		});
	}
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<!-- svelte-ignore a11y_click_events_have_key_events -->
<div
	class="master-strip"
	class:selected
	role="group"
	aria-label="Master mixer channel"
	onclick={selectMaster}
>
	<div class="color-tag"></div>

	<header class="header">
		<span class="eyebrow">BUS</span>
		<span class="name">MASTER</span>
		<span class="badge">STEREO OUT</span>
	</header>

	<div class="devices">
		<div class="devices-label">MASTER FX</div>
		<div class="device-chips">
			{#each masterEffects as eff, effIdx (eff.id)}
				<button
					type="button"
					class="chip"
					class:bypassed={!eff.enabled}
					title="{eff.name} ({eff.enabled ? 'Enabled' : 'Bypassed'})"
					onclick={(e) => {
						e.stopPropagation();
						toggleEffect(effIdx, eff.enabled);
					}}
				>
					<span class="led" class:on={eff.enabled}></span>
					<span class="chip-name">{eff.name}</span>
				</button>
			{/each}
			{#if masterEffects.length === 0}
				<span class="no-inserts">Clean bus</span>
			{/if}
		</div>
	</div>

	<div class="fader-meter-area">
		<div class="meter-col">
			<button
				type="button"
				class="clip-led"
				class:active={clipped}
				title={clipped ? 'Clipped! Click to reset' : 'No clipping'}
				onclick={(e) => {
					e.stopPropagation();
					clipped = false;
				}}
			>
				CLIP
			</button>
			<div class="stereo-meter">
				<div class="v-meter">
					<div
						class="v-meter-fill"
						class:warm={rawL >= 0.5 && !meterClips(rawL)}
						class:hot={meterClips(rawL)}
						style="height: {levelL}%"
					></div>
					<div class="v-rms-fill" style="height: {rmsPctL}%"></div>
					{#if peakPctL > 1}
						<div class="v-peak-tick" class:hot={meterClips(peakL)} style="bottom: {peakPctL}%"></div>
					{/if}
				</div>
				<div class="v-meter">
					<div
						class="v-meter-fill"
						class:warm={rawR >= 0.5 && !meterClips(rawR)}
						class:hot={meterClips(rawR)}
						style="height: {levelR}%"
					></div>
					<div class="v-rms-fill" style="height: {rmsPctR}%"></div>
					{#if peakPctR > 1}
						<div class="v-peak-tick" class:hot={meterClips(peakR)} style="bottom: {peakPctR}%"></div>
					{/if}
				</div>
			</div>
		</div>

		<div class="fader-col">
			<div class="v-fader-track" aria-hidden="true">
				<div class="v-fader-fill" style="height: {Math.round(masterVolume * 100)}%"></div>
				<div
					class="v-fader-thumb"
					style="bottom: calc({Math.round(masterVolume * 1000) / 10}% - 4px)"
				></div>
			</div>
			<input
				class="v-fader"
				type="range"
				min="0"
				max="1"
				step="0.01"
				value={masterVolume}
				aria-label="Master Volume"
				onclick={(e) => e.stopPropagation()}
				onpointerdown={(event) => {
					event.stopPropagation();
					if (event.detail < 2) {
						session.dispatch('checkpoint');
					}
				}}
				ondblclick={resetVolume}
				oninput={onVolumeInput}
				onchange={releaseFader}
				onblur={releaseFader}
			/>
		</div>
	</div>

	<button
		type="button"
		class="db-readout"
		aria-label="Reset volume to default"
		onclick={(e) => {
			e.stopPropagation();
			if (e.detail === 0) resetVolume();
		}}
		ondblclick={(e) => {
			e.stopPropagation();
			resetVolume();
		}}
	>
		{volumeDb} dB
	</button>

	<div class="mastering-readout" title="Short-term loudness (approx. LUFS) and stereo phase correlation">
		<div class="lufs-row">
			<span class="m-label">LUFS</span>
			<span class="m-val">{lufsLabel}</span>
		</div>
		<div class="corr-bar" aria-label="Stereo phase correlation">
			<div class="corr-center"></div>
			<div
				class="corr-dot"
				class:bad={correlation < 0}
				class:warn={correlation >= 0 && correlation < 0.4}
				style="left: {corrPct}%"
			></div>
		</div>
	</div>

	<footer class="footer">
		<div class="tag">MAIN</div>
	</footer>
</div>

<style>
	.master-strip {
		display: flex;
		flex-direction: column;
		width: 110px;
		flex: none;
		background: #0d0d0d;
		border-left: 2px solid var(--border);
		box-sizing: border-box;
		position: relative;
		user-select: none;
		cursor: pointer;
		transition: background 0.1s ease;
	}

	.master-strip:hover {
		background: #141414;
	}

	.master-strip.selected {
		border-top: 2px solid var(--green);
		background: color-mix(in srgb, #0d0d0d 90%, var(--green) 10%);
	}

	.color-tag {
		height: 3px;
		width: 100%;
		background: var(--text-subtle);
		flex: none;
	}

	.header {
		padding: 6px 8px 4px 8px;
		display: flex;
		flex-direction: column;
		gap: 2px;
		border-bottom: 1px solid var(--border);
	}

	.eyebrow {
		font-size: 9px;
		color: var(--dim);
		letter-spacing: 0.05em;
	}

	.name {
		font-size: 13px;
		color: var(--text);
		letter-spacing: 0.05em;
	}

	.badge {
		font-size: 8px;
		padding: 1px 4px;
		border-radius: 0;
		align-self: flex-start;
		background: var(--border);
		color: var(--silver);
	}

	.devices {
		padding: 6px 8px;
		height: 84px;
		border-bottom: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: 4px;
		overflow-y: auto;
	}

	.devices-label {
		font-size: 9px;
		color: var(--dim);
		letter-spacing: 0.05em;
	}

	.device-chips {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.chip {
		display: flex;
		align-items: center;
		gap: 4px;
		background: var(--bg);
		border: 1px solid var(--border);
		border-radius: 0;
		padding: 2px 4px;
		font-size: 10px;
		color: var(--silver);
		cursor: pointer;
		text-align: left;
	}

	.chip.bypassed {
		opacity: 0.5;
	}

	.chip-name {
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		flex: 1;
	}

	.led {
		width: 5px;
		height: 5px;
		border-radius: 50%;
		background: var(--dim);
		flex: none;
	}

	.led.on {
		background: var(--green);
		box-shadow: 0 0 4px var(--green);
	}

	.no-inserts {
		font-size: 10px;
		color: var(--dim);
		font-style: italic;
		padding: 4px 0;
	}

	.fader-meter-area {
		flex: 1;
		min-height: 196px;
		display: flex;
		padding: 10px 8px;
		gap: 8px;
		justify-content: center;
		align-items: center;
		position: relative;
	}

	.meter-col {
		width: 14px;
		height: 100%;
		display: flex;
		align-items: center;
		position: relative;
	}

	.v-meter {
		width: 8px;
		height: 100%;
		background: var(--bg);
		border: 1px solid var(--border);
		border-radius: 0;
		position: relative;
		overflow: hidden;
		display: flex;
		flex-direction: column;
		justify-content: flex-end;
	}

	.v-meter-fill {
		width: 100%;
		border-radius: 0;
		background: var(--green);
	}

	.v-meter-fill.warm {
		background: linear-gradient(to top, var(--green) 0%, var(--green) 70%, #eab308 100%);
	}

	.v-meter-fill.hot {
		background: linear-gradient(to top, var(--green) 0%, var(--green) 60%, #eab308 75%, var(--alert) 100%);
	}

	.fader-col {
		position: relative;
		flex: 1;
		height: 100%;
		display: flex;
		align-items: center;
		justify-content: center;
	}

	.v-fader-track {
		position: relative;
		width: 4px;
		height: calc(100% - 8px);
		background: var(--bg);
		border: 1px solid var(--border);
		border-radius: 0;
		pointer-events: none;
		box-sizing: border-box;
	}

	.fader-col:has(.v-fader:focus-visible) .v-fader-track {
		outline: 2px solid var(--green);
		outline-offset: 2px;
	}

	.v-fader-fill {
		position: absolute;
		left: 0;
		right: 0;
		bottom: 0;
		background: var(--green-soft);
	}

	.v-fader-thumb {
		position: absolute;
		left: 50%;
		transform: translateX(-50%);
		width: 22px;
		height: 8px;
		background: var(--green);
		border-radius: 0;
	}

	.v-fader {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		margin: 0;
		opacity: 0;
		-webkit-appearance: slider-vertical;
		appearance: slider-vertical;
		writing-mode: vertical-lr;
		direction: rtl;
		cursor: pointer;
	}

	.db-readout {
		font-size: 11px;
		color: var(--silver);
		text-align: center;
		padding: 5px 0;
		border-top: 1px solid var(--border);
		cursor: pointer;
	}

	.meter-col {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 3px;
		height: 100%;
	}

	.clip-led {
		width: 24px;
		height: 11px;
		padding: 0;
		border: 1px solid var(--border-subtle);
		background: var(--surface-recessed);
		color: var(--ink-faint);
		font-size: 7px;
		font-family: var(--font-mono);
		line-height: 1;
		cursor: pointer;
	}

	.clip-led.active {
		background: var(--danger);
		border-color: var(--danger);
		color: #0b0b0b;
		font-weight: 700;
	}

	.stereo-meter {
		display: flex;
		gap: 2px;
		flex: 1;
		width: 24px;
		min-height: 0;
	}

	.v-rms-fill {
		position: absolute;
		bottom: 0;
		left: 2px;
		right: 2px;
		background: rgba(255, 255, 255, 0.35);
		pointer-events: none;
	}

	.v-peak-tick {
		position: absolute;
		left: 0;
		right: 0;
		height: 2px;
		background: var(--green);
		pointer-events: none;
	}

	.v-peak-tick.hot {
		background: var(--danger);
	}

	.mastering-readout {
		display: flex;
		flex-direction: column;
		gap: 3px;
		padding: 4px 8px;
		border-top: 1px solid var(--border-subtle);
		background: #0a0a0a;
	}

	.lufs-row {
		display: flex;
		justify-content: space-between;
		align-items: baseline;
		font-family: var(--font-mono);
		font-size: 9px;
	}

	.m-label {
		color: var(--ink-faint);
		font-size: 8px;
	}

	.m-val {
		color: var(--ink);
		font-variant-numeric: tabular-nums;
	}

	.corr-bar {
		position: relative;
		height: 4px;
		background: var(--surface-recessed);
		border: 1px solid var(--border-subtle);
	}

	.corr-center {
		position: absolute;
		left: 50%;
		top: 0;
		bottom: 0;
		width: 1px;
		background: var(--border);
	}

	.corr-dot {
		position: absolute;
		top: -1px;
		width: 4px;
		height: 4px;
		transform: translateX(-50%);
		background: var(--green);
	}

	.corr-dot.warn {
		background: var(--amber);
	}

	.corr-dot.bad {
		background: var(--danger);
	}

	.footer {
		display: flex;
		border-top: 1px solid var(--border);
		padding: 6px;
		justify-content: center;
	}

	.tag {
		font-size: 9px;
		color: var(--dim);
		letter-spacing: 0.1em;
	}
</style>
