# Limitations

What does not work yet, what works in part, and what is fixed. This page is part of the beta: it is meant to be read before you
move a library over.

## Scorecard

Compared with the problems people most often report with other self-hosted media servers.

| Area | Status | Where we stand |
|---|---|---|
| Moving from Jellyfin | Fixed | Jellyfin 10.11 and 12.x (tested against 10.11.0 and 12.4.0). People, history, favourites, ratings, collections and playlists come over from a database copy or the API; a second run brings only what is new there |
| Moving from Emby and Plex | Fixed | Same import through the API (Emby, Plex) or a database copy (Plex), including music playlists, avatars, age limits and library access. Tested against lab servers, never with the real plex.tv. The web interface reads both by address; the Plex database copy goes through the API. Plex friends come without a picture and without a library (their limits live at plex.tv, see Import) |
| Fast start of big files | Fixed | The first playlist no longer waits for a scan of the whole file |
| Library scan speed | Fixed | Titles are searchable within seconds; the scan is benchmarked on a 10,000 title test library |
| Keeping watched marks when files are renamed or moved | Fixed | Items keep their identity; covered by a rename and replace test |
| Crashes taking the server down | Fixed | A fault in one request or job answers 500 and is logged; `docker stop` ends cleanly |
| Lost databases | Fixed | Nightly checked backups, automatic restore of the newest good one, `backup` command |
| Forgotten admin password | Fixed | `admin reset-password` |
| Subtitles | Fixed | SRT, VTT, ASS and embedded text tracks play as WebVTT; OpenSubtitles search and download built in (off without a key). Bitmap tracks (PGS, VobSub, DVB) are offered and burned into the picture when the app cannot draw them; that needs a conversion, so with conversion off the plan says so instead of dropping the track |
| HDR on screens without HDR | Partly | HDR10 and HLG tone mapped, checked with test clips and not with a real HDR10 film; Dolby Vision profile 5 is refused; no HDR passthrough |
| Slow connections | Partly | Optimized 1080p and 720p copies and a bandwidth ladder are built. Proven for the web player on a shaped lab line: start under 3 s at 5 Mbit, 30 minutes at 3 Mbit without a stop, a drop from 20 to 3 Mbit stepped down within about 2 s. Not yet measured with Swiftly Player and other clients |
| Hardware conversion | Partly | Intel Quick Sync is tested. AMD VAAPI is tested only by argument checks, NVIDIA not on real hardware |
| Jellyfin client compatibility | Partly | To watch, use Swiftly Player 1.2.0 or newer on iPhone, iPad, Apple TV, Mac and Android ([which devices are checked](CONNECT-SWIFTLY-PLAYER.md)); on Android, Findroid and Streamyfin work too. For music there are Finamp and Feishin, and Kodi with JellyCon plays films. The official Jellyfin app for Android does not work: it loads Jellyfin's own web interface, which Swiftly does not serve. The Jellyfin app on Samsung and LG TVs does not work yet. The Jellyfin apps named as working were run against a real server and played (a music track in Kodi did not start, cause not found). Answered by route replay only, not yet run: Infuse, Swiftfin and Symfonium. Players that send no token with the stream address (Kodi with JellyCon, ExoPlayer apps) play only after a signed-in request for that title from the same address (6 hours); unlike Jellyfin the stream routes are never open to anyone, so no age limits are skipped |
| Music | Partly | Artists, albums, tracks, playlists, genres, lyrics from `.lrc`/`.elrc`/`.txt` or embedded in the file (ID3 USLT/SYLT, Vorbis/FLAC, MP4) through one parser, with `HasLyrics` on every Audio item (scan flag), the artist tag of each track, embedded cover art (a track's picture; an album without folder art shows the one of its first track) and conversion to MP3, AAC or Opus work for Jellyfin music apps. The web interface has its own music pages for everybody who can see a music library. A seek in the middle of a converted track over HLS works, also two jumps within a second. Feishin was run over OpenSubsonic and over the Jellyfin API; the calls of Symfonium, Substreamer, Amperfy, DSub, Tempo and Jellify are checked with a script, the apps were not run ([how to sign in](FAQ.md#which-music-apps-work-and-how-do-i-sign-in)). Albums play equally loud in apps that use the ReplayGain value: from the tags, else measured by the server at night (a big library takes many nights; the switch for it is only in the API). Not there yet: the search on the server finds neither somebody who is only named on a song nor "Gerausch" for "Geräusch"; playlists have no picture, and over the Jellyfin API no length. |
| Live TV | Fixed | M3U and XMLTV (also `.xml.gz`) sources with channel logos; channel list, guide and playback as a straight copy for Jellyfin apps. HDHomeRun network tuners (found in the network or typed in) need no playlist, but were never tried with a real device; DVB hardware through tvheadend as an M3U and XMLTV source (docs/LIVETV-TUNERS.md). Favourite channels and channel groups. Recording is not offered: Live TV is for watching. |
| Requests | Fixed | Built-in requests with Radarr and Sonarr, or a connected Seerr: tested end to end against a real Seerr 3.5.2 with real Radarr and Sonarr (sign-in, request, approve, available, age limits, a silent Seerr named in the error). Artists and whole albums through a connected Lidarr: tested end to end against a real Lidarr 3.1.6 |
| Plugins | Partly | Own plugins, small and closed in: they hear events, talk to the addresses they name and may do a few checked things ([plugins.md](plugins.md)). No Jellyfin plugins and no plugin catalogue; the most-used ones are built in. Other doors: webhooks out (JSON with user, item type, provider ids and play progress; Settings > Connections > Webhooks) and API keys for the REST API. Built, but hidden in this beta: webhooks in (an admin-made token address that starts a scan or reads one title again) and a scheduled outbound call (hourly or daily). See `docs/API.md` "Webhooks and events" |

## Not checked yet

Nobody has run these against a real device, service or system. They may work; we do not promise it.

- **Swiftly Player** on a real iPhone, iPad, Mac, Apple TV, Android, Android TV and Windows. Run so far: the iPhone app in the simulator, and
  the Linux app against a test server (sign in, play, Live TV over HLS, requests, watched marks; nothing else of it). See
  [Connect Swiftly Player](CONNECT-SWIFTLY-PLAYER.md).
- **NVIDIA and AMD** graphics. Only Intel Quick Sync ran on real hardware.
- **ARM** computers (arm64): the image is built and started in tests, never run on a real one.
- **Docker Desktop** on Windows and macOS.
- **Unraid, TrueNAS, UGREEN's own Docker app, Portainer, CasaOS and Umbrel**: the files are written, not tried there.
- A real **network drive** (NFS, SMB) that hangs or goes away while the server runs. The tests use stand-ins.
- **HDHomeRun** tuners, a real **HDR10** film, and Plex home users read from the real **plex.tv**.

## Updates

In this beta an update is a new image that you pull. The server tells administrators about a new version but does not install it; a button for
that comes later. How to update and go back: [README](../README.md#updating).

## Hidden in the beta

Channel packs (watching Live TV stays), request override rules, the automatic request, incoming
webhooks and scheduled calls are off and hidden: no page in the settings, and their routes answer 404. The fixed limits for video conversion
are hidden too; the server sets them by the hardware. All of them come back with Settings > System > Hidden features
(see the [FAQ](FAQ.md#where-are-the-extras)). An install
that already used one keeps it. The rows above that name one of them describe the code, not what the beta shows.

Soulseek, Usenet for music and music import are not part of this beta, and that switch does not bring them back. They are off as a whole; a start with
`SWIFTLY_MUSIC=true` switches them on, under Settings > Add music. A music library of your own, the music pages of the browser, the apps that play it
and music requests through Lidarr do not need any of that.

## Known gaps

- Music requests bring artists and whole albums, never single songs, and only through one Lidarr. They do not say when Lidarr searched and found nothing: the request then stays at "being fetched". The search asks MusicBrainz, so it pauses while MusicBrainz turns requests away. An album is recognised by the files Lidarr names; a requested artist whose files carry no MusicBrainz ids shows as there once MusicBrainz has answered.
- Charts that stay by themselves (`GET`/`PUT /swiftly/v1/admin/music-charts`): only songs with a single or an EP, at most ten a day and ten on their way, none while the folder of Lidarr has less than 20 GB free. The quality profile counts for artists that are new in Lidarr; the others keep theirs.
- No books, audiobooks or photos: Swiftly Engine is made for films, series, Live TV and music.

**Libraries**

- A disk that is mounted below the library folder and goes away looks like deleted files: its titles are hidden until it is back. The server warns when many vanish at once and deletes nothing by itself ([more](FAQ.md#a-disk-or-a-network-drive-is-away-what-happens)).
- An administrator can delete a film or series in the web interface only when a connected Radarr or Sonarr has it; without them, delete the files in their folder. Jellyfin apps cannot delete files ([more](FAQ.md#how-do-i-delete-a-film)).
- Deleting a title was tried with a real Radarr and Sonarr on one Linux computer. Network drives (NFS, SMB), Synology and Unraid were tested in code only, never on a real device.
- Deleting a title: when the same Radarr or Sonarr is connected twice (once as normal, once as 4K), both name the same file, and a title in it can not be deleted; the window says so. Connect it once, or delete the title there.
- Deleting a title: when two files in your library have the same file and folder name and exactly the same size (the same copy in the normal and in the 4K folder, for example), they can not be told apart and neither can be deleted; the window says so. A normal and a 4K version with the same name but different sizes are no problem.
- Deleting a title: when Radarr or Sonarr works in a complete mirror of your library on the same disk, with the times of the files kept, and the server can not see that mirror, the two can not be told apart. Radarr or Sonarr then deletes the copy in the mirror. The file of your library stays, and the server says that it is still there.
- Deleting a title: when the folder of Radarr or Sonarr and the one of your library are two folders with hard links to the same files, and the server can see both, only the name in the folder of Radarr or Sonarr is deleted. The file of your library stays, and the server says that it is still there.
- Deleting a title: when a network drive tells the server another size of the disk than Radarr or Sonarr sees (a size limit for the share, for example), the two folders count as two disks and nothing can be deleted. Delete the title in Radarr or Sonarr then.
- Deleting a title: Radarr and Sonarr delete what lies beside a video along with it, and one file of it can not be kept. The window lists all of it before, except for the cases with Sonarr and Radarr named further down; a file
  that is not surely of this video has to be ticked, also a harmless one like `RARBG.txt`. Whoever wants to keep one puts it elsewhere first.
- Deleting a title: with folders such as "Season 02", Sonarr takes files like `season.nfo` along when another season is deleted. The window names them.
- Deleting a title: a video in the own folder of a film, or one in a show whose name says no season, keeps the delete from being called done, even when it is
  something else. The answer names it.
- Deleting a title: a video Radarr or Sonarr do not know as one (`.f4v`, `.m2t`), what may be one (`.rar`, `.part`, `.h265`, an unknown file from 100 MB on) or a link to another folder beside it stops the delete.
- Deleting a title: a subtitle, picture or info file of another season can go along without being in the window before. Sonarr remembers which video it once put such a
  file with. When TheTVDB changes the running numbers of a show and later changes them back, that memory can be wrong, and Sonarr does not tell the server. This was seen with
  a real Sonarr whose numbers were changed by hand, for files with both the season and a running number in the name. The same can happen when the numbers change in the moments a delete is running; that was only
  tried with a stand-in for Sonarr, never with a real one. In both cases the videos of the other season stayed, and the answer named every such file afterwards.
- Deleting a title: the same goes for a film when Radarr has a subtitle of it on record under another film, and the subtitle lies in a folder Radarr itself does not look
  into. It goes along without being in the window, and the answer names it afterwards. That record was written by hand for a test with a real Radarr; no way is known in which
  it comes up by itself.
- Deleting a title: some of the listed files may stay behind, because Radarr or Sonarr do not know them. The window names them then.
- A folder you emptied on purpose counts as a disk that is away: its entries can not be removed until a title is in it again.
- When the server had to put a backup in the place of a damaged database, Settings > System says so until the next start.

**Requests**

- Age ratings of titles outside the library come from TMDB. Until the server has read one, the title is hidden from people whose limit hides unrated titles.
- A second move from Seerr does not change requests that came over before: one that was declined in Seerr since then still waits here.
- The rules of a move from Seerr work, but their page is one of the hidden features.
- The language of the titles to request can be changed after the setup only over the API.

**Playback**

- Dolby Vision profile 5 is refused. HEVC output only on request. Burned-in subtitles need a video conversion: a bitmap track the app cannot draw (PGS, VobSub, DVB), a text track the app cannot show, or any embedded text track the app asks to burn in. With conversion off (or without ffmpeg) the plan answers `needs_transcode` with a text and the video plays without the track. Subtitle files next to the video cannot be burned in. Real-run proof is a generated VobSub track on software and VAAPI encodes; PGS and DVB share the same overlay path but were not run on a real disc rip.
- The chosen quality is a limit for the whole stream, picture and sound. The picture gets smaller with it: 4K stays 4K only from about 25 Mbit/s, from about 5 Mbit/s it is at most 1080p, from about 2 Mbit/s 720p, below that 480p. A film with a lot of movement can go over the limit for a few seconds; over the film it stays below.
- A film whose bit rate nobody can tell (no value in the file, no length) counts as heavy as films of its size usually are at most: 20 Mbit/s for 1080p, 60 for 4K. With a limit below that it is converted, although it may be lighter.
- HDR on a card without a way of its own for HDR (AMD): the processor reads the film and turns the colours into SDR, the card only packs the picture. A 4K HDR film then needs clearly more of the processor than on an Intel chip.
- A single film of more than about 12 hours cannot be converted: the list of its cuts is longer than Linux lets a program be told.
- A graphics card that stops answering in the middle of a film (the driver hangs, ffmpeg neither ends nor writes) is not left for the processor by itself: the film stops with an error. A card that refuses with an error is.
- When the server is ended the hard way while it checks a graphics card (power cut, out of memory), a healthy card stays off as well, because nobody can tell it from a crash of the driver. "Check again" on the page Transcoding brings it back; the button is there while video conversion is on.
- A client that sends only a bearer token cannot use the original level of a bandwidth ladder; the web interface is not affected.

**Jellyfin compatibility**

- Remote control of other sessions (sending a message, playing or sending a command to another device) is answered, see `docs/API.md` "Remote control". Plugin routes of other servers are not answered.
- Suggestions are a daily mix of unfinished titles (no per-user taste model); upcoming episodes are the episodes already in the library that premiere from yesterday on (no list of unaired episodes from a provider).
- Sharing playlists is answered as "private".
- Some lists differ from Jellyfin on purpose. Joined series genres of TMDB ("Action & Adventure") are the single genres films have. Only an administrator sees the other accounts in `/Users`. A title keeps up to 30 of its cast, 15 producers and 15 writers (Jellyfin: 15 of the cast and 15 of the crew), so `/Persons` is longer. `MediaTypes=Audio` gives songs and no playlists, `IsFolder=false` gives no collections or playlists. `NameStartsWithOrGreater` compares whole names without regard to capitals. Films less than a millisecond apart in running time are sorted by name.
- Films inside a collection stand as that collection in a list of everything, as in Jellyfin; collections made automatically from TMDB do not hide their films. The total and the pages count what is shown (Jellyfin counts and pages the films before it folds them).
- Jellyfin apps get `CanDownload: true` for a movie, episode or track when the person has the download right (`EnableContentDownloading`, the same rule as `/Items/{id}/Download`), never for folders; the web interface has no download button by design.

**User rights**

- Enforced like Jellyfin: remote access (also for tokens issued earlier), allowed devices (administrators exempt), session limit (a device seen in the last 30 minutes counts; a new device is refused with 403), lockout after wrong passwords, access schedules, and blocked and allowed tags (own, season and series tags).
- Deviations: the lockout lasts 15 minutes and is kept in memory (Jellyfin disables the account until an administrator enables it), so an administrator cannot lock themselves out for good. An administrator account is never locked on the whole account, only per (account, address); an administrator can end any lock with `POST /admin/users/{id}/unlock`. Schedules use `server.time_zone` (default `Europe/Berlin`); known are UTC, fixed offsets (`UTC+2`) and European zones with the EU summer-time rule, any other name counts as Berlin. Tags are read from the library's `tag` values; the scanner fills them only where an NFO or the metadata editor wrote them.
- Access schedules hold for everything, as in Jellyfin: outside the hours a signed-in client gets 403 on every request but who is signed in, the stop report and sign-out. Stricter than Jellyfin: open sockets, conversions and running films, songs and channels end within a minute too. Administrators may use the server at any hour (their sign-in and playback keep to their hours); API keys have none.
- Who is at home is decided by the network address, for each request by itself. A reverse proxy that sends neither `X-Forwarded-For` nor `Forwarded` is noticed only by signs in the request: another container in the server's own container network, a browser on HTTPS, a name of the internet as the address, HTTP/1.0 or another header proxies add. So a browser can count as outside and an app on the same way as at home. The server does not remember such a proxy: its address may stand for a whole home (a second router, a VPN).
- The real address has to arrive. Where it is replaced on the way (Docker Desktop, rootless Docker, rootless Podman, a tunnel or port forward that hides it, IPv6 visitors of a container network without IPv6), and with a proxy elsewhere that sends no header, home and outside can not be told apart. The setup that works and a check are in [the FAQ](FAQ.md#can-i-use-it-outside-my-home).
- A device at home that comes with a public IPv6 address counts as outside. Use the server's IPv4 address at home.
- Neighbour containers count as outside only in a container network the server is sure of (Docker or Podman, bridge). With macvlan and ipvlan the neighbours are real devices, and the rule is not needed. Without a container and with the host's network the server sees the bridges of the containers on its machine: whoever comes from one, directly or named by a proxy, is not surely at home. A bridge with a network card in it, or with the router behind it, is the home network; one of virtual machines only counts like one of containers. Where the server can not tell, nobody counts as surely at home: from every private address in Kubernetes or without an answer from the system, from the addresses of one container network when only that one is unclear, and when a trusted proxy names a container gateway, an address out of `172.16.0.0/12` or `10.88.0.0/15` (there Docker and Podman make their networks) or only other proxies. A home network among these addresses stays home when the server has a network card in it or its router is there, except for addresses that end in `.1`; a second home network behind the router is not known to the server. A range in `trusted_proxies` that holds the home network makes everybody there one of these proxies. Then there is no account list, no PIN and no account without a password, also for devices signed in to one already; a password works as at home, and wrong ones are counted as at home too: they are slowed down, but never lock the account. A proxy may stand in a container network the server neither is part of nor sees the bridge of. When it names a container from there with an address in `192.168.0.0/16`, elsewhere in `10.0.0.0/8` or by IPv6, nothing tells it from a device at home: give such a network a range out of `172.16.0.0/12`, or add the address of that container to `trusted_proxies`. The same doubt holds for calls from the server's own machine through a second container network whose gateway the server can only guess. Other containers that call the server directly count as remote where the rule holds, so an account without remote access can not be used from them. In a Docker Swarm with a port published through the routing mesh, everybody may count as remote; publish the port in host mode there.
- Remote bitrate limit: applies to clients outside the LAN in the play decision (own limit, else the server default).

**Import**

- Music playlists (Plex, Emby, Jellyfin API) come over when their tracks are found again by file path, then by title and album. Tracks that are not found are counted in the report.
- Plex keeps avatars, age limits and library sharing at plex.tv, not on the server. The import does not ask plex.tv, so it does not know them: everybody but the owner starts without a library, and the import says so for each of them; give them their libraries and limits in Settings > People.
- Emby's age limit is a score from 1 to 10 and Jellyfin's was one up to 10.8; both are read as the rating they stand for there (measured on Emby 4.8 and the current one, and on Jellyfin 10.7 to 10.11). Emby library access is matched by library id or name.
- Smart collections from Plex come over as their current members, through the API only.
- Emby servers that require Premiere for API access refuse the import.
- In doubt a limited person sees less. They do not get a library that is not read to the end, that holds a library they could not see, or that nobody can trace back to the old server. The report names each case. After a finished scan, import again: accounts nobody changed since get what was missing.
- A title the old server hid from one person only, or one nobody can place, gets the tag `hidden for <name>`, and that person is blocked from it. To show it to them, take the tag off the title or off the person's blocked tags; another import puts it back on the title as long as the old server hides it. A tag that was only set in doubt goes again with the next import that answers it: the missing file is here, the title is something else for sure, or the old server shows the missing one now. When the old server only stops listing the missing one, that is no answer: the title stays hidden, and each import says so. It also stays when somebody edited the tags of the title since. A tag for something the old server did hide stays, also when that server shows the title later.
- New titles are only looked at while an import runs. One that is here by then follows the person's limits here, while it is one of a few in a folder that proves to be the old one and while no file they were kept from is missing here; otherwise it stays hidden from them, because it may be that file under another name. It is not hidden when it is something else for sure: both have a number at the same place (TMDB, TheTVDB, IMDb) and the numbers differ. Another file of a film that is here, a trailer or a new version, does not stand in for a second file that is missing: when that one was only renamed, it is named as missing too, and new titles without a number stay hidden meanwhile. Only a film with a single file here counts as found when that file has another name. A film that got a wrong number here is not recognised; the report still names the missing one. When the only file of a hidden film was moved and renamed and one new file of that film is here, the film counts as found: it stays hidden, but its old file does not, and nothing is missing. For everybody the old server kept something from, the report names the titles they see here that it did not know, so that the administrator can look through them; that note hides nothing. A film with the wrong number of one the old server did have is not among them. A title that comes after the import follows the limits the person has here and nothing else: one the old server hid by a tag, by hand or by its library is visible then. The report says how many files are missing, a second file of a film and the closed libraries included, and names a few; import again once they are here. A file an import found and that was deleted since is not missing any more. If a new file of exactly its size is here it may be that one renamed, so it stays hidden, with every track of it when it is an album with a cue sheet; a copy of another size under another name is not recognised. For titles deleted before the first import with this version nobody can know that: they count as missing. When the old server's own list had gaps, the report names the library.
- A title without a rating on the old server follows the rating it has here, unless the old server hid it for that. Somebody who may only see titles with a certain tag also sees one that gets this tag later.
- A title with an age rating the engine cannot read stays hidden from people with an age limit, when the old server does not give its own score for it or say what it shows them.
- Ratings and tags come over only where they keep somebody from a title. They are then locked on that title, so new metadata does not change them. Titles without a rating on the old server that have one here follow the rating here.
- The folder of a library that is removed, switched off on the old server or left out in the move stays out of the library around it. To see it again, make a library from that folder.
- A database copy without `root/default` cannot say which libraries were switched off; the preview says so and lets you leave them out.
- Accounts that were here before the move keep their rights. The report names those who see more here than on the old server. The same goes for an account that came from another old server: its rights stay those of the first one.
- A rating or tag that would open a title to an account the import does not change is not taken over. A person who saw the title on the old server then does not see it here, and the report says so.
- Blocked tags count in every spelling the old server took for the same (accents, capitals, punctuation) and used when the import ran; a new spelling that comes later needs another import. A blocked tag on a folder inside a library closes that library for the person; one on the library itself does too.
- An episode goes with its series: when the old server hid the series from somebody but showed them one episode, because that one has a rating or tag of its own, the episode is hidden here too.
- Hiding unrated music videos, trailers or home videos hides every video without a rating: the engine does not tell them apart.

**Web interface**

- Playlists can be reordered with buttons only; there is no swipe to remove and no undo.
- Only the first 500 entries of a playlist load in the web interface.

**Live TV**

- In the browser, channels with an MPEG-2 picture (some DVB and most US antenna channels) play only while video conversion is on; Swiftly Player gets the station's own stream. An interlaced H.264 channel plays as it is and may show combing.
- A channel converted for the browser or a Jellyfin app has one sound track (the first that is no audio description), in stereo.
- Opening a channel again after it broke off is part of the web player. Other apps deal with a break in their own way.
- DVB hardware works only through tvheadend (no direct DVB driver).

**Platforms**

- Images are built for amd64 and arm64; the arm64 image is built and started in tests, not yet run on real arm64 hardware. The Compose files other than the plain one are listed with their test status in [docs/compose](compose/README.md).

If something you need is missing, open a feature request. If something listed as working does not, open a bug report.
