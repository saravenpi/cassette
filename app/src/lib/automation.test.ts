import {
	automationPath,
	automationTargetKey,
	automationTargetMatches,
	automationTargetsForTrack,
	formatAutomationValue
} from './automation';
import type { EffectSpecView } from './wire';

declare function describe(name: string, fn: () => void): void;
declare function test(name: string, fn: () => void): void;
declare function expect(value: unknown): {
	toBe(expected: unknown): void;
	toContain(expected: unknown): void;
	toBeGreaterThan(expected: number): void;
};

const sampleCatalog: EffectSpecView[] = [
	{
		kind: 'filter',
		name: 'Filter',
		takesSidechain: false,
		params: [
			{
				name: 'Cutoff',
				min: 20,
				max: 20000,
				default: 1000,
				unit: 'hertz',
				log: true,
				choices: []
			}
		]
	}
];

const sampleTrack = {
	volume: 0.8,
	pan: 0,
	effects: [
		{ id: 1, kind: 'filter' as const, name: 'Filter', enabled: true, params: [1000], sidechain: null }
	],
	automationLanes: []
};

describe('automation helpers', () => {
	test('builds target options for volume, pan, and insert effect parameters', () => {
		const options = automationTargetsForTrack(sampleTrack, sampleCatalog);
		expect(options.length).toBe(3);
		expect(options[0].label).toBe('Volume');
		expect(options[1].label).toBe('Pan');
		expect(options[2].label).toBe('Filter: Cutoff');
		expect(automationTargetKey(options[2].target)).toBe('effect:0:0');
		expect(
			automationTargetMatches(options[2].target, {
				effectParam: { effectIndex: 0, paramIndex: 0 }
			})
		).toBe(true);
	});

	test('generates SVG line and area paths including curved segments', () => {
		const linear = automationPath(
			[
				{ beat: 0, value: 0.2, curve: 0 },
				{ beat: 4, value: 0.8, curve: 0 }
			],
			400,
			80,
			50
		);
		expect(linear.line.startsWith('M 0.0')).toBe(true);
		expect(linear.area).toContain('L 400.0 80.0 L 0 80.0 Z');

		const curved = automationPath(
			[
				{ beat: 0, value: 0.2, curve: 0.7 },
				{ beat: 4, value: 0.8, curve: 0 }
			],
			400,
			80,
			50
		);
		expect(curved.line.length).toBeGreaterThan(linear.line.length);
	});

	test('formats volume, pan, and logarithmic frequency values', () => {
		const options = automationTargetsForTrack(sampleTrack, sampleCatalog);
		expect(formatAutomationValue(options[0], 0.75)).toBe('75%');
		expect(formatAutomationValue(options[1], 0.5)).toBe('C');
		expect(formatAutomationValue(options[1], 0)).toBe('100L');
		expect(formatAutomationValue(options[1], 1)).toBe('100R');
		expect(formatAutomationValue(options[2], 0)).toBe('20 Hz');
		expect(formatAutomationValue(options[2], 1)).toBe('20.00 kHz');
	});
});
