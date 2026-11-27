<script lang="ts">
	// The graphic EQ, from the player bar: the selected preset's curve as dots on a frequency
	// graph. Drag a dot for frequency and gain, scroll on it for Q, double-click to add one; the
	// change is heard while dragging (`audition_peq`, retuned in place by the player) and saved as
	// one `editCurve` when the gesture ends. It is the same engine and preset library as the
	// Parametric EQ section in Settings, so either view shows what the other did.
	import { onDestroy, onMount, tick } from 'svelte';
	import { HugeiconsIcon } from '@hugeicons/svelte';
	import {
		Cancel01Icon,
		Delete02Icon,
		FileExportIcon,
		FileImportIcon,
		FloppyDiskIcon,
		HeadphonesIcon,
		PlusSignIcon,
		RefreshIcon,
		Search01Icon
	} from '@hugeicons/core-free-icons';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Switch } from '$lib/components/ui/switch';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as api from '$lib/api';
	import { t } from '$lib/i18n.svelte';
	import {
		LIMITS,
		importName,
		nextName,
		parseField,
		sameCurve,
		statusLine,
		uniqueName,
		withBand,
		withoutBand,
		type AutoEqEntry,
		type Band,
		type Curve,
		type FilterType,
		type PeqOp,
		type PeqPreview,
		type PeqSnapshot
	} from '$lib/peq';
	import {
		FREQ_TICKS,
		GAIN_TICKS,
		VIEW,
		bandDb,
		curveDb,
		dragTo,
		flatCurve,
		freqGrid,
		gOf,
		longHz,
		nudge,
		pathOf,
		peak,
		plot,
		qToSlider,
		recommendedPreamp,
		shortHz,
		signedDb,
		sliderToQ,
		wheelQ,
		withBandAt,
		xOf,
		yOf,
		zeroed
	} from '$lib/eqgraph';

	let { open = $bindable(false) }: { open: boolean } = $props();

	const TYPES: FilterType[] = ['PK', 'LSC', 'HSC'];

	let snap = $state<PeqSnapshot | null>(null);
	let failure = $state<string | null>(null);
	let notice = $state<string | null>(null);
	let busy = $state(false);
	// The panel's copy of the unsaved edits: ahead of the backend's while an audition is on its
	// way, and kept until they are saved, discarded or dropped elsewhere.
	let local = $state<Curve | null>(null);
	let selectedBand = $state<number | null>(null);
	let hovered = $state<number | null>(null);
	let presetQuery = $state('');
	let nameInput = $state('');
	let confirmDelete = $state(false);
	// A preset chosen while there are unsaved edits: asked about before switching.
	let switchTo = $state<number | null>(null);
	let preview = $state<PeqPreview | null>(null);
	let previewName = $state('');
	let previewAuto = $state(false);
	// Typed text in a numeric field, keyed by field, until it is committed or abandoned.
	let typing = $state<Record<string, string>>({});
	let fieldError = $state<string | null>(null);

	const selected = $derived(snap?.presets.find((p) => p.id === snap?.selected) ?? null);
	// Unsaved edits as the backend holds them: what plays, whether or not this panel made them.
	const unsaved = $derived(snap?.draft && snap.draft.id === snap.selected ? snap.draft.curve : null);
	const curve = $derived(local ?? unsaved ?? selected?.working ?? flatCurve());
	const dirty = $derived(!!selected && !sameCurve(curve, selected.working));
	const band = $derived(curve.bands.find((b) => b.id === selectedBand) ?? null);
	const recommended = $derived(recommendedPreamp(curve));
	const loudest = $derived(peak(curve));
	const presets = $derived(
		(snap?.presets ?? []).filter((p) => p.name.toLowerCase().includes(presetQuery.trim().toLowerCase()))
	);
	const editable = $derived(!!snap && !snap.recovery?.includes('newer version'));
	const newName = $derived(
		nameInput.trim() !== '' && (!selected || nameInput.trim().toLowerCase() !== selected.name.toLowerCase())
	);

	// Keep the name field on the selected preset's name when the selection changes.
	let namedFor: number | null = null;
	$effect(() => {
		const id = selected?.id ?? null;
		if (id !== namedFor) {
			namedFor = id;
			nameInput = selected?.name ?? '';
			confirmDelete = false;
		}
	});

	/** A new state from the backend. The panel's own edits stand while they are being sent;
	 *  otherwise, edits the backend no longer holds (saved, discarded, or dropped by a change in
	 *  Settings) are dropped here too. */
	function took(s: PeqSnapshot) {
		snap = s;
		const sending = !!dragging || !!auditioning || auditionWanted;
		if (!sending && (!s.draft || s.draft.id !== s.selected)) local = null;
	}

	let unlisten: (() => void) | undefined;
	let unlistenSpectrum: (() => void) | undefined;
	onMount(async () => {
		unlistenSpectrum = await api.onSpectrumFrame(spectrumFrame);
		unlisten = await api.onPeqState(took);
		try {
			took(await api.getPeqState());
		} catch (e) {
			failure = String(e);
		}
	});
	onDestroy(() => {
		unlisten?.();
		unlistenSpectrum?.();
		clearTimeout(searchTimer);
	});
	// A reopened panel shows the latest state, whatever Settings did meanwhile.
	$effect(() => {
		if (open) api.getPeqState().then(took, () => {});
	});

	// ---- Changes: one at a time, each against the revision the previous one produced. ----

	let queue = Promise.resolve();
	function commit(op: PeqOp): Promise<boolean> {
		let done = false;
		queue = queue.then(async () => {
			if (!snap) return;
			busy = true;
			try {
				snap = await api.commitPeqChange(op, snap.revision);
				failure = null;
				done = true;
			} catch (e) {
				failure = String(e);
				snap = await api.getPeqState().catch(() => snap);
			} finally {
				busy = false;
			}
		});
		return queue.then(() => done);
	}

	/** The preset edits go to. With none selected, the flat starting layout is saved as a new
	 *  preset first (the baseline edits are compared with), and the EQ is switched on: moving a dot
	 *  in this panel means wanting to hear it. */
	let creating: Promise<number | null> | null = null;
	function ensurePreset(): Promise<number | null> {
		if (selected) return Promise.resolve(selected.id);
		creating ??= (async () => {
			const name = uniqueName(t('dialogs.eq.new_preset'), snap?.presets.map((p) => p.name) ?? []);
			const made = await commit({ kind: 'create', name, curve: flatCurve() });
			if (made && snap && !snap.enabled) await commit({ kind: 'setEnabled', enabled: true });
			creating = null;
			return made ? (snap?.selected ?? null) : null;
		})();
		return creating;
	}

	// ---- Edits: heard at once, kept as unsaved edits until Save or Discard. ----

	let auditionWanted = false;
	let auditioning: Promise<void> | null = null;
	function audition() {
		auditionWanted = true;
		pump();
	}
	function pump() {
		if (auditioning || !auditionWanted) return;
		const id = selected?.id;
		if (!snap || !local || id == null) return; // sent once the preset exists
		auditionWanted = false;
		const sent = $state.snapshot(local) as Curve;
		auditioning = api
			.auditionPeq(id, sent, snap.revision)
			.catch((e) => {
				failure = String(e);
			})
			.finally(() => {
				auditioning = null;
				// Coalesced: whatever moved meanwhile goes out next, at most one call in flight.
				setTimeout(pump, 16);
			});
	}
	/** Until the last edit has reached the backend (or cannot be sent: no preset). */
	async function settle() {
		for (;;) {
			if (auditioning) {
				await auditioning;
				continue;
			}
			if (auditionWanted) {
				pump();
				if (auditioning) continue;
			}
			return;
		}
	}

	function edit(next: Curve) {
		local = next;
		notice = null;
		// Wanted before the preset exists, so a state arriving meanwhile does not drop the edit.
		audition();
		if (!selected) ensurePreset().then(pump);
	}

	function editBand(id: number, patch: Partial<Omit<Band, 'id'>>) {
		edit(withBand(curve, id, patch));
	}

	async function saveChanges() {
		if (!selected) return;
		await settle();
		const now = $state.snapshot(curve) as Curve;
		if (await commit({ kind: 'editCurve', id: selected.id, curve: now })) {
			local = null;
			notice = t('dialogs.eq.saved', { name: selected.name });
		}
	}

	/** Keep the edits as a new preset named after this one ("FT1 2", "Bass 3"), leaving this one as
	 *  it was saved. The new preset becomes the selected one. */
	async function saveAsNew(): Promise<boolean> {
		if (!selected || !snap) return false;
		await settle();
		const name = nextName(selected.name, snap.presets.map((p) => p.name));
		const now = $state.snapshot(curve) as Curve;
		if (await commit({ kind: 'saveAs', from: selected.id, name, curve: now })) {
			local = null;
			notice = t('dialogs.eq.saved', { name });
			return true;
		}
		return false;
	}

	async function discardChanges() {
		const id = selected?.id;
		if (id == null || !snap) return;
		local = null;
		auditionWanted = false;
		await settle();
		try {
			await api.auditionPeq(id, null, snap.revision);
		} catch (e) {
			failure = String(e);
		}
	}

	// ---- The graph. ----

	let width = $state(640);
	const H = 300;
	const M = { l: 44, r: 12, t: 10, b: 24 };
	const plotW = $derived(Math.max(100, width - M.l - M.r));
	const plotH = H - M.t - M.b;
	const px = (x: number) => M.l + x * plotW;
	/** Which frequency ticks get a label: on a narrow panel, the ones that would crowd the last
	 *  label shown go without (their gridlines stay). */
	const tickLabeled = $derived.by(() => {
		let last = -Infinity;
		return FREQ_TICKS.map((f) => {
			const x = xOf(f) * plotW;
			if (x - last < 30) return false;
			last = x;
			return true;
		});
	});
	const py = (y: number) => M.t + y * plotH;
	const inView = (f: number, g: number): [number, number] => [
		xOf(Math.min(VIEW.fMax, Math.max(VIEW.fMin, f))),
		yOf(Math.min(VIEW.gMax, Math.max(VIEW.gMin, g)))
	];
	/** How far a press may move and still be a click (select) rather than a drag (move). */
	const DRAG_FROM_PX = 4;
	/** How close the pointer must be to a dot to show its values and pick it up. */
	const NEAR_PX = 16;

	let svg = $state<SVGSVGElement | null>(null);
	type Drag = {
		id: number | 'preamp';
		pointer: number;
		/** Where the press started, in client pixels. */
		x0: number;
		y0: number;
		/** The press's offset from the dot's centre, in plot fractions, so the dot does not jump. */
		dx: number;
		dy: number;
		/** The values at the press, kept on an axis the pointer has not moved along. */
		f0: number;
		g0: number;
		moved: boolean;
	};
	let dragging = $state<Drag | null>(null);

	function fractions(e: PointerEvent | MouseEvent): [number, number] {
		const r = svg!.getBoundingClientRect();
		return [(e.clientX - r.left - M.l) / plotW, (e.clientY - r.top - M.t) / plotH];
	}

	/** The dot nearest the pointer, within reach. */
	function nearest(e: PointerEvent | MouseEvent): number | null {
		const r = svg!.getBoundingClientRect();
		const mx = e.clientX - r.left;
		const my = e.clientY - r.top;
		let best: number | null = null;
		let reach = NEAR_PX;
		for (const b of curve.bands) {
			const [x, y] = inView(b.freq, b.gain);
			const d = Math.hypot(px(x) - mx, py(y) - my);
			if (d <= reach) {
				best = b.id;
				reach = d;
			}
		}
		return best;
	}

	function startDrag(e: PointerEvent, id: number | 'preamp') {
		if (!editable || e.button !== 0) return;
		e.preventDefault();
		e.stopPropagation();
		svg?.setPointerCapture(e.pointerId);
		const [x, y] = fractions(e);
		const b = id === 'preamp' ? null : curve.bands.find((b) => b.id === id);
		if (id !== 'preamp' && !b) return;
		const [bx, by] = b ? inView(b.freq, b.gain) : [x, inView(VIEW.fMin, curve.preamp)[1]];
		dragging = {
			id,
			pointer: e.pointerId,
			x0: e.clientX,
			y0: e.clientY,
			dx: x - bx,
			dy: y - by,
			f0: b?.freq ?? 0,
			g0: b ? b.gain : curve.preamp,
			moved: false
		};
		if (id !== 'preamp') selectedBand = id;
	}

	function pointerMove(e: PointerEvent) {
		if (!dragging || e.pointerId !== dragging.pointer) {
			if (e.pointerType !== 'touch') hovered = nearest(e);
			return;
		}
		const d = dragging;
		// A click that wobbles a pixel or two only selects.
		if (!d.moved && Math.hypot(e.clientX - d.x0, e.clientY - d.y0) < DRAG_FROM_PX) return;
		d.moved = true;
		const [x, y] = fractions(e);
		// Shift keeps one direction: whichever the pointer has moved along more.
		const lockX = e.shiftKey && Math.abs(e.clientY - d.y0) > Math.abs(e.clientX - d.x0);
		const lockY = e.shiftKey && !lockX;
		const to = dragTo(x - d.dx, y - d.dy);
		if (d.id === 'preamp') {
			const g = Math.round(Math.min(LIMITS.preamp[1], Math.max(VIEW.gMin, gOf(y - d.dy))) * 10) / 10 || 0;
			if (g !== curve.preamp) edit({ ...curve, preamp: g });
			return;
		}
		const freq = lockX || e.clientX === d.x0 ? d.f0 : to.freq;
		const gain = lockY || e.clientY === d.y0 ? d.g0 : to.gain;
		const b = curve.bands.find((b) => b.id === d.id);
		if (b && (b.freq !== freq || b.gain !== gain)) editBand(b.id, { freq, gain });
	}

	function stopDrag(e: PointerEvent) {
		if (!dragging || e.pointerId !== dragging.pointer) return;
		dragging = null;
	}

	/** A press near a dot, not on it, picks it up too. */
	function pressNear(e: PointerEvent) {
		const id = nearest(e);
		if (id != null) startDrag(e, id);
	}

	function wheel(e: WheelEvent, b: Band) {
		if (!editable) return;
		e.preventDefault();
		selectedBand = b.id;
		const q = wheelQ(b.q, e.deltaY);
		if (q !== b.q) editBand(b.id, { q });
	}

	function graphWheel(e: WheelEvent) {
		const b = curve.bands.find((b) => b.id === nearest(e));
		if (b) wheel(e, b);
	}

	function dotKey(e: KeyboardEvent, b: Band) {
		if (!editable) return;
		if (e.key === 'Delete' || e.key === 'Backspace') {
			e.preventDefault();
			removeBand(b.id);
			return;
		}
		const patch = nudge(b, e.key, e.shiftKey);
		if (!patch) return;
		e.preventDefault();
		selectedBand = b.id;
		editBand(b.id, patch);
	}

	function preampKey(e: KeyboardEvent) {
		if (!editable) return;
		const step = e.shiftKey ? 3 : 0.5;
		const d = e.key === 'ArrowUp' ? step : e.key === 'ArrowDown' ? -step : 0;
		if (!d) return;
		e.preventDefault();
		const g = Math.round(Math.min(LIMITS.preamp[1], Math.max(LIMITS.preamp[0], curve.preamp + d)) * 10) / 10;
		edit({ ...curve, preamp: g });
	}

	function addAt(e: MouseEvent) {
		if (!editable || nearest(e) != null) return;
		const [x, y] = fractions(e);
		if (x < 0 || x > 1 || y < 0 || y > 1) return;
		const at = dragTo(x, y);
		const made = withBandAt($state.snapshot(curve) as Curve, at.freq, at.gain, LIMITS.bands);
		if (!made) return;
		selectedBand = made.id;
		edit(made.curve);
	}

	function addBand() {
		const made = withBandAt($state.snapshot(curve) as Curve, 1000, 0, LIMITS.bands);
		if (!made) return;
		selectedBand = made.id;
		edit(made.curve);
	}

	function removeBand(id: number) {
		edit(withoutBand(curve, id));
		if (selectedBand === id) selectedBand = null;
		if (hovered === id) hovered = null;
	}

	// What is drawn: each band on its own, faint, and the total response, preamp included, bold.
	const totalPoints = $derived(plot((f) => curve.preamp + curveDb(curve, f)));
	const total = $derived(pathOf(totalPoints, plotW, plotH));
	const zeroY = $derived(yOf(0) * plotH);
	const totalArea = $derived(`${total}L${plotW.toFixed(1)},${zeroY.toFixed(1)}L0,${zeroY.toFixed(1)}Z`);
	const singles = $derived(
		curve.bands
			.filter((b) => b.enabled && b.gain !== 0)
			.map((b) => ({ id: b.id, type: b.type, d: pathOf(plot((f) => bandDb(b, f), 120), plotW, plotH) }))
	);
	const dotClass = (type: FilterType) =>
		type === 'PK' ? 'text-sky-600 dark:text-sky-400' : 'text-orange-600 dark:text-orange-400';
	/** "Peak · 1.9 kHz · +7.0 dB · Q 1.2" */
	const bandText = (b: Band) =>
		`${t(`dialogs.eq.type_${b.type}`)} · ${longHz(b.freq)} · ${signedDb(b.gain)} · Q ${b.q}${b.enabled ? '' : ` · ${t('dialogs.eq.band_off')}`}`;
	const labelled = $derived(
		curve.bands.filter((b) => b.id === selectedBand || b.id === hovered || b.id === dragging?.id)
	);

	// ---- The spectrum: what is playing, after the EQ, behind the curve (Windows 10 2004+). ----

	const SPECTRUM_POINTS = 240;
	/** The spectrum's own scale, in dBFS (a full-scale sine reads 0): the plot's top and bottom. */
	const SPECTRUM_TOP = 0;
	const SPECTRUM_BOTTOM = -90;
	const SPECTRUM_KEY = 'eq_spectrum';
	const spectrumX = freqGrid(SPECTRUM_POINTS).map(xOf);
	let showSpectrum = $state(readShowSpectrum());
	let spectrumLevels = $state<number[] | null>(null);
	/** Why there is no spectrum, when the system cannot provide one. */
	let spectrumNote = $state<string | null>(null);
	/** The spectrum shows the whole output device, not only Limusic. */
	let spectrumWholeDevice = $state(false);
	let latestLevels: number[] | null = null;
	let spectrumRaf = 0;

	function readShowSpectrum(): boolean {
		try {
			return localStorage.getItem(SPECTRUM_KEY) !== 'off';
		} catch {
			return true;
		}
	}
	function setShowSpectrum(on: boolean) {
		showSpectrum = on;
		try {
			localStorage.setItem(SPECTRUM_KEY, on ? 'on' : 'off');
		} catch {
			// Not remembered; it still applies now.
		}
	}
	/** Frames come at up to 60 a second; draw the latest once per screen frame. */
	function spectrumFrame(frame: api.SpectrumFrame) {
		if (!open || !showSpectrum) return;
		latestLevels = frame.levels;
		spectrumWholeDevice = frame.wholeDevice;
		if (!spectrumRaf)
			spectrumRaf = requestAnimationFrame(() => {
				spectrumRaf = 0;
				spectrumLevels = latestLevels;
			});
	}
	// Running while the panel is open and the spectrum is on; the backend stops on its own if
	// these calls stop coming (the window closed or reloaded).
	$effect(() => {
		if (!open || !showSpectrum) return;
		let stopped = false;
		spectrumNote = null;
		const ask = () =>
			api.spectrumStart(SPECTRUM_POINTS).catch((e) => {
				if (stopped) return;
				spectrumNote = String(e);
				clearInterval(timer);
			});
		const timer = setInterval(ask, 2000);
		ask();
		return () => {
			stopped = true;
			clearInterval(timer);
			api.spectrumStop().catch(() => {});
			cancelAnimationFrame(spectrumRaf);
			spectrumRaf = 0;
			latestLevels = null;
			spectrumLevels = null;
			spectrumWholeDevice = false;
		};
	});
	const spectrumLine = $derived.by(() => {
		const levels = spectrumLevels;
		if (!levels || levels.length !== spectrumX.length) return null;
		const span = SPECTRUM_TOP - SPECTRUM_BOTTOM;
		let d = '';
		for (let i = 0; i < levels.length; i++) {
			const db = levels[i] / 2 - 120;
			const y = Math.min(1, Math.max(0, (SPECTRUM_TOP - db) / span)) * plotH;
			d += `${i ? 'L' : 'M'}${(spectrumX[i] * plotW).toFixed(1)},${y.toFixed(1)}`;
		}
		return d;
	});
	const spectrumArea = $derived(
		spectrumLine && `${spectrumLine}L${plotW.toFixed(1)},${plotH}L0,${plotH}Z`
	);

	// ---- Fields under the graph (typed values may use the backend's full limits). ----

	function typed(key: string, value: string) {
		typing[key] = value;
		fieldError = null;
	}
	function commitTyped(key: string, field: 'freq' | 'gain' | 'q' | 'preamp', apply: (v: number) => Curve) {
		const text = typing[key];
		if (text === undefined) return;
		const r = parseField(field, text);
		if ('error' in r) {
			fieldError = r.error;
			return;
		}
		delete typing[key];
		const next = apply(r.value);
		if (!sameCurve(next, curve)) edit(next);
	}
	function fieldKeys(e: KeyboardEvent, commitIt: () => void, key: string) {
		if (e.key === 'Enter') commitIt();
		if (e.key === 'Escape') {
			delete typing[key];
			fieldError = null;
		}
	}

	// ---- Presets. ----

	/** Save: into the selected preset, or as a new one when a new name was typed. */
	async function savePreset() {
		const name = nameInput.trim();
		if (!name) return;
		if (selected && !newName) {
			if (dirty) await saveChanges();
			return;
		}
		await settle();
		const now = $state.snapshot(curve) as Curve;
		const ok = selected
			? await commit({ kind: 'saveAs', from: selected.id, name, curve: now })
			: await commit({ kind: 'create', name, curve: now });
		if (ok) {
			local = null;
			notice = t('dialogs.eq.saved', { name });
		}
	}

	function choose(id: number) {
		if (id === selected?.id) return;
		if (dirty) {
			switchTo = id;
			return;
		}
		switchPreset(id);
	}

	async function switchPreset(id: number) {
		switchTo = null;
		local = null;
		selectedBand = null;
		hovered = null;
		auditionWanted = false;
		await settle();
		await commit({ kind: 'select', id });
	}

	async function deletePreset() {
		if (!selected) return;
		if (!confirmDelete) {
			confirmDelete = true;
			return;
		}
		confirmDelete = false;
		local = null;
		auditionWanted = false;
		await settle();
		await commit({ kind: 'delete', id: selected.id });
		selectedBand = null;
	}

	function resetAll() {
		edit(selected ? zeroed(curve) : flatCurve());
	}

	async function exportPreset() {
		if (!selected) return;
		await settle();
		try {
			if (await api.exportPeqPreset(selected.id)) notice = t('dialogs.eq.exported', { name: selected.name });
		} catch (e) {
			failure = String(e);
		}
	}

	async function importFile() {
		failure = null;
		try {
			const p = await api.previewPeqImport();
			if (p) showPreview(p, false);
		} catch (e) {
			failure = String(e);
		}
	}

	function showPreview(p: PeqPreview, auto: boolean) {
		preview = p;
		previewAuto = auto;
		previewName = importName(p.fileName, snap?.presets.map((x) => x.name) ?? []);
	}

	async function confirmImport() {
		if (preview?.token == null) return;
		local = null;
		auditionWanted = false;
		await settle();
		if (await commit({ kind: 'importAndSelect', token: preview.token, name: previewName })) {
			preview = null;
			selectedBand = null;
			// From this panel an import is to be heard right away.
			if (snap && !snap.enabled) await commit({ kind: 'setEnabled', enabled: true });
		}
	}

	// ---- AutoEQ. ----

	let aeQuery = $state('');
	let aeResults = $state<AutoEqEntry[] | null>(null);
	let aeBusy = $state(false);
	let aeError = $state<string | null>(null);
	let aeLoading = $state<string | null>(null);
	let searchTimer: ReturnType<typeof setTimeout> | undefined;
	let searchSeq = 0;

	function searchAutoEq(q: string) {
		aeQuery = q;
		clearTimeout(searchTimer);
		if (q.trim().length < 2) {
			aeResults = null;
			aeError = null;
			return;
		}
		searchTimer = setTimeout(async () => {
			const seq = ++searchSeq;
			aeBusy = true;
			try {
				const r = await api.autoEqSearch(q);
				if (seq === searchSeq) {
					aeResults = r;
					aeError = null;
				}
			} catch (e) {
				if (seq === searchSeq) aeError = String(e);
			} finally {
				if (seq === searchSeq) aeBusy = false;
			}
		}, 250);
	}

	async function pickAutoEq(e: AutoEqEntry) {
		aeLoading = e.path;
		aeError = null;
		try {
			showPreview(await api.previewAutoEqImport(e.path), true);
			await tick();
			document.getElementById('eq-preview')?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
		} catch (err) {
			aeError = String(err);
		} finally {
			aeLoading = null;
		}
	}

	const statusClass = $derived(
		snap?.status.kind === 'error'
			? 'text-destructive'
			: snap?.status.kind === 'active'
				? 'text-primary'
				: 'text-muted-foreground'
	);
