---
name: build-and-run
description: Set up, build, run and test Swiftly Engine and its web interface, only the part that changed, with a local server and an invented test film. Use before the first build, to see a change running in the browser, to take pictures, or when a build fails.
---

# Build and run

Run everything from the repository root. `./dev` lists the commands and `./dev doctor` says what is missing on this computer; it installs nothing, so show the person the lines it prints. What lies behind them is in [DEVELOPING.md](../../../DEVELOPING.md). The Rust version is pinned; `rustup` fetches it on the first `cargo` call.

**The cheapest proof first:** `./dev check` (seconds) → `./dev test` → the running server (`./dev run`, and `./dev web` beside it) → `./dev all`, once at the end.

## A server to test with

There is no demo mode; you run the real server with one invented film. `./dev run` makes the film, builds the web interface and starts the server; what it does step by step is in [DEVELOPING.md](../../../DEVELOPING.md#run-it). Then sign in at `http://localhost:8096` as `dev`, password `only-for-testing`. Everything it writes is in `target/dev`, which git ignores.

- Leave it running while you work on the web interface. Never use a real server.
- It has no key for TMDB, so titles have no posters and plots. That is a good test of the page without pictures.
- **More titles:** copy the film. The server finds a new folder by itself, or press the button to read the library again in the settings.

  ```
  cd target/dev/media/Movies
  mkdir -p "A (2001)" && cp "Test Film (2020)/Test Film (2020).mp4" "A (2001)/A (2001).mp4"
  ```

  Names worth having: one letter, a hundred characters, Arabic, Japanese. For a series: `target/dev/media/Shows/Test Show (2021)/Season 01/Test Show S01E01.mp4`.
- **Continue watching** takes only films of five minutes and more: make one with `duration=600` in both places of the `ffmpeg` command.
- **Start again from nothing:** stop the server and give it another folder in `SWIFTLY_CONFIG_DIR` and `SWIFTLY_CACHE_DIR`, for example `target/dev2/config`.

## Which part

| You changed | Build and test |
|---|---|
| `web/` | `./dev web` to look, then `./dev test` |
| one crate in `crates/` | `cargo test -p <crate>`, then start the server again |
| a route or a type of the API | the crate, then `cargo test -p engine-api-swiftly --test it` |
| `design/tokens.json` | `npm run tokens` in `web/`, then as `web/` |
| `deploy/templates/` | `python3 scripts/gen-templates.py` |
| only texts in `web/src/lib/i18n/` | `npm run check` in `web/` |

`./dev test --list` says it for your changes, `./dev test` runs it.

## Web interface

```
cd web
npm ci              # once, about 200 MB
npm run dev         # http://localhost:5173, changes show at once
npm run check       # types, styles, unit tests: half a minute
npm run build       # what the server embeds: about 10 seconds
```

`npm run dev` needs the server on port 8096 next to it. Open exactly `http://localhost:5173`: the server refuses changes and live updates from any other address.

The build changes `crates/engine-web/dist/index.html`. Keep it out of your commit: `git restore crates/engine-web/dist/index.html`.

**Look at both layouts:** a wide window, and 390 px in the browser's device view. More in `.agents/skills/every-device/SKILL.md`.

## Pictures

For before and after, with the server and `npm run dev` running:

```
(cd web && npx playwright install chromium-headless-shell)     # once
./dev picture settings/libraries before
```

It signs in, opens the page and writes `target/dev/pictures/before-wide.png` and `before-phone.png` in a few seconds, without a window. The first word is the part of the address after `#/`. `--answer admin/libraries=long.json` gives the page your own JSON instead of the server's answer, for worst cases and for things your server does not have; `--click "5%"` clicks something first, for example to open a menu; `--locale de-DE` and `--size 640x400` change the browser. GitHub takes pictures when you drop them into the text of the pull request.

## Server

```
cargo build -p engine-server                                # about a minute
cargo test -p engine-core                                   # half a minute
cargo clippy -p engine-core --all-targets -- -D warnings    # 12 seconds
cargo test -p engine-api-swiftly --test it                  # half a minute
cargo fmt --all -- --check                                  # 2 seconds
```

The times are from a fast desktop computer that had built before. The first build takes several times as long.

- One test: `cargo test -p engine-api-swiftly --test it <part of its name>`.
- A new test file needs its `mod` line in the `main.rs` beside it; `check` tells you when it is missing.
- `unsafe`, `unwrap` and `expect` are refused outside tests. Return an error.
- **You added something to the API?** Write the frozen copy again, look at the difference (only added lines), commit it on its own:

  ```
  UPDATE_OPENAPI=1 cargo test -p engine-api-swiftly --test it openapi
  ```

- Everything, as GitHub runs it: `bash scripts/ci.sh`. It takes long the first time.

## When it does not build

| You see | Do |
|---|---|
| A grey page that says the web interface is missing | `(cd web && npm ci && npm run build)`, then start the server again |
| `npm` or Vite asks for another Node.js | install one that fits; the versions are in [DEVELOPING.md](../../../DEVELOPING.md#setup) |
| Saving fails in the browser, reading works | you opened `127.0.0.1` or another port; use the address in `SWIFTLY_PUBLISHED_URL` |
| The C compiler or `cc` is missing | the packages in [DEVELOPING.md](../../../DEVELOPING.md#setup) |
| Port 8096 is in use | `SWIFTLY_PORT=8097` for the server and `ENGINE_URL=http://127.0.0.1:8097` for `npm run dev` |
| The test `openapi` fails | something was removed or renamed in the API. That is not allowed: put it back and add the new one beside it |
| Two tests fail on a Mac | known, both are named in [DEVELOPING.md](../../../DEVELOPING.md#on-a-mac) |
| Another test fails that you did not touch | run it once in a clone without your change; if it is red there too, name it in the pull request |
