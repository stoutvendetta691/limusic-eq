// The EQ panel's graph: the RBJ cookbook response of each band (the same formulas as
// `player::peq::dsp`, so what is drawn is what FFmpeg plays), the plot's scales, the flat starting
// layout, and how a drag, a wheel step or a key press turns into a value. No Svelte or Tauri
// imports, so `eqgraph.check.ts` runs it under plain Node.
import type { Band, Curve, FilterType } from './peq.ts';

/** What the graph shows and where dragging stops. Typed values may go further (see `LIMITS`). */
export const VIEW = { fMin: 20, fMax: 20000, gMin: -24, gMax: 24 } as const;
/** Q a wheel or slider can reach; typed values may go to the backend's 0.05 to 50. */
export const Q_DRAG = [0.1, 10] as const;
/** The rate the drawn curve is computed at, as the backend's headroom estimate is. */
export const DRAW_RATE = 48000;

/** |H(f)| in dB of one band at `rate`, from the RBJ Audio EQ Cookbook. */
export function bandDb(b: Pick<Band, 'type' | 'freq' | 'gain' | 'q'>, f: number, rate = DRAW_RATE): number {
	if (b.gain === 0) return 0;
	const A = 10 ** (b.gain / 40);
	const w0 = (2 * Math.PI * b.freq) / rate;
	const cos = Math.cos(w0);
	const alpha = Math.sin(w0) / (2 * b.q);
	const s = 2 * Math.sqrt(A) * alpha;
	let num: [number, number, number];
	let den: [number, number, number];
	if (b.type === 'PK') {
		num = [1 + alpha * A, -2 * cos, 1 - alpha * A];
		den = [1 + alpha / A, -2 * cos, 1 - alpha / A];
	} else if (b.type === 'LSC') {
		num = [A * (A + 1 - (A - 1) * cos + s), 2 * A * (A - 1 - (A + 1) * cos), A * (A + 1 - (A - 1) * cos - s)];
		den = [A + 1 + (A - 1) * cos + s, -2 * (A - 1 + (A + 1) * cos), A + 1 + (A - 1) * cos - s];
	} else {
		num = [A * (A + 1 + (A - 1) * cos + s), -2 * A * (A - 1 + (A + 1) * cos), A * (A + 1 + (A - 1) * cos - s)];
		den = [A + 1 - (A - 1) * cos + s, 2 * (A - 1 - (A + 1) * cos), A + 1 - (A - 1) * cos - s];
	}
	const w = (2 * Math.PI * f) / rate;
	const mag = (c: number[]) => Math.hypot(c[0] + c[1] * Math.cos(w) + c[2] * Math.cos(2 * w), c[1] * Math.sin(w) + c[2] * Math.sin(2 * w));
	return 20 * Math.log10(mag(num) / mag(den));
}

/** The bands' combined response in dB at `f`, without the preamp (the graph shows that apart). */
export function curveDb(c: Curve, f: number, rate = DRAW_RATE): number {
	return c.bands.reduce((sum, b) => (b.enabled ? sum + bandDb(b, f, rate) : sum), 0);
}

/** Log-spaced frequencies across the view, for drawing and for the peak search. */
export function freqGrid(points = 240): number[] {
	const span = Math.log(VIEW.fMax / VIEW.fMin);
	return Array.from({ length: points + 1 }, (_, i) => VIEW.fMin * Math.exp((span * i) / points));
}

/** The highest point of the bands' curve, 20 Hz to 20 kHz. */
export function peak(c: Curve): { db: number; hz: number } {
	let best: { db: number; hz: number } = { db: -Infinity, hz: VIEW.fMin };
	for (const f of freqGrid(800)) {
		const db = curveDb(c, f);
		if (db > best.db) best = { db, hz: f };
	}
	return best;
}

/** The preamp that keeps the loudest point of the curve at 0 dB, rounded down to 0.1 dB; 0 when
 *  nothing boosts. A suggestion only: nothing applies it unless the user asks. */
export function recommendedPreamp(c: Curve): number {
	const p = peak(c).db;
	return p > 0.1 ? Math.floor(-p * 10) / 10 : 0;
}

// ---- Scales. x and y are fractions of the plot, 0 to 1, left to right and top to bottom. ----

// Frequency runs on a fourth-root scale, as the Ears extension draws it (its gridlines fit
// x = a + b * f^0.25 to half a pixel): each octave gets about 19% more room than the one below, so
// the mids and treble, where most corrections are, get more width than on a log scale and the
// lowest octaves less. Unlike Ears, 20 Hz is the left edge rather than 0 Hz.
const POW = 0.25;
const P_MIN = VIEW.fMin ** POW;
const P_SPAN = VIEW.fMax ** POW - P_MIN;
export const xOf = (f: number) => (Math.max(0, f) ** POW - P_MIN) / P_SPAN;
export const fOf = (x: number) => Math.max(0, P_MIN + x * P_SPAN) ** (1 / POW);
export const yOf = (g: number) => (VIEW.gMax - g) / (VIEW.gMax - VIEW.gMin);
export const gOf = (y: number) => VIEW.gMax - y * (VIEW.gMax - VIEW.gMin);

export const FREQ_TICKS = [20, 50, 100, 200, 500, 1000, 2000, 3000, 5000, 7000, 10000, 15000, 20000];
export const GAIN_TICKS = [24, 18, 12, 6, 0, -6, -12, -18, -24];

/** "1.2k", "20k", "105": short labels for the axis and the dots. */
export function shortHz(f: number): string {
	if (f >= 1000) {
		const k = f / 1000;
		return `${k >= 10 ? Math.round(k) : Math.round(k * 10) / 10}k`;
	}
	return f >= 100 ? String(Math.round(f)) : String(Math.round(f * 10) / 10);
}

