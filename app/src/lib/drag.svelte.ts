/**
 * The drags the timeline answers: moving a block along its lane or across
 * lanes, dragging its right edge to resize or, with Shift on an audio block, to
 * stretch it, and dragging its left edge to trim its start. The controller
 * caches lane geometry at drag start to avoid per-move layout thrashing,
 * previews locally at full frame rate, and commits once on release.
 */

import {
	MIN_LENGTH_BEATS,
	gridStep,
	materialPerBeat,
	pxToBeats,
	snapBeats,
	stretchLength,
	trimSpan
} from './geometry';
import { groupMove, selectedBlocks, type GroupMember } from './blockSelection';
import type { BlockView, EngineEvent, UiState } from './wire';

/** Which part of a block a drag moves. */
export type DragKind = 'move' | 'resize' | 'trim' | 'stretch' | 'fade-in' | 'fade-out';

/** Optional pointer origin and click-without-drag callback for move drags. */
export interface MoveOptions {
	clientX?: number;
	clientY?: number;
	onClick?: () => void;
}

/** A block being dragged, with the geometry drawn until the engine confirms. */
export interface Drag {
	kind: DragKind;
	view: BlockView;
	name: string;
	track: number;
	index: number;
	targetTrack: number;
	startBeats: number;
	lengthBeats: number;
	fadeInBeats: number;
	fadeOutBeats: number;
	grab: number;
	floorBeats: number;
	released: boolean;
	dirty: boolean;
	releasedAt: number;
	invalidTarget: boolean;
	/** The selected blocks a group move carries along, or null for one block. */
	group: GroupMember[] | null;
	/** Lanes a group move shifts its blocks by. */
	deltaTracks: number;
}

/** The blocks a group move draws, and how far it shifts them. */
export interface GroupPreview {
	members: GroupMember[];
	deltaBeats: number;
	deltaTracks: number;
}

/** What a drag needs from the session it belongs to. */
interface DragContext {
	snapshot(): UiState | null;
	zoom(): number;
	send(event: EngineEvent): Promise<boolean>;
}

interface LaneRect {
	track: number;
	top: number;
	bottom: number;
	left: number;
}

interface LaneCache {
	lanes: LaneRect[];
	scroller: HTMLElement | null;
	scrollLeft: number;
	scrollTop: number;
}

/** How long a released drag may keep overriding the snapshot before it gives up. */
const SETTLE_TIMEOUT_MS = 250;
/** How close the engine has to land to count as having confirmed a drag. */
const SETTLE_EPSILON = 0.01;
/** Pointer travel in pixels before a block click turns into a move drag. */
const DRAG_THRESHOLD_PX = 4;

/** Capture every visible lane's viewport bounds once at drag start. */
function captureLanes(): LaneCache | null {
	if (typeof document === 'undefined' || typeof document.querySelectorAll !== 'function') {
		return null;
	}
	const nodes = document.querySelectorAll('[data-lane-track]');
	if (nodes.length === 0) return null;
	const lanes: LaneRect[] = [];
	for (const node of nodes) {
		const raw = (node as HTMLElement).dataset?.laneTrack;
		const track = Number(raw);
		if (!Number.isInteger(track) || typeof node.getBoundingClientRect !== 'function') continue;
		const rect = node.getBoundingClientRect();
		lanes.push({ track, top: rect.top, bottom: rect.bottom, left: rect.left });
	}
	if (lanes.length === 0) return null;
	const scrollerNode =
		typeof document.querySelector === 'function'
			? document.querySelector('.timeline .scroller')
			: null;
	const scroller =
		typeof HTMLElement !== 'undefined' && scrollerNode instanceof HTMLElement
			? scrollerNode
			: null;
	return {
		lanes,
		scroller,
		scrollLeft: scroller?.scrollLeft ?? 0,
		scrollTop: scroller?.scrollTop ?? 0
	};
}

/** Resolve `(track, beats)` from cached lane bounds without touching layout. */
function laneFromCache(
	cache: LaneCache,
	clientX: number,
	clientY: number,
	zoom: number,
	pinTrack: number | null
): { track: number; beats: number } | null {
	const dx = cache.scroller !== null ? cache.scroller.scrollLeft - cache.scrollLeft : 0;
	const dy = cache.scroller !== null ? cache.scroller.scrollTop - cache.scrollTop : 0;
	const x = clientX + dx;
	const y = clientY + dy;
	if (pinTrack !== null) {
		const pinned = cache.lanes.find((entry) => entry.track === pinTrack);
		if (pinned !== undefined) {
			return { track: pinned.track, beats: pxToBeats(x - pinned.left, zoom) };
		}
	}
	for (const entry of cache.lanes) {
		if (y >= entry.top && y < entry.bottom) {
			return { track: entry.track, beats: pxToBeats(x - entry.left, zoom) };
		}
	}
	return null;
}

