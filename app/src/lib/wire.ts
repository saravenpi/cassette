/**
 * The wire contract, mirroring `src/ui/view.rs` and `src/events/types.rs`. Rust
 * serializes with `rename_all = "camelCase"`, so these names match exactly.
 */

export type TrackKind = 'midi' | 'audio';

export type WarpMode = 'off' | 'rePitch' | 'beats' | 'complex';

/** The oscillator shapes the engine knows, as it serializes them. */
export type OscillatorShape = 'sine' | 'square' | 'saw' | 'triangle' | 'pulse' | 'noise';

export type FilterMode = 'lowPass' | 'highPass' | 'bandPass';

export type LfoTarget = 'off' | 'pitch' | 'cutoff' | 'pwm';

/** Sentinel track index representing the master bus. */
export const MASTER_TRACK = 999;

/** Which block of which track the engine's cursor sits on. */
export interface Cursor {
	block: number;
	track: number;
}

/** One note of a MIDI block; its start is relative to the block. */
export interface NoteView {
	pitch: number;
	startBeats: number;
	lengthBeats: number;
	velocity: number;
}

/** One block on a track's lane, in beats from the top of the song. */
export interface BlockView {
	name: string;
	kind: TrackKind;
	startBeats: number;
	lengthBeats: number;
	source: string;
	selected: boolean;
	notes: NoteView[];
	offsetSeconds: number;
	rate: number;
	sourceBpm?: number;
	warpMode?: WarpMode;
	gainDb?: number;
	transposeSemitones?: number;
	reverse?: boolean;
	fadeInBeats?: number;
	fadeOutBeats?: number;
}

export type EffectKind =
	| 'eq'
	| 'eqEight'
	| 'filter'
	| 'saturator'
	| 'compressor'
	| 'delay'
	| 'reverb'
	| 'chorus'
	| 'phaser'
	| 'autoPan'
	| 'bitCrusher'
	| 'utility'
	| 'limiter'
	| 'pitchShifter';

export type ParamUnit =
	| 'decibels'
	| 'hertz'
	| 'milliseconds'
	| 'beats'
	| 'ratio'
	| 'percent'
	| 'choice'
	| 'semitones'
	| 'cents';

/** One effect in a track's chain; `params` follows its kind's spec. */
export interface EffectView {
	id: number;
	kind: EffectKind;
	name: string;
	enabled: boolean;
	params: number[];
	sidechain: number | null;
}

/** One parameter of an effect kind. A choice indexes `choices`. */
export interface ParamSpecView {
	name: string;
	min: number;
	max: number;
	default: number;
	unit: ParamUnit;
	log: boolean;
	choices: string[];
}

/** One effect kind the engine builds in. */
export interface EffectSpecView {
	kind: EffectKind;
	name: string;
	takesSidechain: boolean;
	params: ParamSpecView[];
}

/** Order an arpeggiator plays the held notes in. */
export type ArpStyle = 'up' | 'down' | 'upDown' | 'downUp' | 'converge' | 'diverge' | 'playOrder' | 'random';

/** Length of one arpeggiator step, as a note value; `T` marks a triplet. */
export type ArpRate = '1/1' | '1/2' | '1/4' | '1/8' | '1/16' | '1/32' | '1/4T' | '1/8T' | '1/16T';

/** A MIDI track's arpeggiator settings, mirroring `src/models/arp.rs`. */
export interface ArpView {
	enabled: boolean;
	style: ArpStyle;
	rate: ArpRate;
	gate: number;
	distance: number;
	steps: number;
	swing: number;
	velocityDecay: number;
	velocityTarget: number;
	seed: number;
}

/** Which parameter on a track an automation lane modulates. */
export type SynthParam =
	| 'cutoff'
	| 'resonance'
	| 'filterEnv'
	| 'detune'
	| 'sub'
	| 'osc2Level'
	| 'pulseWidth'
	| 'glide'
	| 'lfoRate'
	| 'lfoDepth'
	| 'decay'
	| 'release';

