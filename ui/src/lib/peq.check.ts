// Run: node --experimental-strip-types ui/src/lib/peq.check.ts
import {
	importName, nextName, parseField, sameCurve, statusLine, withBand, withNewBand, withoutBand, type Curve
} from './peq.ts';

function ok(condition: boolean, message: string) {
	if (!condition) throw new Error(message);
}
const value = (r: ReturnType<typeof parseField>) => ('value' in r ? r.value : NaN);
const error = (r: ReturnType<typeof parseField>) => ('error' in r ? r.error : '');

ok(value(parseField('freq', ' 105 ')) === 105, 'Plain numbers parse');
ok(value(parseField('gain', '-2.3')) === -2.3 && value(parseField('gain', '+.5')) === 0.5, 'Signs and decimals parse');
ok(error(parseField('gain', '1,5')).includes('1.5'), 'A decimal comma is pointed out, not guessed');
for (const bad of ['', 'abc', '1e3', 'NaN', 'Infinity', '0x10', '1.2.3']) {
	ok('error' in parseField('freq', bad), `Rejected: "${bad}"`);
}
ok('error' in parseField('freq', '0') && 'error' in parseField('q', '51'), 'Out of range is refused');
ok('error' in parseField('preamp', '-60.1') && value(parseField('preamp', '-60')) === -60, 'Limits are inclusive');

ok(statusLine({ kind: 'off' }) === 'Off', 'Off');
ok(statusLine({ kind: 'active', preset: 'HE400se' }) === 'Active: HE400se', 'Active names the preset');
ok(statusLine({ kind: 'pending', preset: 'HE400se' }).startsWith('Off'), 'Pending is never shown as Active');
ok(statusLine({ kind: 'error', reason: 'x' }) === 'Error: x', 'Errors carry the reason');

const c: Curve = { preamp: -6, bands: [{ id: 3, enabled: true, type: 'LSC', freq: 105, gain: 5, q: 0.71 }] };
const added = withNewBand(c);
ok(added.bands.length === 2 && added.bands[1].id === 4 && added.bands[1].gain === 0, 'New bands are neutral with fresh ids');
ok(c.bands.length === 1, 'Editing helpers never mutate');
const edited = withBand(added, 3, { gain: 6 });
ok(edited.bands[0].gain === 6 && added.bands[0].gain === 5, 'Band edits copy');
ok(sameCurve(withoutBand(added, 4), c), 'Removing the added band restores the curve');
ok(!sameCurve(edited, added), 'Edits are detected');

ok(importName('HE400se.txt', []) === 'HE400se', 'Import names drop .txt');
ok(importName('HE400se.TXT', ['he400se']) === 'HE400se (2)', 'Import names avoid clashes, ignoring case');
ok(importName('HE400se.txt', ['HE400se', 'HE400se (2)']) === 'HE400se (3)', 'Clashes keep counting');
ok(importName('.txt', []) === 'Imported preset', 'An empty name gets a default');
ok(nextName('FT1', ['FT1']) === 'FT1 2', 'A copy gets " 2"; a number without a space is part of the name');
ok(nextName('Bass Boost 2', ['Bass Boost', 'Bass Boost 2']) === 'Bass Boost 3', 'A trailing number counts up');
ok(nextName('Take 9', ['Take 9', 'take 10']) === 'Take 11', 'Names in use are skipped, ignoring case');
ok(nextName('  Mine  ', []) === 'Mine 2', 'Spaces around the name go');
ok(nextName('Harman 2018', []) === 'Harman 2018 2' && nextName('Mix 999', []) === 'Mix 1000', 'A year is part of the name; counts go up to 999');
ok(nextName('y'.repeat(80), []).length <= 80 && nextName('y'.repeat(80), []).endsWith(' 2'), 'Copies stay within the limit');
ok(importName('x'.repeat(100), ['x'.repeat(80)]).length <= 80, 'Names stay within the limit');

console.log('ok');