/** The lane under a viewport point, with the raw beat under it. */
export function laneUnder(
	clientX: number,
	clientY: number,
	zoom: number
): { track: number; beats: number } | null {
	const elements =
		typeof document !== 'undefined' && document.elementsFromPoint
			? document.elementsFromPoint(clientX, clientY)
			: [];
	for (const hit of elements) {
		const lane =
			typeof Element !== 'undefined' && hit instanceof Element
				? hit.closest('[data-lane-track]')
				: (hit as any)?.closest?.('[data-lane-track]');
		if (lane && typeof lane === 'object' && 'dataset' in lane) {
			const track = Number((lane as any).dataset?.laneTrack);
			if (Number.isInteger(track) && typeof (lane as any).getBoundingClientRect === 'function') {
				return { track, beats: pxToBeats(clientX - (lane as any).getBoundingClientRect().left, zoom) };
			}
		}
	}
	return null;
}

/**
 * The track drop target under a viewport point: a timeline lane (with its beat),
 * a track header, or a mixer channel strip.
 */
export function trackDropUnder(
	clientX: number,
	clientY: number,
	zoom: number
): { track: number; beats: number | null } | null {
	const lane = laneUnder(clientX, clientY, zoom);
	if (lane !== null) return lane;
	const elements =
		typeof document !== 'undefined' && document.elementsFromPoint
			? document.elementsFromPoint(clientX, clientY)
			: [];
	for (const hit of elements) {
		const header =
			typeof Element !== 'undefined' && hit instanceof Element
				? hit.closest('[data-track-header], [data-strip-index]')
				: (hit as any)?.closest?.('[data-track-header], [data-strip-index]');
		if (header && typeof header === 'object' && 'dataset' in header) {
			const ds = (header as any).dataset;
			const raw = ds?.trackHeader ?? ds?.stripIndex;
			const track = Number(raw);
			if (raw !== undefined && Number.isInteger(track) && track >= 0) {
				return { track, beats: null };
			}
		}
	}
	return null;
}

/** Tracks the block drags, and holds the one that is running. */
export class DragController {
	state = $state<Drag | null>(null);

	private context: DragContext;
	private laneCache: LaneCache | null = null;
	private originX: number | null = null;
	private originY: number | null = null;
	private moved = false;
	private onClick: (() => void) | null = null;

	constructor(context: DragContext) {
		this.context = context;
	}

	/**
	 * Start dragging a block along its lane, `grab` beats from its left edge.
	 * A selected block among several carries the whole selection, sent once as
	 * a group move when the pointer comes up.
	 */
	beginMove(
		track: number,
		index: number,
		view: BlockView,
		grab: number,
		options?: MoveOptions
	): void {
		this.begin('move', track, index, view, grab);
		this.originX = options?.clientX ?? null;
		this.originY = options?.clientY ?? null;
		this.moved = this.originX === null || this.originY === null;
		this.onClick = options?.onClick ?? null;
		const members = selectedBlocks(this.context.snapshot()?.tracks ?? []);
		const grabbed = members.some((member) => member.track === track && member.block === index);
		if (this.state !== null && view.selected && grabbed && members.length > 1) {
			this.state.group = members;
		}
	}

	/**
	 * The group move to draw, while the engine has not applied it yet: once the
	 * grabbed block has left its place in the snapshot, the lanes show the truth.
	 */
	groupPreview(): GroupPreview | null {
		const drag = this.state;
		if (drag === null || drag.group === null) return null;
		const origin = this.context.snapshot()?.tracks[drag.track]?.blocks[drag.index];
		if (
			origin === undefined ||
			origin.name !== drag.name ||
			origin.startBeats !== drag.view.startBeats
		) {
			return null;
		}
		return {
			members: drag.group,
			deltaBeats: drag.startBeats - drag.view.startBeats,
			deltaTracks: drag.deltaTracks
		};
	}

	/** Start dragging a block's right edge; `stretch` rescales an audio block's material. */
	beginResize(track: number, index: number, view: BlockView, stretch = false): void {
		this.begin(stretch && view.kind === 'audio' ? 'stretch' : 'resize', track, index, view, 0);
	}

