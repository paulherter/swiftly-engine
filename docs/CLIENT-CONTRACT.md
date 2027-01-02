# Client contract: Swiftly Player and Swiftly Music on the Swiftly API

What an app (iOS, tvOS, Android, desktop, Swiftly Music) needs to talk to the engine's own API, without reading
the engine code. Everything here is taken from `crates/engine-api-swiftly/src/*.rs` (route table in `lib.rs`,
`core_routes()`), the wire types in `crates/swiftly-proto/src/v1.rs` and `v1/play.rs`, and the web client in
`web/src/lib/api/*.ts`, which already uses every route below. Where the code leaves something open it is marked
**open** instead of guessed.

Related, not repeated here:

- Error codes (frozen table): [api-v1-errors.md](api-v1-errors.md).
- Item detail fields, streams, "recently added": [API-V1-DETAIL.md](API-V1-DETAIL.md).
- Feature notes per area (notices, issues, music plan details):
  `crates/engine-api-swiftly/API.md`.
- Remote control and SyncPlay: [API.md](API.md).
- Machine-readable: `GET /swiftly/v1/openapi.json` (anonymous, when the binary has the `openapi` feature; the
  shipped `engine-server` does). Frozen copy: `tests/openapi/swiftly-v1.json`.

## 0. Ground rules

- Base path: `<server>/swiftly/v1`. The engine may sit under a prefix (`<prefix>/swiftly/v1/`); the web derives
  it from its own address, an app takes the address the user typed.
- JSON, camelCase. Request bodies need `content-type: application/json` (else 415). Most write routes cap the
  body at 64 KB (`payload_too_large`, 413); the music queue at 160 KB.
- Auth: `Authorization: Bearer <token>` on every signed-in route. No CSRF header, no cookie, no `Origin` is
  needed for apps (those are the browser path only).
- Every answer carries `x-request-id`; every error answer is `{"code","message","requestId"}` with the codes of
  `api-v1-errors.md`. 401 `unauthorized` means: token gone (logout, revoked), sign in again. A hidden item is
  always 404, never 403.
- Ids are 32 hex characters (`Id`). Times are Unix **milliseconds** unless the field says otherwise.
- In the examples below a field shown as `null`, `[]`, `{}` or `false` may be **left out** of the real
  answer (the engine skips empty optional fields); every other shown field is always there. The test
  `engine-api-swiftly/tests/it/contract.rs` checks every route and the key examples against the router.
- Enums: every enum a client reads has an `unknown` fallback (`#[serde(other)]`); a value from a newer server
  must decode as `unknown` and be skipped or shown neutrally. v1 only grows: routes, fields and enum values are
  never removed or renamed.
- Request timeout 30 s (408 after that). `GET` answers are `Cache-Control: no-store` except pictures.
- A client outside the LAN ("REMOTE") is treated differently in a few places (user list, bitrate cap); the
  engine decides that from the peer address, the app sends nothing for it. A private address alone does not make a
  client LAN: a request that visibly came through a proxy that names no client (`X-Forwarded-For`) is REMOTE, and so
  is one from another container next to the engine. That is decided per request. So never conclude "LAN" from the address the app uses. An app
  must not send `Sec-Fetch-Site`, `Via` or `X-Forwarded-*` itself, and talks HTTP/1.1.

## 1. Server: `/health`, `/system`

### `GET /health` (anonymous)

```json
{"status":"ok","problems":[]}
```

`status`: `ok | degraded | broken | unknown`. `problems[]`: `{id, severity: info|warning|error|unknown}` (public
list, no texts). Use it for the "server reachable" check only.

### `GET /system` (anonymous)

```json
{"name":"Swiftly","serverId":"6f2a…","version":"0.9.1","product":"swiftly-engine","apiVersion":"1.0",
 "features":["play-plan","play-plan-segments","play-plan-trickplay","play-plan-chapters","ladder","transcode-levels","bandwidth-test",
  "quick-connect","invites","notifications","requests","playlists","import","events-socket","sync","livetv",
  "remote-control","syncplay","unknown-enum-fallback","music-import","music-api","music-pages","openapi"],
 "setupRequired":false,"setupPending":false,"requestsEnabled":true,"requestsSource":"builtin",
 "startedAt":1764950000000,"status":"ok","problems":[]}
```

- `product` must be `swiftly-engine`, otherwise this is not a Swiftly server.
- `features[]` is the capability check (a name goes only when its feature is removed from the engine; see `features()` in `lib.rs`). Check
  `"music-api"` before showing Music, `"events-socket"` before opening the socket, `"play-plan"` before playing.
  Three names follow a switch and are **absent while it is off**: `quick-connect` (server switch
  `quick_connect_enabled`), `requests` (the same moment `requestsEnabled` is false) and `music-requests` (there while an
  administrator has a Lidarr connected and on, and requests are not switched off).
  `music-pages` is always there (the music half of the web interface; an older engine names it only with its hidden features).
  `scrobbling` is always there since Beta 7; other extras are named only when the administrator brings them back. An app that sees no `quick-connect` shows no QR.
- `requestsSource`: who answers requests: `"builtin"` (Swiftly Wish; the shapes of section 13), `"seerr"` (a
  proxied Seerr; its own shapes) or `"off"` (whenever `requestsEnabled` is false). Show the Wish page only for
  `"builtin"`.
- Every answer of both APIs carries the header `X-Swiftly-Engine: 1.0` (the `apiVersion`), see section 12.
- `setupRequired: true`: no admin yet; the app can only show "finish setup in the browser" (setup needs the
  token from the server's config folder: `POST /setup` with `X-Swiftly-Setup-Token`; the body is that of
  `POST` `/auth/login`, so the device that did it is listed by its name).
- `problems[]` may include `shared_client_ip` (warning) when the request came through a gateway.

`GET /system/health` (admin) adds the problem texts and fix lines; not needed by a player.

## 2. Sign-in: `/auth/*`, `/me`

### `POST /auth/login` (anonymous)

Request (all but `username` optional; `password` may be missing for an account without one):

```json
{"username":"alice","password":"…","deviceId":"ios-7F3A…","deviceName":"Alice's iPhone",
 "client":"Swiftly","clientVersion":"3.2.0"}
```

Answer `200`:

```json
{"token":"…","user":{"id":"9b1c…","name":"alice","isAdmin":false},"serverId":"6f2a…"}
```

- Defaults when left out: `client` = `Swiftly`, `deviceName` = `Unknown device`, `deviceId` = empty,
  `clientVersion` = empty. **Always send a stable `deviceId`** (one per installation): the token belongs to that
  device, a second login with the same `deviceId` replaces the first device's session (that is how the web
  behaves; the test `progress_belongs_to_the_device_that_started_the_session` shows play sessions are per device).
