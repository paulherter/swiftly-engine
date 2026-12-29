# Live TV in the Swiftly API (v1)

For app developers. Base `/swiftly/v1`, every route needs the person's token (`Authorization: Bearer`)
except the stream route, whose proof is the signature in its address. Types: `swiftly_proto::livetv`
(crate `swiftly-proto`). Errors are the usual `{code, message, requestId}`. Additive only, like the rest of v1.

## Rules the server already applies (do not redo them in the Player)

- **Duplicates are collapsed.** The same `tvg-id` (or, without one, the same name from two sources) is ONE
  channel; its other streams are `alternates`. `channel.id` never changes when a stream dies, so favourites stay.
- **A channel its playlist leaves out** is in no answer (404 by id). When it is back within 30 days it has the same `id` and its favourites.
- **Groups** come from the playlist's `group-title`; `a;b` means two groups. A channel can be in several.
- **Favourites** are per person. Marking any id of a channel (also an alternate's) marks the channel.
- **Health** (`dead`, `geo`) is shown only when known. `dead` = every stream of the channel is dead; the plan
  still tries (it may be back). `geo` = the best stream works in one country only: show "nur in Deutschland"
  (words are the Player's, through its text catalogue).
- **Age limits:** channels carry no rating. A person who hides unrated "LiveTvChannel" (a new age limit does; an imported account keeps its Jellyfin setting)
  (programmes: "LiveTvProgram"), gets `enabled: false`, empty lists, 404 on channel/programme/plan. The Jellyfin
  routes follow the same rule. A stream address that was open before the limit was set answers 401.
- **Playback** is a pass-through of the station's stream: `method` is `direct_stream`. That is what a plan without
  `accept` always answers, and what Swiftly Player asks for (it plays every format itself). A player that sends
  `accept` gets HLS from the engine when it cannot take the station's stream (see below).

## Routes

| Route | Answer |
|---|---|
| `GET /livetv` | `LiveInfo`: show the tab only when `enabled` |
| `GET /livetv/channels?group=&favorite=true&q=&now=false&limit=&cursor=` | `LiveChannelPage` (limit 100, max 500) |
| `GET /livetv/channels/{id}` | `LiveChannel` (an alternate's id works) |
| `PUT` / `DELETE /livetv/channels/{id}/favorite` | `LiveChannel` with the new `favorite` |
| `GET /livetv/groups` | `LiveGroupList` |
| `GET /livetv/guide?from=&to=&group=&favorite=&q=&limit=&cursor=` | `LiveGuidePage`: window in ms (default now, +3 h, at most 48 h), paged by channels (20, max 100) |
| `GET /livetv/programs/{id}` | `LiveProgramDetail` (with `overview`) |
| `POST /livetv/plan` `{channelId, sourceId?, accept?}` | `LivePlan` |
| `DELETE /livetv/streams/{streamId}` | 204, call it when the player stops |
| `GET /livetv/streams/{streamId}/stream.ts\|stream.m3u8\|live.m3u8?sig=` | the bytes; no token, give the plan's `url` to the player as it is |

Cursors are opaque (`o100`): store and return them. A logo is `logoUrl` (path with `?tag=`, cache forever,
needs the token or the server's picture switch like all `/images`). Without a token the `tag` must be the
logo's own, else 404: some people may see no channels, and nobody says then who asks.

## Examples

`GET /livetv/channels?limit=2`

```json
{
  "items": [{
    "id": "0123456789abcdef0123456789abcdef", "number": "1", "name": "Das Erste",
    "logoUrl": "/swiftly/v1/images/0123456789abcdef0123456789abcdef/primary?tag=0011223344556677",
    "logoTag": "0011223344556677",
    "groups": ["Vollprogramm", "News"], "favorite": true,
    "now": {"id": "aa…", "channelId": "0123…", "title": "Tagesschau", "subtitle": "20 Uhr",
            "startMs": 1700000000000, "endMs": 1700001800000, "categories": ["News"], "kind": "news"},
    "next": {"id": "bb…", "channelId": "0123…", "title": "Wetter", "startMs": 1700001800000,
             "endMs": 1700002200000, "kind": "other"},
    "health": "geo",
    "alternates": [{"id": "fedcba9876543210fedcba9876543210", "name": "Das Erste HD", "health": "dead"}]
  }],
  "nextCursor": "o2", "total": 19
}
```

`GET /livetv/guide?from=1700000000000&to=1700014400000&limit=20`

```json
{"fromMs": 1700000000000, "toMs": 1700014400000, "total": 19, "nextCursor": "o20",
 "rows": [{"channel": {"id": "0123…", "name": "Das Erste", "favorite": false, "groups": []},
           "programs": [{"id": "aa…", "channelId": "0123…", "title": "Tagesschau",
                         "startMs": 1700000000000, "endMs": 1700001800000, "kind": "news"}]}]}
```

A channel without guide data has an empty `programs` row ("Keine Programminfo" is the Player's text).

`POST /livetv/plan` `{"channelId": "0123…"}`

```json
{"streamId": "9f…", "method": "direct_stream", "container": "mpegts", "isLive": true,
 "url": "/swiftly/v1/livetv/streams/9f…/stream.ts?sig=3c…",
 "expiresAt": 1700043200000, "sourceId": "0123…", "channel": {"id": "0123…", "name": "Das Erste", "favorite": false, "groups": []}}
```

`container` is `hls` for stations that serve a playlist; the playlist's lines already point back to our signed
`/seg.ts?u=…&k=…&sig=…` route (the ending is that of the station's file; `u` is the sealed address of the line; `k` proves that the
engine wrote this line; take the lines as they are). A provider's
redirects are followed by the server. `sourceId` is the stream that was picked (a dead one is skipped; pass `sourceId` of an
alternate to force one). `url` is valid until `expiresAt` (12 h) or until the stream is closed.

### Players that cannot take every stream (`accept`)

`{"channelId": "0123…", "accept": {"containers": ["hls"], "videoCodecs": ["h264"], "audioCodecs": ["aac"]}}`

- Containers `hls` and `mpegts`, codecs in ffmpeg's names (`h264`, `hevc`, `mpeg2video`; `aac`, `ac3`, `eac3`, `mp2`).
- The station's own stream fits: the answer above, `direct_stream`.
- It does not fit: `container: "hls"`, `method: "remux_audio"`, `url` ends in `live.m3u8?sig=…`. The picture is copied,
  the sound becomes AAC stereo when it is not AAC (also while video conversion is off; the person needs the right to
  convert). The first playlist answer comes once three segments (about six seconds) are there, within 20 s.
- The picture itself does not fit (MPEG-2): `method: "transcode"` when the administrator allows video conversion, else
  403 `live_format_unsupported` with the text "Läuft in Swiftly Player".
- The plan may take a moment: a channel nobody watched in the last 24 hours is opened to see what it sends, and that
  connection then feeds the playlist. Everybody who watches the channel this way shares it.
- One device watches one channel this way: a plan for another channel closes the former one (its address answers 401).
  A feed nobody asks for ends after 30 s and starts again with the next request.

A Jellyfin app is treated by the same rules from the `DeviceProfile` of its `PlaybackInfo`; its address is
`/LiveTv/LiveStreamFiles/{stream}/master.m3u8`. Without a profile it gets the station's own stream.

## Admin side

`/admin/livetv/...` adds tuners (M3U) and guides (XMLTV). Stream health is stored (table `live_channel_health`,
migration 0022) and shown here; only the channels of a built-in list are checked, every 6 hours. `openStreams` is the
number of devices that watch right now.

`PUT /admin/livetv/tuners/{id}` and `PUT /admin/livetv/guides/{id}` with `{"name": "Home", "source": "https://..."}` change a source.
The answer is the changed row.

- A new address is read before it is saved. When it does not answer, refuses, or has no channel (a guide: no usable programme),
  the answer is 400 with the reason (`source: the server answered 403`) and nothing has changed.
- The same `tvg-id` is the same channel and keeps its id, and with it the favourites. Without one the name decides. Where a name is
  there more than once, its numbers have to be the same ones as before, else none of them keeps anything. The others are kept for thirty days, in case they come back.
- No answer shows a web address again, as a login can stand anywhere in it: `source` is `https://example.com/…`. Sending that back,
  or leaving `source` out, keeps the stored address. A path or `hdhomerun:` address is shown as it is.
- An address may hold a login, `http://user:password@host/list.m3u`. It goes as a Basic login to exactly that scheme, host and port, with the
  list, its streams and its logos, never along with a redirect to another server. A login in a stream address that a list names is refused.
- A guide with fallbacks, or a fallback, is read again in the background as a chain. A built-in list can not be changed (400).

## Recording (removed)

The engine does not record Live TV; watching stays. The Jellyfin routes `GET /LiveTv/Timers`,
`/Timers/Defaults`, `/SeriesTimers` and `/Recordings` (and `Recordings/Folders|Groups|Series`) answer what Jellyfin
answers for a server without a recording service: an empty list (`Timers/Defaults` the plain defaults), `404` for one
timer, series timer or recording by id, and `404` for every write. The tables of the earlier recording code
(migration 0025) stay in an old database, unused.
