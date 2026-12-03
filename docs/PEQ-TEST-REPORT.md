# Parametric EQ: test report

**Date:** 2026-11-04, revised 2026-11-05 after the delivery review (see "Review fixes"), and
2026-11-26 for the graphic EQ panel (see "Graphic EQ panel and AutoEQ") and the changes after
trying it (see "Unsaved changes, total curve and spectrum")
**Source:** fork of Limusic `v1.5.0-rc.2` (commit `d9f7dcf89510a2f6cb105bd8d9b2a5eed34eb2af`), branch `peq`.
First written against `v1.4.0-rc.4`; see "Moved to 1.5.0-rc.1" and "Moved to 1.5.0-rc.2" at the end for what was re-run.
**Where tests ran:** Linux x86_64 build container (Ubuntu), system libmpv 0.37 with FFmpeg 6.1,
Rust 1.97.0, Node 22.23.4, pnpm 10.28.0. **No test has run on Windows yet.** See "Not run yet" below.

Result key: **Pass** (evidence below), **Partial** (some of the criterion is shown, the rest is
listed as not run), **Not run**.

## Summary against the specification's acceptance criteria

| # | Criterion | Result | Evidence |
|---|---|---|---|
| 1 | Standard-user portability on clean Windows 11 | Not run | Needs a Windows PC. `verify-portable.ps1` automates the check. |
| 2 | Existing Limusic behavior unchanged | Partial | EQ off is bit-identical (test 6). All existing app unit tests pass. Sign-in, search, streaming and media keys not exercised here. |
| 3 | Import correctness | Pass | `peq::apo` tests: every field of a PK/LSC/HSC/ON/OFF/negative-preamp fixture matches; line-numbered errors for 15 bad lines |
| 4 | DSP correctness, ±0.5 dB 20 Hz to 16 kHz at 44.1/48 kHz | Pass on Linux libmpv | Worst error 2.8e-7 dB for the HE400se preset, 9.4e-7 dB for a 12-band synthetic curve. Must be repeated with the shipped Windows DLL. |
| 5 | Preamp and headroom | Pass | Full-scale tones stay under the computed peak. Headroom warning suggests, never applies. |
| 6 | EQ off equals the original path | Pass | Output samples are bit-identical whether the EQ was never used or switched on and then off. Other effects keep their place (test 7). |
| 7 | Coexistence with tempo, pitch, reverb, normalization | Pass | `eq_keeps_its_place_while_other_effects_change` |
| 8 | Live changes, 30-minute session | Partial | Changes apply without restart (tested through the player API). Since 2026-11-26 value changes retune the running graph in place, measured through libmpv (`tune_retunes_a_running_graph_in_place`, `successive_retunes_land_on_the_last_curve`). The 30-minute listening test needs a person and a Windows PC. |
| 9 | Persistence without the original file | Pass | `import_selects_and_keeps_an_untouched_copy`, `storage_round_trips_and_damage_falls_back_safely` |
| 10 | Failure recovery | Pass | Player, with refusals injected per deck: a rejected graph keeps the last working chain; a refusal on the second deck after the first changed puts both back; if the old chain will not go back, both decks go to EQ off and other effects stay; if nothing can be installed, the state is marked unknown and the same EQ is reinstalled, not skipped, on the next request. App, with a scripted player: a failed save restores the old EQ, or reports EQ off, still-playing or unknown from the player's actual answers; a refused change keeps its message across track changes; an unknown state clears only after a confirmed reinstall. Damaged storage falls back to the last good copy with EQ off. Invalid operations change nothing. |
| 11 | Portable completeness | Partial | Build script pins libmpv, the cipher snapshot, Rust, Node, pnpm and the Tauri CLI, and checks imports. MSVC and SDK are recorded and pinned after the first Windows build. The ZIP has not been built or checked on Windows yet. |

## Automated tests

Commands and results from this run:

