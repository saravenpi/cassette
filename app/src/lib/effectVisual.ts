import { freqToX, xToFreq } from './eqEight';
import { signedText } from './knob';

export const VIS_W = 200;
export const VIS_H = 68;
const PAD = 6;

export interface EqCurve {
	line: string;
	fill: string;
	zeroY: number;
	lowX: number;
	highX: number;
}

export interface DelayVisual {
	taps: { x: number; y1: number; y2: number; side: 'dry' | 'l' | 'r' | 'stereo' }[];
	midY: number;
	fb: number;
	pingPong: boolean;
}

export interface ReverbVisual {
	fill: string;
	line: string;
	dampLine: string;
	base: number;
	rt60: string;
}

export interface LfoVisual {
	pathL: string;
	pathR: string;
	midY: number;
	tag: string;
}

export interface CrusherVisual {
	clean: string;
	crushed: string;
	midY: number;
	bits: number;
	ds: number;
}

export interface PitchVisual {
	refWave: string;
	shiftedWave: string;
	midY: number;
	pitchTag: string;
	formantTag: string;
}

export function buildEqCurve(params: number[]): EqCurve {
	const [low = 0, mid = 0, high = 0, lowF = 250, highF = 2500] = params;
	const midF = Math.sqrt(lowF * highF);
	let line = '';
	for (let i = 0; i <= 48; i++) {
		const x = (i / 48) * VIS_W;
		const f = xToFreq(x, VIS_W);
		const lowW = 1 / (1 + Math.pow(f / lowF, 2));
		const highW = 1 / (1 + Math.pow(highF / f, 2));
		const midOct = Math.log2(f / midF);
		const db = Math.max(-24, Math.min(18, low * lowW + mid * Math.exp(-midOct * midOct * 1.1) + high * highW));
		const y = PAD + ((18 - db) / 42) * (VIS_H - PAD * 2);
		line += i === 0 ? `M ${x.toFixed(1)} ${y.toFixed(1)}` : ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
	}
	const zeroY = PAD + (18 / 42) * (VIS_H - PAD * 2);
	return {
		line,
		fill: `${line} L ${VIS_W} ${zeroY.toFixed(1)} L 0 ${zeroY.toFixed(1)} Z`,
		zeroY,
		lowX: freqToX(lowF, VIS_W),
		highX: freqToX(highF, VIS_W)
	};
}

export function buildDelayVisual(params: number[]): DelayVisual {
	const [beats = 0.75, fb = 0.4, mix = 0.3, pingPongRaw = 0] = params;
	const pingPong = pingPongRaw >= 0.5;
	const midY = VIS_H / 2;
	const maxH = midY - PAD - 2;
	const taps: DelayVisual['taps'] = [
		{ x: 12, y1: midY - maxH * (1 - mix * 0.4), y2: midY + maxH * (1 - mix * 0.4), side: 'dry' }
	];
	let amp = Math.max(0.12, mix);
	for (let i = 1; i <= 12; i++) {
		const t = i * beats;
		if (t > 4.0 || amp < 0.03) break;
		const x = 12 + (t / 4.0) * (VIS_W - 22);
		const h = Math.max(2, amp * maxH);
		if (pingPong) {
			const left = i % 2 === 1;
			taps.push({ x, y1: left ? midY - h : midY, y2: left ? midY : midY + h, side: left ? 'l' : 'r' });
		} else {
			taps.push({ x, y1: midY - h, y2: midY + h, side: 'stereo' });
		}
		amp *= Math.max(0.05, fb);
	}
	return { taps, midY, fb, pingPong };
}

export function buildReverbVisual(params: number[]): ReverbVisual {
	const [size = 0.5, damp = 0.5, mix = 0.25] = params;
	const base = VIS_H - PAD;
	const span = base - (PAD + 4);
	const decay = 0.25 + size * 0.7;
	const dampDecay = decay * (1 - damp * 0.65);
	const scale = 0.35 + mix * 0.65;
	let body = `M 8 ${base}`;
	let dampLine = '';
	for (let i = 0; i <= 40; i++) {
		const frac = i / 40;
		const x = 8 + frac * (VIS_W - 16);
		const y = base - Math.exp(-frac * (4.2 / decay)) * scale * span;
		const dy = base - Math.exp(-frac * (4.2 / dampDecay)) * scale * span;
		body += ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
		dampLine += i === 0 ? `M ${x.toFixed(1)} ${dy.toFixed(1)}` : ` L ${x.toFixed(1)} ${dy.toFixed(1)}`;
	}
	return {
		fill: `${body} L ${VIS_W - 8} ${base} Z`,
		line: body.replace(`M 8 ${base} L`, 'M'),
		dampLine,
		base,
		rt60: (0.4 + size * 4.2).toFixed(1)
	};
}

