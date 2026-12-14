<script lang="ts">
	/**
	 * The status bar: the engine's last word, a failure when one is standing, the
	 * sample rate and the keys worth keeping in mind.
	 */

	import { missingSamplesStore } from '$lib/missingSamples.svelte';
	import { session } from '$lib/session.svelte';

	const snapshot = $derived(session.snapshot);
	const error = $derived(session.error);
	const missingCount = $derived(snapshot?.missingSamples?.length ?? 0);
</script>

<footer>
	<span class="status" role="status" class:renaming={snapshot?.renaming}>
		{snapshot?.status ?? 'connecting…'}
	</span>

	<span class="error" role="alert">
		{#if error !== null}{error}{/if}
	</span>

	{#if missingCount > 0}
		<button
			type="button"
			class="missing-btn"
			onclick={() => missingSamplesStore.open()}
		>
			{missingCount} missing sample{missingCount === 1 ? '' : 's'} — Recover
		</button>
	{/if}

	<span class="keys">
		<kbd>space</kbd> play
		<kbd>L</kbd> loop
		<kbd>N</kbd> add
		<kbd>del</kbd> delete
		<kbd>R</kbd> rename
		<kbd>C</kbd> kind
		<kbd>M</kbd> mute
		<kbd>O</kbd> solo
		<kbd>&minus;</kbd><kbd>=</kbd> vol
		<kbd>shift</kbd><kbd>+</kbd> zoom
		<kbd>home</kbd> start
	</span>

	<span class="rate">{snapshot?.sampleRate ?? 0} Hz</span>
</footer>

<style>
	footer {
		display: flex;
		align-items: center;
		flex: none;
		gap: 16px;
		height: 28px;
		padding: 0 16px;
		background: var(--bg);
		border-top: 1px solid var(--border-subtle);
		font-size: 11px;
		color: var(--text-subtle);
	}

	.status {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.status.renaming {
		color: var(--olive);
	}

	.error {
		color: var(--alert);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.missing-btn {
		flex: none;
		height: 20px;
		padding: 0 8px;
		border: 1px solid var(--alert);
		background: transparent;
		color: var(--alert);
		font-size: 11px;
		cursor: pointer;
	}

	.missing-btn:hover {
		background: rgba(255, 255, 255, 0.06);
	}

	.keys {
		margin-left: auto;
		display: flex;
		align-items: center;
		gap: 6px;
		overflow: hidden;
		white-space: nowrap;
	}

	.rate {
		flex: none;
		font-variant-numeric: tabular-nums;
	}
</style>
