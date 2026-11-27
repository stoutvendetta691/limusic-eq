# Limusic PEQ, portable for Windows x64

This is an unofficial build of [Limusic](https://github.com/SimoHypers/limusic) 1.5.0-rc.2 with a
parametric equalizer (PEQ) added. It runs from a folder, needs no installer and no administrator
rights, and does not update itself. It is not made or supported by the Limusic authors.

## What you need

- Windows 11, 64-bit. This build has not been tested on Windows 10.
- The Microsoft Edge WebView2 Runtime (Evergreen). Windows 11 includes it. If Limusic shows no
  window, see "Troubleshooting".

## Check the download

Keep the `.sha256` file next to the ZIP and compare the two in PowerShell:

```powershell
Get-FileHash .\Limusic-PEQ-win-x64-portable.zip -Algorithm SHA256
Get-Content .\Limusic-PEQ-win-x64-portable.zip.sha256
```

The two hashes must be the same. If they differ, download the ZIP again.

## Unpack and start

1. Unpack the ZIP into a folder you can write to, such as `Documents\Limusic-PEQ`. Do not run it
   from inside the ZIP.
2. Double-click `limusic.exe`. `libmpv-2.dll` and the `vcruntime` folder must stay in the same
   folder. `vcruntime` holds the Microsoft Visual C++ runtime, which only karaoke uses.

**First start.** Windows marks downloaded files. Because this build is not code-signed, Windows
SmartScreen may show "Windows protected your PC". If the download is one you trust and your
organization allows it, choose **More info**, then **Run anyway**. You can also remove the mark
before unpacking: right-click the ZIP, choose **Properties**, tick **Unblock** and press **OK**.

**If Windows blocks it.** Smart App Control, AppLocker and Windows Defender Application Control
(WDAC) can refuse unsigned apps outright. Nothing in this package changes or gets around those
settings. On a managed PC, ask your IT department whether they can allow it. This build is not
guaranteed to run under any application control policy.

**Optional check.** `verify-portable.ps1` in the folder checks the files, Windows version and
WebView2, shows the Smart App Control and AppLocker state, starts Limusic once for a few seconds,
and writes `verify-report.txt`. It changes no settings. To run it:

```powershell
powershell -ExecutionPolicy Bypass -File .\verify-portable.ps1
```

`-ExecutionPolicy Bypass` applies to that one command only. If your organization does not allow
scripts, skip it. The checks above cover the same ground by hand.

## Using the parametric EQ

The quickest way in is the **EQ** button in the player bar, next to Tempo, Pitch & Reverb. It
lights up while an EQ preset is on. The same presets are also in **Settings > Playback > Parametric
EQ**, and behind the **Parametric EQ…** button at the bottom of the **Tempo, Pitch & Reverb**
dialog.

### The graph

The EQ panel draws the selected preset as dots on a graph. The bold line is the total curve, what
you hear, including the preamp; it turns red where it goes above 0 dB, where loud music can clip.

- **Drag a dot** left or right to change its frequency, and up or down to change its gain. Hold
  **Shift** to move it in one direction only. You hear the change while you drag. A plain click
  only selects a dot; it does not move it.
- **Hover** over a dot, or near it, to see its type, frequency, gain and Q.
- **Scroll on a dot** to make it narrower (scroll up) or wider (scroll down). This is its Q.
- **Double-click** an empty spot to add a band there. Select a dot and press **Delete** to remove
  it. Arrow keys move a selected dot; hold Shift for bigger steps.
- Below the graph, the selected band can be switched between **Peak**, **Low shelf** and **High
  shelf**, and has a frequency field, a gain slider and field, a Q slider and field, an on/off
  switch and a delete button.
- The small knob on the left edge of the graph is the **preamp** (vol). If the curve boosts
  anything, a green **recommended** level appears; **Use** sets the preamp to it.
- Changes are not saved on their own. While you tweak, a bar under the graph says there are
  unsaved changes (and the EQ button shows a small amber dot). **Save** keeps them in the preset;
  **Save as new** keeps them as a copy named after it ("FT1 2", or "Bass 3" after "Bass 2") and
  leaves the preset as it was; **Discard** goes back to the saved version. Picking another preset
  asks first. Unsaved changes
  keep playing across songs, but are lost when Limusic closes.
- To keep a copy instead, type a new name and choose **Save as new**. **Reset all** puts every
  band back to 0 dB. **Export .txt** saves the preset as an Equalizer APO-style file.
- With no preset yet, the graph starts flat. Moving the first dot creates a preset called
  **Custom** and switches the EQ on.
- **Spectrum** (the switch under the graph) shows what Limusic is playing, after the EQ, behind
  the curve. It needs Windows 10 version 2004 or later, runs only while the panel is open, and
  sees only Limusic's own sound.

### AutoEQ

Type your headphone model in the **AutoEQ** search box in the EQ panel. Results come from the
AutoEQ project's collection of headphone corrections, with who measured each one. Pick one to see
a preview, then choose **Import and select**. This needs an internet connection to
raw.githubusercontent.com. The imported preset is yours to edit like any other.

The EQ starts off and ships with no presets. The status line reads:

- **Off**: the EQ is switched off, or no preset is selected.
- **Off (waiting for audio to confirm)**: the EQ is ready, but no audio has played through it
  yet. It changes to Active once a track plays.
- **Active: name**: the named preset is applied to everything Limusic plays.
- **Error: reason**: the EQ could not be applied and is not in effect. Playback continues without
  it.

The EQ is the last step before the output. It comes after volume normalization, tempo, pitch and
reverb, so those effects do not change how it sounds.

### Importing a preset

Use **Import .txt…** and choose an Equalizer APO-style text file. Limusic shows a preview first,
and nothing changes until you choose **Import and select**. Lines it cannot read are listed with
their line numbers, and then nothing is imported.

Supported lines:

```
Preamp: -6.5 dB
Filter 1: ON PK Fc 1000 Hz Gain -3.0 dB Q 1.41
Filter 2: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.71
Filter 3: OFF HSC Fc 10000 Hz Gain 2.0 dB Q 0.71
```

- `PK` (also written `PEQ`) is a peak filter. `LSC` and `HSC` are low and high shelves with a Q,
  with `Fc` as the shelf's center frequency.
- Use a point for decimals (`1.5`, not `1,5`).
- Limits: frequency 1 to 100,000 Hz, gain -30 to +30 dB, Q 0.05 to 50, preamp -60 to +12 dB,
  up to 32 filters, file size up to 256 KB.
- Not supported, and refused rather than guessed: `BW Oct` widths; `LS` and `HS` in any form,
  with or without a Q; fixed-slope shelves such as `LSC 12dB`; low-pass, high-pass, notch and
  other filter types; and `Channel:`, `Include:` and other commands. Do not rename `LS` to `LSC`
  to get a file in: the two may not mean the same frequency.

### Example: oratory1990's HE400se preset

oratory1990 publishes the HIFIMAN HE400se correction (Harman AE/OE 2018 target) as a PDF, not as a
`.txt` file. To use it, create a text file such as `HE400se.txt` in Notepad, type the values from
the PDF's table in this form, and import it. These are the values from the PDF dated 23 May 2022.
Check them against your copy of the PDF before you use them:

```
Preamp: -9.3 dB
Filter 1: ON LSC Fc 30 Hz Gain 3.8 dB Q 0.71
Filter 2: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.71
Filter 3: ON PK Fc 600 Hz Gain 0.4 dB Q 1.40
Filter 4: ON PK Fc 950 Hz Gain -2.3 dB Q 1.40
Filter 5: ON PK Fc 1900 Hz Gain 7.0 dB Q 1.20
Filter 6: ON PK Fc 2950 Hz Gain -1.2 dB Q 3.50
Filter 7: ON PK Fc 8000 Hz Gain -1.0 dB Q 6.00
Filter 8: ON HSC Fc 10000 Hz Gain 1.0 dB Q 0.71
```

The PDF's "low shelf" and "high shelf" rows become `LSC` and `HSC`, and its "peak" rows become `PK`.

### Editing, saving and reverting

- Change the preamp or any filter, then press **Enter** or click elsewhere to apply it. A value
  outside the limits is refused with a message. It is never quietly changed.
- **Save as…** keeps your edits as a new preset. **Revert to imported** brings an imported preset
  back to the file as it was imported.
- **Headroom.** If a preset boosts the signal above 0 dB, Limusic warns that loud passages can
  clip and suggests a preamp. It never changes the preamp by itself. Choose **Use X dB** to apply
  the suggestion. The EQ adds no limiter.
- **High frequencies.** A filter at or above half of a track's sample rate cannot be applied to
  that track. For that track Limusic turns the whole EQ off and says so, instead of playing a
  partly applied curve.

### Turning it off

Use the switch at the top of the Parametric EQ section. The status reads **Off**, and audio plays
exactly as it does without the EQ.

## Where Limusic keeps its data

- `%APPDATA%\com.limusic.peq.portable`: settings, EQ presets, library database, logs.
- `%LOCALAPPDATA%\com.limusic.peq.portable`: WebView2 data (cache, cookies, sign-in).

These names differ from an installed Limusic, so the portable app neither reads nor changes an
installed Limusic's data, and you can use both. Limusic is not meant to write into its own folder,
and `verify-portable.ps1` checks that it does not.

**To remove Limusic PEQ**, close it, then delete its folder and the two folders above.

If saved EQ settings are ever damaged, Limusic keeps a copy of the damaged data, goes back to the
last good copy with the EQ off, and shows a notice in the Parametric EQ section.

## Updates

This build does not check for or install updates. Checking for updates in Settings says so. To
update, download a newer ZIP, unpack it to a new folder, and delete the old folder. Your data stays
in the folders listed above.

## What differs from the official Limusic

- The parametric EQ, with the graph panel in the player bar and AutoEQ search.
- No self-update, and a separate app ID (`com.limusic.peq.portable`) and data folders.
- Last.fm scrobbling works only if whoever built the ZIP supplied Last.fm API keys (a
  `src-tauri\lastfm.keys` file, the same mechanism as upstream). Official releases get them from
  the project's CI. `BUILD-INFO.json` says whether this build has them (`lastFmKeys`). Without
  them, scrobbling says it is not configured.
- Like the official release, the app carries a table of YouTube player settings and refreshes it
  while running. Here it comes from a pinned snapshot of the same registry, recorded in
  `BUILD-INFO.json` (`cipherRegistry`).

## Troubleshooting

- **No window appears, or Limusic closes at once.** Check that the WebView2 Runtime is installed:
  look for "Microsoft Edge WebView2 Runtime" under Settings > Apps. If it is missing, install the
  Evergreen runtime from Microsoft's WebView2 page. Its per-user installer needs no administrator
  rights, unless your organization blocks it. `verify-portable.ps1` checks this too.
- **"The code execution cannot proceed because libmpv-2.dll was not found"**, or exit code
  `0xC0000135`: put `libmpv-2.dll` back next to `limusic.exe`. Unpack the whole ZIP again if needed.
- **"This app has been blocked by your system administrator"**, or Smart App Control blocked it:
  see "If Windows blocks it" above.
- **EQ status shows Error.** The reason is shown after "Error:". Playback continues without the
  EQ. Choose another preset or edit the filter the message names.
- **AutoEQ search shows an error.** It needs to reach raw.githubusercontent.com. Check the
  connection, or a firewall or proxy that blocks it. Importing a `.txt` file works offline.
- **No sound.** Turn the EQ off. If sound comes back, check the preamp. Very low values such as
  -60 dB are close to silent.

## Licenses

Limusic is GPL-3.0. `libmpv-2.dll` contains mpv and FFmpeg built with GPL components, so this
package as a whole is distributed under the GPL. See the `licenses` folder:
`THIRD-PARTY-NOTICES.md` explains where to get the corresponding source code, and
`rust-crates.tsv` and `npm-packages.json` list the libraries compiled into `limusic.exe`.
`BUILD-INFO.json` records exactly what this ZIP was built from.