export type AutomationTarget =
	| 'trackVolume'
	| 'trackPan'
	| { synthParam: { param: SynthParam } }
	| { effectParam: { effectIndex: number; paramIndex: number } };

/** One breakpoint on an automation curve; `value` is normalized `0..=1`, `curve` is `-1..=1`. */
export interface AutomationPoint {
	beat: number;
	value: number;
	curve: number;
}

/** One parameter automation lane on a track, mirroring `src/models/automation.rs`. */
export interface AutomationLaneView {
	target: AutomationTarget;
	points: AutomationPoint[];
	enabled: boolean;
}

/** A track: its voice, its mixer strip, and its blocks. */
export interface TrackView {
	name: string;
	kind: TrackKind;
	preset: string;
	waveform: string;
	gain: number;
	octave: number;
	attack: number;
	decay: number;
	sustain: number;
	release: number;
	volume: number;
	pan: number;
	muted: boolean;
	solo: boolean;
	monitor?: boolean;
	level: number;
	peak?: number;
	colorIndex: number;
	notesRevision: number;
	blocks: BlockView[];
	effects: EffectView[];
	automationLanes?: AutomationLaneView[];
	instrumentEnabled: boolean;
	cutoff: number;
	resonance: number;
	detune: number;
	sub: number;
	arp: ArpView;
	unison: number;
	fmRatio: number;
	fmIndex: number;
	filterMode?: FilterMode;
	filterEnv?: number;
	pulseWidth?: number;
	unisonSpread?: number;
	glide?: number;
	osc2Waveform?: string;
	osc2Octave?: number;
	osc2Detune?: number;
	osc2Level?: number;
	lfoRate?: number;
	lfoDepth?: number;
	lfoTarget?: LfoTarget;
}

/** A rectangle of the arrangement: a run of tracks and a span of beats. */
export interface BeatRange {
	firstTrack: number;
	lastTrack: number;
	startBeats: number;
	endBeats: number;
}

/** One block of one track. */
export interface TrackBlock {
	track: number;
	block: number;
}

/** The new values of one note in a batch edit. */
export interface NoteEdit {
	note: number;
	pitch: number;
	startBeats: number;
	lengthBeats: number;
	velocity: number;
}

/** What the clipboard holds. */
export interface ClipboardView {
	tracks: number;
	lengthBeats: number;
}

/** The stretch of the timeline the transport loops over, in beats. */
export interface LoopRegion {
	startBeats: number;
	endBeats: number;
}

/** Everything worth drawing this frame. */
export interface UiState {
	bpm: number;
	playing: boolean;
	recording: boolean;
	metronome: boolean;
	countInBars: number;
	countInBeatsLeft: number;
	recordQuantizeBeats: number;
	looping: boolean;
	loopRegion: LoopRegion | null;
	transportPositionBeats: number;
	lengthBeats: number;
	bars: number;
	beatsPerBar: number;
	cursor: Cursor;
	octave: number;
	presets: string[];
	effectCatalog: EffectSpecView[];
	tracks: TrackView[];
	status: string;
	renaming: boolean;
	canUndo: boolean;
	canRedo: boolean;
	backend: string;
	backendNote: string;
	sampleRate: number;
	projectPath: string | null;
	projectDirty: boolean;
	clipboard: ClipboardView | null;
	exportProgress?: number | null;
	masterVolume?: number;
	masterLevel?: number;
	masterLevelL?: number;
	masterLevelR?: number;
	masterPeakL?: number;
	masterPeakR?: number;
	masterRmsL?: number;
	masterRmsR?: number;
	masterCorrelation?: number;
	masterEffects?: EffectView[];
	missingSamples?: string[];
}

/** One audio file as a block draws it: its peaks and its length in seconds. */
export interface Waveform {
	peaks: number[];
	seconds: number;
}

