/**
 * Parametric equalizer calculations: biquad frequency responses, composite curve
 * evaluation and coordinate projections for the EQ Eight display.
 */

export interface EqBand {
	freq: number;
	gain: number;
	q: number;
	type: number;
}

export const EQ_FILTER_TYPES = [
	'Low Cut',
	'Low Shelf',
	'Bell',
	'High Shelf',
	'High Cut',
	'Notch'
] as const;

export const FREQ_GRID = [50, 100, 250, 500, 1000, 2000, 5000, 10000, 20000];
export const GAIN_GRID = [18, 12, 6, 0, -6, -12, -18];

export function biquadGainDb(
	f: number,
	f0: number,
	gainDb: number,
	q: number,
	type: number,
	sampleRate = 44100
): number {
	const nyquist = sampleRate * 0.5;
	const clampedF0 = Math.min(nyquist * 0.95, Math.max(10, f0));
	const clampedQ = Math.max(0.01, q);
	const w0 = (2 * Math.PI * clampedF0) / sampleRate;
	const cosW0 = Math.cos(w0);
	const sinW0 = Math.sin(w0);
	const alpha = sinW0 / (2 * clampedQ);
	const a = Math.pow(10, gainDb / 40);
	const root = 2 * Math.sqrt(a) * alpha;

	let b0 = 1;
	let b1 = 0;
	let b2 = 0;
	let a0 = 1;
	let a1 = 0;
	let a2 = 0;

	switch (type) {
		case 0:
			b0 = (1 + cosW0) / 2;
			b1 = -(1 + cosW0);
			b2 = (1 + cosW0) / 2;
			a0 = 1 + alpha;
			a1 = -2 * cosW0;
			a2 = 1 - alpha;
			break;
		case 1:
			b0 = a * (a + 1 - (a - 1) * cosW0 + root);
			b1 = 2 * a * (a - 1 - (a + 1) * cosW0);
			b2 = a * (a + 1 - (a - 1) * cosW0 - root);
			a0 = a + 1 + (a - 1) * cosW0 + root;
			a1 = -2 * (a - 1 + (a + 1) * cosW0);
			a2 = a + 1 + (a - 1) * cosW0 - root;
			break;
		case 2:
			b0 = 1 + alpha * a;
			b1 = -2 * cosW0;
			b2 = 1 - alpha * a;
			a0 = 1 + alpha / a;
			a1 = -2 * cosW0;
			a2 = 1 - alpha / a;
			break;
		case 3:
			b0 = a * (a + 1 + (a - 1) * cosW0 + root);
			b1 = -2 * a * (a - 1 + (a + 1) * cosW0);
			b2 = a * (a + 1 + (a - 1) * cosW0 - root);
			a0 = a + 1 - (a - 1) * cosW0 + root;
			a1 = 2 * (a - 1 - (a + 1) * cosW0);
			a2 = a + 1 - (a - 1) * cosW0 - root;
			break;
		case 4:
			b0 = (1 - cosW0) / 2;
			b1 = 1 - cosW0;
			b2 = (1 - cosW0) / 2;
			a0 = 1 + alpha;
			a1 = -2 * cosW0;
			a2 = 1 - alpha;
			break;
		case 5:
			b0 = 1;
			b1 = -2 * cosW0;
			b2 = 1;
			a0 = 1 + alpha;
			a1 = -2 * cosW0;
			a2 = 1 - alpha;
			break;
		default:
			return 0;
	}

	const w = (2 * Math.PI * f) / sampleRate;
	const cosW = Math.cos(w);
	const sinW = Math.sin(w);
	const cos2W = Math.cos(2 * w);
	const sin2W = Math.sin(2 * w);

	const nRe = b0 + b1 * cosW + b2 * cos2W;
	const nIm = -b1 * sinW - b2 * sin2W;
	const dRe = a0 + a1 * cosW + a2 * cos2W;
	const dIm = -a1 * sinW - a2 * sin2W;

	const num = nRe * nRe + nIm * nIm;
	const den = dRe * dRe + dIm * dIm;
	if (den <= 1e-12) return 0;
	const magSq = num / den;
	if (magSq <= 1e-12) return -120;
	return 10 * Math.log10(magSq);
}