	/** Start dragging a block's left edge, keeping its end where it is. */
	beginTrim(track: number, index: number, view: BlockView): void {
		this.begin('trim', track, index, view, 0);
	}

	/** Start dragging an audio block's fade-in handle. */
	beginFadeIn(track: number, index: number, view: BlockView): void {
		this.begin('fade-in', track, index, view, 0);
	}

	/** Start dragging an audio block's fade-out handle. */
	beginFadeOut(track: number, index: number, view: BlockView): void {
		this.begin('fade-out', track, index, view, 0);
	}

	/** Abort any active drag immediately without sending pending moves. */
	cancel(): void {
		this.state = null;
		this.laneCache = null;
		this.originX = null;
		this.originY = null;
		this.moved = false;
		this.onClick = null;
		window.removeEventListener('pointermove', this.onPointerMove);
		window.removeEventListener('pointerup', this.onPointerUp);
		window.removeEventListener('pointercancel', this.onPointerUp);
	}

	/**
	 * Commit the completed drag once on release, preceded by a checkpoint when
	 * the gesture mutates the song.
	 */
	async flush(): Promise<void> {
		const drag = this.state;
		if (drag === null || !drag.dirty || !drag.released) return;
		if (drag.invalidTarget) {
			drag.targetTrack = drag.track;
		}
		drag.dirty = false;
		const event = request(drag);
		if (typeof event !== 'object' || !('selectBlock' in event)) {
			await this.context.send('checkpoint');
		}
		await this.context.send(event);
	}

	/** Drop the drag override once the engine snapshot confirms the committed edit. */
	settle(): void {
		const drag = this.state;
		if (drag === null || !drag.released || drag.dirty) return;
		if (drag.group !== null) {
			const late = performance.now() - drag.releasedAt > SETTLE_TIMEOUT_MS;
			if (late || this.groupPreview() === null) this.state = null;
			return;
		}
		this.locate(drag);
		const current = this.context.snapshot()?.tracks[drag.targetTrack]?.blocks[drag.index];
		const confirmed =
			current !== undefined &&
			current.name === drag.name &&
			Math.abs(current.startBeats - drag.startBeats) < SETTLE_EPSILON &&
			Math.abs(current.lengthBeats - drag.lengthBeats) < SETTLE_EPSILON &&
			Math.abs((current.fadeInBeats ?? 0) - drag.fadeInBeats) < SETTLE_EPSILON &&
			Math.abs((current.fadeOutBeats ?? 0) - drag.fadeOutBeats) < SETTLE_EPSILON;
		if (confirmed || performance.now() - drag.releasedAt > SETTLE_TIMEOUT_MS) this.state = null;
	}

	private begin(kind: DragKind, track: number, index: number, view: BlockView, grab: number): void {
		this.laneCache = captureLanes();
		this.originX = null;
		this.originY = null;
		this.moved = true;
		this.onClick = null;
		this.state = {
			kind,
			view: { ...view, selected: true },
			name: view.name,
			track,
			index,
			targetTrack: track,
			startBeats: view.startBeats,
			lengthBeats: view.lengthBeats,
			fadeInBeats: view.fadeInBeats ?? 0,
			fadeOutBeats: view.fadeOutBeats ?? 0,
			grab,
			floorBeats: this.floor(view),
			released: false,
			dirty: false,
			releasedAt: 0,
			invalidTarget: false,
			group: null,
			deltaTracks: 0
		};
		window.addEventListener('pointermove', this.onPointerMove);
		window.addEventListener('pointerup', this.onPointerUp);
		window.addEventListener('pointercancel', this.onPointerUp);
	}

	private resolveLane(
		clientX: number,
		clientY: number,
		drag: Drag
	): { track: number; beats: number } | null {
		const zoom = this.context.zoom();
		if (this.laneCache !== null) {
			const pin = drag.kind === 'move' ? null : drag.track;
			return laneFromCache(this.laneCache, clientX, clientY, zoom, pin);
		}
		const lane = laneUnder(clientX, clientY, zoom);
		if (lane !== null || drag.kind === 'move' || typeof document === 'undefined') return lane;
		const el = document.querySelector?.(`[data-lane-track="${drag.track}"]`);
		if (el && typeof el.getBoundingClientRect === 'function') {
			return { track: drag.track, beats: pxToBeats(clientX - el.getBoundingClientRect().left, zoom) };
		}
		return null;
	}

