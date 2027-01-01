import type { UiState } from './wire';

/**
 * Determine whether quitting should be intercepted to show the confirmation modal.
 */
export function shouldConfirmQuit(dirty: boolean, allowingQuit: boolean): boolean {
	return dirty && !allowingQuit;
}

/** The parts of a snapshot that tell how a save went. */
export type SaveView = Pick<UiState, 'projectDirty' | 'status'>;

const SAVE_POLL_MS = 50;
const SAVE_TIMEOUT_MS = 5_000;
/** How long an unchanged snapshot may still predate the save. */
export const SAVE_SETTLE_MS = 1_000;

function isSaveFailure(status: string): boolean {
	return (
		status.startsWith('export project failed:') || status.startsWith('serializing project failed:')
	);
}

/**
 * How a save went, comparing the snapshot at dispatch with the current one. A
 * change is proof. The same failure text or an already clean project may be
 * left over from before, so those count only once `SAVE_SETTLE_MS` has passed.
 */
export function saveOutcome(
	before: SaveView | null,
	now: SaveView | null,
	waitedMs: number
): 'saved' | 'failed' | 'pending' {
	if (now === null) return 'pending';
	const settled = waitedMs >= SAVE_SETTLE_MS;
	if (isSaveFailure(now.status) && (settled || now.status !== before?.status)) return 'failed';
	if (!now.projectDirty && (settled || before?.projectDirty)) return 'saved';
	return 'pending';
}

/** Wait for a dispatched save to land. Resolves to null once saved, else to the error to show. */
export async function waitForSave(read: () => SaveView | null): Promise<string | null> {
	const before = read();
	const start = performance.now();
	let waited = 0;
	while (waited < SAVE_TIMEOUT_MS) {
		const now = read();
		const outcome = saveOutcome(before, now, waited);
		if (outcome === 'saved') return null;
		if (outcome === 'failed' && now !== null) return now.status;
		await new Promise((resolve) => setTimeout(resolve, SAVE_POLL_MS));
		waited = performance.now() - start;
	}
	return 'Save did not complete. Please try again.';
}

/**
 * Modal state for confirming quit when the project has unsaved changes.
 */
export class QuitConfirmStore {
	private isOpen = $state(false);
	private isBusy = $state(false);
	private allowed = $state(false);
	private errorMessage = $state<string | null>(null);

	get openState(): boolean {
		return this.isOpen;
	}

	get busy(): boolean {
		return this.isBusy;
	}

	get allowingQuit(): boolean {
		return this.allowed;
	}

	get error(): string | null {
		return this.errorMessage;
	}

	open(): void {
		if (!this.allowed) {
			this.errorMessage = null;
			this.isOpen = true;
		}
	}

	close(): void {
		this.isOpen = false;
		this.isBusy = false;
		this.errorMessage = null;
	}

	setBusy(value: boolean): void {
		this.isBusy = value;
	}

	setError(msg: string | null): void {
		this.errorMessage = msg;
	}

	allowQuit(): void {
		this.allowed = true;
		this.isOpen = false;
		this.isBusy = false;
		this.errorMessage = null;
	}
}

export const quitConfirmStore = new QuitConfirmStore();
