# Swiftly API v1: error codes (frozen)

Every error answer of `/swiftly/v1` is `{"code", "message", "requestId", "number"}`. The `code` and the HTTP status
below never change inside v1; new codes may be added. The test `error_table_equals_describe` keeps this
table equal to the code (`engine-api-swiftly/src/error.rs`, `describe()` and `Rejected`), and
`every_error_code_has_a_sentence_for_people` fails when a code has no German sentence in
`SENTENCES` or the table differs from it. The `message` of every answer is a sentence for people
(starts upper case, the apps show it as it is); only `invalid_request` may carry a developer note
(`field: note`), and the apps then show the code's own sentence. A call site may word a code itself
(a quota with its days); the sentence listed here is the fallback.

`number` (`E502`, since 0.1.0-beta.4) is for people: it stands small under the error, in the log beside the word, and at
`https://swiftlyplayer.com/engine/docs/errors/#E502` with cause and solution. It is finer than `code`: a wrong key for Radarr and
one for Sonarr are both `invalid_request`, but `E502` and `E512`. The table below has the number of the general meaning; all
of them are in [error-codes.json](error-codes.json). A number never changes its meaning and is never used again; new ones
may be added, so an app shows a number it does not know as it is and never decides anything by it. An older server sends none.
`numberPage: false` beside it means that the website has no entry for this number: show it without a link. In German the
address starts with `/de/engine/`.
E1xx is sign-in and rights, E2xx the server and its disk, E3xx playback, E4xx the library, E5xx requests with Radarr and
Sonarr, E6xx music, E7xx Live TV, E8xx connections from outside and, from E811, plugins. The test `the_file_and_the_table_hold_the_same` fails when
the file and the server differ.

The routes that delete a title (`GET /items/{id}/delete-offer`, `GET /items/{id}/delete-preview`, `POST /items/{id}/delete`) have codes of their own, with `values`
beside them: the table is in `docs/API.md` under that heading.

While the server starts, every route answers 503 with `Retry-After: 5` and the code `starting`, the Jellyfin
and music routes too (only `/health` says one word, and a browser gets a page). After an
update this can take a while, because the database is converted first: show "the server is starting", not
"the server is not reachable", and ask again.

