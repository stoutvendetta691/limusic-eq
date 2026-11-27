// Run: node --experimental-strip-types ui/src/lib/eqgraph.check.ts
import {
	VIEW, bandDb, curveDb, dragTo, drawGrid, fOf, flatCurve, gOf, longHz, nudge, peak, qToSlider, recommendedPreamp,
	shortHz, sliderToQ, wheelQ, withBandAt, xOf, yOf, zeroed
} from './eqgraph.ts';
import type { Band, Curve } from './peq.ts';

function ok(condition: boolean, message: string) {
	if (!condition) throw new Error(message);
}
const near = (a: number, b: number, tol: number) => Math.abs(a - b) <= tol;
const band = (type: Band['type'], freq: number, gain: number, q: number, id = 1): Band => ({
	id, enabled: true, type, freq, gain, q
});

// Textbook points of the cookbook filters.
ok(near(bandDb(band('PK', 1000, 6, 1.4), 1000), 6, 1e-9), 'A peak has its full gain at Fc');
ok(near(bandDb(band('PK', 1000, -9, 2), 1000), -9, 1e-9), 'Cuts too');
ok(Math.abs(bandDb(band('PK', 1000, 6, 4), 100)) < 0.05, 'A narrow peak leaves far frequencies alone');
ok(near(bandDb(band('LSC', 105, 5.5, 0.71), 105), 2.75, 1e-6), 'A shelf is at half gain at Fc');
ok(near(bandDb(band('LSC', 105, 5.5, 0.71), 5), 5.5, 0.02), 'A low shelf reaches full gain below');
ok(near(bandDb(band('HSC', 10000, 2, 0.71), 23000), 2, 0.05), 'A high shelf reaches full gain above');
ok(bandDb(band('PK', 1000, 0, 1), 1000) === 0, '0 dB is exactly flat');

// The HE400se preset from the test report: with its -9.3 dB preamp the loudest point is
// -0.64 dB at 20 Hz (backend `dsp::headroom`), so the bands alone peak at 8.66 dB there.
const he400se: Curve = {
	preamp: -9.3,
	bands: [
		band('LSC', 30, 3.8, 0.71, 1), band('LSC', 105, 5.5, 0.71, 2), band('PK', 600, 0.4, 1.4, 3),
		band('PK', 950, -2.3, 1.4, 4), band('PK', 1900, 7, 1.2, 5), band('PK', 2950, -1.2, 3.5, 6),
		band('PK', 8000, -1, 6, 7), band('HSC', 10000, 1, 0.71, 8)
	]
};
const p = peak(he400se);
ok(near(p.db + he400se.preamp, -0.64, 0.01) && near(p.hz, 20, 0.5), `HE400se peak matches the backend: ${JSON.stringify(p)}`);
ok(recommendedPreamp(he400se) === -8.7, `Recommended preamp rounds down: ${recommendedPreamp(he400se)}`);
ok(recommendedPreamp({ preamp: 0, bands: [band('PK', 1000, -6, 1)] }) === 0, 'Nothing boosted, nothing recommended');
const off = { ...he400se, bands: he400se.bands.map((b) => ({ ...b, enabled: false })) };
ok(curveDb(off, 1000) === 0, 'Switched-off bands are not drawn into the curve');

// The flat start sounds like no EQ.
const flat = flatCurve();
ok(flat.bands.length === 10 && flat.bands[0].type === 'LSC' && flat.bands[9].type === 'HSC', 'Shelf, 8 peaks, shelf');
ok(new Set(flat.bands.map((b) => b.id)).size === 10, 'Ids are unique');
ok(peak(flat).db === 0 && recommendedPreamp(flat) === 0, 'Flat is flat');
ok(flat.bands.every((b) => b.freq < 22050), 'No band at or above Nyquist for 44.1 kHz');
ok(zeroed(he400se).bands.every((b, i) => b.gain === 0 && b.freq === he400se.bands[i].freq) && zeroed(he400se).preamp === 0, 'Reset keeps positions');

