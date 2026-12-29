# Security

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private reporting: on the repository page choose Security > Report a vulnerability.
Describe what you found, which version, and how to reproduce it. You get an answer within a few days; we will tell you when it
is fixed and credit you if you like.

## Supported versions

Only the newest release receives fixes while the project is in beta.

## How the server protects you

- Passwords and PINs are stored as Argon2id hashes; checks take the same time for unknown and known users.
- Music apps that sign in only with a token (Feishin and others send `md5(password + salt)` and never the password) need the password itself to check it. For that the server keeps a sealed copy of each person's password, encrypted with the server's master key (like app passwords), written after a normal sign-in or a password change, removed when the password is reset or the person deleted, never logged or shown. Turn it off as an administrator with `PUT /swiftly/v1/admin/music/apps-password` and `{"enabled": false}`: all copies are deleted and the apps then use an app password. Whoever holds both the database and the master key from `/config` can read these copies, so keep `/config` private.
- Sign-in is rate limited per account and per address. A flood of password checks gets a "busy" answer.
- The first admin needs a one-time setup token from the config folder; it is deleted after setup.
- Secrets (API keys, tokens, passwords) are masked in logs and in the support file.
- Folders the server reads or writes are checked so a request cannot leave them. Import files are read only from `/config/import` and the read-only mount `/import`.
- Addresses given by an admin (import sources, Seerr, Radarr, Sonarr, playlists) go through one check: http or https only, no cloud-metadata or link-local target. The home network is allowed, because these services live there ([2.7](#27-addresses-an-administrator-enters)).
- The web interface runs with a strict content security policy.
- The container can run without root and with a read-only file system; see [docs/compose](docs/compose/README.md).
- Players that cannot send a sign-in with their stream request (for example ExoPlayer-based apps) are let in only for the title they were just given: a media request without a token passes when the same address made a signed-in playback request for that title within the last 6 hours, and it then runs as that person with their limits. The list of such addresses lives in memory only, is size-limited and is empty after a restart. Every other request without a token stays refused. A media source id (the first source has the id of its title, like in Jellyfin) works in the same place as the title id. Requests without a token are not opened further than this (item ids end in 32 random bits after a guessable time stamp, too little to hide a file), and age limits can only apply to a known person.

## What you should do

- Put a reverse proxy with HTTPS in front before you expose the server to the internet, and list it as a trusted proxy ([how](docs/FAQ.md#can-i-use-it-outside-my-home)).
- Keep `/config` private; it holds the database.
- Look through a support file before you post it: log lines can name folders and titles.

## 2. What the code relies on

The numbers below are cited by comments in the code (`SECURITY.md 2.x`).

### 2.2 Keys and secrets at rest

API keys of services (Radarr, Sonarr, TMDB, Seerr and others) and the address of a notification webhook are stored sealed
(ChaCha20-Poly1305, one key derived from `config/keys/master.key`, the service id as associated data). The settings
answers show a masked hint, never the key. `master.key` is the only root: a copy of `config/` as a whole
carries the database and its key together. The backups of the server hold the database and the profile
pictures, never the key and never `engine.toml`; a restore stores a picture only under the id of a person in that database,
never under a name from the file, and follows no links. Not sealed, and so readable in the database and in a backup: the
addresses of channel lists, guides and streams (a provider often puts the login into them), the secret of the addresses that
Radarr, Sonarr and Lidarr call, and what an administrator has a scheduled call send. The recovery code
is `master.key` as text (base32 with a check sum), readable by administrators (`GET /admin/backups/recovery-code`, noted in
the activity log) and by whoever can run commands in the container. Keep it apart from the backups and protect it like a
password. A check fails when a log line formats a key, secret, token or password.

### 2.7 Addresses an administrator enters

Every address the server calls on an administrator's word (Radarr, Sonarr, Seerr, webhooks and others) goes through
one guard (`engine_requests::net`): http or https only, no user name in the address, no cloud-metadata or link-local
target, names resolved once and pinned per connection (no rebinding), no redirects, no proxy, short time limits and a
size cap. The home network is allowed on purpose, because these services live there. Connection tests are limited to
10 a minute per administrator, a Seerr move to one run a minute.

### 2.13 Who sees which request

A request is visible to its owner, to people with the manage right and to people with the view-all right; everybody else
gets "not found" (not "forbidden"), so ids tell nothing. The check lives in the requests service, never only in a route.

### 2.19 Connection limits

The server accepts at most 1024 connections, 64 per address. The Radarr/Sonarr/Lidarr webhook address holds a random
64-character secret; ten wrong secrets from one address in ten minutes block that address for the rest of the window
(answer 429, one log line with the address, never with what was tried).
