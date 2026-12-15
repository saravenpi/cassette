/**
 * The geometry of the timeline: one pixel scale that the ruler, the lanes and
 * the playhead all derive from, the snap grid, the bar maths and the drawing
 * maths the lanes share. Every function here is pure.
 */

/** Most tracks a song holds; matches the engine's `MAX_TRACKS`. */
export const MAX_TRACKS = 128;

/** Pixels per beat at rest, and the range the zoom keys move through. */
export const ZOOM_DEFAULT = 32;
export const ZOOM_MIN = 8;
export const ZOOM_MAX = 4096;
const ZOOM_STEP = 1.25;

/** Grid steps the snap picks from, coarsest first, in beats. */
const GRID_STEPS = [2, 1, 1 / 2, 1 / 4, 1 / 8, 1 / 16, 1 / 32, 1 / 64, 1 / 128, 1 / 256];
/** Narrowest a grid step may be on screen before the snap picks a coarser one. */
const MIN_GRID_PX = 12;
/** Shortest block a resize can leave behind: one sixteenth note. */
export const MIN_LENGTH_BEATS = 0.25;
/** Length a double-clicked block is created with: one bar. */
export const DEFAULT_LENGTH_BEATS = 4;
/** Narrowest a block may be drawn, so a short one stays grabbable. */
export const MIN_BLOCK_PX = 14;

/** Bars the ruler draws even when the song is empty. */
export const MIN_BARS = 8;
/** Narrowest a bar may be before its number is drawn every other bar, or fourth. */
export const MIN_LABEL_PX = 44;

/** Track rows, the ruler strip and the header column, in pixels. */
export const DEFAULT_ROW_HEIGHT = 64;
export const ROW_HEIGHT = 64;
export const MIN_ROW_HEIGHT = 32;
export const MAX_ROW_HEIGHT = 300;
export const RULER_HEIGHT = 56;
export const HEADER_WIDTH = 200;
export const MIN_HEADER_WIDTH = 150;
export const MAX_HEADER_WIDTH = 480;

/** Track header sidebar width held inside the allowed range for a viewport width. */
export function clampHeaderWidth(width: number, viewportWidth: number): number {
	const max = Math.max(MIN_HEADER_WIDTH, Math.min(MAX_HEADER_WIDTH, Math.floor(viewportWidth * 0.45)));
	return Math.round(Math.min(max, Math.max(MIN_HEADER_WIDTH, width)));
}

/** Beats to pixels at a scale. */
export function beatsToPx(beats: number, pxPerBeat: number): number {
	return beats * pxPerBeat;
}

/** Pixels to beats at a scale. */
export function pxToBeats(px: number, pxPerBeat: number): number {
	return px / pxPerBeat;
}

/**
 * The grid step at a zoom: the finest step still at least `MIN_GRID_PX` wide,
 * so zooming in snaps to finer divisions the way other DAWs do.
 */
export function gridStep(pxPerBeat: number): number {
	const fine = GRID_STEPS.filter((step) => step * pxPerBeat >= MIN_GRID_PX);
	return fine[fine.length - 1] ?? GRID_STEPS[0];
}

/** Clamp a beat to a grid of `step` beats, or leave it free when Alt holds the drag. */
export function snapBeats(beats: number, step: number, free = false): number {
	const snapped = free || step <= 0 ? beats : Math.round(beats / step) * step;
	return Math.max(0, snapped);
}

/**
 * A left-edge trim: the new start held between `floor` and one shortest block
 * before `end`, which does not move, and the length that leaves.
 */
export function trimSpan(
	start: number,
	end: number,
	floor: number
): { startBeats: number; lengthBeats: number } {
	const startBeats = Math.min(Math.max(start, floor), end - MIN_LENGTH_BEATS);
	return { startBeats, lengthBeats: end - startBeats };
}

/** Slowest and fastest an audio block may play its material, as the engine clamps it. */
export const MIN_RATE = 0.25;
export const MAX_RATE = 4;
/** Longest block the engine keeps, in beats. */
export const MAX_LENGTH_BEATS = 512;

/**
 * The length a stretch to `wanted` beats ends at: the block's material, which
 * is `length * rate`, held fixed while the rate stays inside the engine's range.
 */
