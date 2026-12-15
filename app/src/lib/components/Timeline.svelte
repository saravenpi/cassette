<script lang="ts">
	/**
	 * The main window: a ruler, one lane and one header per track, the playhead,
	 * and one scroll surface for all of it. The track lanes sit on the left and the
	 * header column sits on the right, sticky so it stays visible while scrolling.
	 * A hover line follows the pointer across the lanes and marks the beat a
	 * split or a click would land on; Alt frees it from the grid.
	 */

	import { onDestroy, tick } from 'svelte';

	import { moveTarget } from '$lib/chain';
	import {
		HEADER_WIDTH,
		MIN_HEADER_WIDTH,
		anchoredScroll,
		MAX_ROW_HEIGHT,
		MAX_TRACKS,
		MIN_ROW_HEIGHT,
		ROW_HEIGHT,
		RULER_HEIGHT,
		TAIL_BARS,
		barsFor,
		beatsToPx,
		blockAt,
		clampHeaderWidth,
		clampRowHeight,
		formatPrecise,
		gridStep,
		pruneHeights,
		pxToBeats,
		rangePercent,
		rowAt,
		snapBeats,
		zoomByWheel
	} from '$lib/geometry';
	import { laneUnder } from '$lib/drag.svelte';
	import { emptyTimelineMenu, markAt, selectionMenu } from '$lib/menu';
	import { menu } from '$lib/menu.svelte';
	import { KeyedQueue } from '$lib/queue';
	import { formatRangeLength, rangeLength } from '$lib/selection';
	import { selection } from '$lib/selection.svelte';
	import { session, type Hover } from '$lib/session.svelte';
	import { MASTER_TRACK } from '$lib/wire';
	import Playhead from './Playhead.svelte';
	import Ruler from './Ruler.svelte';
	import TrackHeader from './TrackHeader.svelte';
	import TrackLane from './TrackLane.svelte';

	const ROW_KEY_STEP = 8;
	const HEADER_KEY_STEP = 16;
	const HEADER_KEY_BIG_STEP = 64;
	const HEADER_STORAGE_KEY = 'cassette.trackHeaderWidth';

	function loadHeaderWidth(): number {
		try {
			const raw = globalThis.localStorage?.getItem(HEADER_STORAGE_KEY) ?? null;
			const parsed = raw === null ? NaN : Number(raw);
			return Number.isFinite(parsed) && parsed > 0 ? parsed : HEADER_WIDTH;
		} catch {
			return HEADER_WIDTH;
		}
	}

	function saveHeaderWidth(next: number): void {
		try {
			globalThis.localStorage?.setItem(HEADER_STORAGE_KEY, String(next));
		} catch {
			return;
		}
	}

	interface TrackReorder {
		from: number;
		startY: number;
		active: boolean;
		slot: number;
	}

	let scroller = $state<HTMLDivElement | null>(null);
	let viewLeft = $state(0);
	let viewportWidth = $state(0);
	let trackHeights = $state<Record<number, number>>({});
	let savedHeaderWidth = $state(loadHeaderWidth());
	let windowWidth = $state(typeof window === 'undefined' ? 1280 : window.innerWidth);
	let resizingHeader = $state(false);
	let cancelHeaderResize: (() => void) | null = null;
	let trackReorder = $state<TrackReorder | null>(null);
	let draggedMasterVolume = $state<number | null>(null);
	const masterVolumeQueue = new KeyedQueue<number>();
	let masterVolumeFrame = 0;
	let cancelResize: (() => void) | null = null;
	let hoverFrame = 0;
	let pointer: { x: number; y: number; free: boolean } | null = null;
	let altHeld = $state(false);
	let lastGridDown: { time: number; track: number; x: number; y: number } | null = null;

	const snapshot = $derived(session.snapshot);
	const tracks = $derived(snapshot?.tracks ?? []);
	const masterSelected = $derived(session.selectedTrack === MASTER_TRACK);
	const masterVolume = $derived(draggedMasterVolume ?? (snapshot?.masterVolume ?? 0.85));
	const masterLevel = $derived(
		Math.round(Math.min(1, Math.max(0, snapshot?.masterLevel ?? 0)) * 100)
	);
	const beatsPerBar = $derived(snapshot?.beatsPerBar ?? 4);
	const bars = $derived(
		barsFor(snapshot?.lengthBeats ?? 0, beatsPerBar, snapshot?.bars ?? 0) + TAIL_BARS
	);
	const headerWidth = $derived(clampHeaderWidth(savedHeaderWidth, windowWidth));
	const maxHeaderWidth = $derived(clampHeaderWidth(Infinity, windowWidth));
	const contentWidth = $derived(beatsToPx(bars * beatsPerBar, session.zoom));
	const barWidth = $derived(beatsToPx(beatsPerBar, session.zoom));
	const gridLabel = $derived.by(() => {
		const step = gridStep(session.zoom);
		return step >= 1 ? String(step) : `1/${Math.round(1 / step)}`;
	});

	function getHeight(index: number): number {
		return trackHeights[index] ?? ROW_HEIGHT;
	}

	const selRange = $derived(selection.range);
	const selLayout = $derived.by(() => {
		if (selRange === null) return null;
		let top = RULER_HEIGHT;
		for (let i = 0; i < selRange.firstTrack && i < tracks.length; i += 1) {
			top += getHeight(i);
		}
		let height = 0;
		for (let i = selRange.firstTrack; i <= selRange.lastTrack && i < tracks.length; i += 1) {
			height += getHeight(i);
		}
		const left = beatsToPx(selRange.startBeats, session.zoom);
		const width = beatsToPx(selRange.endBeats - selRange.startBeats, session.zoom);
		return { top, height, left, width };
	});

	const trackDragSeamTop = $derived.by(() => {
		if (trackReorder === null || !trackReorder.active) return null;
		const slot = trackReorder.slot;
		let top = RULER_HEIGHT;
		for (let i = 0; i < slot && i < tracks.length; i++) {
			top += getHeight(i);
		}
		return top;
	});

	function onGridPointerDown(event: PointerEvent): void {
		if (event.button !== 0) return;
		const target = event.target;
		if (!(target instanceof Element)) return;
		if (
			target.closest(
				'[data-block], .row-resize-handle, .header-resize-handle, .selection-handle, button, input, .ruler, .corner, .slot'
			)
		) {
			return;
		}
		const lane = laneUnder(event.clientX, event.clientY, session.zoom);
		if (lane === null) return;
		event.preventDefault();

		const step = gridStep(session.zoom);
		const snappedBeats = snapBeats(lane.beats, step, event.altKey);

		const now = performance.now();
		const isDouble =
			event.detail >= 2 ||
			(lastGridDown !== null &&
				now - lastGridDown.time < 320 &&
				lastGridDown.track === lane.track &&
				Math.abs(event.clientX - lastGridDown.x) < 8 &&
				Math.abs(event.clientY - lastGridDown.y) < 8);
		if (isDouble && !event.shiftKey) {
			lastGridDown = null;
			selection.clear();
			const start = Math.max(0, snappedBeats);
			session.selectTrack(lane.track);
			session.dispatch({ seek: { beats: start } });
			return;
		}
		lastGridDown = { time: now, track: lane.track, x: event.clientX, y: event.clientY };

		if (event.shiftKey) {
			selection.extend(lane.track, snappedBeats);
			session.dispatch({ selectTrack: { track: lane.track } });
			return;
		}

		selection.beginDrag(lane.track, snappedBeats);
		let moved = false;
		const startX = event.clientX;
		const startY = event.clientY;
		const scrollerEl = scroller;
		const scrollerRect = scrollerEl?.getBoundingClientRect() ?? null;
		const rowHeights = tracks.map((_, idx) => getHeight(idx));

		const onMove = (e: PointerEvent) => {
			if (!moved && (Math.abs(e.clientX - startX) > 3 || Math.abs(e.clientY - startY) > 3)) {
				moved = true;
			}
			if (scrollerEl !== null && scrollerRect !== null) {
				const x = e.clientX - scrollerRect.left + scrollerEl.scrollLeft;
				const y = e.clientY - scrollerRect.top + scrollerEl.scrollTop - RULER_HEIGHT;
				const hit = rowAt(y, rowHeights);
				if (hit !== null) {
					const curBeats = snapBeats(pxToBeats(x, session.zoom), gridStep(session.zoom), e.altKey);
					selection.updateDrag(hit.row, curBeats);
				}
				return;
			}
			const curLane = laneUnder(e.clientX, e.clientY, session.zoom);
			if (curLane !== null) {
				const curBeats = snapBeats(curLane.beats, gridStep(session.zoom), e.altKey);
				selection.updateDrag(curLane.track, curBeats);
			}
		};

		const onUp = (e: PointerEvent) => {
			window.removeEventListener('pointermove', onMove);
			window.removeEventListener('pointerup', onUp);
			window.removeEventListener('pointercancel', onUp);
			const drawn = selection.finishDrag();
			if (drawn && selection.range !== null) {
				session.dispatch({ selectBlocksInRange: { ...selection.range } });
			}
			if (!drawn && !moved) {
				selection.clear();
				const endLane = laneUnder(e.clientX, e.clientY, session.zoom) ?? lane;
				const endSnapped = snapBeats(endLane.beats, gridStep(session.zoom), e.altKey);
				session.deselectEffect();
				session.selectTrack(endLane.track);
				session.insertBeat = Math.max(0, endSnapped);
			}
		};

		window.addEventListener('pointermove', onMove);
		window.addEventListener('pointerup', onUp);
		window.addEventListener('pointercancel', onUp);
	}

	function startSelectionResize(event: PointerEvent, edge: 'start' | 'end'): void {
		if (event.button !== 0) return;
		event.preventDefault();
		event.stopPropagation();
		selection.beginResize(edge);
		const scrollerEl = scroller;
		const scrollerRect = scrollerEl?.getBoundingClientRect() ?? null;

		const onMove = (e: PointerEvent) => {
			if (scrollerEl !== null && scrollerRect !== null) {
				const x = e.clientX - scrollerRect.left + scrollerEl.scrollLeft;
				const beats = snapBeats(pxToBeats(x, session.zoom), gridStep(session.zoom), e.altKey);
				selection.updateResize(beats);
				return;
			}
			const lane = laneUnder(e.clientX, e.clientY, session.zoom);
			if (lane !== null) {
				const beats = snapBeats(lane.beats, gridStep(session.zoom), e.altKey);
				selection.updateResize(beats);
			}
		};

		const onUp = () => {
			window.removeEventListener('pointermove', onMove);
			window.removeEventListener('pointerup', onUp);
			window.removeEventListener('pointercancel', onUp);
			selection.finishResize();
		};

		window.addEventListener('pointermove', onMove);
		window.addEventListener('pointerup', onUp);
		window.addEventListener('pointercancel', onUp);
	}

	function onSelectionContextMenu(event: MouseEvent): void {
		if (selRange === null) return;
		event.preventDefault();
		event.stopPropagation();
		menu.open(
			event.clientX,
			event.clientY,
			selectionMenu(
				session,
				selRange,
				session.snapshot?.clipboard ?? null,
				session.snapshot?.cursor.track ?? 0,
				session.snapshot?.transportPositionBeats ?? 0,
				session.snapshot?.looping ?? false,
				() => selection.clear(),
				session.snapshot?.tracks ?? []
			)
		);
	}

	function openAddTrackMenu(event: MouseEvent): void {
		const button = event.currentTarget;
		if (!(button instanceof HTMLElement)) return;
		const rect = button.getBoundingClientRect();
		const entries = emptyTimelineMenu(session, tracks.length);
		menu.open(rect.left, rect.bottom + 2, entries, button);
	}

	function onEmptySpaceContextMenu(event: MouseEvent): void {
		if (
			event.target instanceof Element &&
			(event.target.closest('[data-block]') ||
				event.target.closest('.row-resize-handle') ||
				event.target.closest('.selection-band') ||
				event.target.closest('.ruler') ||
				event.target.closest('.corner'))
		) {
			return;
		}
		event.preventDefault();
		menu.open(event.clientX, event.clientY, emptyTimelineMenu(session, tracks.length));
	}

	function startRowResize(event: PointerEvent, index: number, initialHeight: number): void {
		if (event.button !== 0) return;
		event.preventDefault();
		const startY = event.clientY;

		cancelResize?.();

		const onMove = (e: PointerEvent) => {
			trackHeights[index] = clampRowHeight(initialHeight + e.clientY - startY);
		};

		const onEnd = () => {
			window.removeEventListener('pointermove', onMove);
			window.removeEventListener('pointerup', onEnd);
			window.removeEventListener('pointercancel', onEnd);
			cancelResize = null;
		};

		window.addEventListener('pointermove', onMove);
		window.addEventListener('pointerup', onEnd);
		window.addEventListener('pointercancel', onEnd);
		cancelResize = onEnd;
	}

	function onResizeKey(event: KeyboardEvent, index: number, height: number): void {
		const step = event.key === 'ArrowDown' ? ROW_KEY_STEP : event.key === 'ArrowUp' ? -ROW_KEY_STEP : 0;
		if (step === 0) return;
		event.preventDefault();
		trackHeights[index] = clampRowHeight(height + step);
	}

	function resetRowHeight(index: number): void {
		trackHeights[index] = ROW_HEIGHT;
	}

	function setHeaderWidth(next: number): void {
		const clamped = clampHeaderWidth(next, windowWidth);
		savedHeaderWidth = clamped;
		saveHeaderWidth(clamped);
	}

	function startHeaderResize(event: PointerEvent): void {
		if (event.button !== 0) return;
		event.preventDefault();
		event.stopPropagation();
		const startX = event.clientX;
		const initialWidth = headerWidth;
		cancelHeaderResize?.();
		resizingHeader = true;
		const onMove = (e: PointerEvent) => {
			setHeaderWidth(initialWidth + (startX - e.clientX));
		};
		const onEnd = () => {
			window.removeEventListener('pointermove', onMove);
			window.removeEventListener('pointerup', onEnd);
			window.removeEventListener('pointercancel', onEnd);
			resizingHeader = false;
			cancelHeaderResize = null;
		};
		window.addEventListener('pointermove', onMove);
		window.addEventListener('pointerup', onEnd);
		window.addEventListener('pointercancel', onEnd);
		cancelHeaderResize = onEnd;
	}

	function onHeaderResizeKey(event: KeyboardEvent): void {
		const step = event.shiftKey ? HEADER_KEY_BIG_STEP : HEADER_KEY_STEP;
		let next: number | null = null;
		if (event.key === 'ArrowLeft') next = headerWidth + step;
		else if (event.key === 'ArrowRight') next = headerWidth - step;
		else if (event.key === 'Home') next = MIN_HEADER_WIDTH;
		else if (event.key === 'End') next = maxHeaderWidth;
		if (next === null) return;
		event.preventDefault();
		event.stopPropagation();
		setHeaderWidth(next);
	}

	function resetHeaderWidth(): void {
		setHeaderWidth(HEADER_WIDTH);
	}

	function resolveHover(): Hover | null {
		if (pointer === null || scroller === null) return null;
		const rect = scroller.getBoundingClientRect();
		const x = pointer.x - rect.left + scroller.scrollLeft;
		const y = pointer.y - rect.top + scroller.scrollTop - RULER_HEIGHT;
		const heights = tracks.map((_, index) => getHeight(index));
		const hit = rowAt(y, heights);
		if (hit === null) return null;
		const step = gridStep(session.zoom);
		const beats = pxToBeats(x, session.zoom);
		const blocks = tracks[hit.row].blocks;
		const block = blockAt(blocks, x, hit.offset, heights[hit.row], session.zoom);
		const view = block === null ? undefined : blocks[block];
		return { beats: markAt(view, beats, step, pointer.free), track: hit.row, block };
	}

	function applyHover(): void {
		hoverFrame = 0;
		const next = resolveHover();
		const current = session.hover;
		if (next === null || current === null) {
			if (next !== current) session.hover = next;
			return;
		}
		if (next.beats !== current.beats || next.track !== current.track || next.block !== current.block) {
			session.hover = next;
		}
	}

	function trackHover(): void {
		if (scroller !== null) {
			const bucket = Math.floor(scroller.scrollLeft / 128) * 128;
			if (bucket !== viewLeft) viewLeft = bucket;
		}
		if (hoverFrame === 0) hoverFrame = requestAnimationFrame(applyHover);
	}

	function onPointerMove(event: PointerEvent): void {
		if (session.drag.state !== null) return;
		altHeld = event.altKey;
		pointer = { x: event.clientX, y: event.clientY, free: event.altKey };
		trackHover();
	}

	function onPointerLeave(): void {
		pointer = null;
		cancelAnimationFrame(hoverFrame);
		hoverFrame = 0;
		session.hover = null;
	}

	async function onWheel(event: WheelEvent): Promise<void> {
		if (!(event.ctrlKey || event.metaKey) || scroller === null) return;
		event.preventDefault();
		const element = scroller;
		const x = event.clientX - element.getBoundingClientRect().left;
		const from = session.zoom;
		const delta = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? event.deltaY * 33 : event.deltaY;
		session.zoomTo(zoomByWheel(from, delta));
		if (session.zoom === from) return;
		const left = anchoredScroll(element.scrollLeft, x, from, session.zoom);
		await tick();
		element.scrollLeft = left;
	}

	$effect(() => {
		const element = scroller;
		if (element === null) return;
		const listener = (event: WheelEvent) => void onWheel(event);
		element.addEventListener('wheel', listener, { passive: false });
		return () => element.removeEventListener('wheel', listener);
	});

	$effect(() => {
		const syncAlt = (next: boolean) => {
			if (altHeld === next) return;
			altHeld = next;
			if (pointer !== null && session.drag.state === null) {
				pointer = { ...pointer, free: next };
				trackHover();
			}
		};
		const onKey = (event: KeyboardEvent) => {
			if (event.key === 'Alt') syncAlt(event.type === 'keydown');
		};
		const onBlur = () => syncAlt(false);
		window.addEventListener('keydown', onKey);
		window.addEventListener('keyup', onKey);
		window.addEventListener('blur', onBlur);
		return () => {
			window.removeEventListener('keydown', onKey);
			window.removeEventListener('keyup', onKey);
			window.removeEventListener('blur', onBlur);
		};
	});

	function computeTrackDropSlot(clientY: number): number {
		const rows = [...document.querySelectorAll<HTMLElement>('.timeline .track-row')];
		if (rows.length === 0) return 0;
		for (let i = 0; i < rows.length; i++) {
			const rect = rows[i].getBoundingClientRect();
			const mid = rect.top + rect.height / 2;
			if (clientY < mid) return i;
		}
		return rows.length;
	}

	function startTrackReorder(event: PointerEvent, from: number): void {
		if (event.button !== 0) return;
		stopTrackReorder();
		trackReorder = {
			from,
			startY: event.clientY,
			active: false,
			slot: from
		};
		window.addEventListener('pointermove', onTrackReorderMove);
		window.addEventListener('pointerup', onTrackReorderEnd);
		window.addEventListener('pointercancel', onTrackReorderEnd);
	}

	function onTrackReorderMove(event: PointerEvent): void {
		if (trackReorder === null) return;
		if (event.buttons === 0) {
			stopTrackReorder();
			return;
		}
		if (!trackReorder.active && Math.abs(event.clientY - trackReorder.startY) < 4) {
			return;
		}
		event.preventDefault();
		const slot = computeTrackDropSlot(event.clientY);
		trackReorder = { ...trackReorder, active: true, slot };
	}

	function onTrackReorderEnd(event: PointerEvent): void {
		const done = trackReorder;
		stopTrackReorder();
		if (done === null || !done.active || event.type === 'pointercancel') return;
		const to = moveTarget(done.from, done.slot);
		if (to !== null) {
			const count = tracks.length;
			const from = done.from;
			if (Object.keys(trackHeights).length > 0) {
				const list: (number | undefined)[] = [];
				for (let i = 0; i < count; i++) list.push(trackHeights[i]);
				const [item] = list.splice(from, 1);
				list.splice(to, 0, item);
				const next: Record<number, number> = {};
				for (let i = 0; i < count; i++) {
					if (list[i] !== undefined) next[i] = list[i]!;
				}
				trackHeights = next;
			}
			session.dispatch({ reorderTrack: { from, to } });
		}
	}

	function stopTrackReorder(): void {
		trackReorder = null;
		window.removeEventListener('pointermove', onTrackReorderMove);
		window.removeEventListener('pointerup', onTrackReorderEnd);
		window.removeEventListener('pointercancel', onTrackReorderEnd);
	}

	function flushMasterVolume(): void {
		if (masterVolumeFrame !== 0) {
			cancelAnimationFrame(masterVolumeFrame);
			masterVolumeFrame = 0;
		}
		for (const volume of masterVolumeQueue.drain()) {
			session.dispatch({ setMasterVolume: { volume } });
		}
	}

	function queueMasterVolume(volume: number): void {
		masterVolumeQueue.set(0, volume);
		if (masterVolumeFrame === 0) {
			masterVolumeFrame = requestAnimationFrame(() => {
				masterVolumeFrame = 0;
				for (const next of masterVolumeQueue.drain()) {
					session.dispatch({ setMasterVolume: { volume: next } });
				}
			});
		}
	}

	function resetMasterVolume(): void {
		flushMasterVolume();
		session.dispatch('checkpoint');
		draggedMasterVolume = 0.85;
		session.dispatch({ setMasterVolume: { volume: 0.85 } });
	}

	onDestroy(() => {
		cancelAnimationFrame(hoverFrame);
		flushMasterVolume();
		cancelResize?.();
		cancelHeaderResize?.();
		stopTrackReorder();
		session.hover = null;
	});

	$effect(() => {
		const pruned = pruneHeights(trackHeights, tracks.length);
		if (Object.keys(pruned).length !== Object.keys(trackHeights).length) trackHeights = pruned;
	});

	$effect(() => {
		if (session.scrollRequest === 0) return;
		scroller?.scrollTo({ left: 0, top: 0 });
	});