// Scales invert, and drags stay inside the view.
for (const f of [20, 105, 1000, 19999]) ok(near(fOf(xOf(f)), f, 1e-6), `x scale inverts at ${f}`);
for (const g of [-24, -3.5, 0, 12]) ok(near(gOf(yOf(g)), g, 1e-9), `y scale inverts at ${g}`);
// Spaced like Ears: each octave about 1.19 times as wide as the one below (2^0.25), and 1 kHz a
// little over a third of the way across.
const octave = (f: number) => xOf(2 * f) - xOf(f);
ok(near(octave(40) / octave(20), 2 ** 0.25, 1e-9) && near(octave(8000) / octave(4000), 2 ** 0.25, 1e-9), 'Octaves widen by 2^0.25');
ok(near(xOf(1000), 0.359, 0.001), `1 kHz sits where Ears puts it: ${xOf(1000)}`);
ok(fOf(-0.5) >= 0 && fOf(1.2) > VIEW.fMax, 'Off-plot fractions still give a frequency');
const grid = drawGrid(240);
const gaps = grid.slice(1).map((f, i) => ({ dx: xOf(f) - xOf(grid[i]), oct: Math.log2(f / grid[i]) }));
ok(near(grid[0], VIEW.fMin, 1e-9) && near(grid.at(-1)!, VIEW.fMax, 1e-6), 'The drawn curve spans the view');
ok(gaps.every((g) => g.dx > 0 && g.dx <= 1 / 240 + 1e-12 && g.oct <= 10 / 240 + 1e-9), 'Drawn points are dense everywhere');
ok(xOf(VIEW.fMin) === 0 && near(xOf(VIEW.fMax), 1, 1e-12) && yOf(VIEW.gMax) === 0 && yOf(VIEW.gMin) === 1, 'Edges map to edges');
const d = dragTo(-0.3, 1.7);
ok(d.freq === 20 && d.gain === -24, `Drags clamp: ${JSON.stringify(d)}`);
const mid = dragTo(xOf(1234.6), yOf(3.04));
ok(mid.freq === 1235 && mid.gain === 3, `Drags round: ${JSON.stringify(mid)}`);
ok(dragTo(xOf(57.34), 0.5).freq === 57.3 && Object.is(dragTo(0.5, 0.5).gain, 0), 'Low Hz keep a decimal; no -0');

// Q from the wheel, keys and the slider.
ok(wheelQ(1, -100) === 1.12 && wheelQ(1, 100) === 0.89 && wheelQ(1, 0) === 1, 'Wheel up narrows, down widens');
ok(wheelQ(9.5, -1) === 10 && wheelQ(0.1, 1) === 0.1, 'Wheel stays in 0.1 to 10');
const b1 = band('PK', 1000, 0, 1);
ok(nudge(b1, 'ArrowUp', false)?.gain === 0.5 && nudge(b1, 'ArrowDown', true)?.gain === -6, 'Up and down step the gain');
ok(near(nudge(b1, 'ArrowRight', false)?.freq ?? 0, 1059, 0.5) && nudge(b1, 'ArrowLeft', true)?.freq === 707, 'Left and right step the frequency');
ok(nudge(b1, 'PageUp', false)?.q === 1.12 && nudge(b1, 'x', false) === null, 'PageUp narrows; other keys are ignored');
for (const q of [0.1, 0.71, 1, 1.41, 4.5, 10]) ok(near(sliderToQ(qToSlider(q)), q, q * 0.006), `Q slider round-trips ${q}`);

// Adding a band.
const added = withBandAt(flat, 3000, 4, 32);
ok(added?.id === 11 && added.curve.bands.length === 11 && flat.bands.length === 10, 'New band gets a fresh id; nothing mutated');
ok(withBandAt(flat, 3000, 4, 10) === null, 'No band past the limit');

ok(shortHz(20) === '20' && shortHz(57.34) === '57.3' && shortHz(1250) === '1.3k' && shortHz(16000) === '16k', 'Short labels');
ok(longHz(1900) === '1.9 kHz' && longHz(2950) === '2.95 kHz' && longHz(16000) === '16 kHz' && longHz(105) === '105 Hz' && longHz(57.34) === '57.3 Hz', 'Long labels');
console.log('ok');
