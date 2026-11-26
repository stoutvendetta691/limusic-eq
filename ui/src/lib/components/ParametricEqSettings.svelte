<script lang="ts">
	// Parametric EQ section of Playback settings. The backend owns the truth: every change is sent
	// as one operation with the revision this view last saw, and the view shows whatever comes back
	// (or the `peq-state` event another window caused). Nothing reaches the engine until a field
	// is committed (Enter or leaving it) and parses; nothing is ever clamped.
	import { onDestroy, onMount } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Switch } from '$lib/components/ui/switch';
	import * as api from '$lib/api';
	import { t } from '$lib/i18n.svelte';
	import {
		LIMITS, hz, importName, parseField, sameCurve, statusLine, withBand, withNewBand, withoutBand,
		type Band, type Curve, type Field, type FilterType, type PeqOp, type PeqPreview, type PeqSnapshot
	} from '$lib/peq';

	let snap = $state<PeqSnapshot | null>(null);
	let failure = $state<string | null>(null);
	let busy = $state(false);
	let preview = $state<PeqPreview | null>(null);
	let previewName = $state('');
	let saveAsName = $state<string | null>(null);
	// Text being typed into a numeric field, keyed `${bandId}:${field}` (or `preamp`), plus its
	// validation message. Cleared once the value is committed or abandoned.
	let typing = $state<Record<string, string>>({});
	let fieldErrors = $state<Record<string, string>>({});

	const selected = $derived(snap?.presets.find((p) => p.id === snap?.selected) ?? null);
	const curve = $derived(selected?.working ?? null);
	const revertable = $derived(!!selected?.imported && !sameCurve(selected.imported.curve, selected.working));
	const TYPES: FilterType[] = ['PK', 'LSC', 'HSC'];

	let unlisten: (() => void) | undefined;
	onMount(async () => {
		unlisten = await api.onPeqState((s) => (snap = s));
		try {
			snap = await api.getPeqState();
		} catch (e) {
			failure = String(e);
		}
	});
	onDestroy(() => unlisten?.());

	// One change at a time, each against the revision the previous one produced.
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
				// The backend may have moved on (another window, a refused change): resync.
				snap = await api.getPeqState().catch(() => snap);
			} finally {
				busy = false;
			}
		});
		return queue.then(() => done);
	}

	function editCurve(next: Curve) {
		if (selected) commit({ kind: 'editCurve', id: selected.id, curve: next });
	}

	function key(id: number | 'preamp', field: Field) {
		return id === 'preamp' ? 'preamp' : `${id}:${field}`;
	}

	function shown(id: number | 'preamp', field: Field, value: number) {
		return typing[key(id, field)] ?? String(value);
	}

	function type(id: number | 'preamp', field: Field, text: string) {
		typing[key(id, field)] = text;
		delete fieldErrors[key(id, field)];
	}

	function commitField(id: number | 'preamp', field: Field) {
		const k = key(id, field);
		const text = typing[k];
		if (text === undefined || !curve) return;
		const r = parseField(field, text);
		if ('error' in r) {
			fieldErrors[k] = r.error;
			return;
		}
		delete typing[k];
		const next = id === 'preamp' ? { ...curve, preamp: r.value } : withBand(curve, id, { [field]: r.value });
		if (!sameCurve(next, curve)) editCurve(next);
	}

	function keydown(e: KeyboardEvent, id: number | 'preamp', field: Field) {
		if (e.key === 'Enter') commitField(id, field);
		if (e.key === 'Escape') {
			delete typing[key(id, field)];
			delete fieldErrors[key(id, field)];
		}
	}

	async function startImport() {
		failure = null;
		try {
			const p = await api.previewPeqImport();
			if (!p) return;
			preview = p;
			previewName = importName(p.fileName, snap?.presets.map((x) => x.name) ?? []);
		} catch (e) {
			failure = String(e);
		}
	}

	async function confirmImport() {
		if (preview?.token == null) return;
		if (await commit({ kind: 'importAndSelect', token: preview.token, name: previewName })) preview = null;
	}

	async function saveAs() {
		if (!selected || !curve || saveAsName === null) return;
		if (await commit({ kind: 'saveAs', from: selected.id, name: saveAsName, curve })) saveAsName = null;
	}

	const rowField = (b: Band, field: 'freq' | 'gain' | 'q') => b[field];
</script>

