# Third-party notices for Limusic PEQ (portable)

Limusic is free software under the GNU General Public License, version 3 (`LICENSE-Limusic-GPL-3.0.txt`).
This package also contains or links the components below. Their licenses apply to them. The
package as a whole is distributed under the GPL, because `libmpv-2.dll` is a GPL build.

## libmpv-2.dll (mpv and FFmpeg)

| | |
|---|---|
| File SHA-256 | `5c876d79e070529128331591b48f87846fb30557f19c11280df9c6ee9b6dbafa` |
| mpv | `v0.41.0-744-g304426c39`, built with the `gpl` feature, so GPL-2.0-or-later |
| FFmpeg | `N-124930-g2576e0943`, linked statically into the DLL |
| Built by | shinchiro/mpv-winbuild-cmake, build of 2026-06-10 |
| Repackaged by | upstream Limusic: `libmpv-2-x86_64-20260610-git-304426c.7z` on the Limusic `deps` release, archive SHA-256 `af708edcdf6ed12ac7b2bb31b4cbeba0bf7d4eef345a715ef5de782c0ddd6671` |

**Corresponding source.** The DLL is unmodified. Its source is:

- mpv at commit `304426c39`: https://github.com/mpv-player/mpv
- FFmpeg at commit `2576e0943`: https://git.ffmpeg.org/ffmpeg.git
- The build recipe and the exact versions of every bundled library: https://github.com/shinchiro/mpv-winbuild-cmake

If you pass this package on, the GPL requires that you also make this source available, or pass on
a written offer for it. Pointing to the locations above is enough only while they keep serving
those exact versions. Keeping your own copy of the source is the safe choice.

mpv reports these features enabled in this build:
`amf cplugins cuda-hwaccel d3d11 direct3d dvdnav ffmpeg ffnvcodec gl gpl iconv javascript jpeg
lcms2 libarchive libass libavdevice libbluray libplacebo luajit openal rubberband shaderc sixel
spirv-cross uchardet vapoursynth vulkan wasapi zimg zlib` (abridged; the full list is in the DLL).

The libraries behind those features, and the licenses their projects publish, include: libass
(ISC), libplacebo (LGPL-2.1-or-later), LuaJIT (MIT), Rubber Band (GPL-2.0-or-later), zimg (WTFPL),
Little CMS (MIT), libarchive (BSD-2-Clause), libbluray (LGPL-2.1-or-later), libdvdnav and libdvdread
(GPL-2.0-or-later), uchardet (MPL-1.1, GPL-2.0 or LGPL-2.1), shaderc and SPIRV-Cross (Apache-2.0),
OpenAL Soft (LGPL-2.0-or-later), SDL2 (Zlib), libjpeg-turbo (IJG and BSD-3-Clause), zlib (Zlib),
libiconv (LGPL-2.1-or-later), the Vulkan loader (Apache-2.0), nv-codec-headers (MIT) and AMF (MIT).
FFmpeg's own build includes further codec libraries. The build recipe above lists them with their
versions. This list was written by hand from the feature list and is not a complete inventory.

## limusic.exe

`limusic.exe` is Limusic with the parametric EQ added, built from the source recorded in
`BUILD-INFO.json`. It statically links:

- The Rust crates listed in `rust-crates.tsv` (name, version, license, repository), generated
  from `Cargo.lock`. The list covers every platform, so it includes some crates that Windows does
  not use. Notable among them: Tauri (MIT or Apache-2.0); `v8`/rusty_v8 (MIT), which contains V8
  (BSD-3-Clause) and ICU (Unicode-3.0); and SQLite via rusqlite (public domain).
- The JavaScript packages of the user interface listed in `npm-packages.json`, generated from
  `pnpm-lock.yaml`.
- The IPADIC Japanese dictionary (mecab-ipadic 2.7.0-20070801), compiled in by `lindera-ipadic`
  for lyrics romanization. It is under the NAIST/IPADIC license, a BSD-style license that requires
  this notice to be kept with copies.

## vcruntime\ (Microsoft Visual C++ runtime)

`vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll` and `msvcp140_1.dll`, copied from the
Visual Studio redistributable folder of the machine that built the ZIP (versions in
`BUILD-INFO.json`, `vcRuntime`). They are Microsoft redistributable files under the Visual Studio
license terms, shipped as upstream Limusic's installer ships them. Only karaoke loads them.

## Not included

The Microsoft Edge WebView2 Runtime is part of Windows or installed separately by the user. It is
not part of this package.

Karaoke downloads ONNX Runtime and its separation models on first use, as upstream Limusic does.
They are stored in the app's data folder, not in this package.
