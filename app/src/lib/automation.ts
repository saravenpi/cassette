import { specFor } from './chain';
import { beatsToPx } from './geometry';
import { formatParam } from './knob';
import type {
	AutomationLaneView,
	AutomationPoint,
	AutomationTarget,
	EffectSpecView,
	ParamSpecView,
	SynthParam,
	TrackView
} from './wire';

const SYNTH_AUTOMATION_SPECS: { param: SynthParam; label: string; spec: ParamSpecView }[] = [
	{ param: 'cutoff', label: 'Synth: Cutoff', spec: { name: 'Cutoff', min: 20, max: 20000, default: 20000, unit: 'hertz', log: true, choices: [] } },
	{ param: 'resonance', label: 'Synth: Resonance', spec: { name: 'Resonance', min: 0, max: 100, default: 0, unit: 'percent', log: false, choices: [] } },
	{ param: 'filterEnv', label: 'Synth: Filter Env', spec: { name: 'Filter Env', min: 0, max: 8, default: 0, unit: 'ratio', log: false, choices: [] } },
	{ param: 'detune', label: 'Synth: Detune', spec: { name: 'Detune', min: 0, max: 100, default: 0, unit: 'percent', log: false, choices: [] } },
	{ param: 'sub', label: 'Synth: Sub', spec: { name: 'Sub', min: 0, max: 100, default: 0, unit: 'percent', log: false, choices: [] } },
	{ param: 'osc2Level', label: 'Synth: Osc B', spec: { name: 'Osc B', min: 0, max: 100, default: 0, unit: 'percent', log: false, choices: [] } },
	{ param: 'pulseWidth', label: 'Synth: Pulse Width', spec: { name: 'Pulse Width', min: 5, max: 95, default: 25, unit: 'percent', log: false, choices: [] } },
	{ param: 'glide', label: 'Synth: Glide', spec: { name: 'Glide', min: 0, max: 1000, default: 0, unit: 'milliseconds', log: false, choices: [] } },
	{ param: 'lfoRate', label: 'Synth: LFO Rate', spec: { name: 'LFO Rate', min: 0.1, max: 20, default: 1, unit: 'hertz', log: true, choices: [] } },
	{ param: 'lfoDepth', label: 'Synth: LFO Depth', spec: { name: 'LFO Depth', min: 0, max: 100, default: 0, unit: 'percent', log: false, choices: [] } },
	{ param: 'decay', label: 'Synth: Decay', spec: { name: 'Decay', min: 1, max: 2000, default: 100, unit: 'milliseconds', log: false, choices: [] } },
	{ param: 'release', label: 'Synth: Release', spec: { name: 'Release', min: 1, max: 4000, default: 100, unit: 'milliseconds', log: false, choices: [] } }
];

export interface AutomationTargetOption {
	key: string;
	label: string;
	target: AutomationTarget;
	defaultValue: number;
	spec?: ParamSpecView;
}

export function automationTargetKey(target: AutomationTarget): string {
	if (target === 'trackVolume') return 'trackVolume';
	if (target === 'trackPan') return 'trackPan';
	if ('synthParam' in target) return `synth:${target.synthParam.param}`;
	return `effect:${target.effectParam.effectIndex}:${target.effectParam.paramIndex}`;
}

export function automationTargetMatches(a: AutomationTarget, b: AutomationTarget): boolean {
	return automationTargetKey(a) === automationTargetKey(b);
}

export function automationTargetsForTrack(
	track: Pick<TrackView, 'volume' | 'pan' | 'effects'> & { kind?: 'midi' | 'audio' },
	catalog: EffectSpecView[]
): AutomationTargetOption[] {
	const options: AutomationTargetOption[] = [
		{
			key: 'trackVolume',
			label: 'Volume',
			target: 'trackVolume',
			defaultValue: Math.max(0, Math.min(1, track.volume))
		},
		{
			key: 'trackPan',
			label: 'Pan',
			target: 'trackPan',
			defaultValue: Math.max(0, Math.min(1, (track.pan + 1) * 0.5))
		}
	];
	if (track.kind === 'midi') {
		for (const entry of SYNTH_AUTOMATION_SPECS) {
			const target: AutomationTarget = { synthParam: { param: entry.param } };
			options.push({
				key: automationTargetKey(target),
				label: entry.label,
				target,
				defaultValue: 0.5,
				spec: entry.spec
			});
		}
	}
	for (let ei = 0; ei < track.effects.length; ei++) {
		const fx = track.effects[ei];
		const spec = specFor(catalog, fx.kind);
		if (!spec) continue;
		for (let pi = 0; pi < spec.params.length; pi++) {
			const param = spec.params[pi];
			const target: AutomationTarget = { effectParam: { effectIndex: ei, paramIndex: pi } };
			const raw = fx.params[pi] ?? param.default;
			const span = Math.max(1e-6, param.max - param.min);
			const defaultValue = Math.max(0, Math.min(1, (raw - param.min) / span));
			options.push({
				key: automationTargetKey(target),
				label: `${fx.name}: ${param.name}`,
				target,
				defaultValue,
				spec: param
			});
		}
	}
	return options;
}