| code | status | meaning | sentence for people (German) | number |
|---|---|---|---|---|
| not_found | 404 | The thing does not exist, or the account may not see it (never 403 for hidden items). | Das gibt es nicht oder du darfst es nicht sehen. | E401 |
| forbidden | 403 | Signed in, but not allowed (admin only, wrong CSRF header, Quick Connect off). | Das darfst du nicht. Frag einen Admin. | E102 |
| unauthorized | 401 | No valid token, or the token was revoked (after logout). | Du bist nicht angemeldet. Melde dich bitte neu an. | E101 |
| invalid_request | 400 | A field or the body is not valid. | Die Eingabe passt nicht. Prüfe sie und versuch es noch mal. | E210 |
| payload_too_large | 413 | The body is over the limit of the route. | Die Datei oder Eingabe ist zu groß. | E211 |
| unsupported_media_type | 415 | Send JSON with `content-type: application/json`. | Dieses Format nimmt der Server nicht an. | E212 |
| rate_limited | 429 | Too many requests; wait `Retry-After` seconds. | Zu viele Versuche. Warte kurz und versuch es noch mal. | E106 |
| overloaded | 503 | The server is busy; wait `Retry-After` seconds. | Der Server ist gerade ausgelastet. Versuch es gleich noch mal. | E203 |
| offline | 503 | The media folder is not reachable. | Der Medienordner ist nicht erreichbar. Prüfe, ob die Platte oder das Netzlaufwerk läuft. | E201 |
| tuner_busy | 503 | An HDHomeRun has no free tuner (message "Alle Tuner belegt"); try again when someone stopped watching. | Alle Tuner belegt | E701 |
| live_format_unsupported | 403 | A channel in a picture format this player cannot take (MPEG-2), and video conversion is off. | Läuft in Swiftly Player | E702 |
| external_failed | 502 | An outside service (TMDB, Radarr, ...) failed. | Ein Dienst, den der Server braucht, antwortet nicht. Versuch es später noch mal. | E214 |
| timed_out | 408 | The server took too long and ended the request. | Das hat dem Server zu lange gedauert. Versuch es noch mal. | E204 |
| disk_full | 507 | The disk is full. | Die Platte des Servers ist voll. Ein Admin muss Platz schaffen. | E202 |
| cursor_expired | 410 | The sync cursor is too old; start a full sync. | Der Abgleich ist zu alt. Die App lädt alles neu. | E402 |
| capabilities_unknown | 409 | The server restarted; send the capability profile again. | Der Server wurde neu gestartet. Die App meldet sich gleich noch mal. | E301 |
| internal | 500 | Something went wrong on the server (no detail in the body). | Auf dem Server ist etwas schiefgelaufen. Versuch es noch mal. | E205 |
| request_quota_exceeded | 429 | The account used up its request limit (Swiftly Wish); wait `Retry-After` seconds. | Dein Limit für Anfragen ist erreicht. Später geht es wieder. | E531 |
| request_blocked | 403 | The title is on the block list of Swiftly Wish; it does not lift by itself. | Dieser Titel ist gesperrt und kann nicht angefragt werden. | E532 |
| metadata_off | 409 | Looking up film or music data is off on this server (no TMDB key, MusicBrainz off). | Filmdaten sind aus. Ein Admin kann sie in den Einstellungen anschalten. | E403 |
| music_not_set_up | 404 | Nobody can request music on this server: no Lidarr is connected and on. The routes for Soulseek, Usenet and music import answer the same while the server runs without `SWIFTLY_MUSIC`. The own music library is there as before. | Musik-Anfragen sind auf diesem Server nicht eingerichtet. | E642 |
| music_folder_read_only | 409 | The music folder cannot be written to. | Der Musikordner ist schreibgeschützt. | E643 |
| server_id_locked | 409 | The server id can no longer be changed: devices have signed in. | Die Server-ID lässt sich nicht mehr ändern, weil sich schon Geräte angemeldet haben. | E209 |
| missing_changed | 409 | The list of missing titles an administrator confirmed is another one by now; nothing was removed. Read it again. | Die Liste hat sich geändert. Es wurde nichts entfernt. Sieh sie dir noch mal an. | E406 |
| scan_running | 409 | The library is being read; missing titles can be removed afterwards. | Die Mediathek wird gerade eingelesen. Versuch es danach noch mal. | E405 |
| import_too_large | 403 | An uploaded import is over the size limit. | Der Upload ist größer als das erlaubte Limit. | E213 |
| invite_gone | 410 | An invite link was used already or has expired. | Dieser Einladungslink wurde schon benutzt oder ist abgelaufen. Bitte um einen neuen. | E107 |
| plugin_invalid | 409 | The file is no plugin, or its manifest or code is wrong. | Das ist kein gültiges Plugin. | E811 |
| plugin_too_new | 409 | The plugin was made for a newer server. | Das Plugin braucht eine neuere Version von Swiftly Engine. | E812 |
| plugin_unreachable | 409 | A source of plugins, or the file it names, does not answer. | Die Quelle antwortet nicht. | E813 |
| plugin_expired | 409 | The checked plugin is gone (15 minutes, or a restart), or the `sha256` is another one. Check it again. | Das hat zu lange gedauert. Wähl das Plugin noch mal aus. | E814 |
| plugin_incomplete | 409 | A required setting of the plugin is empty. | Füll erst die Einstellungen des Plugins aus. | E815 |
| plugin_no_list | 409 | There is no list of plugins at the address of a source, or the address is not a public HTTPS one. | Unter dieser Adresse gibt es keine Plugin-Liste. | E816 |
| plugin_changed | 409 | The source gives another file for this version than before, or than its list says. | Die Datei passt nicht zu dieser Version. Frag bei der Quelle nach. | E817 |
| plugin_other_source | 409 | The plugin is installed from another source; only that one updates it. | Das Plugin ist schon aus einer anderen Quelle installiert. Entferne es zuerst. | E818 |
| plugin_no_address | 409 | The address in a setting of a plugin does not exist, or it leads to the server itself. | Diese Adresse ist nicht erreichbar. | E819 |

Also:

- Playback: the `reasons` of a play answer (`container_unsupported`, `video_codec_unsupported`, `audio_codec_unsupported`, `playback_failed`, `resolution_too_high`, `bitrate_too_high`, `hdr_unsupported`, `no_transcoder`, `transcoding_off`, `transcoding_not_allowed`, `audio_track_selected`, `subtitle_extraction`, `subtitle_burn_in`, `not_probed`, `bitrate_unknown`, `dolby_vision_unconvertible`) each have a sentence in `reason_sentence()` (what an app shows next to the reason). When conversion is off, the answer's `message` already carries the sentence.
- `external_failed` names the service in its sentence: Seerr, TMDB (off or silent), MusicBrainz, Radarr, Sonarr, Lidarr, slskd.
- The Seerr-compatible API (`/api/v1`) keeps Seerr's own English wording on purpose, because Seerr apps read it; its codes map to the rows above.
