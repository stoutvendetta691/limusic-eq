# Parametric EQ

A user-editable parametric equalizer for everything Limusic plays. Presets are imported from
Equalizer APO-style `.txt` files and can be edited, saved as new presets and reverted. The app ships
no presets of its own.

## Where the code is

| Part | File |
|---|---|
| Curve model, limits, validation | `crates/player/src/peq/mod.rs` |
| APO importer | `crates/player/src/peq/apo.rs` |
| FFmpeg filter graph, RBJ reference response, headroom | `crates/player/src/peq/dsp.rs` |
| Applying the EQ to both decks, rollback | `crates/player/src/lib.rs` (`set_peq`, `peq_confirmed`, `sample_rate`) |
| Accuracy tests through libmpv | `crates/player/src/peq_tests.rs` |
| Preset library, storage, status, IPC | `src-tauri/src/peq.rs`, commands in `src-tauri/src/commands.rs` |
| Settings UI | `ui/src/lib/components/ParametricEqSettings.svelte`, helpers in `ui/src/lib/peq.ts` |
| Portable build | `scripts/build-portable.ps1`, `scripts/verify-portable.ps1`, `build/portable-inputs.json` |

## Signal path

The EQ is the last stage of mpv's `af` chain:

```
normalization gain (with its own limiter) → reverb → rubberband (tempo/pitch) → @peq
```

`@peq` is one labelled lavfi graph:

```
volume=<preamp>dB:precision=double,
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
