# Swiftly Engine

Swiftly Engine is a fast, self-hosted media server written in Rust. It ships as a single Docker container and is built to
serve your movies, series and music to every device in the house without plugins.

- **Its own API.** A clean, versioned HTTP API under `/swiftly/v1` is the primary interface of the server and its web UI.
- **Jellyfin-compatible API.** A second adapter speaks the Jellyfin wire format, so existing apps and request tools such as
  Seerr work against the engine as they are.
- **Fast by design.** A small memory footprint, a quick start and a library scan that makes titles searchable within
  seconds, even on large libraries.

## Status

Early development. Nothing is usable yet: there is no release, no image and no stable API. The [roadmap](ROADMAP.md) lists
what is planned, what is being worked on and what is done.

## Building

See [DEVELOPING.md](DEVELOPING.md). Contributions are welcome, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Swiftly Engine is licensed under the [Mozilla Public License 2.0](LICENSE).
