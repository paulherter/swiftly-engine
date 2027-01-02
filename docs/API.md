# API: remote control, SyncPlay and administration

The full contract for the Swiftly apps (sign-in, items, sync, events, playback, music, pictures) is
[CLIENT-CONTRACT.md](CLIENT-CONTRACT.md).

Both work with unchanged Jellyfin apps. Messages travel over the client's own `/socket`
(Jellyfin shape `{MessageType, MessageId, ServerId, Data}`); on Swiftly v1 over the `events` socket as
`{"type":"remote","messageType":...,"data":...}`.

## Remote control

`POST /Sessions/{id}/...` (Jellyfin) and `POST /swiftly/v1/sessions/{id}/...` (v1, JSON bodies in camelCase,
answer `{"delivered": n}` = sockets that took the message).

| Route | Socket message |
|---|---|
| `Playing?playCommand&itemIds&startPositionTicks...` | `Play` |
| `Playing/{command}?seekPositionTicks` | `Playstate` |
| `Command` (body `{Name, Arguments}`), `Command/{command}`, `System/{command}` | `GeneralCommand` |
| `Message` (`{Header, Text, TimeoutMs}`) | `GeneralCommand` `DisplayMessage` |
| `Viewing?itemType&itemId&itemName` | `GeneralCommand` `DisplayContent` |

Rights: a person controls their own sessions, an administrator any. Another person's session looks absent
(404). `Playing` checks every item against the target user's rights (400 if not allowed). Unknown commands: 400.
Jellyfin answers 204 even when the device has no socket; v1 shows `delivered: 0`.

Browsers say `hello` on the `events` socket without a token: the session cookie of the (origin-checked) upgrade
request stands in for it.

## SyncPlay (watching together)

`/SyncPlay/New, Join, Leave, List, {id}, SetNewQueue, SetPlaylistItem, RemoveFromPlaylist, MovePlaylistItem,
Queue, Pause, Unpause, Stop, Seek, Buffering, Ready, SetIgnoreWait, NextItem, PreviousItem, SetRepeatMode,
SetShuffleMode, Ping`, as in Jellyfin. A request outside a group is 403. `GET /GetUtcTime` gives the server clock to
the millisecond, also without a sign-in; every `When` counts on it.

Rights: user policy `SyncPlayAccess` (`CreateAndJoinGroups` default, `JoinGroups`, `None`), settable through
`POST /Users/{id}/Policy` and as `syncPlayAccess` through `PATCH /swiftly/v1/admin/users/{id}`; it comes along when
moving from Jellyfin. A group whose queue holds a title somebody may not play is missing in their list, 404 by id, and
joining it answers `LibraryAccessDenied`. Nobody can set a title that one member may not play: the asker alone gets
`LibraryAccessDenied`. Who loses the right, or the reach of what the group watches, is taken out of it.

The group is one state machine (`Idle | Waiting | Paused | Playing`, `engine_core::syncplay`). Clients get
`SyncPlayCommand` (`Unpause`, `Pause`, `Stop`, `Seek`) and `SyncPlayGroupUpdate` (`GroupJoined`, `UserJoined`,
`UserLeft`, `GroupLeft`, `StateUpdate`, `PlayQueue`, `GroupDoesNotExist`, `LibraryAccessDenied`) on their socket.

- A group that waits 30 s for a silent client goes on without it.
- A device whose last socket closes keeps its seat for 90 s, and nobody waits for it. With `Join` (or just a new socket)
  it alone gets `GroupJoined`, `PlayQueue` and the running command and is where the group is; the others go on and hear
  nothing. After 90 s, and at once after `Leave` or a sign-out, the others get `UserLeft`.
- A group goes with its last member. Groups live in memory: after a restart `Join` answers `GroupDoesNotExist`.
- The same queue set by two members within 5 s (both reach the end of an episode) counts once.

The web player has no part in it yet.

## Pictures, chapter pictures and NFO files (administrators)

Jellyfin routes, answered as Jellyfin 10.11 does. Every write needs an administrator token.