| Command | Result |
|---|---|
| `cargo test -p player --lib peq` | 27 passed |
| `cargo test -p limusic-app --lib peq` | 12 passed |
| `cargo test -p limusic-app --lib` | 280 passed, 1 failed (see below), 6 ignored |
| `cargo clippy -p limusic-app -p player --all-targets`, and `-p limusic-app --features portable` | no warnings in EQ code (the remaining warnings are all in upstream files) |
| `cargo fmt --all -- --check` | clean |
| `pnpm check` (ui) | 0 errors, 0 warnings |
| `pnpm test` (ui) | 27/27 self-checks, including `peq.check.ts` |
| `pnpm build` (ui), plain and with `VITE_LIMUSIC_PORTABLE=1` | built |
| `cargo check -p limusic-app` with and without `--features portable` | both build |

**Failure not caused by the EQ.** `listentogether::tests::dead_address_does_not_block_the_live_one`
connects to the unroutable test address `198.51.100.1`. This container's network proxy answers
that connection, so the test sees it succeed. The test does not touch EQ code. It should pass on a
normal network.

**Upstream flaky tests.** Three real-time tests in the `player` crate
(`load_over_a_paused_track_unloads_it_first`,
`automatic_crossfade_runs_both_effected_decks_in_real_time`,
`reverb_playback_clock_survives_seeks_and_live_controls`) sometimes fail on a loaded machine. They
fail the same way on unmodified `v1.4.0-rc.4` (1 failure in 4 runs here), so the EQ did not cause
them.

## Audio measurements

All measurements render through real libmpv with `ao=pcm` writing 32-bit float WAV, with
normalization off, tempo 1, pitch 0 and reverb off unless the test says otherwise. The response is
measured with a DFT of a rendered impulse and compared with the RBJ Audio EQ Cookbook response
computed in double precision (`peq::dsp::response_db`), on a dense log grid from 20 Hz to 16 kHz
with extra points around each band.

| Case | Rate | Worst error |
|---|---|---|
| HE400se preset (8 bands, preamp -9.3 dB) | 44.1 kHz | 2.8e-7 dB |
| HE400se preset | 48 kHz | 1.9e-7 dB |
| Synthetic 12 active bands plus OFF and 0 dB bands | 44.1 kHz | 9.4e-7 dB |
| Synthetic 12 bands | 48 kHz | 3.5e-7 dB |

- Left and right channels are identical in every case.
- Single-band cases cover PK, LSC and HSC from 25 Hz to 10 kHz, with positive and negative gain
  and Q from 0.4 to 5. Each is within 0.01 dB at both rates.
- The ±0.5 dB target from the specification has a large margin. The remaining error is
  floating-point noise.
- Without `r=f64`, FFmpeg's default single precision drifted by up to 0.13 dB on the same preset.
  That is why the graph requests double precision.
- No near-Nyquist exclusion was needed. Bands at or above half the sample rate are refused at
  apply time instead (the EQ is bypassed for that track and says so).

### Headroom, HE400se preset

Preamp -9.3 dB. The highest point of the combined curve is **-0.64 dB at 20 Hz**, so the preset
cannot push a full-scale signal over 0 dBFS by itself and no preamp change is suggested. Full-scale
sine tones at 20, 30, 105, 1900 and 10,000 Hz stayed at or under the predicted peak.

Crossfades sum two decks, each processed by the EQ. That sum can exceed a single deck's peak. This
was the behavior before the EQ too, and the EQ does not add a limiter.

## Portable package checks