export interface ClipSpectrum {
	overall: number[];
	slices: number[][];
	durationSeconds: number;
}

export interface AudioDeviceList {
	outputs: string[];
	inputs: string[];
	defaultOutput: string | null;
	defaultInput: string | null;
}

export type SampleKind = 'dir' | 'wav' | 'audio' | 'project' | 'other';

/** One entry the file browser can show. */
export interface SampleEntry {
	name: string;
	path: string;
	kind: SampleKind;
	size: number;
	modifiedMs: number;
}

/**
 * Serde's default external tagging: unit variants are bare strings, newtype and
 * struct variants are single-key objects keyed by the camelCase variant name.
 */
export type EngineEvent =
	| 'togglePlay'
	| 'stop'
	| 'toggleLoop'
	| { seek: { beats: number } }
	| { setLoopRegion: { startBeats: number; endBeats: number } }
	| 'addBlock'
	| 'deleteBlock'
	| 'cycleTrackKind'
	| 'renameBlock'
	| 'textBackspace'
	| 'cancelRename'
	| 'toggleMute'
	| 'toggleSolo'
	| { moveTrack: number }
	| { moveBlock: number }
	| { selectTrack: { track: number } }
	| { selectBlock: { track: number; block: number } }
	| { toggleBlockSelection: { track: number; block: number } }
	| { selectBlockRange: { track: number; block: number } }
	| 'selectAllBlocks'
	| {
			selectBlocksInRange: {
				firstTrack: number;
				lastTrack: number;
				startBeats: number;
				endBeats: number;
			};
	  }
	| { createBlock: { track: number; startBeats: number; lengthBeats: number } }
	| { placeBlock: { track: number; block: number; targetTrack: number; startBeats: number } }
	| { resizeBlock: { track: number; block: number; lengthBeats: number } }
	| { deleteBlockAt: { track: number; block: number } }
	| { splitBlock: { track: number; block: number; atBeats: number } }
	| { duplicateBlock: { track: number; block: number } }
	| { trimBlockStart: { track: number; block: number; startBeats: number } }
	| { stretchBlock: { track: number; block: number; lengthBeats: number } }
	| {
			setBlockFades: {
				track: number;
				block: number;
				fadeInBeats: number;
				fadeOutBeats: number;
			};
	  }
	| { setOutputDevice: { device: string | null } }
	| { setInputDevice: { device: string | null } }
	| { setTrackMonitor: { track: number; enabled: boolean } }
	| {
			addNote: {
				track: number;
				block: number;
				pitch: number;
				startBeats: number;
				lengthBeats: number;
				velocity: number;
			};
	  }
	| { moveNote: { track: number; block: number; note: number; pitch: number; startBeats: number } }
	| { resizeNote: { track: number; block: number; note: number; lengthBeats: number } }
	| { setNoteVelocity: { track: number; block: number; note: number; velocity: number } }
	| { deleteNote: { track: number; block: number; note: number } }
	| { importSample: { track: number; path: string; startBeats: number } }
	| { textInput: string }
	| { volumeDelta: number }
	| { panDelta: number }
	| { bpmDelta: number }
	| { octaveDelta: number }
	| { setTrackMix: { track: number; volume: number; pan: number; muted: boolean; solo: boolean } }
	| { setPreset: { track: number; preset: string } }
	| {
			setInstrument: {
				track: number;
				gain: number;
				octave: number;
				attack: number;
				decay: number;
				sustain: number;
				release: number;
			};
	  }
	| { noteOn: { pitch: number; velocity: number } }
	| { noteOff: { pitch: number } }
	| 'toggleRecord'
	| 'toggleMetronome'
	| { setCountIn: { bars: number } }
	| { setRecordQuantize: { gridBeats: number } }
	| { quantizeBlock: { track: number; block: number; gridBeats: number; notes: number[] } }
	| { addNotes: { track: number; block: number; notes: NoteView[] } }
	| { editNotes: { track: number; block: number; edits: NoteEdit[] } }
	| { deleteNotes: { track: number; block: number; notes: number[] } }
	| { addTrack: { kind: TrackKind } }
	| { deleteTrack: { track: number } }
	| { duplicateTrack: { track: number } }
	| { renameTrack: { track: number; name: string } }
	| { reorderTrack: { from: number; to: number } }
	| { setTrackColor: { track: number; colorIndex: number } }
	| { copyRange: { range: BeatRange } }
	| { cutRange: { range: BeatRange } }
	| { deleteRange: { range: BeatRange } }
	| { pasteRange: { track: number; startBeats: number } }
	| { duplicateRange: { range: BeatRange } }
	| 'deleteSelectedBlocks'
	| 'copySelectedBlocks'
	| 'duplicateSelectedBlocks'
	| { moveSelectedBlocks: { deltaBeats: number; deltaTracks: number } }
	| { setEffectSidechain: { track: number; index: number; source: number | null } }
	| { setInstrumentEnabled: { track: number; enabled: boolean } }
	| { setInstrumentTone: { track: number; cutoff: number; resonance: number; detune: number; sub: number } }
	| { setInstrumentWaveform: { track: number; waveform: OscillatorShape } }
	| {
			setInstrumentSynth: {
				track: number;
				unison: number;
				unisonSpread: number;
				filterMode: FilterMode;
				filterEnv: number;
				fmRatio: number;
				fmIndex: number;
				pulseWidth: number;
				glide: number;
				osc2Waveform: OscillatorShape;
				osc2Octave: number;
				osc2Detune: number;
				osc2Level: number;
				lfoRate: number;
				lfoDepth: number;
				lfoTarget: LfoTarget;
			};
	  }
	| { setTrackArp: { track: number; arp: ArpView } }
	| { addEffect: { track: number; kind: EffectKind; index: number | null } }
	| {
			pasteEffect: {
				track: number;
				index?: number | null;
				kind: EffectKind;
				params: number[];
				enabled: boolean;
				sidechain?: number | null;
			};
	  }
	| { duplicateEffect: { track: number; index: number } }
	| { removeEffect: { track: number; index: number } }
	| { moveEffect: { track: number; from: number; to: number } }
	| { setEffectEnabled: { track: number; index: number; enabled: boolean } }
	| { setEffectParam: { track: number; index: number; param: number; value: number } }
	| {
			setAutomationPoint: {
				track: number;
				target: AutomationTarget;
				beat: number;
				value: number;
				curve?: number;
			};
	  }
	| {
			moveAutomationPoint: {
				track: number;
				target: AutomationTarget;
				index: number;
				beat: number;
				value: number;
			};
	  }
	| {
			setAutomationSegmentCurve: {
				track: number;
				target: AutomationTarget;
				index: number;
				curve: number;
			};
	  }
	| { deleteAutomationPoint: { track: number; target: AutomationTarget; index: number } }
	| { clearAutomationLane: { track: number; target: AutomationTarget } }
	| { setAutomationLaneEnabled: { track: number; target: AutomationTarget; enabled: boolean } }
	| { setMasterVolume: { volume: number } }
	| { exportStems: { dir?: string | null } }
	| { exportAudio: { path: string | null } }
	| { exportProject: { path: string | null } }
	| { loadProject: { path: string | null } }
	| { relinkSample: { oldPath: string; newPath: string } }
	| { searchMissingSamples: { folder: string } }
	| { consolidateBlocks: { blocks: TrackBlock[] } }
	| { setBlockWarpMode: { track: number; block: number; warpMode: WarpMode } }
	| { setBlockGain: { track: number; block: number; gainDb: number } }
	| { setBlockTranspose: { track: number; block: number; transposeSemitones: number } }
	| { setBlockReverse: { track: number; block: number; reverse: boolean } }
	| { setBpm: { bpm: number } }
	| 'tapTempo'
	| 'undo'
	| 'redo'
	| 'checkpoint';

