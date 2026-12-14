<script lang="ts">
	/**
	 * The transport bar: play, stop, loop, record, the metronome with its menu
	 * (count-in and record quantize), tempo, the position readout, the view
	 * switcher and the engine's note about which backend it settled on. While a
	 * count-in runs, the readout shows the beats left as `-N` in the alert colour.
	 */

	import Icon, { addCollection } from '@iconify/svelte';
	import pixelarticons from '@iconify-json/pixelarticons/icons.json';
	import { pickFolder } from '$lib/api';
	import { formatCountIn, formatPosition } from '$lib/geometry';
	import { metronomeMenu, type MenuEntry } from '$lib/menu';
	import { menu } from '$lib/menu.svelte';
	import { formatExportPercent, projectStem } from '$lib/project';
	import { session } from '$lib/session.svelte';
	import { settingsStore } from '$lib/settings.svelte';

	addCollection(pixelarticons);

	interface Props {
		activeView?: 'timeline' | 'mixer';
	}

	let { activeView = $bindable('timeline') }: Props = $props();

	const snapshot = $derived(session.snapshot);
	const stem = $derived(projectStem(snapshot?.projectPath ?? null));
	const bpm = $derived(Math.round(snapshot?.bpm ?? 120));
	const position = $derived(
		formatPosition(snapshot?.transportPositionBeats ?? 0, snapshot?.beatsPerBar ?? 4)
	);
	const metronomeOn = $derived(snapshot?.metronome ?? false);
	const metronomeIcon = $derived(
		!metronomeOn
			? 'pixelarticons:speed-medium'
			: Math.floor(snapshot?.transportPositionBeats ?? 0) % 2 === 0
				? 'pixelarticons:speed-slow'
				: 'pixelarticons:speed-fast'
	);
	const countIn = $derived(formatCountIn(snapshot?.countInBeatsLeft ?? 0));
	const isMac = typeof navigator !== 'undefined' && /Macintosh|Mac OS X/.test(navigator.userAgent);
	const modKey = isMac ? 'Cmd' : 'Ctrl';
	const exportProgress = $derived(session.snapshot?.exportProgress ?? session.exportProgress);
	const exportPercent = $derived(formatExportPercent(exportProgress));

	let editingBpm = $state(false);
	let bpmDraft = $state('');
	let bpmInput = $state<HTMLInputElement | null>(null);
	let draggingBpm = $state(false);
	let localBpm = $state<number | null>(null);
	let bpmAnchor = { y: 0, value: 120 };

	const shownBpm = $derived(Math.round(localBpm ?? bpm));

	$effect(() => {
		if (editingBpm && bpmInput) {
			bpmInput.focus();
			bpmInput.select();
		}
	});

	function commitBpmEdit(): void {
		if (!editingBpm) return;
		const parsed = Number(bpmDraft.trim());
		editingBpm = false;
		if (!Number.isFinite(parsed)) return;
		const clamped = Math.max(20, Math.min(400, Math.round(parsed)));
		session.dispatch('checkpoint');
		session.dispatch({ setBpm: { bpm: clamped } });
	}

	function onBpmInputKeyDown(event: KeyboardEvent): void {
		event.stopPropagation();
		if (event.key === 'Enter') {
			event.preventDefault();
			commitBpmEdit();
		} else if (event.key === 'Escape') {
			event.preventDefault();
			editingBpm = false;
		}
	}

	function onBpmPointerDown(event: PointerEvent): void {
		if (event.button !== 0 || editingBpm) return;
		if (event.detail === 2) {
			event.preventDefault();
			editingBpm = true;
			bpmDraft = String(Math.round(snapshot?.bpm ?? 120));
			return;
		}
		const target = event.currentTarget;
		if (!(target instanceof HTMLElement)) return;
		event.preventDefault();
		target.setPointerCapture(event.pointerId);
		session.dispatch('checkpoint');
		draggingBpm = true;
		const current = snapshot?.bpm ?? 120;
		bpmAnchor = { y: event.clientY, value: current };
		localBpm = current;
	}

	function onBpmPointerMove(event: PointerEvent): void {
		if (!draggingBpm) return;
		const sensitivity = event.shiftKey ? 0.1 : 0.5;
		const next = Math.max(
			20,
			Math.min(400, Math.round(bpmAnchor.value + (bpmAnchor.y - event.clientY) * sensitivity))
		);
		if (next !== localBpm) {
			localBpm = next;
			session.dispatch({ setBpm: { bpm: next } });
		}
	}

	const onBpmPointerUp = (): void => {
		if (!draggingBpm) return;
		draggingBpm = false;
		localBpm = null;
	};

	const onBpmKeyDown = (event: KeyboardEvent): void => {
		if (event.key === 'Enter' || event.key === ' ') {
			event.preventDefault();
			editingBpm = true;
			bpmDraft = String(Math.round(snapshot?.bpm ?? 120));
			return;
		}
		const step = event.shiftKey ? 5 : 1;
		if (event.key === 'ArrowUp' || event.key === 'ArrowRight') {
			event.preventDefault();
			event.stopPropagation();
			if (!event.repeat) session.dispatch('checkpoint');
			session.dispatch({ setBpm: { bpm: Math.min(400, Math.round(bpm + step)) } });
		} else if (event.key === 'ArrowDown' || event.key === 'ArrowLeft') {
			event.preventDefault();
			event.stopPropagation();
			if (!event.repeat) session.dispatch('checkpoint');
			session.dispatch({ setBpm: { bpm: Math.max(20, Math.round(bpm - step)) } });
		}
	};

	function openMenu(kind: 'export' | 'metronome' | 'save', event: MouseEvent): void {
		const button = event.currentTarget;
		if (!(button instanceof HTMLElement)) return;
		const rect = button.getBoundingClientRect();
		const runStems = (): void => {
			void pickFolder()
				.then((dir) => {
					if (dir !== null) session.dispatch({ exportStems: { dir } });
				})
				.catch(() => session.dispatch({ exportStems: { dir: null } }));
		};
		const entries: MenuEntry[] =
			kind === 'metronome'
				? metronomeMenu(session, snapshot?.countInBars ?? 0, snapshot?.recordQuantizeBeats ?? 0)
				: kind === 'export'
					? [
							{ kind: 'item', label: 'Export Audio (WAV)…', run: () => void session.exportAudio() },
							{ kind: 'item', label: 'Export Stems…', run: runStems }
						]
					: [
							{
								kind: 'item',
								label: 'Save As…',
								shortcut: `${modKey}+Shift+S`,
								run: () => session.saveProjectAs()
							},
							{ kind: 'item', label: 'Export Stems…', run: runStems }
						];
		menu.open(rect.left, rect.bottom + 2, entries, button);
	}