| Check | Result |
|---|---|
| `--features portable` removes self-update | Pass: the updater plugin is an empty stub, `can_self_update` returns false, `check_beta_update` refuses, and the UI hides update checks |
| Separate app id and data folder | Pass on Linux: a headless 25-second launch of the portable build wrote only to `…/com.limusic.peq.portable` and did not crash |
| Normal (non-portable) build still compiles | Pass. It failed after the first portable change because the updater helper's return type did not fit both variants. Fixed. |
| Updater stub accepts the `plugins.updater` config block | Fixed before any Windows run: the stub's config type is now `serde_json::Value` instead of `()` |
| C runtime | The script links with `+crt-static`, so no Visual C++ Redistributable is needed. To be confirmed by the import check on Windows. |
| libmpv-2.dll imports | Pass: every import is a Windows system DLL or an `api-ms-win-*` set (checked with `llvm-readobj` here; the build script checks again with `dumpbin`) |
| libmpv-2.dll identity | SHA-256 `5c876d79…dbafa`, mpv `v0.41.0-744-g304426c39`, FFmpeg `N-124930-g2576e0943` |
| Player-cipher snapshot | Pinned: faraday registry at commit `9355842f`, SHA-256 `f4a68ca0…4348`. The app's own parser reads it (1077 entries), checked here by building with it in place. |
| Tool pins | Rust 1.97.0 (installed by the script), Node 22.23.4, pnpm 10.28.0, Tauri CLI 2.11.5. MSVC and Windows SDK: recorded, pinned after the first good build. |
| Fresh build finds its exe | Fixed after review: the script looked for the exe before building, so a clean build always failed at staging. It now removes old exes, builds, then looks. |
| ZIP determinism | Not run. Sorted entries and fixed timestamps are in the script. Building twice and comparing hashes is still to do. |
| `build-portable.ps1`, `verify-portable.ps1` | Not run. Written and reviewed by hand; no PowerShell was available to run them here. After the second review, every optional lookup (7-Zip on PATH, WebView2 and Smart App Control registry values, missing ZIP or folder, unreadable manifest) is checked before a property is read, since strict mode stops the script otherwise. Cases to try on Windows: 7-Zip only in Program Files, 7-Zip missing, WebView2 per-user only, WebView2 missing, no Smart App Control value. |

**Cross-compiled preview: not built.** The MSVC target needs Microsoft's C runtime and Windows SDK,
which `cargo-xwin` downloads from `aka.ms`. This environment's network policy blocks that host. The
MinGW target fails because the `v8` crate has no prebuilt library for it.

## Review fixes (2026-11-05)

An independent review of the delivery found no unrelated changes and raised these points:

| Point | Change |
|---|---|
| P1: clean build cannot reach packaging | Fixed (see "Fresh build finds its exe") |
| P2: rollback results ignored | `Player::set_peq` now returns the state it actually left (`Previous`, `EqOff` or `Unknown`). The app shows that state, and on a failed save it falls back to EQ off when the old chain will not go back. Tested in the player. |
| Cipher snapshot dropped | Restored as a pinned, hash-checked snapshot |
| Last.fm wording too broad | README now says keys are optional and `BUILD-INFO.json` records whether they were present |
| Windows 10 claimed | Target is Windows 11 only; `verify-portable.ps1` warns on Windows 10 |
| LS/HS and BW Oct not accepted | Agreed v1 contract (decided 2026-11-05): PK/PEQ/LSC/HSC with Q only; every other form is refused with its line number. Docs now match the parser exactly. APO's own definitions of the other forms could not be checked from the build environment. |
| Tool versions not pinned | Rust, Node and pnpm pinned exactly; MSVC and SDK recorded, pinned after first build |

### Second review (2026-11-05)

| Point | Change |
|---|---|
| 7-Zip lookup stops the build under strict mode | Fixed: the PATH lookup is checked before its `.Source` is read; then Program Files; then a clear error |
| Verifier stops on a missing registry entry | Fixed: registry values are read through a guarded helper, so missing WebView2 and Smart App Control entries are reported, not fatal. Missing ZIP, folder or manifest are reported too. |
| Unknown recovery state not kept | Fixed: the player keeps an explicit unknown flag, reinstalls instead of skipping while it is set, and confirms Active only when every deck reports the exact EQ. The app holds the error until an install is confirmed, and the failed-save path uses the player's answers. 4 new player tests, 7 new app tests. |

