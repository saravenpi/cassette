export {};

interface Matchers {
	toBe(expected: unknown): void;
}

declare const describe: (name: string, fn: () => void) => void;
declare const test: (name: string, fn: () => void | Promise<void>) => void;
declare const expect: (actual: unknown) => Matchers;

if (typeof (globalThis as Record<string, unknown>).$state === 'undefined') {
	(globalThis as Record<string, unknown>).$state = Object.assign(<T>(value: T) => value, {
		raw: <T>(value: T) => value
	});
}

const { QuitConfirmStore, SAVE_SETTLE_MS, saveOutcome, shouldConfirmQuit, waitForSave } =
	await import('./quitConfirm.svelte');

describe('shouldConfirmQuit', () => {
	test('prompts when project is dirty and quit is not yet confirmed', () => {
		expect(shouldConfirmQuit(true, false)).toBe(true);
	});

	test('allows immediate quit when project is clean', () => {
		expect(shouldConfirmQuit(false, false)).toBe(false);
		expect(shouldConfirmQuit(false, true)).toBe(false);
	});

	test('allows immediate quit when quit was already confirmed', () => {
		expect(shouldConfirmQuit(true, true)).toBe(false);
	});
});

describe('saveOutcome', () => {
	const FAILED = 'export project failed: writing /x: No space left on device';
	const dirty = { projectDirty: true, status: 'ready' };
	const saved = { projectDirty: false, status: 'saved song.cassette' };

	test('takes a changed snapshot as proof at once', () => {
		expect(saveOutcome(dirty, saved, 0)).toBe('saved');
		expect(saveOutcome(dirty, { projectDirty: true, status: FAILED }, 0)).toBe('failed');
		expect(saveOutcome(dirty, { ...dirty, status: 'serializing project failed: x' }, 0)).toBe(
			'failed'
		);
	});

	test('keeps waiting while nothing has changed', () => {
		expect(saveOutcome(dirty, dirty, SAVE_SETTLE_MS)).toBe('pending');
		expect(saveOutcome(dirty, null, SAVE_SETTLE_MS)).toBe('pending');
	});

	test('reports a repeated identical failure once it has settled', () => {
		const failed = { projectDirty: true, status: FAILED };
		expect(saveOutcome(failed, failed, 0)).toBe('pending');
		expect(saveOutcome(failed, failed, SAVE_SETTLE_MS)).toBe('failed');
		expect(saveOutcome(failed, saved, 0)).toBe('saved');
	});

	test('does not trust a snapshot that was already clean until it has settled', () => {
		expect(saveOutcome(saved, saved, 0)).toBe('pending');
		expect(saveOutcome(saved, { projectDirty: false, status: FAILED }, 0)).toBe('failed');
		expect(saveOutcome(saved, saved, SAVE_SETTLE_MS)).toBe('saved');
	});

	test('waitForSave follows the snapshot to its outcome', async () => {
		const views = [dirty, dirty, saved];
		expect(await waitForSave(() => views.shift() ?? saved)).toBe(null);
		const failing = [dirty, { projectDirty: true, status: FAILED }];
		expect(await waitForSave(() => failing.shift() ?? null)).toBe(FAILED);
	});
});

describe('QuitConfirmStore', () => {
	test('opens, tracks busy and error state, and closes', () => {
		const store = new QuitConfirmStore();
		expect(store.openState).toBe(false);
		expect(store.busy).toBe(false);
		expect(store.allowingQuit).toBe(false);
		expect(store.error).toBe(null);

		store.open();
		expect(store.openState).toBe(true);

		store.setBusy(true);
		expect(store.busy).toBe(true);

		store.setError('Save failed');
		expect(store.error).toBe('Save failed');

		store.close();
		expect(store.openState).toBe(false);
		expect(store.busy).toBe(false);
		expect(store.error).toBe(null);
	});

	test('clears error when reopened and when quit is allowed', () => {
		const store = new QuitConfirmStore();
		store.open();
		store.setError('Save failed');
		expect(store.error).toBe('Save failed');

		store.open();
		expect(store.error).toBe(null);

		store.setError('Quit failed');
		store.setBusy(true);
		store.allowQuit();

		expect(store.allowingQuit).toBe(true);
		expect(store.openState).toBe(false);
		expect(store.busy).toBe(false);
		expect(store.error).toBe(null);

		store.open();
		expect(store.openState).toBe(false);
	});
});
