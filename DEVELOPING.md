# Developing Swiftly Engine

## Setup

- Rust 1.99 or newer with the 2024 edition. `rust-toolchain.toml` pins the toolchain; `rustup` installs it on first use.
- `scripts/ci.sh` runs everything a change has to pass: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo deny`,
  `cargo test` and, once the web UI exists, its type check and build.
- `unsafe` code is forbidden in every crate, and `unwrap` is denied by lint.

## Layout

The server is a Cargo workspace. Dependencies only point downwards in this list; the first group has no dependency on the
engine at all.

| Crate | Purpose |
| --- | --- |
| `swiftly-proto` | Wire types for both APIs (the Jellyfin format and `/swiftly/v1`), ids, enums |
| `swiftly-naming` | File name parser and its rule table, no I/O |
| `swiftly-playplan` | Playback plan, reason codes, device capability schema, codec tables |
| `engine-domain` | Domain types, repository traits and ports, no I/O |
| `engine-db` | SQLite storage, migrations, writer and reader pool, repositories, full-text search, backups |
| `engine-scan` | Library walker, fingerprints, watcher, scan pipeline |
| `engine-media` | Fast container header reader and ffprobe wrapper |
| `engine-meta` | Metadata providers, NFO files, local images, matching |
| `engine-images` | Image resize, encode and cache, blurhash |
| `engine-ffmpeg` | ffmpeg process supervisor, hardware detection, HLS and transcoding |
| `engine-auth` | Passwords, tokens, Quick Connect, API keys, rate limits |
| `engine-jobs` | Job scheduler and event bus |
| `engine-requests` | Media requests, Radarr and Sonarr clients |
| `engine-core` | Service layer with the use cases both APIs call |
| `engine-api-jellyfin` | Jellyfin-compatible HTTP adapter |
| `engine-api-swiftly` | `/swiftly/v1` HTTP adapter |
| `engine-web` | Embedded web UI |
| `engine-server` | The `swiftly-engine` binary: CLI, config, start-up checks, runtime |
| `engine-testkit` | In-memory fakes, synthetic libraries, golden test harness |
| `engine-bench` | Library generator and performance measurements |

The web UI source lives in `web/`. `vendor/` holds a few small crates shared with other Swiftly projects, updated only with
`scripts/sync-player-crates.sh`.

## Tests

- Unit tests per crate with `cargo test`.
- Golden tests for the file name parser; every rule change is its own commit with the reason.
- Property tests (`proptest`) for naming, fingerprints and id stability.
- Database tests against migrations from older schema versions, plus query plan checks.
- API contract tests per client and recorded Jellyfin responses for field-by-field comparison.
- A scan benchmark on generated libraries of 10,000 and 100,000 titles.
