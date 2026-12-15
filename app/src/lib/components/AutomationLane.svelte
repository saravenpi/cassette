<script lang="ts">
	import {
		automationPath,
		automationTargetMatches,
		automationTargetsForTrack,
		findAutomationLane,
		formatAutomationValue
	} from '$lib/automation';
	import { beatsToPx, gridStep, pxToBeats, snapBeats } from '$lib/geometry';
	import { trackColor } from '$lib/palette';
	import { session } from '$lib/session.svelte';
	import type { AutomationPoint, TrackView } from '$lib/wire';

	interface Props {
		track: TrackView;
		index: number;
		width: number;
		height: number;
		interactive: boolean;
	}

	let { track, index, width, height, interactive }: Props = $props();

	let svgEl = $state<SVGSVGElement | null>(null);
	let dragPoint = $state<{ index: number; beat: number; value: number } | null>(null);
	let dragCurve = $state<{ index: number; startY: number; startCurve: number; curve: number } | null>(
		null
	);

	const color = $derived(trackColor(track.colorIndex));
	const catalog = $derived(session.snapshot?.effectCatalog ?? []);
	const options = $derived(automationTargetsForTrack(track, catalog));
	const target = $derived(session.automationTargetFor(index));
	const activeOption = $derived(
		options.find((opt) => automationTargetMatches(opt.target, target)) ?? options[0]
	);
	const selectedLane = $derived(findAutomationLane(track, target));
	const previewLane = $derived(
		selectedLane ??
			(track.automationLanes ?? []).find((l) => l.enabled && l.points.length > 0) ??
			null
	);
	const lane = $derived(interactive ? selectedLane : previewLane);
	const enabled = $derived(lane?.enabled ?? true);

	const points = $derived.by((): AutomationPoint[] => {
		const base = lane?.points ?? [];
		if (dragPoint === null && dragCurve === null) return base;
		const mapped = base.map((pt, i) => {
			if (dragPoint !== null && i === dragPoint.index) {
				return { ...pt, beat: dragPoint.beat, value: dragPoint.value };
			}
			if (dragCurve !== null && i === dragCurve.index) {
				return { ...pt, curve: dragCurve.curve };
			}
			return pt;
		});
		return dragPoint !== null ? mapped.toSorted((a, b) => a.beat - b.beat) : mapped;
	});

	const pad = 6;
	const usableHeight = $derived(Math.max(1, height - pad * 2));
	const paths = $derived(automationPath(points, width, height, session.zoom));
	const readout = $derived(
		dragPoint !== null && activeOption ? formatAutomationValue(activeOption, dragPoint.value) : null
	);

	function pointY(value: number): number {
		return pad + (1 - Math.max(0, Math.min(1, value))) * usableHeight;
	}

	function coordsFromEvent(event: PointerEvent): { beat: number; value: number } | null {
		if (!svgEl) return null;
		const rect = svgEl.getBoundingClientRect();
		const rawBeat = Math.max(0, pxToBeats(event.clientX - rect.left, session.zoom));
		const beat = event.altKey ? rawBeat : snapBeats(rawBeat, gridStep(session.zoom));
		const norm = 1 - (event.clientY - rect.top - pad) / usableHeight;
		return { beat, value: Math.max(0, Math.min(1, norm)) };
	}

	function onLanePointerDown(event: PointerEvent): void {
		if (!interactive || event.button !== 0) return;
		event.stopPropagation();
		const pos = coordsFromEvent(event);
		if (!pos) return;
		if (event.altKey && points.length >= 2) {
			const segIdx = points.findIndex(
				(pt, i) => i + 1 < points.length && pos.beat >= pt.beat && pos.beat <= points[i + 1].beat
			);
			if (segIdx >= 0) {
				dragCurve = {
					index: segIdx,
					startY: event.clientY,
					startCurve: points[segIdx].curve,
					curve: points[segIdx].curve
				};
				svgEl?.setPointerCapture(event.pointerId);
				return;
			}
		}
		session.dispatch({
			setAutomationPoint: { track: index, target, beat: pos.beat, value: pos.value }
		});
	}

	function onPointPointerDown(event: PointerEvent, ptIndex: number): void {
		if (!interactive) return;
		event.stopPropagation();
		if (event.button === 2) {
			event.preventDefault();
			session.dispatch({ deleteAutomationPoint: { track: index, target, index: ptIndex } });
			return;
		}
		if (event.button !== 0) return;
		const pt = points[ptIndex];
		if (!pt) return;
		dragPoint = { index: ptIndex, beat: pt.beat, value: pt.value };
		svgEl?.setPointerCapture(event.pointerId);
	}

	function onPointerMove(event: PointerEvent): void {
		if (dragCurve !== null) {
			const delta = (event.clientY - dragCurve.startY) / 80;
			const curve = Math.max(-1, Math.min(1, dragCurve.startCurve + delta));
			dragCurve = { ...dragCurve, curve };
			return;
		}
		if (dragPoint === null) return;
		const pos = coordsFromEvent(event);
		if (!pos) return;
		dragPoint = { ...dragPoint, beat: pos.beat, value: pos.value };
	}

	function onPointerUp(event: PointerEvent): void {
		if (dragPoint === null && dragCurve === null) return;
		const finishedPoint = dragPoint;
		const finishedCurve = dragCurve;
		dragPoint = null;
		dragCurve = null;
		if (svgEl?.hasPointerCapture(event.pointerId)) {
			svgEl.releasePointerCapture(event.pointerId);
		}
		if (event.type === 'pointercancel') return;
		if (finishedPoint !== null) {
			session.dispatch({
				moveAutomationPoint: {
					track: index,
					target,
					index: finishedPoint.index,
					beat: finishedPoint.beat,
					value: finishedPoint.value
				}
			});
		} else if (finishedCurve !== null) {
			session.dispatch({
				setAutomationSegmentCurve: {
					track: index,
					target,
					index: finishedCurve.index,
					curve: finishedCurve.curve
				}
			});
		}
	}
