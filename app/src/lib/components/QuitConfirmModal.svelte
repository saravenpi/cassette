<script lang="ts">
	import { confirmQuit as apiConfirmQuit, pickSaveProject } from '$lib/api';
	import { trapTab } from '$lib/focusTrap';
	import { projectStem } from '$lib/project';
	import { quitConfirmStore, waitForSave } from '$lib/quitConfirm.svelte';
	import { session } from '$lib/session.svelte';

	let dialogEl = $state<HTMLDivElement | null>(null);

	const projectName = $derived(
		session.snapshot?.projectPath ? projectStem(session.snapshot.projectPath) : 'this project'
	);

	function focusPrimary(): void {
		dialogEl?.querySelector<HTMLElement>('.primary-btn')?.focus();
	}

	function finish(): void {
		quitConfirmStore.setBusy(false);
		requestAnimationFrame(() => {
			if (quitConfirmStore.openState && !quitConfirmStore.busy) focusPrimary();
		});
	}

	async function confirmQuit(): Promise<void> {
		quitConfirmStore.setError(null);
		quitConfirmStore.setBusy(true);
		try {
			await apiConfirmQuit();
			quitConfirmStore.allowQuit();
		} catch (error) {
			const detail = error instanceof Error ? error.message : String(error);
			quitConfirmStore.setError(detail || 'Could not quit. Please try again.');
		} finally {
			finish();
		}
	}

	async function saveAndQuit(): Promise<void> {
		if (quitConfirmStore.busy) return;
		if (session.exporting) {
			quitConfirmStore.setError('An export is running. Save again once it finishes.');
			return;
		}
		quitConfirmStore.setError(null);
		quitConfirmStore.setBusy(true);
		try {
			let cancelled = false;
			const sent = await session.saveProject(async (name) => {
				const picked = await pickSaveProject(name);
				cancelled = picked === null;
				return picked;
			});
			if (cancelled) return;
			const failure = sent
				? await waitForSave(() => session.snapshot)
				: (session.error ?? 'Could not save project. Please try again.');
			if (failure === null) await confirmQuit();
			else quitConfirmStore.setError(failure);
		} finally {
			finish();
		}
	}

	function onKeyDown(event: KeyboardEvent): void {
		if (!quitConfirmStore.openState) return;
		if (event.key === 'Tab') {
			trapTab(event, dialogEl);
			return;
		}
		const outside = !dialogEl?.contains(event.target instanceof Node ? event.target : null);
		const activates = event.key === 'Enter' || event.key === ' ';
		if (event.key !== 'Escape' && !(activates && outside)) return;
		event.preventDefault();
		event.stopPropagation();
		event.stopImmediatePropagation();
		if (event.key === 'Escape' && !quitConfirmStore.busy) quitConfirmStore.close();
	}

	$effect(() => {
		if (!quitConfirmStore.openState) return;
		const previouslyFocused =
			document.activeElement instanceof HTMLElement ? document.activeElement : null;
		focusPrimary();
		window.addEventListener('keydown', onKeyDown, true);
		return () => {
			window.removeEventListener('keydown', onKeyDown, true);
			previouslyFocused?.focus();
		};
	});

	function onBackdropClick(event: MouseEvent): void {
		if (event.target === event.currentTarget && !quitConfirmStore.busy) {
			quitConfirmStore.close();
		}
	}
</script>

{#if quitConfirmStore.openState}
	<div
		class="overlay"
		role="dialog"
		aria-modal="true"
		aria-label="Unsaved Changes"
		tabindex="-1"
		onclick={onBackdropClick}
		onkeydown={onKeyDown}
	>
		<div class="modal" bind:this={dialogEl} tabindex="-1">
			<header class="head">
				<h2 class="title">Unsaved Changes</h2>
				<p class="message">Save changes to {projectName} before quitting?</p>
			</header>

			{#if quitConfirmStore.error}
				<p class="error" role="alert">{quitConfirmStore.error}</p>
			{/if}

			<div class="actions">
				<button
					type="button"
					disabled={quitConfirmStore.busy}
					onclick={() => quitConfirmStore.close()}
				>
					Cancel
				</button>
				<button
					type="button"
					class="danger-btn"
					disabled={quitConfirmStore.busy}
					onclick={() => void confirmQuit()}
				>
					Don't Save
				</button>
				<button
					type="button"
					class="primary-btn"
					disabled={quitConfirmStore.busy}
					onclick={() => void saveAndQuit()}
				>
					Save &amp; Quit
				</button>
			</div>
		</div>
	</div>
{/if}

<style>
	.overlay {
		position: fixed;
		inset: 0;
		z-index: 1100;
		display: flex;
		align-items: center;
		justify-content: center;
		background: rgba(10, 10, 10, 0.72);
	}

	.modal {
		width: min(380px, 92vw);
		display: flex;
		flex-direction: column;
		gap: 16px;
		padding: 18px 20px;
		background: var(--bg);
		border: 1px solid var(--border);
		color: var(--text);
	}

	.head {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.title {
		margin: 0;
		font-size: 14px;
		color: var(--text);
	}

	.message {
		margin: 0;
		font-size: 12px;
		color: var(--text-subtle);
	}

	.error {
		margin: 0;
		font-size: 12px;
		color: var(--alert);
	}

	.actions {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 8px;
	}

	button {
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

	.danger-btn {
		border-color: var(--alert);
		color: var(--alert);
	}

	button:hover:not(:disabled) {
		background: var(--surface-hover);
	}

	button:focus-visible {
		outline: 1px solid var(--text);
		outline-offset: 2px;
	}

	button:disabled {
		opacity: 0.5;
		cursor: default;
	}
</style>