	private onPointerMove = (event: PointerEvent): void => {
		const drag = this.state;
		if (drag === null) return;
		if (event.buttons === 0) {
			this.release();
			return;
		}
		if (!this.moved && this.originX !== null && this.originY !== null) {
			const dx = event.clientX - this.originX;
			const dy = event.clientY - this.originY;
			if (dx * dx + dy * dy < DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX) return;
			this.moved = true;
		}
		const lane = this.resolveLane(event.clientX, event.clientY, drag);
		if (lane === null) return;
		if (this.applyMove(drag, lane, event.altKey)) {
			drag.dirty = true;
		}
	};

	private applyMove(
		drag: Drag,
		lane: { track: number; beats: number },
		free: boolean
	): boolean {
		const step = gridStep(this.context.zoom());
		if (drag.kind === 'move' && drag.group !== null) {
			return this.applyGroupMove(drag, lane, step, free);
		}
		if (drag.kind === 'move') {
			return this.applySingleMove(drag, lane, step, free);
		}
		if (drag.kind === 'trim') {
			const span = trimSpan(
				snapBeats(lane.beats, step, free),
				drag.startBeats + drag.lengthBeats,
				drag.floorBeats
			);
			if (span.startBeats === drag.startBeats) return false;
			drag.startBeats = span.startBeats;
			drag.lengthBeats = span.lengthBeats;
			return true;
		}
		if (drag.kind === 'fade-in' || drag.kind === 'fade-out') {
			return this.applyFade(drag, lane.beats, step, free);
		}
		const end = snapBeats(lane.beats, step, free);
		const wanted = Math.max(MIN_LENGTH_BEATS, end - drag.startBeats);
		const lengthBeats =
			drag.kind === 'stretch' ? stretchLength(drag.view.lengthBeats, drag.view.rate, wanted) : wanted;
		if (lengthBeats === drag.lengthBeats) return false;
		drag.lengthBeats = lengthBeats;
		return true;
	}

	private applyGroupMove(
		drag: Drag,
		lane: { track: number; beats: number },
		step: number,
		free: boolean
	): boolean {
		const wanted = snapBeats(lane.beats - drag.grab, step, free);
		const tracks = this.context.snapshot()?.tracks ?? [];
		const move = groupMove(drag.group!, tracks, drag.view.startBeats, wanted, lane.track - drag.track);
		const deltaTracks = move.invalid ? drag.deltaTracks : move.deltaTracks;
		const startBeats = drag.view.startBeats + move.deltaBeats;
		if (
			startBeats === drag.startBeats &&
			deltaTracks === drag.deltaTracks &&
			move.invalid === drag.invalidTarget
		) {
			return false;
		}
		drag.invalidTarget = move.invalid;
		drag.startBeats = startBeats;
		drag.deltaTracks = deltaTracks;
		drag.targetTrack = drag.track + deltaTracks;
		return true;
	}

	private applySingleMove(
		drag: Drag,
		lane: { track: number; beats: number },
		step: number,
		free: boolean
	): boolean {
		const startBeats = snapBeats(lane.beats - drag.grab, step, free);
		const targetTrack = this.context.snapshot()?.tracks[lane.track];
		const canDrop =
			targetTrack !== undefined &&
			(drag.view.kind === targetTrack.kind || targetTrack.blocks.length === 0);
		const wasInvalid = drag.invalidTarget;
		const prevTargetTrack = drag.targetTrack;
		drag.invalidTarget = !canDrop;
		if (canDrop) drag.targetTrack = lane.track;
		if (
			startBeats === drag.startBeats &&
			(drag.invalidTarget ? wasInvalid : lane.track === prevTargetTrack)
		) {
			return false;
		}
		drag.startBeats = startBeats;
		return true;
	}

	private applyFade(drag: Drag, beats: number, step: number, free: boolean): boolean {
		const fadeStep = Math.min(0.25, step);
		if (drag.kind === 'fade-in') {
			const maxIn = Math.max(0, drag.lengthBeats - drag.fadeOutBeats);
			const raw = Math.max(0, Math.min(maxIn, beats - drag.startBeats));
			const next = free ? raw : Math.max(0, Math.min(maxIn, Math.round(raw / fadeStep) * fadeStep));
			if (Math.abs(next - drag.fadeInBeats) < 1e-4) return false;
			drag.fadeInBeats = next;
			return true;
		}
		const maxOut = Math.max(0, drag.lengthBeats - drag.fadeInBeats);
		const raw = Math.max(0, Math.min(maxOut, drag.startBeats + drag.lengthBeats - beats));
		const next = free ? raw : Math.max(0, Math.min(maxOut, Math.round(raw / fadeStep) * fadeStep));
		if (Math.abs(next - drag.fadeOutBeats) < 1e-4) return false;
		drag.fadeOutBeats = next;
		return true;
	}