<div id="settings-peq" class="flex flex-col gap-3 p-4">
	<div class="flex items-start justify-between gap-4">
		<div class="min-w-0">
			<p class="text-sm font-medium">{t('settings.peq.title')}</p>
			<p class="mt-0.5 text-xs text-muted-foreground">{t('settings.peq.hint')}</p>
		</div>
		<Switch
			aria-label={t('settings.peq.enable')}
			checked={snap?.enabled ?? false}
			disabled={!snap || busy}
			onCheckedChange={(on) => commit({ kind: 'setEnabled', enabled: on })}
		/>
	</div>

	{#if snap}
		<p
			role="status"
			class="text-xs font-medium {snap.status.kind === 'error'
				? 'text-destructive'
				: snap.status.kind === 'active'
					? 'text-primary'
					: 'text-muted-foreground'}"
		>
			{statusLine(snap.status)}
			{#if snap.detail}<span class="font-normal text-muted-foreground"> · {snap.detail}</span>{/if}
		</p>
		{#if snap.recovery}
			<p class="rounded-lg bg-muted/60 px-3 py-2 text-xs text-muted-foreground">{snap.recovery}</p>
		{/if}
		{#if snap.draft && snap.draft.id === snap.selected}
			<p class="rounded-lg border border-amber-500/50 bg-amber-500/10 px-3 py-2 text-xs">{t('settings.peq.unsaved_panel')}</p>
		{/if}
	{/if}
	{#if failure}
		<p class="text-xs text-destructive" role="alert">{failure}</p>
	{/if}

	<div class="flex flex-wrap items-center gap-2">
		<label class="sr-only" for="peq-preset">{t('settings.peq.preset')}</label>
		<select
			id="peq-preset"
			class="h-8 min-w-40 max-w-64 truncate rounded-md border bg-background px-2 text-sm"
			disabled={!snap || busy || snap.presets.length === 0}
			value={snap?.selected ?? ''}
			onchange={(e) => commit({ kind: 'select', id: Number((e.target as HTMLSelectElement).value) })}
		>
			{#if !selected}<option value="" disabled>{t('settings.peq.no_preset')}</option>{/if}
			{#each snap?.presets ?? [] as p (p.id)}
				<option value={p.id}>{p.name}</option>
			{/each}
		</select>
		<Button size="sm" variant="secondary" disabled={!snap || busy} onclick={startImport}>
			{t('settings.peq.import')}
		</Button>
		{#if selected}
			<Button size="sm" variant="ghost" disabled={busy} onclick={() => (saveAsName = `${selected.name} (edited)`)}>
				{t('settings.peq.save_as')}
			</Button>
			<Button
				size="sm"
				variant="ghost"
				disabled={busy || !revertable}
				title={selected.imported ? '' : t('settings.peq.not_imported')}
				onclick={() => commit({ kind: 'revertToImported', id: selected.id })}
			>
				{t('settings.peq.revert')}
			</Button>
			<Button size="sm" variant="ghost" disabled={busy} onclick={() => commit({ kind: 'delete', id: selected.id })}>
				{t('settings.peq.delete')}
			</Button>
		{/if}
	</div>

	{#if saveAsName !== null}
		<form
			class="flex items-center gap-2"
			onsubmit={(e) => {
				e.preventDefault();
				saveAs();
			}}
		>
			<Input
				class="h-8 max-w-72"
				maxlength={LIMITS.name}
				aria-label={t('settings.peq.new_name')}
				bind:value={saveAsName}
			/>
			<Button size="sm" type="submit" disabled={busy || !saveAsName.trim()}>{t('settings.peq.save')}</Button>
			<Button size="sm" variant="ghost" type="button" onclick={() => (saveAsName = null)}>
				{t('settings.peq.cancel')}
			</Button>
		</form>
	{/if}

	{#if preview}
		<div class="rounded-lg border bg-muted/40 p-3 text-xs">
			<p class="font-medium">{preview.fileName}</p>
			{#if preview.curve}
				<p class="mt-1 text-muted-foreground">
					{t('settings.peq.preview_summary', {
						bands: preview.curve.bands.length,
						on: preview.curve.bands.filter((b) => b.enabled).length,
						preamp: preview.curve.preamp
					})}
				</p>
				<form
					class="mt-2 flex items-center gap-2"
					onsubmit={(e) => {
						e.preventDefault();
						confirmImport();
					}}
				>
					<Input class="h-8 max-w-72" maxlength={LIMITS.name} aria-label={t('settings.peq.new_name')} bind:value={previewName} />
					<Button size="sm" type="submit" disabled={busy || !previewName.trim()}>{t('settings.peq.import_confirm')}</Button>
					<Button size="sm" variant="ghost" type="button" onclick={() => (preview = null)}>{t('settings.peq.cancel')}</Button>
				</form>
			{:else}
				<p class="mt-1 text-destructive">{t('settings.peq.import_failed')}</p>
				<ul class="mt-1 max-h-40 list-disc overflow-auto pl-5 text-destructive">
					{#each preview.issues as issue, i (i)}
						<li>{issue.line > 0 ? t('settings.peq.line', { line: issue.line }) + ' ' : ''}{issue.message}</li>
					{/each}
				</ul>
				<Button class="mt-2" size="sm" variant="ghost" onclick={() => (preview = null)}>{t('settings.peq.close')}</Button>
			{/if}
		</div>
	{/if}

	{#if curve && selected}
		<div class="flex flex-wrap items-center gap-2 text-sm">
			<label for="peq-preamp" class="text-muted-foreground">{t('settings.peq.preamp')}</label>
			<Input
				id="peq-preamp"
				class="h-8 w-24 tabular-nums"
				inputmode="decimal"
				aria-invalid={!!fieldErrors.preamp}
				value={shown('preamp', 'preamp', curve.preamp)}
				oninput={(e) => type('preamp', 'preamp', (e.target as HTMLInputElement).value)}
				onblur={() => commitField('preamp', 'preamp')}
				onkeydown={(e) => keydown(e, 'preamp', 'preamp')}
			/>
			<span class="text-muted-foreground">dB</span>
			{#if fieldErrors.preamp}<span class="text-xs text-destructive">{fieldErrors.preamp}</span>{/if}
		</div>

		{#if snap?.headroom?.suggestedPreamp != null}
			{@const h = snap.headroom}
			<p class="flex flex-wrap items-center gap-2 rounded-lg bg-muted/60 px-3 py-2 text-xs text-muted-foreground">
				{t('settings.peq.headroom', {
					peak: `+${h.peakDb.toFixed(1)}`,
					at: hz(h.peakHz),
					preamp: String(h.suggestedPreamp)
				})}
				<Button
					size="sm"
					variant="secondary"
					disabled={busy}
					onclick={() => editCurve({ ...curve, preamp: h.suggestedPreamp ?? curve.preamp })}
				>
					{t('settings.peq.use_preamp', { preamp: String(h.suggestedPreamp) })}
				</Button>
			</p>
		{/if}

		<div class="overflow-x-auto rounded-lg border">
			<table class="w-full text-sm">
				<caption class="sr-only">{t('settings.peq.table_caption', { name: selected.name })}</caption>
				<thead class="bg-muted/50 text-xs text-muted-foreground">
					<tr>
						<th class="px-2 py-1.5 text-left font-medium">#</th>
						<th class="px-2 py-1.5 text-left font-medium">{t('settings.peq.on')}</th>
						<th class="px-2 py-1.5 text-left font-medium">{t('settings.peq.type')}</th>
						<th class="px-2 py-1.5 text-left font-medium">{t('settings.peq.freq')}</th>
						<th class="px-2 py-1.5 text-left font-medium">{t('settings.peq.gain')}</th>
						<th class="px-2 py-1.5 text-left font-medium">Q</th>
						<th class="px-2 py-1.5"><span class="sr-only">{t('settings.peq.remove')}</span></th>
					</tr>
				</thead>
				<tbody class="divide-y divide-border/60">
					{#each curve.bands as b, i (b.id)}
						<tr class={b.enabled ? '' : 'opacity-60'}>
							<td class="px-2 py-1 text-xs text-muted-foreground tabular-nums">{i + 1}</td>
							<td class="px-2 py-1">
								<Switch
									aria-label={t('settings.peq.band_on', { n: i + 1 })}
									checked={b.enabled}
									disabled={busy}
									onCheckedChange={(on) => editCurve(withBand(curve, b.id, { enabled: on }))}
								/>
							</td>
							<td class="px-2 py-1">
								<select
									class="h-8 rounded-md border bg-background px-1.5 text-sm"
									aria-label={t('settings.peq.band_type', { n: i + 1 })}
									disabled={busy}
									value={b.type}
									onchange={(e) =>
										editCurve(withBand(curve, b.id, { type: (e.target as HTMLSelectElement).value as FilterType }))}
								>
									{#each TYPES as ty (ty)}<option value={ty}>{ty}</option>{/each}
								</select>
							</td>
							{#each ['freq', 'gain', 'q'] as const as field (field)}
								<td class="px-2 py-1">
									<Input
										class="h-8 w-20 tabular-nums"
										inputmode="decimal"
										aria-label={t(`settings.peq.band_${field}`, { n: i + 1 })}
										aria-invalid={!!fieldErrors[key(b.id, field)]}
										title={fieldErrors[key(b.id, field)] ?? ''}
										value={shown(b.id, field, rowField(b, field))}
										oninput={(e) => type(b.id, field, (e.target as HTMLInputElement).value)}
										onblur={() => commitField(b.id, field)}
										onkeydown={(e) => keydown(e, b.id, field)}
									/>
								</td>
							{/each}
							<td class="px-2 py-1 text-right">
								<Button
									size="sm"
									variant="ghost"
									aria-label={t('settings.peq.remove_band', { n: i + 1 })}
									disabled={busy}
									onclick={() => editCurve(withoutBand(curve, b.id))}>×</Button
								>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
		{#if Object.keys(fieldErrors).length}
			<p class="text-xs text-destructive" role="alert">{Object.values(fieldErrors)[0]}</p>
		{/if}
		<div class="flex items-center gap-2">
			<Button
				size="sm"
				variant="secondary"
				disabled={busy || curve.bands.length >= LIMITS.bands}
				onclick={() => editCurve(withNewBand(curve))}
			>
				{t('settings.peq.add_band')}
			</Button>
			<span class="text-xs text-muted-foreground">{t('settings.peq.units_hint')}</span>
		</div>
	{/if}
</div>
