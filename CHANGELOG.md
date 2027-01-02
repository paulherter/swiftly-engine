# Changelog

## 0.1.0-beta.7

- Coming from Jellyfin: devices stay signed in. Apps that used Jellyfin in the last 90 days go on under the same address without a new sign-in, and Sonarr, Radarr and other programs keep their key. Needs the import from Jellyfin's data folder, before the first app signs in.
- Coming from Jellyfin: titles, descriptions and genres you wrote yourself and locked there stay as you wrote them, and the pictures you chose win over the ones found here.
- Coming from Jellyfin: everybody keeps their languages for sound and subtitles, when subtitles show, and whether the next episode starts by itself.
- Start page: a series can be taken out of "Next episode". It comes back once you watch more of it.
- Titles: films and episodes can be downloaded in the browser, by everybody who may download.
- Subtitles: a subtitle file of your own can be added to a film or an episode.
- Library: sort by "Last watched" and "Shuffle", and filter by "Watched", "4K" and "In English" (titles with sound in your language).
- Library: several titles can be chosen at once (hold a title, or right click) and marked, kept, or put into a playlist or a collection.
- Playlists that fill themselves: pick a filter in the library, such as "Unwatched" or a genre, and save it as a list. It follows what you watch and what arrives, also in Jellyfin apps.
- Jellyfin apps: playlists also appear when an app asks for them together with collections or other kinds.
- Playlists with more than 500 titles show all of them and play on past the 500th.
- Coming from Jellyfin over its address: everybody keeps their password. The first sign-in asks the old server once, so let it run until everybody has signed in.
- Series: "Random episode" in the menu of a series.
- Series: a season that is only partly there shows its missing episodes in their place, and the day of those still to come.
- Titles: films and series can be rated from 1 to 10, everybody for themselves. Ratings given in Jellyfin come along.
- Setup: a Jellyfin found next to the server can be taken over wherever its folder lies, not only in a container.
- Converting: a server whose Intel chip proves it now lays burned-in subtitles over the picture and deinterlaces on the chip itself. Before, a single subtitle moved the whole film to the processor.
- Live TV: channels that have to be converted are converted by the graphics chip. Before, the processor always did it, also beside a chip that stood idle.
- Converting: a film runs ahead only as far as it is needed and then steadily at the speed it is watched, and a paused film lets the chip rest at once.
- Converting: when several people watch the same film in the same quality, together or a little apart, it is converted once for all of them.
- Converting: AAC sound stays as it is when only the picture has to be converted, and a converted picture is never made larger than the screen.
- Converting: on AMD cards, HDR films are meant to become SDR on the card, through Vulkan. This has not been tried on a real AMD card yet; where it does not work, the processor does it as before.
- Converting: after a jump in a film the picture fits the sound again on Intel chips. It could be up to a quarter of a second behind.
- Playing in the browser: the quality of a film that is being converted can be changed while it plays, without starting the film anew.
- Requests: the popular titles can be narrowed to what is popular on the streaming services of your country.
- For app developers: the server can list all qualities of a film in one playlist. Nothing uses it yet.
- Converting: films in Dolby Vision profile 5 can be converted, in their real colours. Before, they were refused.
- Playing in the browser: HDR films play as they are where the browser shows them rightly, and a film that does not start is tried the next way by itself.
- Converting: stereo sound costs the processor less than half as much as before, in every film whose sound has to be converted.
- Converting: a special setup can be told by hand, through the API, which card to use, what to keep away from it, how far to run ahead and how carefully the processor works. Who says nothing gets what the server found out itself.
- Jellyfin apps: when an app asks for text subtitles inside the picture, they are there. Before, the wish was lost on the way.
- Watching together: groups in Swiftly Player and in Jellyfin apps (SyncPlay). Play, pause, jumps and the next episode count for everybody, and the group waits for a slow line. Who loses the connection for a moment comes back to the same place without stopping the others. Who may open or join groups is a right of each person, and nobody hears of a title they may not watch.
- Playing: in converted films, sound and picture stay exactly together in every player. Before, the sound ran up to a tenth of a second ahead in some apps, such as the Swiftly Player on Linux. The same goes for live TV in HEVC and for versions you prepare from now on; those prepared earlier keep the offset until they are made again.
- Playing: after a jump in a film whose picture is converted, sound that is kept as it is begins with the picture. Before, it could begin up to ten seconds early, and the player was ahead of the film by that much.
- Music requests: a single song can be asked for with Lidarr alone. It comes from the smallest official release that has it, and a refresh in Lidarr does not turn that into the big edition.
- Music requests: a song that only an album has can be asked for too. The list says from which release it comes and how many other songs come with it and stay.
- Music requests: when a whole album had to be loaded for one song, the other songs of that download go again once the song is in the library. Whatever was there before, somebody asked for, a playlist waits for or has, or somebody played or likes stays.
- Music requests: songs that are on the same album share one download, also when several people ask for them, one after the other or with a playlist.
- Requests: Lidarr, too, gets the name of the person who asked as a tag, on the artist. One switch in the Lidarr connection.
- Requests: an administrator can mark a series as complete when nothing more will come, and take that back.
- Requests: where you ask it says how much of your limit is left. A request says on which day a title comes out and when it was last looked for.
- Music requests: people can ask for an artist, an album or a song to be deleted. The administrator sees which files go before saying yes, and Lidarr deletes them.
- Delete requests: a title counts as deleted only once its files are gone. Before, "mark as done" told people so while the film was still there.
- Delete requests: the card shows the poster of the title.
- Music requests: when the chosen recording is on no release Lidarr can load, the same song is looked for on another one, and the original album or single comes before obscure remixes.
- Music requests: whoever may see the requests of others sees them under Music too.
- Music requests: on the page of an album that is not here, every song can be asked for alone.
- Music requests: a song has its cover from the start, and one that was asked for says so in every list, also in the charts.
- Music requests: in English the button reads "Request", and several artists are called "Artists". The Lidarr page no longer says that single songs cannot be loaded.
- Music requests: whoever asks for the whole album after one of its songs gets all of it, and a song that is here already is not loaded again.
- Music: the page of an artist no longer waits for pictures and covers of other pages. What was read once stays for a month and is shown at once, also after a restart, while it is renewed behind it.
- Music: the artists of your library are read ahead at quiet times, so their pages are there when you open them.
- Music: the most heard songs of an artist no longer show instrumentals, karaoke, sped up, live or remix versions next to the song itself, and have the cover of their album.
- Music: when nobody outside says which songs of an artist are heard most, the songs of your library are shown instead of nothing.
- Music search: finds artists, albums and songs also with a typing mistake, shows the closest first and no longer gives up when MusicBrainz is busy.
- Music: a radio, and the songs an app plays after the last one, now go by how the music sounds, not only by genre, year and artist. At night the server listens to three short pieces of every song for it, slowly and never while somebody plays; nothing leaves the server. Similar artists, albums and songs use it too, also in Jellyfin and OpenSubsonic apps.
- Music: in a very large library a radio starts much faster, and takes songs from all of it.
- Music: albums of your library without a cover get one by themselves. A picture that is there is never replaced.
- Music: playlists can be imported from a file: CSV from Exportify or TuneMyMusic, the data export of Spotify, M3U, or plain "Artist - Title". The server finds the songs it has, asks about the ones it is not sure of, and keeps the order.
- Music: songs of an imported playlist that are not there keep their place and can all be asked for with one button. They show as one line in the requests, go out one after the other, and take their place by themselves once they are there, however they came.
- Music: two artists of one name, such as LISA and LiSA, are two artists, each with their own albums and songs. Before, they were one. Libraries that have them as one are put right by the next scan; favourites, plays, ratings and playlists stay with the songs.
- Music: what you did with a song stays with it whatever happens to its file: new tags, another name or folder, a better copy, another artist or album. Heart, rating, plays, place in playlists and collections go along, and so do the heart and the follow of its album and artist. When one artist turns out to be two, the heart goes to the one whose songs you play, or to both when nobody can tell.
- Music: LISA and LiSA stay two artists also when their files carry no MusicBrainz id: two ways to write a name that differ inside a word, each with an artist folder, are two. Where no folder tells, the albums MusicBrainz knows of each part them at night. Beyonce and Beyoncé, AC/DC and ACDC, the Beatles and The Beatles are one. Libraries that have it otherwise are put right by the next scan, and nothing is lost.
- Music: an artist whose files carry no MusicBrainz id only gets one when nobody else has the name, or when the albums and songs in the library say who it is. A wrong one from before is taken back, with its picture and text.
- Music requests: an artist, a song or an album counts as being in the library only when it is the same artist, not one of the same name.
- Music: play on an artist, an album or a playlist answers on the first press and starts with the first songs while the others follow. Pressing again no longer starts it anew, and when nothing can be played or the browser refuses, the page says so.
- Music: the page of an artist stands at once, and what comes from outside fills places that are kept for it. Coming back shows it as it was, and what was cut short is asked for again by itself. Albums, singles and EPs have a row each.
- Music requests: a song is asked for with one press in its row. The row says so at once, and how many songs of the same release come along.
- Music requests: before all albums of an artist are asked for, the page names how many that are.
- Music search: what is meant stands on top, your library answers while you type, and hits from outside come in without moving what is already there.
- Requests: the start page and the music requests show the same cards as the requests of films. Who manages requests sees on the start page what everybody asked for, with names; a song is called a song and has the cover it comes with.
- The side bar sets off at once between Player and Music and no longer stutters on slow machines.
- Scrolling is lighter in browsers on Linux: no blur over the whole width under the head, and nowhere a blur that nobody can see.
- Music: on the page of an artist nothing moves any more when the songs or the last albums arrive.
- Music: a heart instead of "Merken" puts an artist, an album or a playlist among your favorites.
- Requests: everybody who may request titles can ask for a film, a series or single seasons to be deleted. An administrator gets a notice, looks at the files and says yes or no, and whoever asked hears of it. The right can be switched off for each person.
- Swiftly Player: its server page shows how many films and episodes are in 4K, HD and SD.
- Setup: the last step asks what the server is called and proposes the name of the computer. Settings > System changes it later.
- Music search: a text that looks like a song, three words and more, finds songs and who sings them with one question to MusicBrainz, so both are there sooner.
- Pictures: after moving from Jellyfin, and whenever many titles are new, posters come first and several at once: what somebody is watching, the newest and the first ones of each library. Backdrops, logos and people follow. A poster somebody is looking at goes to the front.
- Moving from Jellyfin: when its config folder is mounted for the move, the posters, backdrops and logos in it are used at once instead of being fetched again.
- Preview pictures on the seek bar: how much room they get follows the disk instead of stopping at 10 GB, and they no longer vanish after half a year. Only when space is short do the oldest titles nobody watches go without, and the task says so.
- Tags from NFO files are read.
- People: the hours somebody may use the server follow the time zone of the server, or of the browser they are set in, instead of always Berlin time. Hours that are set already stay as they are.
- Music requests: with Lidarr, the songs of a chart can stay in the library by themselves. Settings > Requests > Lidarr picks the chart, how many songs and their quality. At most ten a day are asked for, none while space is short, and nothing is ever deleted. Off until you pick one.
- Web: a small card at the foot of the side bar, on a phone at the end of the start page, leads to Swiftly Player, and in the music half to Swiftly Music. Closed once, it stays away on all your devices; the profile menu keeps the way.
- Music search: the song people mean stands first, before covers, remixes and karaoke, and a typing mistake hardly matters. What was found once is there at once the next time, also after a restart.
- Music search: a song is offered only when a release is known that brings it, and "nothing found" is never said because a source was busy.
- Music search: songs stand first, then artists and albums. When MusicBrainz or ListenBrainz do not answer, the page waits and asks again by itself.
- Music requests: one click on an artist who is not here no longer ends in "too many requests" while MusicBrainz is busy. The albums follow by themselves, and the songs keep their place.
- Music search: artists who only share a word with the song that was typed are left out.
- Music: the songs heard most of an artist who is not here come sooner and no longer change their order so much.
- Music: the songs heard most of an artist who is not here stand there within about two seconds, also while MusicBrainz is busy. When nobody says which they are, their place closes.
- Music: the page of an artist who is not here no longer has an English line under the name in other languages.
- Music you play can go to Last.fm and ListenBrainz: everybody links their own account under Settings > Account > Linked accounts. For Last.fm the administrator enters an API key once. Songs played offline follow later with their real time and never count twice.
- An account that no longer accepts the link says so once, instead of trying for ever.
- Simkl: films and episodes you watched are kept the same here and there. First you see how many are new on each side, and nothing is ever unmarked. The administrator enters a client ID from Simkl once.
- Start page: a row "Because you watched ..." with titles of your library you have not seen, when there are enough of them.
- Settings: a shorter list. Subtitles are part of Playback, links to other services are part of Account, OpenSubtitles and TMDB stand under Connections, and the move from another server under System. Old addresses and old words in the search still lead there.
- Settings: one row "Remember" for the choice of sound and subtitles in place of two.
- Settings: notices are six topics, each on, in the bell only or off. An unusual mixture of before stays as it is until the topic is changed.
- Settings: what a person may do fits one page: from away with its quality in one row, watching together as a right, and requests in six rows. Films and music can still be set apart.
- Transcoding: a new server switches it on by itself once its graphics card passed the test. Servers that are running stay as they are.
- Transcoding: which graphics card, the processor only, HEVC and the limits can be set under "Fine-tune". Each stands on automatic and says what the server chose; one press brings everything back.
- Settings: fewer rows for a library and for transcoding. What the server decides by itself moved behind "Fine-tune", and what was set before still counts.
- Subtitles: where the folder of a film is read-only, a subtitle from OpenSubtitles goes to the server's own folder in place of an error.
- Settings: requests by rule, incoming webhooks and ready-made channel lists are there for everyone; the switch for hidden features is no longer needed.
- Settings: what is wrong with the server stands on top of the overview, with the way to where it is put right. The system page is shorter: storage is one row, maintenance jobs have a list of their own, and the version says since when the server runs.
- Settings: webhooks in both directions are on one page, and remote access names the address it was reached by from outside, with a way to the guide.
- Settings: requests in fewer rows. Approval and limits are one page, Radarr and Sonarr name the profile and folder they take, and what a connection is used for is one choice.
- Settings: special rules for requests look for keywords by their words in place of numbers from TMDB, and their order is pulled by a grip.
- Settings: new people start with "Remember" on for sound and subtitles, in the browser and in Jellyfin apps. Whoever was there before stays as it was.
- Settings: music is uploaded on the page of the music library, and the AcoustID key stands under Connections.
- Settings: the five sliders of the music sound show only for "Custom".
- Settings: unusual graphics cards and processors have their values under "Fine-tune" of the transcoding, all on automatic.
- Requests: when Radarr, Sonarr or Lidarr is away and a proxy answers in its place, an open request waits and goes out once the service is back. Before, it failed for good.
- Requests: a music request that comes while Lidarr is away says so at once.
- Music deletion: a song whose folder cannot be read at the moment stays, and the list says so. Files somebody is playing and lyrics are also protected when Lidarr and the server see the music folder under different paths.
- Music requests: when MusicBrainz does not answer, a song no longer says "too many tries", and an album says that its songs cannot be loaded right now.
- Disk full: new films that come while the disk is full are read once there is room, not only the next night. A backup says that the disk is full, and a server that starts with a full disk starts by itself once there is room.
- Speed: with a big library the start page, the lists of films and series, genres, letters and the search open several times faster, most of all for people with an age limit.
- Speed: the music start page, song lists, playlists and radio open many times faster. A radio of a genre no longer ends in an error for people with an age limit.
- Music requests: the page of an artist somebody asked for opens at once with the name when MusicBrainz and Lidarr are slow. The albums follow.
- Behind a reverse proxy, every visitor has room of their own, and people who are signed in always find some.
- Remote access: a domain of your own can be entered under Settings > Connections > Remote access. The page says whether the server is reachable there, until when the certificate is valid, or what is wrong and what to do.
- Remote access: the server can get a free HTTPS certificate from Let's Encrypt and renew it by itself. Off until you switch it on. Certificate files of your own work too.
- Remote access: a reverse proxy in front is found by itself and trusted with one press, without a file and without a restart.
- Remote access: the page names accounts whose password is easy to guess, and says how many have none and work at home only.
- Behind HTTPS, links, pictures and sign-in cookies use the right address in Swiftly, Jellyfin and Subsonic apps.
- Signing in from outside: a device or an address you signed in from before gets in also while sign-ins for your name are held back.
- Radarr, Sonarr and Lidarr: a webhook with the right key always arrives, also behind a proxy.
- Music requests: songs added to a playlist after its request was approved need their own approval. What was approved goes on. If songs were added while you looked, the page shows the new number first.
- Playlist import: one person can keep up to 50,000 imported songs, and the server reads one file per person at a time. The page waits for its turn.
- An upload whose connection is lost ends after 15 seconds and holds up nobody. A slow one may take as long as it needs.
- Requests: music says where a request stands in the same words as films and series: "Searching", "Being fetched", "Partly available".
- Requests: in music, too, what was asked for stands in one row at the top, above the suggestions.
- Requests: where they are switched off, an administrator gets the button to set them up. Somebody who may not ask reads just that, not that requests are off.
- Sign-in and set-up: after a wrong password or key the cursor stands in the field that has to be typed again.
- Set-up: when no folder was chosen, the last page no longer says that your library is being read.
- On a phone with live TV, where "Requests" stands in the profile menu, its page carries its name.
- On a phone, the profile menu in the music half no longer has a second "Requests" that leads to films.
- Playlist import: the link to Exportify says what it is for.
- Deletion: who can only ask for it reads "Ask for deletion" in the menu of a title, not "Delete", and the card of it no longer cuts the word off.
- Requests: approving with other values calls them "Quality" and "Folder", as asking does. Several seasons read "Seasons 1–3".
- Keyboard: after asking or approving, the focus stays at the title and does not jump to the top of the page.
- Search: when the catalogue does not answer, the page says that titles that are not on your server cannot be searched right now.
- Music: who may not ask for music no longer gets new releases to ask for on the start page.
- Requests: who may not ask no longer sees "Requests" in the navigation, as in music.
- Music: where an age limit or a missing right hides all music, the page no longer says that there is none on the server.
- Music: "Start mix" says that it runs; it can begin with the song that plays already.
- Requests for music: one that failed tells the administrator why, as for films and series.
- Start page: a title with only a poster shows it whole in "Continue watching", on its own blurred picture; the same the other way round in the rows of posters. It was a grey tile.
- Requests for music: "No requests yet" no longer stands below requests that wait for an answer.
- An empty watch list has a button that leads to the movies.