</script>

{#if interactive || points.length > 0}
	<svg
		bind:this={svgEl}
		class="auto-overlay"
		class:interactive
		class:bypassed={!enabled}
		{width}
		{height}
		style="--auto-color: {color}"
		role="presentation"
		onpointerdown={onLanePointerDown}
		onpointermove={onPointerMove}
		onpointerup={onPointerUp}
		onpointercancel={onPointerUp}
	>
		{#if interactive}
			<rect x="0" y="0" {width} {height} class="auto-scrim" />
			{#each [0.25, 0.5, 0.75] as ref}
				<line x1="0" y1={pointY(ref)} x2={width} y2={pointY(ref)} class="ref-line" />
			{/each}
		{/if}

		{#if paths.area && interactive}
			<path d={paths.area} class="auto-area" />
		{/if}
		{#if paths.line}
			<path d={paths.line} class="auto-line" class:preview={!interactive} />
		{/if}

		{#if interactive}
			{#each points as pt, ptIndex (ptIndex)}
				<circle
					cx={beatsToPx(pt.beat, session.zoom)}
					cy={pointY(pt.value)}
					r={dragPoint?.index === ptIndex ? 5 : 4}
					class="auto-pt"
					class:active={dragPoint?.index === ptIndex}
					role="presentation"
					onpointerdown={(event) => onPointPointerDown(event, ptIndex)}
					ondblclick={(event) => {
						event.stopPropagation();
						session.dispatch({ deleteAutomationPoint: { track: index, target, index: ptIndex } });
					}}
					oncontextmenu={(event) => {
						event.preventDefault();
						event.stopPropagation();
						session.dispatch({ deleteAutomationPoint: { track: index, target, index: ptIndex } });
					}}
				/>
			{/each}
			{#if readout !== null && dragPoint !== null}
				<text x={beatsToPx(dragPoint.beat, session.zoom) + 8} y={Math.max(12, pointY(dragPoint.value) - 6)} class="auto-readout">
					{readout}
				</text>
			{/if}
		{/if}
	</svg>
{/if}

<style>
	.auto-overlay { position: absolute; inset: 0; z-index: 4; pointer-events: none; overflow: visible; }
	.auto-overlay.interactive { pointer-events: auto; cursor: crosshair; }
	.auto-overlay.bypassed { opacity: 0.45; }
	.auto-scrim { fill: color-mix(in srgb, var(--bg) 52%, transparent); }
	.ref-line { stroke: var(--border-subtle); stroke-width: 1; stroke-dasharray: 2 2; pointer-events: none; }
	.auto-area { fill: color-mix(in srgb, var(--auto-color) 14%, transparent); pointer-events: none; }
	.auto-line { fill: none; stroke: var(--auto-color); stroke-width: 1.75; pointer-events: none; }
	.auto-line.preview { stroke-width: 1.25; stroke-dasharray: 3 2; opacity: 0.65; }
	.auto-pt { fill: var(--bg); stroke: var(--auto-color); stroke-width: 1.75; cursor: grab; }
	.auto-pt:hover, .auto-pt.active { fill: var(--auto-color); cursor: grabbing; }
	.auto-readout { fill: var(--text); font-size: 10px; font-family: var(--font-mono); pointer-events: none; }
</style>