export function freqToX(freq: number, width: number, minF = 20, maxF = 20000): number {
	const clamped = Math.max(minF, Math.min(maxF, freq));
	const norm = Math.log10(clamped / minF) / Math.log10(maxF / minF);
	return norm * width;
}

export function xToFreq(x: number, width: number, minF = 20, maxF = 20000): number {
	if (width <= 0) return minF;
	const norm = Math.max(0, Math.min(1, x / width));
	return minF * Math.pow(maxF / minF, norm);
}

export function gainToY(gainDb: number, height: number, minDb = -24, maxDb = 24): number {
	const norm = (maxDb - gainDb) / (maxDb - minDb);
	return Math.max(0, Math.min(height, norm * height));
}

export function yToGain(y: number, height: number, minDb = -24, maxDb = 24): number {
	if (height <= 0) return 0;
	const norm = Math.max(0, Math.min(1, y / height));
	return maxDb - norm * (maxDb - minDb);
}

export function generateLogFrequencies(count = 100, minF = 20, maxF = 20000): number[] {
	const freqs: number[] = [];
	const logMin = Math.log10(minF);
	const logMax = Math.log10(maxF);
	const step = (logMax - logMin) / (count - 1);
	for (let i = 0; i < count; i++) {
		freqs.push(Math.pow(10, logMin + i * step));
	}
	return freqs;
}

export function computeCompositeCurve(
	bands: EqBand[],
	width: number,
	height: number,
	sampleRate = 44100
): { path: string; area: string } {
	const freqs = generateLogFrequencies(100);
	const points: [number, number][] = [];
	const zeroY = gainToY(0, height);

	for (const f of freqs) {
		let totalDb = 0;
		for (const b of bands) {
			totalDb += biquadGainDb(f, b.freq, b.gain, b.q, b.type, sampleRate);
		}
		const x = freqToX(f, width);
		const y = gainToY(Math.max(-36, Math.min(36, totalDb)), height);
		points.push([x, y]);
	}

	if (points.length === 0) return { path: '', area: '' };

	let linePath = `M ${points[0][0].toFixed(1)} ${points[0][1].toFixed(1)}`;
	for (let i = 1; i < points.length; i++) {
		linePath += ` L ${points[i][0].toFixed(1)} ${points[i][1].toFixed(1)}`;
	}

	const lastX = points[points.length - 1][0].toFixed(1);
	const firstX = points[0][0].toFixed(1);
	const areaPath = `${linePath} L ${lastX} ${zeroY.toFixed(1)} L ${firstX} ${zeroY.toFixed(1)} Z`;

	return { path: linePath, area: areaPath };
}

export function unpackBands(params: readonly number[]): EqBand[] {
	const defaultFreqs = [30, 120, 350, 1000, 2500, 6000, 10000, 18000];
	const defaultTypes = [0, 1, 2, 2, 2, 2, 3, 4];
	const defaultQs = [0.71, 0.71, 1.0, 1.0, 1.0, 1.0, 0.71, 0.71];

	const bands: EqBand[] = [];
	for (let i = 0; i < 8; i++) {
		const base = i * 4;
		bands.push({
			freq: params[base] ?? defaultFreqs[i],
			gain: params[base + 1] ?? 0,
			q: params[base + 2] ?? defaultQs[i],
			type: Math.round(params[base + 3] ?? defaultTypes[i])
		});
	}
	return bands;
}

export function isBandActive(band: EqBand): boolean {
	if (band.type === 0 || band.type === 4 || band.type === 5) return true;
	return Math.abs(band.gain) > 0.05;
}

export function formatFreq(f: number): string {
	return f >= 1000 ? `${(f / 1000).toFixed(f % 1000 === 0 ? 0 : 1)}k` : `${Math.round(f)}`;
}

export function clampBandQ(q: number): number {
	if (!Number.isFinite(q)) return 1.0;
	return Math.max(0.1, Math.min(10.0, +q.toFixed(2)));
}

export function fineDragScale(shiftKey: boolean): number {
	return shiftKey ? 0.15 : 1;
}