## 0.1.0-beta.6

- Music requests: whoever asks for a single song gets it, also when the file that came is from the album or a compilation and Lidarr refuses it. The server takes it when artist, title and length surely match; a live, remix or karaoke version is not taken for the original. Nothing that is in the library already is replaced.
- Music requests: when only a wrong file came, the request says so and the search goes on, instead of "Requested" for ever.
- Music requests: a short moment without Lidarr is a pause of half a minute, no longer up to a quarter of an hour for all of them.
- Music: the page of an artist opens at once and then lists all albums, singles and EPs. Before, it could wait half a minute and then show only the best known.
- Music: pictures of artists are looked at again every month, so a new one comes by itself. The old one stays until then.
- Music charts: songs that a few people play very often no longer fill the top, a member of a band counts with the band, and more songs have their cover.
- Music requests: a requested single or EP is called one, no longer "Album".
- Music: long lists of songs, albums and artists scroll more smoothly.
- In Safari the side bar moves more smoothly between Player and Music.
- Films and series with .nfo files: the age rating stays when the file names it twice and one of the two is empty, and a score written "7,8" is read.
- Pictures: a tile that was made once comes without a look at the original, also after a restart. Before, every tile opened the picture next to the film and woke sleeping disks.
- Disks: a library that lies only on network shares, or whose folders are not watched, is read in full once a night, no longer every five minutes of the night. New files there may show up later at night than before: a share is then only looked at while somebody uses the server or a download is expected, a library that is not watched waits for the next night, for "read again" or for word from Radarr or Sonarr. Everything else is read as before.
- New titles get their description and pictures first, also while a large library is matched for the first time.
- Setup: a large folder shows how many titles it has. Before, counting ended after 5000 entries.
- Series: "Latest" is sorted by the newest episode the person may see. Before, an episode locked by its age rating or a tag moved its series to the front.
- Plugins: restarting the server while a plugin works no longer counts as a crash that switches it off, and a plugin that waits for a slow address no longer holds up the others.
- After a restart the server no longer opens every video once to see what it already knows.
- Settings by variable: every switch takes "true", "yes", "on", "1" and "false", "no", "off", "0". Before, SWIFTLY_SEGMENTS=false did not switch the intro search off.
- Requests: when single seasons are switched off, every way in keeps to it: the web interface no longer offers seasons while approving or editing, nobody can approve only some of them, and Seerr apps are told that a series is asked for as a whole. A connected Seerr that takes whole series only gets whole series.
- Requests: what is not out yet says so with its day, films and seasons, on the tile, on its page, in the list of requests and in the notice that it was approved. The day stays after you asked for it.
- Requests: a season for which Sonarr found nothing says so and why, in the words of Sonarr, also when other seasons of the series are here.
- Requests: a series asked for with several seasons shows how each of them stands, instead of one percent for all of them together.
- Series: when a season arrives while you look at it, its episodes stay where they are.
- Series: the focus ring of the first tab is no longer cut off.
- Playing: on Intel graphics every piece of a converted film now begins exactly where the playlist says. Before, the first piece was more than ten seconds long, so a film started late and jumps were not exact.
- Playing: the chosen quality is kept. A converted film stays under the chosen rate and is made smaller to fit it. The smallest steps, below 1 Mbit/s, are kept to within a few percent.
- Playing: another quality or a second try starts at once, instead of "too many".
- Playing: when the server cannot say how fast a film streams, that no longer counts as fitting.
- Playing: 4K HDR on Intel graphics takes less work, as the picture is made smaller before its colours are changed.
- Playing in the browser: the menu of the player has the quality: automatic, original, or 40, 20, 8 and 4 Mbps, as far as they are below the film. The choice is kept for the next film.
- Playing in the browser: a converted film keeps its place when its quality changes, by hand or by itself when the line gets slower or faster. The picture can stand still for a moment. When the server is full, the film that runs goes on as it was.
- Settings: "Convert" is now called "Transcoding". Its page lists the latest films: what ran, for whom, in which app and why.
- Settings: smaller copies are on the Transcoding page for everyone, no longer among the hidden features. They are made only for the people you choose. With nobody chosen, nothing is prepared, also on a server that had them on.
- Two converted films at once: the second one starts sooner. A conversion that already has enough of its film ready lets the new one go first.
- Hardware: a graphics card is checked once per driver and version, not again at later starts. If it stops responding in the check, only the format it was busy with goes to the processor, and nothing more is tried on it until you press "Check again". A new version of the server or a new driver checks the other cards again, but never one that stopped responding.
- Jellyfin Web starts a film from its page. The server refused the chosen sound and subtitle track, because this client sends their numbers as text. After a change of quality the stream before does not come back for a moment and take the place of the new one. Its page of playback settings loads to the end.