export function stretchLength(length: number, rate: number, wanted: number): number {
	const material = length * rate;
	const span = Math.min(Math.max(wanted, material / MAX_RATE), material / MIN_RATE);
	return Math.min(Math.max(span, MIN_LENGTH_BEATS), MAX_LENGTH_BEATS);
}

/** The BPM that governs an audio block's material timing: its source BPM when warped, else song BPM. */
export function effectiveBpm(bpm: number, warpMode?: string, sourceBpm?: number): number {
	const warped =
		warpMode !== undefined && warpMode !== 'off' && sourceBpm !== undefined && sourceBpm >= 20;
	return warped ? sourceBpm : bpm;
}

/** Seconds of source material one beat of an audio block covers, matching Rust `material_per_beat`. */
export function materialPerBeat(
	bpm: number,
	rate: number,
	warpMode?: string,
	sourceBpm?: number
): number {
	const activeBpm = effectiveBpm(bpm, warpMode, sourceBpm);
	if (activeBpm <= 0 || rate <= 0) return 0;
	return (60 / activeBpm) * rate;
}

/**
 * The horizontal slice of a block that intersects the visible timeline viewport,
 * in pixels relative to the block's left edge and as fractional shares of its duration.
 */
export function visibleBlockSlice(
	blockLeft: number,
	blockWidth: number,
	viewLeft: number,
	viewWidth: number,
	overscan = 256
): { leftPx: number; widthPx: number; startRatio: number; endRatio: number } | null {
	if (blockWidth <= 0) return null;
	if (viewWidth <= 0) {
		return { leftPx: 0, widthPx: blockWidth, startRatio: 0, endRatio: 1 };
	}
	const minX = Math.max(0, viewLeft - overscan);
	const maxX = viewLeft + viewWidth + overscan;
	const sliceStart = Math.max(blockLeft, minX);
	const sliceEnd = Math.min(blockLeft + blockWidth, maxX);
	if (sliceEnd <= sliceStart) return null;
	const leftPx = sliceStart - blockLeft;
	const widthPx = sliceEnd - sliceStart;
	return {
		leftPx,
		widthPx,
		startRatio: leftPx / blockWidth,
		endRatio: (leftPx + widthPx) / blockWidth
	};
}

/**
 * The stretch of a waveform's x axis a block shows, in peak indices: from the
 * point its offset reaches into the file, for as many seconds of material as
 * its length plays at its rate. Past the file's end the window runs on blank.
 */
export function waveWindow(
	offsetSeconds: number,
	lengthBeats: number,
	bpm: number,
	rate: number,
	seconds: number,
	buckets: number
): { x: number; width: number } {
	if (seconds <= 0 || bpm <= 0 || buckets <= 1) return { x: 0, width: Math.max(1, buckets - 1) };
	const perSecond = (buckets - 1) / seconds;
	const played = ((lengthBeats * 60) / bpm) * rate;
	return { x: offsetSeconds * perSecond, width: Math.max(played * perSecond, 0.001) };
}

/** Bars of empty room the ruler keeps after the last clip. */
export const TAIL_BARS = 8;
/** Quietest level a meter draws, in dB. */
const METER_FLOOR_DB = -60;

/** Meter height in 0..100 for a linear level, on a dB scale so 0 dBFS is the top. */
export function meterPercent(level: number): number {
	if (!(level > 0)) return 0;
	const db = 20 * Math.log10(level);
	return Math.min(100, Math.max(0, ((db - METER_FLOOR_DB) / -METER_FLOOR_DB) * 100));
}

/** Whether a linear level has reached full scale and clips. */
export function meterClips(level: number): boolean {
	return level > 1.001;
}

/** Where `value` sits between `min` and `max`, as a CSS percentage for a slider's fill. */
export function rangePercent(value: number, min: number, max: number): string {
	const span = max - min;
	const share = span > 0 ? (value - min) / span : 0;
	return `${Math.min(100, Math.max(0, share * 100))}%`;
}

/** Keep a scale inside the zoom range. */
export function clampZoom(pxPerBeat: number): number {
	return Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, pxPerBeat));
}

/** How strongly one pixel of wheel travel zooms; a notch of about 100 px is one press. */
const WHEEL_ZOOM_RATE = 0.0022;

