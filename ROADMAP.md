# Swiftly Engine roadmap

One table, one line per entry. The website and GitHub read this file.

**Want to build or fix something?** Take an entry with the status `planned`. Say on [Discord](https://discord.gg/MeGwfv3UwN) or in an issue that you’re on it, so nobody does it twice, then follow [CONTRIBUTING.md](CONTRIBUTING.md).

- Type: `feature`, `bug` or `change`. A bug is named by what goes wrong, everything else by what you can do.
- Status: `idea` (not planned yet, people can vote; ask us before you build it), `planned` (**nobody has started on it, you can take it**), `building` (someone is on it, or it’s built and we’re still checking it), `beta` (in a beta people can install), `released`.
- Version: the release that brings it, or the first beta we know has it. Empty for ideas, and for planned entries without a release.
- Devices: where it is or will be. Text: one short sentence, or empty. By: who asked for it or reported it.
- Open entries stand first. Within one status, the order is the order on the page. Ideas are sorted by votes.

## Sections

| Section | Label | Title | Text |
| --- | --- | --- | --- |
| now | Now | The first beta | A server of our own, made for Player and Music. |
| planned | Open | Not started yet | Nobody is working on these. Pick one and build it if you like. |
| idea | Later | Your ideas | Tap what you’d like to have. It helps us choose. |

## Entries

| ID | Type | Status | Version | Devices | Title | Text | By |
| --- | --- | --- | --- | --- | --- | --- | --- |
| SE-066 | feature | building | 0.1.0 Beta 7 | Docker | Your own domain with HTTPS | The server gets its certificate by itself and says what is missing. | the team |
| SE-056 | feature | building | 0.1.0 Beta 7 | Docker | Send the music you play to Last.fm or ListenBrainz | Songs you play offline would follow once you’re back online. | a tester on Discord |
| SE-055 | feature | building | 0.1.0 Beta 7 | Docker | Find songs, albums and artists that sound alike | The server would compare how your music sounds. | Fix.IT |
| SE-046 | feature | building | 0.1.0 Beta 7 | Docker | A tag with the name of the person in Lidarr, too | Sonarr and Radarr already get it. | Fix.IT |
| SE-029 | feature | building | 0.1.0 Beta 7 | Docker | Sync what you watched with Simkl | In both directions. | Fix.IT |
| SE-028 | feature | building | 0.1.0 Beta 7 | Docker | Recent requests on the start page | With who asked and where each request stands. | the team |
| SE-012 | feature | building | 0.1.0 Beta 7 | Docker | Mark a request as complete yourself | For series that come in different releases. | ponchofreedo |
| SE-007 | feature | building | 0.1.0 Beta 7 | Docker | Suggestions based on what you’ve watched |  | someone on Discord |
| SE-038 | feature | building | 0.1.0 Beta 7 | Docker | Keep charts on your server automatically | You choose the charts and the quality. | the team |
| SE-064 | bug | building | 0.1.0 Beta 7 | Docker | Swiftly Player counts 0 movies in 4K, HD and SD |  | the team |
| SE-063 | bug | building | 0.1.0 Beta 7 | Docker | Artists with the same name are mixed up |  | the team |
| SE-062 | feature | building | 0.1.0 Beta 7 | Docker | Import a playlist | For example from Spotify. What you already have becomes a playlist, the rest can be requested. | the team |
| SE-061 | feature | building | 0.1.0 Beta 7 | Docker | Everyone can ask for a title to be deleted | The administrator says yes or no. | the team |
| SE-060 | feature | building | 0.1.0 Beta 7 | Docker | Request a single song instead of the whole album | Today some songs can only be requested with their album. | the team |
| SE-059 | feature | building | 0.1.0 Beta 7 | Docker | Name your server when you set it up | So it doesn’t show up as Swiftly Engine for everyone. You can already change the name in the settings. | the team |
| SE-057 | bug | beta | 0.1.0 Beta 6 | Docker | Changing the quality a second time stops playback | The old conversion still takes up the slot. | the team |
| SE-054 | change | beta | 0.1.0 Beta 6 | Docker | Live transcoding needs less power | It should put less load on small servers and start sooner. | the team |
| SE-053 | bug | beta | 0.1.0 Beta 6 | Docker | A lower quality is ignored and the original keeps playing | For some movies the server doesn’t follow the quality you picked. | Fix.IT |
| SE-052 | bug | beta | 0.1.0 Beta 6 | Docker | Single seasons can be requested although it’s turned off | With the setting off, people can only ask for the whole series. | Fix.IT |
| SE-050 | change | beta | 0.1.0 Beta 6 | Docker | The setting for live transcoding is called that | Today it says Convert, which sounds as if your files were changed. | Fix.IT |
| SE-049 | feature | beta | 0.1.0 Beta 6 | Docker | Choose the quality in the browser | Like in Swiftly Player. | Fix.IT |
| SE-048 | bug | beta | 0.1.0 Beta 6 | Docker | A requested song arrives even when only the album version is found |  | the team |
| SE-047 | change | beta | 0.1.0 Beta 6 | Docker | Browsing doesn’t wake your disks for pictures next to your media | The small copies already lie in the cache, but the original is still opened each time. | Fix.IT |
| SE-044 | change | beta | 0.1.0 Beta 6 | Docker | Requests say why something isn’t there yet | Not out yet, with its date, or not available in your language, instead of searching or not found. | the team |
| SE-043 | bug | beta | 0.1.0 Beta 6 | Docker | Artist pages don’t list all singles and EPs |  | the team |
| SE-042 | bug | beta | 0.1.0 Beta 6 | Docker | Artist pages load slowly and show old pictures |  | the team |
| SE-041 | bug | beta | 0.1.0 Beta 6 | Docker | Charts don’t show the usual charts, and covers are missing |  | the team |
| SE-040 | feature | beta | 0.1.0 Beta 5 | Docker | Choose when background tasks run | Set the hours in the settings, for example when power is cheaper. | someone on Discord |
| SE-039 | bug | beta | 0.1.0 Beta 5 | Docker | Skip intro shows up late for new episodes | It will be there soon after a season arrives. | the team |
| SE-037 | feature | beta | 0.1.0 Beta 5 | Docker | Charts and new music on the music home page | When music requests are set up. | the team |
| SE-036 | feature | beta | 0.1.0 Beta 5 | Docker | Artist pages with everything they’ve released | Popular songs, albums and singles. What’s missing can be requested. | the team |
| SE-035 | change | beta | 0.1.0 Beta 5 | Docker | One page for every movie and series | It looks the same whether it’s on your server or not, with all seasons and episodes. | the team |
| SE-034 | bug | beta | 0.1.0 Beta 5 | Docker | Series with new episodes aren’t at the top | Sorted by latest, a series counts from its first season. New episodes will move it up. | the team |
| SE-033 | change | beta | 0.1.0 Beta 5 | Docker | Recent requests show who asked and when | A series shows up once, with its seasons. | the team |
| SE-032 | bug | beta | 0.1.0 Beta 5 | Docker | You can’t delete seasons from a request | Delete only removes the request there. You’ll be able to pick the seasons. | the team |
| SE-031 | feature | beta | 0.1.0 Beta 5 | Docker | Plugins | Add them from public repositories. They run shielded from the rest of the server. | the team |
| SE-027 | feature | beta | 0.1.0 Beta 5 | Docker | Discover what’s popular and request it | Popular films and series, also by streaming service. In the browser and in Swiftly Player. | the team |
| SE-030 | bug | beta | 0.1.0 Beta 4 | Docker | Moving from Jellyfin needs too much memory | Seen with 7 GB in use after an hour. | Fix.IT |
| SE-026 | change | beta | 0.1.0 Beta 4 | Docker | Smooth switching between movies, series and music | The same spacing everywhere, no flicker. | the team |
| SE-025 | feature | beta | 0.1.0 Beta 4 | Docker | Error codes you can look up | Every error gets a short code, and the docs explain it. | the team |
| SE-024 | bug | beta | 0.1.0 Beta 4 | Docker | Lyrics jump from line to line in the browser | They will glide like in Swiftly Music. | the team |
| SE-023 | bug | beta | 0.1.0 Beta 4 | Docker | Gray lines flash when you switch between albums |  | the team |
| SE-022 | bug | beta | 0.1.0 Beta 4 | Docker | Notifications are missing their pictures | Music shows a film icon. | the team |
| SE-021 | bug | beta | 0.1.0 Beta 4 | Docker | Deleted seasons still show as requested |  | the team |
| SE-020 | bug | beta | 0.1.0 Beta 4 | Docker | You can’t request missing seasons from a series page | In the browser. The apps show them already. | the team |
| SE-019 | change | beta | 0.1.0 Beta 4 | Docker | Requests show every step live | From the request to the finished download, with Sonarr, Radarr and Lidarr. | the team |
| SE-018 | change | beta | 0.1.0 Beta 4 | Docker | Pictures and details load faster | Also right after you add a library. | the team |
| SE-017 | change | beta | 0.1.0 Beta 4 | Docker | Films and episodes start faster | In the browser. | the team |
| SE-016 | bug | beta | 0.1.0 Beta 4 | Docker | One tap on an artist requests all of their albums | Tapping will only open the page. Requesting gets its own button. | the team |
| SE-015 | bug | beta | 0.1.0 Beta 4 | Docker | Music requests: the search often gives no answer | It fails when MusicBrainz is overloaded. | the team |
| SE-014 | feature | beta | 0.1.0 Beta 4 | Docker | Request music right from the search | Search finds artists and albums that are not on your server too. Open an artist, tap an album, request it. | the team |
| SE-011 | feature | beta | 0.1.0 Beta 4 | Docker | See in Sonarr and Radarr who asked for a title | As a tag with the name. | Fix.IT |
| SE-010 | bug | beta | 0.1.0 Beta 3 | Docker | Every folder becomes a library and you can’t remove it | Choose the folders yourself and remove a library without losing files. | Fix.IT |
| SE-009 | bug | beta | 0.1.0 Beta 2 | Docker | The key for OpenSubtitles isn’t accepted | Now it’s checked with OpenSubtitles before it’s saved. | Fix.IT |
| SE-008 | bug | beta | 0.1.0 Beta 2 | Docker | Taking over a large library fails | It stopped after 30 seconds. | Fix.IT |
| SE-001 | feature | beta | 0.1.0 Beta 1 | Docker | One server for films, series and music |  | the team |
| SE-002 | feature | beta | 0.1.0 Beta 1 | Docker | Take over your library from Jellyfin, Emby, Plex and Seerr | Your old server stays as it is. | the team |
| SE-003 | feature | beta | 0.1.0 Beta 1 | Docker | Ask for films and series without Seerr |  | the team |
| SE-004 | feature | beta | 0.1.0 Beta 1 | Docker | Live TV with a program guide |  | the team |
| SE-005 | feature | beta | 0.1.0 Beta 1 | Docker | Jellyfin apps keep working | We’re still checking Infuse, Swiftfin and Symfonium with a real server. | the team |
| SE-058 | bug | building | 0.1.0 Beta 7 | Docker | Sound comes slightly before the picture in converted films | By less than a tenth of a second. Films in original quality are fine. | the team |
| SE-045 | bug | planned |  | Docker | The side bar jumps the first time you open Music in Safari |  | the team |
| SE-065 | feature | planned |  | Docker | Use several files of a movie as qualities | On Automatic, playback switches between them when your connection changes. | the team |
| SE-006 | feature | planned |  | Docker | Updates from inside the app | Until then you update the container yourself. | the team |
| SE-051 | feature | planned |  | Docker | HDR movies are transcoded entirely on AMD graphics cards | Today the processor converts the colors, which costs a lot of power. | Fix.IT |
| SE-013 | change | idea |  | Docker | Subtitles from OpenSubtitles without a key of your own | You’ll only sign in with your OpenSubtitles account. | Fix.IT |