</script>

<Dialog.Root bind:open>
	<!-- Anchored near the top rather than centred: the panel grows when a dot is selected or results
	     come in, and a centred dialog would move the graph out from under the pointer. -->
	<Dialog.Content class="mt-[4dvh] flex max-h-[92dvh] flex-col gap-0 self-start overflow-hidden p-0 sm:max-w-4xl">
		<div class="flex items-start justify-between gap-4 border-b px-5 pb-3 pt-4">
			<div class="min-w-0">
				<Dialog.Title class="font-heading text-base font-semibold">{t('dialogs.eq.title')}</Dialog.Title>
				<Dialog.Description class="mt-0.5 text-xs italic text-muted-foreground">
					{t('dialogs.eq.tip')}
				</Dialog.Description>
			</div>
			<div class="flex shrink-0 items-center gap-3 pr-8">
				{#if snap}
					<span role="status" class="max-w-56 truncate text-xs font-medium {statusClass}" title={snap.detail ?? ''}>
						{statusLine(snap.status)}{dirty ? ` · ${t('dialogs.eq.unsaved')}` : ''}
					</span>
				{/if}
				<Switch
					aria-label={t('dialogs.eq.enable')}
					checked={snap?.enabled ?? false}
					disabled={!snap || busy || !editable}
					onCheckedChange={(on) => commit({ kind: 'setEnabled', enabled: on })}
				/>
			</div>
		</div>

		<div class="flex flex-col gap-3 overflow-y-auto px-5 py-4">
			{#if snap?.recovery}
				<p class="rounded-lg bg-muted/60 px-3 py-2 text-xs text-muted-foreground">{snap.recovery}</p>
			{/if}
			{#if snap && !snap.enabled && selected}
				<p class="rounded-lg bg-muted/60 px-3 py-2 text-xs text-muted-foreground">{t('dialogs.eq.off_hint')}</p>
			{/if}
			{#if failure}
				<p class="text-xs text-destructive" role="alert">{failure}</p>
			{/if}

			<!-- The graph. -->
			<div class="rounded-xl border bg-muted/30" bind:clientWidth={width}>
				<svg
					bind:this={svg}
					width={width}
					height={H}
					class="block touch-none select-none {hovered != null && !dragging ? 'cursor-grab' : ''} {dragging?.moved
						? 'cursor-grabbing'
						: ''}"
					role="application"
					aria-label={t('dialogs.eq.graph_label')}
					onpointerdown={pressNear}
					onpointermove={pointerMove}
					onpointerup={stopDrag}
					onpointercancel={stopDrag}
					onpointerleave={() => (hovered = null)}
					onwheel={graphWheel}
					ondblclick={addAt}
				>
					<defs>
						<clipPath id="eq-over-zero"><rect x="0" y="-20" width={plotW} height={zeroY + 20} /></clipPath>
						<clipPath id="eq-under-zero"><rect x="0" y={zeroY} width={plotW} height={plotH - zeroY + 20} /></clipPath>
					</defs>
					<!-- Grid and labels. -->
					{#each GAIN_TICKS as g (g)}
						<line
							x1={M.l}
							x2={M.l + plotW}
							y1={py(yOf(g))}
							y2={py(yOf(g))}
							class="stroke-current {g === 0 ? 'text-muted-foreground/50' : 'text-muted-foreground/15'}"
						/>
						<text x={M.l - 8} y={py(yOf(g)) + 3} text-anchor="end" class="fill-muted-foreground text-[10px] tabular-nums">
							{g > 0 ? `+${g}` : g}
						</text>
					{/each}
					{#each FREQ_TICKS as f, i (f)}
						<line x1={px(xOf(f))} x2={px(xOf(f))} y1={M.t} y2={M.t + plotH} class="stroke-current text-muted-foreground/15" />
						{#if tickLabeled[i]}
							<text x={px(xOf(f))} y={H - 8} text-anchor="middle" class="fill-muted-foreground text-[10px] tabular-nums">
								{shortHz(f)}
							</text>
						{/if}
					{/each}
					<text x={4} y={M.t + 8} class="fill-muted-foreground text-[9px]">vol</text>

					<g transform="translate({M.l},{M.t})" class="pointer-events-none">
						<!-- What is playing, after the EQ, on its own dBFS scale. -->
						{#if spectrumArea && spectrumLine}
							<path d={spectrumArea} class="fill-current text-primary opacity-[0.13]" />
							<path d={spectrumLine} fill="none" class="stroke-current text-primary opacity-35" stroke-width="1" />
						{/if}
						<!-- Each band alone, faint. -->
						{#each singles as s (s.id)}
							<path
								d={s.d}
								fill="none"
								class="stroke-current {dotClass(s.type)} {s.id === selectedBand || s.id === hovered
									? 'opacity-70'
									: 'opacity-30'}"
								stroke-width="1.25"
							/>
						{/each}
						<!-- The total, preamp included: what is heard. Above 0 dB it turns red, where loud
						     passages can clip. -->
						<path d={totalArea} class="fill-current text-foreground opacity-[0.06]" />
						<path
							d={total}
							fill="none"
							clip-path="url(#eq-under-zero)"
							class="stroke-current text-foreground"
							stroke-width="2.5"
							stroke-linejoin="round"
						/>
						<path
							d={total}
							fill="none"
							clip-path="url(#eq-over-zero)"
							class="stroke-current text-red-600 dark:text-red-400"
							stroke-width="2.5"
							stroke-linejoin="round"
						/>
					</g>

					<!-- Preamp: a knob in the left gutter on the same dB scale; the green tick is the
					     recommended level. -->
					<line x1={18} x2={18} y1={M.t} y2={M.t + plotH} class="stroke-current text-muted-foreground/40" />
					<line
						x1={11}
						x2={25}
						y1={py(yOf(Math.max(VIEW.gMin, recommended)))}
						y2={py(yOf(Math.max(VIEW.gMin, recommended)))}
						class="stroke-current text-emerald-600 dark:text-emerald-400"
						stroke-width="2"
					/>
					<circle
						cx={18}
						cy={py(yOf(Math.max(VIEW.gMin, Math.min(VIEW.gMax, curve.preamp))))}
						r="6"
						class="cursor-ns-resize fill-background stroke-current text-foreground outline-none focus-visible:text-primary"
						stroke-width="2"
						role="slider"
						tabindex="0"
						aria-label={t('dialogs.eq.preamp')}
						aria-valuemin={LIMITS.preamp[0]}
						aria-valuemax={LIMITS.preamp[1]}
						aria-valuenow={curve.preamp}
						aria-valuetext={signedDb(curve.preamp)}
						onpointerdown={(e) => startDrag(e, 'preamp')}
						onkeydown={preampKey}
					>
						<title>{t('dialogs.eq.preamp')}: {signedDb(curve.preamp)}</title>
					</circle>

					<!-- The dots. -->
					{#each curve.bands as b (b.id)}
						{@const [x, y] = inView(b.freq, b.gain)}
						<g class={dotClass(b.type)}>
							<circle
								cx={px(x)}
								cy={py(y)}
								r={b.id === selectedBand ? 8 : b.id === hovered ? 7.5 : 7}
								class="cursor-grab stroke-current outline-none {b.id === selectedBand
									? 'fill-current/25'
									: 'fill-background/70'} {b.enabled ? '' : 'opacity-40'} focus-visible:stroke-[3px]"
								stroke-width="2"
								role="slider"
								tabindex="0"
								aria-label={t('dialogs.eq.band_label', {
									type: t(`dialogs.eq.type_${b.type}`),
									freq: b.freq,
									gain: signedDb(b.gain),
									q: b.q
								})}
								aria-valuemin={VIEW.gMin}
								aria-valuemax={VIEW.gMax}
								aria-valuenow={b.gain}
								onpointerdown={(e) => startDrag(e, b.id)}
								onkeydown={(e) => dotKey(e, b)}
								onfocus={() => (selectedBand = b.id)}
								ondblclick={(e) => e.stopPropagation()}
							/>
						</g>
					{/each}

					<!-- Values over the selected, hovered or dragged dot, drawn last so no dot covers them. -->
					{#each labelled as b (b.id)}
						{@const [x, y] = inView(b.freq, b.gain)}
						{@const above = py(y) > M.t + 22}
						{@const anchor = px(x) < M.l + 90 ? 'start' : px(x) > M.l + plotW - 90 ? 'end' : 'middle'}
						<text
							x={px(x) + (anchor === 'start' ? -6 : anchor === 'end' ? 6 : 0)}
							y={above ? py(y) - 14 : py(y) + 24}
							text-anchor={anchor}
							class="pointer-events-none fill-foreground stroke-background text-[11px] font-medium tabular-nums [paint-order:stroke]"
							stroke-width="3"
							stroke-linejoin="round"
						>
							{bandText(b)}
						</text>
					{/each}
				</svg>
			</div>

			<div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
				<span class="tabular-nums">{t('dialogs.eq.vol', { db: signedDb(curve.preamp) })}</span>
				<span class="text-muted-foreground">·</span>
				<span class="tabular-nums {loudest.db + curve.preamp > 0 ? 'text-red-600 dark:text-red-400' : 'text-muted-foreground'}">
					{t('dialogs.eq.peak', { db: signedDb(loudest.db + curve.preamp), hz: longHz(loudest.hz) })}
				</span>
				{#if recommended < 0}
					<span class="text-muted-foreground">·</span>
					<span class="text-emerald-700 tabular-nums dark:text-emerald-400">
						{t('dialogs.eq.recommended', { db: signedDb(recommended) })}
					</span>
					{#if curve.preamp > recommended}
						<Button size="xs" variant="ghost" disabled={!editable} onclick={() => edit({ ...curve, preamp: recommended })}
							>{t('dialogs.eq.use_recommended', { db: signedDb(recommended) })}</Button
						>
					{/if}
				{/if}
				<label class="ms-auto flex items-center gap-1.5 text-muted-foreground" title={t('dialogs.eq.spectrum_hint')}>
					<Switch size="sm" checked={showSpectrum} onCheckedChange={setShowSpectrum} />
					{t('dialogs.eq.spectrum')}
				</label>
			</div>
			{#if showSpectrum && spectrumNote}
				<p class="-mt-1.5 text-xs text-muted-foreground">{spectrumNote}</p>
			{:else if showSpectrum && spectrumWholeDevice}
				<p class="-mt-1.5 text-xs text-muted-foreground">{t('dialogs.eq.spectrum_device')}</p>
			{/if}
			<p class="-mt-1.5 hidden text-xs text-muted-foreground sm:block">{t('dialogs.eq.guide')}</p>

			<!-- The selected band. -->
			<div class="rounded-xl border p-3">
				{#if band}
					<div class="flex flex-wrap items-center gap-x-4 gap-y-2">
						<div class="flex rounded-lg bg-muted p-0.5" role="radiogroup" aria-label={t('dialogs.eq.filter_type')}>
							{#each TYPES as ty (ty)}
								<button
									type="button"
									role="radio"
									aria-checked={band.type === ty}
									disabled={!editable}
									class="rounded-md px-2.5 py-1 text-xs font-medium transition-colors {band.type === ty
										? 'bg-background shadow-sm'
										: 'text-muted-foreground hover:text-foreground'}"
									onclick={() =>
										editBand(band.id, { type: ty, q: ty === 'PK' ? band.q : band.type === 'PK' ? 0.71 : band.q })}
									>{t(`dialogs.eq.type_${ty}`)}</button
								>
							{/each}
						</div>
						<label class="flex items-center gap-2 text-xs">
							<span class="text-muted-foreground">{t('dialogs.eq.freq')}</span>
							<Input
								class="h-7 w-20 text-xs tabular-nums"
								value={typing.freq ?? String(band.freq)}
								disabled={!editable}
								oninput={(e) => typed('freq', (e.target as HTMLInputElement).value)}
								onblur={() => commitTyped('freq', 'freq', (v) => withBand(curve, band.id, { freq: v }))}
								onkeydown={(e) =>
									fieldKeys(e, () => commitTyped('freq', 'freq', (v) => withBand(curve, band.id, { freq: v })), 'freq')}
							/>
							<span class="text-muted-foreground">Hz</span>
						</label>
						<div class="ms-auto flex items-center gap-2">
							<Switch
								aria-label={t('dialogs.eq.band_on')}
								checked={band.enabled}
								disabled={!editable}
								onCheckedChange={(on) => editBand(band.id, { enabled: on })}
							/>
							<Button
								size="icon-sm"
								variant="ghost"
								disabled={!editable}
								aria-label={t('dialogs.eq.remove_band')}
								onclick={() => removeBand(band.id)}
							>
								<HugeiconsIcon icon={Delete02Icon} class="h-4 w-4" />
							</Button>
						</div>
					</div>
					<div class="mt-3 grid gap-x-6 gap-y-3 sm:grid-cols-2">
						<label class="flex items-center gap-2 text-xs">
							<span class="text-muted-foreground">{t('dialogs.eq.gain')}</span>
							<input
								type="range"
								class="range min-w-24 flex-1"
								min={VIEW.gMin}
								max={VIEW.gMax}
								step="0.1"
								style="--pct:{((Math.min(VIEW.gMax, Math.max(VIEW.gMin, band.gain)) - VIEW.gMin) / (VIEW.gMax - VIEW.gMin)) * 100}%"
								value={band.gain}
								disabled={!editable}
								aria-label={t('dialogs.eq.gain')}
								oninput={(e) => editBand(band.id, { gain: Number((e.target as HTMLInputElement).value) })}
							/>
							<Input
								class="h-7 w-16 text-xs tabular-nums"
								value={typing.gain ?? String(band.gain)}
								disabled={!editable}
								aria-label={t('dialogs.eq.gain_db')}
								oninput={(e) => typed('gain', (e.target as HTMLInputElement).value)}
								onblur={() => commitTyped('gain', 'gain', (v) => withBand(curve, band.id, { gain: v }))}
								onkeydown={(e) =>
									fieldKeys(e, () => commitTyped('gain', 'gain', (v) => withBand(curve, band.id, { gain: v })), 'gain')}
							/>
							<span class="text-muted-foreground">dB</span>
						</label>
						<label class="flex items-center gap-2 text-xs" title={t('dialogs.eq.q_hint')}>
							<span class="text-muted-foreground">{t('dialogs.eq.q')}</span>
							<input
								type="range"
								class="range min-w-24 flex-1"
								min="0"
								max="1000"
								step="1"
								style="--pct:{qToSlider(band.q) / 10}%"
								value={qToSlider(band.q)}
								disabled={!editable}
								aria-label={t('dialogs.eq.q')}
								aria-valuetext={String(band.q)}
								oninput={(e) => editBand(band.id, { q: sliderToQ(Number((e.target as HTMLInputElement).value)) })}
							/>
							<Input
								class="h-7 w-16 text-xs tabular-nums"
								value={typing.q ?? String(band.q)}
								disabled={!editable}
								aria-label={t('dialogs.eq.q')}
								oninput={(e) => typed('q', (e.target as HTMLInputElement).value)}
								onblur={() => commitTyped('q', 'q', (v) => withBand(curve, band.id, { q: v }))}
								onkeydown={(e) => fieldKeys(e, () => commitTyped('q', 'q', (v) => withBand(curve, band.id, { q: v })), 'q')}
							/>
						</label>
					</div>
					{#if fieldError}<p class="mt-2 text-xs text-destructive">{fieldError}</p>{/if}
				{:else}
					<div class="flex items-center justify-between gap-3 text-xs text-muted-foreground">
						<span>{t('dialogs.eq.no_band')}</span>
						<Button size="sm" variant="ghost" disabled={!editable || curve.bands.length >= LIMITS.bands} onclick={addBand}>
							<HugeiconsIcon icon={PlusSignIcon} class="h-4 w-4" />
							{t('dialogs.eq.add_band')}
						</Button>
					</div>
				{/if}
			</div>

			<!-- Unsaved edits: heard already, kept in the preset only by Save. -->
			{#if dirty && selected}
				<div
					class="flex flex-wrap items-center gap-2 rounded-xl border border-amber-500/50 bg-amber-500/10 px-3 py-2 text-xs"
					role="status"
				>
					<span class="min-w-48 flex-1">
						{switchTo != null
							? t('dialogs.eq.switch_prompt', { name: selected.name })
							: t('dialogs.eq.unsaved_hint', { name: selected.name })}
					</span>
					<div class="flex shrink-0 items-center gap-2">
						{#if switchTo != null}
							<Button
								size="xs"
								disabled={busy}
								onclick={async () => {
									const id = switchTo;
									await saveChanges();
									if (id != null && !dirty) switchPreset(id);
								}}>{t('dialogs.eq.save_and_switch')}</Button
							>
							<Button
								size="xs"
								variant="secondary"
								disabled={busy}
								onclick={async () => {
									const id = switchTo;
									if ((await saveAsNew()) && id != null) switchPreset(id);
								}}>{t('dialogs.eq.save_as_new_and_switch')}</Button
							>
							<Button size="xs" variant="ghost" disabled={busy} onclick={() => switchTo != null && switchPreset(switchTo)}
								>{t('dialogs.eq.discard_and_switch')}</Button
							>
							<Button size="xs" variant="ghost" onclick={() => (switchTo = null)}>{t('dialogs.eq.cancel')}</Button>
						{:else}
							<Button size="xs" disabled={busy || !editable} onclick={saveChanges}>{t('dialogs.eq.save')}</Button>
							<Button size="xs" variant="secondary" disabled={busy || !editable} onclick={saveAsNew}
								>{t('dialogs.eq.save_as_new')}</Button
							>
							<Button size="xs" variant="ghost" disabled={busy || !editable} onclick={discardChanges}
								>{t('dialogs.eq.discard')}</Button
							>
						{/if}
					</div>
				</div>
			{/if}

			<!-- Presets. -->
			<div class="flex flex-wrap items-center gap-2">
				<Input
					class="h-8 min-w-36 max-w-56 flex-1 text-sm"
					maxlength={LIMITS.name}
					placeholder={t('dialogs.eq.preset_name')}
					aria-label={t('dialogs.eq.preset_name')}
					bind:value={nameInput}
					onkeydown={(e) => e.key === 'Enter' && savePreset()}
				/>
				<Button
					size="sm"
					variant="secondary"
					disabled={busy || !editable || !nameInput.trim() || (!newName && !dirty)}
					onclick={savePreset}
				>
					<HugeiconsIcon icon={FloppyDiskIcon} class="h-4 w-4" />{newName && selected
						? t('dialogs.eq.save_as_new')
						: t('dialogs.eq.save')}
				</Button>
				<Button
					size="sm"
					variant={confirmDelete ? 'destructive' : 'ghost'}
					disabled={busy || !editable || !selected}
					onclick={deletePreset}
				>
					<HugeiconsIcon icon={Delete02Icon} class="h-4 w-4" />
					{confirmDelete ? t('dialogs.eq.delete_confirm', { name: selected?.name ?? '' }) : t('dialogs.eq.delete_preset')}
				</Button>
				<Button size="sm" variant="ghost" disabled={busy || !editable} onclick={resetAll}>
					<HugeiconsIcon icon={RefreshIcon} class="h-4 w-4" />{t('dialogs.eq.reset_all')}
				</Button>
				<Button size="sm" variant="ghost" disabled={busy || !selected} onclick={exportPreset}>
					<HugeiconsIcon icon={FileExportIcon} class="h-4 w-4" />{t('dialogs.eq.export')}
				</Button>
				<Button size="sm" variant="ghost" disabled={busy || !editable} onclick={importFile}>
					<HugeiconsIcon icon={FileImportIcon} class="h-4 w-4" />{t('dialogs.eq.import')}
				</Button>
			</div>
			{#if notice}<p class="text-xs text-muted-foreground" role="status">{notice}</p>{/if}

			<div class="flex flex-col gap-2">
				<div class="relative max-w-64">
					<HugeiconsIcon icon={Search01Icon} class="pointer-events-none absolute start-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
					<Input
						class="h-8 ps-8 text-sm"
						placeholder={t('dialogs.eq.search_presets')}
						aria-label={t('dialogs.eq.search_presets')}
						bind:value={presetQuery}
					/>
				</div>
				{#if snap && snap.presets.length === 0}
					<p class="text-xs text-muted-foreground">{t('dialogs.eq.no_presets')}</p>
				{/if}
				<div class="flex max-h-28 flex-wrap gap-1.5 overflow-y-auto">
					{#each presets as p (p.id)}
						<button
							type="button"
							disabled={busy || !editable}
							aria-pressed={p.id === snap?.selected}
							class="rounded-full border px-3 py-1 text-xs transition-colors {p.id === snap?.selected
								? 'border-sky-500 bg-sky-500/15 text-foreground'
								: 'border-sky-500/40 text-sky-700 hover:bg-sky-500/10 dark:text-sky-300'}"
							onclick={() => choose(p.id)}
							>{p.name}{p.id === snap?.selected && dirty ? ' •' : ''}</button
						>
					{/each}
				</div>
			</div>

			<!-- AutoEQ. -->
			<div class="flex flex-col gap-2 rounded-xl border p-3">
				<div class="flex items-center gap-2">
					<HugeiconsIcon icon={HeadphonesIcon} class="h-4 w-4 text-muted-foreground" />
					<p class="text-sm font-medium">{t('dialogs.eq.autoeq')}</p>
				</div>
				<p class="text-xs text-muted-foreground">{t('dialogs.eq.autoeq_hint')}</p>
				<div class="relative max-w-sm">
					<HugeiconsIcon icon={Search01Icon} class="pointer-events-none absolute start-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
					<Input
						class="h-8 ps-8 text-sm"
						placeholder={t('dialogs.eq.autoeq_search')}
						aria-label={t('dialogs.eq.autoeq_search')}
						value={aeQuery}
						disabled={!editable}
						oninput={(e) => searchAutoEq((e.target as HTMLInputElement).value)}
					/>
				</div>
				{#if aeBusy}
					<p class="text-xs text-muted-foreground">{t('dialogs.eq.autoeq_searching')}</p>
				{:else if aeError}
					<p class="text-xs text-destructive" role="alert">{aeError}</p>
				{:else if aeResults && aeResults.length === 0}
					<p class="text-xs text-muted-foreground">{t('dialogs.eq.autoeq_none')}</p>
				{/if}
				{#if aeResults && aeResults.length > 0}
					<ul class="max-h-44 overflow-y-auto rounded-lg border text-sm">
						{#each aeResults as r (r.path)}
							<li>
								<button
									type="button"
									class="flex w-full items-baseline justify-between gap-3 px-3 py-1.5 text-start hover:bg-muted disabled:opacity-50"
									disabled={!!aeLoading || busy}
									onclick={() => pickAutoEq(r)}
								>
									<span class="truncate">{r.name}</span>
									<span class="shrink-0 text-xs text-muted-foreground">
										{aeLoading === r.path ? t('dialogs.eq.autoeq_loading') : r.rig ? `${r.source} · ${r.rig}` : r.source}
									</span>
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			</div>

			{#if preview}
				<div id="eq-preview" class="rounded-xl border bg-muted/40 p-3 text-xs">
					<div class="flex items-start justify-between gap-2">
						<p class="font-medium">{preview.fileName.replace(/\.txt$/i, '')}</p>
						<Button size="icon-sm" variant="ghost" aria-label={t('dialogs.eq.cancel')} onclick={() => (preview = null)}>
							<HugeiconsIcon icon={Cancel01Icon} class="h-4 w-4" />
						</Button>
					</div>
					{#if preview.curve}
						{#if dirty && selected}
							<p class="mt-1 text-amber-700 dark:text-amber-400">
								{t('dialogs.eq.import_discards', { name: selected.name })}
							</p>
						{/if}
						<p class="mt-1 text-muted-foreground">
							{t('dialogs.eq.preview_summary', {
								bands: preview.curve.bands.length,
								on: preview.curve.bands.filter((b) => b.enabled).length,
								preamp: preview.curve.preamp
							})}
						</p>
						<form
							class="mt-2 flex flex-wrap items-center gap-2"
							onsubmit={(e) => {
								e.preventDefault();
								confirmImport();
							}}
						>
							<Input
								class="h-8 min-w-48 max-w-80 flex-1"
								maxlength={LIMITS.name}
								aria-label={t('dialogs.eq.import_as')}
								bind:value={previewName}
							/>
							<Button size="sm" type="submit" disabled={busy || !previewName.trim()}>{t('dialogs.eq.import_confirm')}</Button>
						</form>
					{:else}
						<p class="mt-1 text-destructive">{t('dialogs.eq.import_failed')}</p>
						<ul class="mt-1 max-h-40 list-disc overflow-auto pl-5 text-destructive">
							{#each preview.issues as issue, i (i)}
								<li>{issue.line > 0 ? t('dialogs.eq.line', { line: issue.line }) + ' ' : ''}{issue.message}</li>
							{/each}
						</ul>
					{/if}
					{#if previewAuto}<p class="mt-2 text-[11px] text-muted-foreground">AutoEQ · github.com/jaakkopasanen/AutoEq</p>{/if}
				</div>
			{/if}
		</div>
	</Dialog.Content>
</Dialog.Root>
