// Music: the routes of /swiftly/v1/music* (crates/engine-api-swiftly/API.md, "Music"), the music requests and the admin drop import.
// The server decides sort ids, labels, what a browser plays and what is lossless; the web only shows it.
import { ApiError, api, call, csrf, qs, sendKeepalive } from './core';
import type { NotOut, RequestStateName } from './types';

export interface MusicCover { itemId: string; tag: string; blurhash?: string; color?: string }
export interface MusicSummary { available: boolean; libraries: { id: string; name: string }[]; artistCount: number; albumCount: number; trackCount: number }
export interface ArtistCard { id: string; name: string; sortName: string; albumCount: number; trackCount: number; cover?: MusicCover; isFavorite: boolean; addedAt: number; mbid?: string }
export interface AlbumCard { id: string; title: string; sortTitle: string; artist?: { id: string; name: string }; year?: number; trackCount: number; durationMs?: number; cover?: MusicCover; isFavorite: boolean; addedAt: number; mbid?: string; /** album, ep or single, where the server can tell */ kind?: string }
export type BrowserSupport = 'all' | 'limited' | 'none';
export interface TrackFormat { fileId: string; container: string; codec?: string; bitrateKbps?: number; sampleRateHz?: number; channels?: number; bitDepth?: number; lossless: boolean; sizeBytes: number; browserSupport: BrowserSupport }
export interface TrackRow { id: string; title: string; album?: { id: string; name: string }; artist?: { id: string; name: string }; /** everyone on it; `id` is missing for a name without a page */ artists?: { id?: string; name: string }[]; albumArtist?: { id: string; name: string }; hasLyrics?: boolean; discNumber: number; trackNumber: number; year?: number; durationMs?: number; cover?: MusicCover; isFavorite: boolean; played: boolean; playCount: number; format?: TrackFormat }
export interface MusicPage<T> { items: T[]; total: number; nextCursor?: string; sort: string; sorts: { id: string; label: string }[] }
/** Who took the artist's picture and wrote the text: both licences ask for it to be named. */
export interface OverviewSource { name: string; url: string; license: string }
export interface PictureCredit { author?: string; license: string; sourceUrl: string }
export interface ArtistPage { artist: ArtistCard; overview?: string; overviewSource?: OverviewSource; pictureCredit?: PictureCredit; genres: string[]; albums: AlbumCard[]; totalDurationMs: number; topTracks?: TrackRow[]; trackCount?: number }
export interface PlaylistCard { id: string; name: string; trackCount: number; durationMs: number; cover?: MusicCover; updatedAt: number }
/** `tracks[i]` stands at the place `entryIds[i]` names. */
export interface MusicPlaylist { playlist: PlaylistCard; tracks: TrackRow[]; entryIds: string[]; /** there are more behind this entry */ nextAfter?: string; /** some came from a file: others of it may be missing */ imported?: boolean }
/** Every rail of Start in one answer. */
export interface MusicHome { summary: MusicSummary; recentlyHeard: AlbumCard[]; recentlyPlayed: AlbumCard[]; added: AlbumCard[]; frequent: AlbumCard[]; random: AlbumCard[]; playlists: PlaylistCard[]; favourites: { total: number; tracks: TrackRow[] }; genres: string[]; mixes: MixCard[] }
export interface AlbumPage { album: AlbumCard; overview?: string; genres: string[]; tracks: TrackRow[]; discs: { number: number; trackCount: number; durationMs: number }[]; discCount: number; trackCount: number; totalDurationMs: number; lossless: boolean }
export interface MusicSearch { artists: ArtistCard[]; albums: AlbumCard[]; tracks: TrackRow[]; playlists?: PlaylistCard[] }
export type RepeatMode = 'off' | 'all' | 'one';
export interface QueueState { trackIds: string[]; index: number; positionMs: number; shuffle: boolean; repeat: RepeatMode; updatedAt: number; currentTrackId?: string; tracks: TrackRow[] }
export interface AudioPlan { trackId: string; playSessionId: string; fileId: string; method: 'direct_play' | 'needs_player' | 'unknown'; canPlayInBrowser: boolean; reasons: string[]; url?: string; expiresAt: number; supportsRange: boolean; mime: string; container: string; codec?: string; bitrateKbps?: number; sampleRateHz?: number; channels?: number; lossless: boolean; durationMs?: number; sizeBytes: number; startMs: number; message?: string; messageKey?: string }
export interface LyricLine { startMs?: number; text: string }
export interface TrackLyrics { trackId: string; synced: boolean; lines: LyricLine[] }
export interface NewRelease { mbid: string; title: string; artist?: string; artistMbid: string; primaryType?: string; releasedOn: string; coverUrl: string }
export interface NewReleases { title: string; available: boolean; partial: boolean; since: string; items: NewRelease[]; /** MusicBrainz is throttling: the row is empty for now, ask again after this many seconds */ retryAfterSecs?: number }