## Not run yet (needs a Windows PC)

1. `scripts\build-portable.ps1` on the build PC, then `verify-portable.ps1 -Zip` on a clean
   standard-user Windows 11 profile and on the target PC.
2. `cargo test --locked -p player peq` on Windows, against the shipped `libmpv-2.dll`, to repeat
   the response measurements with that exact FFmpeg build.
3. The deployment matrix from the plan: read-only app folder, paths with spaces and Unicode,
   WebView2 missing, 44.1/48 kHz mixed queue with crossfade, sleep/resume, output device change.
4. The 30-minute listening session with live edits, seeks and at least 10 transitions.
5. UI review at 900×620 and 1200×800, light and dark, 100% and 150% scaling, keyboard-only editing,
   in the real WebView2. The graph panel was only seen in Chromium with a mocked backend.
7. Dragging a dot during playback on a real output device, listening for clicks or gaps, and
   AutoEQ search and import on a Windows network.
6. Sign-in, search, playlists, streaming, local files and media keys in the portable build.

## Moved to 1.5.0-rc.1 (2026-11-25)

The EQ commits were rebased from `v1.4.0-rc.4` onto `v1.5.0-rc.1` (520 upstream commits, including
karaoke, a settings search and Listen Together changes). Conflicts were in four files, each an
upstream addition next to an EQ addition, and both were kept. One EQ test needed the new `live`
argument of `Player::load`. Re-run on Linux with system libmpv from mpv 0.37 (client API 2.2), as before:

| Command | Result |
|---|---|
| `cargo test -p player --lib peq` | 27 passed (includes the rendered-response checks) |
| `cargo test -p limusic-app --lib peq` | 12 passed |
| `cargo test -p limusic-app --lib` | 349 passed, 1 failed (`dead_address_does_not_block_the_live_one`, the proxy issue above), 11 ignored |
| `cargo test -p player --lib` | 51 passed, 1 failed (`reverb_playback_clock_survives_seeks_and_live_controls`, the known flaky upstream test; passed 3 of 3 re-runs alone) |
| `cargo check -p limusic-app --all-targets`, with and without `--features portable` | both build |
| `cargo fmt --all -- --check` | clean |
| `pnpm check`, `pnpm test` (33/33), `pnpm build` plain and portable | pass |

