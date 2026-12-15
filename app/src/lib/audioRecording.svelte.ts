import { saveRecordedSample } from './api';

export interface RecordedAudio {
	pcm: Float32Array;
	sampleRate: number;
}

interface RecordingSession {
	request(event: unknown): Promise<boolean>;
	report?(message: string): void;
}

export function formatMicrophoneError(error: unknown): string {
	const name =
		typeof error === 'object' && error !== null && 'name' in error
			? String((error as { name?: unknown }).name ?? '')
			: '';
	const detail = error instanceof Error ? error.message : String(error ?? '');
	if (name === 'NotAllowedError' || name === 'PermissionDeniedError' || /permission denied|not allowed/i.test(detail)) {
		return 'Microphone permission denied. Enable Microphone access for Cassette in System Settings.';
	}
	if (name === 'NotFoundError' || name === 'DevicesNotFoundError' || /not found|no .*device/i.test(detail)) {
		return 'No microphone found. Connect an audio input device and try again.';
	}
	if (name === 'NotReadableError' || name === 'TrackStartError') {
		return 'Microphone could not be opened. Check if another application is using it.';
	}
	if (name === 'OverconstrainedError') return 'Selected audio input device is unavailable.';
	if (name === 'SecurityError') return 'Microphone access is blocked in this webview context.';
	return detail || 'Failed to access microphone.';
}

export function encodeWav(samples: Float32Array, sampleRate: number, numChannels = 1): Blob {
	const dataSize = samples.length * 2;
	const buffer = new ArrayBuffer(44 + dataSize);
	const view = new DataView(buffer);
	const writeTag = (offset: number, tag: string) => {
		for (let i = 0; i < 4; i++) view.setUint8(offset + i, tag.charCodeAt(i));
	};
	writeTag(0, 'RIFF');
	view.setUint32(4, 36 + dataSize, true);
	writeTag(8, 'WAVE');
	writeTag(12, 'fmt ');
	view.setUint32(16, 16, true);
	view.setUint16(20, 1, true);
	view.setUint16(22, numChannels, true);
	view.setUint32(24, sampleRate, true);
	view.setUint32(28, sampleRate * numChannels * 2, true);
	view.setUint16(32, numChannels * 2, true);
	view.setUint16(34, 16, true);
	writeTag(36, 'data');
	view.setUint32(40, dataSize, true);

	let offset = 44;
	for (let i = 0; i < samples.length; i++) {
		const sample = Math.max(-1, Math.min(1, samples[i]));
		const int16 = sample < 0 ? Math.round(sample * 0x8000) : Math.round(sample * 0x7fff);
		view.setInt16(offset, int16, true);
		offset += 2;
	}
	return new Blob([buffer], { type: 'audio/wav' });
}

export class AudioRecorder {
	isRecording = $state(false);
	lastError = $state<string | null>(null);

	private targetTrack = 0;
	private startBeats = 0;
	private stream: MediaStream | null = null;
	private audioContext: AudioContext | null = null;
	private processor: ScriptProcessorNode | null = null;
	private sourceNode: MediaStreamAudioSourceNode | null = null;
	private chunks: Float32Array[] = [];
	private totalSamples = 0;
	private startToken = 0;
	private sessionRef: RecordingSession | null = null;

	constructor(sessionContext?: RecordingSession) {
		this.sessionRef = sessionContext ?? null;
	}

	encodeWav(samples: Float32Array, sampleRate: number, numChannels = 1): Blob {
		return encodeWav(samples, sampleRate, numChannels);
	}

	private async resolveSession(): Promise<RecordingSession | null> {
		if (this.sessionRef) return this.sessionRef;
		try {
			const mod = await import('./session.svelte');
			return mod.session;
		} catch {
			return null;
		}
	}

	private async reportError(message: string): Promise<void> {
		this.lastError = message;
		const targetSession = await this.resolveSession();
		targetSession?.report?.(message);
	}

