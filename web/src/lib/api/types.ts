// Wire types of /swiftly/v1 (crates/swiftly-proto/src/v1.rs). Written by hand until ts-rs exports them.
export type Id = string;
export type ItemKind = 'movie' | 'video' | 'series' | 'season' | 'episode' | 'collection' | 'artist' | 'album' | 'track' | 'photo' | 'photo_album' | 'book' | 'audio_book' | 'unknown';
export type LibraryKind = 'movies' | 'shows' | 'music' | 'videos' | 'photos' | 'books' | 'mixed' | 'unknown';

export interface ErrorBody { code: string; message: string; requestId: string }
export interface User { id: Id; name: string; isAdmin: boolean; /** may keep a file */ canDownload?: boolean }
export interface LoginResponse { token: string; user: User; serverId: Id }
export interface System { name: string; serverId: Id; version: string; product: string; apiVersion: string; features: string[]; setupRequired: boolean; setupPending?: boolean; requestsEnabled?: boolean; /** who answers requests */ requestsSource?: 'builtin' | 'seerr' | 'off'; startedAt: number }
export interface Library { id: Id; name: string; kind: LibraryKind; scanState: 'idle' | 'scanning' | 'done' | 'failed' | 'offline' | string; lastScanAt?: number; rev: number; /** files read so far / files found (set while scanning, when the engine knows) */ scanDone?: number; scanTotal?: number }
export interface MediaFile { id: Id; name: string; size: number; container?: string; /** the entry of a version in a folder of its own, when it is not the title asked for */ itemId?: Id; durationMs?: number; /** TODO(engine-field): not sent yet; needed for the Direct Play chip */ videoCodec?: string; audioCodec?: string; /** "1080p", "Director's Cut": set when a title has several files */ versionLabel?: string; /** only the detail call sends them */ streams?: FileStream[] }
export interface FileStream extends PlanStream { width?: number; height?: number; hdrType?: string }
export interface UserData { played: boolean; playCount: number; positionMs: number; /** the version the place belongs to, only when its length is not the title's */ positionFileId?: Id; isFavorite: boolean; lastPlayedAt?: number; unplayedCount?: number; /** what this person gave it, 0 to 10 */ rating?: number }
export interface UserDataPatch { /** null takes it back */ rating?: number | null; played?: boolean; isFavorite?: boolean; positionMs?: number; /** its series is no "next episode" until the person watches more of it */ dismissed?: boolean }
export interface Item {
  id: Id; libraryId: Id; kind: ItemKind; parentId?: Id; title: string; sortTitle: string; originalTitle?: string;
  year?: number; overview?: string; runtimeMs?: number; officialRating?: string; communityRating?: number;
  seasonNumber?: number; episodeNumber?: number; /** the last one of a file with several */ episodeNumberEnd?: number; addedAt: number; modifiedAt: number; rev: number;
  files: MediaFile[]; userData?: UserData;
  /** photos: the date taken (Unix ms, the camera clock read as UTC) */
  premiereAt?: number;
  /** the primary picture's dominant colour, shown while it loads */
  image?: { tag: string; color?: string; blurhash?: string; width?: number; height?: number };
  images?: Record<string, { tag: string; color?: string; blurhash?: string; width?: number; height?: number }>;
  /** the collections (box sets) a title belongs to; only the detail call sends them */
  collections?: { id: Id; title: string }[];
  /** outside ids (`Tmdb`, `Imdb` ...); only the detail call sends them */
  providerIds?: Record<string, string>;
  /** trailers on the net, the best one first; only the detail call sends them */
  remoteTrailers?: NetTrailer[];
  /** the genre names; only the detail call sends them */
  genres?: string[];
  /** fields an administrator edited by hand (detail call, administrators only) */
  lockedFields?: string[];
}
/** `GET /items/{id}/photo`: what the scan read from the file. Every field but the id may be missing. */
export interface PhotoInfo { id: Id; title: string; albumId?: Id; takenAt?: number; cameraMake?: string; cameraModel?: string; orientation?: number; width?: number; height?: number; exposureTime?: number; focalLength?: number; aperture?: number; iso?: number; latitude?: number; longitude?: number }
/** `GET /items/letters`: the A-Z strip of a list in sort-title order; `first` is the offset of a letter's first title. The engine decides (Player rule), the web only draws. */
export interface LetterIndex { shown: boolean; total: number; entries: { letter: string; first: number }[] }
export interface ItemPage { items: Item[]; nextCursor?: string; total: number }
export interface LatestRow { libraryId: Id; name: string; items: Item[] }
/** `mode` and `season` (every episode of the season it stands in, left out when they are very many) only for a series. */
export interface NextEpisode { episode?: Item; mode?: 'start' | 'resume' | 'next'; season?: Item[] }
export interface Home { continueWatching: Item[]; nextUp: Item[]; latest: LatestRow[]; /** titles like one the person watched lately; left out when there are too few */ because?: { id: Id; title: string; items: Item[] }; /** left out while requests are off or a Seerr answers; `pendingAll` only for who may let them through */ requests?: { canRequest: boolean; pending: number; pendingAll?: number }; /** the series of every episode in the first two lists, by the id of the episode; left out when there is none */ series?: Record<Id, { id: Id; title: string; rev: number; images?: Item['images'] }> }
export interface ItemsQuery { libraryId?: Id; /** codes of the sound separated by commas */ audio?: string; parentId?: Id; kind?: string; search?: string; recursive?: boolean; favorite?: boolean; /** one genre name, or several separated by commas (any matches) */ genre?: string; /** started and not finished */ begun?: boolean; /** false: not watched yet */ played?: boolean; /** only titles with a file in 4K */ resolution?: 'uhd'; sort?: 'name' | 'latest' | 'rating' | 'year' | 'watched' | 'random'; /** which random order */ seed?: number; order?: 'asc' | 'desc'; collection?: Id; cursor?: string; limit?: number }