- Errors: 401 `unauthorized` (wrong name or password), 403 `forbidden` with a German sentence for the Jellyfin
  policy denials ("Zu dieser Zeit darfst du nicht auf Swiftly zugreifen.", "Von diesem Gerät aus darfst du dich
  nicht anmelden.", "Du bist schon auf so vielen Geräten angemeldet, wie erlaubt ist."), 429 `rate_limited`
  with `Retry-After`.
- Store the token in the keychain. It dies after **90 days without use** (`engine-db/src/repo/device.rs`
  `TOKEN_IDLE_MS`; every authenticated call touches it, written at most once a minute), on logout, admin
  revocation, a password change (the other devices) or user deletion. A 401 after a long pause is expected:
  show the login, do not treat it as an error.
- The header `X-Swiftly-Session: cookie` is for browsers only; apps never send it.

### `GET /auth/users` (anonymous)

The "who is watching" list for a LAN client: `[{id, name, hasPassword, hasPin, hasAvatar}]`. A REMOTE client always gets
`[]` (no leak), so the app must also offer the typed sign-in. A LAN client gets `[]` too while the server can not tell
who is at home (Kubernetes, an unknown container network). The sign-in then answers an empty password, or something
shaped like a PIN that is not the password, with 403 `forbidden` and a sentence for people, the same for every name:
show it and ask for the password. `AuthenticateByName` answers 403 with the sentence in English.

### `GET /me` (Bearer)

```json
{"user":{"id":"9b1c…","name":"alice","isAdmin":false},"deviceId":"ios-7F3A…","deviceName":"Alice's iPhone",
 "parentalRating":null}
```

Use it at app start to validate a stored token (401 = sign in again).

### `POST /auth/logout` (Bearer) → `204`

Revokes this device's token (every later call is 401) and clears the browser cookies, if any.

### `POST /auth/session` (Bearer) → `204`

Browser only: turns a token into the HttpOnly session cookie. Apps do not need it.

### Quick Connect (TV sign-in without typing)

`features` contains `quick-connect`. Routes: `POST /auth/quick-connect` (anonymous, body
`{deviceId?, deviceName?, client?, clientVersion?}`) → `{code, secret, expiresAt, qr}` where `qr` is a
`swiftly://quickconnect?server=…&code=…` link; `POST /auth/quick-connect/poll` `{secret}` → `204` while
waiting, then the `LoginResponse` of section 2 once approved; the phone (signed in) sees the asker with
`GET /auth/quick-connect/{code}` → `{code, client, deviceName, clientVersion, approved, expiresAt}` and answers
with `POST /auth/quick-connect/{code}/approve` or `POST /auth/quick-connect/{code}/deny` (`204`). The Jellyfin routes (`QuickConnect/*`) return
the same token.

### Sign-in in depth (every way that exists today)

What the code does behind `POST /auth/login` (`engine-core/src/session.rs` `login`, line 104) and its neighbours;
file:line are for the engine team, an app only needs the behaviour.

**Password** (`session.rs:104-240`):

- Limits before the password is even checked: 10 attempts per minute per client IP (`engine-core/src/lib.rs:270`)
  and, for a REMOTE client, 20 per minute per account name over all IPs (`lib.rs:272`, `session.rs:113-124`). Over
  a limit: 429 `rate_limited` with `Retry-After`. A right password gives its hit back (`session.rs:229-236`), so a
  household signing in together never meets the limit.
- Lockout: 5 wrong passwords for one (account, IP) lock that pair for 15 minutes (`LOCK_AFTER`, `LOCK_MS`,
  `session.rs:48-49`); the per-account lock after the user's `login_attempts_before_lockout` wrong passwords from
  any address also lasts 15 minutes and never applies to administrators (`engine-core/src/rights.rs:255-273`). Both are REMOTE only: on the LAN the
  right password always gets in (`session.rs:181-184`). A locked account answers the same plain 401 as a wrong
  password (`session.rs:216-224`), so an app cannot tell the two apart and must not try ("Anmeldung
  fehlgeschlagen", then wait).
- 401 `unauthorized` also for: unknown name, disabled account, and an account without a password that waits for its first
  one: invited (a link is out), moved over from another server, of the removed directory sign-in (LDAP, OIDC), or an administrator. The pickers report
  it as one with a password. An account an administrator made without a password signs in at home only and only with an
  empty `password`; anything typed is a wrong password. Its token answers 403 from outside and works again at home, so
  keep it; signed play addresses (`/play/{id}/...`) and the hello of a socket follow the same rule.
- 400 `invalid_request`: `username` over 128 characters, `password` over 1024 bytes (`session.rs:106-112`).
- 403 `forbidden` with a reason sentence only after the password matched (`rights.rs:213-249`): remote access off,
  outside the allowed hours, device not allowed, too many active sessions. Not counted as a wrong password.
- PIN: the `password` field may carry the account's PIN instead; it works LAN only and only when the password
  did not match (`session.rs:196-214`); 5 wrong PINs lock the PIN for 15 minutes. `GET /auth/users` tells the app
  with `hasPin` whether to offer a PIN pad. A session that came in by PIN cannot approve Quick Connect
  (`session.rs:528-531`) and acts as a non-admin for requests (`engine-api-swiftly/src/requests.rs:43-48`).
- An empty `deviceId` becomes `anon-<random>` on the server (`session.rs:292-296`): a new device row per login.
  Always send a stable one.
- The token: `Authorization: Bearer` is the only header an app needs (`engine-api-swiftly/src/extract.rs:51-64`);
  the same token also works on the Jellyfin routes (`X-Emby-Token`, `engine-auth/src/header.rs:5`) because both
  APIs resolve it in the same place (`session.rs:311-333`). Idle lifetime 90 days (`engine-auth/src/token.rs:10`).
  Changing the password (`POST /me/password`) or the PIN (`POST /me/pin`, `me_settings.rs:33-38`) is a signed-in
  call; a password change revokes the other devices. When an administrator sets the password
  (`POST /admin/users/{id}/password`), every device of that person gets 401.
- A person with hours (a child until 20:00): outside them every request answers 403 `forbidden` with a sentence
  to show ("Zu dieser Zeit darfst du nicht auf Swiftly zugreifen."). The token stays good: do not sign out, try
  again later. `GET /me`, `POST /auth/logout`, `POST /playback/{id}/stop` and `DELETE /playback/{id}/encoding` answer at any
  hour, so the last position is kept.

**Quick Connect** (details to the summary above; `engine-api-swiftly/src/quickconnect.rs`, `session.rs:430-587`):

- Server switch `quick_connect_enabled`, default on (`engine-server/src/lib.rs:544`). Off: every
  `/auth/quick-connect*` route answers 403 `forbidden` (`session.rs:580-587`) and `features[]` has no
  `quick-connect`.
- `POST /auth/quick-connect`: the body may be empty (`quickconnect.rs:88-92`). Code = 6 digits, lives 5 minutes
  (`expiresAt`; `engine-auth/src/quickconnect.rs:23`), at most 10 open codes per address (`:26`), 60 initiations
  per minute from the LAN, 20 from REMOTE (`lib.rs:273-274`), else 429. Reloading on the same device swaps its own
  code without a limiter hit (`session.rs:450-454`). `qr` = `swiftly://quickconnect?server=<origin>&code=<code>`;
  `origin` is the server's published origin, else the address the TV used (`quickconnect.rs:72-83, 97-101`).
- `POST /auth/quick-connect/poll` `{secret}` is a long poll: it waits up to 25 s (`POLL_WAIT`,
  `quickconnect.rs:26`) and answers 204 while nothing happened; call it again at once. 200 with the
  `LoginResponse` once approved; the token carries the TV's `client`/`deviceName`/`deviceId` from the initiate
  (`session.rs:558-562`). 404 for an unknown or expired secret (`session.rs:470-475`), 401 when the code was denied
  or already collected (`session.rs:590-596`), 429 over 120 polls per minute per IP or 30 per secret
  (`lib.rs:276-277`). A 404/401 ends the flow: start a new code.
- Phone side (Bearer): `GET /auth/quick-connect/{code}`, `POST /auth/quick-connect/{code}/approve`,
  `POST /auth/quick-connect/{code}/deny`. A code that is not 6 digits, unknown, expired or already approved is 404
  (`quickconnect.rs:44-54, 170-185`); a PIN session gets 403 (`session.rs:493-495, 528-531`); the approver is
  limited by the login limiter per user (`session.rs:496-499`). The approved TV is denied the same 401/403 rules as
  a password login (remote access, schedule, device, session cap: `session.rs:566-570`).

**Invite link** (first sign-in of an imported or new person; `engine-api-swiftly/src/invites.rs`):

- An admin makes links with `POST /admin/invites` `{"userIds":["9b1c…"]}` (1..200 ids, `invites.rs:56-63`) →
  `{"invites":[{"userId","userName","token","link","qr","expiresAt"}]}`; `qr` is `swiftly://claim?token=<token>`
  (`engine-auth/src/invite.rs:62-64`), `link` the web page. A link is single use and lives 7 days
  (`engine-core/src/invite.rs:14-15`); the secret is shown once (`invites.rs:44-46`).
- The app opens the link or scans the QR: `GET /invites/{token}` (anonymous) → `{"userName":"alice","expiresAt":…}`
  shows whom it is for. 404 `not_found` for an unknown token, 410 `invite_gone` ("used already or expired",
  `invites.rs:103-113`).
- `POST /invites/{token}/claim` `{"password":"…"}` (anonymous) sets the first password and uses the link up; the
  answer is the same `{userName, expiresAt}` (`invites.rs`). 400 `invalid_request` for a weak password
  (at least 8 characters, `engine-auth/src/password.rs:13`; a bad password does not use the link up,
  `engine-core/src/invite.rs:74-77`), 410 when it was claimed meanwhile.
  A claim signs out every older device of that person. An administrator who has a password gets no link (400 on create,
  410 on a link made before the person became one); an imported administrator without a password can claim.
- Claim and sign in at once: add the optional `LoginRequest` fields `deviceId` (required for this),
  `deviceName`, `client`, `clientVersion` to the claim body; the answer is then the `LoginResponse` of
  `POST /auth/login` (`{token, user, serverId}`) and the device is signed in through the same walls (rate limit,
  lock, remote access, device rules). Without `deviceId` the plain `{userName, expiresAt}` comes back and the app
  signs in with `POST /auth/login` (`userName` + the new password).

**API key** (integrations, not apps; `engine-api-swiftly/src/admin.rs:552-590`):

- Admin only: `POST /admin/api-keys` `{"name":"Radarr"}` → `{"id","name","createdAt","lastUsedAt","key"}`; `key` is
  in this one answer and never again (`admin.rs:567-578`). `GET /admin/api-keys` → `{"keys":[…]}` without the
  secret; `DELETE /admin/api-keys/{id}` → `{"deleted":true}`.
- A key is sent exactly like a token (`Authorization: Bearer <key>`; also `api_key=` on Jellyfin routes,
  `engine-auth/src/header.rs:104-130`). It acts as the first enabled administrator with a virtual device
  `apikey-<id>` (`engine-core/src/accounts.rs:204-248`), never expires by idle time and ignores the sign-in
  schedule (`rights.rs:176`). `POST /auth/logout` with a key is a no-op (`session.rs:336-346`); only
  `DELETE /admin/api-keys/{id}` revokes it. A player must not use keys: every play and every request would be the
  admin's.

## 3. Libraries and items

### `GET /libraries` (Bearer)

```json
{"libraries":[{"id":"3c…","name":"Filme","kind":"movies","scanState":"idle","lastScanAt":null,
 "rev":418,"scanDone":null,"scanTotal":null}]}
```

`kind`: `movies | shows | music | videos | photos | mixed | books | unknown`. `scanState` is a string
(`idle | scanning | done | failed | offline | …`); `lastScanAt` (ms) once a scan ran, `scanDone`/`scanTotal` only
while scanning.
`POST /libraries/{id}/scan` (admin) → `202 {"accepted":true}`.

### `GET /items` (Bearer): lists, children, filters, paging

Query parameters (all optional):

| name | meaning |
|---|---|
| `libraryId` | one library |
| `parentId` | children of a series (seasons), a season (episodes, aired order incl. specials), an album, … |
| `kind` | comma separated: `movie,series,season,episode,collection,artist,album,track,photo,photo_album,video,book,audio_book` (unknown kind: 400) |
| `recursive` | `true`: everything below `libraryId`/`parentId` (needed for "all films of a library") |
| `search` | title contains (max 200 chars) |
| `favorite` | `true`: only the watchlist/favourites of this user |
| `genre` | comma separated genre names, any matches (max 20 names) |
| `begun` | `true`: only what this user has started and not finished; a series is started when one of its episodes is started or watched and one is still open |
| `played` | `false`: only what this user has not watched; `true`: only what they have; a series is watched when it has episodes and none is open |
| `sort` | `name`, `latest` (added; with `favorite=true`: put on the watchlist), `rating` or `year`; equal values follow by name, titles without a year or score come last in both directions (anything else: 400) |
| `order` | `asc` or `desc`, only with `sort`; without it names run from A, the others from the newest or best |
| `collection` | members of a box set; `kind`, `libraryId`, `parentId` are then ignored; with `sort`, `order`, `begun` or `played`: 400 |
| `cursor` | from the previous page's `nextCursor` (`o<offset>`, opaque to the client) |
| `limit` | 1..500, default 100 |

Answer `ItemPage`:

```json
{"items":[{"id":"a1…","libraryId":"3c…","kind":"movie","title":"Heat","sortTitle":"heat","year":1995,
   "overview":"…","runtimeMs":10200000,"officialRating":"R","communityRating":8.3,"addedAt":1764000000000,
   "modifiedAt":1764000000000,"rev":12,
   "files":[{"id":"f0…","name":"Heat (1995).mkv","size":12000000000,"container":"matroska,webm","durationMs":10200000}],
   "userData":{"played":false,"playCount":0,"positionMs":0,"isFavorite":false,"lastPlayedAt":null,"unplayedCount":null},
   "image":{"tag":"7c2e…","blurhash":"L5H2EC=PM+yV0g-mq.wG9c010J}I","color":"#1e2430","width":2000,"height":3000},
   "images":{"backdrop":{"tag":"…"},"logo":{"tag":"…"}}}],
 "nextCursor":"o100","total":412}
```

Fields of `Item` (list and detail; `?` = may be absent): `id, libraryId, kind, parentId?, title, sortTitle,
originalTitle?, year?, overview?, runtimeMs?, officialRating?, communityRating?, seasonNumber?,
episodeNumber?, addedAt, modifiedAt, rev, files[], userData?, image?, images{}?, premiereAt?, childCount?,
recursiveItemCount?, localTrailerCount?, remoteTrailers?, locationType?`. Detail only: `collections[]`, `genres[]`, `studios[]`,
`lockedFields[]`, `providerIds{}`, `taglines[]`, `files[].streams[]` (see API-V1-DETAIL.md). The Player's
poster/backdrop/logo come from `image` / `images` tags (section 9).

Sort order without `sort`: the core's list order, sort title A–Z for lists, aired order for a season.

Neighbours of the list:

- `GET /items/{id}` (Bearer): the detail `Item` (404 when hidden).
- `GET /items/letters?kind&libraryId&recursive&genre&favorite&begun&played` (only for the order by name from A, else 400) → `{shown, total, entries:[{letter, first}]}`: the A–Z
  strip, `first` = offset into the same list (the Player's `AlphabetIndex` rule, computed on the server).
- `GET /genres?libraryId&kind=movie|series` → `{genres:[{name, count}]}`.
- `GET /items/latest?libraryId&limit=20&groupItems=true` → `{items:[Item]}` (recently added; an episode run
  once as its series).
- `GET /items/{id}/people` → `{people:[{id, name, kind, role?, imageTag?}]}`; `GET /persons/{id}` →
  `{id, name, overview?, birthDate?, imageTag?, tmdbId?, credits:[Item]}`.
- `GET /items/{id}/similar?limit=18` (1..50) → `ItemPage` without cursor.
- `GET /items/{id}/next` → `{episode?, mode?, season?}`. For a series: where this person goes on, `mode` =
  `start | resume | next`, and with it all episodes of that season (left out above 200). For an episode: the
  one that follows while it plays. The rule is the one of the start page and of `/Shows/NextUp`: the one
  after the episode watched last, specials only for who watches them. Nothing follows: `{}`.
- `GET /items/{id}/extras` → `{items:[{id, kind, title, runtimeMs?, image?}]}`, `kind`:
  `trailer | behind_the_scenes | deleted_scene | featurette | interview | scene | short | clip | other | unknown`;
  an extra plays through the normal plan with its `id`.
- `GET /items/{id}/photo` → EXIF summary of a photo (`PhotoInfo`, every field but `id` optional).

## 4. Home, search

### `GET /home?limit=20` (Bearer)

```json
{"continueWatching":[Item],"nextUp":[Item],
 "latest":[{"libraryId":"3c…","name":"Filme","items":[Item]}],
 "discover":{"enabled":true,"rows":[…]},"requests":{"canRequest":true,"pending":2}}
```

`discover` and `requests` are absent when the features are off; `Accept-Language: de` picks German row titles
(`discover.rows[].title` or `titleKey`). The rows are `DiscoverRow {id, title?, titleKey?, kind, media?,
items?:[DiscoverItem]}`; a player that has no "Swiftly Wish" page skips them. `?discover=false` leaves them out, so the
answer never waits for TMDB. `series` is `{"<episode id>": {id, title, rev, images}}`: the series of every episode in
`continueWatching` and `nextUp` (absent when there is none, and from servers before Beta 4). `because` is
`{id, title, items:[Item]}`, the row "Because you watched {title}" (since Beta 7; absent when too little is like it).

### `GET /search?q=&kinds=&limit=` (Bearer)

`q` 1..200 characters (else 400), `kinds` comma separated from `movie, series, episode, music, person` (default
all), `limit` 1..50 per group (default 10). Ranking: exact title (a leading article does not count), then prefix, then
word start, then anywhere, then a name together with what it belongs to ("radiohead creep"). Accents, `ä`/`ae`, `ß`/`ss`,
`&`/`and`, signs and the order of the words do not count, a year at the end picks one of the same name. Only when no group
has a hit, small typing errors are forgiven. `episodeSeries` (episode id → series as in `/home`) is there when there are episodes.

```json
{"movies":[Item],"series":[Item],"episodes":[Item],"music":[Item],"people":[{"id":"…","name":"Al Pacino","imageTag":"…","tmdbId":1158}]}
```

Music search with artist/album/track groups is `GET /music/search` (section 8).

## 5. User data: `/user-data/{id}`

`GET /user-data/{id}` → `UserData`; `PATCH /user-data/{id}` body
`{"played":true}` | `{"isFavorite":true}` | `{"positionMs":123000}` (any subset, `positionMs` ≥ 0 else 400) →
the new `UserData`:

```json
{"played":true,"playCount":1,"positionMs":0,"isFavorite":false,"lastPlayedAt":1764950000000,"unplayedCount":null}
```

`positionFileId` (a `files[].id`) is there only when the place was reached in a version that is longer or shorter
than the title says (a director's cut): measure the place by that file's `durationMs` and resume in that file. A plan
without `fileId` that starts at the stored place picks it by itself.

For a series/season `unplayedCount` is filled and `played` is true when every child is played. Progress
**during** playback goes through `/playback/{session}/progress` (section 7), not through this route.

## 6. Sync and live events

### `GET /sync?since=&limit=500` (Bearer)

Pull changes since a cursor (`since` is the documented name, `cursor` is still accepted). `limit` 1..1000.

```json
{"changes":[
  {"type":"item","item":{…Item…}},
  {"type":"item_removed","id":"a1…","libraryId":"3c…"},
  {"type":"user_data","itemId":"a1…","data":{…UserData…}},
  {"type":"library","library":{…Library…}},
  {"type":"library_removed","id":"3c…"}],
 "cursor":"…","hasMore":false}
```

An unknown `type` decodes as `unknown`: skip it. 400 `invalid_request` for a malformed cursor, 410
`cursor_expired` when it is too old or the server went back to an older database than the app has seen: drop the local cache and start a full load (`GET /libraries`, `/items`,
then `/sync` without `since` to get a fresh cursor). Without `since` the server starts at sequence 0
(`engine-db/src/sync.rs`): the first page of **every** visible library, item and user-data entry, as `changes`;
follow `hasMore`/`cursor` to the end and keep the last cursor. So a full load is simply `/sync` paged to the
end (the web instead starts with the lists and then the socket's `welcome.cursor`; both are fine).

### `GET /events` (WebSocket, feature `events-socket`)

One socket per client, upgrade on `/swiftly/v1/events`. No `Origin` header is needed for an app. Protocol:

1. Within 5 s the client sends `{"type":"hello","token":"<bearer token>","cursor":"<last sync cursor>",
   "topics":["changes","scan","sessions"]}`. `cursor` optional (none = start at the current head); `topics`
   optional, default `changes, scan, sessions`; add `"notices"` to get `notice_added` and `"requests"` to get
   `request` (Swiftly Wish).
2. Server: `{"type":"welcome","serverId":"6f2a…","apiVersion":"1","cursor":"…"}`.
3. Then, as they happen:
   - `{"type":"changes","changes":[…],"cursor":"…","hasMore":false}`: exactly the `GET /sync` page for the same
     cursor (a push always equals a pull), so the client keeps one cursor for both.
   - `{"type":"scan_progress","libraryId":"…", …}` (scan state); `{"type":"job_progress","jobId":"…","done":n,"total":n}`
     only with topic `jobs` and for administrators.
   - `{"type":"sessions","sessions":[{"id","own","current","controllable","takesPlay","deviceName","app","userName","lastSeenAt","nowPlaying?":{"itemId","kind","title","seasonNumber?","episodeNumber?","runtimeMs?","positionMs","startedAt","paused"}}]}`:
     the caller's own devices; administrators see every device (the same view as Jellyfin `/Sessions`), `own` tells
     which are theirs. `id` goes into `/sessions/{id}/…`, `current` is the asking device, `controllable` says it is
     connected and takes commands, `takesPlay` that a film sent to it starts (a browser says no).
   - `{"type":"request_removed","id":"…"}` (topic `requests`): that request, for a film, a show or music, was taken back or deleted; take it off your lists.
   - `{"type":"delete_request","id":"…","state":"…"}` (topic `requests`): somebody asked for a title to be deleted, or that was decided or taken back; read it with `GET /requests/deletions` (docs/API.md).
   - `{"type":"request","request":{…}}` (topic `requests`): a request was created or changed; `request` is the
     same object as `GET /requests/{id}` (`requests.rs` `request_json_for`). It goes to the owner and to everybody who
     may read that request (managers and the default REQUEST_VIEW right), built per socket, so a person never
     gets a request `GET /requests/{id}` would answer 404 for. Nothing is pushed while Wish is off or Seerr
     answers (no built-in service). A client keeps polling as a fallback after a reconnect.
   - `{"type":"notice_added","id":N}` (topic `notices`), `{"type":"remote","messageType":…,"data":…}` (remote
     control, see API.md): a command from another device of the person, `messageType` and `data` as on the Jellyfin socket.
     A player says what it takes with `{"type":"control","commands":["PlayState","DisplayMessage"]}`, an empty list takes
     it back. It holds as long as this connection, so a closed one is offered nowhere. The web player says it while a film
     or an episode is open; it never lists `Play`, a browser needs a click for the sound.
     An app that registered for notices (section 15) answers a `notice_added` with `{"type":"ack","id":N}` once it has
     shown it; then no push follows.
   - `{"type":"ping"}` every 30 s; answer `{"type":"pong"}` (the client may also send `ping` and gets `pong`).
   - `{"type":"resync_required"}` followed by close 4410: cursor expired, do a full load.
4. Close codes: 4001 no/invalid hello or token not allowed (also outside the person's hours), 4003 foreign origin,
   revoked device, changed rights or the end of the person's hours (ask `GET /me`: 401 = signed out), 4008 slow
   consumer or message flood, 4009 too many sockets, 4410 cursor expired. 429 on the upgrade = too many sockets
   waiting for their hello. Reconnect with backoff; a new `hello` with the last cursor loses nothing.

There is no SSE route; the socket is the only live channel.

## 7. Video playback: `/playback/*`, `/play/{id}/*`

Flow: capabilities → plan → play `url` → progress every few seconds → stop. The server decides Direct Play,
remux or transcode (`swiftly-rules` in the core); the app only reports what it can play.

### `POST /playback/capabilities` (Bearer)

Registers the device profile once per app start and returns an id to reuse (profiles die with a server restart:
409 `capabilities_unknown` on a plan means "send the profile again").

```json
{"containers":["matroska","mp4"],"videoCodecs":["h264","hevc"],"audioCodecs":["aac","eac3"],
 "subtitles":["subrip"],"maxHeight":2160,"maxBitrate":null,"hdr":true,"dv":false,
 "mse":false,"swVideo":false,"wasmAudio":false,"maxSwHeight":null}
```

→ `{"capabilitiesId":"…"}`. `mse`, `swVideo`, `wasmAudio`, `maxSwHeight` are browser fields (default
false/null); a native player leaves them out. All of these may be left out too: `eightBitCodecs` (codecs of `videoCodecs` that play only in 8 bit),
`mkvAudioCodecs`, `streamAudioCodecs`, `streamVideoCodecs` (what plays inside Matroska or in the pieces of a stream, where that is less than
the general lists), `displayWidth` and `displayHeight` (the screen in real pixels: a picture that is converted anyway is made no larger). Names follow ffmpeg (`h264`, `hevc`, `av1`, `aac`, `eac3`,
`truehd`, `subrip`, `ass`, `pgssub`, …; **open**: the exact accepted spellings are those the core's probe
writes; the web's `player/caps.ts` is the reference list).

### `POST /playback/plan` (Bearer)

```json
{"itemId":"a1…","fileId":null,"playSessionId":null,"capabilitiesId":"…","capabilities":null,
 "startMs":0,"audioIndex":null,"subtitleIndex":null,"burnSubtitle":false,"maxBitrateKbps":25000}
```

- `failed` (optional): the methods of this title that did not start on this device, e.g. `["direct_play"]`. The answer is the next way that
  works, with the reason `playback_failed`.
- Send `capabilities` inline **or** `capabilitiesId` (400 without either). `fileId` picks a version
  (`Item.files[]`), default the first. `playSessionId` reuses a session (for a new plan with another audio or
  subtitle track; 400 when it belongs to another item). `audioIndex`/`subtitleIndex` are the `index` values of
  the detail `streams[]` / the plan's `streams[]`. `maxBitrateKbps`: the measured line; a REMOTE client is
  additionally capped by the user's or server's remote limit.
- `probe` (optional, default `false`): only asked, for example whether a smaller quality would work. The answer is the
  same, but the session stays as its last real plan left it and the admin's list does not show it. Needs
  `playSessionId` (400 without), so it never opens a session. Leave it out of a plan that will be played. A server that
  does not know it takes it for an ordinary plan.
- Without `audioIndex` the server picks the sound for the person: the language remembered for the series or
  film (`rememberAudioSelections`), then `audioLanguagePreference` (first main track in it; no commentary, no
  audio description), then the file's default. Leave it out unless the person tapped a track, and play the
  `audioIndex` of the answer. `PlaybackInfo` of the Jellyfin routes names the same track as
  `DefaultAudioStreamIndex`.
- `defaultSubtitleIndex` in the answer (absent = none) is the subtitle the person's settings start with
  (`subtitleMode`, `subtitleLanguagePreference`, what was remembered). The plan does not switch it on: show the
  text track, or plan again with `subtitleIndex`. An index above the plan's `streams[]` is a file beside the
  video, as in the detail `streams[]`.

Answer:

```json
{"playSessionId":"p9…","capabilitiesId":"…","method":"direct_play","url":"/swiftly/v1/play/p9…/file?sig=…",
 "expiresAt":1764960000000,"reasons":[],"audioIndex":1,"fileId":"f0…","container":"matroska,webm",
 "durationMs":10200000,"startMs":0,
 "streams":[{"index":0,"kind":"video","codec":"h264","isDefault":true,"isForced":false,"bitmap":false,"burnIn":false},
            {"index":1,"kind":"audio","codec":"eac3","language":"deu","title":"Deutsch 5.1","channels":6,"isDefault":true,"isForced":false,"bitmap":false,"burnIn":false},
            {"index":2,"kind":"subtitle","codec":"subrip","language":"deu","isDefault":false,"isForced":false,"bitmap":false,"burnIn":false}],
 "fonts":[],"subtitle":null,"message":null,"optimized":false,"versions":[],"ladderUrl":null,
 "segments":[{"kind":"intro","startMs":0,"endMs":62000}],"trickplay":null,
 "chapters":[{"startMs":0,"name":"Start"}]}
```

- `method`: `direct_play | direct_stream | remux_audio | transcode | needs_player | unknown`. `reasons[]`:
  `container_unsupported, video_codec_unsupported, audio_codec_unsupported, resolution_too_high,
  bitrate_too_high, hdr_unsupported, no_transcoder, transcoding_off, transcoding_not_allowed, audio_track_selected,
  subtitle_extraction, subtitle_burn_in, not_probed, bitrate_unknown, dolby_vision_unconvertible, unknown, playback_failed`.
  With a limit (`maxBitrateKbps`) an answer that is not converted although the file is too heavy, or its weight is
  unknown (`bitrate_unknown`), always names why: `transcoding_off`, `transcoding_not_allowed`, `no_transcoder` or
  `dolby_vision_unconvertible`.
- `parts[]` (`{fileId, partNo, durationMs, offsetMs}`): a film in several files (cd1, cd2) in play order; empty
  for every other item. The parts are no versions. `startMs`, `durationMs`, `segments[]`, `chapters[]`,
  `trickplay` and the subtitles of a plan count inside its `fileId`; `userData.positionMs`, `runtimeMs` and every
  report count over the whole film: send `offsetMs` of the running file + the place in it. Without a `fileId` the
  request's `startMs` is a place in the whole film: the server picks the part and answers the place inside it.
  With a `fileId` it is the place inside that file. When a file ends, plan again with the next part's `fileId` and
  `startMs: 0`; a jump into another part is the same call.
- `url` is **relative to the server root** and already signed (`?sig=`): fetch it **without** the Bearer
  header, with `Range`. Shapes: Direct Play `/swiftly/v1/play/{session}/file?sig=` (200/206, `Accept-Ranges`);
  transcode `/swiftly/v1/play/{session}/transcode/main.m3u8?…sig=` (HLS); pre-optimized ladder
  `/swiftly/v1/play/{session}/optimized/master.m3u8?sig=` (`optimized: true`, `ladderUrl` when the client's
  `maxBitrateKbps` is inside the ladder, `versions[]` = original + `{height}p` levels).
- **Changing the quality of a live transcode without a pause** (feature `transcode-levels`): replace `main.m3u8` by `master.m3u8` in the transcode
  address and keep the query. The answer lists `maxKbps` as the best quality and the steps below it (20000, 8000,
  4000, 2000, 1000), each with its own `main.m3u8`. All belong to the same play session and are cut at the same
  places (2 s), so an HLS player moves between them by itself or by hand and never needs a new plan. Reading a
  playlist changes nothing; the first part of another quality moves the conversion there. Fetch the parts of one
  quality at a time: two at once make the server start over again and again. Going back to the file as it is needs a
  new plan without `maxBitrateKbps`.
- **All qualities of a film in one list** (feature `play-plan-levels`): send `levels: true`, and `automatic: true` when the person chose no
  quality (then `maxBitrateKbps` is what the line carries and no limit). The answer has `levels[]` (`{id, kind, name, width?, height?,
  bitrateKbps, hdr?, fileId?}`, best first) and `levelsUrl`, a signed HLS master with the same levels. `kind`: `original` = the file of the
  plan, `file` = another file of the same film, `prepared` = a copy the server made before, `live` = converted while it plays. `live` is last
  and only below the smallest file, when the server and the person may convert. Files in another language, edition or cut are never in it.
  With `followLine: true` play `levelsUrl`; without it play `url`. HDR and SDR are never in one list. All levels begin at the same zero, so
  place, sound and subtitles stay; their cuts lie at different places, which an HLS player handles. Fetch the parts of one level at a time.
  For a fixed quality hold the player on that level, or play its own address out of the master.
- **The line:** `lineKbps` in the plan is what this person's line carried from this network the last time. Measure from the parts of the
  film and send it as `lineKbps` with `progress`; it is kept for the next start.
- **Choosing another quality with a new plan:** a new play session for the same film from the same device takes the
  place of the one before, even when that was not stopped. Another device of the same person keeps its own.
- `message`: a German sentence to show when transcoding is off, this account may not convert or no ffmpeg exists
  (`transcoding_off` / `transcoding_not_allowed` / `no_transcoder`); the plan still carries the best possible `url`.
- `subtitle`: `{index, delivery: text|bitmap|burned_in|needs_transcode|unsupported|unknown, bitmap}` for the
  chosen subtitle. Text/bitmap subtitles are loaded separately (below); `burned_in` is inside the stream.
- `segments[]` (intro/recap/outro/preview/commercial → skip button), `chapters[]`, `trickplay`
  (`urlTemplate` with `{index}`: a **Jellyfin** route `/Videos/{item}/trickplay/{w}/{n}.jpg?MediaSourceId=…`,
  fetched **with** the Bearer header), `fonts[]` (ASS attachments). A client that starts playback from a
  list row (Continue watching, Next up) and uses the Jellyfin item routes asks `Fields=Trickplay` on the list;
  the answer carries `Trickplay` per row like the detail call (see `docs/API.md`).
- `expiresAt`: the play session and its signature expire then (Unix ms) = plan time + the file's duration
  (4 h when unknown, `DEFAULT_RUNTIME_MS`) + 6 h (`SIGNED_URL_EXTRA_MS`, `engine-core/src/plan.rs`). Plenty
  for one viewing; after a long pause plan again. Play sessions live in memory: after a restart of the server (every update) each url
  of a plan answers `401` and each report `404`. Then plan again with `startMs` = the place of the player and go on there; while the
  server is on its way up, ask again every few seconds. An app that ignores it loses the place: nothing is kept until the new plan.
- Errors: 404 hidden/unknown item, 400 bad indices, 409 `capabilities_unknown`.

### Streams of a play session (signed, no Bearer)

- `GET /play/{session}/file?sig=` — the file, `Range` supported.
- `GET /play/{session}/subs/{index}.vtt|.ass|.sup?sig=&start=` — one subtitle track: WebVTT, ASS text, or PGS
  as `.sup`; `start` (ms) for a not yet extracted track. Only indices of this session's file (404 otherwise).
- `GET /play/{session}/fonts/{index}?sig=` — an attached font (`private, max-age=3600`).
- `GET /play/{session}/audio/{index}?sig=` — one audio track as Matroska (web experiment; a native player uses
  `audioIndex` in the plan instead).
- `GET /play/{session}/optimized/*`, `/original/*`, `/transcode/*` — HLS parts behind the plan's `url`.

Signed urls may be opened from any origin (CORS `*`): a cast receiver or AVPlayer needs no header.

### Progress and stop (Bearer)

- `POST /playback/{session}/progress` `{"positionMs":123000,"paused":false,"audioIndex":1,"subtitleIndex":null}`
  → `204`. Every few seconds and on pause/seek. 404 when the session belongs to another device or is gone (plan again, see `expiresAt`),
  400 for a negative position. Send the tracks that really play (`subtitleIndex: -1` = switched off): a choice
  that differs from what starts by itself is remembered for the series when the person's
  `rememberAudioSelections` / `rememberSubtitleSelections` is on.
- `POST /playback/{session}/stop` `{"positionMs":123000}` → `204`. Marks the position (and played when near the
  end: the core's rule) and ends the session.
- `DELETE /playback/{session}/encoding` → always `204`: ends a running HLS encode before planning again with
  another track.
- `GET /playback/bandwidth?size=400000` (Bearer) → `size` bytes to time a download; the web keeps the result
  2 min and sends it as `maxBitrateKbps`. `GET /playback/bandwidth/last` → `{kbps, here?}` (the last measured; `here: true` = on the network that asks).
- `POST /playback/prepare` `{itemId, fileId?}` → `{playSessionId, fileId}` exists, but the plan does the same
  implicitly; a client does not need it.

Reporting keeps "Continue watching" (`/home`), `userData.positionMs` and the `sessions` socket message in step.

## 8. Music: `/music/*` (feature `music-api`)

Read `crates/engine-api-swiftly/API.md` section "Music" for every field; this is the contract summary. All
routes need Bearer. A person without a music library gets `available: false` and empty lists, never 403.
Lists page with `cursor` (`o<offset>`) and `limit` (1..200, default 50) and answer
`{items, total, nextCursor?, sort, sorts:[{id, label}]}`; `label` follows `Accept-Language` (`de` or English).

| route | notes |
|---|---|
| `GET /music` | `{available, libraries:[{id,name}], artistCount, albumCount, trackCount}` |
| `GET /music/artists?sort=alpha\|newest\|albums&q&genre&libraryId&cursor&limit` | page of `ArtistCard` |
| `GET /music/home?played=12&added=20&frequent=12&random=12&favourites=200&libraryId&seed` | the whole Music start page in one answer (below) |
| `GET /music/artists/{id}` | `{artist, overview?, genres, albums:[AlbumCard], totalDurationMs, topTracks:[TrackRow] (up to 10 the person played, most played first), trackCount, overviewSource?, pictureCredit?}`. The id may also be a guest's (`TrackRow.artists[].id` of somebody without an album of their own): `albums` are then the albums they appear on, without a picture of their own and without `mbid`; the same id works as `artistId` in the album and track lists (their first 500 songs). An artist with a MusicBrainz id and no picture or text of its own gets them from Wikimedia Commons and Wikipedia in the background (never over a local `artist.jpg`, an NFO text, a hand edit or a locked field): the picture arrives as `artist.cover` (and `Primary` for Jellyfin apps), the text as `overview`. `overviewSource` `{name:"Wikipedia", url, license:"CC BY-SA 4.0"}` and `pictureCredit` `{author?, license, sourceUrl}` are present only while that text or picture is still the filled one; show them next to it (the licences ask for it). The text is in the server's metadata language, else English. |
| `GET /music/artists/{id}/related` | `{similar:[ArtistCard], appearsOn:[AlbumCard]}`, for the lower part of an artist's page; ask it beside the page, never before it. `similar`: up to 20 artists of the library like this one, best first (shared genres, played together; the neighbours are worked out once a day, so a new artist can have none yet). `appearsOn`: up to 50 albums of others on which a song names the artist, newest year first, never one of `albums`. Both keys are always there; a guest has two empty lists. Library access and age limits as everywhere, `404` like the page itself. An older engine answers `404` for the route: leave the two rows out |
| `GET /music/artists/{id}/wide`, `GET /music-requests/artists/{mbid}/wide` | the wide picture for the head of an artist's page, from the Lidarr the admin connected: for one who is here by the item, for one who is missing by the MusicBrainz id (`403` for who may not request). A picture (JPEG, PNG, WebP; the browser keeps it for a day), or `204`: no Lidarr, not in it, no such picture, or no answer right now. Draw the head without it and lay it in when it comes; it never moves anything. An older engine answers `404` |
| `GET /music/albums?sort=newest\|recent\|alpha\|artist\|year&q&genre&year=2001,2002&artistId&favorite&cursor&limit` | page of `AlbumCard` |
| `GET /music/albums/{id}` | `{album, overview?, genres, tracks:[TrackRow], discs:[{number,trackCount,durationMs}], discCount, trackCount, totalDurationMs, lossless}` |
| `GET /music/tracks?albumId&artistId&sort=alpha\|newest\|recent\|played\|album&q&genre&favorite&cursor&limit` | page of `TrackRow`; `TrackRow.artists:[{id,name}]` = everybody the tag names ("A feat. B" is two), `artist` = the tag as written with the first person's id; `sort=album` = album year newest first, then album title, disc, track number (an artist's catalogue order) |
| `GET /music/tracks?sort=random&seed=<text>` | "shuffle all": the same page of `TrackRow` in a random order, each song once; every filter above works. The same `seed` gives a person the same order; without one the first page draws a new order. Go on with `nextCursor` as it is (it names the order, not only the place). Not listed in `sorts`. An older engine answers `400` |
| `GET /music/tracks?ids=<id,id,…>` | up to 200 tracks in the order given (hidden or unknown ones left out, `total` = found, other filters and sorts ignored); more than 200 or a bad id = `400` |
| `GET /music/tracks/{id}` | `{track, album?, artist?, genres}` |
| `POST /music/tracks/{id}/plan` | audio plan, below |
| `GET /music/tracks/{id}/lyrics` | `{trackId, synced, lines:[{startMs?, text}]}`; no lyrics = `200` with `lines: []`. `synced` = at least one timed line; untimed lines of a synced text are dropped (as Jellyfin does). `TrackRow.hasLyrics` says beforehand whether there are lines (scan flag: sidecar `.lrc`/`.elrc`/`.txt` or embedded) |
| Lyrics for Swiftly Music (Jellyfin API) | `GET /Audio/{id}/Lyrics` + `HasLyrics` on every Audio DTO; `404` means none. The app may cache "none" only until the item's `DateModified`/`Etag` changes (a sidecar added later flips `HasLyrics` with the next scan) |
| `GET /music/genres?q` | `{genres:[name]}` |
| `GET /music/search?q&limit` | `{artists:[ArtistCard], albums:[AlbumCard], tracks:[TrackRow], playlists:[PlaylistCard]}`, `limit` 1..50; `playlists` = the person's own audio playlists whose name contains `q`. Accents do not matter (`gerausch` finds "Geräusch", not `ae` for `ä`); guests stand in `artists` after the album artists (`albumCount` and `trackCount` are 0 there, the page has them) and their songs in `tracks` |
| `GET /music/playlists` | `{playlists:[PlaylistCard]}`, the person's audio playlists |
| `GET /music/playlists/{id}` | `{playlist:PlaylistCard, tracks:[TrackRow], entryIds:[id]}`; `tracks[i]` is the place `entryIds[i]` names, the id `POST /playlists/{id}/items/remove` and `.../items/{entry}/move` take. Long ones in parts: `?limit=500`, then `?limit=500&after={nextAfter}` until `nextAfter` is missing (without `limit` all of it). `playlist` always counts the whole list; play and shuffle take all songs, not only the ones shown. A video or a foreign playlist, or an `after` that is gone = `404` |
| `POST /playlists/import/preview` (feature `playlist-import`) | `{fileName, text, list?}`: the text of a song list of another service (at most 12 MB, 20,000 songs); changes nothing. `{lists:[{name,count}], list, name, total, found, missing, uncertain:[{index, title, artist, album?, durationMs?, isNew, likely, options:[{id,title,artist,album,durationMs?}]}], before?:{playlistId,name,found,missing}}`. `before` = the file was imported already; its numbers are what is new. Refused: `file_too_big`, `too_many_songs`, `no_song_list`. One file per person at a time (this and the import): `429` with `Retry-After` while another one is being read |
| `POST /playlists/import` | the same body with `name`, `picks` (`index` of an uncertain song → id of an option, `missing` or `out`; without a word it is missing) and `into?` (the playlist of `before`: only what is new is added). 201 `{playlistId, found, missing}`. Refused with `playlist_imports_full` when the imports of the person together would hold more than 50,000 songs, 32 MB of text or 500 playlists |
| `GET /playlists/{id}/missing` | `{songs:[{id, title, artist, album?, durationMs?, state, before}], mayRequest, group?}`: the songs of an imported playlist that are not there. `before` = so many songs of the playlist stand before it. `state`: `missing`, `waiting`, `coming`, `notFound`, `failed`. Every other list of the playlist has real songs only. `POST …/missing/remove` `{ids}` takes some out, `POST …/missing/request` asks for all of them and answers the group |
| `GET /music/request-groups` | `{groups:[{id, name, playlistId?, userId, userName?, state, held?, total, here, coming, waiting, undecided, failed, notFound, requestedAt, mayDecide, mayCancel}]}`, `state` `pending`, `running`, `declined`; `held` `limit` or `service` = why it rests. `undecided` = of `waiting`, the songs nobody approved yet: songs added later need their own yes, approved ones go on also while the group is `pending` or `declined`. `GET …/{id}` adds `songs`, `DELETE …/{id}` takes it back, `POST …/{id}/approve` and `…/decline` decide; `approve?requestedAt=` with the value the person saw answers 409 `playlist_request_changed` when songs were added since, then load the group again. Their songs are left out of `GET /music/requests`; `grouped=true` lists them too |
| `GET\|PUT\|PATCH\|DELETE /music/queue`, `POST /music/queue/append` | the server-side play queue, below |
| `GET /music/radio?seed=<id>\|genre=<name>&exclude=<ids,>&limit=40&offset=0` | `{tracks:[TrackRow]}`, endless mix; `limit` 1..100, `exclude` = what played lately, `offset` = tracks the autoplay already took (the same-artist lift fades with it); the web uses this route |
| `GET /Items/{id}/InstantMix?Limit=50&ExcludeItemIds=<ids,>&Offset=<n>` (Jellyfin API) | the route the music apps use for autoplay with similar music (seed = song, album, artist, genre id or playlist; same ranking as `/music/radio`). Extension keys `ExcludeItemIds` (at most 1000) and `Offset`; real Jellyfin ignores them. Refill when fewer than 5 tracks are left: ask `Limit=50` seeded by the last played track, with the last queue ids as `ExcludeItemIds`. 200 with `Items: []` when nothing fits, 404 unknown seed, 400 bad id or `Limit`, 403 without the playback right |
| `GET /music/mixes` | `{mixes:[{id, kind: favourites\|rediscover\|new\|genre\|artist\|decade\|weekly, genre?, artist?, decade?, trackCount, cover?}]}` |
| `GET /music/mixes/{id}` | `{tracks:[TrackRow]}` |

Wire rows (camelCase):

```json
{"id":"t1…","title":"Song 2","album":{"id":"al…","name":"Blur"},"artist":{"id":"ar…","name":"Blur"},
 "albumArtist":{"id":"ar…","name":"Blur"},"discNumber":1,"trackNumber":2,"year":null,"durationMs":121000,
 "cover":{"itemId":"al…","tag":"9d…","blurhash":"…","color":"#223344"},"isFavorite":false,"played":true,"playCount":3,
 "format":{"fileId":"f7…","container":"flac","codec":"flac","bitrateKbps":940,"sampleRateHz":44100,"channels":2,
           "bitDepth":16,"lossless":true,"sizeBytes":14200000,"browserSupport":"all"}}
```

`ArtistCard {id, name, sortName, albumCount, trackCount, cover?, isFavorite, addedAt, mbid?}`,
`AlbumCard {id, title, sortTitle, artist?:{id,name}, year?, trackCount, durationMs?, cover?, isFavorite, addedAt, mbid?, kind?}`.
`AlbumCard.kind` is `album`, `ep` or `single` (absent from an older engine; read an unknown word as `album`): "… - Single", "(EP)" and the like at the end of the title say it, else one song is a single and two to six songs under 30 minutes are an EP.
`PlaylistCard {id, name, trackCount, durationMs, cover?, updatedAt}` (`cover` = the first track's).
`GET /music/home` answers `{summary:{available, libraries, artistCount, albumCount, trackCount}, recentlyHeard:[AlbumCard], recentlyPlayed:[AlbumCard], added:[AlbumCard], frequent:[AlbumCard], random:[AlbumCard], playlists:[PlaylistCard], favourites:{total, tracks:[TrackRow]}, genres:[name], mixes:[MixCard]}`; every key is always present (a person without music: `available:false`, empty lists). The rows are the ones the separate routes give: `recentlyHeard` = `/music/albums?sort=recent`, `recentlyPlayed` = the same order but only albums with at least half their tracks played, `added` = `?sort=newest`, `frequent` = by the sum of the tracks' play counts, `favourites` = `/music/tracks?favorite=true&sort=newest`, `genres` and `mixes` as `/music/genres` and `/music/mixes`. Limits clamp to 1..50 (`favourites` 1..500). `random` is fresh on every request (the row changes on each open); an optional `seed=<any text>` fixes the pick per person, so the same bundle gives the same bytes and `If-None-Match` can answer `304`. Without a seed the `random` rail changes the body, so no `304`.
**Revalidation:** every `GET /music/*` JSON answer carries a weak `ETag` (hash of the body) and `Cache-Control: private, no-cache`; ask again with `If-None-Match` and get `304` with an empty body when nothing changed (a list of tags is read, `*` is ignored). Writes, errors and pictures carry no tag.
A `cover` is loaded with `GET /images/{itemId}/primary?tag=` (section 9). Favourites and played state of a track
go through `PATCH /user-data/{trackId}` like video.

### Audio plan: `POST /music/tracks/{id}/plan`

Body `{"capabilities"?: Capabilities, "capabilitiesId"?: "…", "fileId"?: "…", "startMs"?: 0}`. Without
capabilities a common browser profile (mp3, aac, flac, opus, vorbis, wav) is assumed and `assumedCapabilities`
is true; a native app should send its real list once and reuse `capabilitiesId`. Music is **never
transcoded**: the answer is Direct Play or `needs_player`.

```json
{"trackId":"t1…","playSessionId":"p3…","fileId":"f7…","method":"direct_play","canPlayInBrowser":true,
 "reasons":[],"url":"/swiftly/v1/play/p3…/file?sig=…","expiresAt":1764960000000,"supportsRange":true,
 "mime":"audio/flac","container":"flac","codec":"flac","bitrateKbps":940,"sampleRateHz":44100,"channels":2,
 "lossless":true,"durationMs":121000,"sizeBytes":14200000,"startMs":0,"assumedCapabilities":false,
 "capabilitiesId":"…","message":null,"messageKey":null}
```

`url` only when playable (signed, no Bearer, `Range` → 206); otherwise `message` (German) and
`messageKey: "music.format_not_playable"`. Non-track id: 400; hidden: 404. Progress and stop use the video
routes with this `playSessionId`, exactly like video: `POST /playback/{id}/progress` every few seconds while
playing (and once on pause) and `POST /playback/{id}/stop` at the end or on track change (the web's
`music-player.svelte.ts` does both). Scrobbling (Last.fm/ListenBrainz) counts **listened time** from the
progress calls (`engine-scrobble/src/tracker.rs`); a client that sends only `/stop` gets a clock-bounded guess.
Songs heard offline follow with `POST /me/plays` `{plays:[{itemId, at}]}`; sending them again is safe.

### Queue (one per person, kept on the server)

- `GET /music/queue` → `{trackIds, index, positionMs, shuffle, repeat: off|all|one, updatedAt, currentTrackId?, tracks:[TrackRow]}`.
- `PUT /music/queue` `{trackIds (≤50000, play order), index?, positionMs?, shuffle?, repeat?}` replaces it (an
  invisible track id → 404, nothing changes).
- `PATCH /music/queue` `{index?, positionMs?, shuffle?, repeat?}` (index past the end → 400; a new index without
  `positionMs` resets the position).
- `POST /music/queue/append` `{trackIds, next?: true}` adds at the end or right after the current track.
- `DELETE /music/queue` empties it → `204`. `GET`, `PUT`, `PATCH` and `append` answer the new queue.

Deleted or hidden tracks drop out when the queue is read. Hand-over between devices = read the queue on start,
write `index`/`positionMs` while playing (the web writes on pause, track change and page close).

## 8a. Offline download for Swiftly Music (Jellyfin routes)

Two ways to a file on the device, both over the Jellyfin-compatible routes with the same Bearer token. Jellyfin
clients work unchanged; Swiftly Music gets what Jellyfin lacks: a copy that keeps tags and cover and has a length.

| what | route | answer |
|---|---|---|
| original file | `GET /Items/{id}/Download` | the file's bytes, `Content-Type` of the file, `Content-Length`, `Accept-Ranges: bytes`, `ETag`, `Last-Modified`, `Content-Disposition: attachment; filename="…"; filename*=UTF-8''…` (the file name) |
| lossy copy | `GET /Audio/{id}/universal?Container=m4a,aac&AudioCodec=aac&MaxStreamingBitrate=256000&TranscodingContainer=m4a` | the re-encoded track: tags and the embedded cover kept, `Content-Type` of the copy (`audio/mp4` for aac, `audio/mpeg` mp3, `audio/ogg` opus, `audio/flac` flac) |

Rules of the lossy copy (`static` absent or `false`, `StartTimeTicks` absent or `0`):

- `AudioCodec` picks the codec (`aac`, `mp3`, `opus`, `flac`); `AudioBitRate`, else `MaxStreamingBitrate` (bit/s),
  the rate, clamped to 32–320 kbit/s (opus 32–256); without them 192 kbit/s. `TranscodingAudioChannels` (or
  `MaxAudioChannels`) mixes a song with more channels down. `aac` is written into an m4a file; raw ADTS (no tags, no
  cover) only when `TranscodingContainer=aac` and no `m4a`/`mp4` in `Container`.
- The copy is made once on the server (`<cache>/optimized/audio/…`), many times faster than real time, and then
  served like a file: `200` with `Content-Length` and `ETag`, `Range` → `206` with `Content-Range`, `If-Range` /
  `If-None-Match` as for the original. Resume = `Range: bytes=<have>-`. The size is known only after the copy
  exists; estimate it before as `bitrate × duration` (`RunTimeTicks`).
- When the copy takes longer than 20 s (a long audiobook) the first answer streams the growing file instead:
  `200` without `Content-Length`. The next request for the same codec and rate is a file answer. The bytes are the
  same except for aac: a growing m4a comes in fragments (playable from the start, no cover), the finished one is a
  plain file. So a download that broke off without a length starts again instead of resuming.
- Server without room or cache: a plain stream (`200`, no length, no caching); for aac then an ADTS stream.
- Copies share the storage cap of the smaller copies (admin page, default 10 % of the cache disk); the least
  recently downloaded copy goes first. A replaced track makes its copies anew. No setting of its own.
- A file that already is what the client lists is sent as it is: its `Container` (with a codec as `m4a|aac`) and
  `MaxStreamingBitrate`, `MaxAudioChannels` and `MaxAudioSampleRate` count, not `AudioCodec`, as in Jellyfin (Direct Play, same answer as the original but inline). `static=true` always sends the original.
- `HEAD` answers the `Content-Type` and `Accept-Ranges` and never starts a copy.
- Jellyfin's own answer to the same request has no cover (`-vn`), no `Content-Length` and is remade on every
  call; apps that already handle Jellyfin need no change.

Rights (both in `UserPolicy`, read with `GET /Users/Me`):

| right | gates | without it |
|---|---|---|
| `EnableContentDownloading` | `/Items/{id}/Download`; `CanDownload` on every item with a file | `403`, `CanDownload: false` |
| `EnableMediaPlayback` | both routes (a person who may not play may not download) | `403` |
| `EnableAudioPlaybackTranscoding` / `enable_transcoding` | the lossy copy | `403` → take the original (`/Items/{id}/Download` or `universal?static=true`) |

The server switch `transcoding.enabled` is about video only: the lossy copy works with it off. A server without
ffmpeg, or one whose places for sound stay taken (4 conversions per person, 8 in all; the request waits up to 20 s),
answers the original file: read the `Content-Type`. A copy still being made ends a few seconds after its last client
is gone. OpenSubsonic twins for Subsonic clients: `download.view` (original only) and
`stream.view?format=&maxBitRate=` (the same copy). `DeviceId` and `PlaySessionId` are not needed for either way;
downloads are not progress-reported.

## 9. Pictures: `/images/{id}/{kind}`

`GET /images/{itemId}/{kind}?tag=&w=&h=&q=` — `kind`: `primary | backdrop | logo | thumb | banner | art | disc`.
`tag` from `Item.image.tag` / `Item.images[kind].tag` / a music `cover.tag` / a person's `imageTag`: a tagged
url never changes its content, so the answer is cached as immutable (ETag/304 are supported). `w`/`h` = max
width/height in px, `q` = JPEG/WebP quality 1..100.

Auth: a Bearer header is accepted and then must be valid; without a header the picture is served while the
server switch `anonymous_images` (default on) allows it, else 401. A signed-in account never gets a picture of a
hidden item (404). Send the Bearer header from apps anyway, so pictures keep working when an admin turns the
switch off.

Not under v1 (Jellyfin routes, Bearer accepted): user avatars `GET /Users/{id}/Images/Primary?maxWidth=`,
trickplay sheets (section 7), request posters `GET /swiftly/v1/discover/poster?path=`.

## 10. Connecting a client in 6 steps

1. **Find the server**: user types the address (or scans the Quick Connect QR). `GET /system` must answer with
   `product: "swiftly-engine"`; remember `serverId`, `name`, `features[]`. `setupRequired: true` → "finish setup
   in the browser".
2. **Sign in**: `GET /auth/users` for the account tiles (LAN only), then `POST /auth/login` with a stable
   `deviceId`, `client` and `clientVersion`. Keep `token` in the keychain, keyed by `serverId`. Every call:
   `Authorization: Bearer <token>`. On 401 anywhere: forget the token, show the sign-in.
3. **Load the library**: `GET /libraries`, then per library `GET /items?libraryId=&recursive=true&kind=movie`
   (or `series`) with cursor paging; `GET /home` for the start page. Pictures via `/images/{id}/{kind}?tag=`.
4. **Stay in sync**: open `GET /events` with `hello {token, cursor}`; apply `changes` pages to the local cache,
   keep `cursor` persistently; on `resync_required`/4410 or `GET /sync` 410 do step 3 again.
5. **Play**: `POST /playback/capabilities` once per start (keep `capabilitiesId`, repeat on 409), then
   `POST /playback/plan {itemId, capabilitiesId, startMs, maxBitrateKbps}`; hand `url` (relative to the server
   root, no header) to the player; subtitles from `streams[]` via `/play/{session}/subs/{index}.vtt`;
   `POST /playback/{session}/progress` every few seconds and on pause/seek, `/stop` at the end. Music: section 8
   plan + queue.
6. **Report and sign out**: `PATCH /user-data/{id}` for manual played/favourite changes; `POST /auth/logout`
   on sign-out. Show `x-request-id` with any error so a server log line can be found.

## 11. Version and compatibility

- `apiVersion` is `"1.0"` and the socket's `welcome.apiVersion` is `"1"`; nothing inside v1 is ever removed or
  renamed, only added. A client must tolerate unknown fields and decode unknown enum values as `unknown`.
- Capability check by name through `features[]` of `GET /system`, never by comparing `version` strings (the version
  is the engine's own release number).
- The frozen OpenAPI copy (`tests/openapi/swiftly-v1.json`) and the frozen error table are the two tests that
  keep this contract from drifting; a new route or field appears there first.
- The engine also serves the Jellyfin API (`/System/Info`, `/Users/AuthenticateByName`, …) with the same
  tokens: an app may mix both while it moves over (e.g. trickplay sheets and user avatars are Jellyfin routes
  today).

### Open questions (not in the code, to settle before the app work)

1. Capability spellings for codecs/containers: publish the accepted list; until then
   `web/src/lib/player/caps.ts` is the current reference and apps copy its spellings.

Settled from the code (see the sections above): token lifetime (90 days idle), first `/sync` without `since`
(full paged load from sequence 0), play-session lifetime (duration + 6 h), music progress (same as video).

## 12. Telling a Swiftly server from a Jellyfin server

An app that already speaks Jellyfin keeps one "server" model and picks the API per server. The engine serves both
APIs from one process with the same tokens, so the choice can be made per call, but the decision order below is
the one the code supports today.

| probe | Swiftly engine answers | a real Jellyfin answers |
|---|---|---|
| `GET /swiftly/v1/system` (anonymous, `engine-api-swiftly/src/handlers.rs:50-85`) | 200 JSON with `"product":"swiftly-engine"`, `apiVersion`, `features[]`, `serverId` | 404 (no such route) |
| response header `X-Swiftly-Engine` (every answer of both routers, errors included; `engine-api-swiftly/src/mw.rs`, `engine-api-jellyfin/src/mw.rs`, value `swiftly_proto::SWIFTLY_MARKER_VALUE`) | `1.0` (the `apiVersion`) | absent |
| `GET /System/Info/Public` (Jellyfin API, `engine-api-jellyfin/src/lib.rs:155`, `handlers.rs:37-61`) | `ProductName: "Jellyfin Server"`, `Version: "10.11.3"` (`swiftly-proto/src/lib.rs:41-43`; `"12.4.0"` for the Kotlin SDK user agent), `Id` = the same value as `serverId` above, `StartupWizardCompleted: true` | its own name and version |
| `GET /swiftly/v1/health` (`lib.rs:315`) | `{"status","problems"}` JSON | 404 |
| Jellyfin `GET /health` (`engine-api-jellyfin/src/handlers.rs:29-31`) | the text `Healthy` | the text `Healthy` |

Decision order for an app:

1. Take the address the user typed (scheme, host, port, optional prefix; no guessing of `/jellyfin` or other
   suffixes). `GET <address>/swiftly/v1/system` with a short client timeout. **Engine** when the status is 200,
   the body is JSON and `product == "swiftly-engine"` (`handlers.rs:73`). Nothing else counts: not a 200 with
   another body (a reverse proxy's start page), not the `Server` header (none is set), not the version string.
   Remember `serverId`, `apiVersion` (`"1.0"`), `features[]`, `setupRequired`.
2. Otherwise `GET <address>/System/Info/Public`. 200 with `Id` and `ServerName` → **Jellyfin-compatible**; use the
   Jellyfin API as today. (The engine also answers here, so step 1 must come first; `Id` equals the engine's
   `serverId`, which lets an app merge the two probes into one server record.) An app that already speaks
   Jellyfin may skip step 1: the header `X-Swiftly-Engine` on this very answer says "Engine" in the same round
   trip (its value is the `apiVersion`).
3. Neither → "Server antwortet nicht" (keep the typed address, retry later).
4. On the Engine path, capability by name: `features[]` (`lib.rs:233-262`) decides what the app shows
   (`music-api`, `requests`, `quick-connect`, `events-socket`, `play-plan`). Never compare `version`.
5. Moving an existing Jellyfin sign-in over: the Jellyfin `AccessToken` is the same device token the Swiftly API
   accepts as `Authorization: Bearer` (`engine-core/src/session.rs:311-333`; both APIs call `authenticate`). An app
   that detects an Engine on a server it already knows may keep its token and `GET /me` to confirm, no new
   sign-in. The other way round, a Swiftly token works on Jellyfin routes as `X-Emby-Token` or
   `Authorization: MediaBrowser Token="…"` (`engine-auth/src/header.rs:5`).
6. Re-detect on every app start (cheap, anonymous) and on a 404 for `/swiftly/v1/system`: a server can be swapped
   from Jellyfin to Swiftly behind the same address; the user's record then switches API without losing the
   library id mapping (`serverId` = Jellyfin `Id`, item ids are the same 32-hex ids on both APIs).

The Jellyfin JSON bodies carry no Swiftly marker (the compat level is what third-party clients check); the
marker is the response header `X-Swiftly-Engine` only, which Jellyfin SDKs ignore.

## 13. Swiftly Wish: search, detail, request (feature `requests`)

The built-in requests ("Anfragen"; Seerr alternative) for movies and shows. Every route is under
`/swiftly/v1`, needs Bearer, and the rules live in `crates/engine-requests` (the handlers in
`engine-api-swiftly/src/requests.rs` only map). Admin and settings routes are in
[API.md](API.md) "Requests"; this section is what a player needs.

### Is Wish on, and who answers?

- `GET /system` `requestsEnabled` (`handlers.rs:58-65`, `engine-core/src/requests_switch.rs:156-159`): the admin's
  switch is on **and** searching and requesting can work: a Seerr proxy answers, or a Radarr or Sonarr is
  connected and the server has a TMDB key (`requests_missing` in `requests_switch.rs`). A TMDB that is down for a
  while does not change it: search then answers 502 and the page stays. `false` → show no Wish page at all.
- Only one of Radarr and Sonarr connected: `requestsEnabled` stays true. A request for the other kind is taken
  like any other (same status, same shape), waits and is sent once the missing one is connected.
  `GET /discover/{kind}/{id}` then has `waitsForService: true` (additive, absent otherwise): an app may say so before
  the person asks. An app that ignores it needs no change.
- `GET /home` `requests: {canRequest, pending}` (`swiftly-proto/src/v1.rs:629-635`): the signed-in person's own
  view; absent while requests are off. `discover: {enabled, rows}` is the home row, absent without the right or
  the admin's home switch.
- While the switch is off, every `/requests*` and `/discover*` route answers 404 `not_found` as if the server had
  no requests (`engine-api-swiftly/src/requests_switch.rs:62-67, 163-173`). An app that gets 404 on
  `GET /requests/rights` hides the page; it is not an error.
- Who answers is the core's decision, never the app's (`requests_switch.rs:79-86`, `requests.rs:26-34`): with a
  Seerr proxy on, `GET\|POST /requests`, `GET\|DELETE /requests/{id}`, approve/decline/retry, `GET /discover/search`,
  `GET /discover/trending`, `GET /discover/popular`, `GET /discover/upcoming` and `GET /discover/{kind}/{id}` are
  passed to Seerr and come back in **Seerr's JSON shapes** (`requests.rs:107-125, 221-235, 275-289, 470-474`),
  not the shapes below; a Seerr that does not answer is 502 `external_failed` (`provider: "seerr"`,
  `requests.rs:37-41`). `GET /discover/rows`, `PUT /requests/{id}`, the watchlist are
  built-in only (`API.md` "Discover rows", `requests.rs` `update_one`). `requestsSource` of `GET /system` tells an app which
  of the two is answering (section 1).

### Popular titles and streaming services (feature `discover-services`)

Only with `requestsSource: "builtin"`; with a Seerr these three are 404.

1. `GET /discover/rows` names the rows in the administrator's order.
2. `GET /discover/services` -> `{region, services: [{id, name, logo?}]}`. No services: show no choice. `logo` goes to
   `GET /discover/poster?path=&size=logo`.
3. `GET /discover/rows/{id}?page=&service=&edition=` -> the row with `items`, `nextPage?` and `edition?`. Without `page` it is
   the first one; then send `nextPage` together with `edition` until `nextPage` is absent (never count yourself). A page may be
   empty and go on: ask further, the web stops after five in a row. `service` only on `popular-movie` and `popular-tv`.

Draw `status` as it comes: `available` is here, `requested`, `pending` and `partial` are asked for, `none` can be asked for
with `POST /requests`. Age limit and blocked titles are already taken out. The list may move between two pages: leave out
a title (`kind` and `tmdbId`) you already show. Coming back, read the pages anew from the first: marks change, and a title may
have been blocked. Lists answer from a kept copy, also while TMDB is down. Where the services
are shown, "JustWatch" has to be named as the source, beside TMDB.

### Rights: `GET /requests/rights`

```json
{"perm":32,"request":true,"request4k":false,"autoApprove":false,"manage":false,"advanced":false,
 "quotaMovies":null,"quotaSeries":null,"quotaSeasons":null,"quotaDays":7,"quotaInherit":true}
```

`engine-domain/src/requests.rs:696-725`; `perm` are Seerr's bit values (REQUEST 32, MANAGE_REQUESTS 16,
REQUEST_VIEW 16384, …), the booleans are the derived flags an app uses. An admin always has everything
(`engine-requests/src/service.rs:463-468`); a PIN session counts as a plain user (`requests.rs:43-48`).
`request: false` → the person may see Wish (if `requestsEnabled`) but gets 403 on search, detail and request.

### Search and browse (TMDB through the engine)

- `GET /discover/search?q=&page=1` (`requests.rs:447-451, 463-476`; `q` 1..200 characters trimmed, else 400,
  `service.rs:1572-1578`) → `{"results":[Card],"people":[{"id","name","profile?"}]}` (`people`: whose name was
  typed, TMDB ids for `GET /discover/person/{id}`; absent with a Seerr).
- `GET /discover/trending`, `GET /discover/popular?kind=movie|tv`, `GET /discover/upcoming?kind=movie|tv` → the
  same `{"results":[Card]}` (`requests.rs:478-520`).
- `Card` (`engine-domain/src/requests.rs:1076-1084` + `engine-requests/src/service.rs:242-250`):

```json
{"kind":"movie","tmdbId":949,"title":"Heat","year":1995,"poster":"/zMyfPUelumio3tiDKPffaUpsQTD.jpg",
 "overview":"…","rating":7.9,"inLibrary":true,"onWatchlist":false,"request":{"id":"7a…","state":"available"}}
```

  `kind`: `movie | tv`. `request` is present when an active request exists; its `id` only for the owner and for
  managers (`service.rs:234-240`). Titles above the person's parental rating are dropped from every list
  (`filter_marked`, `requests.rs:475`, `engine-requests/src/service/rows.rs:653`).
- Posters: `GET /discover/poster?path=<poster>&size=poster|wide|person` (Bearer; `requests.rs:154-186`; without
  `size` a poster): JPEG/PNG/WebP bytes, cached a day. Apps may also load TMDB paths directly; the web goes through the engine because of its CSP.
- Home rows: `GET /discover/rows` → `{rows:[{id, title?, titleKey?, kind, media?}]}`, `GET /discover/rows/{id}?page=1`
  → one row with `items:[DiscoverItem]` (`engine-api-swiftly/src/discover.rs:68-69`; shapes
  `swiftly-proto/src/v1.rs:560-627`). A tile's `status` is `none | requested | pending | available | partial`: one
  rule on the server, the app only draws it. Music tiles carry `mbid`, `artist`, `coverUrl` and `kind`
  `album | artist`. Every tile and `Card` may carry `releaseDate` (`yyyy-mm-dd`, possibly in the future). The
  trending row is `kind: "trending"` in `GET /discover/rows` (TMDB `trending/all/week`, movies and shows mixed,
  each tile with `kind`, `releaseDate?` and `status`); titles not out yet keep their normal cover.
- Limits per minute and person, each counted apart: 120 calls that look around (rows, search, detail:
  `CALLS_PER_MINUTE`), 30 that ask for something (request, watchlist, problem: `ASKS_PER_MINUTE`) and 240 posters
  (`POSTERS_PER_MINUTE`) → 429 `rate_limited` with `Retry-After`. A cached list counts too.
- `GET /discover/person/{id}` → `{"person":{"id","name","biography?","birthday?","placeOfBirth?","profile?","knownFor?"},
  "cast":[Card],"crew":[Card]}` (a title once, at most 100 cast and 50 crew, parts before visits, the best known first); `GET /discover/collection/{id}` →
  `{"collection":{"id","name","overview?","poster?","backdrop?"},"parts":[Card]}`;
  `GET /discover/{kind}/{id}/similar` and `…/recommended` → `{"results":[Card]}` (TMDB similar and
  recommendations). Same `Card` as above. All four: 403 without the request right, id below 1 is 400, the
  parental filter hides cards above the person's limit (and `similar`/`recommended` of a hidden title is 404),
  TMDB answers are cached like rows and counted against the shared TMDB budget; each call counts against the
  person's 30 per minute. Built-in service only: with a Seerr proxy on they answer 404 (use the Seerr-compatible routes
  under `/api/v1`, which already serve `/person/{id}`, `/collection/{id}`, `/movie/{id}/similar`).
- `GET /discover/tv/{id}/season/{season}` → `{"season","episodes":[{"number","title","overview?","airDate?","runtimeMinutes?","still?"}]}`:
  every episode TMDB lists, in the library or not. `still` goes to `GET /discover/poster?path=&size=still`. Same rights, limits
  and age filter as the four above; a Seerr answers it too, without `runtimeMinutes`.
- 403 `forbidden` without the request right on every route above (`need_request`, `service.rs:1627-1633, 1560`).

### Detail: `GET /discover/{kind}/{id}`

`kind` = `movie | tv`, `id` = TMDB id (`requests.rs:523-547`). Answer (`service.rs:252-270`,
`engine-domain/src/requests.rs:1088-1106`):

```json
{"card":{"kind":"tv","tmdbId":1396,"title":"Breaking Bad","year":2008,"poster":"/…","overview":"…","rating":8.9},
 "tvdbId":81189,"seasons":[{"number":1,"episodes":7},{"number":2,"episodes":13}],
 "inLibrary":true,"onWatchlist":false,"seasonsHave":[{"season":1,"episodes":7}],
 "request":{"id":"7a…","state":"partially_available"},"options":{"partialSeasons":true,"specials":true}}
```

- For the page of a title that is not here, each only when TMDB knows it: `backdrop` (picture with `size=wide`),
  `runtimeMinutes` (films), `genres` (names), `certification`, `people:[{"id","name","kind":"director|actor",
  "role?","profile?"}]` with TMDB ids, `remoteTrailers:[{"url","name?","language?"}]` as in the item detail. Built-in
  service only. While TMDB is away a title that was read since the start answers with what was known of it.
- `seasons` (TMDB, aired episodes per season) is what the request sheet offers; `seasonsHave` what the library
  already holds; `options.partialSeasons: false` means the server requests whole shows only (the sheet then has
  no season picker), `options.specials: false` hides season 0 (`engine-domain/src/requests.rs:894-908`).
- A movie has `seasons: []` and `seasonsHave: []`.
- `itemId` (additive, optional): the item of the library with this TMDB number, for `GET /items/{id}`, once it has a file.
  Open that instead of looking for the title by its name: it can be called differently here. Of a title in several
  libraries it is one the person may open; absent when they may open none (closed library, age limit). The title then
  reads as one that is not here: `inLibrary` is false, `seasonsHave` is empty, and asking for it is 403
  `request_blocked`, as for a blocked title. Whoever may not ask for anything still gets `card` (number, name, year),
  `inLibrary` and `itemId` of a title they may open; every other title is 403 for them. With a
  Seerr `itemId` is also there while `inLibrary` is false because only a part is here.
- `card.releaseDate` (additive, `yyyy-mm-dd`, absent when TMDB has none): movie `release_date` or show
  `first_air_date`. It may lie in the future: draw the normal cover and write "kommt am 16. Dez." when it is after
  today. The same `releaseDate` sits on every `Card` of a list and on every `DiscoverItem` of a row (movie, show,
  album). `year` stays.
- `seasonStatus` (additive, shows only, `[]` for a movie): one row per season on one list, so one series page can
  show every season and request the missing ones:

```json
"seasonStatus":[{"season":1,"episodes":10,"aired":10,"have":10,"airDate":"2024-01-05","status":"available"},
                {"season":2,"episodes":10,"aired":3,"have":0,"airDate":"2026-11-01","status":"requested"},
                {"season":3,"episodes":8,"aired":0,"have":0,"airDate":"2026-12-16","status":"upcoming"}]
```

  `episodes` = what TMDB lists, `aired` = aired so far, `have` = episodes in the library, `airDate` optional.
  `status`: `available` (every aired episode is in the library) | `partial` (some are) | `requested` (a request is
  approved or running) | `pending` (a request waits for approval) | `upcoming` (air date after today, or no aired
  episode, and nobody asked yet) | `none` (out, not in the library, not asked for). Order: library first, then
  requests, then upcoming. Requests of every person count, like the tile status; a request without a season list
  covers all seasons. Season 0 (specials) is a row only while `options.specials` is on. Ask for missing or
  upcoming seasons with `POST /requests` `{"kind":"tv","tmdbId":…,"seasons":[3]}` (`seasons` is ignored while
  `options.partialSeasons` is off). `seasonsHave` and `seasons` stay as they were.
- 404 for a title above the person's parental rating or without a rating (`requests.rs:538-546`), 403 without
  the request right, 502 `external_failed` when TMDB does not answer.

### Request: `POST /requests`

```json
{"kind":"tv","tmdbId":1396,"seasons":[1,2],"is4k":false,"profileId":null,"rootFolder":null,"tags":[],"seriesType":null}
```

Body `requests.rs:188-200`; validation `requests.rs:210-219` (400 for `tmdbId` ≤ 0 or a `seriesType` other than
`standard | anime | daily`). One-click request from an app = `{kind, tmdbId}` for a movie,
`{kind:"tv", tmdbId, seasons}` for a show; `seasons` left out = every season TMDB lists
(`service.rs:1666-1700`). `profileId`, `rootFolder`, `tags`, `seriesType` need the `advanced` right (else 403,
`service.rs:572-579`); an app without a settings sheet never sends them. Answer: the `Request` row:

```json
{"id":"7a…","kind":"tv","state":"pending","title":"Breaking Bad","year":2008,"poster":"/…","is4k":false,
 "tmdbId":1396,"tvdbId":81189,"userId":"9b1c…","approvedBy":null,"progress":null,"error":null,
 "profileId":null,"rootFolder":null,"tags":[],"seriesType":null,"languageProfileId":null,
 "createdAt":1764950000000,"updatedAt":1764950000000,
 "seasons":[{"season":1,"state":"pending","episodes":7},{"season":2,"state":"pending","episodes":13}]}
```

(`request_json`, `requests.rs:67-91`.) `GET /requests`, `GET /requests/{id}` and the socket add `itemId` (optional): the
page of the title in the library, once the request is `available` or `partially_available`, the library has the title
and the asking person may open it. It can come later than the state (Radarr reports the import before the scan has
seen the file), so an app that shows a play button looks again until it is there. They also add `userName` (optional),
the name of the person behind `userId`, only for who may approve requests (administrators and `MANAGE_REQUESTS`); for
everybody else, also with the right to see all requests, and for a deleted account the field is missing. Beside it stands
`hasAvatar` (bool): that person has a picture. While a Seerr
answers only administrators get it, where Seerr sends the name. Music requests carry `userName` by the same rule, with
the music right to approve. `state`: `pending | approved | processing | partially_available |
available | declined | failed` (`engine-domain/src/requests.rs:41-70`). With auto-approve (the person's right or
the admin's switch) the answer is already `approved`. It is sent to Radarr/Sonarr behind the answer (`send_soon`
in `service.rs`): `processing` or `failed` follows on the request, usually within seconds, and an `approved`
one whose `error` is set waits for the service and is tried again. The same holds for approve and retry.

Outcomes an app must handle:

| status | code | why | `requests.rs` / service |
|---|---|---|---|
| 200 with someone's **existing** request | – | the movie, or every named season, is already requested: the active request comes back instead of a new one (`id` only for owner/manager) | `service.rs:607-620` |
| 400 `invalid_request` | `seasons` | a show without seasons when `partialSeasons` is on, a season TMDB does not list, season 0 while specials are off | `service.rs:580-585, 1693-1698` |
| 403 `forbidden` | – | no request right, no 4K right for `is4k`, advanced fields without the right | `service.rs:569-579` |
| 403 `request_blocked` | – | the title is on the admin's blocklist (German message) | `service/wish.rs:25`, `error.rs` |
| 404 `not_found` | – | title above the parental rating; requests off | `requests.rs:234-241`, `requests_switch.rs:163-173` |
| 429 `request_quota_exceeded` | `Retry-After` | movie/series/season quota of `GET /requests/rights` reached (managers are exempt) | `service.rs:621`, `service/wish.rs:24` |
| 429 `rate_limited` | `Retry-After` | 30 TMDB-backed calls per minute | `service.rs:334-348` |
| 502 `external_failed` | – | TMDB or Seerr did not answer | `requests.rs:37-41` |

### Status and polling

- `GET /requests?mine=true&state=&limit=50&offset=0` → `{"requests":[Request]}` (`requests.rs:94-150`; `state`
  one of the values above, else 400; without `mine` everybody's requests, which the default REQUEST_VIEW right
  allows). `GET /requests/{id}` → one `Request` (404 for an id the person may not see).
- State changes are pushed on the events socket, topic `requests` (section 6): `{"type":"request","request":{…}}`
  with the same object as `GET /requests/{id}`. Poll `GET /requests?mine=true` once after (re)connecting and
  read `home.requests.pending` on the start page. While a download runs, the engine reads the queue of Radarr/Sonarr every
  5 s as long as a socket with the topic `requests` is open or somebody read `GET /requests` within the last 20 s;
  otherwise every 30 s. So hold the socket only while the screen is on, and poll only without one. The person's notices
  (`GET /me/notices`, socket topic `notices`) carry the human-readable outcome; see section 15.
- `progress` (0..100, Radarr/Sonarr download progress) and `error` (a sentence, also the decline reason) are
  shown as they are; `seasons[].state` per season for shows. Terminal states: `available`, `declined`;
  `failed` can be retried by a manager (`POST /requests/{id}/retry`), and `processing` whose `error` says that the search found nothing.
- A `processing` request can turn `failed` by itself: Radarr/Sonarr rates the download as an error (the
  sentence is in `error`), or its download is out of the service's queue for `GET /admin/request-stuck`
  days (default 7, then „Kein Download gefunden."). While the service only warns (stalled, import blocked)
  the state stays `processing` and `error` carries the hint („Der Download hakt: …"); an app shows it
  as a note, not as a failure. Requesters see the fixed sentence for `failed`; managers the detail. A
  Radarr import closes a movie request at once (`available`), a show follows with the library check
  after the scan. No new field, no new route for apps.
- Own request: `DELETE /requests/{id}` withdraws it while `pending` or `declined` (`service.rs:898-905`; a
  manager removes any) → `{"deleted":true}`; `PUT /requests/{id}` `{"seasons":[3]}` changes a pending one
  (409 `conflict` once it is not pending, `requests.rs` `update_one`).
- Managers (`manage: true`): `POST /requests/{id}/approve` (empty body is fine), `POST /requests/{id}/decline`
  `{"reason"?,"block"?}` (`block` admin only, else 403, `requests.rs:401-403`), `POST /requests/{id}/retry`,
  `GET /requests/arr-options` for the approve sheet. Everything else answers 403 for a plain user.
- Watchlist of titles outside the library: `GET /requests/watchlist`, `PUT\|DELETE /requests/watchlist/{kind}/{id}`
  (`watchlist.rs:28-34`); a player's "merken" button for a Wish tile.

### Music

Music can be requested once an administrator connected a Lidarr. Until then, and while it is switched off, `features[]` of `GET /system` does not name
`music-requests`, and `/music/requests*`, `/music-requests/*`, `/music/cover/*`, `/music/artist-picture/*` and `/music/discover/new-releases` answer
404 `music_not_set_up` (without a sign-in 401 as everywhere). An app hides everything about them then. The own library, its pictures, playlists and
playing never depend on it. Ask again on every start and when the app comes back to the front: a Lidarr can come and go while the server runs.

- Rights: `GET /music/requests/rights` -> `{request, autoApprove, manage, view, quotaAlbums, quotaDays, …}`. `request: false` = read only.
- Search: `GET /music-requests/search?q=&kinds=artist,album,track` -> `{artists: [{mbid, name, …}], albums: [{mbid, title, artist?, primaryType?,
  year?, coverUrl, …}], tracks?: […]}`, from MusicBrainz, no album twice. `tracks` stands there only when `kinds` names `track`, and is **empty where only
  whole albums can come**, which is every server of this beta: leave the section away then.
  The closest to the typed words comes first, of equally close ones the one in the library. With `parts=true` the answer does not wait for the slower source:
  `partial: true` and `retryAfterSecs` say that more is coming, ask again then. MusicBrainz knows no lyrics: do not offer a search for them.
- The songs of an artist (`/music-requests/artists/{mbid}/songs`) take `parts=true` too: the first ones at once, or those of the library while there are none, with
  `partial` and `retryAfterSecs`. `coverUrl` is the cover of the album a song first came on; `coverFallbackUrl` stands in when that one answers 404.
- Beside the own music (`/music-requests/charts`, `/suggestions`, `/songs?q=`, `/artists/{mbid}/songs`, `/artists/{mbid}/similar`, fields in API.md): a song with
  `track` plays; one without opens a page or sheet, where the button sends its `ask` as it stands and **names it** ("Request single", "Request album").
  `coming` `{title, state}`: another release with the song was asked for already, say so. `libraryAlbumId` only where the person may open it. An account
  with an age limit gets `available: false` for charts and suggestions, no source says how old one has to be. Similar artists and suggestions are off by default.
  Never show an error for these rows: leave them away. ListenBrainz and MusicBrainz are named where the whole chart is shown.
- Request: `POST /music/requests` `{kind: "artist" | "album", mbid, title, artist?}`; `mbid` is the MusicBrainz id (of an album: the release group). What is
  already requested answers with that request, or with 400 `already requested` when it is somebody else's and the person may not see those. 403 without the right, 429 `request_quota_exceeded` when the limit is used up.
- `kind: "track"` is taken too, but where only whole albums can come the answer is a request that has ended already: `state: "failed"`,
  `errorCode: "no_single_songs"`. Nobody has to approve it, and it costs nothing of the limit. Say that this server brings whole albums and offer the album.
- State: `GET /music/requests?mine=true`, `GET /music/requests/{id}`, `DELETE /music/requests/{id}` (own, until something of it is here); managers `POST
  /music/requests/{id}/approve`, `/decline` `{reason?}` and `/retry` (after `failed` or `nobody_has_it`). The states are those of films, live as `music_request` on the socket (topic `requests`).
- Notices: `music_request_pending` (to who decides), `music_request_approved`, `music_request_available`, `music_request_declined`, `music_request_failed`.

### One-click flow for an app

1. Start: `GET /system` → `requestsEnabled`; `GET /requests/rights` (404 → hide Wish; `request: false` → read-only
   page).
2. Search as the user types: `GET /discover/search?q=` (debounce, one in flight; 429 → back off `Retry-After`).
   Draw `inLibrary` (play instead of request), `request.state` (already asked) and the poster.
3. Tap a tile: `GET /discover/{kind}/{id}`; movie → one "Anfragen" button; show → season picker from `seasons`
   minus `seasonsHave` (or no picker when `options.partialSeasons` is false).
4. `POST /requests {kind, tmdbId, seasons?}`; show the returned `state` ("wartet auf Freigabe" for `pending`,
   "wird geladen" for `approved`/`processing`); a 200 with a foreign `request` without `id` means "schon
   angefragt".
5. "Meine Anfragen": `GET /requests?mine=true`, poll while visible; `DELETE /requests/{id}` to withdraw.

## 14. Gaps (not in the code today; smallest proposed addition, nothing implemented)

Closed and moved into their sections: the `X-Swiftly-Engine` header (section 12), `features[]` following
the switches (section 1), `requestsSource` (section 1), the claim that signs in (section 2),
request state changes on the socket (section 6, topic `requests`), the two request limits (API.md "Requests" now names both: 120 calls per minute over rows, search, detail and, apart from them, 30 for
asking for something, posters apart with 240 per minute, and 30 new requests per 10 minutes).

2. **Quick Connect poll errors are not in the frozen error table.** 404 for an unknown or expired secret and 401
   for a denied or collected one (`session.rs:470-475, 590-596`) are plain `not_found`/`unauthorized`; an app
   cannot tell "expired, show a new code" from "denied by the phone". Smallest addition: a `code` of
   `quick_connect_expired` / `quick_connect_denied` in those two answers (additive, `api-v1-errors.md`).

## 15. Notices ("Mitteilungen"), also with the app closed

The person's inbox. The app shows it, and the engine brings each new notice to the phone. Whichever way is first wins, the app
drops a notice it already has by its `id`:

1. App open: `notice_added` on the events socket (section 6).
2. App closed, phone at home: the notice stream below (Apple Local Push, Android long-poll).
3. App closed, phone anywhere: a push through the relay and Apple, encrypted for this one phone.
4. Nothing worked: `GET /me/notices?after=<last id>` at the next background refresh or start.

### One notice

`{id, event, titleKey, args, text: {title, sub}, itemId, about, requestId, deleteRequestId, issueId, createdAt, readAt, alert}`

`about` is what the notice is about right now, for old ones too; absent on an older server, `null` for one about no title:
`{kind, itemId, imageTag, tmdbId, mbid, poster, pictureUrl}` (`imageTag`: the mark for the address of the library's picture), `kind` = `movie`, `series`, `artist`, `album` or `track`. Picture: `itemId` in the
library, else `pictureUrl` (music, 204 = none), else `poster` through `GET /discover/poster`, else a sign of the kind. A tap opens the
title: `about.itemId` as an album or artist page for music (of a `track` it is the album), never as a film; without it the page of the
request, or of the outside album or artist by its `mbid`.

`id` only grows and is the cursor. It is a 64-bit whole number (about the time in Unix milliseconds, with gaps) and keeps growing when the
server goes back to an older database. `text` is ready to show (German or English); `titleKey` and `args` are there for an app with its
own words. `alert: false` = only the inbox, no notification. Without a choice of the person a request that waits for approval alerts the people who manage requests, like an available title, a solved issue and a new episode do. Times are Unix milliseconds. An unknown `event` is shown by its `text`.

### Which token opens what

| Route | Session | Device token |
|---|---|---|
| `GET /me/notices?after=&limit=` | yes | yes |
| `POST /me/notices/read` | yes | yes |
| `POST /me/notices/ack` | yes, if this sign-in registered an installation (else 404) | yes |
| `GET /me/devices/self` | as above | yes |
| `GET /me/notices/stream` | no | yes |
| `POST /me/notices/remove`, `GET /me/notices/unread-count`, `/me/notice-settings`, `/me/devices*`, `POST /me/notices/test` and everything else | yes | 401 |

The device token goes in `Authorization: Bearer`. 403 = outside the person's hours, or away from home without the right to. `ack`
works outside the hours too.

A notice is only in an answer, a count, a socket or a push while the person may see its title (library, age limit, tags) and, for
requests and issues of others, still manages them. Otherwise it is missing, not deleted: it can be back later with its old `id`, also
below the cursor. The stream and `GET /me/notices?after=` with the device token bring it then. What is no longer in `GET /me/notices`
without `after` is taken away from the app's list.
`POST /me/notices/remove` `{ids}` or `{all: true, upto?}` answers `{unread}` and takes notices out of the person's list for good, on every
device; `upto` is the newest `id` on the screen, so nothing goes that came since.
`new_album` names `args.albumId`, `itemId` is the artist. `password_needed` (administrators, no setting of its own) names `args.count` and `args.names`: people who moved here and need an invite link. `account_refused` names `args.service` ("Last.fm", "ListenBrainz", "Simkl"): the person's link ended there and has to be made again.
`plugin_message` (no setting of its own) is a plugin speaking: `args.plugin` is its name, `args.text` what it says; `itemId` may be there.

### Register (after every sign-in)

`POST /me/devices` `{platform, app, name, lang?}` answers `{id, token, enginePub, relayEngineId, push, …}`. `token` comes once.
`lang` is the app's language (`de…` = German, anything else English). Without it the words follow `Accept-Language`, and a push is German.

The installation belongs to the sign-in it was made with. Sign-out, a revoked device, a changed password, a deleted account and 90 days without
use remove it, and its notices stop. **So register again after each new sign-in**; registering twice in one sign-in replaces the first.
An API key cannot register (403).

`GET /me/devices/self` is the check at app start: 401 = register again (with a session), `push: false` = the handle is gone, get a
new one, another `enginePub` or `relayEngineId` than remembered = the server was set up anew, do both again.

### Encrypted push

1. The app makes one X25519 key pair and keeps the private key where its notification extension can read it. It remembers `enginePub` with the account.
2. If `relayEngineId` is not `null`: `POST {relay}/v1/devices` `{engine: relayEngineId, token: <APNs token, hex>, env, topic}` answers
   `{device}`, the handle. The relay's address is built into the app. The engine never gets the APNs token.
3. `PUT /me/devices/{id}` `{apns: {device: <handle>, pub: <own public key, base64url>}}`. `{apns: null}` ends the pushes, `{lang}` changes
   the language alone; a missing field stays as it is.
4. Again from step 2 when the APNs token or `relayEngineId` changes, and when `push` is `false`.
5. On sign-out: `POST {relay}/v1/devices/revoke` and `POST /auth/logout`.

The push carries the field `s`: `{"v":1,"e","n","c"}` (base64url without padding). To open it:

- `shared = X25519(own private, e) || X25519(own private, enginePub)`; refuse when one of the two is all zero.
- `key = HKDF-SHA256(ikm = shared, salt = e || own public, info = "swiftly-notice-v1", 32 bytes)`.
- ChaCha20-Poly1305 with nonce `n`, additional data `"swiftly-notice-v1" || <id of POST /me/devices as text>`; the tag is the end of `c`.
- The text is JSON with spaces at the end: `{id, event, title, sub, itemId, requestId, issueId, createdAt}`, `createdAt` in milliseconds.

A phone with several servers tries each account until one opens. When none does, the general text stays. Test vectors for both sides:
`relay/testvectors/notice-v1.json`.

### Receipt

`POST /me/notices/ack` `{id}` (extension, best effort) or `{"type":"ack","id":N}` on the stream or the events socket: this notice is on the
phone. On a socket it counts for everything that same socket sent before it, so confirm in order; it says nothing about an older notice that did not come. `GET /me/notices` with the device token counts as the receipt for everything it returned. The engine waits 3 s for one before it
sends a push. `deliveredUpto` and `deliveredAt` of the device show the last one.

### Stream

`GET /me/notices/stream?after=<last id>` (WebSocket). `{"type":"welcome","cursor":N}`, then every newer notice as
`{"type":"notice","notice":{…}}`, oldest first, then each new one as it comes, and `{"type":"heartbeat","cursor":N}` every 30 s. Connect
again with the highest `id` seen: nothing is lost. A notice that was hidden before comes with its old, lower `id` when its title opens, and
can come again on the next connection until it is confirmed; so drop what is there already, and never set the cursor back. Outside the person's hours it is silent and stays open. Close 4003 = the
installation is gone or may not come from here now; 403 instead of the socket means the second, 5xx only try later. Ask `GET /me/devices/self`: 401 = register
again, 403 = try later or from home.

### Test

`POST /me/notices/test` (session) sends a notice of the event `test` to the person's own apps, the way every other one goes. At most one in
10 s and five in 24 hours, else 429 with `Retry-After`. The push goes to the four phones used last.
