export const UTIL_W = 196;
export const UTIL_H = 104;
export const UTIL_CX = UTIL_W / 2;
export const UTIL_CY = UTIL_H - 14;
export const UTIL_R = 72;

export interface UtilityFieldState {
	gainDb: number;
	width: number;
	balance: number;
	mode: number;
	monoOn: boolean;
	bassMonoOn: boolean;
	bassFreq: number;
	level: number;
}

export interface UtilityFieldGeometry {
	lobePath: string;
	isBeam: boolean;
	bassLine: { x2: number; y2: number } | null;
}

export function buildUtilityField(state: UtilityFieldState): UtilityFieldGeometry {
	const spread = state.monoOn ? 0 : state.mode === 2 || state.mode === 3 ? 0.06 : Math.min(1, state.width * 0.5);
	const centerAngle =
		state.mode === 2 ? -Math.PI * 0.25 : state.mode === 3 ? Math.PI * 0.25 : state.balance * Math.PI * 0.25;
	const r = UTIL_R * Math.max(0.28, Math.min(1, 0.52 + state.gainDb / 48 + state.level * 0.38));
	const isBeam = state.monoOn || spread < 0.02;
	let lobePath: string;
	if (isBeam) {
		const x = UTIL_CX + Math.sin(centerAngle) * r;
		const y = UTIL_CY - Math.cos(centerAngle) * r;
		lobePath = `M ${UTIL_CX.toFixed(1)} ${UTIL_CY.toFixed(1)} L ${x.toFixed(1)} ${y.toFixed(1)}`;
	} else {
		const half = spread * Math.PI * 0.38;
		const a1 = Math.max(-Math.PI * 0.46, centerAngle - half);
		const a2 = Math.min(Math.PI * 0.46, centerAngle + half);
		const x1 = UTIL_CX + Math.sin(a1) * r;
		const y1 = UTIL_CY - Math.cos(a1) * r;
		const x2 = UTIL_CX + Math.sin(a2) * r;
		const y2 = UTIL_CY - Math.cos(a2) * r;
		const cx = UTIL_CX + Math.sin(centerAngle) * (r * 1.12);
		const cy = UTIL_CY - Math.cos(centerAngle) * (r * 1.12);
		lobePath = `M ${UTIL_CX.toFixed(1)} ${UTIL_CY.toFixed(1)} L ${x1.toFixed(1)} ${y1.toFixed(1)} Q ${cx.toFixed(1)} ${cy.toFixed(1)} ${x2.toFixed(1)} ${y2.toFixed(1)} Z`;
	}
	const bassR = UTIL_R * (0.28 + ((state.bassFreq - 50) / 450) * 0.32);
	const bassLine =
		state.bassMonoOn && !state.monoOn
			? { x2: UTIL_CX + Math.sin(centerAngle) * bassR, y2: UTIL_CY - Math.cos(centerAngle) * bassR }
			: null;
	return { lobePath, isBeam, bassLine };
}

export function estimateCorrelation(
	monoOn: boolean,
	width: number,
	mode: number,
	phaseMismatch: boolean,
	masterCorr: number | undefined
): number {
	if (monoOn || width <= 0.01) return 1;
	if (phaseMismatch) return -1;
	if (mode === 2 || mode === 3) return 0;
	if (masterCorr !== undefined) return masterCorr;
	return Math.max(-1, Math.min(1, 1 - (width - 1) * 0.45));
}