export type PlayMethod = 'direct_play' | 'direct_stream' | 'remux_audio' | 'transcode' | 'needs_player' | 'unknown';
export interface Capabilities { containers: string[]; videoCodecs: string[]; audioCodecs: string[]; subtitles: string[]; maxHeight?: number; maxBitrate?: number; hdr: boolean; dv: boolean; mse?: boolean; swVideo?: boolean; wasmAudio?: boolean; maxSwHeight?: number; displayWidth?: number; displayHeight?: number; eightBitCodecs?: string[]; mkvAudioCodecs?: string[]; streamAudioCodecs?: string[]; streamVideoCodecs?: string[] }
export interface PlanRequest { itemId: Id; fileId?: Id; playSessionId?: string; capabilities?: Capabilities; startMs?: number; audioIndex?: number; subtitleIndex?: number; /** the client's measured line in kbit/s */ maxBitrateKbps?: number; /** only asked, nothing is played for it; needs `playSessionId` */ probe?: boolean; /** ways that did not play here */ failed?: string[]; /** this player can play `levelsUrl` */ levels?: boolean; /** nobody chose a quality: `maxBitrateKbps` is the line and no limit */ automatic?: boolean }
export interface PlanStream { index: number; kind: 'video' | 'audio' | 'subtitle'; codec?: string; language?: string; title?: string; /** audio only */ channels?: number; isDefault: boolean; /** the file flags the track as forced */ isForced?: boolean }
/** The preview sheets of a file: `tileWidth x tileHeight` tiles of `width x height` px per sheet, one tile every `intervalMs`; sheet n = `urlTemplate` with {index} replaced. */
export interface PlanTrickplay { width: number; height: number; tileWidth: number; tileHeight: number; thumbnailCount: number; intervalMs: number; urlTemplate: string }
export interface PlanFont { index: number; name?: string }
/** One chapter of the file: start in ms, the name when the file gives one. */
export interface PlanChapter { startMs: number; name?: string }
export interface PlanResponse { /** the qualities of the film, best first */ levels?: PlanLevel[]; /** one list with all of them */ levelsUrl?: string; /** with an automatic quality: play that list now */ followLine?: boolean; playSessionId: string; capabilitiesId: string; method: PlayMethod; url: string; expiresAt: number; reasons: string[]; /** the audio track the plan plays */ audioIndex?: number; /** the subtitle this person starts with; absent = none */ defaultSubtitleIndex?: number; fileId: Id; container: string; durationMs?: number; startMs: number; streams: PlanStream[]; fonts?: PlanFont[]; /** set by the web player when the method needs an HLS stream */ hls?: string; /** the original and the pre-made levels of this file */ versions?: PlanVersion[]; /** one master with the original and the optimized levels, for the player's own ABR */ ladderUrl?: string; /** `url` is a copy that was made before */ optimized?: boolean; chapters?: PlanChapter[]; trickplay?: PlanTrickplay; /** marked sections (intro, recap, outro ...), ordered by start; always sent */ segments?: PlanSegment[]; /** a film in several files: its files in play order; `startMs`, chapters and segments count inside `fileId` */ parts?: PlanPart[] }
/** One quality of a film: `original` and `file` lie there, `prepared` was made before, `live` is converted while it plays. */
export interface PlanLevel { id: string; kind: 'original' | 'file' | 'prepared' | 'live'; name: string; width?: number; height?: number; bitrateKbps: number; hdr?: boolean; fileId?: Id }
export interface PlanPart { fileId: Id; partNo: number; durationMs: number; offsetMs: number }
export interface PlanSegment { kind: 'intro' | 'recap' | 'outro' | 'preview' | 'commercial' | 'unknown'; startMs: number; endMs: number }
export interface PlanVersion { id: string; kind: 'original' | 'optimized'; height?: number; bitrateKbps?: number }
export type RequestStateName = 'pending' | 'approved' | 'processing' | 'partially_available' | 'available' | 'declined' | 'failed';
/** Requested, and not out yet: the day it comes out (`yyyy-mm-dd`), `null` while nobody knows it. */
export interface NotOut { on: string | null }
export interface RequestRow { id: Id; /** brought along from a Seerr, and not known to have arrived after the move */ imported?: boolean; /** its page here, once the library has the title and this person may open it */ itemId?: Id; updatedAt?: number; /** who asked */ userId?: Id; /** their name, for who may approve */ userName?: string; /** beside the name: they have a picture */ hasAvatar?: boolean; kind: 'movie' | 'tv'; state: RequestStateName; title: string; year?: number; poster?: string | null; tmdbId: number; progress?: number | null; error?: string | null; is4k?: boolean; profileId?: number | null; rootFolder?: string | null; createdAt: number; /** nothing of it is out yet */ notOut?: NotOut | null; /** when it was last searched for (Unix ms), while nothing of it loads */ searchedAt?: number; /** an administrator said that is all of it */ completed?: boolean; seasons: { season: number; state: string; episodes: number; notOut?: NotOut | null }[] }
export interface RequestRights { perm?: number; request: boolean; request4k: boolean; autoApprove: boolean; manage: boolean; advanced: boolean; quotaMovies?: number; quotaSeries?: number; quotaDays: number; /** what is left of the limits; without one there is nothing */ left?: { movies?: number; series?: number; seasons?: number }; /** may ask an administrator to delete a title */ askDelete?: boolean }
/** A wish for a title to be deleted. `people`: only for who manages requests; `seasons` empty = all of it; `answer`: why not. */
export interface Deletion {
  id: string; itemId: string; kind: 'movie' | 'tv' | 'artist' | 'album' | 'track'; tmdbId: number | null; title: string; /** whose album or song it is */ artist?: string; year: number | null;
  state: 'open' | 'deleted' | 'declined' | 'withdrawn';
  seasons: number[]; own: boolean; reason: string | null; answer: string | null; createdAt: number; updatedAt: number;
  people?: { userId: string; userName: string; hasAvatar: boolean; seasons: number[]; reason: string | null; createdAt: number }[];
}
/** What the administrator sees before a yes to deleting music. */
/** `with`: what Lidarr deletes beside it, by name. `more`: there are files the reader may not see; they stay. */
export interface DeletionFiles { fingerprint: string; files: { path: string; bytes: number; goes: boolean; why?: string; with?: string[] }[]; more?: boolean }
export interface DiscoverCard { kind: 'movie' | 'tv'; tmdbId: number; title: string; year?: number; poster?: string | null; overview?: string | null; rating?: number | null; /** `yyyy-mm-dd`, may lie ahead */ releaseDate?: string; inLibrary: boolean; onWatchlist?: boolean; request?: { /** only for who may open it */ id?: Id; state: RequestStateName; /** only of what one number can speak for */ progress?: number | null; error?: string | null; notOut?: NotOut | null } | null }
/** A tile of `GET /discover/rows/{id}`; the server decides how it is marked. */
export interface DiscoverItem { kind: string; tmdbId?: number; title: string; year?: number; poster?: string; status: 'none' | 'requested' | 'pending' | 'available' | 'partial'; requestId?: Id; onWatchlist?: boolean; notOut?: NotOut | null }
/** One page of a row; `nextPage` is absent at its end, and `edition` goes along with it. */
export interface DiscoverRow { id: string; items?: DiscoverItem[]; nextPage?: number; edition?: number }
/** A streaming service in the country of the server; `logo` is a path for the engine's picture route. */
export interface StreamService { id: number; name: string; logo?: string }
/** What one season is (`seasonStatus`): a client shows every season on one list. */
export interface SeasonStatus { season: number; episodes: number; aired: number; have: number; airDate?: string; status: 'available' | 'partial' | 'requested' | 'pending' | 'upcoming' | 'none'; asked?: boolean }
export interface DiscoverDetail { card: DiscoverCard; request?: { id?: Id; state: RequestStateName; notOut?: NotOut | null } | null; seasonStatus?: SeasonStatus[]; seasons: { number: number; episodes: number }[]; seasonsHave: { season: number; episodes: number }[]; inLibrary: boolean; /** its page here, once the library has the title and this person may open it */ itemId?: Id; /** the film is here only in 4K: HD can be asked for */ only4k?: boolean; onWatchlist?: boolean; /** no Radarr or Sonarr for it yet: a request is kept and waits */ waitsForService?: boolean; options?: { partialSeasons: boolean; specials: boolean }; /** what the page of the title shows; a Seerr sends none of it */ backdrop?: string; runtimeMinutes?: number; genres?: string[]; certification?: string; people?: TitlePerson[]; remoteTrailers?: NetTrailer[] }
/** A trailer on the net, only linked to. */
export interface NetTrailer { url: string; name?: string; language?: string }
/** One episode of the catalogue, here or not (`GET /discover/tv/{id}/season/{season}`); `still` is a path for the engine's picture route. */
export interface SeasonEpisode { number: number; title: string; overview?: string; airDate?: string; runtimeMinutes?: number; still?: string }
/** Somebody of a title of the catalogue; `id` is TMDB's. */
export interface TitlePerson { id: number; name: string; kind: 'director' | 'actor'; role?: string; profile?: string }
/** `GET /discover/person/{id}`: who, and their titles; parts and work behind the camera apart. */
export interface PersonFilms { person: { id: number; name: string; biography?: string | null; birthday?: string | null; profile?: string | null; knownFor?: string | null }; cast: DiscoverCard[]; crew: DiscoverCard[] }
export interface FoundPerson { id: number; name: string; profile?: string | null }
export interface Person { id: Id; name: string; kind: string; role?: string; imageTag?: string; /** not of the library: `id` is TMDB's and `profile` the picture there */ outside?: boolean; profile?: string | null }
export interface PersonDetail { id: Id; /** absent for a person read from an NFO file */ tmdbId?: number; name: string; overview?: string; birthDate?: number; imageTag?: string; credits: Item[] }