## 0.1.0-beta.5

- Series: a new episode has its buttons for skipping the intro and the credits soon after it is here, also by day. Before, a night job that had not finished could keep a new season waiting for days. A large new library is still done at night.
- Series: whoever watches a new season in one go gets the buttons of the next episodes meanwhile, as long as the film is not converted and the server has little to do.
- Series: intros and credits are found more exactly, also when a season has more than one opening. A chapter named "Defending" or "The Ending" is no longer taken for the credits.
- Series: in the browser the card for the next episode comes with the start of the credits.
- Films and series: every title has one page, on the server or not. When a requested title arrives, its button turns into "Play" without loading the page anew. A trailer opens at YouTube when there is none of your own.
- Libraries: a long list goes on loading when you reach its end quickly. Before, it could stop there.
- Collections and playlists show their picture at once when you come back to them.
- Music: in Safari the lyrics no longer jump back while they glide.
- Playback: whoever stops or goes on during the credits has seen the title, in every app. Before, an episode with long credits stayed under "Continue watching".
- New titles get their preview pictures and subtitles by day, also while a night job waits for the evening.
- Settings > System > Tasks: the hours of the night work can be set there.
- A disk that hangs no longer stops all the background work, and "Stop" ends all work of a task.
- Series: the next episode is the same everywhere, on the start page, on the page of the series, in the player and in the apps: the one after the episode you watched last. Watching an old episode again goes on from there. Specials come only for who is watching them.
- Series with hundreds of episodes open at once: the season you are in comes first, the others when you open them.
- Films: two folders of one library with the same film, like "Film (2009)" and "Film (2009) 4K", are one title with two versions once both have the same number at TMDB or IMDb. What you watched, favorites and collections count for both. If a number was wrong, choose that version and "Match again" takes them apart.
- Series: a file without a number in a season folder is listed by its name instead of being left out; it never comes up as the next episode. "E04+E05" and "01-02" count as double episodes, and folders like "Season 1 Remux" and files like "Folge 5" stay with their show.
- Live TV: guides that start with the usual XMLTV header are read. Before, they were refused and the guide stayed empty.
- Live TV: a single stray `&`, a missing end time or a time zone like `CET` no longer costs the guide.
- Live TV: favorites stay when a provider changes the addresses of its channels.
- Live TV: in Jellyfin apps the guide has programs for every channel, also with a very long channel list, and programs no longer lie over each other.
- Live TV: channels whose playlist is not marked as one play in Swiftly Player and other apps.
- Live TV: channels somebody left without closing no longer use up all places.
- Subtitles: downloading one never replaces a file you already have. A second one in the same language gets a number.
- Subtitles: picture subtitles of a Blu-ray show in the browser without converting the film.
- Subtitles: files named like `Movie.English.srt`, `Movie.pt-BR.srt` or `Movie_en.srt` are found with their language.
- Subtitles: old files in Russian, Polish, Greek and other scripts are readable, styled ones too.
- Subtitles: the version for the deaf and hard of hearing stays chosen for the next episode.
- Requests: popular films and series can be narrowed to one streaming service, and the rows go on when you scroll. Blocked titles are no longer offered.
- Requests: a title stands once, with its seasons, how they stand and when it was asked for. Whoever manages requests also sees who asked.
- Music: a large collection shows its first albums within seconds and grows while it is read. The first scan takes much less memory.
- Libraries: a drive that hangs no longer holds up the scan of the others or the search for new files, and its titles stay. Another one mounted in its place is read without a restart.
- Libraries: a scan cut short by a restart goes on where it was. No title is left out, and songs keep no file names because their drive went away for a moment.
- Music: every artist has one page with the same rows, on the server or not: the songs heard most, the newest release, albums and singles from new to old. What is here plays, what is missing can be requested.
- Music: the page of an artist opens with a wide head: the picture the connected Lidarr has of them, else their own picture, soft behind the round one. Name and buttons stand at the same place for every artist.
- Music: charts of the week, month, year and all time, and new music of your artists, near the top of the start page. They show while a Lidarr is connected and somebody may request.
- Music: a song that is not here opens a sheet with the single or album that brings it. The button names what is requested.
- Music: every name of an artist leads to their page, also in tiles, in the queue and in the full player.
- Music: similar artists and suggestions from ListenBrainz are there but off, because their address names no terms. `SWIFTLY_SIMILAR_ARTISTS=on` switches them on.
- Music: accounts with an age limit see no charts and no suggestions from outside.
- Music: playlists with more than 5,000 songs are complete. The page loads on while you scroll, and playing and shuffling take every song. A queue holds up to 50,000.
- Music: guests like "Tyler, The Creator" and "Simon & Garfunkel" stay one name.
- Recently added: a series with a new season stands in front again, in the browser and in Swiftly Player. Before, only its oldest episode counted. A better file for an old episode changes nothing.
- Apps: a search in Swiftly Music, Swiftly Player and other Jellyfin or Subsonic apps finds like the one in the browser: the exact title first, umlauts written out and small mistakes understood.
- Apps: playlists and artists with more than 1000 songs are complete.
- Apps: Swiftly Music shows the format of the songs in a playlist and the number of albums of a genre, and no playlists of films.
- Apps: "watch again" in Swiftly Player goes on after the episode you saw last.
- Apps: lists without pictures, and lists that name the files, are read with far fewer steps.
- Plugins: administrators can install small programs from public sources, under Settings > Connections > Plugins. Before the install the server shows what a plugin hears about, where it connects to and what it may do. A plugin runs closed in, and one that keeps failing is switched off. Two come with our own source: a collection for the new films of every year, and a message at your 10th, 25th, 50th and 100th film. docs/plugins.md says how to build and publish your own.
- Moving from Jellyfin: a song that cannot be read, an empty library or a restart during the first scan no longer hold up the people until every file is checked.

