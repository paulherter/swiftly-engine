# Roadmap

Swiftly Engine is a self-hosted media server written in Rust. It is in early development and nothing is released yet.
This page lists what is planned, what is in progress and what is done. It has no dates: we ship when it works.

Last reviewed: 2026-11-30

## Planned

- Library scanner that finds your movies and series quickly, keeps their identity when files are renamed or moved, and makes titles searchable within seconds.
- Fast, compact storage with full-text search and automatic backups before upgrades.
- Swiftly API as the primary interface: changes-only sync, live library updates over WebSocket, a playback plan in one call and Quick Connect.
- Jellyfin-compatible API, so existing apps and Seerr connect without changes.
- Sign-in with passwords, API keys and Quick Connect, plus watch progress that follows you across devices.
- Metadata and artwork from online providers and local files, with a way to identify titles by hand.
- Web interface for browsing, playing and administering the server, with a short guided setup.
- Streaming that plays almost anything: direct play, remuxing and hardware-assisted transcoding with subtitles.
- Built-in media requests with Radarr and Sonarr.
- Docker image for several CPU architectures, simple Compose templates, backups and an import of users and watch history from Jellyfin.

## In progress

- Storage, library scanner and the first API endpoints.

## Done

- Project skeleton: workspace, data contracts, test kit and a synthetic test library generator.
- Security checks in CI (dependency audit, secret redaction).
- File name recognition for movies, series, seasons, extras and music, tested against more than 500 real-world names.