/** `cover`: the library's own picture (artist in the library); `pictureUrl`: the engine's own route for the others (204 = none, the letter stays). */
export interface TopArtist { mbid: string; name: string; listenCount: number; inLibrary: boolean; cover?: MusicCover; pictureUrl?: string }
/** Sitewide charts ("Beliebte Künstler"); `available: false` or no items: the row stays away, never an error. */
export interface TopArtists { title: string; available: boolean; items: TopArtist[] }

export type MusicRequestKind = 'artist' | 'album' | 'track';
/** Where a requested song comes from. `otherSongs`: 0 is the song alone, more is how many others come with it and stay. */
export interface SongFrom { releaseGroup: string; releaseTitle: string; /** `Single`, `EP`, `Album` */ primaryType?: string | null; otherSongs: number; coverUrl: string }
export interface MusicRequest { area: 'music'; id: string; kind: MusicRequestKind; mbid: string; title: string; artist?: string; /** of an album, once it is known: `Album`, `EP`, `Single` */ primaryType?: string; state: RequestStateName; userId: string; /** only for who manages the requests */ userName?: string; /** only while an album comes through Usenet, and for an artist: how many of its albums are in the library */ percent?: number; /** how far the download of an album is, under the name films use (`withProgress`) */ progress?: number; approvedBy?: string; error?: string; /** nothing of it is out yet */ notOut?: NotOut | null; /** when it was last searched for (Unix ms), while nothing of it loads */ searchedAt?: number; /** why nothing comes; unknown codes are ignored */ errorCode?: string; /** of a song, until `songFrom` is known */ coverUrl?: string; /** only of a song (`kind: 'track'`), once it is known */ songFrom?: SongFrom; createdAt: number; updatedAt: number }
export interface MusicRights { perm: number; request: boolean; autoApprove: boolean; manage: boolean; view: boolean; quotaAlbums?: number | null; quotaDays?: number; quotaInherit?: boolean; /** what is left of the limit; without one there is nothing */ left?: { albums: number } }
export interface MbArtist { mbid: string; name: string; disambiguation?: string; country?: string }
export interface MbAlbum { mbid: string; title: string; artist?: string; artistMbid?: string; primaryType?: string; /** `Live`, `Compilation`, `Soundtrack`, ...; missing for a plain studio release */ secondaryTypes?: string[]; year?: number; /** the whole day, where it is known; may lie ahead */ releaseDate?: string; coverUrl: string }

