<script lang="ts">
	/**
	 * The sample path above the listing: one crumb per directory, and the step back
	 * up. The parent comes from the engine rather than from string surgery, so a
	 * mount point and a home directory both behave.
	 */

	import { parentOf } from '$lib/api';

	interface Props {
		path: string | null;
		root: string | null;
		onOpen: (path: string) => void;
	}

	let { path, root, onOpen }: Props = $props();

	const normalizedRoot = $derived(normalizePath(root));
	const normalizedPath = $derived(normalizePath(path));
	const atRoot = $derived(normalizedPath === null || normalizedPath === normalizedRoot);

	const crumbs = $derived(crumbsOf(path));

	function normalizePath(value: string | null): string | null {
		if (value === null) return null;
		const trimmed = value.replace(/\/+$/, '');
		return trimmed === '' ? '/' : trimmed;
	}

	function isWithinRoot(target: string, rootPath: string | null): boolean {
		if (rootPath === null) return false;
		const normalizedTarget = normalizePath(target);
		if (normalizedTarget === null) return false;
		if (rootPath === '/') return normalizedTarget.startsWith('/');
		return normalizedTarget === rootPath || normalizedTarget.startsWith(`${rootPath}/`);
	}

	function crumbsOf(where: string | null): { label: string; path: string }[] {
		if (where === null) return [];
		const out: { label: string; path: string }[] = [];
		let built = '';
		for (const part of where.split('/')) {
			if (part === '') continue;
			built = `${built}/${part}`;
			out.push({ label: part, path: built });
		}
		return out;
	}

	async function up(): Promise<void> {
		if (path === null || atRoot) return;
		const parent = await parentOf(path).catch(() => null);
		if (parent !== null && parent !== path && isWithinRoot(parent, normalizedRoot)) {
			onOpen(parent);
		}
	}
</script>

<nav class="crumbs" aria-label="Sample path">
	{#if !atRoot}
		<button class="crumb up" aria-label="Go up one directory" onclick={up}>&uarr;</button>
	{/if}
	{#each crumbs as crumb (crumb.path)}
		<span class="sep" aria-hidden="true">&rsaquo;</span>
		{#if isWithinRoot(crumb.path, normalizedRoot)}
			<button class="crumb" onclick={() => onOpen(crumb.path)}>{crumb.label}</button>
		{:else}
			<span class="crumb ancestor">{crumb.label}</span>
		{/if}
	{/each}
</nav>

<style>
	.crumbs {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 2px;
		padding: 8px 12px;
		border-bottom: 1px solid var(--border-subtle);
	}

	.crumb {
		height: 20px;
		padding: 0 4px;
		font-size: 11px;
		letter-spacing: 0.02em;
		text-transform: none;
		color: var(--text-subtle);
		background: transparent;
	}

	.crumb:hover:not(:disabled) {
		color: var(--text);
		background: var(--surface-hover);
		filter: none;
	}

	.crumb.ancestor {
		display: inline-flex;
		align-items: center;
		color: var(--dim);
		cursor: default;
	}

	.crumb.ancestor:hover {
		color: var(--dim);
		background: transparent;
	}

	.up {
		width: 20px;
		padding: 0;
	}

	.sep {
		font-size: 11px;
		color: var(--dim);
	}
</style>