	async start(trackIndex: number, startBeats: number, deviceId?: string | null): Promise<boolean> {
		if (this.isRecording) await this.stop();
		const token = ++this.startToken;
		this.lastError = null;
		this.targetTrack = trackIndex;
		this.startBeats = startBeats;
		this.chunks = [];
		this.totalSamples = 0;

		try {
			if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getUserMedia) {
				await this.reportError('Microphone access is unavailable in this webview context.');
				return false;
			}
			const audio: MediaTrackConstraints = {
				echoCancellation: false,
				noiseSuppression: false,
				autoGainControl: false
			};
			if (deviceId && deviceId !== 'default') audio.deviceId = { ideal: deviceId };
			const stream = await navigator.mediaDevices.getUserMedia({ audio });
			if (token !== this.startToken) {
				for (const track of stream.getTracks()) track.stop();
				return false;
			}
			this.stream = stream;

			const AudioCtx =
				typeof window !== 'undefined'
					? window.AudioContext ||
						(window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext
					: null;
			if (!AudioCtx) {
				this.cleanup();
				await this.reportError('Web Audio API is unavailable for microphone capture.');
				return false;
			}

			this.audioContext = new AudioCtx();
			this.sourceNode = this.audioContext.createMediaStreamSource(this.stream);
			this.processor = this.audioContext.createScriptProcessor(4096, 1, 1);
			this.processor.onaudioprocess = (event: AudioProcessingEvent) => {
				if (!this.isRecording) return;
				const copy = new Float32Array(event.inputBuffer.getChannelData(0));
				this.chunks.push(copy);
				this.totalSamples += copy.length;
			};
			this.sourceNode.connect(this.processor);
			this.processor.connect(this.audioContext.destination);
			this.isRecording = true;
			return true;
		} catch (error) {
			this.cleanup();
			this.isRecording = false;
			await this.reportError(formatMicrophoneError(error));
			return false;
		}
	}

	async stop(): Promise<RecordedAudio | null> {
		this.startToken++;
		if (!this.isRecording && this.chunks.length === 0) {
			this.cleanup();
			return null;
		}
		this.isRecording = false;
		const sampleRate = this.audioContext?.sampleRate ?? 44100;
		this.cleanup();
		if (this.totalSamples === 0) return null;

		const pcm = new Float32Array(this.totalSamples);
		let offset = 0;
		for (const chunk of this.chunks) {
			pcm.set(chunk, offset);
			offset += chunk.length;
		}
		this.chunks = [];
		this.totalSamples = 0;

		const bytes = new Uint8Array(await encodeWav(pcm, sampleRate).arrayBuffer());
		const filename = `recording_${Date.now()}_track${this.targetTrack + 1}.wav`;
		let wavPath: string | null = null;
		try {
			wavPath = await saveRecordedSample(filename, bytes);
		} catch (error) {
			await this.reportError(error instanceof Error ? error.message : 'Failed to save recorded audio.');
		}
		const targetSession = await this.resolveSession();
		if (wavPath !== null && targetSession) {
			await targetSession.request({
				importSample: { track: this.targetTrack, path: wavPath, startBeats: this.startBeats }
			});
		}
		return { pcm, sampleRate };
	}

	private cleanup(): void {
		if (this.processor) {
			try {
				this.processor.disconnect();
				this.processor.onaudioprocess = null;
			} catch {}
			this.processor = null;
		}
		if (this.sourceNode) {
			try {
				this.sourceNode.disconnect();
			} catch {}
			this.sourceNode = null;
		}
		if (this.audioContext) {
			try {
				if (this.audioContext.state !== 'closed') void this.audioContext.close();
			} catch {}
			this.audioContext = null;
		}
		if (this.stream) {
			try {
				this.stream.getTracks().forEach((track) => track.stop());
			} catch {}
			this.stream = null;
		}
	}
}

export const audioRecorder = new AudioRecorder();
