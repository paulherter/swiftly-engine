# Moving to Swiftly Engine

You can bring people, watched marks, resume points, favourites, ratings, collections and playlists from Jellyfin, Emby and
Plex. Your media files stay where they are: the engine reads them again and matches the old data to the titles it finds.

The order of the whole switch day (same port, same server id, apps, rollback) is in [SWITCH-FROM-JELLYFIN.md](SWITCH-FROM-JELLYFIN.md).

What every import does, whatever the source:

- It starts with a preview. Nothing is written until you confirm.
- It reads the old server and never changes it.
- You can run it again later. Then it brings only what is new on the old server: [Moving a second time](#moving-a-second-time).
- Titles are matched by file path first, then by provider ids (TMDB, IMDb, TVDB) and names. The report lists every title it
  could not match. When such a title shows up in a later scan, it gets its history automatically.
- Your old server's folders usually have other paths than the engine's. The import suggests a path mapping from sample
  paths; check it and fix it if needed.

To watch, use Swiftly Player 1.2.0 or newer on iPhone, iPad, Apple TV, Mac and Android ([which devices are checked](CONNECT-SWIFTLY-PLAYER.md)); on Android, Findroid and Streamyfin
work too. For music there are Finamp and Feishin, and Kodi with JellyCon plays films. The official Jellyfin app for Android does not work: it
loads Jellyfin's own web interface, which Swiftly does not serve. The Jellyfin app on Samsung and LG TVs does not work yet.

Before you start: mount your media under `/media`. The libraries themselves come over first (names, kinds, all their folders,
metadata language), then Swiftly reads the titles, then people and history follow. The web does this in one go; over the API it is
`POST /admin/import/libraries` before `POST /admin/import` (see [API.md](API.md#take-over-the-libraries-of-an-old-server-administrators)).
A library that was switched off in Jellyfin, or whose folder is not here, is listed and not created. If you copied only `jellyfin.db`, that switch is not known: copy the folder `root/default` and `config/system.xml`
next to it, or leave libraries out in the preview.
Nobody sees more than before. When a library here holds more than a person could see, that person does not get it, and the report
says so; give the access yourself if it is right.

Two cases remain where a file that was hidden from somebody can become visible, because nobody can recognise it:

- The hidden film was moved or renamed, and here it got the number (TMDB, TheTVDB, IMDb) of another film.
- The only file of the hidden film was moved and renamed, and a new file of that film took its place. The film itself stays
  hidden, the old file under its new name does not. The same goes for a file that was replaced by a copy of another size
  under another name after an earlier import.

For everybody the old server kept something from, the report therefore names titles they see here and the old server did not
know. Look through them once, best in the account of a child. A film whose wrong number belongs to one the old server
did have is not among them. The note itself hides nothing and changes no rights.

## From Jellyfin (10.11 and 12.x)

1. Stop Jellyfin or copy `jellyfin.db` while it is idle. Work on a copy, never on the live file.
2. Make the file available to the engine in one of two ways. Either mount the Jellyfin data folder read-only at `/import/jellyfin`
   (`-v /path/to/jellyfin:/import/jellyfin:ro`); the engine copies the database into its own `/config/import` before it reads it
   and never writes to your folder. Or copy the file into the `import` folder inside the config folder (`/config/import`).
   Only the database files the server lists as found are accepted below `/import`. Optionally put the profile pictures in a
   folder next to the database.
   In Compose the mount is the line `- /path/to/jellyfin:/import/jellyfin:ro` under `volumes`, then `docker compose up -d`. For the
   copy, create the folder `import` yourself; the user in `PUID` must be able to read the file.
3. In the engine's web interface open the import (it is part of the first-run setup, later Settings > Connections > Move from another server > Jellyfin). If the file is in the
   right place, the server lists it as found; otherwise type its path ("Choose a file" in the settings).
4. Look at what will come. The first-run setup has "Preview", with a report of people, history and favourites, titles, and what could not be matched.
   In the settings choose the copy that was found: the page shows how many people there are and the libraries, and you can switch libraries off.
5. Choose "Import". Afterwards the report shows what was created and what could not be matched.
6. Give people their access. People imported from the data folder keep their password. For everyone else create an invite link (Settings > People >
   Invite someone); the link is valid for 7 days, works once and opens a page where they choose their own password. People who have not
   used their link stay out of the sign-in lists.

What comes over: people (admin flag, library access, age limit), passwords (checked once at first sign-in, then stored with a
stronger hash), watched marks, play counts, resume points, favourites, ratings, the "date added" of every title,
collections and playlists, pictures, and what you wrote yourself and locked in Jellyfin (title, sort title, description, genres and the like of films
and series; it stays locked here). Everybody keeps their languages for sound and subtitles, when subtitles show and whether the next episode starts by itself. Devices stay signed in and programs keep their key ([how](SWITCH-FROM-JELLYFIN.md)). Display preferences (sorting, views, home sections) do not come over. Each person's old Jellyfin user id keeps working, so apps and Seerr that stored it still
find the person.

Instead of a file, you can read a running Jellyfin with an API key. Enter its address and the key in the first-run setup or in Settings > Connections > Move from another server (there press "Search"), or use `POST /swiftly/v1/admin/import` (see [API.md](API.md)). The old server keeps the passwords and confirms them at the first sign-in (see below). With an `http://` address the key travels unencrypted; at home that is common, over the internet use `https://`.

Books, audiobooks and photos do not come along: Swiftly Engine is made for films, series, Live TV and music. Their files are not touched.

## From Emby

Emby is read through its API with an API key (Emby: Dashboard > Advanced > API Keys). Enter the server address and
the key in the first-run setup or in Settings > Connections > Move from another server (there press "Search"), or send them to `POST /swiftly/v1/admin/import`. People (with picture, age limit and library access), watched marks, resume points, favourites, ratings, collections and playlists, music playlists included, come over. Emby servers that
require Emby Premiere for API access refuse the request; the report says so.

Video conversion is on in a new Swiftly Engine only when its graphics chip passed the test. When the old Jellyfin converts video (hardware acceleration set up in its encoding settings; read through the API, or from `encoding.xml` next to the database copy or in the `config` folder beside its `data` folder), the import switches it on and the preview shows it. An import never switches it off.

## From Plex

Two ways, both with the same result. The running server is read in the first-run setup or in Settings > Connections > Move from another server; the database copy
goes through `POST /swiftly/v1/admin/import`. Tested against lab
servers only, never with the real plex.tv.

- **Database copy.** Copy Plex's library database (`com.plexapp.plugins.library.db`) while Plex is stopped, and put it where the
  Jellyfin file above goes. This reads every account on the server, including friends.
- **Running server.** Enter the address and the owner's Plex token. This reads the owner. Home users are included only when you
  allow one call to plex.tv (through the API; the settings page does not ask for it); friends cannot be read this way, so use the database copy for them.

Music (audio) playlists are imported with both ways. The running server also brings the person's picture; with the plex.tv option it also reads home users' pictures, their age limit (a restricted profile or a content-rating filter becomes the engine's age limit) and the libraries shared with them (which become their library access). Plex keeps these at plex.tv, so the database copy cannot carry them: set them in Settings > People afterwards.

People who came over the address of a running Jellyfin keep their password: their first sign-in asks that server once whether it is
right (`POST /Users/AuthenticateByName`, signed out again at once), then it is stored here with a new hash. This works for 90 days
after the move and as long as the old server answers under the same address; it counts only for the account that came over.

Whoever else arrives without a password, because it could not come along or because there was none, signs in nowhere until they set
one: hand them an invite link (Settings > People > the person > "New invitation link"). An administrator who moved is no exception.
If no administrator has a password afterwards, the command line is the way back: `swiftly-engine admin reset-password <name>` ([README](../README.md#backups-recovery-and-support)).

Plex has no passwords the engine can use and no favourites. People arrive without a password and get an invite link. Ratings of 9
and 10 can be turned into favourites with an option. See [Limitations](LIMITATIONS.md) for what is not imported.

## Seerr and other request tools

- **Seerr already runs: move it over.** Swiftly Wish, the engine's own request service, takes Seerr's place. Do it in one go
  with the Jellyfin move: first import from Jellyfin (above), then in Settings > Connections > Move from another server > Seerr enter Seerr's address and API key.
  It shows first what it will take: people (matched to the imported people), their
  request rights and limits, and every request with its state. Requests still on their way are found in Radarr and Sonarr
  afterwards and show their download; nothing is sent a second time. A second run brings new requests; those that came over before keep their state here. At the
  end it asks whether requests go through **Swiftly Wish** from now on: until you say yes (there, or later under Settings > Requests), the
  engine keeps asking your Seerr. After that, point your request
  apps at `http://<host>:8096` (it speaks the same API) and switch Seerr off.
- **What comes over from Seerr's settings.** Every Radarr and Sonarr with its quality profile, folder, tags, the mark for 4K and the settings for anime;
  the blocked titles, reported problems and watchlists; and the override rules. A rule that belongs to the 4K server holds for requests in 4K only. The
  rules work at once, but their page is hidden in this beta until you switch on Settings > System > Hidden features. Seerr counts the days of a limit for
  films and series apart, here one number holds for both: the longer one, so nobody may ask for more than before.
- **Keep Seerr, or go back to it.** Settings > Requests switches between Swiftly Wish and your Seerr at any time, both ways. Point
  Seerr's media server setting at the engine's address (`http://<host>:8096`, type Jellyfin); because the old Jellyfin user ids keep
  working after an import, linked users stay linked. To let the engine talk to Seerr, enter both in Settings > Requests, or set `SWIFTLY_SEERR_URL` and
  `SWIFTLY_SEERR_KEY_FILE` for the first start (they are copied into the settings once, then ignored).
- **No Seerr.** Connect Radarr and Sonarr under Settings > Requests (with Swiftly Wish chosen); a move from Seerr brings them along. [Several of them, 4K and anime](FAQ.md#can-i-use-several-radarr-and-sonarr-4k-and-anime) are in the FAQ. The engine has its own requests: search TMDB, request a movie or a series by season, approve, send to Radarr or
  Sonarr, and watch the request turn available. Apps that already speak the Seerr API work against it.
- **Radarr and Sonarr.** Add the engine as a Jellyfin connection (Settings > Connect) with an engine API key (Settings > Connections > Keys for programs; the key is shown once). A key they already used for Jellyfin keeps working after the import.
  New files are picked up within seconds. Radarr and Sonarr may see your media under another path (`/movies` instead of `/media/Filme`):
  the engine matches the reported path to the library folder by its tail, so nothing needs configuring. If two folders fit equally well, nothing is
  scanned for that message and the log says so: mount the media under the same path in both apps then.

## Moving a second time

Start the same move again, for example after some days in which people still used the old server. Then this holds:

- What somebody watched on the old server since then comes over. When a title was watched on both, the later one counts.
- A title you marked as unwatched here stays unwatched, unless it was watched again on the old server.
- A match you corrected here stays.
- Somebody who was renamed on the old server stays the same account. Only with a database copy of Plex can this not be told, there the name decides.
- Somebody new whose name already belongs to an account of somebody else gets a number, for example "anna (2)". The page names them under "New name".
- Two playlists with one name both come over, the second one with a number. Collections with one name become one collection with the titles of all.

When the page says "The old server did not deliver everything", a list ended early: something may be missing, so run the move again.

## After the move

Open a few titles that people had half-watched, check Continue Watching, and keep the old server running read-only for a week.
Daily backups of the new server start by themselves; mount a folder on another disk at `/backups` and write down the recovery code, then
they also survive a dead disk. The same way moves the server to another machine; see the [README](../README.md#backups-recovery-and-support).