</script>

<header data-tauri-drag-region class:mac={isMac}>
	<div class="group" role="group" aria-label="Project">
		<span class="project-name" title={snapshot?.projectPath ?? 'Untitled'}>
			{stem}{#if snapshot?.projectDirty}<span class="dirty" aria-hidden="true">&bull;</span>{/if}
		</span>
		<div class="save-pair">
			<button
				class="icon-btn"
				class:loading={session.saving}
				aria-label="Save"
				title="Save project ({modKey}+S)"
				disabled={session.saving}
				onclick={() => session.saveProject()}
			>
				{#if session.saving}
					<span class="spinner" aria-hidden="true"></span>
				{:else}
					<Icon icon="pixelarticons:save-sharp" width="16" height="16" />
				{/if}
			</button>
			<button
				class="step"
				aria-label="Save options"
				aria-haspopup="menu"
				title="Save options"
				disabled={session.saving}
				onclick={(e) => openMenu('save', e)}
			>
				&#9662;
			</button>
		</div>
		<div class="save-pair">
			<button
				class="export-btn icon-btn"
				class:loading={session.exporting}
				aria-label="Export"
				title="Export audio"
				disabled={session.exporting}
				onclick={() => session.exportAudio()}
			>
				{#if session.exporting}
					<span class="spinner" aria-hidden="true"></span>
					{#if exportPercent !== null}{exportPercent}%{/if}
				{:else}
					<Icon icon="pixelarticons:upload-sharp" width="16" height="16" />
				{/if}
				{#if session.exporting && exportPercent !== null}
					<span class="progress-bar" style="width: {exportPercent}%"></span>
				{/if}
			</button>
			<button
				class="step"
				aria-label="Export options"
				aria-haspopup="menu"
				title="Export options"
				disabled={session.exporting}
				onclick={(e) => openMenu('export', e)}
			>
				&#9662;
			</button>
		</div>
		<button
			class="icon-btn"
			aria-label="Open"
			title="Open project ({modKey}+O)"
			onclick={() => session.loadProjectFromDialog()}
		>
			<Icon icon="pixelarticons:folder-sharp" width="16" height="16" />
		</button>
	</div>

	<div class="group" role="group" aria-label="Transport">
		<button
			class="icon-btn"
			aria-label="Play"
			title="Play (Space)"
			aria-pressed={snapshot?.playing ?? false}
			disabled={session.exporting}
			onclick={() => session.dispatch('togglePlay')}
		>
			<Icon icon="pixelarticons:play" width="16" height="16" />
		</button>
		<button
			class="icon-btn"
			aria-label="Stop"
			title="Stop"
			disabled={session.exporting}
			onclick={() => session.dispatch('stop')}
		>
			<Icon icon="pixelarticons:stop" width="16" height="16" />
		</button>
		<button
			class="icon-btn"
			aria-label="Loop"
			title="Loop"
			aria-pressed={snapshot?.looping ?? false}
			disabled={session.exporting}
			onclick={() => session.dispatch('toggleLoop')}
		>
			<Icon icon="pixelarticons:repeat-sharp" width="16" height="16" />
		</button>
		<button
			class="rec icon-btn"
			aria-label="Record"
			title="Record into armed/selected audio track or selected MIDI track (F9)"
			aria-pressed={(snapshot?.recording ?? false) || session.audioTake !== null}
			disabled={session.exporting}
			onclick={() => session.dispatch('toggleRecord')}
		>
			<span class="dot" aria-hidden="true"></span>
		</button>
	</div>

	<div class="group" role="group" aria-label="Metronome">
		<button
			aria-pressed={snapshot?.metronome ?? false}
			aria-label="Metronome"
			class="icon-btn"
			title="Metronome click"
			onclick={() => session.dispatch('toggleMetronome')}
		>
			<Icon icon={metronomeIcon} width="16" height="16" />
		</button>
		<button
			class="step"
			aria-label="Count-in and record quantize"
			aria-haspopup="menu"
			title="Count-in and record quantize"
			onclick={(e) => openMenu('metronome', e)}
		>
			&#9662;
		</button>
	</div>

	<div class="group" role="group" aria-label="Tempo">
		<button class="step" aria-label="Slower" onclick={() => session.dispatch({ bpmDelta: -1 })}>
			&minus;
		</button>
		{#if editingBpm}
			<input
				bind:this={bpmInput}
				type="number"
				class="bpm-input"
				aria-label="Tempo in BPM"
				min="20"
				max="300"
				step="1"
				bind:value={bpmDraft}
				onblur={commitBpmEdit}
				onkeydown={onBpmInputKeyDown}
			/>
		{:else}
			<span
				class="readout bpm-scrub"
				class:dragging={draggingBpm}
				role="slider"
				tabindex="0"
				aria-label="Tempo in BPM"
				aria-valuemin={20}
				aria-valuemax={300}
				aria-valuenow={shownBpm}
				title="Drag vertically to change BPM, double-click to type"
				onpointerdown={onBpmPointerDown}
				onpointermove={onBpmPointerMove}
				onpointerup={onBpmPointerUp}
				onpointercancel={onBpmPointerUp}
				onkeydown={onBpmKeyDown}
			>
				{shownBpm}<small>bpm</small>
			</span>
		{/if}
		<button class="step" aria-label="Faster" onclick={() => session.dispatch({ bpmDelta: 1 })}>
			+
		</button>
		<button
			type="button"
			class="tap-btn"
			aria-label="Tap tempo"
			title="Tap tempo"
			onclick={() => session.dispatch('tapTempo')}
		>
			Tap
		</button>
	</div>

	<div class="group" role="group" aria-label="History">
		<button
			class="icon-btn"
			aria-label="Undo"
			title="Undo ({modKey}+Z)"
			disabled={!(snapshot?.canUndo ?? false)}
			onclick={() => session.dispatch('undo')}
		>
			<Icon icon="pixelarticons:undo-sharp" width="16" height="16" />
		</button>
		<button
			class="icon-btn"
			aria-label="Redo"
			title="Redo ({modKey}+Shift+Z)"
			disabled={!(snapshot?.canRedo ?? false)}
			onclick={() => session.dispatch('redo')}
		>
			<Icon icon="pixelarticons:redo-sharp" width="16" height="16" />
		</button>
	</div>

	{#if countIn !== null}
		<span class="position counting" aria-label="Count-in, beats left">{countIn}</span>
	{:else}
		<span class="position" aria-label="Position">{position}</span>
	{/if}

	<div class="engine">
		<span class="note">{snapshot?.backendNote ?? ''}</span>
	</div>

	<div class="group view-group" role="group" aria-label="View">
		<button
			class="view-btn icon-btn"
			class:active={activeView === 'timeline'}
			aria-label="Timeline"
			aria-pressed={activeView === 'timeline'}
			title="Timeline view (Tab)"
			onclick={() => (activeView = 'timeline')}
		>
			<Icon icon="pixelarticons:align-end-vertical-sharp" width="16" height="16" />
		</button>
		<button
			class="view-btn icon-btn"
			class:active={activeView === 'mixer'}
			aria-label="Mixer"
			aria-pressed={activeView === 'mixer'}
			title="Mixer view (Tab)"
			onclick={() => (activeView = 'mixer')}
		>
			<Icon icon="pixelarticons:sliders-vertical" width="16" height="16" />
		</button>
	</div>

	<div class="group settings-group" role="group" aria-label="Settings">
		<button
			class="icon-btn settings-btn"
			aria-label="Settings"
			aria-pressed={settingsStore.isOpen}
			title="Settings"
			onclick={() => settingsStore.toggle()}
		>
			<Icon icon="pixelarticons:settings-cog" width="16" height="16" />
		</button>
	</div>
</header>

<style>
	button[aria-pressed='true'] {
		background: var(--green);
		color: var(--on-green);
	}

	header {
		display: flex;
		align-items: center;
		flex: none;
		height: 48px;
		padding: 0 16px;
		background: var(--bg);
		border-bottom: 1px solid var(--border-subtle);
		user-select: none;
		overflow-x: auto;
		overflow-y: hidden;
		scrollbar-width: none;
	}

	header::-webkit-scrollbar {
		display: none;
	}

	header.mac {
		padding-left: 84px;
	}

	.group {
		display: flex;
		align-items: center;
		flex: none;
		gap: 4px;
		padding: 0 12px;
		border-left: 1px solid var(--border-subtle);
	}

	.group:first-child {
		padding-left: 0;
		border-left: 0;
	}

	.settings-group {
		padding-left: 8px;
		padding-right: 0;
		border-left: 0;
	}

	.icon-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 28px;
		height: 24px;
		padding: 0 6px;
		gap: 4px;
	}

	.export-btn {
		position: relative;
		overflow: hidden;
	}

	.progress-bar {
		position: absolute;
		bottom: 0;
		left: 0;
		height: 2px;
		background: var(--green);
		transition: width 0.1s linear;
	}

	.spinner {
		display: inline-block;
		width: 8px;
		height: 8px;
		margin-right: 4px;
		border: 1.5px solid var(--text-subtle);
		border-top-color: var(--green);
		border-radius: 50%;
		animation: spin 0.8s linear infinite;
		vertical-align: middle;
	}

	@keyframes spin {
		to {
			transform: rotate(360deg);
		}
	}

	.save-pair {
		display: flex;
		align-items: center;
	}

	.project-name {
		display: flex;
		align-items: center;
		gap: 4px;
		margin-left: 6px;
		font-size: 11px;
		letter-spacing: 0.04em;
		color: var(--text);
		max-width: 140px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.dirty {
		color: var(--green);
		font-size: 14px;
	}

	.step {
		width: 26px;
		padding: 0;
		background: transparent;
		color: var(--text-subtle);
	}

	.step:hover:not(:disabled) {
		color: var(--text);
		background: var(--surface-hover);
	}

	.rec {
		background: transparent;
		color: var(--text-subtle);
	}

	.rec:hover:not(:disabled) {
		color: var(--alert);
		background: var(--alert-soft);
	}

	.rec[aria-pressed='true'] {
		color: var(--alert);
		background: var(--alert-soft);
	}

	.dot {
		width: 6px;
		height: 6px;
		background: var(--alert);
	}

	.readout {
		min-width: 54px;
		text-align: center;
		font-size: 14px;
		font-variant-numeric: tabular-nums;
	}

	.bpm-scrub {
		cursor: ns-resize;
		padding: 2px 4px;
		touch-action: none;
	}

	.bpm-scrub:hover,
	.bpm-scrub.dragging {
		background: var(--surface-hover);
	}

	.bpm-input {
		width: 54px;
		height: 22px;
		padding: 0 4px;
		background: var(--surface);
		border: 1px solid var(--green);
		color: var(--text);
		font-size: 13px;
		font-variant-numeric: tabular-nums;
		text-align: center;
		appearance: textfield;
		-moz-appearance: textfield;
	}

	.bpm-input::-webkit-outer-spin-button,
	.bpm-input::-webkit-inner-spin-button {
		-webkit-appearance: none;
		margin: 0;
	}

	.tap-btn {
		height: 22px;
		padding: 0 6px;
		font-size: 10px;
		letter-spacing: 0.1em;
		background: var(--surface);
		border: 1px solid var(--border);
		color: var(--text-subtle);
	}

	.tap-btn:hover {
		color: var(--text);
		border-color: var(--green);
	}

	.tap-btn:active {
		background: var(--green);
		color: var(--on-green);
		border-color: var(--green);
	}

	.readout small {
		margin-left: 4px;
		font-size: 10px;
		letter-spacing: 0.14em;
		text-transform: uppercase;
		color: var(--text-subtle);
	}

	.position {
		flex: none;
		padding: 0 14px;
		border-left: 1px solid var(--border-subtle);
		font-size: 18px;
		font-variant-numeric: tabular-nums;
		color: var(--green);
		min-width: 64px;
	}

	.position.counting {
		color: var(--alert);
	}

	.engine {
		margin-left: auto;
		display: flex;
		align-items: baseline;
		flex: 1 1 0;
		justify-content: flex-end;
		gap: 10px;
		min-width: 0;
		overflow: hidden;
		font-size: 11px;
		color: var(--text-subtle);
	}

	.note {
		max-width: 320px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.view-btn.active {
		background: var(--green);
		color: var(--on-green);
	}
</style>
