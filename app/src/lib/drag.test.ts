import { DragController } from './drag.svelte';
import type { BlockView, EngineEvent, UiState } from './wire';

interface Matchers {
	toBe(expected: unknown): void;
	toEqual(expected: unknown): void;
	toBeCloseTo(expected: number, precision?: number): void;
	toBeNull(): void;
}

declare const describe: (name: string, fn: () => void) => void;
declare const test: (name: string, fn: () => void | Promise<void>) => void;
declare const expect: (actual: unknown) => Matchers;

interface Harness {
	block: BlockView;
	controller: DragController;
	sent: EngineEvent[];
	move: (e: PointerEvent) => void;
	up: () => void;
}

function withHarness(
	overrides: Partial<BlockView>,
	fn: (h: Harness) => void | Promise<void>
): Promise<void> {
	const origWindow = globalThis.window;
	const origDoc = globalThis.document;
	const fakeLane = {
		dataset: { laneTrack: '0' },
		getBoundingClientRect: () => ({ left: 0, top: 0, bottom: 64, width: 1000, height: 64 }),
		closest: () => fakeLane
	};
	Object.defineProperty(globalThis, 'window', {
		value: { addEventListener: () => {}, removeEventListener: () => {} },
		configurable: true,
		writable: true
	});
	Object.defineProperty(globalThis, 'document', {
		value: {
			querySelectorAll: () => [fakeLane],
			querySelector: () => null,
			elementsFromPoint: () => [fakeLane]
		},
		configurable: true,
		writable: true
	});
	const block: BlockView = {
		name: 'kick',
		kind: 'audio',
		startBeats: 4,
		lengthBeats: 4,
		source: '/tmp/kick.wav',
		selected: true,
		notes: [],
		offsetSeconds: 0,
		rate: 1,
		...overrides
	};
	const sent: EngineEvent[] = [];
	const snapshot = {
		bpm: 120,
		cursor: { track: 0, block: 0 },
		tracks: [{ name: 'Audio 1', kind: 'audio', blocks: [block] }]
	} as unknown as UiState;
	const controller = new DragController({
		snapshot: () => snapshot,
		zoom: () => 32,
		send: (event) => {
			sent.push(event);
			return Promise.resolve(true);
		}
	});
	const internal = controller as unknown as {
		onPointerMove: (e: PointerEvent) => void;
		onPointerUp: () => void;
	};
	return Promise.resolve(
		fn({ block, controller, sent, move: internal.onPointerMove, up: internal.onPointerUp })
	).finally(() => {
		Object.defineProperty(globalThis, 'window', {
			value: origWindow,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'document', {
			value: origDoc,
			configurable: true,
			writable: true
		});
	});
}

describe('DragController', () => {
	test('previews resize locally and commits checkpoint plus resize once on release', () =>
		withHarness({}, async ({ block, controller, sent, move, up }) => {
			controller.beginResize(0, 0, block, false);
			move({ clientX: 320, clientY: 20, buttons: 1, altKey: false } as PointerEvent);
			expect(controller.state?.lengthBeats).toBe(6);
			await controller.flush();
			expect(sent).toEqual([]);
			up();
			await controller.flush();
			expect(sent).toEqual(['checkpoint', { resizeBlock: { track: 0, block: 0, lengthBeats: 6 } }]);
		}));

	test('click without drag runs onClick chop callback and sends no move', () =>
		withHarness({}, async ({ block, controller, sent, move, up }) => {
			let chopped = 0;
			controller.beginMove(0, 0, block, 1, {
				clientX: 160,
				clientY: 20,
				onClick: () => {
					chopped += 1;
				}
			});
			move({ clientX: 162, clientY: 21, buttons: 1, altKey: true } as PointerEvent);
			up();
			await controller.flush();
			expect(chopped).toBe(1);
			expect(controller.state).toBeNull();
			expect(sent).toEqual([]);
		}));

	test('dragging past threshold cancels onClick and moves off-grid with Alt', () =>
		withHarness({}, async ({ block, controller, sent, move, up }) => {
			let chopped = 0;
			controller.beginMove(0, 0, block, 0, {
				clientX: 128,
				clientY: 20,
				onClick: () => {
					chopped += 1;
				}
			});
			move({ clientX: 140, clientY: 20, buttons: 1, altKey: true } as PointerEvent);
			up();
			await controller.flush();
			expect(chopped).toBe(0);
			expect(sent).toEqual([
				'checkpoint',
				{ placeBlock: { track: 0, block: 0, targetTrack: 0, startBeats: 140 / 32 } }
			]);
		}));

	test('warped audio trim floor uses sourceBpm instead of song bpm', () =>
		withHarness(
			{ startBeats: 4, offsetSeconds: 2, rate: 1, warpMode: 'beats', sourceBpm: 60 },
			({ block, controller }) => {
				controller.beginTrim(0, 0, block);
				expect(controller.state?.floorBeats).toBeCloseTo(2, 5);
			}
		));
});