/** What an extra is (`GET /items/{id}/extras`); a kind this web does not know arrives as `unknown`. */
export type ExtraKind = 'trailer' | 'behind_the_scenes' | 'deleted_scene' | 'featurette' | 'interview' | 'scene' | 'short' | 'clip' | 'other' | 'unknown';
/** A trailer, featurette or other extra; `id` plays through the normal play route. */
export interface Extra { id: Id; kind: ExtraKind; title: string; runtimeMs?: number; image?: { tag: string; color?: string; blurhash?: string } }

/** One genre of a library's films or series and how many titles carry it. */
export interface GenreCount { name: string; count: number }

/** A sentence of the delete routes comes with a code, and with what it names (table in docs/API.md). */
export interface Coded { code: string | null; values: Record<string, unknown> | null }
/** A file that stays beside what is deleted, and why. */
export interface DeleteStays extends Coded { name: string; text: string }
/** One thing of `GET /items/{id}/delete-preview` that can be ticked: a version of a film, a season in one version. */
export interface DeletePart extends Coded {
  id: string; season: number | null; quality: 'hd' | '4k'; picture: 'hd' | '4k' | null; service: string | null; way: 'radarr' | 'sonarr' | 'engine' | null;
  files: number; episodes: number; bytes: number; downloads: { name: string; bytes: number; progress: number }[]; requests: number;
  /** A request over several seasons stands at each of them. */
  requestIds: string[];
  /** It is ticked at the service; a part can be nothing but that. */
  watched?: boolean;
  /** The service searches for it right now. Missing from an older engine. */
  searching?: boolean;
  possible: boolean; why: string | null; stays: DeleteStays[];
  /** Everything that can go with this part. Missing from an engine older than the list. */
  list?: DeleteFile[];
}
/** One file that goes with a part, or a folder of preview pictures (`count` null). `needsTick`: the person has to confirm it by itself.
 * `onlyWith`: it goes only when all of these parts are chosen (a double episode); it stands in the list of each of them.
 * `extra`: in a folder like `extras`, and no episode Sonarr has; all of these stand in one line that unfolds.
 * `trailer`: a video elsewhere that only its name calls one. */
