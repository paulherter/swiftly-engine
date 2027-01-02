<a href="https://swiftlyplayer.com/engine/"><picture><source media="(max-width: 600px)" srcset=".github/images/header-narrow.webp"><img src=".github/images/header.webp" alt="Swiftly Engine, the server behind it all, in beta" width="100%"></picture></a>

<div align="center">

<br>

**A light, self-hosted media server for your movies, shows and music.**<br>
One Docker container, for a computer or NAS with Intel, AMD or ARM. In beta.

**[Install with Docker](#install)**

[Website](https://swiftlyplayer.com/engine/) · [FAQ](docs/FAQ.md) · [Limits](docs/LIMITATIONS.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md) · [Discord](https://discord.gg/MeGwfv3UwN)

</div>

**Want to help build it?** [CONTRIBUTING.md](CONTRIBUTING.md) leads you from nothing to your first change, one command at a time. With an AI tool: give it [docs/contributing/START.md](docs/contributing/START.md) as the first thing to read, then say what you want to build.

<br>

## What it can do

<img src=".github/images/start.webp" alt="Home of Swiftly Engine in a browser" width="100%">

<br>

- **Its own API.** A clean, versioned HTTP API under `/swiftly/v1` is the primary interface of the server and its web UI.
- **Jellyfin-compatible API.** A second adapter speaks the Jellyfin wire format, so many existing apps and request tools
  such as Seerr work with the engine ([which ones were tried](docs/SWITCH-FROM-JELLYFIN.md#5-apps)).
- **Fast by design.** A small memory footprint, a quick start and a library scan that makes titles searchable within
  seconds, even on large libraries.
- **Moves over from Jellyfin, Emby and Plex.** People, history, favourites and playlists, with a preview first.
- **Plays almost anything.** Direct Play, HLS remux and transcoding with Intel Quick Sync, AMD VAAPI or NVIDIA (only Intel
  is tested on real hardware; video conversion turns itself on only on a new server whose graphics chip passed the test), HDR tone mapping, subtitles as WebVTT, skip intro and scrub previews.
- **Player and Music in the browser.** The web interface plays films, series and Live TV, and with a music library a switch at the top leads to Music:
  albums, artists, playlists, search, lyrics and what plays next. [Jellyfin and OpenSubsonic apps](docs/FAQ.md#which-music-apps-work-and-how-do-i-sign-in) play the same library.
- **Built-in requests.** Search and request movies and series, send them to Radarr or Sonarr; Seerr works too. With
  [a Lidarr connected](docs/FAQ.md#how-do-i-connect-lidarr-and-who-may-request-music), artists and whole albums can be requested as well.
- **Live TV.** From M3U, XMLTV or an HDHomeRun tuner. A few extras are off in the beta and can be switched back on (see the FAQ).
- **Looks after itself.** Nightly checked backups, automatic restore and a diagnostics file that hides secrets.

<br>

## Status

Beta (0.1.0-beta.7). The server works day to day, but the database layout and some settings can still change between betas (an update takes the database along).
Read [docs/LIMITATIONS.md](docs/LIMITATIONS.md) before you move a library over. The [roadmap](ROADMAP.md) lists what is
planned, being built and in a beta, and the [changelog](CHANGELOG.md) lists what each release changed.

<br>

## Install

You need a computer or NAS that is always on (64-bit Intel, AMD or ARM) with [Docker](https://docs.docker.com/engine/install/), and 1 GB of free space for the settings. The download is about 160 MB.
On a NAS with an app for Docker, take the page for it: [Synology](docs/compose/synology.md), [UGREEN](docs/compose/ugreen.md), [TrueNAS](docs/compose/truenas.md), [Unraid and others](docs/compose/README.md).
Docker Desktop on Windows and macOS was not tried yet.

**1. Make a folder.** Open a terminal on that computer and type:

```
mkdir swiftly-engine && cd swiftly-engine
```

**2. Make the file `docker-compose.yml` in it.** `nano docker-compose.yml` opens an empty one. Copy this text into it:

```yaml
services:
  swiftly-engine:
    image: ghcr.io/paulherter/swiftly-engine:beta
    restart: unless-stopped
    stop_grace_period: 30s
    environment:
      - PUID=1000              # the user your films belong to: the command `id -u` shows the number
      - PGID=1000              # their group: `id -g`
      - TZ=Europe/Berlin       # your time zone
    ports:
      - "8096:8096"
    volumes:
      - ./config:/config
      - ./cache:/cache
      - /path/to/media:/media:ro   # change only /path/to/media: the folder with your films, series and music
    read_only: true
    tmpfs:
      - /tmp
    security_opt:
      - no-new-privileges:true
    cap_drop: [ALL]
    cap_add: [CHOWN, SETUID, SETGID, DAC_OVERRIDE, FOWNER, KILL]
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
```

Change the lines with a `#` behind them, leave the others as they are. The `:ro` stays: the server only reads your films. Save with Ctrl+O and Enter, leave with Ctrl+X.
Is a Jellyfin or Emby still running on this computer? It uses 8096 too: write `"8097:8096"` and open port 8097 below.

**3. Start it:**

```
docker compose up -d
```

The first time it downloads the server. `docker compose ps` says `healthy` after about a minute. Does Docker say `permission denied`? Write `sudo` in front of the command.

**4. Open it in a browser.** On the same computer that is <http://localhost:8096>. From another one, write the address of the computer the server runs on instead of `localhost`, for example `http://192.168.1.10:8096`; `hostname -I` shows it.

You see the page "Your account" with a field for a setup key. This command, typed in the same folder, shows the key:

```
docker compose exec swiftly-engine cat /config/setup-token
```

Copy it into the field, choose a name and a password, and go on with [First setup](#first-setup).

### Your media folder

Folders named `Movies`, `Shows` and `Music` in it are recognized by their names. Other names work too, the kind is then guessed from the content.

Your films and series are in different places? Write one line for each folder instead of the one line, the part behind `/media/` is up to you:

```
      - /disk1/films:/media/Movies:ro
      - /disk2/series:/media/Shows:ro
```

### Other ways to install

The same file with more explanations is [docs/compose/plain.yml](docs/compose/plain.yml).

Without Compose (for example a host with only Podman), the same thing as one command:

```
docker run -d --name swiftly-engine --restart unless-stopped --stop-timeout 30 -p 8096:8096 \
  --log-opt max-size=10m -e PUID=$(id -u) -e PGID=$(id -g) -e TZ=Europe/Berlin \
  -v "$PWD/config:/config" -v "$PWD/cache:/cache" -v /path/to/media:/media:ro \
  ghcr.io/paulherter/swiftly-engine:beta
```

Podman does not make missing folders, so `mkdir config cache` first. Without root it also needs `--userns=keep-id --user $(id -u):$(id -g)`.

The tag `beta` always is the newest beta. Other ready-made files (a setup without root, Portainer, CasaOS, Umbrel) are in
[docs/compose](docs/compose/README.md); the table there says which ones were tested, most were not. Lines for Intel, AMD and NVIDIA graphics:
[docs/HARDWARE.md](docs/HARDWARE.md).

| Port | Use |
|---|---|
| 8096/tcp | Web interface and APIs |
| 7359/udp | Optional. Lets apps on the same network find the server. Needs host networking or a published port, and a host firewall (ufw, a NAS firewall) must allow 7359/udp from your local network. The line under `ports` is `- "7359:7359/udp"`. With a published port also set `SWIFTLY_PUBLISHED_URL` to the address the apps should use (`http://192.168.1.10:8096`): a container does not know it, and without it the server does not answer. `SWIFTLY_DISCOVERY=false` turns it off, for example when a Jellyfin on the same host answers there |

<br>

## First setup

1. **Your account.** Enter the setup key from the last step, a name and a password. This is the administrator.
   The key is also the one line in the file `setup-token` in your `config` folder (with `docker run`: `docker exec swiftly-engine cat /config/setup-token`).
   Only the user in `PUID` and root can read it. It is never written to the log and is deleted when the setup is done, so nobody else in your network can take the server over before you.
2. "Coming from Jellyfin?" takes over libraries, people and history, from Emby and Plex too. Skip it if not; you can do it later too.
3. Check the folders that were found and the language of titles. A folder you switch off is no library, and does not become one later. The titles appear while the server is still reading.

Everything else is in the settings, behind your picture at the top. Invite others under Settings > People.

**Another folder later.** A new folder directly in your media folder becomes a library by itself once films, series or music are in it, mostly within a minute, at the latest after half an hour. Choose
any other folder under `/media` in Settings > Libraries > Add folder. A folder outside needs its own line under `volumes` in the Compose file first,
then `docker compose up -d`. To get rid of a library, open it in Settings > Libraries and choose Remove library: your files stay. How to connect [Radarr and Sonarr](docs/FAQ.md#how-do-i-connect-radarr-and-sonarr) and
[Live TV](docs/FAQ.md#how-do-i-add-live-tv) is in the FAQ.

<br>

## Moving from Jellyfin, Emby or Plex

People, watched marks, resume points, favourites, ratings, collections and playlists can be imported, with a preview first.
The click path is in [docs/MIGRATION.md](docs/MIGRATION.md); the order of the day for Jellyfin users is in [docs/SWITCH-FROM-JELLYFIN.md](docs/SWITCH-FROM-JELLYFIN.md).

<br>

## Works with

To watch, use [Swiftly Player](https://github.com/paulherter/swiftly-player) 1.2.0 or newer on iPhone, iPad, Apple TV, Mac and Android ([which devices are checked](docs/CONNECT-SWIFTLY-PLAYER.md)); on Android, Findroid and Streamyfin
work too. For music there are [Swiftly Music](https://github.com/paulherter/swiftly-music), Finamp and Feishin, and Kodi with JellyCon plays films. The official Jellyfin app for Android does not work: it
loads Jellyfin's own web interface, which Swiftly does not serve. The Jellyfin app on Samsung and LG TVs does not work yet.

Every app takes the same address, name and password: [Connect Swiftly Player](docs/CONNECT-SWIFTLY-PLAYER.md), and [the table](docs/SWITCH-FROM-JELLYFIN.md#5-apps) for the others. You can also watch in the browser. Away from home you need a domain with HTTPS or a VPN:
[how](docs/OWN-DOMAIN.md).

<br>

## Updating

Make a backup first (Settings > System > Backups, or `docker compose exec swiftly-engine swiftly-engine backup /config/backups/before-update.db`;
the name must be new each time). Then, in the folder of your Compose file:

```
docker compose pull
docker compose up -d
```

With `docker run`, pull the new image, then remove and start the container again with the same command; the config folder keeps
everything.

The server looks once a day whether there is a newer version and tells the administrators in the bell; Settings > System
shows it too. Installing it stays with you, as above.

### Going back

Before a new version changes the database, it keeps a copy of the old one in `/config/backups`, named `pre-…`. An older version does not open a newer
database, so the old image tag alone is not enough then. What people did after the update is lost when you go back.

1. Stop the server and see which copy the update made. If it made none, the database did not change: do step 2 and start again.

   ```
   docker compose exec swiftly-engine ls -l /config/backups
   docker compose stop
   ```

2. Write the old version into your Compose file, as a fixed tag instead of `beta`, for example `ghcr.io/paulherter/swiftly-engine:0.1.0-beta.1`.
3. Put the copy back. The first command only says what would happen, the second one does it:

   ```
   docker compose run --rm swiftly-engine go-back --to <name of the copy>
   docker compose run --rm swiftly-engine go-back --to <name of the copy> --yes
   docker compose up -d
   ```

It refuses when the version of the image cannot open that copy. The database of now stays as `/config/engine.db.before-restore`; the last three of
these stay, and the command names the one that is deleted. To use such a file again, copy it to `/config/backups/<any name>.db` and go back to that copy.
With `docker run`: `docker stop <container>`, then
`docker run --rm -v <your config folder>:/config <old image> swiftly-engine go-back --to <name of the copy> --yes`.

Never start two containers on one `/config`: the second one ends and says so.

<br>

## Backups, recovery and support

The server backs up its database, with the profile pictures, every night by itself (7 daily and 4 weekly copies in `/config/backups`, each one checked
before it counts). The three newest ones you made by hand stay too.

**When the disk with `/config` dies**, those copies die with it. Two things bring everything back on a new machine:

1. **A second place.** Mount a folder on another disk or a network share at `/backups` (`- /path/on/another/disk:/backups`).
   That is all: every backup is also copied there, the newest one within a minute, with the same 7 and 4. Other files in the
   folder are left alone. Settings > System > Backups says when the folder is missing, full, not writable or on the same disk. Or
   download a backup on that page now and then.
2. **The recovery code.** Settings > System > Backups > Recovery code shows it (or `docker compose exec swiftly-engine swiftly-engine recovery-code`).
   Write it down once and keep it apart from the backups; it never changes and fits every backup of this server, old ones too.

**On the new machine**, with the backups in `/backups` and an empty config folder:

```
docker compose run --rm swiftly-engine restore /backups/<newest file>.db
echo '<recovery code>' | docker compose run --rm -T swiftly-engine recovery-code --stdin
docker compose up -d
```

People with their pictures, passwords, watch progress, requests and settings are back. Without the code all of that comes back too; only the keys
of services (Radarr, Sonarr, Seerr, TMDB ...) have to be entered again, and the server names them. You can also set up the new
server first and do both on Settings > System > Backups.

**What is in a backup file.** In the clear: names, profile pictures (at most 256 MB together), password hashes, signed-in devices (as hashes), watch history, requests, settings and the
addresses of Live TV lists, which can contain a login. Sealed: the keys of services. The key that opens them is not in the file; only the recovery code brings it
back. So keep backups private, and the code even more: both together open everything. Not in the file: your media, own
posters, subtitles downloaded into `/config`, and `engine.toml` (it can hold a password); copy `uploads`, `subtitles` and
`engine.toml` from the old `/config` yourself if you want them on the new machine. Backups of older versions have no profile
pictures: for those copy `avatars` too. A restore replaces a profile picture by the one in the backup and keeps the replaced
one in `/config/avatars.before-restore`. The copies made for an update (`pre-...`) have no pictures; the folder stays as it is.

The same on the command line:

```
docker compose exec swiftly-engine swiftly-engine backup /config/manual.db
docker compose stop
docker compose run --rm swiftly-engine admin reset-password <user>
docker compose up -d
```

With `docker run`: `docker exec <container> swiftly-engine backup /config/manual.db`, and for the others `docker stop <container>`, then
`docker run --rm -v <your config folder>:/config <image> swiftly-engine admin reset-password <user>`, then `docker start <container>`.

- **Restoring a backup:** Settings > System > Backups lists every copy with its date. Choose one and confirm: the server first keeps a
  copy of the current state, then restarts with the chosen backup (with `restart: unless-stopped` it comes back by itself,
  usually within half a minute; if not, run `docker compose up -d`). Everything after that date is lost: new people, watch progress, requests. Your media files
  are never part of a backup. If the database file is damaged, the server puts the newest good backup in its place by itself and
  says so under Settings > System, in the log and in the diagnostics file. A backup dated in the future (the clock of the server ran ahead) does not count as the
  newest one, stops no later backup and is not deleted; when there was one, the log names the backup that was taken.
- `restore <file>` checks a backup and puts it in place at the next start; the database it replaces stays as
  `/config/engine.db.before-restore`. A damaged file, or one from a newer version, is refused and nothing changes.
- `backup <file>` makes an online copy of the database (safe while the server runs), checks it with a full integrity check
  and refuses to overwrite an existing file. The file is private (mode 0600).
- `admin reset-password <user>` sets a new random password, prints it once, clears a sign-in lock and signs the person out
  on every device. To choose the password yourself, pipe it in: `echo 'new password' | docker compose run --rm -T swiftly-engine admin reset-password <user> --stdin`
  (it is not printed back). Stop the server first: the command changes the database directly and a running server
  would keep its old sign-ins in memory.
- `admin add-user <name> [--admin] --stdin` creates a person with the password piped in
  (`echo 'a long password' | docker compose run --rm -T swiftly-engine admin add-user <name> --admin --stdin`). The password is never printed and an
  existing name (any letter case) is refused. Stop the server first, like for `reset-password`.
- A bug in one request or one background job never stops the server: the request answers `500`, the panic is logged, and
  everything else keeps running. `docker stop` ends the server cleanly, usually within 10 seconds; the Compose file gives it 30.
- Administrators can download a diagnostics file (Settings > System, or `GET /swiftly/v1/admin/support-bundle`): version, health,
  hardware report, the settings without secrets and the last 500 log lines (keys, tokens and passwords masked). Look through
  it before you post it: log lines can name folders and titles.

<br>

## Uninstall

```
docker compose down
docker image rm ghcr.io/paulherter/swiftly-engine:beta
```

Then delete the folder `swiftly-engine` from step 1 of the installation: `config` holds accounts, watch progress and backups, `cache` only what can be made again. Your media
is not touched.

<br>

## Problems

First look at `docker compose ps` and `docker compose logs --tail 50 swiftly-engine`: the server says in one line what is wrong and what to do. On Unraid click the container and take **Logs**; **Console** is a command line inside it and shows nothing of this.

| What you see | What it is |
|---|---|
| `port is already allocated` at the start | Another program uses 8096, often Jellyfin or Emby. Stop it, or write `"8097:8096"` under `ports` and open port 8097 |
| The page does not open | Wrong address, or a firewall on the host. `docker compose ps` must say `healthy` |
| "The server is not running" in the browser, `unhealthy` in Docker | The page and the log name the reason: mostly `/config` belongs to another user or the disk is full |
| `can not change the owner of /config` in the log | The folder is on a network share or mounted read-only. Put `config` on a local disk of the machine. When your system takes the capabilities away from containers, use [hardened.yml](docs/compose/hardened.yml) |
| No folders are found | The path before `:/media:ro` is wrong, or the user in `PUID` may not read it. Look: `docker compose exec --user <PUID>:<PGID> swiftly-engine ls /media` |
| Titles are gone, or "Media folder" under Settings > System | A disk or a network drive is away. Nothing is deleted: [what happens to the titles](docs/FAQ.md#what-happens-to-titles-whose-files-are-gone) |
| Titles have no pictures | The server must reach `api.themoviedb.org` and `image.tmdb.org`; some ad blockers in the router stop them |
| A film does not play | Video conversion is off: Settings > Transcoding ([more](docs/FAQ.md#does-the-server-convert-video)) |
| "the database was made by a newer version" | The image is older than the database. Take the newer one again, or: [Going back](#going-back) |
| The password is forgotten | [The command](#backups-recovery-and-support) `admin reset-password` |

More answers are in the [FAQ](docs/FAQ.md), what does not work yet in [LIMITATIONS.md](docs/LIMITATIONS.md).

<br>

## What the server connects to

The server makes no outside connection except the ones below, and each is off until you set it up or give it a key, except TMDB, which runs on the built-in key, the pictures and texts of artists, and the daily look for a new version (see the rows).

| Connection | When | What is sent |
|---|---|---|
| TMDB (`api.themoviedb.org`, pictures from `image.tmdb.org`) | Release builds ship a TMDB key of their own, so titles and pictures work from the first start; your own key (the settings page, or `SWIFTLY_TMDB_KEY` / the key file at the first start, which is copied into the settings once) replaces it, and `SWIFTLY_TMDB_BUILTIN=off` stops the built-in one. A build without a built-in key stays off until you give one | Title names, years and ids to look up; the key (built-in or yours) |
| GitHub (`api.github.com`) | Once a day, for the newest version number of Swiftly Engine; administrators get a notice. The version itself only when an administrator installs it or switched on automatic updates. `SWIFTLY_UPDATE_CHECK=false` switches it off. A build from source never asks | A plain request, nothing about your server or its people |
| Let's Encrypt (`acme-v02.api.letsencrypt.org`) | Off until an administrator chooses it for the own domain and accepts its terms; then for the certificate and its renewal | The name of the domain, which is then listed publicly; no e-mail address |
| Your own domain | Only when you entered one: when it changes, when you press "Check again" and every six hours, to see whether the server is reachable | A random number |
| MusicBrainz, Wikidata, Wikimedia Commons and Wikipedia | For music artists that have no picture or text of their own | The artist's name or MusicBrainz id |
| OpenSubtitles (`api.opensubtitles.com`) | Off until you enter a key and somebody searches subtitles | The title and the file's checksum; the key |
| Push relay (`swiftlyplayer.com`) | Only when a Swiftly Player app asks for notices on the phone. No released app does that yet, and the relay is not running | A notice encrypted for that one phone, the server's address, a device token |
| TVmaze (`api.tvmaze.com`) | Together with TMDB, when TMDB does not know a series by its folder name | The series name |
| Your Seerr | You enter it in the settings (or set `SWIFTLY_SEERR_URL` and `SWIFTLY_SEERR_KEY_FILE` for the first start, which copies them into the settings once) | Requests from apps, with its key |
| Radarr, Sonarr and Lidarr | You add them in Settings > Requests | Requests you approve; their addresses and keys |
| MusicBrainz, Cover Art Archive and ListenBrainz | Only while a Lidarr is connected and somebody opens the music requests | The words searched for, ids of artists, albums and songs; nothing about the person |
| MusicBrainz | Only after somebody asks for the missing songs of an imported playlist, one after the other | Title, artist and ISRC of each of these songs; nothing about the person or the playlist |
| ListenBrainz (also its Labs address) and MusicBrainz | Only while a Lidarr is connected and somebody who may request opens Music: charts, songs heard most, similar artists | Ids of artists and songs, and the name of an artist whose files carry no id; never titles from your library. The Labs address only with `SWIFTLY_SIMILAR_ARTISTS=on`: for the suggestions ids of artists somebody here hears most, never who asks |
| Webhooks | You add them in Settings > Connections > Webhooks | The events you chose, with names of titles, people and devices |
| Sources of plugins (ours is on GitHub: `raw.githubusercontent.com`) | An administrator opens Settings > Connections > Plugins > Add plugin, or Plugins when one is installed. Every source can be removed | A plain request for the list and the plugin you pick |
| Plugins | You install one and switch it on | What the plugin sends, only to the addresses shown before the install |
| ListenBrainz and Last.fm | Only when a person links an account (Last.fm: after an administrator entered a key) | What that person listens to |
| [Simkl](https://simkl.com) (`api.simkl.com`) | Only after an administrator entered a client ID and a person links an account | Which films and episodes that person watched, and when |
| M3U and XMLTV sources | You add them for Live TV | A plain request for the list and the guide, then the channel streams |
| Your old server | You run an import | Read-only requests to Jellyfin, Emby or Plex; plex.tv only when you allow it for home users |

The browser talks to the server only, with two exceptions. When you choose another picture for a title, the small previews come from
`image.tmdb.org`. In Chrome and other Chromium browsers, over HTTPS, the player also loads
Google's script for casting from `www.gstatic.com`.

There is no telemetry. The server never contacts us.

This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB. Metadata and pictures from [TMDB](https://www.themoviedb.org). Which streaming service has a title: data from [JustWatch](https://www.justwatch.com), through TMDB.

<br>

## Contribute

You do not have to be a programmer.

- **Something is broken?** Open an [issue](https://github.com/paulherter/swiftly-engine/issues/new/choose) or tell us on [Discord](https://discord.gg/MeGwfv3UwN). Add the log (`docker compose logs swiftly-engine`); security problems go to [SECURITY.md](SECURITY.md).
- **You want to build something?** [CONTRIBUTING.md](CONTRIBUTING.md) has the way from the first start to the pull request, [DESIGN.md](DESIGN.md) the look.
- **You work with an AI tool?** Give it [docs/contributing/START.md](docs/contributing/START.md) first, then say what you want. Tools that read [AGENTS.md](AGENTS.md) or [CLAUDE.md](CLAUDE.md) find it on their own. The guides are in [.agents/skills](.agents/skills).
- **No idea yet?** Say "I want to help" to your tool, or pick a [starter issue](https://github.com/paulherter/swiftly-engine/issues?q=is%3Aopen+label%3A%22good+first+issue%22).

How to build it is in [DEVELOPING.md](DEVELOPING.md). Please follow the [Code of Conduct](CODE_OF_CONDUCT.md).

<br>

## More from Swiftly

<table>
<tr>
<td width="50%" valign="top"><a href="https://github.com/paulherter/swiftly-player"><img src=".github/images/swiftly-player.webp" alt="Swiftly Player" width="100%"></a><br><b><a href="https://github.com/paulherter/swiftly-player">Swiftly Player</a></b><br>The player for your home cinema. iPhone, iPad, Apple TV, Mac, Android, Android TV, Windows and Linux.</td>
<td width="50%" valign="top"><a href="https://github.com/paulherter/swiftly-music"><img src=".github/images/swiftly-music.webp" alt="Swiftly Music" width="100%"></a><br><b><a href="https://github.com/paulherter/swiftly-music">Swiftly Music</a></b><br>The player for your own music, on the same devices. In beta.</td>
</tr>
</table>

<br>

## License

The code is licensed under the **Mozilla Public License 2.0**, see [LICENSE](LICENSE). In short: you may use, change and redistribute it, and if you change these files you publish your changes too. A version you change and ship needs its own name, icon and look.

The Swiftly design files are licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/): you may use, change and share them, also commercially, if you credit "Swiftly" with a link to https://swiftlyplayer.com and say what you changed. This covers `DESIGN.md`, its pictures and the design files published with the project.

**Not included** are the Swiftly name, the logo, the app icons and the looks; they stay protected ([TRADEMARKS.md](TRADEMARKS.md)). The code, including the components and tokens, stays under the Mozilla Public License 2.0. The typeface and the icons keep their own licenses.

The bundled libraries keep their own licenses, see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

The pictures show films by the [Blender Foundation](https://studio.blender.org/films/), released under Creative Commons Attribution.

Jellyfin, Plex and Emby are trademarks of their respective owners. Swiftly Engine is an independent project and is not
affiliated with, endorsed by or sponsored by them.
