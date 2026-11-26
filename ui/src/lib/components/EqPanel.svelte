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
		gOf,
		nudge,
		pathOf,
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
	// Edits not yet saved: shown (and heard) at once, replaced by the saved curve after the commit.
	let draft = $state<Curve | null>(null);
	let selectedBand = $state<number | null>(null);
	let presetQuery = $state('');
	let nameInput = $state('');
	let confirmDelete = $state(false);
	let preview = $state<PeqPreview | null>(null);
	let previewName = $state('');
	let previewAuto = $state(false);
	// Typed text in a numeric field, keyed by field, until it is committed or abandoned.
	let typing = $state<Record<string, string>>({});
	let fieldError = $state<string | null>(null);

	const selected = $derived(snap?.presets.find((p) => p.id === snap?.selected) ?? null);
	const curve = $derived(draft ?? selected?.working ?? flatCurve());
	const band = $derived(curve.bands.find((b) => b.id === selectedBand) ?? null);
	const recommended = $derived(recommendedPreamp(curve));
	const presets = $derived(
		(snap?.presets ?? []).filter((p) => p.name.toLowerCase().includes(presetQuery.trim().toLowerCase()))
	);
	const editable = $derived(!!snap && !snap.recovery?.includes('newer version'));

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

	let unlisten: (() => void) | undefined;
	onMount(async () => {
		unlisten = await api.onPeqState((s) => (snap = s));
		try {
			snap = await api.getPeqState();
		} catch (e) {
			failure = String(e);
		}
	});
	onDestroy(() => {
		unlisten?.();
		clearTimeout(commitTimer);
		clearTimeout(searchTimer);
	});
	// A reopened panel shows the latest state, whatever Settings did meanwhile.
	$effect(() => {
		if (open) api.getPeqState().then((s) => (snap = s), () => {});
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

	/** The preset edits go to. With none selected, the curve on screen becomes a new one, and the
	 *  EQ is switched on: moving a dot in this panel means wanting to hear it. */
	let creating: Promise<number | null> | null = null;
	function ensurePreset(start: Curve): Promise<number | null> {
		if (selected) return Promise.resolve(selected.id);
		creating ??= (async () => {
			const name = uniqueName(t('dialogs.eq.new_preset'), snap?.presets.map((p) => p.name) ?? []);
			const made = await commit({ kind: 'create', name, curve: start });
			if (made && snap && !snap.enabled) await commit({ kind: 'setEnabled', enabled: true });
			creating = null;
			return made ? (snap?.selected ?? null) : null;
		})();
		return creating;
	}

	// ---- Live edits: heard while the gesture lasts, saved once when it ends. ----

	let auditionWanted = false;
	let auditioning: Promise<void> | null = null;
	// An unsaved curve may be playing: set when an audition goes out, cleared once the stored
	// curve is playing again (saved, or put back).
	let heard = false;
	function audition() {
		auditionWanted = true;
		pump();
	}
	function pump() {
		if (auditioning || !auditionWanted) return;
		auditionWanted = false;
		const id = selected?.id;
		if (!snap || !draft || id == null || !snap.enabled) return;
		const sent = $state.snapshot(draft) as Curve;
		heard = true;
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

	let commitTimer: ReturnType<typeof setTimeout> | undefined;
	/** For the wheel and the keys, which have no "release": save once they pause. */
	function commitSoon() {
		clearTimeout(commitTimer);
		commitTimer = setTimeout(endEdit, 400);
	}

	function edit(next: Curve, soon = false) {
		draft = next;
		notice = null;
		audition();
		if (soon) commitSoon();
	}

	async function endEdit() {
		clearTimeout(commitTimer);
		const next = draft;
		if (!next) return;
		auditionWanted = false;
		if (auditioning) await auditioning;
		const hadPreset = !!selected;
		const id = await ensurePreset(next);
		let saved = false;
		if (id != null && hadPreset && selected && !sameCurve(next, selected.working)) {
			saved = await commit({ kind: 'editCurve', id, curve: next });
		}
		// A new gesture may have started while this one was saving: keep its draft.
		if (dragging || draft !== next) return;
		draft = null;
		// What was not saved must not keep playing. That covers a refused or failed save, and a dot
		// dragged back to where it was, whose last audition may have been a step away from it.
		if (heard && !saved && snap?.selected != null) {
			await api.auditionPeq(snap.selected, null, snap.revision).catch(() => {});
		}
		if (!dragging && draft === null) heard = false;
	}

	function editBand(id: number, patch: Partial<Omit<Band, 'id'>>, soon = false) {
		edit(withBand(curve, id, patch), soon);
	}

	// ---- The graph. ----

	let width = $state(640);
	const H = 300;
	const M = { l: 44, r: 12, t: 10, b: 24 };
	const plotW = $derived(Math.max(100, width - M.l - M.r));
	const plotH = H - M.t - M.b;
	const px = (x: number) => M.l + x * plotW;
	const py = (y: number) => M.t + y * plotH;

	let svg = $state<SVGSVGElement | null>(null);
	let dragging = $state<{ id: number | 'preamp'; pointer: number } | null>(null);

	function fractions(e: PointerEvent | MouseEvent): [number, number] {
		const r = svg!.getBoundingClientRect();
		return [(e.clientX - r.left - M.l) / plotW, (e.clientY - r.top - M.t) / plotH];
	}

	async function startDrag(e: PointerEvent, id: number | 'preamp') {
		if (!editable || e.button !== 0) return;
		e.preventDefault();
		e.stopPropagation();
		(e.currentTarget as Element).setPointerCapture(e.pointerId);
		dragging = { id, pointer: e.pointerId };
		if (id !== 'preamp') selectedBand = id;
		draft = $state.snapshot(curve) as Curve;
		if (!selected) await ensurePreset(draft);
	}

	function moveDrag(e: PointerEvent) {
		if (!dragging || e.pointerId !== dragging.pointer) return;
		const [x, y] = fractions(e);
		if (dragging.id === 'preamp') {
			const g = Math.round(Math.min(LIMITS.preamp[1], Math.max(VIEW.gMin, gOf(y))) * 10) / 10 || 0;
			if (g !== curve.preamp) edit({ ...curve, preamp: g });
			return;
		}
		const to = dragTo(x, y);
		const b = curve.bands.find((b) => b.id === dragging!.id);
		if (b && (b.freq !== to.freq || b.gain !== to.gain)) editBand(b.id, to);
	}

	function stopDrag(e: PointerEvent) {
		if (!dragging || e.pointerId !== dragging.pointer) return;
		dragging = null;
		endEdit();
	}

	function wheel(e: WheelEvent, b: Band) {
		if (!editable) return;
		e.preventDefault();
		selectedBand = b.id;
		const q = wheelQ(b.q, e.deltaY);
		if (q !== b.q) editBand(b.id, { q }, true);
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
		editBand(b.id, patch, true);
	}

	function preampKey(e: KeyboardEvent) {
		if (!editable) return;
		const step = e.shiftKey ? 3 : 0.5;
		const d = e.key === 'ArrowUp' ? step : e.key === 'ArrowDown' ? -step : 0;
		if (!d) return;
		e.preventDefault();
		const g = Math.round(Math.min(LIMITS.preamp[1], Math.max(LIMITS.preamp[0], curve.preamp + d)) * 10) / 10;
		edit({ ...curve, preamp: g }, true);
	}

	async function addAt(e: MouseEvent) {
		if (!editable) return;
		const [x, y] = fractions(e);
		if (x < 0 || x > 1 || y < 0 || y > 1) return;
		const at = dragTo(x, y);
		const made = withBandAt($state.snapshot(curve) as Curve, at.freq, at.gain, LIMITS.bands);
		if (!made) return;
		selectedBand = made.id;
		edit(made.curve);
		await endEdit();
	}

	function addBand() {
		const made = withBandAt($state.snapshot(curve) as Curve, 1000, 0, LIMITS.bands);
		if (!made) return;
		selectedBand = made.id;
		edit(made.curve);
		endEdit();
	}

	function removeBand(id: number) {
		edit(withoutBand(curve, id));
		if (selectedBand === id) selectedBand = null;
		endEdit();
	}

	// What is drawn: each band on its own, faint, and all of them together.
	const total = $derived(pathOf(plot((f) => curveDb(curve, f)), plotW, plotH));
	const singles = $derived(
		curve.bands
			.filter((b) => b.enabled && b.gain !== 0)
			.map((b) => ({ id: b.id, type: b.type, d: pathOf(plot((f) => bandDb(b, f), 120), plotW, plotH) }))
	);
	const dotClass = (type: FilterType) =>
		type === 'PK' ? 'text-sky-600 dark:text-sky-400' : 'text-orange-600 dark:text-orange-400';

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
		if (!sameCurve(next, curve)) {
			edit(next);
			endEdit();
		}
	}
	function fieldKeys(e: KeyboardEvent, commitIt: () => void, key: string) {
		if (e.key === 'Enter') commitIt();
		if (e.key === 'Escape') {
			delete typing[key];
			fieldError = null;
		}
	}

	// ---- Presets. ----

	async function savePreset() {
		const name = nameInput.trim();
		if (!name) return;
		if (selected && name.toLowerCase() === selected.name.toLowerCase()) {
			notice = t('dialogs.eq.saved_auto');
			return;
		}
		const now = $state.snapshot(curve) as Curve;
		const ok = selected
			? await commit({ kind: 'saveAs', from: selected.id, name, curve: now })
			: await commit({ kind: 'create', name, curve: now });
		if (ok) draft = null;
	}

	async function deletePreset() {
		if (!selected) return;
		if (!confirmDelete) {
			confirmDelete = true;
			return;
		}
		confirmDelete = false;
		await commit({ kind: 'delete', id: selected.id });
		draft = null;
		selectedBand = null;
	}

	function resetAll() {
		edit(selected ? zeroed(curve) : flatCurve());
		endEdit();
	}

	async function exportPreset() {
		if (!selected) return;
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
		if (await commit({ kind: 'importAndSelect', token: preview.token, name: previewName })) {
			preview = null;
			draft = null;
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
						{statusLine(snap.status)}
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
					class="block touch-none select-none"
					role="application"
					aria-label={t('dialogs.eq.graph_label')}
					onpointermove={moveDrag}
					onpointerup={stopDrag}
					onpointercancel={stopDrag}
					ondblclick={addAt}
				>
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
					{#each FREQ_TICKS as f (f)}
						<line x1={px(xOf(f))} x2={px(xOf(f))} y1={M.t} y2={M.t + plotH} class="stroke-current text-muted-foreground/15" />
						<text x={px(xOf(f))} y={H - 8} text-anchor="middle" class="fill-muted-foreground text-[10px] tabular-nums">
							{shortHz(f)}
						</text>
					{/each}
					<text x={4} y={M.t + 8} class="fill-muted-foreground text-[9px]">vol</text>

					<g transform="translate({M.l},{M.t})">
						<!-- Each band alone, then the sum. -->
						{#each singles as s (s.id)}
							<path
								d={s.d}
								fill="none"
								class="stroke-current {dotClass(s.type)} {s.id === selectedBand ? 'opacity-70' : 'opacity-30'}"
								stroke-width="1.25"
							/>
						{/each}
						<path d={total} fill="none" class="stroke-current text-sky-500 dark:text-sky-300" stroke-width="2.5" />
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
					/>

					<!-- The dots. -->
					{#each curve.bands as b (b.id)}
						{@const cx = px(xOf(Math.min(VIEW.fMax, Math.max(VIEW.fMin, b.freq))))}
						{@const cy = py(yOf(Math.min(VIEW.gMax, Math.max(VIEW.gMin, b.gain))))}
						<g class={dotClass(b.type)}>
							{#if b.id === selectedBand}
								<text x={cx} y={cy - 12} text-anchor="middle" class="pointer-events-none fill-foreground text-[10px] font-medium tabular-nums">
									{shortHz(b.freq)} · {signedDb(b.gain)} · Q {b.q}
								</text>
							{/if}
							<circle
								{cx}
								{cy}
								r={b.id === selectedBand ? 8 : 7}
								class="cursor-grab stroke-current outline-none {b.id === selectedBand
									? 'fill-current/25'
									: 'fill-background/70'} {b.enabled ? '' : 'opacity-40'} {dragging?.id === b.id
									? 'cursor-grabbing'
									: ''} focus-visible:stroke-[3px]"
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
								onwheel={(e) => wheel(e, b)}
								onkeydown={(e) => dotKey(e, b)}
								onfocus={() => (selectedBand = b.id)}
								ondblclick={(e) => e.stopPropagation()}
							/>
						</g>
					{/each}
				</svg>
			</div>

			<div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
				<span class="tabular-nums">{t('dialogs.eq.vol', { db: signedDb(curve.preamp) })}</span>
				{#if recommended < 0}
					<span class="text-muted-foreground">·</span>
					<span class="text-emerald-700 tabular-nums dark:text-emerald-400">
						{t('dialogs.eq.recommended', { db: signedDb(recommended) })}
					</span>
					{#if curve.preamp > recommended}
						<Button
							size="xs"
							variant="ghost"
							disabled={!editable}
							onclick={() => {
								edit({ ...curve, preamp: recommended });
								endEdit();
							}}>{t('dialogs.eq.use_recommended', { db: signedDb(recommended) })}</Button
						>
					{/if}
				{/if}
				<span class="ms-auto hidden text-muted-foreground sm:inline">{t('dialogs.eq.guide')}</span>
			</div>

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
									onclick={() => {
										editBand(band.id, { type: ty, q: ty === 'PK' ? band.q : band.type === 'PK' ? 0.71 : band.q });
										endEdit();
									}}>{t(`dialogs.eq.type_${ty}`)}</button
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
								onCheckedChange={(on) => {
									editBand(band.id, { enabled: on });
									endEdit();
								}}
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
								oninput={(e) => editBand(band.id, { gain: Number((e.target as HTMLInputElement).value) })}
								onchange={endEdit}
							/>
							<span class="w-16 text-end tabular-nums">{signedDb(band.gain)}</span>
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
								aria-valuetext={String(band.q)}
								oninput={(e) => editBand(band.id, { q: sliderToQ(Number((e.target as HTMLInputElement).value)) })}
								onchange={endEdit}
							/>
							<Input
								class="h-7 w-16 text-xs tabular-nums"
								value={typing.q ?? String(band.q)}
								disabled={!editable}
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
				<Button size="sm" variant="secondary" disabled={busy || !editable || !nameInput.trim()} onclick={savePreset}>
					<HugeiconsIcon icon={FloppyDiskIcon} class="h-4 w-4" />{t('dialogs.eq.save_preset')}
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
							onclick={() => {
								draft = null;
								selectedBand = null;
								commit({ kind: 'select', id: p.id });
							}}>{p.name}</button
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
