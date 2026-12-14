<script lang="ts">
	import { pickAudioFile, pickFolder } from '$lib/api';
	import { missingSamplesStore } from '$lib/missingSamples.svelte';
	import { session } from '$lib/session.svelte';

	const snapshot = $derived(session.snapshot);
	const missing = $derived(snapshot?.missingSamples ?? []);
	const projectDir = $derived.by(() => {
		const path = snapshot?.projectPath;
		if (!path) return null;
		const idx = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
		return idx > 0 ? path.slice(0, idx) : null;
	});

	const FOCUSABLE =
		'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

	let busy = $state(false);
	let dialogEl = $state<HTMLDivElement | null>(null);

	function fileName(path: string): string {
		const idx = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
		return idx >= 0 ? path.slice(idx + 1) : path;
	}

	async function locateSample(oldPath: string): Promise<void> {
		if (busy) return;
		busy = true;
		try {
			const newPath = await pickAudioFile();
			if (newPath) {
				await session.request({ relinkSample: { oldPath, newPath } });
			}
		} finally {
			busy = false;
		}
	}

	async function searchFolder(folder: string | null): Promise<void> {
		if (busy) return;
		busy = true;
		try {
			const target = folder ?? (await pickFolder());
			if (target) {
				await session.request({ searchMissingSamples: { folder: target } });
			}
		} finally {
			busy = false;
		}
	}

	function onKeyDown(event: KeyboardEvent): void {
		if (!missingSamplesStore.openState) return;
		if (event.key === 'Escape') {
			event.preventDefault();
			event.stopPropagation();
			event.stopImmediatePropagation();
			missingSamplesStore.close();
			return;
		}
		if (event.key === 'Tab') {
			event.stopPropagation();
			event.stopImmediatePropagation();
			const focusable = dialogEl
				? Array.from(dialogEl.querySelectorAll<HTMLElement>(FOCUSABLE))
				: [];
			if (focusable.length === 0) {
				event.preventDefault();
				dialogEl?.focus();
				return;
			}
			const first = focusable[0];
			const last = focusable[focusable.length - 1];
			const active = document.activeElement;
			if (event.shiftKey) {
				if (!dialogEl?.contains(active) || active === first) {
					event.preventDefault();
					last.focus();
				}
			} else if (!dialogEl?.contains(active) || active === last) {
				event.preventDefault();
				first.focus();
			}
		}
	}

	$effect(() => {
		if (!missingSamplesStore.openState) return;
		const previouslyFocused =
			document.activeElement instanceof HTMLElement ? document.activeElement : null;
		const el = dialogEl;
		if (el) {
			const first = el.querySelector<HTMLElement>(FOCUSABLE);
			(first ?? el).focus();
		}
		window.addEventListener('keydown', onKeyDown, true);
		return () => {
			window.removeEventListener('keydown', onKeyDown, true);
			previouslyFocused?.focus();
		};
	});

	function onBackdropClick(event: MouseEvent): void {
		if (event.target === event.currentTarget) {
			missingSamplesStore.close();
		}
	}
</script>

{#if missingSamplesStore.openState}
	<div
		class="overlay"
		role="dialog"
		aria-modal="true"
		aria-label="Missing Samples"
		tabindex="-1"
		onclick={onBackdropClick}
		onkeydown={onKeyDown}
	>
		<div class="modal" bind:this={dialogEl} tabindex="-1">
			<header class="head">
				<div class="title-wrap">
					<h2 class="title">Missing Samples</h2>
					<span class="subtitle">
						{#if missing.length > 0}
							{missing.length} sample{missing.length === 1 ? '' : 's'} could not be found
						{:else}
							All samples recovered
						{/if}
					</span>
				</div>
				<button
					type="button"
					class="secondary-btn"
					onclick={() => missingSamplesStore.close()}
				>
					Close [Esc]
				</button>
			</header>

			{#if missing.length > 0}
				<div class="actions">
					<button
						type="button"
						class="primary-btn"
						disabled={busy}
						onclick={() => void searchFolder(null)}
					>
						Search Folder…
					</button>
					{#if projectDir}
						<button
							type="button"
							class="secondary-btn"
							disabled={busy}
							onclick={() => void searchFolder(projectDir)}
						>
							Search Project Folder
						</button>
					{/if}
				</div>

				<ul class="list">
					{#each missing as path (path)}
						<li class="row">
							<div class="info">
								<span class="name">{fileName(path)}</span>
								<span class="path" title={path}>{path}</span>
							</div>
							<button
								type="button"
								class="secondary-btn"
								disabled={busy}
								onclick={() => void locateSample(path)}
							>
								Locate…
							</button>
						</li>
					{/each}
				</ul>
			{:else}
				<div class="empty">
					<p>All missing samples are relinked. Save the project to store the updated paths.</p>
					<button
						type="button"
						class="primary-btn"
						onclick={() => missingSamplesStore.close()}
					>
						Done
					</button>
				</div>
			{/if}
		</div>
	</div>
{/if}

<style>
	.overlay {
		position: fixed;
		inset: 0;
		z-index: 110;
		display: flex;
		align-items: center;
		justify-content: center;
		background: rgba(10, 10, 10, 0.72);
	}

	.modal {
		width: min(620px, 92vw);
		max-height: 78vh;
		display: flex;
		flex-direction: column;
		gap: 14px;
		padding: 18px 20px;
		background: var(--bg);
		border: 1px solid var(--border);
		color: var(--text);
	}

	.head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 12px;
	}

	.title-wrap {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.title {
		margin: 0;
		font-size: 14px;
		font-weight: 600;
	}

	.subtitle {
		font-size: 12px;
		color: var(--text-subtle);
	}

	.actions {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}

	.list {
		margin: 0;
		padding: 0;
		list-style: none;
		overflow-y: auto;
		border: 1px solid var(--border-subtle);
		background: var(--bg-raised, #181818);
	}

	.row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 10px 12px;
		border-bottom: 1px solid var(--border-subtle);
	}

	.row:last-child {
		border-bottom: none;
	}

	.info {
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.name {
		font-size: 12px;
		font-weight: 600;
		color: var(--text);
	}

	.path {
		font-size: 11px;
		color: var(--text-subtle);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.empty {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 12px;
		font-size: 12px;
		color: var(--text-subtle);
	}

	.empty p {
		margin: 0;
	}

	.primary-btn,
	.secondary-btn {
		flex: none;
		height: 28px;
		padding: 0 12px;
		border: 1px solid var(--border);
		background: transparent;
		color: var(--text);
		font-size: 12px;
		cursor: pointer;
	}

	.primary-btn {
		border-color: var(--olive);
		color: var(--olive);
	}

	.primary-btn:hover:not(:disabled),
	.secondary-btn:hover:not(:disabled) {
		background: var(--bg-hover, rgba(255, 255, 255, 0.06));
	}

	button:disabled {
		opacity: 0.5;
		cursor: default;
	}
</style>