## 0.1.0-beta.4

- Music requests: a tap on an album or an artist opens its page and asks for nothing. Only the button there asks, and a whole artist is confirmed first, with the number of albums.
- Music requests: the list shows covers, a row opens the album or artist, and state and percent move by themselves.
- Music requests: what somebody else asked for shows how it stands instead of a button that fails.
- Music requests: when Lidarr finds nothing the request says so, and whoever manages requests can search again. After the days set under "Give up stuck requests" it fails, as with films.
- Music requests: you can take your own request back until something of it is here, and remove one that was declined or failed. Declining asks first and takes a reason.
- Music requests: a whole artist can be requested again once albums are missing.
- Music requests: on the page of an artist live albums and compilations have a row of their own.
- Music requests: a requested album stays wanted in Lidarr after the first search. Before, Lidarr could switch a new artist off again, and nothing that came later was fetched.
- Music requests: open requests are put right once in Lidarr: the update switches on artists that came into Lidarr with such a request, and leaves an artist you had before and switched off as it is. An artist also stays off as long as Lidarr has other albums of it marked that nobody requested, so nothing else is fetched. Taking a request back only switches off what the request switched on.
- Music requests: when Lidarr is busy with a long job, the request says so instead of failing.
- Music: a search answers after a moment also when Lidarr hangs, and it goes ahead of the albums that are looked up for artist pages.
- Moving from Jellyfin: a large old server is read much faster. The search asks only for people, libraries and folders, and what people watched is read only where there is something.
- Moving from Jellyfin: the page shows how far it is, like "person 4 of 25". A second search joins the one that runs, and closing the page ends it. Before, every search went on to its end and took memory.
- Moving from Jellyfin: the report names empty collections and playlists, collections with seasons or episodes, and favorite artists that were not found. Known limits: a collection keeps its seasons and episodes but shows only films, series and videos so far; a favorite artist who is only a guest on songs is not taken over; a collection comes without its own picture and description.
- Moving from Jellyfin: the people usually come over as soon as all titles are read. Before, a library in which nothing was new could hold them up until every file of all the others was checked.
- Collections, people, playlists and artists with more than 500 titles open whole.
- Series: the list of seasons also shows the ones that are not on the server, with their episodes and a button to request each. A series opened from the requests has the same page.
- Requests: an own request can be withdrawn until something of it is here, also one that needed no approval. Radarr or Sonarr stops looking and drops the download; what they were looking for before stays. When somebody else asked for the same, it goes on for them. 4K stands wherever somebody approves.
- Requests: everybody who wanted a title hears when it is here, for a series with the seasons they asked for. A title on the watchlist becomes a favorite once it came.
- Requests: titles are matched by their number at TMDB, so one with another name in your library is found, too.
- Requests: seasons that were deleted no longer show as requested, and the window for deleting only says a service is looking for something when it is.
- Notifications have the picture of their title, and a tap opens it. What somebody deleted on purpose is no longer reported as failed.
- Discover answers at once from what the server already knows and is renewed behind it, also while TMDB does not answer.
- Speed: the start page, films, series and the library load faster, and a page seen before stands at once. The start page no longer waits for TMDB.
- Speed: after a scan the small pictures come first and are made several times faster. A picture keeps its address until it changes, so browsers and apps do not load it again.
- Speed: a film starts faster in the browser. Converting starts at the right place at once, the first piece is shorter, and the line is measured at most once an hour.
- Playback: a film whose sound or picture ends early plays to its end, and the next episode follows. Before, the browser could stand still a few seconds before the end.
- Pages have a largest width on wide screens. Player and Music share the same margins, and switching between pages no longer flashes placeholders.
- Music: lyrics glide from line to line, as in Swiftly Music.
- Invitations say so when their link only works at home.
- Requests: Radarr and Sonarr can show who asked for a title, as a tag with the name. It is off; the switch is with each connection under Settings > Requests. When a request is taken back, its tag goes too. Tags you set yourself stay.
- Errors have a number, like E502 for a wrong Radarr key. It stands under the message and in the log, and leads to a page with the cause and what helps.