| Route | What it does |
| --- | --- |
| `POST /Items/{id}/Images/{type}` and `/{index}` | Sets the picture. The body is the image, base64 text (as Jellyfin clients send it) or the raw file. 204. |
| `DELETE /Items/{id}/Images/{type}` and `/{index}` | Removes the picture. 204, or 404 when there is none. |
| `POST /Items/{id}/RemoteImages/Download?type=&imageUrl=` | Takes a provider picture (only the provider's image host, in the shape `GET /Items/{id}/RemoteImages` lists). 204. |
| `GET /Items/{id}/Images/Chapter/{index}` | A chapter picture. The item's `Chapters[].ImageTag` is set for chapters that have one. |
| `GET /Items/{id}/AdditionalParts` (also `/Videos/{id}/AdditionalParts`) | The files of a film in several files (cd1, cd2) that play after this one, each as an item: its `Id` is the file's, `RunTimeTicks` and `MediaSources` are the part's, name and pictures the film's. That id works for the detail, `PlaybackInfo`, streams, pictures, reports and marks (they land on the film). `PartCount` on the film (and on a part) = the files from here to the end. A report with a part's id, or with the film's id and the part's `MediaSourceId`, counts over the whole film. `/UserItems/Resume` gives the part to go on with, at its own place; `PlayedPercentage` is always over the whole film. Empty for a film in one file, 404 when hidden. |
| `Fields=Trickplay` on lists | The list routes (`/Items`, `/Users/{uid}/Items`, `/UserItems/Resume`, `/Shows/NextUp`, `/Shows/Upcoming`, `/Items/Latest`, `/Items/Suggestions`, season and episode lists) fill `Trickplay` (`{<source id>: {"320": {Width, Height, TileWidth, TileHeight, ThumbnailCount, Interval, Bandwidth}}}`, keyed like `MediaSources[].Id`) only when the client asks `Fields=Trickplay`; without it the field is absent. A file's answer is remembered for 60 s (no disk read per row once warm), so a set that finishes shows in lists within a minute; `/Items/{id}` always reads the file. |
| `POST /Library/VirtualFolders/LibraryOptions` | `{"Id": "<library id>", "LibraryOptions": {...}}` changes what is sent: `PreferredMetadataLanguage`, `MetadataCountryCode`, `EnableRealtimeMonitor`, `SaveLocalMetadata` / `MetadataSavers`, `LocalMetadataReaderOrder` (`[]` = do not read NFO), `EnableChapterImageExtraction`, `EnableTrickplayImageExtraction`, `EnableIntroDetection` (engine's own). Missing keys stay. `GET /Library/VirtualFolders` returns them. `POST /Items/{id}` also takes `Studios`, `Tags`, `People` and `LockedFields`/`LockData`; `POST /Items/{id}/Refresh?ReplaceAllImages=true` reads a title again. |

Types: `Primary`, `Backdrop`, `Logo`, `Art`, `Thumb`, `Banner`, `Disc`. The index is 0 to 99.

Rules the server keeps:

- The bytes are judged by their first bytes, never by the content type or a name: JPEG, PNG, GIF and
  WebP only, 20 MB at most, 50 megapixels at most. Anything else (SVG, HTML, text) is a 400.
- The client never names a file. Uploads are stored under the engine's own `uploads` folder in the
  config directory, with a name made from the item id, type, index and a content hash.
- An uploaded picture is locked: a metadata refresh does not replace it. Deleting one removes its
  file. A picture that lives in a library folder is only unlisted; its file is never deleted.
- Chapter pictures are made with ffmpeg (one frame at each chapter start, at most 640 px wide) in
  the background: at night, and for a new title right after it is added. They are paused while
  somebody plays.
- With "Save metadata to NFO" on, a metadata edit (`POST /Items/{id}`, `PATCH /admin/items/{id}`)
  writes `<media file name>.nfo` next to the movie or episode file, only inside the library's
  folders and never through a link. A failure is logged and never fails the edit.

### Swiftly v1 twins (`/swiftly/v1`)

| Route | Same as |
| --- | --- |
| `PUT /admin/items/{id}/images/{kind}` and `/{index}` | `POST /Items/{id}/Images/{type}`; the body is the raw file only. 204. |
| `DELETE /admin/items/{id}/images/{kind}` and `/{index}` | `DELETE /Items/{id}/Images/{type}`. 204. |
| `POST /admin/items/{id}/remote-images` | `POST /Items/{id}/RemoteImages/Download` (already there). |
| `GET /admin/libraries` | Every library with `count`, `scanState` and `folders` (its paths as the server sees them). |
| `PATCH /admin/libraries/{id}` `{name}` | Renames a library (1 to 128 characters, no name twice). Its id, titles, watch state, lists, pictures and rights stay. |
| `DELETE /admin/libraries/{id}` | Removes a library and its titles from the server, never a file. 204. Its folders do not become a library by themselves again, also not after a restart (one that `SWIFTLY_LIBRARIES` names comes back at the next start); `PUT /setup/libraries` adds them again. Watch state is kept and is there again then, places in collections and changes by hand are lost. |
| `GET\|PUT /admin/libraries/{id}/options` | Per-library switches `{language, country, nfoRead, nfoWrite, chapterImages, trickplay, introDetection, watch}`; PUT changes what is sent, an empty language or country clears it. Defaults need no setting. |
| `GET /admin/items/{id}/edit`, `POST /admin/items/{id}/refresh` `{replaceImages}` | Edit sheet lists (genres, studios, tags, cast, lockedFields); refresh reads one title again. `PATCH /admin/items/{id}` also takes `studios`, `tags`, `people`, `lockedFields`. |
| `GET /admin/libraries/{id}/missing?offset=&limit=` | The titles whose files are gone, latest first (50 a page, 200 at most): `{total, stamp, titles[{id, kind, title, year?, within?, missingSince, parts, edited, collected}]}`. They are hidden everywhere else. A series, season or album stands for everything in it (`parts` episodes, tracks or photos) and is not listed while it still holds something or when no title is in it, and neither is a trailer or another extra whose file is gone; `within` is the series or album of a single episode or track. `edited`: something was changed by hand; `collected`: it has a place in a collection somebody made. |
| `DELETE /admin/libraries/{id}/missing?stamp=` | Removes the entries of exactly the list with this `stamp`, on every page of it, and answers `{removed}` (titles). Never deletes a file. Places in collections and changes by hand are lost, watch state and watchlist stay. Nothing happens and the answer is 409 `missing_changed` when the list is another one by now, 409 `scan_running` while the library is read, 503 `offline` while a folder of the library is not there or empty. |
| `PUT /admin/libraries/{id}/save-nfo` | `{"enabled": true}`: the NFO switch of a library. 204. |

`kind` is one of `primary`, `backdrop`, `logo`, `art`, `thumb`, `banner`, `disc`.

## Directory accounts of earlier versions (LDAP, single sign-on)

Sign-in through LDAP or an OIDC provider is removed. The accounts it made stay, with their rights, watch state and
signed-in devices. One that has no password of its own signs in nowhere, also not on the home network, until it gets
its first password: from an administrator (`POST /Users/{id}/Password`, or an invite link), from a device that is still
signed in, or with `swiftly-engine admin reset-password <user>`. The pickers report such an account as one with a
password (`hasPassword: true`).

## Photos and home videos

The server as it ships shows libraries of type `photos` and `books` to nobody: they are missing from views, lists, search,
`resume`, home and sync, whatever kind the title has, and such a folder does not become a library by itself (only by name in
`SWIFTLY_LIBRARIES`). `GET /admin/libraries` still lists them. The rest of this section and "Books and audiobooks" describe
the code behind it.

A library of type `photos` (Jellyfin `CollectionType` `homevideos`, shown as "Fotos & Heimvideos")
turns every folder into a `PhotoAlbum` (nested like the disk), every image (`jpg`, `jpeg`, `png`,
`heic`, `heif`, `webp`, `gif`, `avif`) into a `Photo`, and every video into a `Video` titled by its
file name. Nothing is fetched from the internet for this type.

- The scan reads only the file header: date taken (`PremiereDate` and `ProductionYear`), camera,
  orientation and pixel size. No decoding, no ffprobe.
- `GET /Items?ParentId=<library or album>&IncludeItemTypes=Photo,PhotoAlbum` browses; with
  `Recursive=true` it lists all photos below. `MediaType` of a photo is `Photo`.
- `GET /Items/{id}/Images/Primary?maxWidth=320` serves a photo's own file resized by the image
  service (cached; sizes are pre-made in the idle window), so grids never load the original.
  HEIC and HEIF files get their Primary image from a JPEG preview that ffmpeg makes at scan time
  (grids joined, rotation applied, long side at most 2560 px, kept under `<cache>/thumbs/photos`);
  the original stays untouched. Without ffmpeg a HEIC is listed but has no Primary image.
- The width and height of the Primary image are the upright size (after the EXIF orientation).

| Route (`/swiftly/v1`) | Same as |
| --- | --- |
| `GET /items?parentId=<id>&kind=photo,photo_album` | `GET /Items` with `ParentId` and `IncludeItemTypes=Photo,PhotoAlbum`; cursor paging. |
| `GET /items/{id}/photo` | The header data of a photo: `takenAt` (Unix ms), `cameraMake`, `cameraModel`, `orientation` (1 to 8), `width`, `height` (as stored, before the orientation), `albumId`, and when the file has them `exposureTime` (s), `focalLength` (mm), `aperture` (f-number), `iso`, `latitude` and `longitude` (degrees). |

The items list of photos (`kind=photo`) carries `premiereAt` (the date taken, or the file date when
the file has none) so a client can group by month without one call per photo; other kinds send it
in the detail call only. The web photo page (`/photos`) is built on these routes only.

## Requests (Anfragen)

Routes of the Swiftly API (`/swiftly/v1`), answered by the built-in source (Swiftly Wish, the Seerr alternative) or by a connected Seerr. Rights are checked in the requests service, never only in the handler.

- `GET /admin/requests` and `PATCH /admin/requests` (admin): who answers requests. Body `{"source": "seerr" | "builtin" | "off"}` (the old `{"enabled": bool}` still works). The answer has `source`, `enabled`, `connected`, `requestsEnabled` and `sources` (id, label, subtitle for the settings switch: "Seerr", "Swiftly Wish" with "Seerr alternative", "Off"). The change applies at once, no restart. `seerr` without a usable Seerr is 400 and changes nothing.
  `requestsEnabled` (the same value as in `GET /system`) is true only when searching and requesting can work: the switch is on and either a Seerr proxy answers or the built-in source has a Radarr or a Sonarr **and** the server runs with a TMDB key (the key built into the release is enough). A connection added later counts at once, a TMDB key saved later from the next start. TMDB not answering for a while changes nothing. `missing` (list, additive) names what is not there: `arr` (neither Radarr nor Sonarr), `radarr` or `sonarr` (only the other one: requests stay on), `tmdb` (the server has no key at all), `tmdbRestart` (a key is there and counts from the next start), `tmdbOwnRefused` (TMDB refuses the own key; without it the built-in one is next), `tmdbRefused` (the same without a built-in key), `seerr` (Seerr is chosen but not usable). The two `Refused` names are hints and leave `requestsEnabled` alone. Unknown names are to be ignored.
- One kind without a service (only a Radarr, somebody asks for a show): `POST /requests` and `POST /api/v1/request` still answer as always, as Seerr does. The request is kept; once approved it waits with a note in `error` and is sent when a Sonarr is connected. `GET /discover/{kind}/{id}` says so beforehand with `waitsForService: true` (absent otherwise). `GET /api/v1/settings/public` answers `initialized: false` while `requestsEnabled` is false; what people asked for stays readable.
- `GET` and `PATCH /admin/resume-from` (admin): from where a film or an episode counts as begun and stands under "Continue watching". `GET` answers `{"from": "5%", "choices": ["30s","60s","120s","5%","10%"]}`, `PATCH {"from": "60s"}` sets it (setting `playback.resume_from`, default `5%` as in Jellyfin). It holds from the next report on for every app and the browser. Titles under five minutes, music and books keep their fixed rule. At the other end a film or an episode is seen past 90 %, or from the start of its credits on, when they begin in the last fifth and run to the end.
- `details` in `GET /admin/transcoding` (admin): the values for an unusual setup, `maxConcurrent`, `maxPerUser`, `minFreeGb` and `hevcOutput`, each `{"own", "automatic"}`. `own: null` = nobody set it and `automatic` counts. `cards` lists the graphics cards that can convert, `{id, name, vendor}`, the one the server takes by itself first. `PATCH /admin/transcoding` takes `automatic: ["maxPerUser", ...]`, the names that go back to automatic; the other fields stay as they were.
- `PATCH /admin/transcoding` also takes `tuning` (admin, needs the feature `convert-limits` like the limits), and `GET` shows it. It replaces
  the whole choice, `{}` is all automatic again, and it applies to the next conversion without a restart. Nothing in it switches on what the
  hardware test did not prove. `card`: a `node` of `GET /admin/transcoding/hardware`, `nvenc`, or `none` for the processor. `decodeOff`: formats the
  card must not read (`h264`, `hevc`, `hevc10`, `av1`, `vp9`, `mpeg2`). `toneMapOnCpu`, `filtersOnCpu` (burned-in subtitles and deinterlacing),
  `lowPowerOff`: booleans. `aheadSeconds`: how far a conversion runs ahead of the player, 10 to 300 (automatic: 22).
  For conversions on the processor: `cpuPreset` (`ultrafast` to `medium`, automatic: `veryfast`), `cpuCrf` (16 to 32, automatic: 23), `cpuThreads`.
- `GET /admin/transcoding` (admin): besides the switch and the limits, `playDecisions` lists the newest 50 decisions
  about films (newest first, in memory only), also the ones that stay original: `{at, user, app, title, api, method,
  limitAsked, limit, bitrate, bitrateSource, reasons, conversionOn, mayConvert, originalTaken}`. `at` is in ms, limits
  and `bitrate` in bit/s; `limitAsked` is the client's wish, `limit` what the person's and the server's cap leave of it.
  Absent values are `null`.
  - `api`: `swiftly`, `jellyfin`.
  - `method`: `original`, `repacked`, `sound_converted`, `picture_converted`, `premade`, `refused`.
  - `bitrateSource`: `known` (the file says it), `estimated` (size over duration), `unknown`.
  - `reasons`, never empty: `no_limit`, `fits_limit`; too heavy: `bitrate_too_high`, `bitrate_unknown`; the player cannot
    take it: `container_unsupported`, `video_codec_unsupported`, `audio_codec_unsupported`, `video_format_unsupported`, `playback_failed`,
    `audio_format_unsupported`, `resolution_too_high`, `hdr_unsupported`, `audio_track_selected`, `subtitle_extraction`,
    `subtitle_burn_in`; why nothing was converted: `transcoding_off`, `transcoding_not_allowed`, `no_transcoder`,
    `dolby_vision_unconvertible`, `app_refuses_transcoding`, `app_takes_no_stream`, `no_device_profile`,
    `no_free_slot`; else `not_probed`, `unknown`. New words may come: show an unknown one as it is.
  - `originalTaken`: the app was told to take a stream and fetched the file all the same.
  - `nowTranscoding[]` carries `reasons` in the same words, and `reason`, the first of them.
- `GET`, `PATCH` and `DELETE /admin/play-history` (admin): the play history for the yearly Replay. Every playback is kept per user for good: title, start, watched time without pauses and seeks (`watched_ms`), device and app name (capped at 128 characters), play method, and whether it was played to the end (`completed`, the same rule that marks an item watched). No IP, no file paths. The rows go when the account is deleted. The setting is `stats.play_history`, default on: `PATCH {"enabled": false}` writes no new rows and keeps the old ones; `GET` answers `{"enabled": bool}`; `DELETE` wipes every stored playback and answers `{"deleted": n}`.
- `PUT /requests/{id}`: edit a pending request. Body fields (all optional): `seasons` (list of numbers), `profileId`, `rootFolder`, `tags`, `seriesType`. The owner may change seasons; choices need the advanced right or the manage right. A request that is not pending is 409 `conflict`; somebody else's request is 403.
- `DELETE /requests/{id}`: the owner takes back their own request in every state but `partially_available` and `available`, also one that needed no approval; managers remove any. An own request that is under way is called off in Radarr or Sonarr behind the answer (no longer monitored, its downloads cancelled, no file and no entry deleted), but only what they were not looking for before it, and again later while they are away. When somebody else has asked for the same meanwhile, the request stays and is theirs from then on (a show: with their seasons). Removing somebody else's request, or one that is here, tells the services nothing. A user who only has the view right gets 403 for other people's requests.
- Discover pages (built-in service; 404 while a Seerr proxy answers): `GET /discover/person/{id}` -> `{person, cast, crew}` (`person.knownFor?` is TMDB's department; parts first, best known on top, talk shows and other visits as oneself only when there is nothing else, at most 100 cast and 50 crew), `GET /discover/collection/{id}` -> `{collection, parts}`, `GET /discover/{kind}/{id}/similar|recommended` -> `{results}`. Cards like the rows, parental filter applied, TMDB answers cached and counted against the shared 30/min TMDB budget. Events socket topic `requests` pushes `{type: "request", request}` (shape of `GET /requests/{id}`) to the owner and to everybody who may read the request. `GET /requests`, `GET /requests/{id}` and this message carry `itemId` (optional) once the request is `available` or `partially_available`, the library has the title and the asking person may open it. All three also carry `userName` (optional), the name of the person behind `userId`, only for who may approve requests (administrators and `MANAGE_REQUESTS`; the right to see all requests is not enough); a deleted account has none. Beside a `userName` stands `hasAvatar`: whether that person has a picture (`/Users/{userId}/Images/Primary`). Music requests (`/music/requests`, `/music/requests/{id}`, socket message `music_request`) carry the name the same way with the music right to approve. While a Seerr answers, only administrators get it, and only where Seerr's own answer has the name. While a download runs and somebody looks (an open socket with this topic, or `GET /requests` within the last 20 s), its percent is read every 5 s, otherwise every 30 s.
- `GET /discover/tv/{id}/season/{season}` -> `{season, episodes: [{number, title, overview?, airDate?, runtimeMinutes?, still?}]}` (additive): every episode the catalogue lists, in the library or not, so a client can show a season before anybody asks for it. `still` is a path for `GET /discover/poster?path=&size=still`. Needs the request right; a series above the person's age limit is 404. A Seerr answers it too, without `runtimeMinutes`.
- `GET /discover/search?q=&page=1` (built-in service) -> `{results: [Card], people: [{id, name, profile?}]}`. `people` (additive, page 1, at most 5): people whose name was typed, best first. Every typed word must be a whole word of the name, only the last of several may be unfinished. Their titles are at `GET /discover/person/{id}`; the search itself makes no extra TMDB call for them.
- `GET /discover/{kind}/{id}` (built-in service, additive): `backdrop?`, `runtimeMinutes?` (films), `genres?` (names), `certification?` (age rating, German first), `people?: [{id, name, kind, role?, profile?}]` (`kind` `director` or `actor`, `id` is TMDB's) and `remoteTrailers?: [{url, name?, language?}]` (YouTube links, as in the item detail), for the page of a title that is not here. While TMDB does not answer, a title that was read since the start answers with what was known of it.
- `GET /discover/poster?path=&size=`: `size` is `poster` (default, 342 wide), `wide` (1280, for `backdrop`), `person` (185, for `profile`), `still` (300) or `logo` (92, for a streaming service); anything else is 400. All sizes count as posters.
- `GET /persons/{id}` and the people of `GET /search` carry `tmdbId?` (additive), the `id` for `GET /discover/person/{id}`. A person read from an NFO file has none.
- Limits per user, all 429 with `Retry-After`: at most 120 calls per minute over rows, search and detail together (`CALLS_PER_MINUTE`, `engine-requests/src/service.rs`), counted apart from them at most 30 presses of "Request", watchlist and problem reports (`ASKS_PER_MINUTE`), at most 240 posters per minute (`POSTERS_PER_MINUTE`), and at most 30 new requests in 10 minutes (`CREATES_PER_WINDOW`).
- `POST /requests/{id}/mark-available` and `POST /requests/{id}/mark-unavailable` (managers; others 403): a manager says by hand that the title is there (state `available`, seasons too, the owner hears it once) or is not there (state `approved`, sent to Radarr/Sonarr again like a retry; when the library really holds it the next scan makes it available again). From `declined` both answer 400. `GET /home` `requests.pendingAll` (managers only): how many requests of everybody wait (up to 999). Managers also get an inbox notice `notice.request_pending` for every new request (not the requester).
- `POST /requests/{id}/complete` and `DELETE /requests/{id}/complete` (administrators, others 403; additive): an administrator says that a series with parts missing is all there will be (state `available`, `completed: true`), and takes that back. Nothing is asked of Sonarr and no file changes.
- On a request (additive): `searchedAt?` (ms, when it was last looked for) and `notOut?: {on?: "2027-03-04"}` (not released yet; `on` only when the day is known), for music too. `GET /requests/rights` and `GET /music/requests/rights` say with `left` how much of a limit is left: `{movies?, series?, seasons?}` or `{albums}`; a field that is missing has no limit.
- `GET /requests/rights`: `perm` is the bit set with Seerr's numeric values (REQUEST 32, MANAGE_REQUESTS 16, REQUEST_VIEW 16384, ...); `request`, `request4k`, `autoApprove`, `manage`, `advanced` are derived flags; `quotaMovies`, `quotaSeries`, `quotaDays` are the effective quota. By default every user may see other people's requests (REQUEST_VIEW) but only changes their own pending ones.
- `GET /admin/request-rights?userId=<id>` (admin): the stored rights row of one user in the shape of `GET /requests/rights` (no `userId` = the default row; unknown user 404). The settings page edits `perm` bits with it.
- `PUT /admin/request-rights` (admin): body `{"userId"?, "rights": {"perm": n, "quotaMovies"?, ...}}`; a row without quota values follows the server default quota. Old bodies with the flat flags still work.
- `GET|PUT /admin/request-quota` (admin): the server default quota `{"movies": n|null, "series": n|null, "days": n}` for users without an own quota. Out of the box there is no limit (all `null`). Managers and admins ignore the quota.
- `GET|POST /admin/arr`, `PUT|DELETE /admin/arr/{id}` (admin): the Radarr/Sonarr connections of Swiftly Wish. Besides `kind, name, url, apiKey, profileId, rootFolder, is4k, isDefault, tags: [id], seriesType, minimumAvailability` (`announced|inCinemas|released`, Radarr) a connection has the Seerr per-server choices, all optional with defaults: `languageProfileId` (Sonarr v3), `animeProfileId`, `animeRootFolder`, `animeLanguageProfileId`, `animeTags: [id]` (used instead of the plain choices when TMDB lists the show as anime; the request then gets `seriesType: "anime"`), `animeSeriesType` (`standard|anime|daily`, Sonarr: what such a show is sent as; absent = `anime`), `monitorNewSeasons` (default true, Sonarr `monitorNewItems`), `seasonFolder` (default true). The API key is never returned (masked).
- Per connection, `tagRequests` (bool, default `false`, "Anfragen mit Nutzernamen taggen"): every title sent from there gets a tag with the requester's name (lower case, `a-z 0-9 -`, at most 64; created on the service when missing, found again by its label). Seerr's `tagRequests` is imported as is. A title that is there already gets it as well and keeps everything else. When the request goes, the tag goes with the next round (30 seconds), but only one that came from here and only when nobody of that name still asks for the title. A tag that can not be set never holds up the request. In the web: the connection in Settings, Requests.
- `GET|PUT /admin/request-stuck` (admin): `{"days": 7}`, 1 to 365 (unknown fields and other values 400). A request that is `processing` fails with „Kein Download gefunden." when its download was not seen in the Radarr/Sonarr queue for that many days and the service holds no file for it. A queue entry the service rates as an error (`trackedDownloadStatus: error`, `status: failed`) fails it with the service's message („Der Download ist fehlgeschlagen: …") when no other release follows within three minutes; a title somebody removed in Radarr or Sonarr fails with „Radarr oder Sonarr kennt diesen Titel nicht mehr." (asked every ten minutes); a warning (stalled, import blocked) keeps `processing` and shows „Der Download hakt: …" in `error` until it clears. When the search of the service is over (two minutes after the send at the earliest) and it took nothing although the title is out, the request stays `processing` with „Die Suche hat nichts Passendes gefunden." in `error`, for the person who asked too; for a film a manager also reads why („… Radarr sagt: Release is blocklisted", or that a search by hand does show something), asked once after each send because it costs the indexers a search; it goes away with the first download. Each failure is one change (one notice); a manager can `POST /requests/{id}/retry`, also while the search found nothing. In the web: Settings, Requests.
- `POST /admin/arr/test` `{kind, url, apiKey}` and `POST /admin/arr/{id}/test`: live lists of that server `{status, profiles, languageProfiles, rootFolders, tags}` (`languageProfiles` is empty for Radarr and Sonarr v4). The values come from the server, never typed in free.
- `GET /items` with `begun` and `played`: a series named in `kind` goes by the episodes this person may see (missing ones do not count). `begun=true`: one is started or watched and one is still open; `played=true`: it has episodes and none is open; `played=false`: at least one is open. `sort=year` and `sort=rating` put titles without a value last in both directions. With `collection`, the parameters `sort`, `order`, `begun` and `played` are 400.
- `GET /items` (additive): `sort=watched` (what this person watched last; a series goes by its episodes, never watched comes last), `sort=random` (`nextCursor` keeps the order; `seed=<number>` gives the same order again) and `resolution=uhd` (only titles with a file in 4K; a series needs one such episode). Not with `collection`. `audio=de,deu,ger`: only titles with a sound track in one of these languages (codes of two or three letters, up to 8).
- `GET /items/{id}/download?file=<fileId>`: the original file as an attachment, with ranges. Without `file` the version that plays by itself. 403 for who may not download; `user.canDownload` in `GET /me` and in the sign-in answer says it beforehand.
- `POST /items/{id}/subtitles/file?language=<code>`: a subtitle file of one's own as the body (SRT, VTT, ASS/SSA; up to 8 MB), administrators only, like the search.
- `POST /playlists` takes `rule` in place of `itemIds`: `{kind: "movie"|"series", libraryId?, genre?, begun?, played?, favorite?, resolution?, audio?, sort?, order?, seed?}`, the filters of `GET /items`. The list then fills itself (`auto: true` on the playlist; of series it holds the episodes). Adding, moving and removing answer 403, renaming and deleting work.
- `PATCH /user-data/{id}` (additive): `dismissed: true` takes the series of this episode out of "next episode" for this person until they watch more of it. `rating` (0 to 10, `null` takes it back) is what this person gives the title; `userData.rating` says it.
- `GET /items/letters` takes `favorite`, `genre`, `begun` and `played` like `GET /items`; it needs the order by name from A (`sort=name`, `order=asc` or neither), every other order is 400.
- `GET /sync`: with a cursor from before the last start of the server the first page also names the libraries that are shown to nobody (books, photos) as `library_removed`, so an app that still has them drops them.
- `GET|PUT|DELETE /admin/metadata/tmdb` (admin): the TMDB key of the server. `PUT {"key": "..."}` stores it sealed (same check as the setup wizard: 1 to 512 characters, no blanks or control characters, else 400); `GET` and `PUT` answer `{"set": bool, "builtIn": bool, "appliesAtNextStart": true}` (`builtIn`: no key of your own is saved and the release has a built-in one that is not switched off; right after `DELETE` as well). The key never comes back; `DELETE` forgets it and answers the same. Saving and forgetting leave a line in `GET /admin/activity`, without the key. A key from `SWIFTLY_TMDB_KEY` or the key file wins over the saved one, and either wins over the built-in one, and a new key is used after the next start.
- Auto-approve is split like Seerr's bits: movies, shows, and 4K movies/shows each have their own right.
- `GET|PUT /admin/request-auto-approve` (admin): the switch "Anfragen automatisch freigeben", body and answer `{"movie": bool, "tv": bool, "movie4k": bool, "tv4k": bool}` (all off by default; unknown fields 400). It works on top of each user's own auto-approve rights: a request is approved and sent to Radarr/Sonarr at once when either says yes. It is read at every new request, so it holds for everybody, also for accounts made or invited later, and it never writes a right of a person: switched off, only those with a right of their own keep it. The default row (`/admin/request-rights` without `userId`) is for people without rights of their own; the move from Seerr fills it with Seerr's default permissions, automatic approval included, unless it is set already.
- `GET|PUT /admin/request-overrides` (admin): override rules, `{"rules": [{id?, name, enabled?, kind?: "movie"|"tv", is4k?, users: [userId], genres: [TMDB id], languages: ["ja"], keywords: [TMDB id], profileId?, rootFolder?, tags: [id]}]}`. `PUT` replaces all rules (at most 50; the order is the order of precedence; each rule needs one condition and one action; ids are filled in). A rule matches when every condition it names matches (any one value of a list is enough). `is4k`: `true` = only requests in 4K, `false` = only the others, absent = both; it is no condition of its own. When a request is made, the first matching rule that names a profile or folder fills it, tags of all matching rules are added; what the requester chose is never replaced. Only the built-in service (Swiftly Wish) applies them.
- `GET /admin/request-overrides/keywords?q=` or `?ids=1,2` (admin): keywords of TMDB for the rules, by their words or by number, `{"keywords": [{id, name}]}`. A number TMDB does not know is left out.
- `POST /requests/{id}/approve` (manage right): the body is optional. `{"server"?, "profile"?, "root"?, "tags"?, "seasons"?, "languageProfile"?}` changes the request while approving, in one call. `server` is an `/admin/arr` id of the right kind and quality; profile, root folder, tags and language profile (Sonarr v3) are checked against that server's live lists, `seasons` against TMDB. Any wrong choice is 400 and nothing is saved; a request that is not pending is 400 `state`. The answer comes as soon as the approval is stored (`state: "approved"`); it is sent to Radarr/Sonarr behind the answer, and `processing` or `failed` follows on the request and on the `requests` topic of the socket. The same goes for `retry`, `mark-unavailable`, requests that need no approval and the Seerr API's approve and retry.
- `POST /requests/{id}/decline`: `{"reason"?, "block"?}`. The reason (trimmed, at most 300 characters) is kept in `error` and reaches the owner's notice as `args.reason`. `block: true` also blocks the title (admin only, else 403).
- `GET /requests/arr-options` (manage right, plain users 403): `{"services": [{id, kind, name, is4k, isDefault, reachable, profiles, rootFolders, tags, languageProfiles}]}`, read live from each Radarr/Sonarr; never an address or a key. An unreachable service has `reachable: false` and empty lists. With `?kind=movie|tv&tmdbId=` the connection a request of this title goes to also carries `standardProfileId?` and `standardRootFolder?`: what the request gets when nobody chooses (the matching override rule, for anime the anime choice, else what is saved at the connection, else the first one Radarr or Sonarr lists). Absent = it cannot be known. With `?request=<id>` the same for a request that is there already: every connection it may be approved to carries both (its own values and those of a rule count first) and `standardLanguageProfileId?`; `target: true` stands at the one it goes to when nobody picks another.
- Season limits: `quotaSeasons` (per user, `GET|PUT /admin/request-rights`) and `seasons` (server default, `GET|PUT /admin/request-quota`) count seasons of shows per `days`; a request for n seasons costs n, deleting it does not give them back. `null` = no limit. Managers and admins are exempt.
- Over a limit: 429 with `Retry-After` and the error code `request_quota_exceeded` (German message). A blocked title: 403 `request_blocked`. (The Seerr API answers 403 for both, like Seerr.)
- Blocklist (admin, all others 403): `GET /admin/request-blocklist` -> `{"entries": [{id, kind, tmdbId, tvdbId, title, reason, createdBy, createdAt}]}`; `POST /admin/request-blocklist` with `{"requestId"}` (a declined request, else 400) or `{"kind", "tmdbId"?, "tvdbId"?, "title", "reason"?}` (one id is needed; the same title twice returns the first entry); `DELETE /admin/request-blocklist/{id}` (unknown id 404). A title matches by kind and TMDB or TVDB id and is refused for everybody, managers and admins too.

## Delete a title with its files (administrators)

Radarr or Sonarr deletes the files. A version that keeps this locked does not name `delete-title` in `features[]` of `GET /system`; its routes answer
an administrator 400 `delete_locked`, and nobody is asked and nothing is touched.

- **The sign is `delete-title`** in `features[]`. It is there only in a version that may delete, while the requests are the engine's own (not in a
  Seerr) and a Radarr or Sonarr is connected. `GET /system` is read without signing in, so
  the name says nothing about the person: show the entry only when the name is there **and** `GET /me` says the person is an administrator
  (`user.isAdmin`), not to people who may manage requests. The older name `wish-delete-files` is never sent again, by no version.
- The server checks it again on every call: 401 without a sign-in, 403 for everybody who is not an administrator (also for an
  administrator who signed in with a PIN), 404 for an unknown id or one of something else than a film or a show.
- It has a switch of its own. Deleting a request with its files (`POST /requests/{id}/delete-files`) looks at less and stays shut whatever this
  one says.
- It starts from the title in the library, no matter whether somebody asked for it. Radarr and Sonarr delete the files; the engine itself may
  often only read them. Any doubt deletes nothing and is said in a sentence.
- **Every sentence has a code.** Beside each `why`, `text` or error `message` stands `code` (fixed, snake_case) and, when the sentence names
  something, `values`. All of them are in the table below; without a sentence `code` and `values` are `null` too.

### `GET /swiftly/v1/items/{id}/delete-offer`

`{"offered": true}`: show the entry for this title. `false` when nobody could delete it: no Radarr (film) or Sonarr (show) is connected, none of
them has the title, or the library does not know its number. A connected service that only does not answer right now counts as `true`; the preview
then says why nothing can go. Reads only, takes three seconds per service at most, touches no download. The same people and errors as for the
preview; after any error do not show the entry. Ask when the page of the title opens, not when its menu does: an entry must not jump into a
menu that is open already.

### `GET /swiftly/v1/items/{id}/delete-preview`

`id`: a film or a show. Reads only, asks Radarr and Sonarr, and can take a few seconds. A film with a normal and a 4K version:

```json
{
  "fingerprint": "5f0c9a7e41d2b8c36a15e07f94bd2c81",
  "item": {"id": "0b9e…", "kind": "movie", "title": "Sintel", "year": 2010},
  "running": false,
  "possible": true,
  "why": null, "code": null, "values": null,
  "parts": [
    {"id": "4d1f…", "season": null, "quality": "hd", "picture": "hd", "service": "Radarr", "way": "radarr",
     "files": 1, "episodes": 0, "bytes": 4831838208, "downloads": [], "requests": 2, "requestIds": ["51be…", "9d07…"], "watched": true, "searching": false,
     "possible": true, "why": null, "code": null, "values": null,
     "list": [
       {"id": "a1…", "path": "Sintel (2010).mkv", "kind": "video", "needsTick": false, "bytes": 4831838208, "count": 1, "onlyWith": null, "extra": false, "trailer": false},
       {"id": "d4…", "path": "Subs/Urlaub.srt", "kind": "subtitle", "needsTick": true, "bytes": 900, "count": 1, "onlyWith": null, "extra": false, "trailer": false}],
     "stays": [{"name": "Urlaub.mkv", "code": "foreign", "values": null, "text": "Gehört nicht zu diesem Titel und bleibt."}]},
    {"id": "8c02…", "season": null, "quality": "4k", "picture": null, "service": "Radarr 4K", "way": "radarr",
     "files": 0, "episodes": 0, "bytes": 0, "downloads": [{"name": "Sintel.2010.2160p.WEB-DL", "bytes": 21474836480, "progress": 40}], "requests": 1, "requestIds": ["e2a4…"], "watched": true, "searching": false,
     "possible": true, "why": null, "code": null, "values": null, "list": [], "stays": []}
  ]
}
```

A show has one part per season and version. Here (without its `list`) season 1 can go, and season 2 can not:

```json
{
  "fingerprint": "c1b7…",
  "item": {"id": "77aa…", "kind": "series", "title": "Fleabag", "year": 2016},
  "running": false,
  "possible": true,
  "why": null, "code": null, "values": null,
  "parts": [
    {"id": "19c4…", "season": 1, "quality": "hd", "picture": "hd", "service": "Sonarr", "way": "sonarr",
     "files": 5, "episodes": 5, "bytes": 9126805504, "downloads": [], "requests": 1, "requestIds": ["e2a4…"], "watched": true, "searching": false,
     "possible": true, "why": null, "code": null, "values": null,
     "stays": [{"name": "Fleabag.S01E06-S02E01.mkv", "code": "other_season", "values": {"seasons": [2]},
                "text": "Darin steckt auch Staffel 2. Die Datei bleibt, solange nicht alle diese Staffeln gelöscht werden."}]},
    {"id": "a3e0…", "season": 2, "quality": "hd", "picture": "hd", "service": null, "way": null,
     "files": 6, "episodes": 6, "bytes": 11005853696, "downloads": [], "requests": 0, "requestIds": [], "watched": false, "searching": false, "possible": false,
     "why": "Sonarr kennt diese Dateien nicht. Lösch sie im Ordner selbst.", "code": "files_unknown", "values": {"service": "Sonarr"}, "list": [], "stays": []}
  ]
}
```

| Field | Meaning |
| --- | --- |
| `fingerprint` | Stands for everything the preview shows. Opaque, two halves with a dot between them; goes back with the delete. The progress of a download is not in it. |
| `running` | This title is being deleted right now, by whomever and whatever part of it. Then `possible` is `false`, `code` is `delete_running`, `parts` is empty and `fingerprint` is `""`: ask again in a moment. It always goes back to `false`, also after a delete that broke off or an app that hung up; after a restart of the engine it is `false`, and the preview shows what is really there. |
| `possible`, `why` | Can at least one part go? If not, `why` is a sentence for people, for the whole title. |
| `parts[]` | What can be ticked one by one: a version of a film, a season in one version. Parts without `possible` are shown with their `why` and can not be ticked. Ticked at first: of a film every possible part (normal and 4K); of a show nothing, with an "Alle" for everything. Who ticks a season has its normal and its 4K part ticked and can take one of them off again. |
| `parts[].id` | Opaque, stable for the same title, service and season. |
| `season` | `null` for a film; 0 = specials. |
| `quality` | `hd` or `4k`: the version it was asked for in (which Radarr or Sonarr has it). Requests of this version go with it, those of the other stay. Two parts can have the same `quality` when two services of the same kind have the title: tell them apart by `service`. |
| `picture` | `hd`, `4k` or `null` (not read yet, or no file): what the files really are. |
| `service`, `way` | Name of the connection, and who deletes: `radarr`, `sonarr`, `engine` (no service knows the title and the engine may write there) or `null` (nobody can). |
| `files`, `episodes`, `bytes` | What goes from the disk with this part. What `stays` is not counted. |
| `downloads[]` | Running downloads that are cancelled with it. A part can consist of a download or a request alone. |
| `requests` | How many requests (of everybody) go or lose this season. One that was fulfilled and whose files have left the library since does not count: it stays in the list of requests, and the title can be asked for again. |
| `requestIds` | The ids of these requests. A request over several seasons stands at each of them: count every id once. It goes away only when every part that names it is chosen; else it loses the chosen seasons and stays for the others. |
| `watched` | It is ticked (monitored) at the service of this part: a release that comes along is taken, also a better file of what is here. A part can consist of this alone: a second Radarr that has the film without a file, or a season that is still to come or was deleted. That is no search. Deleting it means that the service stops looking. A title counts as gone only when it is gone, or not looked for any more, in every connected service: whatever is not ticked is still there, and an app must not call the whole title deleted then. |
| `searching` | The service searches for it right now (a search that runs or waits there). `false` when it does not say. Not part of the `fingerprint`. |
| `list[]` | Every file that can go with this part, sorted by `path`: its videos, and all that lies in the folder and that Radarr or Sonarr may take along, whatever its name. Nothing that is not in here goes, except for the known limits named at `gone[]`. Empty for a part without files and for one that is not `possible`; with `way` `engine` only the videos. |
| `list[].id` | Opaque. The same file has the same id in every part; a file that was changed or replaced has another one. Goes back with the delete. |
| `list[].path`, `kind` | The path below the folder of the title, with `/`, to show. `kind`: `video`, `subtitle`, `picture`, `nfo`, `season_info` (the `season.nfo` in the folder of a season) or `other`; show an unknown one as `other`. When two files of the preview would be shown with the same path (HD and 4K in two folders), both have so many folders in front that they differ. |
| `list[].needsTick` | `false`: surely of a video of this part (or a note of a media program or litter of the system, below), confirmed by the button itself. `true`: unknown, or it may be of another version, episode or title: the person has to tick it, never beforehand. When one chosen part lists it with `false`, it needs no tick. For a season, a file is of another one only when Sonarr itself says so (`/api/v3/parse`), also when it has the name of a video Sonarr has on record there (`Show - S02E01.de.srt`): in `Season 02/[Grp] Show - 01 (S02E01).de.srt` it reads season 1 and keeps it with that one, so the list of season 1 has it, `true`. It reads names, and `Season 02/German.srt` or `Show - 01.srt` is one of season 1 to it, so the list of season 1 has them too, to be ticked. No clear answer: listed, `true`. Its clear answer counts only for this very path, in the same look, and while it reads a file of its own right. A picture or music file in which Sonarr clearly reads no episode is not listed (never so with the specials); no name is enough for that, `poster.jpg` is asked about like any other. A video or an unknown file in a folder like `extras` that lies with the season is always listed, `true`; extras of the show or of another season are left out by a clear answer about each. Named without a tick: `tvshow.nfo` (a small file; left out only in the folder of the show and when Sonarr clearly reads nothing in it), the `.plexmatch` of the show and `desktop.ini`, and a `season.nfo` (any capitals) that is an ordinary file under 1 MB (1,000,000 bytes) right in the folder of a season: listed, `false`, `kind` `season_info`; with another season only when Sonarr does not clearly read nothing in it. |
| `list[].bytes`, `count` | `count` 1: a file. A folder of preview pictures (`.trickplay`) is one entry, both are `null`. |
| `list[].onlyWith` | `null`: goes with this part. Else the ids of all parts that have to be chosen for it to go (a file with episodes of two seasons, and what surely is of it). It stands in the list of each of them and counts only when all are chosen; else the file stays. |
| `list[].extra` | `true`: it lies in a folder like `extras`, and the service does not have it as an episode or film in the same look. Any other video or packed file nobody can place locks the season (`file_beside_unsafe`). There can be many extras: show them in one line that unfolds ("12 Extras"), never leave them out. Sonarr may leave them there; then they are in `left`. |
| `list[].trailer` | `true`: a video outside such a folder that only its name calls a trailer (`Show-trailer.mkv`) and that Sonarr does not have as an episode. Beside the episodes that go it stands in `stays`; elsewhere it is listed with a tick, unless Sonarr clearly reads no episode in it. |
| `stays[]` | Videos and other files beside it that stay: `code` is `foreign` (not of this title), `unread` (a video the library has not read that may be the title: its name begins like it, the next scan would take it for this film by the name or number of its folder, or it is an episode in the folder of the show; every other video beside it is named too), `other_title` (another title of the library), `other_season` (a file with episodes of several seasons; when all of them are chosen it goes), `extra` (a trailer or another extra of the title, what lies in a folder like `extras`, or a picture of the season like `folder.jpg`: Radarr and Sonarr never take these along), or `more` (a count in place of the names, `name` is `…`). `text` is a sentence for people. |

**Which file is it.** Radarr or Sonarr deletes a file only when it surely is the one the library shows: the entry has the number (TMDB, TVDB) of
the title, exactly one file of the title in the library has the same folder, name and size, and its place is proven. Size alone proves nothing. The place
is proven when both name the same full path. In containers they do not (`/movies` there, `/media/movies` here); then all of this has to hold:

1. The path is the same from the root folder of the service down, not only in its last names, and that root folder is known.
2. No other root folder of the service could be the same place: none is this very folder by its path or shares more names with it. When one fits
   equally well, the other titles of the service must decide.
3. Of the other titles the service has files of below this root, at most one in five is missing here. A copy of a few films is another place.
4. The server can not see the path of the service itself, or it is the same file there (device and inode).
5. No second file of this name lies at the same place below another folder of the library.

Also for the same full path the two folders must not lie on two disks. Compared are the size of the disk the service names (`/diskspace`, the
nearest folder it lists) and the one here; more than one percent apart is another disk. The free space only tells two disks of one size
apart, from a tenth of the disk (and at least 50 GB) on, so that downloads do not matter. The comparison does not count when it can not be
relied on: the service names no size, its nearest disk has other free space than the folder itself, a size nobody can have, or the folder here is a
pool (mergerfs, the shares of Unraid). Then the points above decide alone.

Whatever the paths are: when the service shows what lies in its folder (`/filesystem`), the file has to be in it and was written at the same
time. In any doubt it stays (`file_place_unclear`, with both folders in `values`); a place that is proven is not mentioned at all. What can not be told apart is a complete mirror of the whole folder on the same disk (or on
one nobody names the size of), with the times of the files kept, that the service uses in place of the folder of the library and that the server
can not see. Then the service deletes the file of the mirror: that copy is lost, the file of the library stays, and the answer says that it is
still there (`file_still_there`), not that the title is gone.

`way` is `engine` for files only while this way is released, which it is not yet: until then files no service knows are never possible
(`files_unknown`, `no_service`). It is for a title that neither Radarr nor Sonarr has, and only where the server may write. The server then
takes the video files alone; subtitles and pictures beside them stay and are named in `left` of the answer.

### `POST /swiftly/v1/items/{id}/delete`

Body `{"fingerprint": "5f0c…", "parts": ["4d1f…"], "files": ["a1…", "d4…"]}`: the fingerprint of the preview the person saw, the parts they ticked, at least
one, and the ids of **all** entries in the lists of these parts, those without a tick needed and those the person ticked (at most 20,000; `[]` when they have none). An entry with
`onlyWith` belongs in only when all its parts are chosen. One file can not be kept while the rest goes, because Radarr and Sonarr have no such way: without its tick nothing goes (400
`list_unconfirmed`). A body without `files` is of an app from before the list: 400 `list_missing`, whatever else it says. An id that is in none of the lists is 400 `invalid_request`. No other
fields; there are no single episodes. Only what was chosen goes. Files, watching, requests and downloads of the other version and of the
other seasons stay as they are. A season of a show
that is watched but has no files yet is a part of its own, so deleting season 1 leaves it as it is; only when every part of a service is chosen does
that service stop waiting for new seasons.

The server reads everything again. When it is no longer what the preview showed, it deletes nothing and answers **409 `delete_changed`**: read the
preview again and let the person confirm again. When only the files of the list are no longer the same, that is **409 `list_changed`**. While this title is being deleted already, the whole or any part of it, it answers **409
`delete_running`** and starts nothing: of two at once exactly one runs. A chosen part that is not `possible`, or an unknown one, is 400 and nothing goes.

What then happens, in this order: the service stops looking for it, its downloads are cancelled there, everything is read once more, each file is
deleted by its own number right after it and the folder around it were read again (a file that is new, changed or not confirmed: this video and all after it stay), the disk is looked at, the requests go, the library forgets the files. The entry in Radarr or
Sonarr stays, not monitored, so no import list brings the title back; asking for it again works at once. The work goes on when the app hangs up.

```json
{
  "done": true,
  "text": null, "code": null, "values": null,
  "parts": [{"id": "4d1f…", "season": null, "quality": "hd", "files": 1, "bytes": 4831838208, "left": 0, "why": null, "code": null, "values": null}],
  "stays": [{"name": "Urlaub.mkv", "code": "foreign", "values": null, "text": "Gehört nicht zu diesem Titel und bleibt."}],
  "gone": [{"path": "Sintel (2010).mkv", "kind": "video", "listed": true}],
  "left": [{"path": "Subs/Urlaub.srt", "kind": "subtitle", "code": "left_there", "values": null, "text": "Liegt noch da."}],
  "requests": 2,
  "downloads": 0,
  "itemGone": false
}
```

It broke off halfway (here without `gone` and `left`), still 200, because something is gone already, or at least is not looked for any more:

```json
{
  "done": false,
  "text": "Es ist noch nicht alles gelöscht. Dateien weg: 3, noch da: 3. Versuch es noch mal.",
  "code": "delete_unfinished", "values": {"gone": 3, "left": 3},
  "parts": [
    {"id": "19c4…", "season": 1, "quality": "hd", "files": 3, "bytes": 5476083302, "left": 0, "why": null, "code": null, "values": null},
    {"id": "b7d5…", "season": 2, "quality": "hd", "files": 0, "bytes": 0, "left": 3, "why": "Sonarr antwortet nicht mehr.",
     "code": "service_gone", "values": {"service": "Sonarr"}}
  ],
  "stays": [], "gone": [], "left": [], "requests": 1, "downloads": 0, "itemGone": false
}
```

| Field | Meaning |
| --- | --- |
| `done` | Every chosen video is gone, seen on the disk, and cleaned up. It says nothing about the files beside them: see `left`. Only then say "deleted". `false`: show `text`, read the preview again and offer the rest; a second delete finishes it. With `version_left` (never to be shown as a plain "deleted") the chosen files are gone, but a video that may be the title too still lies there: the library has to be read again. |
| `parts[]` | The chosen parts: `files` and `bytes` are gone, `left` files are still there or could not be checked, `why` says why. |
| `gone[]` | What was in the folders before and is not there any more, seen on the disk after the service had its time (up to 5 seconds). `listed` `false`: it was not in the list, for example a picture Sonarr said it reads no episode in. The known cases are in [Known gaps](LIMITATIONS.md#known-gaps), no other must happen; show it when it does. |
| `left[]` | What was confirmed and still lies there: show it whenever it is not empty, also when `done` is `true`. After a delete that broke off the videos that did not go are in it, too. |
| `requests` | Requests that are gone or lost these seasons. |
| `downloads` | Downloads that were cancelled. |
| `itemGone` | The film or show of the path has left the library: leave its page. |

Refusals before anything changed are 400 (409 for `delete_changed`, `list_changed` and `delete_running`) with a code of the table, and the `message` is its sentence
with " Es wurde nichts gelöscht." behind it (not with `delete_running` and `file_place_unclear`):

```json
{"code": "service_silent", "values": {"service": "Radarr 4K"}, "message": "Radarr 4K antwortet nicht. Es wurde nichts gelöscht.", "requestId": "…"}
```

A file can stay visible for a while after the service took the order (a recycle bin on another disk, a network drive that answers from memory).
Then the answer is `delete_unfinished` with `file_still_there` at the part, never `delete_stopped`, and once it is gone a second delete cleans up.

Both routes are for administrators; an API key counts as one here. The limits of an administrator (libraries, age, tags) count too: a title they
hide is 404, and a copy they hide stays, is not named, and shows only as a part with the code `hidden`.

A request for the deleted seasons that is left over after a delete broke off, also by a restart of the server, does not go on loading: it
becomes `failed` and says that the title has to be asked for again.

While a Seerr holds the requests both routes answer `delete_elsewhere`: its requests would stay behind. A body of the wrong shape is the usual 400
`invalid_request`, and 401, 403 and 404 are those of every route (`docs/api-v1-errors.md`), without `values`.

### Codes

Every code of the two routes with its sentence. `{…}` are the `values`: `service` is the name of the connection (or "Radarr"/"Sonarr" when none is
meant), `file` and `name` are names, `gone`, `left` and `files` numbers, `source` "TMDB" or "TVDB", `seasons` a list of season numbers (0 = specials) that
reads "Staffel 2 und Staffel 3" in the sentence, `there` (the folder of the file as the service names it) and `here` (as the server does) come with `file_place_unclear` and are not in its sentence: show both beside it. The engine sends no code that is not here (test `every_code_is_in_the_contract`).

<!-- delete codes -->
| code | where | sentence |
| --- | --- | --- |
| `delete_locked` | error | Titel löschen ist in dieser Version noch nicht freigegeben. |
| `delete_elsewhere` | error | Die Anfragen liegen in Seerr. Lösch den Titel dort. |
| `delete_running` | preview, error | Dieser Titel wird gerade gelöscht. |
| `delete_changed` | error, result | Seit der Vorschau hat sich etwas geändert. Sieh sie dir noch mal an. |
| `list_missing` | error | Diese App zeigt noch nicht, welche Dateien mitgehen. Lösch den Titel in der Weboberfläche. |
| `list_unconfirmed` | error | „{file}“ ist noch nicht angehakt. |
| `list_changed` | error, result | Im Ordner liegt jetzt etwas anderes als in der Liste: „{file}“. Sieh sie dir noch mal an. |
| `part_unknown` | error | Diesen Teil des Titels gibt es nicht. |
| `title_empty` | preview | Von diesem Titel ist nichts mehr da. |
| `title_ids_clash` | preview, error | In der Mediathek teilen sich zwei verschiedene Titel eine Nummer. Ordne sie erst richtig zu. |
| `title_id_missing` | part | Die Mediathek weiß nicht, welcher Titel das bei {source} ist. Ordne ihn erst zu. |
| `no_service` | part | Es ist kein {service} verbunden. Lösch diese Dateien im Ordner selbst. |
| `files_unknown` | part | {service} kennt diese Dateien nicht. Lösch sie im Ordner selbst. |
| `service_silent` | preview, error | {service} antwortet nicht. |
| `service_key` | preview, error | {service} nimmt den API-Schlüssel nicht an. |
| `service_title_unclear` | preview, error | {service} sagt nicht klar, welcher Titel das ist. |
| `service_files_unclear` | preview, error | {service} sagt nicht klar, welche Dateien zu diesem Titel gehören. |
| `file_not_in_library` | part | Die Mediathek kennt „{file}“ nicht so, wie {service} sie führt. Lies sie neu ein. |
| `file_ambiguous` | part | „{file}“ liegt mehrmals in der Mediathek. Es ist nicht klar, welche Datei {service} löschen würde. |
| `file_not_seen` | part, result | „{file}“ ist gerade nicht zu sehen. Vielleicht ist die Platte nicht eingehängt. |
| `file_changed` | part, result | „{file}“ hat sich geändert, seit die Mediathek sie gelesen hat. Lies sie neu ein. |
| `hidden` | part, stays | Etwas davon darfst du nicht sehen. Es bleibt. |
| `file_hidden` | part | Die Mediathek zeigt „{file}“ gerade nicht. Lies sie neu ein. |
| `file_season_differs` | part, stays | Die Mediathek zählt „{file}“ zu einer anderen Staffel als {service}. |
| `file_place_unclear` | part | {service} nutzt für „{file}“ einen anderen Ordner. Deshalb wird nichts gelöscht. |
| `file_came_in` | result | {service} hat „{file}“ gerade noch einsortiert. Lies die Mediathek neu ein und lösch dann noch mal. |
| `file_two_services` | part | {service} führt „{file}“ auch. |
| `file_two_titles` | part | In der Mediathek gehört eine Datei „{file}“ auch zu etwas anderem. |
| `file_beside_unsafe` | part, result | „{file}“ gehört nicht sicher zu diesem Titel, und {service} würde sie mitlöschen. Leg sie woanders hin. |
| `folder_unclear` | part | Der Ordner „{file}“ lässt sich nicht prüfen, und {service} könnte daraus mehr löschen. |
| `file_link` | part | „{file}“ ist nur eine Verknüpfung. Lösch die Datei dort, wo sie liegt. |
| `file_season_unknown` | part | Die Mediathek weiß nicht, zu welcher Staffel „{file}“ gehört. |
| `service_folders_unclear` | part | {service} sagt nicht, ob dieser Ordner zu einem anderen Titel gehört. |
| `folder_other_title` | part | {service} führt den Ordner „{file}“ unter einem anderen Titel. |
| `folder_read_only` | part | Der Server darf im Ordner von „{file}“ nichts löschen. Lösch sie im Ordner selbst. |
| `engine_refused` | error, result | Der Server konnte „{file}“ nicht löschen. |
| `tied_blocked` | part | Alles davon steckt in Dateien, die nicht gelöscht werden können. |
| `tied_alone` | error | Alles davon steckt in Dateien, zu denen auch {seasons} gehört. Wähl das mit aus. |
| `download_shared` | part | Der Download „{name}“ bringt noch etwas anderes mit. Warte, bis er fertig ist. |
| `download_other_season` | error | Der Download „{name}“ bringt auch {seasons}. Wähl das mit aus oder warte, bis er fertig ist. |
| `foreign` | stays | Gehört nicht zu diesem Titel und bleibt. |
| `unread` | stays | Könnte auch zu diesem Titel gehören. Die Mediathek kennt es noch nicht, es bleibt. |
| `other_title` | stays | Gehört zu einem anderen Titel der Mediathek und bleibt. |
| `other_season` | stays | Darin steckt auch {seasons}. Die Datei bleibt, solange nicht alle diese Staffeln gelöscht werden. |
| `extra` | stays | Ein Extra dieses Titels. Es bleibt liegen. |
| `more` | stays | Weitere Dateien, die bleiben: {files}. |
| `left_there` | left | Liegt noch da. |
| `delete_unfinished` | result | Es ist noch nicht alles gelöscht. Dateien weg: {gone}, noch da: {left}. Versuch es noch mal. |
| `delete_stopped` | result | Es wurde noch nichts gelöscht, aber {service} sucht den Titel nicht mehr. Versuch es noch mal. |
| `service_gone` | result | {service} antwortet nicht mehr. |
| `service_busy` | result, error | {service} arbeitet gerade an diesem Titel. Warte einen Moment. |
| `service_refused` | result | {service} hat das Löschen abgelehnt. |
| `still_watched` | result | {service} hat nicht bestätigt, dass es den Titel nicht mehr sucht. |
| `download_stuck` | result | {service} hat den Download nicht abgebrochen. |
| `file_still_there` | result | {service} meldet „{file}“ als gelöscht, sie liegt aber noch da. |
| `requests_left` | result | Die Dateien sind weg, die Anfragen noch nicht. |
| `version_left` | result | Gelöscht, aber „{file}“ liegt noch da. Zeigt die Mediathek die Datei nicht, lies sie neu ein. |
| `library_left` | result | Die Dateien sind weg, die Mediathek zeigt sie noch. |
<!-- /delete codes -->

Nothing has to be reloaded: the library changes come over `GET /events` as `changes` (`item_removed`, `item`), a request that changed as `request`
(topic `requests`), and Jellyfin apps get `LibraryChanged`. A request that is gone sends nothing of its own, as with `DELETE /requests/{id}`: read the list again
after the answer.

## Ask for a title to be deleted, under `/swiftly/v1/requests/deletions`

Anybody asks, an administrator says yes or no. Nothing here deletes by another way than `POST /items/{id}/delete`.

- **The sign is `delete-requests`** in `features[]` of `GET /system`: the requests are on and the engine's own, and this version may delete. Without it the routes are 404. It does not say who may: `askDelete` of `GET /requests/rights` does (on for everybody who may request titles, until an administrator switches it off).
- `askDelete` in `GET|PUT /admin/request-rights` is that switch. A body without it changes nothing about it.
- A title has one open entry, however many people ask and whichever copy they ask at. Films, series, artists, albums and songs. A title the person may not open is 404, without the right it is 403.

| Route | Who | What |
|---|---|---|
| `GET /requests/deletions/item/{itemId}` | everybody | `{"allowed": bool, "request": Entry or null}` for the page of a title: may this person ask, and their entry (for who manages requests the one of anybody) |
| `GET /requests/deletions?state=&own=&limit=&offset=` | everybody | `{"deletions": [Entry], "total": n}`, newest first. Own ones; who manages requests gets all of them, with `own=true` only theirs. `state`: `open`, `deleted`, `declined`, `withdrawn`. `limit` 1 to 200, 50 without it |
| `POST /requests/deletions` | `askDelete` | `{"itemId", "seasons"?: [1, 2], "reason"?}` -> Entry. No seasons: the whole title. `reason` up to 500 characters. Asked again it is the same entry with the new words |
| `POST /requests/deletions/{id}/withdraw` | who asked | -> Entry, `withdrawn`: that is over for this person. While others still ask it stays `open` for them |
| `POST /requests/deletions/{id}/decline` | who manages requests | `{"reason"?}` -> Entry |
| `POST /requests/deletions/{id}/approve` | administrators | the body, the answer and the errors of `POST /items/{itemId}/delete`, and the Entry as `request`. Read `GET /items/{itemId}/delete-preview` first |
| `POST /requests/deletions/{id}/done` | administrators | -> Entry, `deleted`. For a title Radarr and Sonarr do not have (`delete-offer` says no): somebody removed it by hand. The engine touches no file |
| `GET /requests/deletions/{id}/files` | administrators | of music: `{"fingerprint", "files": [{"path", "bytes", "goes", "why"?, "with"?}], "more"?}`, what goes and what stays; paths are relative to the library. `with` names files Lidarr deletes beside a song, such as its lyrics; `more: true`: there are files the reader may not see, they are not named and stay |
| `POST /requests/deletions/{id}/approve` | administrators | of music: `{"fingerprint"}` -> `{"done", "gone", "request": Entry}`. Lidarr deletes the files it knows, others stay (`why: "no_service"`, also when it is not proven that Lidarr's file is this one; `in_use`: it is being downloaded or played; `unreadable`: its folder can not be read right now; `shared`: other songs are in it). When the files are no longer those of the list: 409 `delete_changed`, and nothing goes |

`POST /requests/deletions/{id}/done` is 409 `still_there` while a file of the title is there. In `GET /requests/deletions` music is only there with `music=true`: apps that do not know it never see it.

`Entry`: `{id, itemId, kind: "movie"|"tv"|"artist"|"album"|"track", artist?, tmdbId, title, year, state, seasons: [n], own, reason, answer, createdAt, updatedAt}`, for who manages requests also `people: [{userId, userName, hasAvatar, seasons, reason, createdAt}]`. Others read only their own `seasons` and `reason`. `answer` is the reason of a no.

An entry becomes `deleted` when nothing of what was asked for is left in the library, also when an administrator deleted the title from its page. After a part of it, or a delete that broke off, it stays `open`. While it is being deleted it can be neither declined nor taken back, and one that is decided stays so: both are 400 with the field `state`.

Notices: `delete_request_pending` to who manages requests, `delete_request_done` and `delete_request_declined` to everybody who asked. They carry `deleteRequestId`. On the `/events` socket (topic `requests`) a change says `{"type":"delete_request","id":"…","state":"…"}` to whoever may read the entry.

## Issues (Probleme melden), under `/swiftly/v1/requests/issues`

The Swiftly twin of Seerr's `/issue` routes. Only the built-in service answers: with a Seerr in charge these routes are 404 (the Seerr proxy has `/api/v1/issue`). Rights are bits of `perm` in `GET /requests/rights` (Seerr's values): `MANAGE_ISSUES` 1048576, `VIEW_ISSUES` 2097152, `CREATE_ISSUES` 4194304; a manager has all three. No issue right at all = 403 on every route. Without view/manage a user sees only their own issues; another person's id is 404.

- `GET /requests/issues?status=open|resolved&user=&sort=modified&limit=&offset=` -> `{issues: [Issue], total}`. `limit` 1..200 (default 50); `user` counts for viewers and managers only.
- `GET /requests/issues/count` -> `{total, video, audio, subtitles, other, open, resolved}`.
- `POST /requests/issues` `{kind: "movie"|"tv", tmdbId, type: "video"|"audio"|"subtitles"|"other", message, season?, episode?, user?}` -> `Issue`. Create right needed (403). `message` is 1..4000 characters. A movie has no season; an episode needs its season (`season` 0 = whole title). `user` (report for somebody else) is for managers. The title comes from TMDB (`external_failed` when it does not answer). Rate limited like requests.
- `GET /requests/issues/{id}` -> `Issue`; `DELETE` -> `{deleted: true}`: a manager, or the reporter while nobody else wrote a comment.
- `POST /requests/issues/{id}/comments` `{message}` -> `Issue`; `POST .../resolve` and `.../reopen` -> `Issue`. For managers, or the reporter on their own issue; a viewer who is not the reporter gets 403.
- `PUT /requests/issues/comments/{id}` `{message}` -> `Comment` (author only); `DELETE` -> `{deleted: true}` (author or manager).
- `Issue`: `{id, kind, tmdbId, title, poster, type, status: "open"|"resolved", season, episode, userId, userName, modifiedBy, createdAt, updatedAt, comments: [Comment]}`; `Comment`: `{id, userId, userName, message, createdAt, updatedAt}` (oldest first; the first one is the text of the report).
- Notices: `issue_created` to managers, `issue_comment` and `issue_resolved` to the reporter (see Notices). The item detail answer carries `providerIds` (`Tmdb`), which the web uses to name the title.

## Discover rows and the home (Swiftly Wish, built-in requests)

Only while the built-in requests answer (switch on, not Seerr): every route here is "not found" otherwise. Rows are what Seerr calls sliders.

- `GET /swiftly/v1/discover/rows` lists the rows the admin switched on, in the admin's order: `{rows: [{id, title, kind, media?}]}`. `kind`: trending, popular, upcoming, genre, studio, network, keyword, language, recentlyRequested, recentlyAdded. `media`: `movie` or `tv`.
- `GET /swiftly/v1/discover/rows/{id}?page=1` gives one row with `items: [{tmdbId?, kind, title, year?, poster?, backdrop?, image?, status, inLibraryItemId?}]`. `status` is `none`, `requested`, `pending`, `available` or `partial` (one rule on the server; apps only draw it). `poster` and `backdrop` are TMDB paths (poster via `GET /discover/poster?path=`); `image` is the library's own picture. `releaseDate?` is `yyyy-mm-dd` (movie release, show first air date, album release) and may lie in the future, so a client can write "kommt am 16. Dez." under a normal cover. An off or unknown id is 404, so no free-form TMDB queries. Rows with TMDB are cached 5 minutes, equal calls at the same time share one TMDB call, the server keeps below 40 TMDB calls per 10 seconds, and an old copy answers when TMDB fails or says 429.
- `GET /swiftly/v1/discover/{kind}/{id}` (additive): `card.releaseDate?`, `itemId?` (the page of the title in the library, only for who may open it; also answered without the request right, with `card`, `inLibrary` and empty seasons; what lies only in a library closed to the person reads as not here, and asking for it is 403 `request_blocked`), `only4k?` (`true` = the film is here, but only in 4K, and a 4K Radarr is connected: HD can be asked for) and, for shows, `seasonStatus: [{season, episodes, aired, have, airDate?, status, asked?}]` with `status` `available|partial|requested|pending|upcoming|none` (library, then requests, then upcoming; season 0 only while `options.specials`; `asked: true` = part of a request that still counts, also when some of it is here). `seasonsHave` is unchanged. Details: `docs/CLIENT-CONTRACT.md` section 13.
- `notOut?` (additive): `{"on": "yyyy-mm-dd"|null}` = requested, and nothing of it is out yet; `on` is the day it comes out, `null` while nobody knows it. It stands on a request and on each of its `seasons` (`GET /requests`, `POST /requests`, the socket), on the `request` of a card or a title under `/discover` and on a `DiscoverItem`; absent once it is out. For a film Radarr holds back it is the day Radarr waits for. `progress` and `error` of a card's `request` follow the request; `progress` is left out for a request over several seasons, `error` is only for who asked and who manages requests. A series, too, says why nothing was taken (`error`: "Die Suche hat nichts Passendes gefunden. Sonarr sagt: …"), in the words of Sonarr.
- Turning pages (additive): the answer of `GET /swiftly/v1/discover/rows/{id}` has `nextPage?`, the `page` to ask for next, absent at the end of the row. Take it as it comes: titles above the age limit, blocked titles and titles of the pages before are left out, and what that costs is filled up from the next pages, so one answer may hold several of TMDB. `edition?` names the state of the list the page belongs to: send it along with the next `page` (`?page=2&edition=<number>`) and all pages fit together. Without it, or when the server no longer has that edition, titles of the pages before may come again. A page may have no titles and still a `nextPage` (strict age limit): go on, with a bound of your own. Items also carry `requestId?` (only for who may open that request) and `onWatchlist?` (`true` or absent).
- `GET /swiftly/v1/discover/services` (additive, feature `discover-services`, built-in requests only, 404 while a Seerr answers) -> `{region, services: [{id, name, logo?}]}`: the streaming services of the server's country (`metadata.country`, else the country in the language or the one a language is at home in, `pl` -> `PL`, else the one the server started with), at most 20, the best known first, named by TMDB. `logo` is a path for `GET /discover/poster?path=&size=logo`. A shop that only rents out or sells is left out. `service=<id>` narrows `popular-movie` and `popular-tv` to what is streamed there with a subscription, free or with ads; on any other row it is 400. The list is kept for a day, the rows like all others. The data is JustWatch's: TMDB asks everybody who shows it to name JustWatch as the source.
- Blocked titles are in none of the lists that offer something: the rows, trending, popular, upcoming, similar and recommended. The search and a person's titles still show them.
- `GET|PATCH /swiftly/v1/admin/discover` (administrators): `{home: bool, sliders: [{kind, media?, data?, title, enabled}]}`. `home` (default on) puts a discover row on top of the apps' home. `sliders` is the whole list; its order is the show order. `data` is a TMDB id (genre, studio, network, keyword) or a language code (language); studio and keyword are movie rows, network a show row. At most 30 rows, 1 to 60 characters per title.
- `GET|PUT /swiftly/v1/me/settings`, field `arrivalsClosed` (optional): the ids of the requests whose "is here" card on the start page the person closed, newest last, at most 64 (1 to 64 characters of letters, digits and `-` each; anything else is 400 and nothing is stored). `PUT` replaces the list. One list for every device of the account; the Jellyfin user object does not carry it. `arrivalsSince`: when this person's start page first asked for arrivals (Unix ms of the server, `null` = never). `PUT {"arrivalsSince": true}` sets it to now, once; a later one changes nothing. The web shows a card only for a request that became available after it and within the last 14 days, and never for one with `imported: true` (`GET /requests`: brought along from a Seerr, and not known to have arrived after the move).
- `GET|PUT /swiftly/v1/me/settings`, fields `playerCardClosed` and `musicCardClosed` (booleans, `false` until set): this person closed the card in the web pages that leads to Swiftly Player or Swiftly Music. One value for every device of the account; the Jellyfin user object does not carry them.
- `GET|PUT|DELETE /swiftly/v1/me/home-layout` (own account): the person's order of the home rows, one source for the web and the apps. `{sections: [{id, hidden}]}` in show order; an empty list means the default order. `PUT` takes the whole list (at most 64 rows; `id` 1 to 64 characters of letters, digits, `:`, `-`, `_`, no id twice; `hidden` defaults to false), `DELETE` resets. Ids are the client's names for its rows: `continue`, `nextUp`, `latest:<library id>`, `because`; a row the list does not name shows after the named ones in its default place, and ids a client does not know are kept, so a newer app's rows survive an older one. Stored in the user's configuration beside the display preferences; the Jellyfin user DTO never shows it.
- `GET /swiftly/v1/admin/tasks` carries two more stable fields per task: `categoryKey` (`library|media|maintenance`) and `schedule` (`{kind:"interval",secs}`, `{kind:"night",startMinute,window}` or `{kind:"change"}`); clients word them in their own language and translate names by `key`. The German `category` and `triggerText` stay.
- `GET /swiftly/v1/home` (additive): after `continueWatching`, `nextUp` and `latest` come `discover: {enabled, rows: [{id, title, kind, media?, items?}]}` and `requests: {canRequest, pending}`. `discover` is absent unless requests are on (built-in), the user may request and the admin's `home` switch is on; only the first row that has titles carries `items`. `requests.pending` counts the user's own open requests. A TMDB failure never fails the home, the rows just come without titles. `because: {id, title, items}` names a film or series the person watched lately and at least five titles of the library like it that they have not begun; absent when there are fewer.

## Take over the libraries of an old server (administrators)

`POST /swiftly/v1/admin/import/libraries` takes the same body as `POST /swiftly/v1/admin/import` (`source`, `mode`, `dbFile` or
`url` and `token`, `pathMaps`, `dryRun`, default `true`), and `leaveOut`: the `source` ids of old libraries that must not come
over. It takes over names, kinds, folders and metadata language and starts their scan, also when the client no longer waits for
the answer. Call it before `POST /admin/import`: people's library access and history hang on the libraries.

Each folder is looked for in this order: `pathMaps`, the same path here, a folder of the same name that holds most of the titles,
any media folder that holds them, the move the other folders have shown, the only folder of that name (not when two old folders
have it). The same path only counts when the old titles lie in it;
without titles to compare (music) a whole media folder such as `/media` is never taken. Folders outside the media folders are
refused.

Answer (camelCase): `dryRun, libraries[{source, name, kind, language?, roots[{from, to?, status}], action, reason?, id?, with[],
replaces[], beside[], holdsMore}], leftOut[{name, folder}], settingsKnown, language{language?, country?, action}, notes[]`. `status`: `mapped`, `same`,
`found`, `missing`, `refused`, `inside` (another library that comes over has this folder), `removed` (it came over once and was
taken out here; it does not come back). `action`: `create`,
`adopt` (a library that is here changes), `keep`, `skip`; `reason` of a skip: `disabled`, `deselected` (`leaveOut`), `feature_off`,
`folder_missing`, `inside` (a larger library that comes over holds it, whatever their order), `in_use`, `overlaps`, `named`
(`SWIFTLY_LIBRARIES`), `removed` (all of its folders), `too_many`. `with` names the libraries the reason is about (with `disabled` and `deselected`: the ones that come over around its folder; that folder stays out of them), `replaces` the ones here that become part of
this one or give way to it. `beside`: libraries here that have a part of the folders and to which single people have a right; they
never grow, and the other folders become a library of their own. `holdsMore`: there is much more in the folders than the old library
had, so people who could not see everything get no access by themselves. `settingsKnown: false`: the source does not say which libraries were switched off (only the database
was copied, without `root/default`). `language.action`: `take`, `keep` (one was chosen here already), `unknown`. A second run answers `keep`
for every library and changes nothing.

`leftOut`: while the first-run setup is open, a library the server made by itself for a folder the old server does not show goes
away, so the result looks like the old server. It is not made again at a restart; the setup offers the folder unticked (`leftOut` in
`GET /setup/detect`). A library somebody chose, one that is in use and one that may be a folder not found yet stay. After the
setup only an unused library the server made by itself can still become part of a library that holds all of its folder. Libraries
named in `SWIFTLY_LIBRARIES` keep their name, kind and folders at any time, and none is added to them.

Reading a large old server takes minutes. With `"background": true` in the body, `POST /admin/import`, `/admin/import/libraries`,
`/admin/import/jellyfin` and `/admin/import/seerr` answer after a second: with the report, or with `202 {job, progress?}`. Then
`GET /swiftly/v1/admin/import/jobs/{id}` gives the report (or the error) as the call itself would have, or the same `202` again after a
second; ask until it is no 202. The answer can be fetched for ten minutes. Without `background` the call stays open until it is through.
`progress` is `{step, done, total}`: `step` is `server`, `titles`, `collections`, `rights`, `playlists`, `states`, `music`, `compare` or
`write`; `total` 0 means that the number is not known; `rights`, `states` and `music` count people.

Who asks for the same while it runs joins it and gets a `job` of their own; the old server is read once. A client that waits no longer
says so with `DELETE /swiftly/v1/admin/import/jobs/{id}` (204). A preview ends three seconds after the last of them left, or when nobody
asked for two and a half minutes; its answer is then 400 `cancelled: ...`. A run that writes always goes on to its end.

`GET /swiftly/v1/admin/import/libraries` answers `{waiting}`: `true` until the scan has read the titles of these libraries.
Until then a real `POST /admin/import` is 429 `rate_limited` with `Retry-After: 5`; a preview is always answered.

Somebody the old server kept from something (single libraries, an age limit, tags, folders, the right to delete) is judged
title by title against the rights their account really has in the end. What the old server hid stays hidden, whatever the metadata
job or a rescan does later: by its rating or tag there, written to the title here (`changes.marks_set`) and locked, or by a tag
`hidden for <name>` that only this person is blocked from. A library closes as a whole only where the titles to come are not known:
it was not read to the end, a library closed to that person lies in it, or nobody can say what it is. New titles in a folder that
proves to be the old one follow the person's rights here. "All libraries" goes to a limited person only when every library of the
old server came over and passed. An account that is here before the import keeps its rights; if it is limited and sees "all
libraries", it sees those of now and none that this move adds. A later import works the libraries of an imported account out anew
as long as nobody changed them here (`users.rights_updated`), and judges by the limits it has by then.

The report of `POST /admin/import` also has `users.renamed[{from, to}]` (new people whose name an account of somebody else has here) and `short_lists` (how
many lists the old server ended before the number it gave). Both are left out when there is nothing to say.

What somebody does not get stands in the report of `POST /admin/import` as `users.library_access[{user, library, reason, here?,
right, limits?, count?, titles?}]` (left out when empty). `reason`: `holds_more` (`here` has titles they did not see before),
`unknown_titles` (nobody can say whether they did), `not_read` (`here` was not read to the end; import again after the scan),
`not_here`, `same_name` (several old libraries have the name that is all the right says, so none is given), `hidden_folder` (a
folder in it was hidden from them and it is not known which), `hidden_titles` (they get the library, but not these titles, because
nobody can say whether they saw them), `hidden_missing` (files the old server hid from them are not here, or nobody can say which ones they are; `library` is
empty: when one of them comes later nothing hides it until the next import), `not_known` (they see `count`
titles here that the old server did not have; one of them may be a hidden one nobody recognised, so look through them; nothing is
hidden or changed for it, `library` is empty), `not_listed` (the old server left titles of this
library out of its list, so nobody can say which of them were hidden; import again), `rights_unknown` (their rights could not be read, as for everybody but the owner of a Plex
server without plex.tv: they start without a library; `library` is empty), `existing` (the account was here already and lacks
limits it had there; `library` is empty). `limits` names those: `libraries`, `age`, `unrated`, `tags`, `titles`, `collections`, `hours`, `delete`,
`disabled`, `playback`, `download`, `live_tv`, `remote`, `devices`. `right` is `watch` or `delete`, `count` the number of titles
the reason is about, `titles` up to three of them.

`GET /swiftly/v1/setup/metadata` answers `{language, country, chosen}`; `chosen` is `true` once a person or this move set them.
`PUT /swiftly/v1/setup/metadata` takes `{language, country}`, also after the setup (administrators only, Settings > Libraries); send both, a missing one is stored as empty, which means automatic. Another language fetches the texts of every library without a language of its own again in the background; another country alone fetches nothing again.

## Move from Seerr (administrators)

`POST /swiftly/v1/admin/import/seerr` with `{"dryRun": true}` (default) or `{"dryRun": false}`. Optional
`url` and `apiKey` (both or neither); without them the Seerr link saved in the setup is used. The server reads
Seerr (Seerr, Jellyseerr, Overseerr) with that admin API key through `GET /api/v1/...` only.

What moves: users' permission bits (same numbers as `RequestRights.perm`) and own quotas (movie limit, season
limit, days), all requests (state, 4K, seasons, profile, folder, tags, language profile, who approved, dates;
titles are asked through Seerr), Radarr/Sonarr connections (API key sealed, anime and language settings, monitor
and season-folder flags), the blocklist (`/blocklist`, older `/blacklist`), issues with comments, and the server
defaults (`defaultPermissions`, `defaultQuotas`, only where Swiftly has none yet).
Also moved: Seerr's override rules (`/overrideRule`, id `seerr-<n>`; a rule whose named users are not all missing here
keeps only the found ones, a rule with none of its users is skipped; where Seerr has a 4K server of that kind the rule gets `is4k`), the discover rows (`/settings/discover`, only
while the admin has not arranged his own), the users' watchlists (`/user/{id}/watchlist`,
titles only, no request is made) and the webhook agent (`/settings/notifications/webhook`, address sealed, imported
switched OFF). Other agents (mail, Discord, ...) are named in `problems` as `notify_agent_unsupported`. A route the
Seerr version lacks is `problems[].code = "not_available"`, never an error. The report gains `overrides`, `watchlist`,
`sliders`, `notifications` (counts as `servers`). Second run: nothing changes.

