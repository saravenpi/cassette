/**
 * Modal state for recovering missing audio samples.
 */
class MissingSamplesStore {
	private isOpen = $state(false);

	get openState(): boolean {
		return this.isOpen;
	}

	open(): void {
		this.isOpen = true;
	}

	close(): void {
		this.isOpen = false;
	}
}

export const missingSamplesStore = new MissingSamplesStore();