/**
 * The scale after a wheel movement of `deltaY` pixels, clamped. It is
 * exponential, so a trackpad's many small deltas and a mouse notch's one big
 * delta zoom alike.
 */
export function zoomByWheel(pxPerBeat: number, deltaY: number): number {
	return clampZoom(pxPerBeat * Math.exp(-deltaY * WHEEL_ZOOM_RATE));
}

/**
 * The scroll offset that keeps the beat under a pointer `x` pixels into the
 * view in place when the scale changes from `from` to `to`.
 */
export function anchoredScroll(scrollLeft: number, x: number, from: number, to: number): number {
	return Math.max(0, ((scrollLeft + x) / from) * to - x);
}

/** The next scale one zoom press away, clamped. */
export function zoomBy(pxPerBeat: number, direction: number): number {
	return clampZoom(direction > 0 ? pxPerBeat * ZOOM_STEP : pxPerBeat / ZOOM_STEP);
}

/** Where a beat sits: bar and beat counting from one, plus the rest of the beat. */
interface Position {
	bar: number;
	beat: number;
	fraction: number;
}

/** Split an absolute beat into bar, beat and the fractional beat inside it. */
export function position(beats: number, beatsPerBar: number): Position {
	const per = beatsPerBar > 0 ? beatsPerBar : 4;
	const safe = Math.max(0, beats);
	const bar = Math.floor(safe / per);
	const into = safe - bar * per;
	const beat = Math.floor(into);
	return { bar: bar + 1, beat: beat + 1, fraction: into - beat };
}

/** A beat as `bar.beat`, the way the transport reads it. */
export function formatPosition(beats: number, beatsPerBar: number): string {
	const at = position(beats, beatsPerBar);
	return `${at.bar}.${at.beat}`;
}

/** The count-in still to go as `-N` beats, rounded up, or null when none is running. */
export function formatCountIn(beatsLeft: number): string | null {
	return beatsLeft > 0 ? `-${Math.ceil(beatsLeft)}` : null;
}

/** A beat as `bar.beat.hundredths`, precise enough to place a cut by eye. */
export function formatPrecise(beats: number, beatsPerBar: number): string {
	const at = position(beats, beatsPerBar);
	const hundredths = Math.min(99, Math.floor(at.fraction * 100));
	return `${at.bar}.${at.beat}.${String(hundredths).padStart(2, '0')}`;
}

/** How many bars the ruler has to draw to cover a length, and the engine's count. */
export function barsFor(lengthBeats: number, beatsPerBar: number, reported = 0): number {
	const per = beatsPerBar > 0 ? beatsPerBar : 4;
	return Math.max(MIN_BARS, Math.trunc(reported), Math.ceil(lengthBeats / per));
}

/** Every nth bar gets a number, so the labels never collide at a small zoom. */
export function labelStep(barPx: number): number {
	let step = 1;
	while (barPx * step < MIN_LABEL_PX && step < 64) step *= 2;
	return step;
}

/** A row height held inside the allowed range. */
export function clampRowHeight(height: number): number {
	return Math.max(MIN_ROW_HEIGHT, Math.min(MAX_ROW_HEIGHT, height));
}

/** The custom row heights that still belong to a track, for `count` tracks. */
export function pruneHeights(
	heights: Record<number, number>,
	count: number
): Record<number, number> {
	return Object.fromEntries(Object.entries(heights).filter(([index]) => Number(index) < count));
}

/** Where a lane's material ends, which is where the next block may start. */
export function freeStart(blocks: readonly { startBeats: number; lengthBeats: number }[]): number {
	return blocks.reduce((end, block) => Math.max(end, block.startBeats + block.lengthBeats), 0);
}

/**
 * Downsample a peak list into at most `maxBuckets` buckets by keeping the
 * maximum amplitude in each bucket.
 */
export function downsamplePeaks(peaks: readonly number[], maxBuckets: number): number[] {
	if (maxBuckets <= 0 || peaks.length === 0) return [];
	if (peaks.length <= maxBuckets) return [...peaks];
	const out: number[] = [];
	for (let b = 0; b < maxBuckets; b++) {
		const start = Math.floor((b * peaks.length) / maxBuckets);
		const end = Math.min(
			peaks.length,
			Math.max(start + 1, Math.floor(((b + 1) * peaks.length) / maxBuckets))
		);
		let maxPeak = 0;
		for (let i = start; i < end; i++) {
			const val = Math.abs(peaks[i]);
			if (val > maxPeak) maxPeak = val;
		}
		out.push(Math.min(1, maxPeak));
	}
	return out;
}