Users are matched to Swiftly users by Jellyfin id (user id or alias), then by name or e-mail. Unmatched people
are listed (`users.unmatched`) and their requests and issues are skipped; nobody is created. Rights rows that
already exist are kept. Every imported row has an id derived from its Seerr id, so a second run changes nothing
(`created: 0`, everything under `unchanged`). A real run writes in one transaction.

The number a title has in Radarr or Sonarr is not taken from Seerr. Requests that are still on their way get it afterwards:
the server asks the connection Seerr named (`GET /movie?tmdbId=`, `GET /series?tvdbId=`), a few titles each
round, and keeps the number only when exactly one entry has that id. It never sends the title again. From then on the request
shows its download and can fail like any other; failures from before do not count. A title the service does not have is looked
for again after an hour. The rule "delete after watching" never takes these titles.

Answer (camelCase): `dryRun, version, users{total, matched, byId, byName, unmatched[{seerrId, name, requests,
issues}], rightsSet, rightsKept, ownQuota}, requests{total, created, unchanged, skippedNoUser, skippedDuplicate,
byState}, servers{total, created, unchanged, skipped}, blocklist{...}, issues{..., comments, commentsSkipped},
defaults{rightsSet, quotaSet}, problems[{code, subject}]`. Problem codes: `user_unmatched`, `server_no_key`,
`server_bad_address`, `title_unknown`, `issue_type`, `unreadable`, `incomplete` (a list of Seerr ended before the number it gave; run the move again). A refused key or a wrong address is a 400
`invalid_request` with a plain note.

