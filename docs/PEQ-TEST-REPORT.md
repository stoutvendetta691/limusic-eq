# Parametric EQ: test report

**Date:** 2026-11-04, revised 2026-11-05 after the delivery review (see "Review fixes")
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
| 8 | Live changes, 30-minute session | Partial | Changes apply without restart (tested through the player API). The 30-minute listening test needs a person and a Windows PC. |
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
5. UI review at 900×620 and 1200×800, light and dark, 100% and 150% scaling, keyboard-only editing.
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
