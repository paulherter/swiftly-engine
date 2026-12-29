# Third-party notices

The web player ships two libraries that draw subtitles. Both are loaded in the browser only when a title with that subtitle format is played.

## JASSUB 2.5.38 (ASS/SSA subtitles)

- Code: MIT, Copyright (c) 2021-2022 JASSUB contributors, Copyright (c) 2017-2021 JavascriptSubtitlesOctopus contributors. https://github.com/ThaUnknown/jassub
- The package also ships a WebAssembly build (`jassub-worker.wasm`, `jassub-worker-modern.wasm`) of libass and its dependencies. The package's licence expression is: `LGPL-2.1-or-later AND (FTL OR GPL-2.0-or-later) AND MIT AND MIT-Modern-Variant AND ISC AND NTP AND Zlib AND BSL-1.0`. The parts:
  - libass: ISC. HarfBuzz: MIT. FreeType: FreeType License (FTL). Fontconfig: MIT-Modern-Variant.
  - FriBidi: LGPL-2.1-or-later.
- The LGPL part (FriBidi) is inside the `.wasm` files. They stay separate, unmodified files next to the scripts (they are not merged into our JavaScript), so a user can replace them. Source of the exact build: the JASSUB repository at the tagged release 2.5.38 (https://github.com/ThaUnknown/jassub) and the library sources it names.
- Fit with this project's licence (MPL-2.0): fine. Permissive parts are compatible; the LGPL part is shipped as a separate replaceable file with its source named here. Legal review before a public release is still advised for the combined notice.

## libpgs-js 0.9.0 (PGS picture subtitles)

- MIT, Copyright (c) 2024 David Schulte. https://github.com/Arcus92/libpgs-js
- Pure JavaScript, no native or WebAssembly part. Fit with MPL-2.0: fine.

## hls.js

- Apache-2.0. https://github.com/video-dev/hls.js

Fonts that a movie file carries inside are sent to the viewer's own browser for that viewer's playback of that file only. They are not stored in the web bundle and are not redistributed.

## FFmpeg audio decoders (optional side-audio build, not shipped by default)

- Only present when someone builds `web/decoders/build.sh`; the engine and the web page work without it. The output is `audio-decoder.js` + `audio-decoder.wasm`, a separate, replaceable file next to the page.
- Code: FFmpeg libavformat, libavcodec, libavutil, libswresample, configured without `--enable-gpl` and without `--enable-nonfree`, with only the Matroska demuxer and the AC-3, E-AC-3, DTS, TrueHD and MLP decoders: LGPL-2.1-or-later. https://ffmpeg.org (the tarball and its SHA-256 are named in the build output; the build script and `shim/audio_decoder.c` are the corresponding build instructions).
- Fit with this project's licence (MPL-2.0): fine, as for FriBidi above: the LGPL library stays a separate file a user can rebuild or swap. The engine's default path (server AAC) does not ship these decoders to the browser.