	/**
	 * The earliest beat a trim may pull a block's start back to: the top of the
	 * song, or for an audio block the beat where its file begins.
	 */
	private floor(view: BlockView): number {
		const bpm = this.context.snapshot()?.bpm ?? 0;
		if (view.kind !== 'audio') return 0;
		const perBeat = materialPerBeat(bpm, view.rate, view.warpMode, view.sourceBpm);
		if (perBeat <= 0) return 0;
		return Math.max(0, view.startBeats - view.offsetSeconds / perBeat);
	}

	private onPointerUp = (): void => {
		this.release();
	};

	/**
	 * The button came up, or a move arrived with no button held, which is what a
	 * release outside the window looks like. Either way the drag stops moving and
	 * only the engine's confirmation is left to wait for.
	 */
	private release(): void {
		const drag = this.state;
		this.laneCache = null;
		this.originX = null;
		this.originY = null;
		window.removeEventListener('pointermove', this.onPointerMove);
		window.removeEventListener('pointerup', this.onPointerUp);
		window.removeEventListener('pointercancel', this.onPointerUp);
		if (drag === null) return;
		const clickAction = this.onClick;
		this.onClick = null;
		if (drag.kind === 'move' && !drag.dirty && !this.moved && clickAction !== null) {
			this.state = null;
			clickAction();
			return;
		}
		if (drag.group === null && !drag.dirty) {
			this.state = null;
			return;
		}
		if (drag.invalidTarget && drag.group === null) {
			drag.targetTrack = drag.track;
		}
		if (drag.group !== null) {
			drag.invalidTarget = false;
			drag.dirty = true;
		}
		drag.released = true;
		drag.releasedAt = performance.now();
	}

	/**
	 * Re-point the drag at wherever the engine has put the block: a move re-sorts
	 * the lane, so the next message would otherwise name the wrong block. The name
	 * plus the nearest start is what identifies it, since the engine keeps a
	 * block's name when it moves it.
	 */
	private locate(drag: Drag): void {
		const snapshot = this.context.snapshot();
		if (snapshot === null) return;
		const found =
			this.findBlock(snapshot, drag.targetTrack, drag) ?? this.findBlock(snapshot, drag.track, drag);
		if (found === null) return;
		drag.track = found.track;
		drag.index = found.index;
	}

	private findBlock(
		snapshot: UiState,
		lane: number,
		drag: Drag
	): { track: number; index: number } | null {
		const track = snapshot.tracks[lane];
		if (track === undefined) return null;
		let best: number | null = null;
		let distance = Infinity;
		track.blocks.forEach((block, index) => {
			if (block.name !== drag.name) return;
			const away = Math.abs(block.startBeats - drag.startBeats);
			if (away < distance) {
				distance = away;
				best = index;
			}
		});
		return best === null ? null : { track: lane, index: best };
	}
}

/** The engine message that carries a drag's current geometry. */
function request(drag: Drag): EngineEvent {
	const at = { track: drag.track, block: drag.index };
	if (drag.group !== null) {
		const deltaBeats = drag.startBeats - drag.view.startBeats;
		if (deltaBeats === 0 && drag.deltaTracks === 0) return { selectBlock: at };
		return { moveSelectedBlocks: { deltaBeats, deltaTracks: drag.deltaTracks } };
	}
	switch (drag.kind) {
		case 'move':
			return { placeBlock: { ...at, targetTrack: drag.targetTrack, startBeats: drag.startBeats } };
		case 'trim':
			return { trimBlockStart: { ...at, startBeats: drag.startBeats } };
		case 'stretch':
			return { stretchBlock: { ...at, lengthBeats: drag.lengthBeats } };
		case 'fade-in':
		case 'fade-out':
			return {
				setBlockFades: {
					...at,
					fadeInBeats: drag.fadeInBeats,
					fadeOutBeats: drag.fadeOutBeats
				}
			};
		default:
			return { resizeBlock: { ...at, lengthBeats: drag.lengthBeats } };
	}
}