Packaging changes for 1.5: the build script now ships the VC++ runtime in `vcruntime\` for
karaoke (as upstream's installer does), and `combase.dll` and `dbghelp.dll`, both part of Windows
and on upstream's own import allow-list, were added to the allowed imports. Still not run on
Windows.

## Moved to 1.5.0-rc.2 (2026-11-26)

Rebased onto `v1.5.0-rc.2` (46 upstream commits: lyrics, home, history and translation fixes; no
change to the player crate, the Windows workflow or the import allow-list). No conflicts.

| Command | Result |
|---|---|
| `cargo test -p player --lib peq` | 27 passed |
| `cargo test -p limusic-app --lib` (includes the 12 EQ tests) | 353 passed, 1 failed (`dead_address_does_not_block_the_live_one`, the proxy issue above), 11 ignored |
| `cargo check -p limusic-app --features portable --all-targets` | builds |
| `cargo fmt --all -- --check` | clean |
| `pnpm check`, `pnpm test` (33/33), `pnpm build` plain and portable | pass |

Still not run on Windows.

## Graphic EQ panel and AutoEQ (2026-11-26)

New: the EQ panel in the player bar (dots on a frequency graph, peak and shelf types, Q, gain,
preamp), live auditions while dragging, AutoEQ search and import, and `.txt` export. See
`docs/PEQ.md`, "The graph panel" and "Live retune". (The save-on-release described below was
replaced the same day by unsaved changes; see the next section.)

| Command | Result |
|---|---|
| `cargo test -p player --lib peq` | 33 passed (27 before) |
| `cargo test -p player --lib` | 58 passed |
| `cargo test -p limusic-app --lib -- peq autoeq` | 20 passed (12 before) |
| `cargo test -p limusic-app --lib` | 361 passed, 1 failed (`dead_address_does_not_block_the_live_one`, the proxy issue above), 11 ignored |
| `cargo clippy -p limusic-app -p player --all-targets` | no warnings in EQ code |
| `cargo fmt --all -- --check` | clean |
| `pnpm check` (ui) | 0 errors, 0 warnings |
| `pnpm test` (ui) | 34/34 self-checks, including the new `eqgraph.check.ts` |
| `pnpm build` (ui), plain and with `VITE_LIMUSIC_PORTABLE=1` | built |

New tests:

| Test | What it shows |
|---|---|
| `tune_retunes_a_running_graph_in_place` | Through libmpv: preamp and every band's frequency, gain and Q changed on a running deck with `af-command`. The deck's `af` still names the original graph (not rebuilt), the status counts it as heard, and the measured response is within 0.01 dB of the new curve. |
| `successive_retunes_land_on_the_last_curve` | Through libmpv: three retunes in a row, with bands dragged through 0 dB and a band and the preamp returned to the values the graph was built with. Not rebuilt; the response matches the last curve within 0.01 dB. With the first version of the diff (against the built graph) it was 6 dB off, which is the bug this test was written for. |
| `tune_falls_back_to_a_full_install_when_the_shape_changes` | A new band and a changed type rebuild the graph, and the response matches. |
| `tune_on_a_cold_deck_only_updates_the_option` | A deck with no audio gets the new chain without a probe instance. |
| `dsp::retune_sends_what_changed_since_the_last_one_and_refuses_new_shapes` | The exact `af-command`s: only changed values, values returning to the built graph, 0 dB for a band or preamp left out, all values for a band coming back, `None` for anything the graph lacks. |
| `apo::write` round trip | An exported preset imports back to the same curve. |
| App: audition and create (5) | An audition is heard without changing the document, and the commit at the end of the drag does not reinstall it. An audition of no curve puts the stored one back. Another preset, a stale revision or an invalid curve reaches nothing; a band above Nyquist or a switched-off EQ is not heard. A refused audition is reported like a refused change. `create` adds and selects a preset and refuses a name in use. |
| App: AutoEQ (3) | Index parsing (names with brackets, sources with and without a rig) that drops links leaving the results folder, absolute URLs and queries; preset URLs that stay under the results folder; path checks that refuse `..`, `//`, `?`, `#` and encoded dot segments; search ranking. |
| `eqgraph.check.ts` (ui) | The drawn curve's math: textbook points of each filter, the HE400se preset's peak and recommended preamp matching the backend's headroom figure (-0.64 dB at 20 Hz, -8.7 dB), scales, drag clamping and rounding, wheel and key steps, the log Q slider, the flat starting layout. |

UI checks in Chromium with a mocked backend (synthetic data, not committed):

- Dragging a dot: 10 auditions while moving, one `editCurve` on release. Three wheel notches
  took Q from 1.2 to 1.68 with one save. Double-click added a band. Dragging the preamp knob works.
- Dragging a dot away and back to where it started: no save, and the stored curve is put back on
  the player. A save that fails: the stored curve is put back and the dot returns.
- No preset: the first drag creates "Custom", switches the EQ on, auditions, and saves on release.
- AutoEQ: search, preview, import and select.
- 900×620 and 1200×1000, light and dark: no horizontal scrolling; the graph and the selected band
  fit without scrolling at 900×620. No page errors.

Two fixes came out of this review: the in-place retune diffed against the built graph instead of
what it was running (`successive_retunes_land_on_the_last_curve`), and a centred dialog moved the graph under the pointer when a dot
was first selected, so the panel is now anchored near the top.