## 0.1.0-beta.3

- First setup: a folder you switch off is no library any more. Before, it was added anyway.
- Settings > Libraries > a library > Remove library takes a library out. Your files stay, and the folder does not come back by itself.

## 0.1.0-beta.2

Fixes for the first reports. Your settings, accounts and library stay as they are.

- Moving from a large Jellyfin library: the preview ended after 30 seconds without a reason. It now runs until the old server is read through, and asks for smaller pieces when that server is slow.
- When a move from another server fails, the page says why, and the log has the reason too.
- The log goes to the standard output, and a finished start says so with the version and the port.
- OpenSubtitles: the server asks OpenSubtitles before it saves a key or a login. What is refused is not saved, and the message says which key is needed and where it is: the API key from "API consumers" in your profile there, not a login token.
- OpenSubtitles: the browser no longer fills a saved password into the fields for the key and the login.

## 0.1.0-beta.1

First public beta. Some things can still change between betas; the server makes a checked copy of its database before it changes the layout.
What does not work yet and what nobody has checked is in [docs/LIMITATIONS.md](docs/LIMITATIONS.md).

### Library and metadata

- A scan makes titles searchable within seconds and keeps a title's identity when its file is renamed or moved.
- Movies, series, seasons, extras and music are recognized from file names, tested against more than 500 real-world names.
- A folder that mixes movies and series shows both.
- TMDB titles and plots arrive in your language, with a fallback to English. Series that TMDB does not know by their folder name are found through TVmaze.
- Posters, backdrops, logos and episode stills follow your language first, then text-free art, then English.
- Local posters, NFO files and clean episode titles are read after every scan.
- Every video gets a frame-grab picture; files an interrupted scan never probed are picked up again.
- Titles whose files are gone are hidden, not deleted, and come back as they were. An administrator sees them in a list per library and can remove the entries. `SWIFTLY_PURGE_MISSING=true` removes them after 30 days.
- An administrator can delete a film, or single seasons of a series, with its files: Radarr or Sonarr deletes them and stops looking, and the requests go too. A window lists before what goes along with the videos, and a file that is not surely part of it has to be ticked. When it is not sure which file belongs to the title, nothing is deleted. The rare cases in which a subtitle or picture goes along unlisted are in [docs/LIMITATIONS.md](docs/LIMITATIONS.md#known-gaps).
- Settings > System warns when a media folder can not be reached or many titles vanished at once. While a library folder is away or empty nothing in it is hidden or removed.
- A network drive that does not answer holds up its own files only; films on other disks still start.

### Playback

- A film that plays in the browser can be picked up on the phone: Swiftly Player offers it, the browser stops at the exact place, and afterwards the browser offers to go on there.
- An administrator can choose from where a film stands under "Continue watching": 30 seconds, 1 minute, 2 minutes, 5 % (default) or 10 %.
- Direct Play with seeking and watch progress; HLS remux and transcoding with hardware encoding.
- The first playlist of a large file starts at once instead of waiting for a scan of the whole file.
- Video conversion is off on a new server. A file that needs it tells the app why and where an admin can turn it on.
- A built-in test checks what the graphics chip can decode and encode (H.264, HEVC, AV1, VP9), HDR tone mapping and the full conversion path, and explains failures.
- HDR10 and HLG play with correct colours on screens without HDR. Dolby Vision profile 5 is refused with a message instead of wrong colours.
- Subtitle files (`.srt`, `.vtt`, `.ass`) and text tracks inside files are sent as WebVTT.
- Intro, recap and credits detection with skip buttons, and scrub previews made in a night window.
- One call returns a playback plan: how to play the file, which streams, skip segments, scrub previews and chapters, with signed stream links.
- A bandwidth ladder offers lower levels for slow connections, and a bandwidth test lets an app pick the level.
- Dolby Digital, DTS and TrueHD films play with sound in every browser.
- On a slow line the web player steps down to a smaller level within about 2 seconds and keeps playing without a stop.

### Apps and compatibility

- A title is either watched or in "Continue watching", never both. Starting a watched film again puts it back into that row.
- A Jellyfin-compatible API: sign-in with passwords or Quick Connect, library browsing, search, filters, favourites, watched marks, playlists, live updates, and server discovery on UDP 7359.
- A Live TV channel that breaks off comes back by itself in the browser. A channel that is missing from its list for a while keeps its favourites.
- Radarr and Sonarr connect with an API key, and a new file is picked up by a scan of just its folder within seconds.
- Music for Finamp and Symfonium: artists, albums, tracks, genres, instant mixes, lyrics from `.lrc` files and conversion to MP3, AAC or Opus.
- Live TV from an M3U playlist and an XMLTV guide, with a seven-day guide, HDHomeRun network tuners and DVB hardware through tvheadend. Live TV is for watching, there is no recording. See [docs/LIVETV-TUNERS.md](docs/LIVETV-TUNERS.md).
- The music pages of the web interface show your own music library in the look of Swiftly Music on the Mac: start page, albums, artists, songs, playlists, search, lyrics and what plays next.
- Music apps that speak OpenSubsonic (Symfonium, Feishin and others) under `/rest`, with app passwords.
- There is no plugin system; features are built in. Webhooks tell other tools about new titles, playback, requests and problems, and API keys open the REST API.
- Remote control of other sessions through the Jellyfin-compatible API and the Swiftly API.
- A change feed (`/swiftly/v1/sync`) so an app can fetch what changed since its last visit, and unknown values from a newer server decode to a safe default instead of failing.
- Tested with real apps: Findroid, Finamp, Streamyfin, Feishin and Kodi with JellyCon (films). Infuse, Swiftfin and Symfonium are answered but not run against the server yet. See [docs/LIMITATIONS.md](docs/LIMITATIONS.md).
- A versioned Swiftly API under `/swiftly/v1` with an OpenAPI document at `/swiftly/v1/openapi.json`.
- Built-in requests: search TMDB, request a movie or a series by season, approve, send to Radarr or Sonarr, and follow progress. Seerr-compatible routes let request apps work against it.
- Several Radarr and Sonarr, one for HD and one for 4K, with settings of their own for anime. With both, HD and 4K are two versions that can be asked for one by one.
- Music requests through Lidarr: connect it beside Radarr and Sonarr, then artists and whole albums can be requested in Music, with approval, limits, rights and notices as for films. Without a Lidarr nobody sees anything of it.
- When Radarr or Sonarr searched and took nothing, the request says so instead of "searching", and who manages requests can search again and reads why Radarr refused what it found.
- Titles to request come in the language chosen for the server. People with an age limit do not see requests, watchlist titles and notices above it.
- Artists of your music library get a picture and a short text from Wikimedia Commons and Wikipedia (found through MusicBrainz, no key), with author, licence and source kept; local artwork, NFO texts and your own edits always win.
- Instant mixes and radio are ranked from your own library and plays: related artists, tracks played together, recent plays and early skips. Nothing is asked of an outside service.

### Web interface

- Setup, sign-in (also with a code or QR), home, libraries, search, title pages, watchlist, requests, collections, people, playlists and a page to connect a device with a Quick Connect code.
- A player with audio, subtitle and version menus.
- A bell with notices: requests, new episodes, and for administrators a newer version of the server. Notices can be removed one by one or all at once.
- While a film plays, the controls of the player leave after a few quiet seconds, or at once with the pointer. The volume shows its percent.
- The settings open over the page you came from, and it stands still behind them.
- Inviting people: a single-use link, valid for 7 days, with a QR code.

### Accounts

- Rights per person: remote access, allowed devices, session limit, lockout and access schedules.

### Moving over

- Import from Jellyfin (database copy or API), Emby (API) and Plex (database copy or API): people, history, favourites, ratings, collections and playlists. A preview comes first. A second run brings only what is new on the old server and keeps what was changed here. See [docs/MIGRATION.md](docs/MIGRATION.md).

### Running it

- Updates come as a new image. Once a day the server looks for a newer version and tells the administrators (`SWIFTLY_UPDATE_CHECK=false` switches it off). An update button comes later.
- The container starts with `PUID` and `PGID` or as your own user, stops cleanly within 30 seconds and answers "migrating" while the database updates.
- Nightly database backups (7 daily and 4 weekly, each one checked), also after a wrong clock, automatic restore of the newest good backup, `swiftly-engine backup` and `swiftly-engine admin reset-password`.
- A fault in one request or background job answers 500 and no longer stops the server.
- A support file with version, health, settings without secrets and the last 500 log lines.
- Sign-in is limited to 20 tries a minute per account; a flood of password checks gets a "busy" answer instead of piling up.
- Forwarded client addresses are trusted only from proxies you list.

### Also in this beta

This list left these out when 0.1.0-beta.1 came out.

- Backups can be copied to a second disk: mount a folder at `/backups`. The backup page, or `swiftly-engine restore <file>`, puts one back on a fresh install.
- A move from Jellyfin, Emby or Plex takes the libraries along with their folders, language and who may see them, and what the old server hid from somebody stays hidden.
- Your language decides the sound and the subtitles a film starts with, and switching subtitles off is remembered.
- A film in several files (cd1, cd2) is one film and plays on by itself.
- Trailers from YouTube and from NFO files, and seasons and episodes with their own cast.
- A late report from another device no longer throws your place in a film back.
- Music apps can keep bookmarks and list internet radio stations; stars for songs, albums and artists show up in every app.
- Converted sound follows the app and the file: 5.1 stays 5.1 where the app takes it, and sound the app can play is passed through untouched.
- When the picture cache was emptied, covers, posters and stills come back by themselves.
- Everybody signs in by picking their name, with a password or PIN, and can report a problem with a title and follow the answer.

### Built, but hidden in this beta

- Scrobbling, optimized 1080p and 720p copies, channel packs, request override rules and the automatic request, incoming webhooks and scheduled calls, and fixed limits for video conversion. How to bring them back is in the [FAQ](docs/FAQ.md#where-are-scrobbling-and-the-other-extras).
- Artists and whole albums can be requested through Lidarr, and your own music library plays in the browser and in music apps.