export function computeScopeSpectrum(
	frames: readonly number[],
	sampleRate: number,
	bins = 36
): number[] {
	const count = Math.max(0, Math.floor(bins));
	if (count === 0) return [];
	if (frames.length < 2) return new Array(count).fill(0);

	const sr = Math.max(1, sampleRate);
	const winLen = Math.min(512, frames.length);
	const start = frames.length - winLen;
	const out = new Array<number>(count);
	const denom = Math.max(1, count - 1);

	for (let i = 0; i < count; i++) {
		const frac = count > 1 ? i / denom : 0;
		const freq = Math.min(sr * 0.48, 30 * Math.pow(18000 / 30, frac));
		const omega = (2 * Math.PI * freq) / sr;
		const coeff = 2 * Math.cos(omega);

		let s1 = 0;
		let s2 = 0;
		for (let k = 0; k < winLen; k++) {
			const hann = 0.5 - 0.5 * Math.cos((2 * Math.PI * k) / winLen);
			const s0 = frames[start + k] * hann + coeff * s1 - s2;
			s2 = s1;
			s1 = s0;
		}

		const power = Math.max(0, s1 * s1 + s2 * s2 - coeff * s1 * s2);
		const mag = Math.max(1e-5, Math.sqrt(power) / (winLen * 0.25));
		const dbNorm = (20 * Math.log10(mag) + 54) / 54;
		out[i] = Math.max(0, Math.min(1, dbNorm));
	}

	return out;
}

export function interpolatePlayheadBeats(
	anchorBeats: number,
	elapsedSec: number,
	bpm: number,
	loopRegion: { startBeats: number; endBeats: number } | null = null
): number {
	const dt = Math.max(0, Math.min(0.15, elapsedSec));
	let beats = anchorBeats + (dt * Math.max(20, bpm)) / 60;
	if (loopRegion && loopRegion.endBeats > loopRegion.startBeats && beats >= loopRegion.endBeats) {
		const span = loopRegion.endBeats - loopRegion.startBeats;
		beats = loopRegion.startBeats + ((beats - loopRegion.startBeats) % span);
	}
	return beats;
}

export function scaleSpectrumBin(value: number, gainDb: number, fadeGain = 1): number {
	if (value <= 0.001 || fadeGain <= 0.0001) return 0;
	const fadeDb = fadeGain < 0.9999 ? 20 * Math.log10(fadeGain) : 0;
	return Math.max(0, Math.min(1, value + (gainDb + fadeDb) / 54));
}

export function clipFadeGain(
	elapsedBeats: number,
	lengthBeats: number,
	fadeInBeats: number,
	fadeOutBeats: number
): number {
	let gain = 1;
	if (fadeInBeats > 0 && elapsedBeats < fadeInBeats) {
		const t = Math.max(0, Math.min(1, elapsedBeats / fadeInBeats));
		gain *= t * t * (3 - 2 * t);
	}
	if (fadeOutBeats > 0 && elapsedBeats > lengthBeats - fadeOutBeats) {
		const rem = Math.max(0, lengthBeats - elapsedBeats);
		const t = Math.max(0, Math.min(1, rem / fadeOutBeats));
		gain *= t * t * (3 - 2 * t);
	}
	return gain;
}

export function sampleSpectrumSlice(
	slices: readonly (readonly number[])[],
	fraction: number,
	bins: number,
	gainDb: number,
	fadeGain: number
): number[] {
	const count = slices.length;
	if (count === 0) return new Array<number>(bins).fill(0);
	const clamped = Math.max(0, Math.min(1, fraction));
	const pos = clamped * (count - 1);
	const lo = Math.floor(pos);
	const hi = Math.min(count - 1, lo + 1);
	const mix = pos - lo;
	const a = slices[lo];
	const b = slices[hi];
	const out = new Array<number>(bins);
	for (let i = 0; i < bins; i++) {
		const raw = (a?.[i] ?? 0) * (1 - mix) + (b?.[i] ?? 0) * mix;
		out[i] = scaleSpectrumBin(raw, gainDb, fadeGain);
	}
	return out;
}
