# Roadmap

Swiftly Engine is a self-hosted media server written in Rust. It is in early development and nothing is released yet.
This page lists what is planned, what is in progress and what is done. It has no dates: we ship when it works.

Last reviewed: 2026-11-30

## Planned

- Library scanner that finds your movies and series quickly, keeps their identity when files are renamed or moved, and makes titles searchable within seconds.
- Metadata and artwork from online providers and local files, with a way to identify titles by hand.
- Jellyfin-compatible API for more apps and Seerr: users, API keys, search, filters, favourites and played marks.
- API keys and watch progress that follows you across devices.
- Docker image for several CPU architectures, simple Compose templates, backups and an import of users and watch history from Jellyfin.
- Runs without care: daily database backups (7 daily plus 4 weekly, each one checked before it counts), automatic restore of the newest good backup if the database is ever damaged, background database care, size and age limits on every cache, stuck background work is stopped and retried, and an admin health page that shows each area at a glance, including every outside connection the server makes.

## In progress

- Music for Jellyfin-compatible music apps (Finamp, Symfonium): artists, albums and tracks in album order, music genres, instant mixes, lyrics from `.lrc` files, and playback through `Audio/{id}/universal` (direct play with ranges, or a transcode to MP3, AAC or Opus when the app asks for it). Still open: playlists, embedded cover art and tags, and lyrics inside files.
- Web: collections list, collection page, actor page, sign-in with a code or QR from your phone, and a scan progress bar on the start page.
- Collections (box sets) list their members and people have their own page, in the Swiftly API (web pages for both are open); an NFO set name now creates a collection.
- Web interface for browsing, playing and administering the server, with a short guided setup. Sign-in, home, library, search, title pages, the watchlist, the requests page and the player (Direct Play, resume, audio, version and subtitle menu; streams for files a browser cannot play start, switching tracks on a stream is still open) are built and run against a real engine; setup and administration are open. The admin area is built: overview with what is playing now and requests waiting, libraries with counts and rescan, and people with their limits and devices.
- Profile pictures: users can set and remove their own picture (Jellyfin-compatible), and the Jellyfin import copies existing ones over.
- Moving from Jellyfin, part 2: display preferences, and the same import for Plex and Emby.
- Built-in media requests: search TMDB, request a movie or series (by season), approve, send to Radarr or Sonarr, follow download progress, and see the request turn available when the file appears. Server side is in, and Swiftly Player's request screens work against the engine without a Seerr (Seerr-compatible `/api/v1` routes: sign-in, search, discover, title pages, requests, quota, Radarr/Sonarr choices); the web page lists your requests and suggestions and lets you withdraw or send one; the request sheet with season choice is open. A real Seerr next to the engine can be switched on with two settings: signed-in users are then signed in to it automatically, with one Seerr account per user.
- Live library updates over WebSocket, search and a one-call playback plan with signed stream links, in the Swiftly API and the Jellyfin-compatible API. Still open: Quick Connect.
- Streaming that plays almost anything: HLS transcoding and remuxing with hardware encoding, limits on parallel sessions, seeks and waiting requests.
- Scrub previews (trickplay) generated in the background after each scan, and intro, recap and credits detection (from chapters and from comparing episodes of a season) with skip buttons for Jellyfin-compatible apps. A preview that can not be made is skipped for a day instead of retried over and over. Heavy background work is quiet by day: it runs in a night window (23:00 to 07:00, changeable with one setting), only a newly added title is processed right away, and everything pauses, a running job included, while someone is watching.
- Storage and library scanner.

## Done

- Radarr and Sonarr "Connect > Emby/Jellyfin" works with an engine API key: the connection test passes, a new file is picked up by a targeted scan of just its folder within seconds (bursts are merged), and their messages appear in the activity log. Admins create, list and delete API keys on the web admin API too. Item lists and details carry the real file path (`Fields=Path`, `MediaSources[].Path`) for administrators and API keys, like Jellyfin, so path mapping and availability checks work; other users never see server paths. A Radarr/Sonarr path the engine does not know (different mount) is logged once and shown as a warning in the admin overview.
- More Jellyfin apps work without missing screens: item counts, filters, years, studios, people, search hints, user list, library refresh (also for Radarr and Sonarr), scheduled tasks, storage and plugin lists, filtering by person and studio, and chapters in item details. Every request path the Swiftly Player makes is replayed in a test.
- Moving from Jellyfin without loss: point the server at a copy of your `jellyfin.db` and it brings over users (admin flag, library access, age limit), passwords (checked once at the first sign-in, then stored with a stronger hash), watched marks, play counts, resume positions, favourites, ratings, the "date added" of every title (so Recently Added keeps its order, also after rescans) and the TMDB, TVDB and IMDb ids (which also fixes titles that were matched wrongly). Items are matched by ids first, then by file path, then by name and year. A dry run shows what would happen and which titles were not found; running it twice changes nothing.

- Subtitles that play everywhere: subtitle files next to a video (`.srt`, `.vtt`, `.ass`) and text tracks inside the file show up in the track list and are sent as WebVTT. Text tracks inside a big file are extracted once in the background after a scan (by night, or right away for a new title, never while someone plays) and cached with a size limit; until then a subtitle request is answered in a fraction of a second from the part around your position instead of waiting for the whole file to be read. Picture subtitles (PGS, VobSub) stay as they are for direct play and are burned in only when you pick one during a transcode.
- German shows under an English folder name: when TMDB does not know the name, the series is found through TVmaze (its aliases and TheTVDB id), then titles, plots, posters and episode data come from TMDB in your language. Artwork is chosen like Jellyfin does: your language first, then text-free art, then English, then the rest, for posters, backdrops, logos and episode stills. Shows that no keyless source knows in English (for example "The Battle for the Money") still need an identify by hand.
- Smoother seeking and more client routes: byte ranges honour conditional requests, files send a modification date, downloads work for users with permission, display preferences are kept per user and client, and the session and SyncPlay lists answer like Jellyfin. A file's real length now wins over a guessed runtime.
- Mixed folders: a media folder that holds movies and series side by side is detected automatically and shows both, instead of dropping the movies. Existing libraries are corrected on the next start.
- Libraries with a few film folders among many series folders are detected as mixed too, and a library read under older naming rules is read again once by itself.
- The home rows show a series or film that sits in two folders once, the "new series" row is really ordered by the newest episode, a series without any cover borrows the picture of its first episode, and a rescan no longer replaces a TMDB title ("Ali G: Who Iz I?") with the plainer file name.
- Counts and lists in /Items always agree: items that disappeared from disk are left out of both.
- Series whose folder carries the English title of a German show, or an alias, are matched on TMDB; a "no match" from older matching rules is retried automatically. Placeholder episode titles ("Folge 3") fall back to the English title. Episode titles of "TBA", "Folge 3" or "Episode 3" are replaced by the real title from TMDB, then TVmaze (by number or air date), then the Jellyfin import, and the file's own title is kept before any placeholder. The Jellyfin import also carries over Jellyfin's German series and episode names. The Jellyfin-compatible genre list (`/Genres`) is available for client genre pickers.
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