</script>

<svelte:window bind:innerWidth={windowWidth} />

<section class="timeline">
	<div
		class="scroller"
		role="presentation"
		bind:this={scroller}
		bind:clientWidth={viewportWidth}
		onpointermove={onPointerMove}
		onpointerleave={onPointerLeave}
		onscroll={trackHover}
	>
		<div
			class="grid"
			role="presentation"
			style="width: {headerWidth + contentWidth}px"
			onpointerdown={onGridPointerDown}
		>
			<div class="row ruler-row" style="height: {RULER_HEIGHT}px">
				<Ruler pxPerBeat={session.zoom} {beatsPerBar} {bars} width={contentWidth} />
				<div class="corner" style="width: {headerWidth}px">
					<div
						class="header-resize-handle"
						class:active={resizingHeader}
						role="slider"
						aria-orientation="horizontal"
						aria-label="Resize track headers"
						aria-valuemin={MIN_HEADER_WIDTH}
						aria-valuemax={maxHeaderWidth}
						aria-valuenow={headerWidth}
						tabindex="0"
						onpointerdown={startHeaderResize}
						onkeydown={onHeaderResizeKey}
						ondblclick={resetHeaderWidth}
					></div>
					<span class="hover-at">
						{#if selRange !== null}
							{formatRangeLength(rangeLength(selRange), beatsPerBar)}
						{:else if session.hover !== null}
							{formatPrecise(session.hover.beats, beatsPerBar)}
						{/if}
					</span>
					<div class="zoom-row">
						<button
							type="button"
							class="zoom auto-toggle"
							class:active={session.automationOpen}
							aria-pressed={session.automationOpen}
							title="Toggle parameter automation lanes"
							onclick={() => session.toggleAutomation()}
						>
							AUTO
						</button>
						<span class="zoom-label">Grid {gridLabel}</span>
						<button class="zoom" aria-label="Zoom out" onclick={() => session.setZoom(-1)}>
							&minus;
						</button>
						<span class="zoom-value">{Math.round(session.zoom)}</span>
						<button class="zoom" aria-label="Zoom in" onclick={() => session.setZoom(1)}>+</button>
					</div>
				</div>
			</div>

			{#each tracks as track, index (index)}
				{@const trackHeight = getHeight(index)}
				<div class="row track-row" style="height: {trackHeight}px">
					<TrackLane
						{track}
						{index}
						width={contentWidth}
						{barWidth}
						height={trackHeight}
						{viewLeft}
						viewWidth={viewportWidth}
					/>
					<div class="slot" style="width: {headerWidth}px">
						<div
							class="header-resize-handle"
							class:active={resizingHeader}
							aria-hidden="true"
							onpointerdown={startHeaderResize}
							ondblclick={resetHeaderWidth}
						></div>
						<TrackHeader
							{track}
							{index}
							height={trackHeight}
							dragging={trackReorder?.active === true && trackReorder.from === index}
							ongrab={(event) => startTrackReorder(event, index)}
						/>
					</div>
					<div
						class="row-resize-handle"
						role="slider"
						aria-orientation="vertical"
						aria-label="Resize height of {track.name}"
						aria-valuenow={trackHeight}
						aria-valuemin={MIN_ROW_HEIGHT}
						aria-valuemax={MAX_ROW_HEIGHT}
						tabindex="0"
						onkeydown={(e) => onResizeKey(e, index, trackHeight)}
						onpointerdown={(e) => startRowResize(e, index, trackHeight)}
						ondblclick={() => resetRowHeight(index)}
					></div>
				</div>
			{/each}

			<div class="row add-track-row" role="presentation" oncontextmenu={onEmptySpaceContextMenu}>
				<div class="empty-lane" style="width: {contentWidth}px"></div>
				<div class="slot add-slot" style="width: {headerWidth}px">
					<div
						class="header-resize-handle"
						class:active={resizingHeader}
						aria-hidden="true"
						onpointerdown={startHeaderResize}
						ondblclick={resetHeaderWidth}
					></div>
					<button
						type="button"
						class="add-track-btn"
						aria-label="Add track"
						title={tracks.length >= MAX_TRACKS ? `Track limit reached (${MAX_TRACKS} tracks)` : 'Add track'}
						disabled={tracks.length >= MAX_TRACKS}
						onclick={openAddTrackMenu}
					>
						+
					</button>
				</div>
			</div>

			<div
				class="row master-row"
				style="height: {ROW_HEIGHT}px"
				role="group"
				aria-label="Master track"
			>
				<!-- svelte-ignore a11y_click_events_have_key_events -->
				<!-- svelte-ignore a11y_no_static_element_interactions -->
				<div
					class="master-lane"
					style="width: {contentWidth}px"
					onclick={() => session.selectTrack(MASTER_TRACK)}
				>
					<div class="master-bus-line"></div>
				</div>
				<div class="slot" style="width: {headerWidth}px">
					<div
						class="header-resize-handle"
						class:active={resizingHeader}
						aria-hidden="true"
						onpointerdown={startHeaderResize}
						ondblclick={resetHeaderWidth}
					></div>
					<div
						class="master-head"
						class:selected={masterSelected}
						style="width: {headerWidth}px; height: {ROW_HEIGHT}px"
					>
						<div class="master-top">
							<button
								type="button"
								class="master-pick"
								aria-pressed={masterSelected}
								onclick={() => session.selectTrack(MASTER_TRACK)}
							>
								<span class="master-chip"></span>
								<span class="master-name">Master</span>
								<span class="master-kind">Bus</span>
							</button>
						</div>
						<div class="master-mix">
							<input
								class="master-fader"
								type="range"
								min="0"
								max="1"
								step="0.01"
								value={masterVolume}
								style="--filled: {rangePercent(masterVolume, 0, 1)}"
								aria-label="Master volume"
								onpointerdown={(event) => {
									if (event.detail < 2) {
										session.dispatch('checkpoint');
									}
								}}
								ondblclick={resetMasterVolume}
								oninput={(event) => {
									const val = Number(event.currentTarget.value);
									draggedMasterVolume = val;
									queueMasterVolume(val);
								}}
								onchange={() => {
									flushMasterVolume();
									draggedMasterVolume = null;
								}}
								onblur={() => {
									flushMasterVolume();
									draggedMasterVolume = null;
								}}
							/>
							<span class="master-meter"><i style="width: {masterLevel}%"></i></span>
						</div>
					</div>
				</div>
			</div>

			<div
				class="empty-space"
				style="width: {headerWidth + contentWidth}px"
				role="presentation"
				oncontextmenu={onEmptySpaceContextMenu}
			></div>

			{#if selLayout !== null && selRange !== null}
				<div
					class="selection-band"
					role="region"
					aria-label="Time selection: tracks {selRange.firstTrack + 1} to {selRange.lastTrack + 1}, beats {selRange.startBeats + 1} to {selRange.endBeats + 1}"
					style="top: {selLayout.top}px; left: {selLayout.left}px; width: {selLayout.width}px; height: {selLayout.height}px"
					oncontextmenu={onSelectionContextMenu}
				>
					<button
						type="button"
						class="selection-handle start"
						aria-label="Adjust selection start"
						onpointerdown={(e) => startSelectionResize(e, 'start')}
					></button>
					<button
						type="button"
						class="selection-handle end"
						aria-label="Adjust selection end"
						onpointerdown={(e) => startSelectionResize(e, 'end')}
					></button>
				</div>
			{/if}

			{#if trackDragSeamTop !== null}
				<div
					class="track-drag-seam"
					style="top: {trackDragSeamTop - 1}px; width: {headerWidth + contentWidth}px"
					aria-hidden="true"
				></div>
			{/if}

			<Playhead
				beats={snapshot?.transportPositionBeats ?? 0}
				pxPerBeat={session.zoom}
				offset={0}
				top={RULER_HEIGHT}
			/>

			{#if session.hover !== null && session.drag.state === null}
				<div
					class="hover-line"
					class:blade={altHeld && session.hover.block !== null}
					style="transform: translate3d({beatsToPx(session.hover.beats, session.zoom)}px, 0, 0); top: {RULER_HEIGHT}px; height: calc(100% - {RULER_HEIGHT}px)"
				></div>
			{/if}
		</div>
	</div>
</section>

<style>
	.timeline {
		flex: 1;
		min-width: 0;
		display: flex;
	}

	.scroller {
		flex: 1;
		min-width: 0;
		overflow: auto;
		overflow-anchor: none;
		background: var(--bg);
	}

	.grid {
		position: relative;
		min-height: 100%;
	}

	.row {
		display: flex;
		position: relative;
	}

	.ruler-row {
		position: sticky;
		top: 0;
		z-index: 20;
		background: var(--surface);
		border-bottom: 1px solid var(--border-subtle);
	}

	.corner {
		position: sticky;
		right: 0;
		flex: none;
		z-index: 21;
		background: var(--surface);
		border-left: 1px solid var(--border-subtle);
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		padding: 8px 10px 6px;
	}

	.slot {
		position: sticky;
		right: 0;
		flex: none;
		z-index: 10;
		background: var(--surface);
		border-left: 1px solid var(--border-subtle);
		display: flex;
	}

	.slot > :global(.head) {
		width: 100% !important;
		min-width: 0;
	}

	.header-resize-handle {
		position: absolute;
		top: 0;
		bottom: 0;
		left: -3px;
		width: 6px;
		cursor: col-resize;
		z-index: 25;
	}

	.header-resize-handle::after {
		content: '';
		position: absolute;
		top: 0;
		bottom: 0;
		left: 2px;
		width: 2px;
		background: transparent;
		transition: background 0.12s ease;
	}

	.header-resize-handle:hover::after,
	.header-resize-handle:focus-visible::after,
	.header-resize-handle.active::after {
		background: var(--accent, var(--green));
	}

	.header-resize-handle:focus-visible {
		outline: none;
	}

	.hover-at {
		min-height: 16px;
		font-size: 13px;
		letter-spacing: 0.04em;
		color: var(--text);
		font-variant-numeric: tabular-nums;
	}

	.hover-line {
		position: absolute;
		left: 0;
		width: 0;
		border-left: 1px dashed var(--text-subtle);
		pointer-events: none;
		z-index: 2;
		will-change: transform;
	}

	.hover-line.blade {
		border-left: 1px solid var(--accent, var(--green));
		z-index: 4;
	}

	.zoom-row {
		display: flex;
		align-items: center;
		gap: 2px;
	}

	.zoom-label {
		margin-right: auto;
		font-size: 10px;
		letter-spacing: 0.14em;
		text-transform: uppercase;
		color: var(--text-subtle);
		font-variant-numeric: tabular-nums;
	}

	.zoom {
		width: 20px;
		height: 20px;
		padding: 0;
		font-size: 12px;
		letter-spacing: 0;
		background: transparent;
		color: var(--text-subtle);
	}

	.zoom:hover:not(:disabled) {
		filter: none;
		color: var(--text);
		background: var(--surface-hover);
	}

	.zoom-value {
		min-width: 24px;
		font-size: 10px;
		text-align: center;
		color: var(--text-subtle);
		font-variant-numeric: tabular-nums;
	}

	.row-resize-handle {
		position: absolute;
		bottom: -3px;
		left: 0;
		right: 0;
		height: 6px;
		cursor: row-resize;
		z-index: 15;
	}

	.row-resize-handle:hover,
	.row-resize-handle:focus-visible {
		background: var(--green);
		opacity: 0.5;
	}

	.add-track-row {
		height: 32px;
	}

	.empty-lane {
		flex: none;
		background: var(--bg);
		border-bottom: 1px solid var(--border-subtle);
	}

	.add-slot {
		align-items: center;
		justify-content: center;
		border-bottom: 1px solid var(--border-subtle);
	}

	.add-track-btn {
		width: 22px;
		height: 22px;
		padding: 0;
		font-size: 14px;
		letter-spacing: 0;
		background: transparent;
		border: 1px dashed var(--border);
		color: var(--text-subtle);
	}

	.add-track-btn:hover:not(:disabled) {
		filter: none;
		border-color: var(--green);
		color: var(--green);
		background: var(--surface-hover);
	}

	.add-track-btn:disabled {
		opacity: 0.3;
	}

	.master-row {
		border-top: 1px solid var(--border);
	}

	.master-lane {
		position: relative;
		flex: none;
		background: color-mix(in srgb, var(--surface) 45%, var(--bg));
		border-bottom: 1px solid var(--border-subtle);
		cursor: pointer;
	}

	.master-bus-line {
		position: absolute;
		left: 0;
		right: 0;
		top: 50%;
		height: 1px;
		background: var(--border-subtle);
		pointer-events: none;
	}

	.master-head {
		display: flex;
		flex-direction: column;
		justify-content: center;
		gap: 8px;
		flex: none;
		overflow: hidden;
		background: var(--surface);
		border-left: 1px solid var(--border-subtle);
		border-bottom: 1px solid var(--border-subtle);
		padding: 6px 10px;
	}

	.master-head.selected {
		background: var(--surface-hover);
		border-left-color: var(--green);
	}

	.master-top {
		display: flex;
		align-items: center;
		gap: 6px;
		min-width: 0;
	}

	.master-pick {
		display: flex;
		align-items: center;
		justify-content: flex-start;
		gap: 8px;
		flex: 1;
		min-width: 0;
		height: 22px;
		padding: 0 4px 0 0;
		text-align: left;
		text-transform: none;
		letter-spacing: 0.02em;
		overflow: hidden;
		background: transparent;
		color: var(--text-subtle);
	}

	.master-pick:hover:not(:disabled),
	.master-pick[aria-pressed='true'] {
		filter: none;
		background: transparent;
		color: var(--text);
	}

	.master-chip {
		flex: none;
		width: 2px;
		height: 14px;
		background: var(--green);
	}

	.master-name {
		font-size: 12px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.master-kind {
		margin-left: auto;
		flex: none;
		font-size: 9px;
		letter-spacing: 0.14em;
		text-transform: uppercase;
		color: var(--green);
	}

	.master-mix {
		display: flex;
		align-items: center;
		gap: 6px;
	}

	.master-fader {
		flex: 1;
		width: 0;
	}

	.master-meter {
		flex: none;
		width: 36px;
		height: 4px;
		background: var(--surface-hover);
		overflow: hidden;
	}

	.master-meter i {
		display: block;
		height: 100%;
		background: linear-gradient(
			90deg,
			var(--green) 0 60%,
			var(--olive) 60% 85%,
			var(--alert) 85% 100%
		);
		background-size: 36px 100%;
	}

	.empty-space {
		min-height: 120px;
		background: var(--bg);
	}

	.selection-band {
		position: absolute;
		border: 1px solid var(--green);
		background: color-mix(in srgb, var(--green) 18%, transparent);
		pointer-events: none;
		z-index: 4;
		box-sizing: border-box;
	}

	.selection-handle {
		position: absolute;
		top: 0;
		bottom: 0;
		width: 6px;
		padding: 0;
		border: 0;
		background: transparent;
		cursor: ew-resize;
		pointer-events: auto;
		z-index: 5;
	}

	.selection-handle.start {
		left: -3px;
	}

	.selection-handle.end {
		right: -3px;
	}

	.selection-handle:hover,
	.selection-handle:focus-visible {
		filter: none;
		background: var(--green);
		opacity: 0.7;
	}

	.track-drag-seam {
		position: absolute;
		right: 0;
		height: 2px;
		background: var(--green);
		box-shadow: 0 0 6px var(--green);
		z-index: 30;
		pointer-events: none;
	}

	.zoom.auto-toggle {
		width: auto;
		padding: 0 5px;
		font-size: 9px;
		letter-spacing: 0.1em;
	}

	.zoom.auto-toggle.active {
		background: var(--green);
		color: #000000;
		border-color: var(--green);
	}
</style>