export interface DeleteFile { id: string; path: string; kind: DeleteKind; needsTick: boolean; bytes: number | null; count: number | null; onlyWith?: string[] | null; extra?: boolean; trailer?: boolean }
/** An app shows one it does not know as `other`. */
export type DeleteKind = 'video' | 'subtitle' | 'picture' | 'nfo' | 'season_info' | 'other' | (string & {});
/** `running`: this title is being deleted right now; nothing can be ticked, ask again in a moment. */
export interface DeletePreview extends Coded { fingerprint: string; item: { id: Id; kind: 'movie' | 'series'; title: string; year?: number | null }; running: boolean; possible: boolean; why: string | null; parts: DeletePart[] }
/** What went and what did not. Only `done` means deleted. */
export interface DeleteAnswer extends Coded {
  done: boolean; text: string | null;
  parts: ({ id: string; season: number | null; quality: 'hd' | '4k'; files: number; bytes: number; left: number; why: string | null } & Coded)[];
  stays: DeleteStays[]; requests: number; downloads: number; itemGone: boolean;
  /** What went, seen on the disk. `listed` false: it was not in the list, which must not happen. */
  gone: { path: string; kind: DeleteKind; listed: boolean }[];
  /** What was confirmed and still lies there. */
  left: ({ path: string; kind: DeleteKind; text: string } & Coded)[];
}
