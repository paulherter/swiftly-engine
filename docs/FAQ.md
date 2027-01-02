# Frequently asked questions

## Is it ready to use?

It is a beta. The server runs daily on real libraries, but expect rough edges and read [Limitations](LIMITATIONS.md) first.
Back up `/config` before you update; the server also backs itself up every night.

## How do I connect Swiftly Player?

With the address of the server, your name and your password: [Connect Swiftly Player](CONNECT-SWIFTLY-PLAYER.md). That page also says
which devices are checked; so far that is the iPhone simulator, and the Linux app against a test server.

## Do my Jellyfin apps work?

To watch, use Swiftly Player 1.2.0 or newer on iPhone, iPad, Apple TV, Mac and Android ([which devices are checked](CONNECT-SWIFTLY-PLAYER.md)); on Android, Findroid and Streamyfin
work too. For music there are Finamp and Feishin, and Kodi with JellyCon plays films. The official Jellyfin app for Android does not work: it
loads Jellyfin's own web interface, which Swiftly does not serve. The Jellyfin app on Samsung and LG TVs does not work yet.

Jellyfin apps connect with the server address, a name and a password, or Quick Connect. For Infuse, Swiftfin and Symfonium
only the requests were checked in tests. The table in [Switching from Jellyfin](SWITCH-FROM-JELLYFIN.md#5-apps) says what to expect. If an app shows an error, open a "Client compatibility" issue with the app
name, its version and the log lines.

Apps whose video player cannot send a sign-in header (Findroid, Finamp) open the media address without a token. The engine allows this only for the title that the same device address just asked about with a signed-in request, for 6 hours; see [Security](../SECURITY.md).

## Can it run next to Jellyfin?

Yes. Use another port for one of them (`8097:8096`) and turn off discovery on one (`SWIFTLY_DISCOVERY=false`), because both
answer on UDP 7359.

## Does the server convert video?

Yes, when it is switched on and a device or browser cannot play a file as it is, and only as much as it needs: often it is enough to pack the file
differently or to convert only the sound, which costs next to nothing. A new server switches the
conversion of pictures on by itself once its graphics chip passed the test. A new server without one, and a server that was
running before, keep it off until an admin switches it on in Settings > Transcoding. While it is off, the app is told why such a
film does not play.

## Does it need a graphics chip?

No. Intel Quick Sync, AMD VAAPI and NVIDIA (not yet tested on real hardware) speed up conversion, scrub previews and
smaller copies. Without one the processor does the work, slower. Setup per chip and how to check it: [HARDWARE.md](HARDWARE.md).

## Which formats play?

Direct Play for what the client can decode, remux and HLS transcoding for the rest, with H.264, HEVC, AV1 and VP9 where the
graphics chip supports them. HDR10 and HLG are tone mapped for screens that cannot show HDR. Dolby Vision profile 5 is
refused with a clear message; profile 8 plays through its HDR10 layer.

## Where do titles, plots and pictures come from?

From your files first (NFO files, local artwork, embedded tags), then from TMDB. The published image brings a TMDB key; a build from
source needs one of yours. See [What the server connects to](../README.md#what-the-server-connects-to). Without a key everything local still works.

Artist pictures and short artist texts come from Wikimedia Commons (picture, with its author and licence) and Wikipedia (text, CC BY-SA 4.0, in your metadata language, else English), found through MusicBrainz; no key, and only for artists that have no picture or text of their own. The credit is kept and shown with the artist.

## How do I get a TMDB key?

Release builds already bring a TMDB key, so nothing is needed. If you prefer your own, create a free account at themoviedb.org and request an API read token. Enter it on the settings page, or set it as `SWIFTLY_TMDB_KEY` (or put it in a file and set
`SWIFTLY_TMDB_KEY_FILE`, better for Docker secrets) before the first start: the server copies it into its settings once and ignores the variable afterwards. The key is never written to logs.

## How do I get the German public broadcasters without clicking?

Channel packs are hidden in this beta. Bring them back first (see "Where are the extras?"), then switch
on "Öffentlich-rechtliche Sender" under Settings > Live TV. Without a login (a test instance, a
provisioned install) set `SWIFTLY_LIVETV_PRESETS=oeffentlich-rechtlich` (a comma list of list ids). The lists are
switched on at every start if they are not on yet; the variable never switches one off.

## How do I connect Radarr and Sonarr?

Settings > Requests > Radarr, Sonarr and Lidarr > Add. Swiftly asks for:

- **Address**: as Swiftly reaches it, for example `http://192.168.1.10:7878` for Radarr and `http://192.168.1.10:8989` for Sonarr. Not
  `localhost`: inside a container that is the container itself. In the same Compose file the service name works too (`http://radarr:7878`).
- **API key**: in Radarr or Sonarr under Settings > General.

The page says at once whether the connection works. Choose the quality profile and the folder there, or leave the defaults. The folder Radarr or Sonarr saves
to has to be one that Swiftly reads under `/media`, otherwise a finished title never shows up. Others see Requests in the menu as soon as a service is connected;
what they ask for waits for you in Settings > Overview, until you allow it or switch on automatic approval.

## How do I connect Lidarr, and who may request music?

You need a music library first (Settings > Libraries). Then: Settings > Requests > Radarr, Sonarr and Lidarr > Add, and choose Lidarr. Address and API key
work as for Radarr; the usual address is `http://192.168.1.10:8686`. The folder Lidarr saves to has to be one that your music library in Swiftly reads.
From then on Music has "Requests" in its menu. There is one Lidarr, and it works beside Swiftly Wish and beside a Seerr.

- **What can be requested**: artists and whole albums. Lidarr does not fetch single songs. In an app that lets you ask for one, the request ends
  at once and says that only whole albums come.
- **The search needs MusicBrainz**: artists and albums to request are looked up there, without an account or a key. While MusicBrainz is not
  reachable or turns requests away, the search finds nothing; try again a little later. Your own music plays on either way.
- **Who may**: whoever may request films or series may request music too, and it waits for an administrator. Nobody gets approval without waiting,
  or the right to decide, by itself. Both are under Settings > People > the person > Requests.
- **Limit**: none until you set one under Settings > Requests > Limits and rights.
- **Off again**: the switch "Request music" on the page of Lidarr, or remove Lidarr there. What Lidarr already has stays. With "Requests through" on "Off"
  music can not be requested either.

## Can I use several Radarr and Sonarr, 4K and anime?

Yes. Add each one under Settings > Requests and open it for its settings:

- **Default for new requests**: the one that gets them. When you approve a request, "Approve with …" lets you choose another one.
- **For 4K requests**: this one gets only requests in 4K. People need the right "Requests in 4K" (Settings > People > the person > Requests) and
  then see the switch "In 4K" when they ask for a title.
- **For anime** (Sonarr only): quality profile, folder and tags of their own. A series counts as anime when TMDB says so, or when it is a Japanese
  animation.

With a normal one and one for 4K, HD and 4K are two versions: a film that is only here in 4K says "only here in 4K" and can still be asked for in HD.
Without one for 4K, a 4K file counts as the normal version too.

## What does somebody with an age limit see of the requests?

Only their own requests, and only titles within the limit. Older requests, titles on the watchlist and notices above it are hidden, not
deleted: they are back when the limit goes. A title without a known age rating is hidden too, unless you allow unrated titles for that person
(Settings > People > the person > Parental controls > Hide when unrated). People who manage requests see all of them.

## In which language are the titles to request?

In the language for titles and descriptions chosen in the first-run setup or taken over from the old server. The language of a single
library (Settings > Libraries > the library > Language) holds for the titles in it, not for requests. This beta has no page to change the
language of the server later; an administrator can do it over the API: `PUT /swiftly/v1/setup/metadata` with `{"language": "de-DE", "country": "DE"}`.

## How do I add Live TV?

Settings > Live TV > Add channels, with the address of an M3U channel list (for an HDHomeRun or an antenna see [Live TV: tuners](LIVETV-TUNERS.md)). Then
Add a guide, with the address of an XMLTV file, for the programme. The channels appear under Live TV in the menu.

## A channel breaks off, or is gone from the list. What then?

In the browser the page says "The channel is not responding right now." and tries again by itself, ten times within about six minutes, then it
stops. It closes a stream before it opens the next one, because many providers allow only one.

A channel that is missing from its list is not shown. When it comes back within 30 days, it is the same channel and still a favourite. When you
remove the channel list in the settings, its favourites are gone for good.

## Where is Music in the browser?

With a music library that you may open, the switch at the top changes between films and music. Without one there is no music to
see. Jellyfin and OpenSubsonic music apps play the same library (see the next answer).

Artists and albums you do not have can be requested once a Lidarr is connected
([how](#how-do-i-connect-lidarr-and-who-may-request-music)). Soulseek, Usenet for music and music import are in the program, but switched off as a
whole. `SWIFTLY_MUSIC=true` under `environment` in the Compose file switches them on at the next start, under Settings > Add music. They are not part
of this beta, so leave it off unless you only want to look at them.

The server measures at night how loud your songs without a ReplayGain tag are, so that apps can play every album equally loud. It pauses
while somebody watches or listens. `PATCH /swiftly/v1/admin/music-loudness` with `{"enabled": false}` switches it off ([API](API.md)).

It also listens to three short pieces of every song, so that a radio and "similar" find music that sounds alike. That happens on your server
only, at the same quiet times. `PATCH /swiftly/v1/admin/music-sound` with `{"enabled": false}` switches it off.

## Which music apps work, and how do I sign in?

Any app that speaks OpenSubsonic (Subsonic, Navidrome) or the Jellyfin API. No plugin and no second account:

| In the app | What to enter |
|---|---|
| Kind of server | OpenSubsonic or Subsonic, or Jellyfin. If the app offers only Navidrome, look for Subsonic: Navidrome's own API is not there |
| Address | The address of your server as in the browser, for example `http://192.168.1.10:8096`, without `/rest` |
| User and password | The same name and password as in the browser |

| App | Kind of server | Checked |
|---|---|---|
| Feishin | OpenSubsonic or Jellyfin | Run with both: signed in, browsed a library of 6,000 songs, played |
| Finamp | Jellyfin | Run |
| Symfonium | OpenSubsonic or Jellyfin | Its calls are checked, the app was not run |
| Substreamer, Amperfy, DSub, Tempo | OpenSubsonic | Their calls are checked, the apps were not run |
| Jellify | Jellyfin | Its calls are checked, the app was not run |

If the app says the password is wrong although it is right, sign in once in the browser and try again: somebody who came over in a
move or has not signed in since an update has to do that once, because most OpenSubsonic apps send only a check value made from the
password. A password for one app only (an app password) works as well;
for now it is made through the [API](API.md#opensubsonic-music-apps-under-rest).

For these apps the server keeps everybody's password encrypted. An administrator can switch that off under Settings > Connections:
the saved passwords are deleted, and apps that send only the check value then work with an app password only.

## How do I link Last.fm, ListenBrainz or Simkl?

Settings > Account > Linked accounts. ListenBrainz takes the token from your profile there. Last.fm and Simkl need a key that the
administrator enters once in the same place: for Last.fm the API key and secret from last.fm/api/account/create, for Simkl the client ID
of an app from simkl.com/settings/developer (type "TV, devices & command line"). Music goes to Last.fm and ListenBrainz, films and series
to Simkl. Simkl first shows how many titles are new on each side and changes nothing until you agree; it never unmarks anything.

## Where are the extras?

The beta hides what most people do not need, so there are fewer switches that can go wrong:
channel packs, request override rules and the automatic request, incoming webhooks and
scheduled calls, and fixed limits for video conversion. Their code is still there. A server that already used one of them keeps it.
Request rules that came over in a move from Seerr work at once, but their page shows up only with the switch.
To bring all of them back, an administrator switches on Settings > System > Hidden features
(they then show up in the settings). Switching it off hides them again; what is already
switched on keeps running.

Deleting a request together with its files is not among them: it is locked in this version. Deleting a film or series does not need the
switch ([more](#how-do-i-delete-a-film)).

Webhooks that the server sends are not hidden: Settings > Connections > Webhooks. Music requests are not among the extras and do not
come back with the switch.

## I signed in with LDAP or single sign-on. What now?

Both are removed. Your account and everything in it stay; it only needs a password of its own. An administrator sets
one (or sends an invite link), or you set it yourself on a device that is still signed in. If nobody can sign in any
more, use the command below.

## I forgot the admin password.

Stop the server (`docker compose stop`), run `docker compose run --rm swiftly-engine admin reset-password <user>`, then `docker compose up -d`. See the
[README](../README.md#backups-recovery-and-support). A second administrator is made in Settings > People > the person. A second person (or a test administrator) can also be made with the server stopped, with
`admin add-user <name> [--admin] --stdin`.

## How do I delete a film?

As an administrator, open it in the web interface, choose "More" and then "Delete". For a series you tick the seasons; a normal and a 4K version can
be ticked one by one. Radarr or Sonarr deletes the files and stops looking for them, a running download is cancelled and the requests go too.
It cannot be undone.

Before anything goes, the window lists what goes along with the videos, subtitles and pictures for example. A file that is not surely part of what you
delete has to be ticked by you first; until then the button stays grey. In rare cases a subtitle, picture or info file of another season or film goes
along without being listed; the server names it afterwards ([more](LIMITATIONS.md#known-gaps)). No video was ever seen to go that way.

The entry is there only when a connected Radarr or Sonarr has the title. When the server is not sure which file belongs to it, it deletes nothing and
says why. Without Radarr and Sonarr, delete the files in their folder; the title leaves Swiftly after the next scan. Jellyfin apps cannot delete files
here: the server refuses, says so and deletes nothing, whatever rights the person has. Your own playlists can be deleted.

## What happens to titles whose files are gone?

They are hidden, not deleted: when the files come back, the titles return with their watch state, their places in collections and your edits. An
administrator sees them in Settings > Libraries > the library > "3 missing titles" (German: "3 fehlende Titel") and can choose "Remove from library"
there. That removes all entries in the list, with their places in collections and your edits; no file is deleted, and watch state stays. With
`SWIFTLY_PURGE_MISSING=true` the nightly maintenance removes entries whose files are gone for 30 days, but only in libraries that were read completely
and without errors since the server started.

A library whose folder is empty counts as a disk that is away, also when you emptied it on purpose: the warning stays and its entries can not be
removed until a title is in the folder again. The same goes for a music library that had other music and now holds only the folder "Swiftly Import".

## A disk or a network drive is away. What happens?

While a library folder can not be reached or is empty, nothing in it is hidden or removed: its titles stay in the lists and play again when the
disk is back. Settings > System then shows "Media folder: The media folder cannot be reached."

A disk that is mounted somewhere below the library folder looks like deleted files to the server. Its titles are hidden then. When at least
20 titles and more than a quarter of a library go in one scan, Settings > System says "Many titles have disappeared. Is the drive connected?" and leads to
the list. Connect the disk and choose "Scan again" for the library; do not remove the entries.

A network drive that hangs, so that it neither answers nor fails, holds up its own files. Films on other disks still start. This was
checked with stand-ins in tests, not with a real network drive that hangs.

## Where is my data?

In `/config`: one SQLite database, pictures and subtitles people added, the nightly backups and the settings. Nothing else holds state. A folder mounted at `/backups` gets a copy of every backup. Nothing is sent to us; the
server has no account system and no telemetry.

## Does it update itself?

No. It looks once a day for a newer version and tells the administrators (`SWIFTLY_UPDATE_CHECK=false` switches this off).
You pull the new image yourself, see [Updating](../README.md#updating). The server never gets access to Docker for this. The
database is migrated on start, after a checked backup; an older server refuses to open a database from a newer version.

## Can I use it outside my home?

Yes. Never open port 8096 to the internet: let the server get a certificate for your domain and open its HTTPS port, put Caddy or another
reverse proxy with HTTPS in front, or use a VPN. [Own domain and HTTPS](OWN-DOMAIN.md) shows both ways step by step.

**The setup.** [caddy.yml](compose/caddy.yml) is a complete Compose file for Docker on Linux: the server and Caddy, both on the network of
the host. There the real address of every visitor arrives, and nothing else has to be set. With `ports:` instead of `network_mode: host`
(`plain.yml`) Docker on Linux keeps the address of visitors by IPv4 too. Docker Desktop (Windows, Mac), rootless Docker and rootless Podman
replace it with an address of their own: the server can not tell home and outside apart there, so use them at home only.

**Another proxy.** It has to do two things.

1. It sends `X-Forwarded-For` (or `Forwarded`), the only sure way the server learns who is asking. Caddy and Traefik do it on their own. nginx
   needs a line next to `proxy_pass`:

   ```nginx
   proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
   ```

2. The server trusts it. A proxy on the same machine that calls `127.0.0.1` is trusted already, when the server is on the network of the
   host too. Every other one shows up in Settings > Connections > Remote access with its address: press "Trust". Or write it into the file
   `engine.toml` in the config folder and restart: `trusted_proxies = ["192.168.1.10"]`. List the proxy only, not your whole home network.
   Without this everybody behind the proxy counts as outside, at home too.

**Check it** after the setup, signed out. First at home: open `http://192.168.1.30:8096/Users/Public` in a browser, with the address of your
server. It must show names of accounts. With `[]` the check from outside proves nothing, because that is also the answer when every account
is hidden: show one in the sign-in list until you are done. Then from outside (the phone's mobile data, not your Wi-Fi): open your own
address in a browser, the sign-in page must not show any accounts. At last ask without a browser, with your own name in place of
`tv.example.org`:

```bash
for v in -4 -6; do
  curl $v https://tv.example.org/Users/Public
  curl $v -H "Host: nas" https://tv.example.org/Users/Public
  curl $v -H "X-Forwarded-For: 192.168.1.5" https://tv.example.org/Users/Public
  curl $v -H "Forwarded: for=192.168.1.5" https://tv.example.org/Users/Public
  curl $v -m 10 -H "Host: nas" http://tv.example.org:8096/Users/Public
done
```

`-4` asks by IPv4 and `-6` by IPv6; "could not resolve host" or no connection is fine for one your address does not have. The first four must
answer `[]`; for the made-up name (`Host: nas`) nothing or an error is good as well. The last one goes to the port of the server itself and
must not connect at all. When all of that is so by IPv4 and by IPv6, home and outside are told apart. If names of accounts appear anywhere,
close the way in from the internet until the setup is right.

**When the server can not tell.** In some setups no address says where a visitor is, for example in Kubernetes, or when another container
calls the server. Then nobody counts as surely at home: the sign-in page shows no accounts, and a PIN or an account without a password is
refused with a sentence that says so. The same holds for devices that are signed in to an account without a password already. A password
works as always. When people missed something because of it, Settings, System says "Home and outside cannot be told apart". Two ways out:
change the setup as above, or give those accounts a password. The same page names a proxy that is not listed or does not send the header or
stands in too wide a range of `trusted_proxies`, with its address. These entries go by themselves; the one about home and outside can take
up to a week after you changed the setup, and goes at once when every account has a password.

An administrator always needs a password, at home too. Who has none yet and is still signed in sets it in the settings; otherwise, and
wherever the server can not tell that this is at home, use [`admin reset-password`](../README.md#backups-recovery-and-support).

At home, use the server's own address or a home name (`http://192.168.1.30:8096`, `http://nas.local:8096`). A name of the internet
(`http://tv.example.org:8096`) counts as from outside unless a trusted proxy says who is asking. So does a home network with public IPv6
addresses: use the IPv4 address there. Sign-in is rate limited, and some features (a PIN for sign-in) work only on the home network.

## Why is it free?

It is a community project under the Mozilla Public License 2.0, with no paid tier and no plugin store. Contributions are
welcome, see [CONTRIBUTING.md](../CONTRIBUTING.md).

## Trademarks

Jellyfin, Plex and Emby are trademarks of their respective owners. Swiftly Engine is an independent project and is not
affiliated with, endorsed by or sponsored by any of them. Their names are used only to say what the engine works with.
