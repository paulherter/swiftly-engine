# Roadmap

Swiftly Engine is a self-hosted media server written in Rust. It is in early development and nothing is released yet.
This page lists what is planned, what is in progress and what is done. It has no dates: we ship when it works.

Last reviewed: 2026-11-30

## Planned

- Quick Connect: sign in a new device with a short code from a signed-in one.
- Library scanner that finds your movies and series quickly, keeps their identity when files are renamed or moved, and makes titles searchable within seconds.
- Metadata and artwork from online providers and local files, with a way to identify titles by hand.
- Jellyfin-compatible API for more apps and Seerr: users, API keys, search, filters, favourites and played marks.
- API keys and watch progress that follows you across devices.
- Web interface for browsing, playing and administering the server, with a short guided setup.
- Docker image for several CPU architectures, simple Compose templates, backups and an import of users and watch history from Jellyfin.
- Runs without care: daily database backups (7 daily plus 4 weekly, each one checked before it counts), automatic restore of the newest good backup if the database is ever damaged, background database care, size and age limits on every cache, stuck background work is stopped and retried, and an admin health page that shows each area at a glance, including every outside connection the server makes.

## In progress

- Built-in media requests: search TMDB, request a movie or series (by season), approve, send to Radarr or Sonarr, follow download progress, and see the request turn available when the file appears. Server side is in; the web page and Seerr-compatible routes are open.
- Live library updates over WebSocket, search and a one-call playback plan with signed stream links, in the Swiftly API and the Jellyfin-compatible API. Still open: Quick Connect.
- Streaming that plays almost anything: HLS transcoding and remuxing with hardware encoding, limits on parallel sessions, seeks and waiting requests; subtitles next.
- Scrub previews (trickplay) generated in the background after each scan, and intro, recap and credits detection (from chapters and from comparing episodes of a season) with skip buttons for Jellyfin-compatible apps. A preview that can not be made is skipped for a day instead of retried over and over.
- Storage and library scanner.

## Done

- Smoother seeking and more client routes: byte ranges honour conditional requests, files send a modification date, downloads work for users with permission, display preferences are kept per user and client, and the session and SyncPlay lists answer like Jellyfin. A file's real length now wins over a guessed runtime.
- Mixed folders: a media folder that holds movies and series side by side is detected automatically and shows both, instead of dropping the movies. Existing libraries are corrected on the next start.
- Libraries with a few film folders among many series folders are detected as mixed too, and a library read under older naming rules is read again once by itself.
- Counts and lists in /Items always agree: items that disappeared from disk are left out of both.
- Series whose folder carries the English title of a German show, or an alias, are matched on TMDB; a "no match" from older matching rules is retried automatically. Placeholder episode titles ("Folge 3") fall back to the English title.
- Online metadata you can see and set: TMDB titles and plots in your language, picked up from the server's time zone or locale (no setting needed; `SWIFTLY_METADATA_LANGUAGE` overrides), with English when a translation is missing, and folder names like `Series - Subtitle` still find their match, a log line with counts after every metadata pass, a health warning when TMDB refuses the key or does not answer, and a clear log line when the key file can not be read.
- Every video gets a frame-grab picture: files that an interrupted scan never probed, or whose frame grab failed, are picked up again on the next scan, also in folders that did not change.
- Local artwork and texts: posters, backdrops and season posters from the folders, descriptions from NFO files, clean episode titles, series artwork on episodes, and one entry per series in the latest row. A TMDB key added later fills in everything still missing.
- Project skeleton: workspace, data contracts, test kit and a synthetic test library generator.
- Security checks in CI (dependency audit, secret redaction).
- Jellyfin-compatible sign-in (passwords, Quick Connect), library browsing, series and episodes, direct play with seeking and watch progress, so a Jellyfin client can connect and play.
- File name recognition for movies, series, seasons, extras and music, tested against more than 500 real-world names.
- Watched marks, favourites, ratings and resume points that follow you across devices: marking a series or season watched marks every episode, with unplayed counts, a correct "next up" and new episodes grouped by series.
- Continue Watching shows a progress bar for every started title, even when no online metadata is available, so resuming works for all files.
- Accounts and keys: API keys, password change that signs out other devices, a PIN for sign-in at home, user and permission management, a device list, live sessions with what is playing, and play statistics kept locally for a year.
- Reverse proxy support: forwarded client addresses are used only from proxies you list, so home and remote clients are told apart correctly.
- A home screen call in the Swiftly API: continue watching, next up and the latest items per library.
- Metadata and artwork: the running server fills titles, plots, genres and cast from NFO files and local images after every scan, adds TMDB with your own key, and serves resized images from a size-limited cache.