/** `id` is missing where somebody else asked: only that and how it stands is known. */
export interface RequestRef { id?: string; state: RequestStateName }
/** Hits of the outside catalogue with what this server knows about them. */
export interface OutAlbum extends MbAlbum { inLibrary: boolean; requested?: RequestRef | null; libraryAlbumId?: string }
export interface OutArtist extends MbArtist { inLibrary: boolean; requested?: RequestRef | null; libraryArtistId?: string }
export interface OutAlbumPage { album: OutAlbum; tracks: { /** recording; without one the song cannot be asked for alone */ mbid?: string | null; disc: number; number: number; title: string; durationMs?: number | null; inLibrary?: boolean; requested?: RequestRef | null }[]; inLibrary: boolean; /** one of its songs can be asked for alone */ singleSongs?: boolean; request?: RequestRef | null }
/** `partial`: only some of the albums. `retryAfterSecs`: ask again then, the rest is on its way. */
export interface OutArtistPage { artist: OutArtist; albums: OutAlbum[]; partial?: boolean; retryAfterSecs?: number }
/** `partial`: some kinds still come. */
export interface OutSearch { artists: OutArtist[]; albums: OutAlbum[]; partial?: boolean; retryAfterSecs?: number }

/** Somebody on a song that is not here: `libraryArtistId` leads to their page here, `mbid` to the one outside. */
export interface OutPerson { mbid?: string; name: string; libraryArtistId?: string }
/** What the button of a song asks for: the song itself, or the release it is on. */
export interface SongAsk { kind: MusicRequestKind; mbid: string; title: string; artist?: string; type?: string; year?: number }
/** A song of the charts, of an artist or of the search. `track`: it is here and plays. Without `ask` nobody looked yet what brings it (`outSong`). */
export interface OutSong { mbid: string; title: string; artists: OutPerson[]; durationMs?: number; coverUrl?: string; /** when the first one is missing */ coverFallbackUrl?: string; track?: TrackRow; ask?: SongAsk; requested?: RequestRef | null; /** another release with it was asked for already */ coming?: { title: string; state: RequestStateName }; libraryAlbumId?: string }
/** A row from outside. `available` false: switched off. `away`: nobody answers. `retryAfterSecs`: on its way, ask again. */
export interface OutRow<T> { available: boolean; /** what is known so far */ partial?: boolean; away?: boolean; retryAfterSecs?: number; items: T[] }
/** `because`: whom of the person's artists this one is close to. */
export interface NearArtist { mbid: string; name: string; disambiguation?: string; inLibrary: boolean; libraryArtistId?: string; cover?: MusicCover; pictureUrl?: string; because?: { id: string; name: string } }
export type ChartRange = 'week' | 'month' | 'year' | 'all_time';

export interface DropResult { library: string; folder: string; accepted: { name: string; bytes: number }[]; refused: { name: string; reason: string }[]; scanStarted: boolean }

/** A radio seed is an item id, or `genre:<name>` for a radio of one genre. */
export const genreSeed = (name: string): string => `genre:${name}`;
export const radioGenre = (seed: string): string | undefined => (seed.startsWith('genre:') ? seed.slice(6) : undefined);
export type MixKind = 'favourites' | 'rediscover' | 'new' | 'genre' | 'artist' | 'decade' | 'weekly';
export interface MixCard { id: string; kind: MixKind; genre?: string; artist?: string; /** First year of a decade mix (1990). */ decade?: number; trackCount: number; cover?: MusicCover }

/** The percent of an album stands where the words look for it. That of an artist counts albums and is no download. */
export const withProgress = (r: MusicRequest): MusicRequest => (r.percent === undefined || r.kind === 'artist' ? r : { ...r, progress: r.percent });