## Webhooks and events (extensions without plugins)

Everything here works with a script, a sidecar container or any tool that speaks HTTP; nothing needs a
server of ours. For small programs that run inside the server see [plugins.md](plugins.md).

### API keys (call the REST API from your own tool)
- Administrators make a key: `POST /swiftly/v1/admin/api-keys {name}`. The key is in
  that answer once; only its hash is stored. `GET /swiftly/v1/admin/api-keys` lists name, created and last used;
  `DELETE /swiftly/v1/admin/api-keys/{id}` revokes it at once (open sockets and sessions of the key end).
- Use it as a token: `Authorization: Bearer <key>` on `/swiftly/v1/...`; on the Jellyfin routes also
  `X-Emby-Token: <key>` or `?api_key=<key>`. A key acts as the first enabled administrator, so keep it as secret
  as a password. Jellyfin-compatible: `GET|POST|DELETE /Auth/Keys`.

### Webhooks out (admin: `/swiftly/v1/admin/notifications`)
A target is one address plus the events it wants. The body is JSON (Content-Type `application/json`),
one POST per event, up to 5 tries with backoff (5 s, 30 s, 2 min, 10 min); redirects are not followed and addresses on the link-local or
metadata range are refused. Fields on every body: `NotificationType`, `Event` (the name below), `ServerName`,
`ServerVersion`, `UtcTimestamp`, `Name`, `Overview`; plus `ItemId` and `ImageUrl` where there is an item.

