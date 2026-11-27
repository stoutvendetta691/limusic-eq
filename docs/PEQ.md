# Parametric EQ

A user-editable parametric equalizer for everything Limusic plays. Presets are imported from
Equalizer APO-style `.txt` files or from AutoEQ, or drawn from scratch on a graph, and can be
edited, saved as new presets, reverted and exported. The app ships no presets of its own.

There are two views of the same preset library: the graph panel, one click from the player bar,
and the Parametric EQ section in Settings. A change in either shows in the other.

## Where the code is

| Part | File |
|---|---|
| Curve model, limits, validation | `crates/player/src/peq/mod.rs` |
| APO importer | `crates/player/src/peq/apo.rs` |
| APO exporter | `crates/player/src/peq/apo.rs` (`write`) |
| FFmpeg filter graph, RBJ reference response, headroom, live retune commands | `crates/player/src/peq/dsp.rs` |
| Applying the EQ to both decks, rollback, live retune | `crates/player/src/lib.rs` (`set_peq`, `tune_peq`, `peq_confirmed`, `sample_rate`) |
| Accuracy tests through libmpv | `crates/player/src/peq_tests.rs` |
| Preset library, storage, status, auditions, IPC | `src-tauri/src/peq.rs`, commands in `src-tauri/src/commands.rs` |
| AutoEQ index search and preset download | `src-tauri/src/autoeq.rs` |
| Graph panel (player bar) | `ui/src/lib/components/EqPanel.svelte`; drawing and gesture math in `ui/src/lib/eqgraph.ts`, checked by `eqgraph.check.ts` |
| Spectrum behind the graph | `src-tauri/src/spectrum/` (`capture.rs` Windows process loopback, `analyzer.rs` FFT and levels, `mod.rs` thread and keepalive) |
| Settings UI | `ui/src/lib/components/ParametricEqSettings.svelte`, helpers in `ui/src/lib/peq.ts` |
| Portable build | `scripts/build-portable.ps1`, `scripts/verify-portable.ps1`, `build/portable-inputs.json` |

## Signal path

The EQ is the last stage of mpv's `af` chain:

```
normalization gain (with its own limiter) → reverb → rubberband (tempo/pitch) → @peq
```

`@peq` is one labelled lavfi graph:

```
volume@pre=<preamp>dB:precision=double,
equalizer|lowshelf|highshelf@b<id>=f=<Hz>:t=q:w=<Q>:g=<dB>:r=f64, ...
```

- Bands that are off or at 0 dB, and a 0 dB preamp, are left out. When the EQ is off, or nothing
  is left, there is no stage at all, so the output is bit-identical to a build without this
  feature (tested).
- `r=f64` makes FFmpeg compute in double precision. In single precision, measured responses drift
  by up to 0.13 dB from the reference. In double precision they match it to about 1e-6 dB.
- FFmpeg computes coefficients for each track's actual sample rate, so 44.1, 48 and 96 kHz tracks
  all get the same curve.
- There is no limiter in the EQ. If the curve peaks above 0 dB, the UI shows the peak, where it is,
  and a suggested preamp, and applies it only when the user presses the button.
- Both decks carry the same chain, so crossfades and gapless transitions keep the EQ.
- Every filter is named (`volume@pre`, `equalizer@b3`) so a running graph can be retuned in place;
  see "Live retune".

### Filter meaning

| APO | FFmpeg | Meaning |
|---|---|---|
| `PK`, `PEQ` | `equalizer t=q` | RBJ peaking filter, `Fc` is the center, `Q` the width |
| `LSC` | `lowshelf t=q` | RBJ low shelf, `Fc` is the shelf's midpoint (half the gain) |
| `HSC` | `highshelf t=q` | RBJ high shelf, `Fc` is the shelf's midpoint |

