# Swiftly API v1: detail fields and "recently added"

Additive. No existing v1 field changed. Types: `crates/swiftly-proto/src/v1.rs` (`Item`, `MediaFile`, `Stream`,
`StreamKind`, `StudioRef`, `LatestPage`).

## Item detail: `GET /items/{id}`

New fields, filled by the detail call only (lists leave them out, absent when empty):

- `genres`: names (already there; now also taken from the item view, same values as Jellyfin `Genres`).
- `studios`: `[{id, name}]`. The id equals Jellyfin's `Studios[].Id`.
- `files[]` gets `bitrate` (bits/s), `versionLabel` and `streams[]` (one list per file/version).
- `files[].itemId`: the entry a version belongs to when it lies in a folder of its own and is not the title asked for. To match
  that version again, name this id.
- `files[].optimized`: `{levels: [1080, 720], readyAt}` when a pre-made mobile copy of that file is finished (made at night, no live conversion, independent of the transcoding switch); absent otherwise (the original plays as it is). One database read, no disk access.
- `streams[]`: `index` (global per file, what playback takes), `kind` (`video|audio|subtitle`), `codec`, `language`,
  `title`, `displayTitle`, `isDefault`, `isForced`, `isExternal` (subtitle file next to the video),
  `isHearingImpaired`, `isText` (text subtitle), video: `width`, `height`, `frameRate`, `bitDepth`, `profile`, `level`,
  `hdrType` (`SDR`, `HDR10`, `HDR10Plus`, `HLG`, `DOVI`, `DOVIWithHDR10` ...), `dvProfile`; audio: `channels`,
  `channelLayout`, `sampleRate`; `bitrate` per stream when probed. Unknown `kind` decodes as `unknown`.

```json
{"id":"...","kind":"movie","title":"Movie","genres":["Drama","Sci-Fi"],
 "studios":[{"id":"9f0c...","name":"Acme Pictures"}],
 "files":[{"id":"...","name":"Movie (2020).mkv","size":1000,"container":"matroska,webm","durationMs":100000,
   "bitrate":8000000,
   "streams":[
    {"index":0,"kind":"video","codec":"h264","displayTitle":"1080p H264","width":1920,"height":1080,
     "frameRate":23.976,"hdrType":"SDR","isDefault":true,"isForced":false,"isExternal":false,
     "isHearingImpaired":false,"isText":false},
    {"index":1,"kind":"audio","codec":"eac3","language":"eng","channels":6,"channelLayout":"5.1","isDefault":true,...},
    {"index":2,"kind":"subtitle","codec":"subrip","language":"eng","isText":true,...}]}]}
```

## Recently added: `GET /items/latest`

Like Jellyfin's `/Items/Latest`: newest movies and episodes by file date (the engine's "date added" rule), newest first.

Query (all optional): `libraryId` (one library, else all the user may see), `limit` (default 20, max 1000),
`groupItems` (default `true`).

- `groupItems=true`: an episode run shows once, as its series (the series row sits where its newest episode is).
- `groupItems=false`: single episodes.

Answer: `{"items":[Item, ...]}` (list-style items, no detail fields). The order and ids equal
`/Items/Latest` of the engine's Jellyfin route for the same user (tested). Use it instead of the series/albums
per library of `GET /home` for the "Neu hinzugefügt" rows. `GET /home` is unchanged.

Library kinds: movies/videos give movies, shows give episodes (grouped: series), mixed both, music its top-level kind.

## Header fields (detail only, absent when empty)

| Field | Jellyfin field |
|---|---|
| `premiereAt` (unix ms) | `PremiereDate` |
| `providerIds` (`Tmdb`, `Imdb`, `Tvdb`, `MusicBrainz`) | `ProviderIds` |
| `taglines` | `Taglines` |
| `childCount`, `recursiveItemCount` | `ChildCount`, `RecursiveItemCount` |
| `localTrailerCount` | `LocalTrailerCount` |
| `remoteTrailers` (`[{url, name?, language?}]`, YouTube links, the library's language first, then English) | `RemoteTrailers` |
| `locationType` (`FileSystem`) | `LocationType` |
| `userData.unplayedCount` (also without user data) | `UserData.UnplayedItemCount` |
| stream `colorTransfer`, `colorPrimaries` | `ColorTransfer`, `ColorPrimaries` |

`tests/it/v1_detail.rs` compares each with the engine's Jellyfin route for a movie, series, season and episode.