/**
 * An SVG polygon of a visible peak window, mirrored around a centre line.
 */
export function windowedWaveformPoints(
	peaks: readonly number[],
	window: { x: number; width: number },
	height: number,
	pixelWidth?: number
): string {
	if (peaks.length === 0 || height <= 0 || window.width <= 0) return '';
	const start = Math.max(0, Math.floor(window.x));
	const end = Math.min(peaks.length, Math.ceil(window.x + window.width) + 1);
	if (start >= end) return '';
	const count = end - start;
	const middle = height / 2;
	if (count === 1) {
		const amplitude = Math.min(1, Math.max(0, peaks[start])) * middle;
		const x0 = window.x;
		const x1 = window.x + window.width;
		return `${x0},${middle - amplitude} ${x1},${middle - amplitude} ${x1},${middle + amplitude} ${x0},${middle + amplitude}`;
	}
	const maxPoints =
		pixelWidth !== undefined && pixelWidth > 0
			? Math.min(Math.max(Math.ceil(pixelWidth * 2), 64), 4096)
			: 2048;
	const rising: string[] = [];
	const falling: string[] = [];
	if (count <= maxPoints) {
		for (let i = start; i < end; i++) {
			const amplitude = Math.min(1, Math.max(0, peaks[i])) * middle;
			rising.push(`${i},${middle - amplitude}`);
			falling.push(`${i},${middle + amplitude}`);
		}
	} else {
		const target = maxPoints;
		for (let b = 0; b < target; b++) {
			const bStart = Math.floor(start + (b * count) / target);
			const bEnd = Math.min(
				peaks.length,
				Math.max(bStart + 1, Math.floor(start + ((b + 1) * count) / target))
			);
			let maxPeak = 0;
			for (let i = bStart; i < bEnd; i++) {
				const val = Math.abs(peaks[i]);
				if (val > maxPeak) maxPeak = val;
			}
			const x = Number((start + (b / (target - 1)) * (end - 1 - start)).toFixed(2));
			const amplitude = Number((Math.min(1, Math.max(0, maxPeak)) * middle).toFixed(2));
			rising.push(`${x},${Number((middle - amplitude).toFixed(2))}`);
			falling.push(`${x},${Number((middle + amplitude).toFixed(2))}`);
		}
	}
	return [...rising, ...falling.reverse()].join(' ');
}

/**
 * An SVG polygon of a peak list, mirrored around a centre line. The caller sizes
 * it with `viewBox="0 0 {peaks.length - 1} {height}"` and stretches it.
 */
export function waveformPoints(
	peaks: readonly number[],
	height: number,
	window?: { x: number; width: number },
	pixelWidth?: number
): string {
	if (window !== undefined) {
		return windowedWaveformPoints(peaks, window, height, pixelWidth);
	}
	if (peaks.length === 0) return '';
	const middle = height / 2;
	const rising: string[] = [];
	const falling: string[] = [];
	peaks.forEach((peak, index) => {
		const amplitude = Math.min(1, Math.max(0, peak)) * middle;
		rising.push(`${index},${middle - amplitude}`);
		falling.push(`${index},${middle + amplitude}`);
	});
	return [...rising, ...falling.reverse()].join(' ');
}

export interface ClipWaveformOptions {
	peaks: readonly number[];
	window: { x: number; width: number };
	width: number;
	height: number;
	linearGain: number;
	reverse: boolean;
}

export interface ClipWaveformPolygons {
	peakPoints: string;
	rmsPoints: string;
	clips: boolean;
}

function peakInRange(peaks: readonly number[], start: number, end: number): number {
	if (end <= 0 || start >= peaks.length) return 0;
	const lo = Math.max(0, Math.floor(start));
	const hi = Math.min(peaks.length, Math.max(lo + 1, Math.ceil(end)));
	let maxPeak = 0;
	for (let i = lo; i < hi; i++) {
		const val = Math.abs(peaks[i]);
		if (val > maxPeak) maxPeak = val;
	}
	return maxPeak;
}

