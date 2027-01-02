# Developing Swiftly Engine

## Setup

You need:

- Rust through [rustup](https://rustup.rs). `rust-toolchain.toml` pins the version (2024 edition); `rustup` installs it on first use.
- A C compiler: SQLite, libwebp, zstd and the TLS library are built from source. The server does not link OpenSSL.
- Node.js 22.22.2 or newer, 24.15 or newer, or 26, for the web UI. The checks on GitHub use 22.
- `ffmpeg` and `ffprobe`, for playback and the tests. Without them many tests skip themselves, and `scripts/ci.sh` fails.
- For `scripts/ci.sh` also `python3` and `cargo install cargo-deny --locked`. `cargo-nextest` and `cargo-audit` are used when they are there.

On Debian or Ubuntu:

    sudo apt-get install build-essential pkg-config libssl-dev ffmpeg python3

`pkg-config` and `libssl-dev` are in this list because the checks on GitHub install them too. On a Mac: `xcode-select --install`, then `brew install ffmpeg node`.

## Run it

**The quick way:** `./dev doctor` says what is missing on this computer, `./dev run` does all of the steps below. What to do when it does not start is in
[CONTRIBUTING.md](CONTRIBUTING.md#if-it-does-not-start). By hand it goes like this:

From the root of the checkout. Everything the server writes goes to `target/dev`, which git ignores.

1. A folder with one small film, so there is something to play:

        mkdir -p "target/dev/media/Movies/Test Film (2020)"
        ffmpeg -f lavfi -i testsrc=duration=60:size=1280x720:rate=25 -f lavfi -i sine=duration=60 \
          -c:v libx264 -pix_fmt yuv420p -c:a aac "target/dev/media/Movies/Test Film (2020)/Test Film (2020).mp4"

2. The web UI, which the server embeds:

        (cd web && npm ci && npm run build)

3. The server:

        SWIFTLY_CONFIG_DIR="$PWD/target/dev/config" SWIFTLY_CACHE_DIR="$PWD/target/dev/cache" \
        SWIFTLY_MEDIA_DIR="$PWD/target/dev/media" \
        SWIFTLY_FFMPEG="$(command -v ffmpeg)" SWIFTLY_FFPROBE="$(command -v ffprobe)" \
        SWIFTLY_ADMIN_USER=dev SWIFTLY_ADMIN_PASSWORD=only-for-testing \
        SWIFTLY_DISCOVERY=false SWIFTLY_PUBLISHED_URL=http://localhost:5173 \
        cargo run -p engine-server

4. When the log says "is ready", open <http://localhost:8096> and sign in as `dev`.

The server listens on every network interface of the computer, so use this password for nothing else. `SWIFTLY_PORT` changes the port. To see the first setup instead,
leave out the two `SWIFTLY_ADMIN_` variables and start with an empty config folder; the setup key is in `target/dev/config/setup-token`.
A build from source has no TMDB key, so titles stay without posters and plots until you enter your own in the settings.

**Working on the web UI:** leave the server running and start `npm run dev` in `web/`. The page is on <http://localhost:5173>, changes show at once, and
requests go to the server on port 8096 (`ENGINE_URL=http://127.0.0.1:<port>` for another one). The server accepts changes and live updates only from its own address
and from `SWIFTLY_PUBLISHED_URL`, so that has to be the address in your browser.

## Check it

- Server: `bash scripts/ci.sh`. It runs `cargo fmt --check`, `cargo clippy -D warnings`, the security greps, `cargo deny`, the tests and the dependency rules.
- Web UI: `npm run check` in `web/` (types, styles, unit tests), then `npm run build`. `scripts/ci.sh` does not do this, and the checks on GitHub only build it.
- `unsafe` code is forbidden in every crate, and `unwrap` is denied by lint.

### On a Mac

Two tests in `crates/engine-server/tests/it` are known to fail there. Both pass on Linux, and neither points to a fault in the server:

- `livetv_play::a_playlist_with_segments_on_another_host_plays` uses `127.0.0.2` as a second host. Linux answers on every `127.x.x.x` address, macOS only on
  `127.0.0.1`, so the connection times out.
- `sound_out::sound_the_app_plays_is_copied_beside_a_converted_picture` makes a stereo film with 448 kbit/s of AAC and expects more than 380 in the copy. The encoder
  of a newer ffmpeg (seen with 9.0.2 from Homebrew) writes only about 250, so the film itself is too small before the server touches it.

`scripts/ci.sh` stops at them. To see all other results, run `cargo test --workspace --no-fail-fast`. Some tests are for Linux only and are not built on a Mac; the
checks of a pull request run on Linux.

## Layout

The server is a Cargo workspace. Dependencies only point downwards in this list; the first group has no dependency on the
engine at all.

| Crate | Purpose |
| --- | --- |
| `swiftly-proto` | Wire types for both APIs (the Jellyfin format and `/swiftly/v1`), ids, enums |
| `swiftly-naming` | File name parser and its rule table, no I/O |
| `engine-domain` | Domain types, repository traits and ports, no I/O |
| `engine-db` | SQLite storage, migrations, writer and reader pool, repositories, full-text search, backups |
| `engine-scan` | Library walker, fingerprints, watcher, scan pipeline |
| `engine-media` | Fast container header reader and ffprobe wrapper |
| `engine-meta` | Metadata providers, NFO files, local images, matching |
| `engine-images` | Image resize, encode and cache, blurhash |
| `engine-ffmpeg` | ffmpeg process supervisor, hardware detection, HLS and transcoding |
| `engine-auth` | Passwords, tokens, Quick Connect, API keys, rate limits |
| `engine-hub` | Live events: fan-out, sockets and their limits |
| `engine-livetv` | Live TV: M3U, XMLTV and HDHomeRun |
| `engine-subtitles` | Subtitle search and download at OpenSubtitles |
| `engine-import` | The move from Jellyfin, Emby and Plex |
| `engine-notify` | Webhooks: targets, events, delivery with retry |
| `engine-plugins` | Plugins: sandbox, guarded network, install and update ([docs/plugins.md](docs/plugins.md)) |
| `engine-scrobble` | ListenBrainz and Last.fm |
| `engine-update` | Signed update manifest, version rules and the launcher |
| `engine-requests` | Media requests, Radarr and Sonarr clients |
| `engine-core` | Service layer with the use cases the APIs call, the playback plan among them |
| `engine-api-jellyfin` | Jellyfin-compatible HTTP adapter |
| `engine-api-swiftly` | `/swiftly/v1` HTTP adapter |
| `engine-api-opensubsonic` | OpenSubsonic adapter under `/rest` |
| `engine-api-seerr` | Seerr-compatible adapter under `/api/v1` |
| `engine-web` | Embedded web UI |
| `engine-server` | The `swiftly-engine` binary: CLI, config, start-up checks, runtime |
| `engine-testkit` | In-memory fakes, synthetic libraries, golden test harness |
| `engine-db-shim` | Tests only: runs the contract tests of `engine-testkit` against SQLite |
| `engine-bench` | Library generator and performance measurements |

The web UI source lives in `web/`. The Docker build builds it itself (a node stage runs `npm ci` and `npm run build`), so `docker build .` from a clean checkout serves a working `/web/`. For a local `cargo build`, run `cd web && npm ci && npm run build` first; it writes `crates/engine-web/dist/`, which is not committed. `vendor/` holds a few small crates shared with other Swiftly projects, updated only with
`scripts/sync-player-crates.sh`.

## Built-in TMDB key

The release image carries a TMDB key like Seerr does. It is never in git, an `ARG` or an image layer: the build reads it from the secret `tmdb_key` (`podman build --secret id=tmdb_key,src=<file>`; the release workflow passes the repository secret `TMDB_KEY`), the Dockerfile exports it as `SWIFTLY_TMDB_BUILTIN_KEY` for the cargo step only, and `option_env!` compiles it in. A build without the secret has no built-in key and says so; with `--build-arg REQUIRE_TMDB_KEY=1`, as in a release, it stops instead. `scripts/check-tmdb-key.sh` decides what counts as a key: a placeholder is treated like none, TMDB itself is not asked. Order at run time: environment or key file, then the key saved on the settings page, then the built-in one (`engine-server/src/meta.rs`, `pick_key`).

## Multi-arch image (amd64 + arm64)

The `Dockerfile` builds both `linux/amd64` and `linux/arm64`. The Rust build always runs natively on the build host and cross-compiles with `gcc-aarch64-linux-gnu` (selected by `TARGETARCH`); only the runtime stage (apt, jellyfin-ffmpeg7, which Jellyfin publishes for arm64 under the same version) runs under the target platform. Running an arm64 stage on an amd64 host needs qemu-user-static registered in binfmt_misc with flags `POCF`.

Per-arch images:

    podman build --format docker --platform linux/arm64 --target runtime --build-arg VERSION=<tag> -t localhost/swiftly-engine:<tag>-arm64 .
    podman build --format docker --platform linux/amd64 --target runtime --build-arg VERSION=<tag> -t localhost/swiftly-engine:<tag>-amd64 .

A multi-arch manifest by hand (releases get theirs from the release workflow):

    podman manifest create swiftly-engine:<tag>
    podman manifest add swiftly-engine:<tag> localhost/swiftly-engine:<tag>-amd64
    podman manifest add swiftly-engine:<tag> localhost/swiftly-engine:<tag>-arm64
    podman manifest push --all swiftly-engine:<tag> docker://<registry>/swiftly-engine:<tag>

Rootless podman test run: add `--userns=keep-id --user 1000:1000`, otherwise `/config` is not writable.

## Releasing

`.github/workflows/release.yml` does everything after a tag `v<version>` (`v0.1.0-beta.1`): it checks that nothing is missing, builds the image once
on an amd64 and once on an arm64 machine, starts and checks it there, copies exactly these two images (same digests) to `<version>` and the moving tag (`beta` for a beta, `latest` for a final version) and creates the release page.
A manual run (`gh workflow run release.yml`) rehearses all of it without publishing. Servers read
that page once a day to find a new version: the tag, `prerelease`, `draft`, the address, the date and the files. A server that runs a
beta follows betas, one that runs a final version does not.

Before the tag:

1. The version in `Cargo.toml`, `crates/swiftly-proto/Cargo.toml` and `Cargo.lock`; a section `## <version>` with text in `CHANGELOG.md` (it becomes the release page).
2. `tag` and the two app versions in `deploy/templates/spec.yml`, then `python3 scripts/gen-templates.py`.
3. The repository secret `TMDB_KEY` exists. Without it, or with a placeholder in it, the workflow stops before the first build.
4. The repository variable `UPDATE_PUBKEY` exists (next section). Without it the workflow only warns.

The tag belongs on the commit that is on GitHub's `main` (the published snapshot), never on a commit of a local working history: a pushed tag takes
the whole history behind it along.

After the very first release the package on ghcr.io is private. The job "release page" stops there and says so: set the package to public
(Package settings > Change visibility), then run that job again. The page never announces an image that nobody can pull.

### Update key

The update inside the container (`crates/engine-update`) accepts a program only when `manifest.json` is signed with an ed25519 key. The image carries
the public half; the private half signs releases and never enters the repository, a secret of the repository or an image. Setting it up, once, by the owner:

1. On the owner's own computer, in a folder that no repository and no cloud folder contains (OpenSSL 3):
   `openssl genpkey -algorithm ed25519 -out swiftly-engine-update.key`, then `chmod 600 swiftly-engine-update.key`.
2. The public half as 64 hex characters: `openssl pkey -in swiftly-engine-update.key -pubout -outform DER | tail -c 32 | xxd -p -c 32`.
3. On GitHub: Settings > Secrets and variables > Actions > Variables > New repository variable, name `UPDATE_PUBKEY`, value from step 2.
   It is public, so it is a variable and not a secret.
4. Keep a copy of the private file offline. When it is lost, installed servers accept no update any more until they get a newer image by hand.

The next tag builds it in. Servers that run an image from before need one last update by hand.

With every release, when the workflow is green, on the owner's computer (`gh` signed in, OpenSSL 3):

`scripts/sign-update.sh <version> <path to swiftly-engine-update.key>`

The workflow puts the program of each platform and `manifest.json` on the release page. The script fetches them, checks them against each other,
signs and adds `manifest.json.sig`. Until then servers show the new version without a button. `deploy/update-min-image` names the oldest image a
program runs on: raise it to the new version in the same commit that changes what the image brings besides the program (ffmpeg, system libraries,
the launcher). Servers with an older image are then told to get the new image.

The whole way without a container, against an imitated release server on 127.0.0.1: `scripts/lab/self-update-local.py`.

## Tests

- Unit tests per crate with `cargo test`.
- Golden tests for the file name parser; every rule change is its own commit with the reason.
- Property tests (`proptest`) for naming, fingerprints and id stability.
- Database tests against migrations from older schema versions, plus query plan checks.
- API contract tests per client and recorded Jellyfin responses for field-by-field comparison.
- A scan benchmark on generated libraries of 10,000 and 100,000 titles.