| `Event` | When | Extra fields |
|---|---|---|
| `item_added` | new titles after a scan (one per series) | `ItemType`, `ItemName`, `Count`, `SeriesName`, `Year` |
| `playback_start`, `playback_stop` | a play starts or stops | `UserId`, `UserName`, `NotificationUsername`, `ItemName`, `ItemType` (Movie, Episode, Audio, ...), `ProviderIds` (`Tmdb`, `Imdb`, `Tvdb`, ...), `PlaybackPositionTicks` (10,000 per ms), `DeviceName`, `ClientName`; stop only: `PlayedToCompletion` (the engine's "played" rule) |
| `sign_in_failed` | failed sign-ins (summed per time window) | `Message`, `Detail`, `Count` |
| `server_health` | a new warning or error on the health board | `ProblemId`, `Severity` |
| `server_update` | first start after an update | `NewVersion` |
| `request_approved`, `request_available`, `request_pending`, `request_declined`, `request_failed`, `request_auto_approved`, `request_auto_requested` | Swiftly Wish request changes | `ItemName`, `NotificationUsername`, `Year`, `Reason` |
| `issue_created`, `issue_comment`, `issue_resolved`, `issue_reopened` | "Problem melden" | `ItemName`, `IssueType`, `NotificationUsername`, `Message`, `Season`, `Episode` |

`playback_start` comes only from apps that use the Jellyfin API; the web interface and Swiftly Player send only `playback_stop`.
Some events only fill a person's inbox and never go to a webhook, `new_episode`, `new_album` and `plugin_message` among them.
`ProviderIds` and `ItemType` are empty or missing when the item is not (or no longer) in the library.

### Webhooks in (start an action from a script)
Hidden in this beta: these routes answer 404 until an administrator switches on Settings > System > Hidden features.

- `POST /swiftly/v1/admin/hooks/inbound {name, action}` (admin) makes a hook. `action` is one of
  `{"type":"scan_all"}`, `{"type":"scan_library","library":"<id>"}`, `{"type":"refresh_item","item":"<id>"}`;
  nothing else can be started. The answer holds `token` and `url` (`/swiftly/v1/hooks/<token>`) once.
- Call it with `POST <server>/swiftly/v1/hooks/<token>` (any or no body, no sign-in). Answers: 200 `{ok, action}`,
  401 wrong token, 404 target gone, 429 too many (6 calls a minute per hook, 20 wrong tokens a minute in all,
  120 calls a minute in all).
- `GET /swiftly/v1/admin/hooks/inbound` lists name, action, last use and result (never the token);
  `DELETE /swiftly/v1/admin/hooks/inbound/{id}` kills the token at once. At most 20 hooks. Only a hash of the
  token is stored, and the address is never written to the log. (Radarr, Sonarr and Lidarr keep their own
  addresses, see below.)

### Scheduled external call (hourly or daily)
Hidden in this beta like the webhooks in.

- `POST /swiftly/v1/admin/hooks/scheduled {name, url, every, payload?}` with `every` = `hourly` or `daily` and
  an optional JSON object (at most 4 KiB). The server POSTs
  `{NotificationType: "ScheduledCall", Event: "scheduled_call", ServerName, ServerVersion, UtcTimestamp, Name, Payload}`
  one interval after the last send (or after it was made), through the same guarded sender as the webhooks
  out (one try, 10 s, no redirects). The address is stored sealed and shown masked.
- `GET /swiftly/v1/admin/hooks/scheduled` lists them with `lastRunAt`, `lastOk`, `lastMessage`;
  `POST .../scheduled/{id}/run` sends one now; `DELETE .../scheduled/{id}` removes it. The job board shows the
  task "Geplante Aufrufe". At most 20.

### Events over the WebSocket
`GET /swiftly/v1/events` (signed in, first message carries the token) pushes JSON with a `type`; the messages, their
topics and who gets them are listed in CLIENT-CONTRACT.md section 6. A change of a request comes as `request`,
topic `requests`, with the object the `GET` route answers.
Which events a user may see is the server's call (per-user events go to that user only). Activity lines (`activity_log`) are server-internal and never pushed.

### `UserDataChanged` on the Jellyfin socket
Jellyfin apps hear about watched marks, resume points and favourites over their own `/socket`. The message goes only to the person it
belongs to: `{"MessageType": "UserDataChanged", "Data": {"UserId", "UserDataList": [...]}}`, each entry in the shape of `UserData`.

- First comes the changed item, then what counts it, with the new counts: season and series for an episode, album and artist for a track.
- When a whole series or season (artist or album) is marked, its seasons and episodes (albums and tracks) follow, at most one page.
  An app with a longer series loads the list again.
- Only what the person may see is in the list.

## Radarr, Sonarr and Lidarr webhooks (instant library)

A finished download is in the library within seconds, without a full scan. In Radarr, Sonarr or
Lidarr open Settings > Connect > add "Webhook" and fill in:

1. URL: the address for your app from `GET /swiftly/v1/admin/hooks` (administrators), for example
   `http://engine:8096/swiftly/v1/hooks/radarr/<secret>` (`sonarr`, `lidarr` for the others).
   The secret in the address is the key; there is no other sign-in.
2. Method `POST`. Tick "On Import" (Download), "On Upgrade", "On Rename" and the delete events.
   "On Grab" is optional: it only makes the scanner check shares faster while a file is expected.
3. Press "Test": the answer is `200`. A wrong secret is `401`.

If the app sees your media under another folder than the engine (`/movies` there, `/media/Filme`
here), save a path map: `PUT /swiftly/v1/admin/hooks` with
`{"pathMaps": [{"from": "/movies", "to": "/media/Filme"}]}`. Without a map the engine matches the
end of the reported path against your libraries. A path outside every library is ignored (a
warning is logged); nothing is ever served from it.

With Swiftly Wish a Radarr "Download" call also closes the open request for that movie (`movie.tmdbId`)
at once, when its files are inside a library. For a show the library check runs right after the scan of
the reported files (Sonarr names one episode per call, so a season is closed by the library, not by the
call). Both are idempotent with the 30 s loop.

The secret is part of the address, so a reverse proxy or access log will record it: switch off
logging for `/swiftly/v1/hooks/` there, or rotate the secret if a log leaked.

| Route | Who | What |
|-------|-----|------|
| `POST /swiftly/v1/hooks/{radarr\|sonarr\|lidarr}/{secret}` | the app | body is the app's webhook JSON; answers `{ok, event, accepted, ignored}` |
| `GET /swiftly/v1/admin/hooks` | admin | `{urls: {radarr, sonarr, lidarr}, pathMaps: [{from, to}], lastCall: {at, app, event} \| null}`; `lastCall` is the last call that had the right secret ("zuletzt empfangen") |
| `PUT /swiftly/v1/admin/hooks` | admin | replaces the path map |
| `POST /swiftly/v1/admin/hooks/rotate` | admin | new secret; old addresses stop working |

Only the reported files (or, if none came, the title's folder) are scanned. A rename carries the
old and the new path, and the item keeps its id and watch state. On a network share (NFS, SMB)
file events do not arrive: by day the folders are looked at every 15 min while somebody uses the
server, and every 30 s while a request downloads or an app grabbed a release.

- Watchlist auto-request (Seerr parity; only while Swiftly Wish holds the requests, else 404): `GET /requests/watchlist` -> `{"titles": [{kind, tmdbId, title, year, poster, addedAt, itemId, request}]}` (titles outside the library; one that has come and is open to the person becomes a favourite with this read, `itemId` names it this once, and it leaves the list; for a person with an age limit without the ones above it or without a known rating, as in `GET /requests` and `GET /me/notices`: hidden, never deleted); `PUT /requests/watchlist/{kind}/{tmdbId}` puts a title on it (a title in the library is 400, over the age limit 404) and answers `{kind, tmdbId, title, added, auto: {result, request?, message?}}`. `result` is `off` (no right or switched off), `requested` (a request was made or the title was requested already), `blocked`, `limit` (quota or rate limit, `message` says until when) or `failed`; a refused request leaves the title on the list. A request is made when the user has `AUTO_REQUEST` or `AUTO_REQUEST_MOVIE`/`AUTO_REQUEST_TV` (bits 8388608, 16777216, 33554432, set explicitly: off by default for everybody, admins included) plus the plain request right; normal limits, blocklist and auto-approve apply; a show asks for all seasons except specials. `DELETE /requests/watchlist/{kind}/{tmdbId}` takes it off (the request stays; unknown 404). `GET|PUT /requests/auto` `{"available": bool, "enabled": bool}` is the user's own switch (PUT `{"enabled"}`; 403 without the right). The request counts as an auto-request: webhook event `request_auto_requested` ("von der Merkliste").
- Show request switches (admin): `GET|PUT /admin/request-options` `{"partialSeasons": true, "specials": true}` (both on by default; unknown fields 400). `partialSeasons` off: a show is always requested whole, the named seasons are ignored (also in the Seerr routes) and a pending request's seasons cannot be edited, nor narrowed while approving (400; the same seasons are fine). `GET /api/v1/settings/public` says it as `partialRequestsEnabled`. With a connected Seerr its own `partialRequestsEnabled` counts, and `options` carries it. `specials` off: season 0 is refused (400) and "all" leaves it out. `GET /discover/{kind}/{id}` carries `options` so the request sheet follows the switches.

## Parental controls (administrators)

`PATCH /swiftly/v1/admin/users/{id}` changes only the fields it names; `GET /swiftly/v1/admin/users` shows them (plus `timeZone`, the server clock zone every schedule runs in: the chosen one, else that of the machine, else Europe/Berlin; `timeZoneChosen` is `false` while nobody chose it, then an app sends its own as `timeZone` with the first hours). Each person also has `lockedUntil` (Unix ms while sign-in is locked after wrong passwords, else `null`) and `passwordMissing` (`true` = signs in nowhere until the first password: invited, moved over without one, a removed directory account, an administrator without one). `isHidden` (bool, Jellyfin's `IsHidden`; a move brings it along) leaves the person out of the list of the sign-in page (`GET /auth/users`, Jellyfin `/Users/Public`); signing in with the name still works. `POST /swiftly/v1/admin/users/{id}/unlock` (administrator, answers `{"unlocked": true}`, 404 for an unknown id) ends every lock of that person at once. `POST /swiftly/v1/admin/users/{id}/password {"password": "..."}` (administrator, 204) gives somebody else a new password: every device of that person is signed out, what they play ends, and a sign-in lock goes. 403 for the own account (`POST /me/password` asks for the old one), 400 under 8 characters, 404 for an unknown id. `PUT /swiftly/v1/admin/users/{id}/role {"administrator": bool}` (administrator, 204) makes somebody else an administrator or takes that back; `PATCH` never changes the role. It counts at once, on devices that are signed in already too (a PIN sign-in never has it). 403 for the own account, so one administrator always stays; 400 for a person without a password or a locked one, 404 for an unknown id. `devices[]` carries `id`, `name`, `app` and `lastSeenAt`; `DELETE /swiftly/v1/admin/users/{id}/devices/{device}` (administrator, answers `{"signedOut": true}`, 404 when that sign-in is not this person's) ends this one sign-in, others on the same device stay signed in. An administrator is never locked on the whole account, only a single wrong-password address is locked out of it.

| Field | Meaning |
|---|---|
| `parentalRating` | Highest rating the person sees (`"6"`, `"12"`, `"16"`, `"18"`, `PG-13`, `FSK 12`, ...); an empty text removes it. A first limit also hides every title without a readable rating (an episode takes the rating of its series when it has none); `blockUnratedItems` then lists all kinds and opens them again. |
| `blockUnratedItems` | Groups hidden while they have no readable rating, sorted as in Jellyfin: `Movie` (films, collections), `Series`, `Music` (music videos too), `Book` (audiobooks too), `Trailer`, `Other` (home videos, photos), `LiveTvChannel`, ... Music videos, trailers and home videos are all plain videos here, so each of `Movie`, `Music`, `Trailer` and `Other` hides every unrated video. `[]` = none. An import from Jellyfin or Emby takes that person's list over as it was. |
| `blockedTags`, `allowedTags` | Items (own, season's or series' tags) with a blocked tag are hidden; with allowed tags set only items with one of them show. Compared lower case. |
| `accessSchedules` | `[{day, startMinute, endMinute}]`, `day` = `Monday`..`Sunday`, `Everyday`, `Weekday`, `Weekend`; `[]` = always. Outside every entry every request answers 403 `forbidden` with a German sentence, except `GET /me`, `POST /auth/logout`, `POST /playback/{id}/stop` and `DELETE /playback/{id}/encoding`; within a minute open sockets close (4003) and running streams break off. Administrators keep everything but sign-in and playback; API keys have no hours. |
| `enableContentDownloading` | Original-file download (`/Items/{id}/Download`, Subsonic `download`). |
| `enableContentDeletion`, `contentDeletionLibraries` | Deleting items and files. Kept, but without effect in this version: `DELETE /Items` answers 403. |
| `enableLiveTvAccess` | Live TV routes (`/LiveTv/*`, `/LiveStreams/*`, `/swiftly/v1/livetv*`); off = 403. Administrators always may. |
| `enableLiveTvManagement` | Kept for Jellyfin clients; nothing records, so it has no effect. |
| `libraries` / `allLibraries` | Per-library access. |

`GET /swiftly/v1/admin/tags` answers `{"tags": [...]}`: every tag in the library (lower case, sorted), as suggestions for the tag lists.

Every rule holds on every route that lists, searches, counts or plays items, in both APIs; a hidden item asked for by id is 404.

## Tasks and backups (administrators)

Everything here is administrator only (403 for others). The task list is the server's real job board: scan, metadata, keyframes, subtitles, trickplay, intro detection, chapter pictures, smaller copies, backup, database care and check, cache clean-up. The Jellyfin routes `GET /ScheduledTasks`, `GET /ScheduledTasks/{id}`, `POST|DELETE /ScheduledTasks/Running/{id}` show and drive the same list (the scan task keeps Jellyfin's id).

- `GET /swiftly/v1/admin/tasks`: `{tasks: [{key, name, description, category, trigger: interval|night|change, triggerText, state: idle|running|waiting, progress: {done,total}|null, last: {startedAt, durationMs, ok, error, errorText}|null, stats: {done, todo, failed, failures: [{title, reason, reasonText}], nextWindow, countedAt}|null, warning: string|null, nextRunAt, canRun, canCancel}]}`. `errorText` is German; `last` survives a restart. `stats` is set for the `trickplay` task (null for tasks that do not count): files with a finished preview set, files still waiting, files that failed (`failures` lists the first 50 by title, `reasonText` in German, `reason` the short raw line), `nextWindow` = the next night start (Unix ms, same as `nextRunAt`), `countedAt` = when the server counted (every 2 min in the night window, every 10 min otherwise). Libraries with the preview switch off are not counted. `warning` is a standing German remark (null = fine), e.g. on `segments` when the ffmpeg has no chromaprint muxer (intros then come from chapter names only). "Start now" is `POST /admin/tasks/trickplay/run` (below).
- `nightWindow` beside `tasks` (additive, `null` without a job board): `{startMinute, endMinute, fixed}`, when the night tasks run, in minutes of the server's local day; it may cross midnight. `PUT /admin/tasks/night-window` with `{startMinute, endMinute}` (0 to 1440, 1440 = 0, not the same) moves it and answers the same object; it applies at once, to a night task that runs as well, and is kept. `fixed: true`: the server was started with `SWIFTLY_JOBS_WINDOW=HH:MM-HH:MM`, which goes first; `PUT` is then 400.
- `POST /admin/tasks/{key}/run`: 202 `{started: true}`. A job that runs already answers 200 `{started: false, reason: "already_running"}` and nothing starts. Media jobs (night window) start by opening the window for one hour; it still pauses while somebody plays. 404 for an unknown key.
- `POST /admin/tasks/{key}/cancel`: `{cancelled: true}`, or `{cancelled: false, reason: "not_running"|"unsupported"}`. Only media jobs can be stopped.
- `GET /admin/backups`: `{available, backups: [{id, createdAt, bytes, reason: auto|manual|update|restore}], everyHours, keepDaily, keepWeekly, secondPlace: {folder, state, newestAt}, unreadableKeys}`, newest first. `state` of the second place (`/backups`): `ok`, `missing` (not mounted), `same_disk` (as `/config`), `full`, `not_writable`, `failed` or `no_answer`. A backup that lies only there has `place: "second"` (else `config`); it is downloaded and restored like the others. `unreadableKeys` names the services whose stored key does not open, after a backup of another server was restored.
- `GET /admin/backups/recovery-code`: `{code}`, a secret (`no-store`, noted in the activity log): the key for the stored service keys, which is never part of a backup. `POST {code}` gives this server the code of the old one: `{restarting: true}` and a restart, `false` when it is in use already, 400 with a German sentence for a typing mistake or a code that opens nothing here. The key of before stays in `/config/keys`.
- `GET /system/health` has the light `backup_second` and the problems `backup_second_place` and `keys_unreadable`. The light `home` (code `home_unsure`) and the problem `home_unsure` (`info`) are there when for a day no address said whether a visitor is at home and in the last seven days somebody missed a rule for home because of it (account list, PIN, account without a password); else neither. They go when every account has a password, or a week after the last such person; for people who call the server directly also as soon as one of them is surely at home. The light `proxy` (codes `proxy_unlisted`, `proxy_quiet` and `proxy_range`, `args.address`) and the problem of the same name (`info`) name a proxy whose visitors can not be told apart: it is not in `trusted_proxies`, it sends no forward header, or it named somebody at home who lies in a range of `trusted_proxies`. They go once it works (the last one with the next start), or a day after the last such request. The light `media` is `degraded` with the code `media_vanished` (at least 20 titles and more than a quarter of a library went missing in one scan and are still away; `args.library` is that library) or `media_offline` (a library folder can not be reached); both are problems too.
- `POST /admin/backups`: 201 `{backup}`, a verified copy now (`engine-<stamp>-manual.db`) of the database with the profile pictures; 400 when one is being made.
- Own domain: `GET|PUT /admin/outside` (admin). `PUT` takes `{domain?, tls?: proxy|own|files, acceptTerms?, certFile?, keyFile?}`; the answer of every call is `{available, domain, tls, state: off|checking|wrong|ok, reason, checkedAt, validUntil, nextTry, termsAccepted, certFile, keyFile, httpsPort, proxy: {address, state: new|trusted|quiet}|null, trusted: [address], weak: [{id, name}], open}`. `reason` is a code; `weak` are accounts with a password easy to guess, `open` counts those without one. `POST /admin/outside/check` asks the domain again. `POST|DELETE /admin/outside/proxy` `{address}` trusts a proxy the server has met, or takes that back. Keys and certificates are in no answer. `GET /outside/probe/{nonce}` is the question the server asks itself over the domain. See [OWN-DOMAIN.md](OWN-DOMAIN.md).
- Notices: what an app needs is in [CLIENT-CONTRACT.md](CLIENT-CONTRACT.md) section 15. `GET|PUT /admin/notice-relay` (admin): `{enabled?, url?}` answers `{enabled, url, state: off|unused|ok|unreachable|wrong_clock|blocked, clockOffSeconds}`; the switch for sending encrypted notices to phones through the relay (`relay/`), on by default, no page for it yet.
- `GET /admin/update`: `{available, current, latest, state: current|outdated|unknown|off|failed|needs_image, reason, checkedAt, releaseUrl, check, auto, downloaded, failedVersion, needsImage, autoWait, progress, supported, installable, whenFree, playing, watching: [{user, title}], notes: [text], window}`. `supported`: this server can install updates itself (started by the launcher, built with the release key). `installable`: the newest version can be installed from here now; a release whose signature is not there yet is only shown. `notes` are up to five plain lines from the release page, `watching` is who would be interrupted, `playing` is also true when nobody can be named. The engine looks once a day at the newest release (version number only; nothing about the server or its people is sent). `off` with `reason` `disabled` (switched off) or `no_source` (a build that follows no release list, for example one from source); `unknown` with `check_failed` when the last look failed and no newer version is known (never `current` then), `unknown` also when the image changed between the beta and the stable channel, until the next look. `outdated` with `gone_back`: somebody went back from this version with `go-back`; the button installs it again, the automatic update does not. `PUT {check?, auto?}` sets the switches; `POST /admin/update/check` looks now (at most once a minute). Administrators get one `update_available` notice per new version. `SWIFTLY_UPDATE_CHECK=false` switches the look off for good. With `auto` on, a newer version is installed in the quiet hours of the settings (`window`; `SWIFTLY_UPDATE_WINDOW=HH:MM-HH:MM` sets others for updates only), when nobody plays, no scan or backup runs and the release is at least three days old; `autoWait` says what it waits for (`too_new`, `waiting_for_night`, `playing`, `busy`, `blocked`, `gone_back`, `off`, `unavailable`, null = nothing). After an automatic try that led nowhere the same version waits until the next night. `progress` is `{phase: downloading|checking|saving|restarting, done, total}` while an update runs (`done`/`total` are bytes of the download), else null.
- `POST /admin/update/run`: the "Aktualisieren" button. Starts the update and answers at once with the state and `{started: true}`; it goes on without the request, one at a time (pressing again changes nothing), and `GET /admin/update` shows `progress`. While somebody plays it is only fetched and checked: `whenFree` is true, and the restart follows by itself when nobody has played for two minutes. `DELETE /admin/update/run` takes that back. Before the restart the program is asked for its version; one that does not run on this computer is refused (`can_not_run`). It downloads the newest release into `/config/updates/<version>/` (manifest, ed25519 signature, binary), checks signature, version, image and sha256, makes a database snapshot (`pre-update-<version>-<stamp>.db`, reason `update`) and ends the process; the copy is made again after the database is closed and only then belongs to the update, so a rollback loses nothing and a power cut before that changes nothing; the launcher starts the new version. 400 with a German sentence when there is nothing to start: nothing newer, the version did not start before (`state: failed`, `reason: start_failed`, `failedVersion`) or the engine was not started by the launcher. What fails later is in the state: `state: failed` with `reason` `bad_signature`, `bad_hash`, `no_file`, `download_failed`, `no_space` (looked at before the download and before the copy), `can_not_run` or `backup_failed`, or `state: needs_image` with `needsImage`. When the new version crashes, can not use the database, calls itself another version or is not up within 10 minutes, the launcher puts the snapshot back and starts the previous version; the overview says so (`update_rolled_back`; `update_undone` after a `go-back` by the administrator). When the cause passes (a full disk, a lock), the version is not given up: `state: failed`, `reason: start_postponed`, and the button tries again. A version that crashes three times in its first hour also goes back, with the database as it is, when it did not change the schema; when it did, the launcher starts nothing and answers every request with 503 and what to do (`go-back`). The same page explains a settings folder that can not be read (whose it is and what to do) and a copy that can not be put back yet (a full disk); the launcher tries again by itself. The signed manifest is `{schema: 1, product: "swiftly-engine", version, min_image, assets}`; another product is refused (`bad_signature`).
- `GET /admin/backups/{id}/download`: the file (`id` is a name from the list, never a path).
- `POST /admin/backups/{id}/restore` with `{"confirm": true}`: copies the backup, checks it completely and that this version opens it (a newer version's backup is refused, 400 with a German sentence), keeps the live database as `pre-restore-<stamp>.db`, stages the file and ends the process with SIGTERM after the answer. At the next start the profile pictures in it go back into `avatars` (a replaced one moves to `avatars.before-restore`; a backup without pictures changes none) and the staged file replaces `engine.db` (the old one stays as `engine.db.before-restore`, older ones as `engine.db.before-restore.<time>`, three at most; the database of an update that never came up as `engine.db.failed-update`). Docker's `restart: unless-stopped` brings the server back; without it the server must be started by hand.

### Music lyrics (Swiftly v1)

`GET /swiftly/v1/music/tracks/{id}/lyrics` -> `{trackId, synced, lines: [{startMs?, text}]}`. The text comes from an `.lrc`, `.elrc` or `.txt` next to the file, else from the tags of the file; one parser (`engine_core::lyrics`) serves this route, `/Audio/{id}/Lyrics` and `getLyricsBySongId`. `synced` is true when at least one line has a time: then every line has `startMs` (in time order) and untimed lines are dropped, as Jellyfin does; otherwise the lines are plain. Header tags (`[ti:]`, `[ar:]`, `[offset:]` ...) are never lines; `<mm:ss.xx>` word stamps are folded into their line. No lyrics: `200` with `lines: []`. A track the person may not see: `404`. `TrackRow.hasLyrics` (and `HasLyrics` on the Jellyfin Audio DTO) is a flag the scan stores (sidecar seen in the folder or embedded lyrics), so lists need no file access. The other music routes are listed in `crates/engine-api-swiftly/API.md`.

### Loudness of the own music (Swiftly v1)

`gainDb` of a track (Jellyfin `NormalizationGain`, OpenSubsonic `replayGain.trackGain`) is the gain in dB to -18 LUFS. The ReplayGain or R128 tag of the file always wins. For a track without one the server measures it with ffmpeg's EBU R128 meter: at night only (the night window of the heavy work), one file at a time at the lowest priority with a rest after each, never while somebody plays or other programs keep the machine busy. The first pass reads every such track once and may take many nights; a failed file is tried again after a week. `GET|PATCH /admin/music-loudness` (administrators) `{enabled}`, default `true`; off, nothing is measured any more and what is measured stays in use.

### Songs that sound alike (Swiftly v1)

The server describes every song with 42 numbers (timbre, texture, rhythm, tonality, energy; `engine-ffmpeg/src/soundprint.rs`) from three pieces of 12 seconds that ffmpeg decodes. It does so in the night window only, one song at a time at the lowest priority with a rest after each, never while somebody plays or a film is converted, and it does not start a sleeping disk for it: it waits until something else used the disk. Every song is stored on its own, so a restart goes on where it was; a failed file is tried again after a week. Nothing is sent anywhere. The numbers are one more part of the radio ranking below and are merged into `/items/{id}/similar`, `/music/artists/{id}/related` and Jellyfin's `Similar` for songs, albums and artists. A song nobody has listened to yet is ranked by genre, year and artist as before. `GET|PATCH /admin/music-sound` (administrators) `{enabled}`, default `true`; off, nothing is described and the answers go by genre, year and artist only.

### Music start page, playlists and revalidation (Swiftly v1)

`GET /swiftly/v1/music/home` answers every rail of the Music start page in one call (summary, recently heard, recently played, added, frequent, random albums (fresh per request, or fixed with `seed=`), playlists, favourites, genres, today's mixes); it carries the same rows the separate routes give. `GET /music/playlists` and `/music/playlists/{id}` read the person's audio playlists as track rows with the entry id of each place (the id the `/playlists/{id}/items/remove` and `/move` routes take). `GET /music/artists/{id}` also has `topTracks` and `trackCount`, `GET /music/artists/{id}/related` answers `{similar, appearsOn}` (artists like this one and the albums of others they are on), `GET /music/search` has `playlists`, `GET /music/tracks` takes `ids=` (up to 200), `sort=album` and `sort=random` (with `seed=` always the same order). Every music `GET` has a weak `ETag` and answers `If-None-Match` with `304`. Details: CLIENT-CONTRACT.md section 8.

## OpenSubsonic (music apps), under `/rest`

For Symfonium, Feishin, Substreamer, DSub and the other Subsonic apps (crate `engine-api-opensubsonic`; which were run: [FAQ](FAQ.md#which-music-apps-work-and-how-do-i-sign-in)). Every endpoint answers as `/rest/x` and `/rest/x.view`, for GET and for a form POST, as XML (default) or `f=json` / `f=jsonp&callback=`. Ids are the item ids of the other APIs. Library access, age limits and tags are the same rules as everywhere (same `engine-core` queries): a hidden album or song is absent from every list and 70 ("not found") by id. Music not switched on (no music library with the music switch on that the person may use): every music endpoint answers error 0 "Music is switched off on this server: no music library is turned on."; when music is on but this person may use none of its libraries, error 0 "You have no access to music on this server."; `ping`, `getLicense` and `getOpenSubsonicExtensions` still answer.

**Sign-in** (one way per call; a mix is error 43): `u` + `p` (plain or `enc:` + hex; an app password or the person's own password), `u` + `t` + `s` (`t = md5(secret + salt)`, made from an app password or from the person's own password; any other token, and the own password before it was kept, answers 41 so the client retries with `p`), or `apiKey` (an app password; error 44 when unknown). Wrong or unknown `p`: 40; missing parameter: 10. Tries go through the same walls as a normal sign-in (10 wrong ones per minute per address, the account lock, remote access, schedule and device rules); only what was wrong counts, so an app may send dozens of right calls at once. Feishin and others send only `u` + `t` + `s` and never fall back to `p`, so the engine keeps a sealed copy of the person's own password (ChaCha20-Poly1305 with the master key, the person's id as associated data, like an app password; never logged, never returned). The copy is written when the password is set (new person, change, invite) and after every successful normal sign-in (web, Jellyfin routes, Subsonic `p`); a person who has not signed in since the update, or who came over in a move, still gets 41 until the first normal sign-in. A password change replaces the copy, a reset or deleting the person removes it. Admin switch `GET|PUT /swiftly/v1/admin/music/apps-password` `{enabled}` (Settings > Connections; default on, also without `SWIFTLY_MUSIC`; off deletes every copy and token sign-in works with app passwords only). The token compare is constant time. An app password is 48 random hex characters, shown once when made, stored sealed with the master key (never the password hash), up to 20 per person. A new password, set by the person or an administrator, deletes that person's app passwords and ends the songs that play in music apps, like it signs out every other device.

**App passwords** (not part of OpenSubsonic): `swiftlyCreateAppPassword?name=` answers `appPassword {id, name, created, secret}`; `swiftlyGetAppPasswords` lists them without secrets; `swiftlyDeleteAppPassword?id=`. They are called with a Swiftly or Jellyfin session token (the usual `Authorization` / `X-Emby-Token` headers) or with `u` + `p` of the person's own password, never with an app password or key. Administrators may add `user=<name>` to act for another person. The web page for these comes later.

**Endpoints:** `ping`, `getLicense`, `getOpenSubsonicExtensions` (apiKeyAuthentication, formPost, songLyrics; no sign-in needed), `getMusicFolders`, `getIndexes`, `getArtists` and `getArtist` (every artist carries `coverArt` = its own id; `getArtist` also `artistImageUrl`), `getAlbum`, `getSong`, `getMusicDirectory`, `getAlbumList` and `getAlbumList2` (random, newest, highest (the person's own stars first), frequent, recent, alphabeticalByName, alphabeticalByArtist, starred, byYear (either end may be open, 0 or 3000), byGenre), `getGenres` (`genres.genre[]` with `value`, `songCount`, `albumCount`, counted from what the person may see; optional `musicFolderId`), `getRandomSongs`, `getSongsByGenre`, `getSimilarSongs` / `getSimilarSongs2` (`id` = song, album or artist, `count` default 50, at most 500; the same ranking as Jellyfin `InstantMix` and `/music/radio`, a song seed is left out), `search2` / `search3` (an empty query gives everything, at most 10000 of a kind in one answer), `getStarred` / `getStarred2`, `star` / `unstar` (songs, albums, artists = favourites), `setRating` (songs, albums, artists; 1 to 5 stars, 0 removes them; kept per person as 2 to 10 in the rating the Jellyfin routes show, and answered as `userRating`), `startScan` (administrators, others get error 50: searches the music folders now; nothing new starts while a scan runs), `scrobble` (a finished play is counted like the end of a track in the Jellyfin and Swiftly APIs; `submission=false` is "now playing"), `getPlaylists` and `getPlaylist` (both with `songCount` and `duration` = sum of the song seconds), `createPlaylist`, `updatePlaylist`, `deletePlaylist` (the person's own audio playlists, the same store as the other APIs), `getCoverArt` (album, song or artist id, optional `size`; an artist without a picture of its own gets the cover of one of its albums, 404 only when none exists), `stream` and `download` (the original file with Range and ETag; `stream` with `maxBitRate` or `format` = `mp3`, `opus`, `aac`, `flac` answers a converted copy when the person may convert, also while the server's video conversion is off; outside the home network the person's bitrate cap applies, also when the app asks for nothing; without that right, without ffmpeg, with `format=raw` and for `download` it is the original), `getLyricsBySongId` (from an `.lrc` or `.txt` next to the song, else the lyrics embedded in the file: ID3 USLT/SYLT, Vorbis/FLAC `LYRICS`/`UNSYNCEDLYRICS`, MP4 `\u00a9lyr`; synced when it has time stamps; `displayArtist` is the track's artist tag). A song's `artist`, `displayArtist` and `artists` name the artist tag of the file when it differs from the album artist; `albumArtists` stays the album artist. Somebody who is only named on songs has an id too (the one of the Jellyfin routes): `getArtist`, `getArtistInfo(2)`, `getMusicDirectory` and `getSimilarSongs(2)` take it and show the albums those songs are on. `getUser`, `getScanStatus` (`scanning` = any scan runs right now, `count` songs, `folderCount` albums, `lastScan`), `getArtistInfo(2)` (only `smallImageUrl`/`mediumImageUrl`/`largeImageUrl`: absolute links built from the request's Host and `X-Forwarded-Proto` to the public image route `/Items/{id}/Images/Primary?maxWidth=`, no login or secret in them; they load while the server allows anonymous images, the default), `jukeboxControl` (error 0 "Jukebox is disabled", as Navidrome does: Feishin keeps code 0 silent and treats the jukebox as absent), `savePlayQueue` and `getPlayQueue` (2000 songs; of a longer queue the part around the current one stays), `getBookmarks`, `createBookmark` and `deleteBookmark` (one bookmark per person and song, `position` in ms; at most 500), `getInternetRadioStations` (everybody) and `create`/`update`/`deleteInternetRadioStation` (administrators, others get error 50; http and https addresses only, the app opens them itself, never the server), and empty answers for `getNowPlaying`, `getShares`, `getPodcasts`, `getNewestPodcasts`, `getVideos`, `getAlbumInfo(2)`, `getTopSongs`. Anything else is error 70: podcasts (`deletePodcastEpisode` and the like: the server has none), shares, chat and user management.

**CORS:** `/rest` answers every origin (`Access-Control-Allow-Origin: *`, GET/POST/OPTIONS, the headers a preflight asks for, never credentials), the preflight before login, so browser clients (Feishin web, Airsonic-refix) can add the server.

## Scrobbling (ListenBrainz and Last.fm)

Every report of a music track, from the Jellyfin routes (`/Sessions/Playing*`) and from the Swiftly API (`/playback/{id}/progress|stop`), reaches the scrobbler. Start sends "now playing". A scrobble counts after half of the track or 4 minutes (the Last.fm rule; tracks under 30 s never count). Pausing and seeking forward do not count as listening. A scrobble is written to a queue in the database first and sent from there; a failure (network, 5xx, 429, Last.fm errors 8/11/16/29) is retried with backoff (30 s doubling to 1 h, at most 40 tries or 14 days). A refused token or session (401, Last.fm 4/9/10/26) switches that link off with `lastError` and the person links again. Playback never waits for any of it. Tokens are stored sealed and never returned or logged. Nothing here calls a Swiftly server.

- `GET /swiftly/v1/me/scrobbling`: `{services: [{service: listenbrainz|lastfm, available, linked, enabled, username, lastOkAt, lastError, pending}]}`. `available` is false for Last.fm until the administrator has set the application key.
- `PUT /me/scrobbling` with any of `{listenbrainzToken, listenbrainzEnabled, lastfmEnabled}`: a token is checked at ListenBrainz (`validate-token`; 400 when it is not valid) and stored; the switches pause or resume a link. Answers like GET.
- `DELETE /me/scrobbling?service=listenbrainz|lastfm` (no `service`: both): removes the link and its queued listens. Answers like GET.
- `POST /me/scrobbling/lastfm/start`: `{authUrl}`, the Last.fm page to open (400 when the administrator has not set up Last.fm). Its `cb` is `<scheme>://<Host>/swiftly/v1/me/scrobbling/lastfm/callback?state=...`.
- `GET /me/scrobbling/lastfm/callback?state=&token=`: where Last.fm sends the browser back; no sign-in, the one-time state (bound to the person, 10 minutes, single use) is the proof. Shows a short page; 401 for an unknown or used state.
- `GET|PUT /admin/scrobbling` (administrators): `{lastfm: {apiKey, secretSet}, listenbrainzUrl, lastfmUrl}`. PUT takes `lastfmApiKey`, `lastfmApiSecret` (sealed, never shown again), `listenbrainzUrl`, `lastfmUrl` (a self-hosted ListenBrainz or a Last.fm-compatible service); an empty string resets a value to its default. No key is shipped.
- `POST /me/plays`: songs heard without a connection, handed in later: `{plays: [{itemId, at}]}`, at most 500, `at` in Unix ms. Answers `{counted, known, missing}`; a play that was handed in before is `known` and never counts twice. OpenSubsonic `scrobble` with `time` goes the same way.

When a service refuses a stored link, it is switched off and the person gets the notice `account_refused` once. Listens wait up to 14 days for a service that does not answer. Films and series never go to either service.

## Watched marks (Simkl)

Both ways, for films and episodes, once a person links their account. Nothing watched is ever unmarked, here or there, and a title that either side settled once is not sent back. Films match by TMDB, TVDB or IMDb id, episodes by the surest id of their series and their number. Before the first sync the server only counts; it changes nothing until the person says yes.

- `GET /swiftly/v1/me/watch-sync`: `{services: [{service: "simkl", available, state, username, code, url, codeEndsAt, toServer, toService, lastOkAt, lastError}]}`. `state`: `unlinked`, `connecting` (the person enters `code` at `url`), `checking` (the first count runs), `preview` (`toServer` and `toService` are `{films, episodes}` and wait for the yes), `on`, `paused`, `refused` (the link ended at Simkl; the notice `account_refused` came once). Tokens are never answered.
- `POST /me/watch-sync/simkl/start`: asks Simkl for a code. Answers like GET; 400 while `available` is false.
- `PUT /me/watch-sync` with `{simklEnabled?, syncNow?}`: `true` is the yes to the numbers or goes on after a pause, `false` pauses. `DELETE` ends the link and forgets the tokens. Both answer like GET.
- `GET|PUT /admin/watch-sync` (administrators): `{simklClientId}`, the id of an app registered at simkl.com/settings/developer (AUTH V2, type "TV, devices & command line"). No id is shipped; an empty string removes it.

There is no timer: a sync runs after something was watched, after new titles came, and when the person opens the start page, for that at most every 15 minutes.

## Drop import for music (administrators)

Only over the API: the web interface of this beta has no page for it.

- `POST /swiftly/v1/admin/music/import?library=<id>`: multipart body, any number of parts (a `.zip` and/or loose audio files, a part's file name may carry a relative folder). The files go to `<library root>/Swiftly Import/<time>-<tag>/`, then the normal scan runs for that folder. Answers `{library, folder, accepted: [{name, bytes}], refused: [{name, reason}], scanStarted}`. Reasons: `unsafe_path` (absolute, `..`, backslash, hidden name), `not_audio`, `link` (a symlink in the zip), `too_large`, `duplicate`, `unreadable_zip`, `too_many_entries`, `write_failed`. Nothing is overwritten. A body over the cap answers 403 `import_too_large` and leaves nothing behind. 400 for a library that is not a music library. A music folder the server may not write into (read-only mount, no rights) answers 409 `music_folder_read_only`, message "Der Musikordner ist schreibgeschützt." (English in the web: "The music folder is read-only."); nothing is created.
- `GET|PUT /admin/music/import`: `{maxMb}`, the cap for one upload and for what a zip may inflate to (default 2048).

## Books and audiobooks

Not served in this beta (see "Photos and home videos"): this describes the code behind it.

Libraries of type `books` hold e-books (`Book`: epub, pdf, mobi, azw, azw3, cbz, cbr, cb7, cbt) and audiobooks (`AudioBook`: a folder of audio files or one m4b is one item with parts). Progress is the normal user data: the position counts over the whole audiobook; an e-book only has read/unread.

### Swiftly v1 (`/swiftly/v1`, feature `books`)

| Route | Answer |
| --- | --- |
| `GET /books?kind=ebook\|audiobook&sort=title\|added&q=&libraryId=&inProgress=true&start=&limit=` | `{items: BookCard[], total, start}` |
| `GET /books/{id}` | `BookDetail`: `book` (card), `overview`, `isbn`, `asin`, `language`, `publisher`, `genres`, `parts[]`, `chapters[]`, `canDownload`, `fileName` |
| `POST /books/{id}/play` | `{bookId, kind, expiresAt, parts: [{fileId, partNo, url, mime, size, durationMs, offsetMs}]}`; `url` is signed, supports Range. An e-book needs `enable_content_downloading` (else 403) |
| `PUT /books/{id}/progress` body `{positionMs?, played?}` | `{bookId, positionMs, played, durationMs?, percent?}` |

`BookCard`: `id, libraryId, kind (ebook|audiobook), title, sortTitle, author?, narrator?, series?, seriesNo?, year?, format?, durationMs?, partCount, cover? {tag, blurhash?}, userData?, addedAt`. Cover: `GET /images/{id}/primary?tag=`. `parts[]`: `{fileId, partNo, name, size, durationMs, offsetMs}`. `chapters[]`: `{startMs, title, partNo}` counted from the start of the whole book. `GET /libraries` reports `kind: "books"`; items report `book` / `audio_book`.

### Jellyfin routes

Types `Book` and `AudioBook` (no `Folder`), view `CollectionType: books`. `/Items`, `/Items/Latest`, `/Search/Hints`, `/Items/{id}` (with `Chapters` over all parts), `/Audio/{id}/stream` (`MediaSourceId` picks a part), `/Items/{id}/Download` (only with `enable_content_downloading`), `/Sessions/Playing*` and `/UserPlayedItems/{id}` for progress. Not in v1 of the books support: podcasts, an own epub reader, `CanDownload` on the item DTO (always `false`), Jellyfin clients that play only the first part of a multi-part audiobook.

**Similar music (autoplay).** One ranking in the core (`engine-core::music_mix::rank_radio`: same artist, the same sound, shared genre, era, taste, ratings, recent skips; at most two tracks of one album and never one artist twice in a row; the same-artist lift halves every 10 tracks of `Offset`) answers four routes: Jellyfin `GET /Items/{id}/InstantMix` (also `/Songs`, `/Albums`, `/Artists`, `/MusicGenres`, `/Playlists/{id}/InstantMix`, `/Artists/InstantMix?id=`; `Limit` 1..500, default 100; extension keys `ExcludeItemIds` and `Offset`), Swiftly `GET /swiftly/v1/music/radio` (`offset`), and OpenSubsonic `getSimilarSongs(2)`. `InstantMix` needs the playback right (403 without).