export const signedDb = (g: number) => `${g > 0 ? '+' : ''}${g.toFixed(1)} dB`;

/** "1.9 kHz", "2.95 kHz", "16 kHz", "105 Hz", "57.3 Hz": exact enough to read a value off. */
export function longHz(f: number): string {
	if (f >= 1000) return `${Math.round(f / 10) / 100} kHz`;
	return `${f >= 100 ? Math.round(f) : Math.round(f * 10) / 10} Hz`;
}

// ---- Values from gestures, rounded to what a person can tell apart. ----

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Hz to 1 Hz from 100 Hz up, 0.1 Hz below; dB to 0.1; Q to 0.01. */
export const roundFreq = (f: number) => (f >= 100 ? Math.round(f) : Math.round(f * 10) / 10);
export const roundGain = (g: number) => Math.round(g * 10) / 10 || 0;
export const roundQ = (q: number) => Math.max(0.05, Math.round(q * 100) / 100);

/** Where a dot dragged to plot fraction (x, y) lands. */
export function dragTo(x: number, y: number): { freq: number; gain: number } {
	return {
		freq: roundFreq(clamp(fOf(clamp(x, 0, 1)), VIEW.fMin, VIEW.fMax)),
		gain: roundGain(clamp(gOf(clamp(y, 0, 1)), VIEW.gMin, VIEW.gMax))
	};
}

/** One wheel notch on a dot: up narrows (higher Q), down widens, about 12% a notch. */
export function wheelQ(q: number, deltaY: number): number {
	const steps = deltaY === 0 ? 0 : -Math.sign(deltaY);
	return roundQ(clamp(q * 1.12 ** steps, Q_DRAG[0], Q_DRAG[1]));
}

/** Arrow keys on a focused dot: left/right a twelfth of an octave, up/down 0.5 dB (shift: 6 and
 *  a half-octave), PageUp/PageDown Q. Null for a key it does not use. */
export function nudge(b: Band, key: string, shift: boolean): Partial<Band> | null {
	const oct = shift ? 0.5 : 1 / 12;
	const db = shift ? 6 : 0.5;
	switch (key) {
		case 'ArrowRight':
			return { freq: roundFreq(clamp(b.freq * 2 ** oct, VIEW.fMin, VIEW.fMax)) };
		case 'ArrowLeft':
			return { freq: roundFreq(clamp(b.freq / 2 ** oct, VIEW.fMin, VIEW.fMax)) };
		case 'ArrowUp':
			return { gain: roundGain(clamp(b.gain + db, VIEW.gMin, VIEW.gMax)) };
		case 'ArrowDown':
			return { gain: roundGain(clamp(b.gain - db, VIEW.gMin, VIEW.gMax)) };
		case 'PageUp':
			return { q: wheelQ(b.q, -1) };
		case 'PageDown':
			return { q: wheelQ(b.q, 1) };
		default:
			return null;
	}
}

/** The Q slider runs on a log scale so 0.1 to 10 gets equal room per decade. */
export const qToSlider = (q: number) => Math.round((Math.log10(clamp(q, Q_DRAG[0], Q_DRAG[1])) + 1) * 500);
export const sliderToQ = (v: number) => roundQ(10 ** (v / 500 - 1));

/** The starting layout: a low shelf, eight peaks an octave apart, a high shelf, all at 0 dB, so
 *  it sounds exactly like no EQ until a dot is moved. */
export function flatCurve(): Curve {
	const band = (id: number, type: FilterType, freq: number): Band => ({
		id,
		enabled: true,
		type,
		freq,
		gain: 0,
		q: type === 'PK' ? 1 : 0.71
	});
	return {
		preamp: 0,
		bands: [
			band(1, 'LSC', 30),
			...[60, 125, 250, 500, 1000, 2000, 4000, 8000].map((f, i) => band(i + 2, 'PK', f)),
			band(10, 'HSC', 16000)
		]
	};
}

/** Every band back to 0 dB, keeping where they are; the preamp back to 0. */
export function zeroed(c: Curve): Curve {
	return { preamp: 0, bands: c.bands.map((b) => ({ ...b, gain: 0 })) };
}

/** A new peak where the user double-clicked, if there is room for one. */
export function withBandAt(c: Curve, freq: number, gain: number, max: number): { curve: Curve; id: number } | null {
	if (c.bands.length >= max) return null;
	const id = c.bands.reduce((m, b) => Math.max(m, b.id + 1), 1);
	return { curve: { ...c, bands: [...c.bands, { id, enabled: true, type: 'PK', freq, gain, q: 1 }] }, id };
}

/** SVG path through (x, y) fractions scaled to `w` by `h`. */
export function pathOf(points: [number, number][], w: number, h: number): string {
	return points.map(([x, y], i) => `${i ? 'L' : 'M'}${(x * w).toFixed(1)},${(y * h).toFixed(1)}`).join('');
}

/** Frequencies for drawing: log-spaced and evenly spaced on the plot, merged, so neither the
 *  narrow bass octaves nor the wide treble ones are drawn with too few points. */
export function drawGrid(points = 240): number[] {
	const even = Array.from({ length: points + 1 }, (_, i) => fOf(i / points));
	return [...freqGrid(points), ...even.slice(1, -1)].sort((a, b) => a - b);
}

/** A curve for drawing: `db(f)` across the view, y clamped a little past the plot's edges. */
export function plot(db: (f: number) => number, points = 240): [number, number][] {
	return drawGrid(points).map((f) => [xOf(f), clamp(yOf(db(f)), -0.02, 1.02)]);
}