export function buildLfoVisual(kind: 'chorus' | 'autoPan', params: number[], phase: number): LfoVisual {
	const isPan = kind === 'autoPan';
	const tremolo = isPan && Math.round(params[0] ?? 0) === 1;
	const depth = isPan ? (params[2] ?? 0.5) : (params[1] ?? 0.5);
	const midY = VIS_H / 2;
	const amp = (VIS_H / 2 - PAD - 4) * Math.max(0.08, depth);
	const cycles = isPan ? 2 : 1.5 + (params[0] ?? 0.8) * 0.5;
	const offset = isPan ? Math.PI : Math.PI * 0.5;
	let pathL = '';
	let pathR = '';
	for (let i = 0; i <= 48; i++) {
		const frac = i / 48;
		const x = PAD + frac * (VIS_W - PAD * 2);
		const theta = (frac * cycles + phase) * Math.PI * 2;
		const yL = tremolo
			? VIS_H - PAD - (1 - depth * 0.5 * (1 + Math.sin(theta))) * (VIS_H - PAD * 2)
			: midY - Math.sin(theta) * amp;
		pathL += i === 0 ? `M ${x.toFixed(1)} ${yL.toFixed(1)}` : ` L ${x.toFixed(1)} ${yL.toFixed(1)}`;
		if (!tremolo) {
			const yR = midY - Math.sin(theta + offset) * amp;
			pathR += i === 0 ? `M ${x.toFixed(1)} ${yR.toFixed(1)}` : ` L ${x.toFixed(1)} ${yR.toFixed(1)}`;
		}
	}
	return { pathL, pathR, midY, tag: isPan ? (tremolo ? 'TREMOLO' : 'PAN L/R') : 'CHORUS L/R' };
}

export function buildPhaserPath(params: number[], phase: number): { line: string; midY: number } {
	const depth = params[1] ?? 0.7;
	const fb = params[2] ?? 0.5;
	const midY = VIS_H * 0.45;
	const base = 0.14 + 0.5 * (1 + Math.sin(phase * Math.PI * 2)) * depth * 0.36;
	const notches = [base, base + 0.18, base + 0.36];
	let line = '';
	for (let i = 0; i <= 56; i++) {
		const frac = i / 56;
		const x = PAD + frac * (VIS_W - PAD * 2);
		let dip = 0;
		let peak = 0;
		for (const n of notches) {
			const d = (frac - n) * 18;
			dip += Math.exp(-d * d);
			const s = (Math.abs(frac - n) - 0.055) * 20;
			peak += fb * 0.45 * Math.exp(-s * s);
		}
		const y = midY + dip * (VIS_H * 0.42) - peak * (VIS_H * 0.24);
		line += i === 0 ? `M ${x.toFixed(1)} ${y.toFixed(1)}` : ` L ${x.toFixed(1)} ${y.toFixed(1)}`;
	}
	return { line, midY };
}

export function buildCrusherVisual(params: number[]): CrusherVisual {
	const [bits = 8, rawDs = 4, mix = 1] = params;
	const ds = Math.max(1, rawDs);
	const midY = VIS_H / 2;
	const amp = VIS_H / 2 - PAD - 3;
	const levels = Math.pow(2, Math.min(8, bits) - 1);
	const hold = Math.max(1, Math.round(ds * 0.45));
	let clean = '';
	let crushed = '';
	let held = 0;
	for (let i = 0; i <= 64; i++) {
		const frac = i / 64;
		const x = PAD + frac * (VIS_W - PAD * 2);
		const s = Math.sin(frac * Math.PI * 2);
		if (i % hold === 0) held = s;
		const out = s * (1 - mix) + (Math.round(held * levels) / levels) * mix;
		clean += i === 0 ? `M ${x.toFixed(1)} ${(midY - s * amp).toFixed(1)}` : ` L ${x.toFixed(1)} ${(midY - s * amp).toFixed(1)}`;
		crushed += i === 0 ? `M ${x.toFixed(1)} ${(midY - out * amp).toFixed(1)}` : ` L ${x.toFixed(1)} ${(midY - out * amp).toFixed(1)}`;
	}
	return { clean, crushed, midY, bits: Math.round(bits), ds: Math.round(ds) };
}

export function buildPitchVisual(params: number[]): PitchVisual {
	const [pitch = 0, fine = 0, formant = 0, preserveRaw = 1, mix = 1] = params;
	const totalSt = pitch + fine / 100;
	const ratio = Math.pow(2, Math.max(-18, Math.min(18, totalSt)) / 12);
	const midY = VIS_H / 2 + 4;
	const amp = VIS_H / 2 - PAD - 10;
	const wetAmp = amp * (0.35 + Math.max(0, Math.min(1, mix)) * 0.65);
	const steps = 96;
	let refWave = '';
	let shiftedWave = '';
	for (let i = 0; i <= steps; i++) {
		const frac = i / steps;
		const x = PAD + frac * (VIS_W - PAD * 2);
		const angle = frac * 2 * Math.PI * 2;
		const refY = midY - Math.sin(angle) * amp;
		const shiftY = midY - Math.sin(angle * ratio) * wetAmp;
		refWave += i === 0 ? `M ${x.toFixed(1)} ${refY.toFixed(1)}` : ` L ${x.toFixed(1)} ${refY.toFixed(1)}`;
		shiftedWave += i === 0 ? `M ${x.toFixed(1)} ${shiftY.toFixed(1)}` : ` L ${x.toFixed(1)} ${shiftY.toFixed(1)}`;
	}
	const pitchRounded = Math.round(pitch * 10) / 10;
	const fineRounded = Math.round(fine * 10) / 10;
	const pitchTag =
		pitchRounded !== 0 && fineRounded !== 0
			? `${signedText(pitchRounded)} st ${signedText(fineRounded)} ct`
			: pitchRounded !== 0
				? `${signedText(pitchRounded)} st`
				: fineRounded !== 0
					? `${signedText(fineRounded)} ct`
					: '0 st';
	const formantRounded = Math.round(formant * 10) / 10;
	const preserve = preserveRaw >= 0.5;
	const formantTag =
		formantRounded !== 0
			? `FMT ${signedText(formantRounded)} st`
			: preserve
				? 'FMT ON'
				: 'FMT OFF';
	return { refWave, shiftedWave, midY, pitchTag, formantTag };
}
