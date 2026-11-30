# Roadmap

Swiftly Engine is a self-hosted media server written in Rust. It is in early development and nothing is released yet.
This page lists what is planned, what is in progress and what is done. It has no dates: we ship when it works.

Last reviewed: 2026-11-30

## Planned

- Library scanner that finds your movies and series quickly, keeps their identity when files are renamed or moved, and makes titles searchable within seconds.
- Swiftly API as the primary interface: changes-only sync, live library updates over WebSocket, a playback plan in one call and Quick Connect.
- Jellyfin-compatible API for more apps and Seerr: users, API keys, search, filters, favourites and played marks.
- API keys and watch progress that follows you across devices.
- Web interface for browsing, playing and administering the server, with a short guided setup.
- Streaming that plays almost anything: direct play, remuxing and hardware-assisted transcoding with subtitles.
- Built-in media requests with Radarr and Sonarr.
- Docker image for several CPU architectures, simple Compose templates, backups and an import of users and watch history from Jellyfin.

## In progress

- Storage and library scanner.

## Done

- Project skeleton: workspace, data contracts, test kit and a synthetic test library generator.
- Security checks in CI (dependency audit, secret redaction).
- Jellyfin-compatible sign-in (passwords, Quick Connect), library browsing, series and episodes, direct play with seeking and watch progress, so a Jellyfin client can connect and play.
- File name recognition for movies, series, seasons, extras and music, tested against more than 500 real-world names.
- Metadata and artwork: the running server fills titles, plots, genres and cast from NFO files and local images after every scan, adds TMDB with your own key, and serves resized images from a size-limited cache.