The importer refuses anything whose conversion has not been verified: `LS`/`HS` in every form,
with or without a Q (how APO defines these has not been checked against APO's code), fixed-slope
shelves (`LS 6dB`, `LSC 12dB`), `BW Oct` widths, pass/notch/all-pass/IIR filters, and
every command other than `Preamp:` and `Filter:`. It never guesses. A decimal comma gets a hint
instead of being read as a point.

### High sample rates and Nyquist

A band at or above half of the current track's sample rate cannot be realized. When a track starts,
the app checks the curve against `audio-params/samplerate`. If any enabled band is too high, the
whole EQ is bypassed for that track and the status says so. It is never applied without that band.

## The graph panel

The EQ button in the player bar (next to Tempo, Pitch & Reverb) opens the panel. It lights up while
an EQ preset is on, with an amber dot while the selected preset has unsaved changes. The panel
shows the selected preset as dots on a 20 Hz to 20 kHz, ±24 dB graph: each band's own response
faintly, and the total response in bold, preamp included, computed with the same RBJ formulas as
`dsp.rs` (checked against the backend's headroom figure in `eqgraph.check.ts`). The total is what
is heard; where it rises above 0 dB it is drawn red, since loud passages can clip there. Under the
graph, "peak" gives the total's highest point.

The frequency axis is spaced as the Ears browser extension spaces its graph: x runs with the fourth
root of the frequency (`xOf` in `eqgraph.ts`; Ears' gridlines fit x = a + b·f^0.25 to half a
pixel), so each octave is about 1.19 times as wide as the one below. The mids and treble, where
most corrections are, get more room than on a log scale, and the lowest octaves less: 1 kHz sits
36% of the way across rather than half way. Unlike Ears, 20 Hz is the left edge rather than 0 Hz.
Gridlines are at 20, 50, 100, 200, 500 Hz, 1, 2, 3, 5, 7, 10, 15 and 20 kHz; a narrow panel drops
the labels that would crowd. Curves are drawn through log-spaced and evenly spaced points merged,
so neither end is coarse.

- Drag a dot: left and right is frequency, up and down is gain; hold Shift to move along one
  direction only. A press that moves less than 4 px is a click: it selects the dot and changes
  nothing, and the dot does not jump to the pointer when a drag starts. Scroll on a dot, or
  PageUp/PageDown, for Q (up narrows). Arrow keys move a focused dot (shift for bigger steps);
  Delete removes it. Double-click empty space to add a peak there.
- Hovering a dot, or within 16 px of one, shows its type, frequency, gain and Q next to it, as do
  the selected and the dragged dot.
- The selected band has a peak / low shelf / high shelf switch, a frequency field, a gain slider
  with a field, a Q slider on a log scale with a field, an on switch and a delete button. Dragging
  stays inside the graph and Q 0.1 to 10; the fields take anything within the model's limits.
- The knob in the left gutter is the preamp. "recommended" is the preamp that keeps the curve's
  peak at 0 dB; **Use** applies it. Nothing applies it otherwise.
- Edits are not saved as they are made (see "Unsaved changes" below). A bar under the graph says
  so, with **Save**, **Save as new** and **Discard**. The preset bar has a name field and **Save** (or **Save as
  new** with a new name, which saves a copy and selects it), **Delete preset** (asks once more),
  **Reset all** (every band to 0 dB, kept where it is; an unsaved change like any edit),
  **Export .txt**, **Import .txt**, a search box and a chip per preset.
- AutoEQ: search the AutoEQ project's index of headphone corrections, preview one, import it.
- With no preset selected, the graph shows a flat starting layout (a low shelf, eight peaks an octave
  apart, a high shelf, all at 0 dB). The first edit creates a flat preset called "Custom", switches
  the EQ on, and is then an unsaved change to it; an import from the panel switches the EQ on too.
  Moving a dot in this panel means wanting to hear it.
- **Spectrum** (a switch under the graph, remembered): what Limusic is playing, after
  the EQ, drawn behind the curve. See "Spectrum" below.

## Unsaved changes

An edit in the panel is heard at once and kept as an unsaved change (a draft) of the selected
preset until it is saved or discarded. Tweaking a curve therefore never overwrites the preset it
started from.

1. While a dot moves, and after each typed value, wheel step or key, the panel sends
   `audition_peq(id, curve, expectedRevision)` with at most one call in flight. The backend keeps
   the curve as the draft and plays it: no save, no revision. A curve equal to the stored one
   clears the draft. It is refused for a stale revision or a newer-version document, ignored for a
   preset that is not selected, and bypassed like any curve when a band is at or above Nyquist
   for the current track. If the player refuses it, the previous draft stays.
2. The draft is part of the state (`draft: { id, curve }` in `peq-state`), so Settings and the
   player bar show it too. It keeps playing across tracks and when the EQ is switched off and on,
   and survives a rename. Any other change (select, save, save as new, import, delete, revert)
   drops it.
   It is never written to the database: quitting the app discards it.
3. **Save** commits `editCurve` with the draft; the stored preset is then what is heard.
   **Save as new** commits `saveAs` from the preset with the draft and the next free numbered name
   (`nextName` in `peq.ts`: a count of up to three digits after a space goes up, "Bass 2" to
   "Bass 3"; any other name gets " 2", "FT1" to "FT1 2" and "Harman 2018" to "Harman 2018 2"),
   which selects the copy and leaves the original as it was saved.
   **Discard** sends `audition_peq(id, null, ...)`, which drops the draft and puts the stored curve
   back on the player.
4. Picking another preset while there is a draft asks first: **Save and switch**, **Save as new
   and switch**, **Discard and switch** or **Cancel**. An import preview says that importing discards it.

### Live retune

`Player::tune_peq` applies both auditions and commits. When the new chain has no filter the
running graph lacks, it sends mpv `af-command peq <f|w|g|volume> <value> <filter>` for each value
that differs from what the graph runs now, and the filters recompute their coefficients for the
next sample: no gap, no click, and the rest of the chain is untouched. A band the chain leaves out
(0 dB, off, deleted) or a 0 dB preamp is set to 0 dB in the running graph rather than removed. A
new band, a changed type or a preamp the graph was built without needs a new graph, and
`tune_peq` falls back to the full install of `set_peq` with the same rollback. A deck with no
audio running gets the new option without a probe. After a retune a deck's `af` property still
names the graph it was built from; `peq_confirmed` checks each deck against that, and the next
retune is worked out against what each deck runs now (`af.peq`), so a long drag keeps sending only
what changed since the previous step.

### AutoEQ

`autoeq_search` downloads the AutoEQ results index (`INDEX.md` from raw.githubusercontent.com,
at most 8 MB, cached for 6 hours) and ranks entries by prefix, then substring, then all words, at
most 60. `preview_autoeq_import(path)` accepts only a path from that index (letters, digits and
`%-_.~()!'*,+&=@$`; no empty, `.` or `..` segments, encoded or not), downloads
`<path>/<name> ParametricEQ.txt` (at most 256 KB) and runs it through the same APO preview as a
file, so the same parser, limits and two-step import apply. The preset keeps the URL it came from.
Without network access to raw.githubusercontent.com, search shows an error and nothing else
changes.

### Export

`export_peq_preset(id)` writes the working curve as APO text (`Preamp:` and one `Filter n: ON|OFF
PK|LSC|HSC Fc … Hz Gain … dB Q …` line per band, keeping `PEQ` where the import used it) through a
save dialog. Importing the file gives the same curve back (tested).

## Spectrum

The panel can draw what Limusic is playing behind the curve, after the EQ, as a filled area on its
own scale (0 dBFS at the top of the plot, -90 dBFS at the bottom; a full-scale sine reads 0).

- The audio never reaches the webview (libmpv plays it), so the page cannot use Web Audio as a
  browser extension does. Instead `spectrum/capture.rs` asks Windows for a copy of this process's
  own output with WASAPI process loopback (`ActivateAudioInterfaceAsync` on
  `VAD\Process_Loopback`, Limusic's process tree, 16-bit stereo 48 kHz). Other programs' sound is
  not included. It is a read-only tap: playback is not touched, and a failure only hides the
  spectrum. It needs Windows 10 version 2004 or later; elsewhere the panel says so under the graph.
- If the process capture hears nothing for 2 s while Limusic's own audio session is audibly
  playing (its peak meter, found through each output device's session manager), the capture moves
  to the loopback of the device that session plays on: everything that device plays. Frames then
  carry `wholeDevice: true`, and the panel says so under the graph. The capture logs what it
  receives (`spectrum:` lines in `limusic.log`: when it first hears sound, a switch to the device,
  and a count of blocks, silent blocks and the peak when it stops).
- When the spectrum stays flat on a PC, `crates/spectrum-probe` (built by the "Spectrum probe"
  workflow in a few minutes, `spectrum-probe.exe`) reports each step on that PC while Limusic
  plays: every output device's sessions and mix format, each way of opening its loopback with the
  error Windows gives, a two-second listen on the first that works, process loopback of
  Limusic's tree from a separate process, and the device loopback opened while a process capture
  is held, as Limusic does. It prints the report and saves it as `spectrum-probe-report.txt`.
- `spectrum/analyzer.rs` keeps the latest samples (channels averaged) and computes three
  Blackman-Harris FFTs, as multi-resolution analysers do: about 340 ms below 160 Hz (16384 samples
  at 48 kHz, 2.9 Hz bins, so bass notes stay apart), 170 ms in the middle and 85 ms above 1.25 kHz
  (so the treble follows the music closely), blended across an octave at each handover. Each of the
  panel's 241 log-spaced frequencies reads the loudest bin in its share of the grid, or the two
  bins either side where the share is narrower than a bin. A 3 dB per octave tilt around 1 kHz
  makes music (and pink noise) read about level, and the display rises fast and falls over about
  a fifth of a second. Tests check calibration, leakage, close tones, pink noise and ballistics.
- `spectrum_start(points)` starts the capture thread for the calling window, or keeps it going;
  frames come as `spectrum-frame` events at up to 60 a second, each level a byte in half-dB steps
  above -120 dBFS. The panel calls it every 2 s while it is open with the switch on, and calls
  `spectrum_stop` when it closes; without calls the capture stops by itself after 5 s. Once
  everything has faded to the floor, no frames are sent until sound returns.

## Presets and storage

The preset library is one JSON document in the `settings` table under `peq_state`, schema version 1:

- `enabled`, `selected`, `presets[]`, `revision`, `nextId`
- each preset: `id`, `name`, `working` curve, and optionally `imported` (the curve as imported, the
  file name, the time, and the original text) and `derivedFrom`

Every change goes through one command, `commit_peq_change(op, expectedRevision)`:

1. If `expectedRevision` is not current, the change is refused. Another window changed the state.
2. The operation is applied to a copy and validated (limits, names, at most 128 presets and 32
   bands per preset).
3. The new chain is applied to the player. If libmpv rejects it, nothing is saved and the old chain
   stays.
4. The new document and the previous one (`peq_state_previous`) are written in one SQLite
   transaction. If saving fails, the player's chain is put back.
5. The new state is sent to every window (`peq-state` event).

Loading at startup:

- A damaged document is moved to `peq_state_quarantined`. The previous good copy is restored with
  the EQ off, and the UI shows a notice.
- A document from a newer version is left untouched. The EQ starts off and the section is
  read-only, so an older build never overwrites a newer one's data.

Imports are two-step. `preview_peq_import` opens a file picker in the backend, parses at most
256 KB, and returns the parsed curve or a line-numbered list of problems with a token. Only
`importAndSelect` with that token adds the preset, so the UI never sends file contents back.

## Status

| Status | Shown as | When |
|---|---|---|
| off | Off | switched off, no preset, or nothing to apply |
| pending | Off (waiting for audio to confirm) | applied, but no audio has played through it yet |
| active | Active: name | every deck's `af` contains exactly the selected EQ, and audio is flowing |
| error | Error: reason | libmpv refused the graph, or the state could not be loaded |

The status never says Active on the strength of a setting alone. Active means every deck reports
exactly the selected EQ in its filter chain, the player knows what the decks hold, and libmpv
reported audio output parameters.

### When a change is refused

`Player::set_peq` says what it left behind:

| Result | Meaning | What the app does |
|---|---|---|
| `Previous` | Both decks are back on the chain from before the call | Error with "Nothing was changed"; it stays up until the user changes something |
| `EqOff` | The old chain would not go back; both decks run without the EQ, other effects kept | Error saying the EQ is off for now; the stored preset is reinstalled when the next track starts |
| `Unknown` | Nothing could be installed on every deck | Error saying the state is unknown. The player stops trusting its record: the next request for any EQ, even the same one, is installed rather than skipped, and the app retries at the next track. The error clears only after an install succeeds |

If saving fails after the player accepted a change, the app takes the change back the same way
and reports what the player actually answered: restored, EQ off, unsaved change still playing, or
unknown.

## Portable build

See `docs/BUILD-PLATFORMS.md`, section "Portable ZIP", and `README-portable.md` for users.