export function findAutomationLane(
	track: Pick<TrackView, 'automationLanes'>,
	target: AutomationTarget
): AutomationLaneView | null {
	const lanes = track.automationLanes ?? [];
	return lanes.find((lane) => automationTargetMatches(lane.target, target)) ?? null;
}

export function isEffectParamAutomated(
	track: Pick<TrackView, 'automationLanes'> | undefined,
	effectIndex: number,
	paramIndex: number
): boolean {
	if (!track) return false;
	const lane = findAutomationLane(track, { effectParam: { effectIndex, paramIndex } });
	return lane !== null && lane.enabled && lane.points.length > 0;
}

export function automationPath(
	points: AutomationPoint[],
	width: number,
	height: number,
	zoom: number
): { line: string; area: string } {
	if (points.length === 0 || width <= 0 || height <= 0) {
		return { line: '', area: '' };
	}
	const pad = 6;
	const usable = Math.max(1, height - pad * 2);
	const yFor = (v: number): number => pad + (1 - Math.max(0, Math.min(1, v))) * usable;
	const coords: [number, number][] = [[0, yFor(points[0].value)]];
	for (let i = 0; i < points.length; i++) {
		const a = points[i];
		const ax = beatsToPx(a.beat, zoom);
		coords.push([ax, yFor(a.value)]);
		if (i + 1 >= points.length) continue;
		const b = points[i + 1];
		const bx = beatsToPx(b.beat, zoom);
		if (Math.abs(a.curve) < 1e-3 || bx - ax <= 2) continue;
		const steps = Math.min(16, Math.max(4, Math.ceil((bx - ax) / 14)));
		for (let s = 1; s < steps; s++) {
			const frac = s / steps;
			const shaped =
				a.curve > 0 ? Math.pow(frac, 1 + 4 * a.curve) : 1 - Math.pow(1 - frac, 1 - 4 * a.curve);
			coords.push([ax + (bx - ax) * frac, yFor(a.value + (b.value - a.value) * shaped)]);
		}
	}
	const last = points[points.length - 1];
	coords.push([width, yFor(last.value)]);
	const line = coords
		.map(([x, y], i) => `${i === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`)
		.join(' ');
	const area = `${line} L ${width.toFixed(1)} ${height.toFixed(1)} L 0 ${height.toFixed(1)} Z`;
	return { line, area };
}

export function formatAutomationValue(option: AutomationTargetOption, normalized: number): string {
	const v = Math.max(0, Math.min(1, normalized));
	if (option.target === 'trackVolume') {
		return `${Math.round(v * 100)}%`;
	}
	if (option.target === 'trackPan') {
		const p = Math.round((v * 2 - 1) * 100);
		if (p === 0) return 'C';
		return p < 0 ? `${Math.abs(p)}L` : `${p}R`;
	}
	const spec = option.spec;
	if (!spec) return `${Math.round(v * 100)}%`;
	const native =
		spec.log && spec.min > 0 && spec.max > spec.min
			? spec.min * Math.pow(spec.max / spec.min, v)
			: spec.min + (spec.max - spec.min) * v;
	if (spec.unit === 'choice' && spec.choices.length > 0) {
		const idx = Math.max(0, Math.min(spec.choices.length - 1, Math.round(native)));
		return spec.choices[idx] ?? '';
	}
	if (spec.unit === 'hertz') {
		return native >= 1000 ? `${(native / 1000).toFixed(2)} kHz` : `${Math.round(native)} Hz`;
	}
	if (spec.unit === 'decibels') return `${native.toFixed(1)} dB`;
	if (spec.unit === 'milliseconds') return `${native.toFixed(0)} ms`;
	if (spec.unit === 'percent') {
		const isEffect = typeof option.target === 'object' && 'effectParam' in option.target;
		return `${Math.round(isEffect ? native * 100 : native)}%`;
	}
	if (spec.unit === 'semitones' || spec.unit === 'cents') return formatParam(native, spec);
	return native.toFixed(2);
}