export const musicApi = {
  /** A radio from a track, album or artist; `exclude` is what played lately (the server never repeats it). */
  musicRadio: (seed: string, exclude: string[] = [], limit = 40) => {
    const genre = radioGenre(seed);
    return call<{ tracks: TrackRow[] }>('GET', `/music/radio${qs({ seed: genre === undefined ? seed : undefined, genre, exclude: exclude.join(','), limit })}`).then((r) => r.tracks);
  },
  /** Today's mixes "Für dich" (empty: the row stays hidden). */
  musicMixes: () => call<{ mixes: MixCard[] }>('GET', '/music/mixes').then((r) => r.mixes),
  musicMix: (id: string) => call<{ tracks: TrackRow[] }>('GET', `/music/mixes/${encodeURIComponent(id)}`).then((r) => r.tracks),
  musicHome: () => call<MusicHome>('GET', '/music/home'),
  musicPlaylists: () => call<{ playlists: PlaylistCard[] }>('GET', '/music/playlists').then((r) => r.playlists),
  /** Who sounds alike, and the albums of others the artist is heard on. */
  musicRelated: (id: string) => call<{ similar: ArtistCard[]; appearsOn: AlbumCard[] }>('GET', `/music/artists/${id}/related`),
  /** All of it, or a part: `limit` songs, or those behind the entry `after`. */
  musicPlaylist: (id: string, part: { limit?: number; after?: string } = {}) => call<MusicPlaylist>('GET', `/music/playlists/${id}${qs(part)}`),
  musicSummary: () => call<MusicSummary>('GET', '/music'),
  musicArtists: (q: { sort?: string; q?: string; genre?: string; cursor?: string; limit?: number } = {}) => call<MusicPage<ArtistCard>>('GET', `/music/artists${qs(q)}`),
  musicArtist: (id: string) => call<ArtistPage>('GET', `/music/artists/${id}`),
  musicAlbums: (q: { sort?: string; q?: string; genre?: string; artistId?: string; favorite?: boolean; cursor?: string; limit?: number } = {}) => call<MusicPage<AlbumCard>>('GET', `/music/albums${qs(q)}`),
  musicAlbum: (id: string) => call<AlbumPage>('GET', `/music/albums/${id}`),
  musicTracks: (q: { albumId?: string; artistId?: string; sort?: string; q?: string; genre?: string; favorite?: boolean; cursor?: string; limit?: number } = {}) => call<MusicPage<TrackRow>>('GET', `/music/tracks${qs(q)}`),
  /** Plain or synced lines; no lyrics is `lines: []`. */
  trackLyrics: (id: string, signal?: AbortSignal) => call<TrackLyrics>('GET', `/music/tracks/${id}/lyrics`, undefined, {}, signal),
  musicGenres: () => call<{ genres: string[] }>('GET', '/music/genres').then((r) => r.genres),
  musicSearch: (q: string, signal?: AbortSignal, limit = 10) => call<MusicSearch>('GET', `/music/search${qs({ q, limit })}`, undefined, {}, signal),
  musicQueue: () => call<QueueState>('GET', '/music/queue'),
  putMusicQueue: (b: { trackIds: string[]; index?: number; positionMs?: number; shuffle?: boolean; repeat?: RepeatMode }) => call<QueueState>('PUT', '/music/queue?tracks=false', b),
  patchMusicQueue: (b: { index?: number; positionMs?: number; shuffle?: boolean; repeat?: RepeatMode }) => call<QueueState>('PATCH', '/music/queue?tracks=false', b),
  /** The same saves, sent so they survive a closing page. */
  putMusicQueueKeepalive: (b: { trackIds: string[]; index?: number; positionMs?: number; shuffle?: boolean; repeat?: RepeatMode }) => sendKeepalive('PUT', '/music/queue?tracks=false', b),
  patchMusicQueueKeepalive: (b: { index?: number; positionMs?: number; shuffle?: boolean; repeat?: RepeatMode }) => sendKeepalive('PATCH', '/music/queue?tracks=false', b),
  clearMusicQueue: () => call<void>('DELETE', '/music/queue'),
  /** Direct Play or "needs another player": the server never converts music. */
  trackPlan: (id: string, startMs = 0) => call<AudioPlan>('POST', `/music/tracks/${id}/plan`, { startMs }),
  newReleases: (days = 90, limit = 20) => call<NewReleases>('GET', `/music/discover/new-releases${qs({ days, limit })}`),

  topArtists: () => call<TopArtists>('GET', '/music/discover/top-artists'),

  musicRights: () => call<MusicRights>('GET', '/music/requests/rights'),
  musicRequests: (mine = true) => call<{ requests: MusicRequest[] }>('GET', `/music/requests${qs({ mine, limit: 100 })}`).then((r) => r.requests.map(withProgress)),
  musicRequest: (kind: MusicRequestKind, mbid: string, title: string, artist?: string, coverUrl?: string) => call<MusicRequest>('POST', '/music/requests', { kind, mbid, title, ...(artist ? { artist } : {}), ...(coverUrl ? { coverUrl } : {}) }).then(withProgress),
  musicWithdraw: (id: string) => call<void>('DELETE', `/music/requests/${id}`),
  musicApprove: (id: string) => call<MusicRequest>('POST', `/music/requests/${id}/approve`, {}).then(withProgress),
  musicDecline: (id: string, reason?: string) => call<MusicRequest>('POST', `/music/requests/${id}/decline`, reason ? { reason } : {}).then(withProgress),
  /** Who manages lets it be searched for once more: it failed, or nobody had it. */
  musicRetry: (id: string) => call<MusicRequest>('POST', `/music/requests/${id}/retry`, {}).then(withProgress),
  outMusicSearch: (q: string, signal?: AbortSignal, parts = false) => call<OutSearch>('GET', `/music-requests/search${qs({ q, ...(parts ? { parts } : {}) })}`, undefined, {}, signal),

  outAlbum: (mbid: string) => call<OutAlbumPage>('GET', `/music-requests/albums/${mbid}`),
  outArtist: (mbid: string) => call<OutArtistPage>('GET', `/music-requests/artists/${mbid}`),

  outCharts: (range: ChartRange = 'week', limit = 50) => call<OutRow<OutSong>>('GET', `/music-requests/charts${qs({ range, limit })}`),
  outSuggestions: () => call<OutRow<NearArtist>>('GET', '/music-requests/suggestions'),
  /** `parts`: answers with the first ones and says that more follow. */
  outSongs: (q: string, signal?: AbortSignal, parts = false) => call<OutRow<OutSong>>('GET', `/music-requests/songs${qs({ q, parts: parts || undefined })}`, undefined, {}, signal),
  outSong: (mbid: string) => call<OutSong>('GET', `/music-requests/songs/${mbid}`),
  /** `parts`: answers at once with what is known; without it once the songs are there. */
  outPopular: (mbid: string, parts = true) => call<OutRow<OutSong>>('GET', `/music-requests/artists/${mbid}/songs${parts ? '?parts=true' : ''}`),
  outSimilar: (mbid: string) => call<OutRow<NearArtist>>('GET', `/music-requests/artists/${mbid}/similar`),
  /** Who an artist of the library or a guest is outside. */
  outPerson: (id: string) => call<{ mbid: string | null }>('GET', `/music-requests/people/${id}`),

  /** Music apps may sign in with the normal password (a sealed copy is kept; off deletes all copies). */
  appsPassword: () => call<{ enabled: boolean }>('GET', '/admin/music/apps-password'),
  setAppsPassword: (enabled: boolean) => call<{ enabled: boolean }>('PUT', '/admin/music/apps-password', { enabled }),
  importCap: () => call<{ maxMb: number }>('GET', '/admin/music/import'),
  /** Admin drop import: a zip and/or loose audio files; a part's name may carry a relative folder. */
  dropImport: async (library: string, files: File[], signal?: AbortSignal): Promise<DropResult> => {
    const form = new FormData();
    for (const f of files) form.append('files', f, f.webkitRelativePath || f.name);
    let res: Response;
    try {
      res = await fetch(api(`/admin/music/import${qs({ library })}`), { method: 'POST', body: form, credentials: 'same-origin', headers: { 'x-csrf-token': csrf() }, signal });
    } catch (e) {
      if (signal?.aborted) throw e;
      throw new ApiError('offline', 'The server did not answer.');
    }
    if (!res.ok) {
      const e = (await res.json().catch(() => null)) as { code?: string; message?: string } | null;
      throw new ApiError(res.status >= 502 ? 'offline' : 'server', e?.message ?? `HTTP ${res.status}`, e?.code ?? '');
    }
    return (await res.json()) as DropResult;
  }
};