Still not run on Windows.

## Unsaved changes, total curve and spectrum (2026-11-26)

Six changes after trying the panel: a click no longer moves a dot; the total curve (preamp
included, red above 0 dB) is drawn; the gain has a field like Q; edits are no longer saved as they
are made but kept as unsaved changes with Save and Discard; hovering near a dot shows its values;
and a live spectrum of what Limusic plays, after the EQ, is drawn behind the curve (Windows 10
version 2004 and later). See `docs/PEQ.md`, "The graph panel", "Unsaved changes" and "Spectrum".

| Command | Result |
|---|---|
| `cargo test -p player --lib` | 58 passed (player unchanged since) |
| `cargo test -p limusic-app --lib -- peq autoeq spectrum` | 26 passed |
| `cargo test -p limusic-app --lib` | 367 passed, 1 failed (`dead_address_does_not_block_the_live_one`, the proxy issue above), 11 ignored |
| `cargo clippy -p limusic-app --all-targets` | no warnings in EQ or spectrum code |
| Spectrum capture for `x86_64-pc-windows-msvc` | type-checked and clippy-clean in a separate crate with the same `windows` 0.61.3 (the whole app cannot be cross-checked from Linux: V8 and other native crates) |
| `cargo fmt --all -- --check` | clean |
| `pnpm check` (ui) | 0 errors, 0 warnings |
| `pnpm test` (ui) | 34/34 self-checks |
| `pnpm build` (ui), plain and with `VITE_LIMUSIC_PORTABLE=1` | built |

New tests:

| Test | What it shows |
|---|---|
| App: unsaved changes (`audition_edits_only_the_selected_preset_and_plays_only_what_can_play`, `a_draft_plays_across_tracks_until_saved_or_dropped`, and the audition tests above, updated) | An audition becomes the draft and is heard, the document and its revision unchanged; a curve equal to the stored one clears it; it keeps playing across a track change and EQ off/on and survives a rename; Save stores it; any other change drops it; a refused audition keeps the previous draft. |
| Spectrum (`spectrum::analyzer`, 5) | A full-scale sine reads 0 dB (within 1 dB) at 31.5 Hz to 15 kHz and under -80 dB two octaves away; 40 and 60 Hz, and 4 and 4.24 kHz, read at their levels with a gap between; pink noise reads about level with the tilt; the display rises fast, falls slowly and settles; the frame encoding. |

UI checks in Chromium with a mocked backend (synthetic data, not committed):

- A click with a 2 px wobble, 4 px off the dot's centre: selected, no audition, no save.
- A drag: 8 auditions, no save; the unsaved bar, " · unsaved" in the status and a mark on the
  preset chip. Save: one `editCurve`. Another drag, then Discard: the dot goes back and the
  stored curve is put back on the player.
- A drag, then another preset: asked first; "Discard and switch" selects it.
- Hovering 12 px from a dot shows its values. Typing +3.5 in the gain field sets the gain.
- No preset: the first drag creates a flat "Custom", switches the EQ on and auditions.
- Spectrum (frames from the mock): drawn behind the curves in light and dark; the switch hides it,
  stops the capture and is remembered; where the system has no capture, the reason shows under
  the graph. No page errors.

First Windows run (2026-11-26): the app crashed a few seconds after the panel opened. Cause: the
`windows` crate gives `PROPVARIANT` a `Drop` that calls `PropVariantClear`, which handed the
activation parameters (not allocated by COM) to `CoTaskMemFree` and corrupted the heap. The
parameters are now never dropped, as in the `wasapi` crate; the completion callback also keeps
its own reference to the event it signals. Type-checked and clippy-clean for Windows again.

