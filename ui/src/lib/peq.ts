// Parametric EQ: types mirroring `player::peq` / `src-tauri/src/peq.rs`, and the pure helpers the
// settings section uses. No Svelte or Tauri imports, so `peq.check.ts` can run it under plain Node.

export type FilterType = 'PK' | 'LSC' | 'HSC';
export type Band = {
	id: number;
	enabled: boolean;
	type: FilterType;
	freq: number;
	gain: number;
	q: number;
	source?: string;
};
export type Curve = { preamp: number; bands: Band[] };
export type Imported = {
	curve: Curve;
	fileName: string;
	importedAt: number;
	sourceText: string;
	/** Where it was downloaded from (AutoEQ); absent for a picked file. */
	origin?: string;
};
/** One headphone in AutoEQ's index (`src-tauri/src/autoeq.rs`). `path` is the key to import it. */
export type AutoEqEntry = { name: string; source: string; rig?: string; path: string };
export type PeqPreset = {
	id: number;
	name: string;
	working: Curve;
	imported?: Imported;
	derivedFrom?: number;
};
export type PeqStatus =
	| { kind: 'off' }
	| { kind: 'pending'; preset: string }
	| { kind: 'active'; preset: string }
	| { kind: 'error'; reason: string };
export type Headroom = { peakDb: number; peakHz: number; suggestedPreamp: number | null };
export type PeqSnapshot = {
	version: number;
	enabled: boolean;
	selected: number | null;
	presets: PeqPreset[];
	revision: number;
	nextId: number;
	status: PeqStatus;
	headroom: Headroom | null;
	detail: string | null;
	recovery: string | null;
	/** Unsaved edits of the selected preset from the EQ panel, heard instead of its stored curve. */
	draft?: { id: number; curve: Curve } | null;
};
export type ImportIssue = { line: number; field?: string; message: string };
export type PeqPreview = {
	token: number | null;
	fileName: string;
	curve: Curve | null;
	headroom: Headroom | null;
	issues: ImportIssue[];
};
export type PeqOp =
	| { kind: 'setEnabled'; enabled: boolean }
	| { kind: 'select'; id: number }
	| { kind: 'editCurve'; id: number; curve: Curve }
	| { kind: 'saveAs'; from: number; name: string; curve: Curve }
	| { kind: 'revertToImported'; id: number }
	| { kind: 'rename'; id: number; name: string }
	| { kind: 'delete'; id: number }
	| { kind: 'importAndSelect'; token: number; name: string }
	| { kind: 'create'; name: string; curve: Curve };

/** The same limits the backend enforces (`player::peq`). The UI checks first only to say so
 *  sooner; the backend is the one that refuses. */
export const LIMITS = {
	freq: [1, 100000],
	gain: [-30, 30],
	q: [0.05, 50],
	preamp: [-60, 12],
	bands: 32,
	name: 80
} as const;
export type Field = 'freq' | 'gain' | 'q' | 'preamp';

/** A typed number for `field`, or why it is not one. Plain decimals only: a comma is pointed out
 *  rather than guessed at, and nothing is clamped. */
export function parseField(field: Field, text: string): { value: number } | { error: string } {
	const s = text.trim();
	if (/^[-+]?\d+,\d+$/.test(s)) return { error: `Use a point for decimals: ${s.replace(',', '.')}` };
	if (!/^[-+]?(\d+\.?\d*|\.\d+)$/.test(s)) return { error: 'Not a number' };
	const value = Number(s);
	const [lo, hi] = LIMITS[field];
	if (!Number.isFinite(value) || value < lo || value > hi) return { error: `Between ${lo} and ${hi}` };
	return { value };
}

/** The one-line state: `Off`, `Active: <preset>` or `Error: <reason>`. Pending is still Off,
 *  because nothing has been heard through it yet. */
export function statusLine(s: PeqStatus): string {
	switch (s.kind) {
		case 'off':
			return 'Off';
		case 'pending':
			return 'Off (waiting for audio to confirm)';
		case 'active':
			return `Active: ${s.preset}`;
		case 'error':
			return `Error: ${s.reason}`;
	}
}

export function sameCurve(a: Curve, b: Curve): boolean {
	return JSON.stringify(a) === JSON.stringify(b);
}

/** A new band appended after the others: a neutral 1 kHz peak, so adding one changes nothing. */
export function withNewBand(c: Curve): Curve {
	const id = c.bands.reduce((m, b) => Math.max(m, b.id + 1), 1);
	return { ...c, bands: [...c.bands, { id, enabled: true, type: 'PK', freq: 1000, gain: 0, q: 1 }] };
}

export function withoutBand(c: Curve, id: number): Curve {
	return { ...c, bands: c.bands.filter((b) => b.id !== id) };
}

export function withBand(c: Curve, id: number, patch: Partial<Omit<Band, 'id'>>): Curve {
	return { ...c, bands: c.bands.map((b) => (b.id === id ? { ...b, ...patch } : b)) };
}

/** "HIFIMAN HE400se (oratory1990)", as AutoEQ results are named here and in their imports. */
export function autoEqLabel(e: AutoEqEntry): string {
	return e.rig ? `${e.name} (${e.source}, ${e.rig})` : `${e.name} (${e.source})`;
}

/** `base`, or `base (2)`, `base (3)`... whichever is not in `taken` (any case). */
export function uniqueName(base: string, taken: string[]): string {
	return importName(`${base}.txt`, taken);
}

/** A name for an import: the file name without `.txt`, made unique against `taken`. */
export function importName(fileName: string, taken: string[]): string {
	const base = fileName.replace(/\.txt$/i, '').trim().slice(0, LIMITS.name) || 'Imported preset';
	const lower = new Set(taken.map((n) => n.toLowerCase()));
	if (!lower.has(base.toLowerCase())) return base;
	for (let i = 2; ; i++) {
		const suffix = ` (${i})`;
		const name = base.slice(0, LIMITS.name - suffix.length) + suffix;
		if (!lower.has(name.toLowerCase())) return name;
	}
}

/** A name for a copy of `name`: a count after a space goes up ("Bass 2" to "Bass 3"), anything
 *  else gets " 2" ("FT1" to "FT1 2"), skipping names in `taken` (any case). Four digits or more
 *  read as part of the name, such as a target's year ("Harman 2018" to "Harman 2018 2"). */
export function nextName(name: string, taken: string[]): string {
	const trimmed = name.trim() || 'Preset';
	const m = /^(.*\S)\s+(\d{1,3})$/.exec(trimmed);
	const base = m ? m[1] : trimmed;
	const lower = new Set(taken.map((n) => n.toLowerCase()));
	for (let n = m ? Number(m[2]) + 1 : 2; ; n++) {
		const suffix = ` ${n}`;
		const next = base.slice(0, Math.max(1, LIMITS.name - suffix.length)) + suffix;
		if (!lower.has(next.toLowerCase())) return next;
	}
}

/** "1.9 kHz" / "105 Hz", for the headroom notice. */
export function hz(f: number): string {
	return f >= 1000 ? `${(f / 1000).toFixed(f >= 10000 ? 0 : 1)} kHz` : `${Math.round(f)} Hz`;
}