/**
 * Peak and RMS SVG polygons for the visible window of an audio clip, applying
 * gain scaling and optional reversal in pixel coordinates.
 */
export function clipWaveformPolygons(opts: ClipWaveformOptions): ClipWaveformPolygons {
	const { peaks, window, width, height, linearGain, reverse } = opts;
	if (peaks.length === 0 || window.width <= 0 || width <= 0 || height <= 0) {
		return { peakPoints: '', rmsPoints: '', clips: false };
	}
	const maxSamples = Math.max(64, Math.ceil(width * 2));
	const samples = Math.max(2, Math.min(maxSamples, Math.ceil(window.width) + 1));
	const mid = height / 2;
	const peakTop: string[] = [];
	const peakBot: string[] = [];
	const rmsTop: string[] = [];
	const rmsBot: string[] = [];
	let clips = false;
	for (let s = 0; s < samples; s++) {
		const segA = (s / samples) * window.width;
		const segB = ((s + 1) / samples) * window.width;
		const from = reverse ? window.x + window.width - segB : window.x + segA;
		const to = reverse ? window.x + window.width - segA : window.x + segB;
		const scaled = peakInRange(peaks, from, to) * linearGain;
		if (scaled > 1.0) clips = true;
		const x = ((s / (samples - 1)) * width).toFixed(2);
		const pAmp = Math.min(1, scaled) * (mid - 1);
		const rAmp = Math.min(1, scaled * 0.62) * (mid - 2);
		peakTop.push(`${x},${(mid - pAmp).toFixed(2)}`);
		peakBot.push(`${x},${(mid + pAmp).toFixed(2)}`);
		rmsTop.push(`${x},${(mid - rAmp).toFixed(2)}`);
		rmsBot.push(`${x},${(mid + rAmp).toFixed(2)}`);
	}
	return {
		peakPoints: `${peakTop.join(' ')} ${peakBot.reverse().join(' ')}`,
		rmsPoints: `${rmsTop.join(' ')} ${rmsBot.reverse().join(' ')}`,
		clips
	};
}

/**
 * An SVG polyline of an ADSR envelope. The three times share the width that the
 * sustain plateau leaves, so a long attack visibly eats the rest of the shape.
 */
export function envelopePoints(
	attack: number,
	decay: number,
	sustain: number,
	release: number,
	width: number,
	height: number,
	sustainWidth: number
): string {
	const shape = Math.max(0.001, attack + decay + release);
	const span = Math.max(1, width - sustainWidth);
	const rise = (attack / shape) * span;
	const fall = (decay / shape) * span;
	const tail = (release / shape) * span;
	const held = Math.min(1, Math.max(0, sustain));
	const level = (value: number) => height - Math.min(1, Math.max(0, value)) * height;
	const plateau = rise + fall;
	return [
		`0,${level(0)}`,
		`${rise},${level(1)}`,
		`${plateau},${level(held)}`,
		`${plateau + sustainWidth},${level(held)}`,
		`${plateau + sustainWidth + tail},${level(0)}`
	].join(' ');
}

/** The row a y offset below the ruler falls in, or null above the first or past the last. */
export function rowAt(y: number, heights: number[]): { row: number; offset: number } | null {
	if (y < 0) return null;
	let top = 0;
	for (let row = 0; row < heights.length; row += 1) {
		if (y < top + heights[row]) return { row, offset: y - top };
		top += heights[row];
	}
	return null;
}

/**
 * The block under a point of a lane, as the stack draws it: selected blocks sit
 * above the rest, and later blocks above earlier ones.
 */
export function blockAt(
	blocks: { startBeats: number; lengthBeats: number; selected: boolean }[],
	x: number,
	offset: number,
	height: number,
	pxPerBeat: number
): number | null {
	if (offset < 2 || offset > height - 2) return null;
	let found: number | null = null;
	blocks.forEach((block, index) => {
		const left = block.startBeats * pxPerBeat;
		const width = Math.max(block.lengthBeats * pxPerBeat, MIN_BLOCK_PX);
		if (x < left || x >= left + width) return;
		if (found === null || block.selected || !blocks[found].selected) found = index;
	});
	return found;
}