Second Windows run: no crash, but the spectrum did not move. Frames reach the window (checked in
Tauri's event routing), so the likely cause is that Windows hands the process capture silence for
the app's own sound. The capture now checks Limusic's own session meter when it hears nothing,
moves to the loopback of the device Limusic plays on if the app is playing, says so in the panel,
and logs what it receives. Type-checked and clippy-clean for Windows; the fallback note and a
moving spectrum checked with mocked frames.

Not run: the capture itself, which needs Windows 10 version 2004 or later. To check it there: open
the EQ panel while a song plays; the spectrum should move with the music, change when a band is
dragged, fall away when playback is paused, and not react to other programs' sound.

Still not run on Windows.

## Save as new, an Ears-like frequency axis and a capture probe (2026-11-27)

Two changes after trying the panel, and a tool for the spectrum:

- The unsaved bar has **Save as new** next to Save and Discard, and the switch prompt has **Save
  as new and switch**. The copy is named after the preset: a count after a space goes up ("Bass 2"
  to "Bass 3"), any other name gets " 2" ("FT1" to "FT1 2"), skipping names in use. A number of
  four digits or more is read as part of the name, so "Harman 2018" gives "Harman 2018 2", not
  "Harman 2019".
- The frequency axis is spaced as Ears spaces it: x with the fourth root of the frequency, fitted
  to Ears' gridlines (within half a pixel), so each octave is about 1.19 times as wide as the one
  below. 20 Hz stays at the left edge. Gridlines at 20, 50, 100, 200, 500, 1k, 2k, 3k, 5k, 7k,
  10k, 15k and 20k.
- `crates/spectrum-probe` and the "Spectrum probe" workflow: see `docs/PEQ.md`, "Spectrum".

Third and fourth Windows runs (`limusic.log`): the spectrum still did not move. The process
capture of Limusic's own tree starts but delivers only 16-bit dither (peak 0.00003) while
Limusic's own session meter reads 0.03 to 0.06, so the fallback runs; opening the device's
loopback then fails with E_INVALIDARG ("The parameter is incorrect"), both with the 16-bit
conversion and with the device's own mix format. Which call refuses it, and whether a separate
process can capture Limusic, is what the probe reports.

| Command | Result |
|---|---|
| `node --experimental-strip-types` on `peq.check.ts` and `eqgraph.check.ts` | pass (new: names for copies; octave widths, 1 kHz position, inversion, drawing density) |
| `pnpm check` (ui) | 0 errors, 0 warnings |
| `pnpm test` (ui) | 34/34 self-checks |
| `pnpm build` (ui), plain and with `VITE_LIMUSIC_PORTABLE=1` | built |
| `cargo clippy -p spectrum-probe`, for `x86_64-pc-windows-msvc` and Linux | clean (not linked here: no MSVC libraries on Linux; the workflow builds it) |
| `cargo fmt --all --check` | clean |

No Rust code of the app changed.

UI checks in Chromium with a mocked backend (synthetic data, not committed):

- A key press on a dot, then **Save as new**: one `saveAs` from the preset with the name plus
  " 2", the copy selected, the bar gone, no `editCurve` (the original unchanged).
- Another edit, then another preset: the prompt offers Save as new and switch; it saves " 3" and
  selects the preset picked.
- The graph before and after the axis change, same preset, light and dark; tick labels at the
  expected places. No page errors.

## Spectrum removed (2026-11-27)

The spectrum behind the curve, its capture probe and the probe's workflow are removed; the
other changes of 2026-11-26 and 2026-11-27 stay. On the test PC (Windows 11 build 26300,
Experimental channel) Windows refused or silenced every way of capturing what is playing, for
any program started normally: output-device loopback failed with E_INVALIDARG on all three
outputs and in every format, and per-app loopback, of Limusic or of everything else, delivered
zeros while Limusic's own session meter showed it playing. The same code captured sound only
when started from a Claude Code shell, a launch condition no app can rely on, so the cause is
outside Limusic (most likely the Experimental channel's new per-app microphone consent for
unsigned desktop apps). Measuring inside the player instead (a band-pass bank and `astats`
read through mpv's `af-metadata`) worked here but cost about a quarter of a CPU core for
60 bands, so it was not pursued.

Removed: `src-tauri/src/spectrum/`, the `spectrum_start`/`spectrum_stop` commands, the panel's
Spectrum switch and drawing, `realfft` and the extra `windows` features in `src-tauri`,
`mmdevapi.dll` from the portable import allow-list, `crates/spectrum-probe` and
`.github/workflows/spectrum-probe.yml`. All of it is in git history (598f0e48 to a672dee5).

| Command | Result |
|---|---|
| `cargo check -p limusic-app` | builds; `Cargo.lock` is back to its state before the spectrum |
| `cargo clippy -p limusic-app --all-targets` | no warnings in EQ code (the rest are upstream's) |
| `cargo test -p limusic-app --lib -- peq autoeq` | 21 passed |
| `cargo fmt --all --check` | clean |
| `pnpm check` (ui) | 0 errors, 0 warnings |
| `pnpm test` (ui) | 34/34 self-checks |
| `pnpm build` (ui), plain and with `VITE_LIMUSIC_PORTABLE=1` | built |

## Following Limusic releases automatically (2026-11-30)

`scripts/peq-follow-upstream.sh`, `scripts/peq-follow-upstream.ps1` and
`.github/workflows/peq-follow-upstream.yml` replay the PEQ commits onto the newest Limusic release
and build the portable ZIP from it (see `docs/PEQ.md`, "Following Limusic releases").

| Check | Result |
|---|---|
| Replay onto v1.5.0-rc.3 (26 commits from v1.5.0-rc.2) | applies cleanly; pin and README updated; bundle and patch written |
| On the replayed tree: `cargo check --locked -p limusic-app` | builds |
| On the replayed tree: `cargo test --locked -p limusic-app --lib -- peq autoeq` | 21 passed |
| On the replayed tree: `pnpm check`, `pnpm test` (ui) | 0 errors; 34/34 |
| Run again on the result | "already on v1.5.0-rc.3", exit 0 |
| A made-up upstream tag that edits a line the PEQ changes | stops at the first PEQ commit, names `crates/player/src/lib.rs`, leaves the branch as it was, exit 2, summary written |
| Workflow file | parses as YAML; not run here (needs GitHub) |
| PowerShell wrapper | not run here (no PowerShell on Linux) |

## Limusic 1.5.0-rc.5 and Swap L/R (2026-12-03)

The follow-upstream run for v1.5.0-rc.5 stopped: replayed commit by commit, the spectrum commit
(598f0e48, removed again two commits later) clashed with rc.5 in `Cargo.lock` and
`src-tauri/Cargo.toml`. The PEQ as a whole has no such clash, so the script now tries the whole
series as one change when a single commit clashes, and only reports a conflict when that fails too.

| Check | Result |
|---|---|
| Replay onto v1.5.0-rc.5 | commit by commit stops at 598f0e48; as one change applies cleanly |
| On the replayed tree: `cargo check --locked -p limusic-app` | builds |
| On the replayed tree: `cargo test --locked -p player` | all passed, including the EQ and swap tests |
| On the replayed tree: `cargo test --locked -p limusic-app peq` | passed |
| On the replayed tree: `pnpm check`, `pnpm test` (ui) | 0 errors; all self-checks passed |
| Swap: two different noises, rendered through libmpv to float | left and right exchanged, every sample identical |
| Swap on, then off | bit-identical to never switching it on |
| Swap with the 12-band EQ | identical to the EQ on a file with the channels swapped beforehand |
| Swap on a mono file | plays; same output as without the swap |
| Swap and other effects | `@swap` before `@peq`; pitch kept; EQ changes keep the swap; off restores the old chain exactly |
| Panel switch (mock harness, light and dark) | toggles, writes `swap_channels`, no console errors |
