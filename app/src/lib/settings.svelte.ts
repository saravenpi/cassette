import { selectMidiInput, sendNow } from './api';

export type SettingsTab = 'audio' | 'updates' | 'general';

const STORAGE_KEY_AUTO_UPDATE = 'cassette:autoUpdate';
const STORAGE_KEY_OUTPUT_DEVICE = 'cassette:outputDevice';
const STORAGE_KEY_INPUT_DEVICE = 'cassette:inputDevice';
const STORAGE_KEY_MIDI_INPUT = 'cassette:midiInput';

function loadAutoUpdate(): boolean {
	try {
		const val = globalThis.localStorage?.getItem(STORAGE_KEY_AUTO_UPDATE);
		return val === 'false' ? false : true;
	} catch {
		return true;
	}
}

function saveAutoUpdate(val: boolean): void {
	try {
		globalThis.localStorage?.setItem(STORAGE_KEY_AUTO_UPDATE, String(val));
	} catch {
		return;
	}
}

function loadString(key: string, fallback: string): string {
	try {
		return globalThis.localStorage?.getItem(key) || fallback;
	} catch {
		return fallback;
	}
}

function saveString(key: string, val: string): void {
	try {
		globalThis.localStorage?.setItem(key, val);
	} catch {
		return;
	}
}

export class SettingsStore {
	isOpen = $state(false);
	activeTab = $state<SettingsTab>('audio');
	autoUpdate = $state(loadAutoUpdate());
	outputDevice = $state(loadString(STORAGE_KEY_OUTPUT_DEVICE, 'default'));
	inputDevice = $state(loadString(STORAGE_KEY_INPUT_DEVICE, 'default'));
	midiInput = $state(loadString(STORAGE_KEY_MIDI_INPUT, 'none'));
	midiStatus = $state<string | null>(null);
	private syncedOutputDevice = false;
	private syncedMidiInput = false;

	get open(): boolean {
		return this.isOpen;
	}

	set open(val: boolean) {
		this.isOpen = val;
	}

	show = (tab?: SettingsTab | string): void => {
		if (tab === 'audio' || tab === 'updates' || tab === 'general') {
			this.activeTab = tab as SettingsTab;
		}
		this.isOpen = true;
	};

	close = (): void => {
		this.isOpen = false;
	};

	toggle = (): void => {
		this.isOpen = !this.isOpen;
	};

	setOpen = (val: boolean): void => {
		this.isOpen = val;
	};

	setAutoUpdate = (enabled: boolean): void => {
		this.autoUpdate = enabled;
		saveAutoUpdate(enabled);
	};

	setOutputDevice = (device: string): void => {
		this.outputDevice = device;
		this.syncedOutputDevice = true;
		saveString(STORAGE_KEY_OUTPUT_DEVICE, device);
		sendNow({ setOutputDevice: { device: device === 'default' ? null : device } });
	};

	syncOutputDevice = (): void => {
		if (this.syncedOutputDevice) return;
		this.syncedOutputDevice = true;
		if (this.outputDevice && this.outputDevice !== 'default') {
			sendNow({ setOutputDevice: { device: this.outputDevice } });
		}
		if (this.inputDevice && this.inputDevice !== 'default') {
			sendNow({ setInputDevice: { device: this.inputDevice } });
		}
	};

	setInputDevice = (device: string): void => {
		this.inputDevice = device;
		saveString(STORAGE_KEY_INPUT_DEVICE, device);
		sendNow({ setInputDevice: { device: device === 'default' ? null : device } });
	};

	setMidiInput = (port: string): void => {
		this.midiInput = port;
		this.syncedMidiInput = true;
		this.midiStatus = null;
		saveString(STORAGE_KEY_MIDI_INPUT, port);
		const target = port === 'none' ? null : port;
		void selectMidiInput(target)
			.then((connected) => {
				this.midiStatus = connected ? `Connected: ${connected}` : null;
			})
			.catch((error: unknown) => {
				this.midiStatus = error instanceof Error ? error.message : String(error);
			});
	};

	syncMidiInput = (): void => {
		if (this.syncedMidiInput) return;
		this.syncedMidiInput = true;
		if (this.midiInput && this.midiInput !== 'none') {
			void selectMidiInput(this.midiInput)
				.then((connected) => {
					this.midiStatus = connected ? `Connected: ${connected}` : null;
				})
				.catch((error: unknown) => {
					this.midiStatus = error instanceof Error ? error.message : String(error);
				});
		}
	};
}

export const settingsStore = new SettingsStore();
export const settings = settingsStore;
