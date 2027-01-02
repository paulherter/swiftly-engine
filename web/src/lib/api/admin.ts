// The admin routes of /swiftly/v1 (crates/engine-api-swiftly/src/admin.rs). Administrator only.
import { call, qs, sendFile } from './core';
import { inviteApi } from './invite';
import type { RequestRow } from './types';
import type { MusicRightsView } from '#lib/music-rights';

export interface PlayingNow {
  id: string; user: string; device: string; client: string; ip?: string | null; itemId: string; /** the primary picture's tag; absent when the item has none (then no picture is asked for) */ imageTag?: string | null; hasBackdrop?: boolean;
  title: string; episodeTitle?: string | null; year?: number | null; season?: number | null; episode?: number | null; artist?: string | null; album?: string | null;
  positionMs: number; runtimeMs?: number | null; paused: boolean; method?: 'DirectPlay' | 'DirectStream' | 'Transcode' | null;
}
/** From where a film stands under "Weiterschauen": the value and all there are (`30s`, `5%`). */
export interface ResumeFrom { from: string; choices: string[] }
export interface Overview { counts: { movies: number; series: number; tracks: number }; playing: PlayingNow[]; /** devices that watch a channel; they are not in `playing` */ liveTv?: number }
/** one mosaic tile: `imageTag` is null/absent when the item has no primary picture (then none is asked for) */
export interface LibrarySample { id: string; title: string; imageTag?: string | null }
export interface AdminLibrary { id: string; name: string; kind: string; count: number; /** Its paths as the server sees them. Missing on older servers. */ folders?: string[]; sample: string[]; samples?: LibrarySample[]; scanState: string }
/** A title whose files are gone; a series, season or album stands for the `parts` episodes or tracks in it. */
export interface MissingTitle { id: string; kind: string; title: string; year: number | null; /** the series or album of a single part */ within: string | null; missingSince: number; parts: number; /** changed by hand */ edited: boolean; /** in a collection somebody made */ collected: boolean }
/** `stamp` stands for the whole list; a removal sends it back. */
export interface MissingTitles { total: number; stamp: string; titles: MissingTitle[] }
/** `id` = this one sign-in (absent on an older server: then it cannot be ended alone). */
export interface PersonDevice { id?: string; name: string; app: string; lastSeenAt: number }
export interface Person {
  id: string; name: string; isAdmin: boolean; isDisabled: boolean; enableMediaPlayback: boolean; enableTranscoding: boolean;
  enableRemoteAccess: boolean; parentalRating?: string | null; lastLoginAt?: number | null; devices: PersonDevice[];
  /** Has not set a password yet. Missing on older servers. */
  passwordMissing?: boolean;
  /** Left out of the list on the sign-in page (often so after a move from Jellyfin); the name still signs in. */
  isHidden?: boolean;
  hasAvatar?: boolean;
  /** `null` = every library; a list = only these. */
  libraries: string[] | null;
  /** Jugendschutz: item groups hidden while unrated (`Movie`, `Series`, `Music`, ...). */
  blockUnratedItems: string[];
  blockedTags: string[];
  allowedTags: string[];
  accessSchedules: Schedule[];
  enableContentDownloading: boolean;
  enableContentDeletion: boolean;
  enableLiveTvAccess: boolean;
  enableLiveTvManagement: boolean;
  /** Devices signed in at once; 0 = no limit. */
  maxActiveSessions: number;
  /** Wrong passwords before a 15 minute lock; -1 = never. */
  loginAttemptsBeforeLockout: number;
  /** Unix ms while sign-in is locked after wrong passwords. */
  lockedUntil?: number | null;
  /** Bits per second away from home; 0 = the original quality. */
  remoteBitrateLimit: number;
  /** Watching together. Missing on older servers. */
  syncPlayAccess?: 'CreateAndJoinGroups' | 'JoinGroups' | 'None';
}
/** One time window: `day` is `Monday`..`Sunday`, `Everyday`, `Weekday` or `Weekend`; minutes since midnight (0 to 1440). */
export interface Schedule { day: string; startMinute: number; endMinute: number }
export type PolicyPatch = Partial<Pick<Person, 'isDisabled' | 'isHidden' | 'enableMediaPlayback' | 'enableTranscoding' | 'enableRemoteAccess' | 'blockUnratedItems' | 'blockedTags' | 'allowedTags' | 'accessSchedules' | 'enableContentDownloading' | 'enableContentDeletion' | 'enableLiveTvAccess' | 'enableLiveTvManagement' | 'maxActiveSessions' | 'loginAttemptsBeforeLockout' | 'remoteBitrateLimit' | 'syncPlayAccess'>> & { /** the zone the hours of everybody run in */ timeZone?: string; parentalRating?: string; libraries?: string[]; allLibraries?: boolean };

export interface NowJob { user: string; title: string | null; kind: string; reason: string | null; speed: number | null; runningSecs: number }
/** The admin switch for requests; `requestsEnabled` is what the apps read: switch on, and searching and requesting can work. `missing` says what is not there. */
export type RequestSource = 'seerr' | 'builtin' | 'off';
export type RequestsMissing = 'seerr' | 'arr' | 'radarr' | 'sonarr' | 'tmdb' | 'tmdbRestart' | 'tmdbOwnRefused' | 'tmdbRefused';
export interface RequestsSwitch { missing?: RequestsMissing[]; source: RequestSource; enabled: boolean; connected: boolean; requestsEnabled: boolean; sources: { id: RequestSource; label: string; subtitle?: string }[] }
/** `GET /admin/request-quota`: what users without an own quota get; `null` = no limit. */
export interface QuotaDefaults { movies: number | null; series: number | null; seasons: number | null; days: number }
/** `GET /admin/request-auto-approve`: which requests go straight to Radarr/Sonarr. */
export interface AutoApprove { movie: boolean; tv: boolean; movie4k: boolean; tv4k: boolean }
/** One override rule (`GET /admin/request-overrides`): conditions are AND, values inside a list are OR. */
// Music sources (crates/engine-api-swiftly/src/music_requests.rs): Soulseek (slskd), Lidarr, Usenet, the wanted list and the quarantine.
export interface SlskdView { url: string; apiKey: string; downloadsDir: string; mode: 'fallback' | 'primary'; formats: string[]; minSpeedKib: number; enabled: boolean }
export interface SlskdInput { url: string; apiKey?: string; downloadsDir: string; mode: 'fallback' | 'primary'; formats: string[]; minSpeedKib: number; enabled: boolean }
export interface SlskdProbe { status: { version: string; connected: boolean; loggedIn: boolean; username?: string | null }; downloadsDirOk?: boolean | null }
export interface LidarrView { url: string; apiKey: string; qualityProfileId: number; metadataProfileId: number; rootFolder: string; monitor: string; monitorNewItems: string; enabled: boolean; /** the artist gets the name of who asked as a tag */ tagRequests?: boolean }
export interface LidarrInput { url: string; apiKey?: string; qualityProfileId: number; metadataProfileId: number; rootFolder: string; monitor: string; monitorNewItems: string; enabled: boolean; tagRequests?: boolean }
/** The chart the library keeps by itself; `range: null` = off. `note` says why nothing more comes right now. */
export interface KeptCharts { range: 'week' | 'month' | 'year' | null; count: number; qualityProfileId: number | null; brought: number; note?: string }
export interface LidarrProbe { status: { app: string; version: string }; qualityProfiles: { id: number; name: string }[]; metadataProfiles: { id: number; name: string }[]; rootFolders: { id: number; path: string; freeSpace?: number | null }[] }
export interface WantedRow { requestId: string; title: string; artist?: string | null; stage: 'wanted' | 'downloading' | 'imported'; attempts: number; nextAttemptAt?: number | null; reason: string; note: string; user?: string | null }
export interface AcoustStatus { keySet: boolean; fingerprintsPossible: boolean; problem: 'bad_key' | 'unreachable' | null; matched: number; unsure: number; noMatch: number; failed: number; skipped: number }
export interface AcoustUnsure { fileId: string; fileName: string; score: number; title: string; artist: string; album?: string | null; recordingId: string; releaseId?: string | null }
export interface QuarantineRow { id: string; requestId: string; title: string; artist?: string | null; reason: string; note: string; user?: string | null; files: number; at: number }
export type UsenetProblem = 'unreachable' | 'bad_key' | 'error';
export interface UsenetView { prowlarrUrl: string; prowlarrApiKey: string; sabUrl: string; sabApiKey: string; completeDir: string; category: string; formats: string[]; afterTries: number; enabled: boolean; /** what the last call to the service came back with */ prowlarrProblem?: UsenetProblem | null; sabProblem?: UsenetProblem | null }
export interface UsenetInput { prowlarrUrl: string; prowlarrApiKey?: string; sabUrl: string; sabApiKey?: string; completeDir: string; category?: string; formats: string[]; afterTries: number; enabled: boolean }
export interface UsenetProbe { prowlarr: { version: string }; sabnzbd: { version: string }; completeDirOk?: boolean | null }
export interface SlskdRun { adopted: number; searched: number; grabbed: number; imported: number; finished: number }

/** A keyword of TMDB. */
export type Keyword = { id: number; name: string };
export interface OverrideRule {
  id?: string; name: string; enabled: boolean; kind?: 'movie' | 'tv' | null;
  /** Only for requests in 4K, or only for the others (a rule that came from Seerr); goes back as it came. */
  is4k?: boolean;
  users: string[]; genres: number[]; languages: string[]; keywords: number[];
  profileId?: number | null; rootFolder?: string | null; tags: number[];
}
/** One blocked title (`GET /admin/request-blocklist`). */
export interface BlockEntry { id: string; kind: 'movie' | 'tv'; tmdbId?: number | null; tvdbId?: number | null; title: string; reason?: string | null; createdBy?: string | null; createdAt?: number }
/** `GET /admin/request-rights`: `perm` is Seerr's bit set; the quota is the effective one (or the own one when `quotaInherit` is false). */
export interface WishRights { perm: number; quotaMovies: number | null; quotaSeries: number | null; quotaSeasons: number | null; quotaDays: number; quotaInherit: boolean; /** may ask for a title to be deleted; missing from an older engine */ askDelete?: boolean }
export interface ArrProbe { status: { app: string; version: string }; profiles: { id: number; name: string }[]; languageProfiles?: { id: number; name: string }[]; rootFolders: { id: number; path: string; freeSpace: number | null }[]; tags: { id: number; name: string }[] }
export interface TmdbState { set: boolean; builtIn?: boolean; appliesAtNextStart: boolean }
/** A value somebody may set: their own, else what the server takes by itself. */
export interface Detail<T> { own: T | null; automatic: T }
/** Whatever is left out follows the hardware test. Goes back as a whole; `{}` = all automatic. */
export interface Tuning { /** one of `details.cards`, or `none` for the processor */ card?: string; decodeOff?: string[]; toneMapOnCpu?: boolean; filtersOnCpu?: boolean; lowPowerOff?: boolean; aheadSeconds?: number; cpuPreset?: string; cpuCrf?: number; cpuThreads?: number }
export interface TranscodingView {
  enabled: boolean; available: boolean; hwaccel: string | null;
  limits: { maxConcurrent: number; maxPerUser: number; minFreeGb: number; hevcOutput: boolean; effectiveMaxConcurrent: number | null; effectiveMaxPerUser: number | null; appliesAtNextStart: boolean };
  details: { maxConcurrent: Detail<number>; maxPerUser: Detail<number>; minFreeGb: Detail<number>; hevcOutput: Detail<boolean>; /** the first is the one the server takes by itself */ cards: { id: string; name: string; vendor: string }[] };
  /** what an unusual card or processor needs; a server that does not know it leaves it out */
  tuning?: Tuning;
  foreignClientSeen: boolean; hint: boolean; nowTranscoding: NowJob[];
  /** The newest decisions about films, newest first; an older server has none. */
  playDecisions?: PlayDecision[];
}
/** `method` and `reasons` are words of docs/API.md; new ones may come. */
export interface PlayDecision { at: number; user: string | null; app: string | null; title: string | null; method: string; reasons: string[]; originalTaken: boolean }
export type TranscodingPatch = Partial<{ enabled: boolean; maxConcurrent: number; maxPerUser: number; minFreeGb: number; hevcOutput: boolean; tuning: Tuning; /** back to what the server takes by itself */ automatic: string[] }>;
export type Support = 'yes' | 'listed' | 'no';
export interface DeviceReport {
  node: string | null; name: string | null; vendor: string; driver: string | null; method: string | null;
  caps: Record<'h264' | 'hevc8' | 'hevc10' | 'av1' | 'vp9', { dec: Support; enc: Support }>;
  tonemap: string | null; lowPower: boolean; pipeline: boolean;
  errors: { step: string; hint: string; code: string; text: string }[];
}
export interface HardwareView {
  available: boolean; testing: boolean; active: string | null; appliesAtNextStart: boolean;
  report: { devices: DeviceReport[]; ffmpegVersion: string; probedAt: number; hint: string | null } | null;
}
export interface OptimizedVersion { fileId: string; itemId: string; state: 'ready' | 'failed'; /** picture heights */ levels: number[]; bytes: number; createdAt: number; lastUsedAt: number | null; error: string | null }
export interface OptimizedView { enabled: boolean; capPercent: number; capBytes: number; usedBytes: number; freeBytes: number; slowUsers: string[]; runNowUntil: number | null; versions: OptimizedVersion[] }
/** `available: false`: this server has no update service; the other fields are absent then. */
export interface UpdateInfo {
  available: boolean; latest?: string | null; releaseUrl?: string | null;
  state?: 'current' | 'outdated' | 'unknown' | 'off' | 'failed' | 'needs_image';
  reason?: string | null; current?: string; needsImage?: string | null; auto?: boolean;
  progress?: { phase: 'downloading' | 'checking' | 'saving' | 'restarting'; done: number; total: number } | null;
  /** This server installs updates itself; the fields below come with it (Beta 7). */
  supported?: boolean;
  /** the newest version can be installed from here */
  installable?: boolean;
  /** it waits for the last person to finish */
  whenFree?: boolean; playing?: boolean; watching?: { user: string; title: string }[];
  /** what is new, a few plain lines */
  notes?: string[];
  /** the quiet hours, `23:00-07:00` */
  window?: string;
}
/** The own domain: who does its HTTPS, whether it works, and the proxy in front. */
export interface Outside {
  available: boolean; domain: string; tls: 'proxy' | 'own' | 'files'; state: 'off' | 'checking' | 'ok' | 'wrong'; /** code of what is wrong */ reason: string | null;
  checkedAt: number | null; validUntil: number | null; nextTry: number | null; termsAccepted: boolean; certFile: string; keyFile: string; httpsPort: number;
  /** the one the server met: `new` names its visitors and is not trusted yet, `quiet` names nobody */ proxy: { address: string; state: 'new' | 'trusted' | 'quiet' } | null;
  trusted: string[]; weak: { id: string; name: string }[]; /** accounts without a password */ open: number;
}
export type OutsideChange = { domain?: string; tls?: Outside['tls']; acceptTerms?: boolean; certFile?: string; keyFile?: string };
export interface ServerInfo { name: string; /** what the set-up offers: the name it has, else the one of the computer */ suggestedName?: string; version: string; startedAt: number; port: number; lanUrl: string | null; proxy: { seen: boolean; forwardedHost: string | null; forwardedProto: string | null } }
export interface Light { id: string; status: string; line: string; /** which sentence the line is; the web words it from `args` */ code?: string; args?: Record<string, string> }
export interface AdminHealth { status: string; problems: { id: string; severity: string; message?: string; fix?: string }[]; metadata?: string | null; lights: Light[] }
export interface ArrService {
  id: string; kind: 'radarr' | 'sonarr'; name: string; url: string; isDefault: boolean; is4k: boolean;
  profileId?: number | null; rootFolder?: string | null; tags?: number[]; seriesType?: string | null; minimumAvailability?: string | null;
  languageProfileId?: number | null; animeProfileId?: number | null; animeRootFolder?: string | null; animeLanguageProfileId?: number | null;
  animeTags?: number[]; monitorNewSeasons?: boolean; seasonFolder?: boolean; animeSeriesType?: string | null; tagRequests?: boolean;
}
/** Without `apiKey` the saved key stays (edit). */
export interface ArrInput {
  kind: 'radarr' | 'sonarr'; name: string; url: string; apiKey?: string;
  profileId?: number | null; rootFolder?: string | null; is4k?: boolean; isDefault?: boolean; tags?: number[]; seriesType?: string | null; minimumAvailability?: string | null;
  languageProfileId?: number | null; animeProfileId?: number | null; animeRootFolder?: string | null; animeLanguageProfileId?: number | null;
  animeTags?: number[]; monitorNewSeasons?: boolean; seasonFolder?: boolean; animeSeriesType?: string | null; tagRequests?: boolean;
}
export interface ApiKeyRow { id: string; name: string; createdAt: number; lastUsedAt: number | null }

export type Severity = 'info' | 'warning' | 'error';
/** `GET /admin/activity` (crates/engine-api-swiftly/src/admin.rs): newest first, kept 90 days. */
export interface ActivityEntry { id: number; at: number; type: string; name: string; overview?: string | null; severity: Severity; userId?: string | null; itemId?: string | null }
export interface ActivityPage { entries: ActivityEntry[]; total: number; nextCursor?: string | null }

export type NotifyKind = 'webhook';
/** `GET /admin/notifications` (crates/engine-api-swiftly/src/notifications.rs): the address only ever comes back masked. */
export interface NotifyTarget {
  id: string; name: string; kind: NotifyKind; urlMasked: string; events: string[]; enabled: boolean; language: string;
  posterBase: string | null; lastAt: number | null; lastOk: boolean | null; lastMessage: string | null; createdAt: number;
}
export interface NotifyList { targets: NotifyTarget[]; kinds: string[]; events: string[] }
export interface NotifyInput { name: string; kind: NotifyKind; url: string; events: string[]; enabled?: boolean }
export type NotifyPatch = Partial<{ name: string; url: string; events: string[]; enabled: boolean }>;

export type SubLocation = 'media' | 'data';
/** `GET /admin/subtitles` (crates/engine-api-swiftly/src/subtitles.rs): secrets only ever come back masked. */
export interface SubtitleSettings {
  provider: string; configured: boolean; apiKeyMasked: string | null; usernameMasked: string | null; hasPassword: boolean; location: SubLocation;
  quota: { remaining: number | null; resetsIn: string | null; blocked: boolean };
}
/** Empty or missing = keep what is stored. */
export type SubtitlePatch = Partial<{ apiKey: string; username: string; password: string; location: SubLocation }>;
export interface SubtitleHit {
  subtitleId: string; language: string; language3: string; name: string; format: string; author: string | null; comment: string | null; uploaded: string | null;
  rating: number | null; downloads: number | null; hashMatch: boolean; aiTranslated: boolean; machineTranslated: boolean; forced: boolean; hearingImpaired: boolean;
}
export interface SubtitleSaved { language: string; name: string; location: SubLocation }

/** `GET /admin/livetv` (crates/engine-api-swiftly/src/livetv.rs). `notes` are the server's own words per channel; `source` of a web address is its host only (`https://example.com/…`). */
export interface LiveHealth {
  ok: number; dead: number; geo: number; unknown: number; checkedAt: number | null;
  notes: { name: string; note: string; health: string }[];
}
export interface LiveTuner {
  id: string; name: string; source: string; allowPrivateStreams: boolean; refreshMinutes: number; lastOk: number | null;
  lastError: string | null; channels: number; preset: string | null; health: LiveHealth;
}
export interface LiveGuide {
  id: string; name: string; source: string; refreshMinutes: number; lastOk: number | null; lastError: string | null;
  programs: number; preset: string | null; fallbackOf: string | null; position: number; minChannels: number;
}
export interface LivePreset {
  id: string; name: string; enabled: boolean; channels: number; guideSources: number; tunerId: string | null;
  guideIds: string[]; lastOk: number | null; lastError: string | null;
}
export interface LiveOverview { tuners: LiveTuner[]; guides: LiveGuide[]; openStreams: number; presets: LivePreset[] }
export interface LiveSourceInput { name: string; source: string; allowPrivateStreams?: boolean; fallbackOf?: string }

/** When the night jobs run; `fixed`: an environment variable of the server says so. */
export interface NightWindow { startMinute: number; endMinute: number; fixed: boolean }
/** `GET /admin/tasks` (crates/engine-api-swiftly/src/tasks.rs): the server's real background jobs. */
export interface TaskRun { startedAt: number; durationMs: number; ok: boolean; error: string | null; errorText: string | null }
export interface AdminTask {
  key: string; name: string; description: string; category: string; categoryKey?: 'library' | 'media' | 'maintenance'; schedule?: { kind: 'interval'; secs: number } | { kind: 'night'; startMinute: number; window: string | null } | { kind: 'change' }; trigger: 'interval' | 'night' | 'change'; triggerText: string;
  state: 'idle' | 'running' | 'waiting'; progress: { done: number; total: number } | null; last: TaskRun | null; nextRunAt: number | null;
  canRun: boolean; canCancel: boolean;
  /** counted for the previews on the seek bar */
  stats?: { done: number; todo: number; failed: number; failures: { title: string; reason: string; reasonText: string }[] } | null;
}
/** `GET /admin/backups`: `reason` says why the file exists. */
export interface BackupFile { id: string; createdAt: number; bytes: number; reason: 'auto' | 'manual' | 'update' | 'restore'; /** `second`: only in the second place (/backups) */ place?: 'config' | 'second' }
export type SecondState = 'ok' | 'missing' | 'same_disk' | 'full' | 'not_writable' | 'failed' | 'no_answer';
export interface BackupList { available: boolean; backups: BackupFile[]; everyHours?: number; keepDaily?: number; keepWeekly?: number; secondPlace?: { folder: string; state: SecondState; newestAt?: number | null } | null; /** services whose stored key does not open */ unreadableKeys?: string[] }

/** `GET /admin/notice-relay`: the way to the phones. `state` is what the last try said. */
export interface NoticeRelay { enabled: boolean; url: string; state: 'off' | 'unused' | 'ok' | 'unreachable' | 'wrong_clock' | 'blocked' }
/** `GET /admin/hooks/inbound` (feature `hooks`): an address that starts one fixed action. */
export type HookAction = { type: 'scan_all' } | { type: 'scan_library'; library: string } | { type: 'refresh_item'; item: string };
export interface InboundHook { id: string; name: string; action: HookAction; createdAt: number; lastUsedAt: number | null; lastResult: string | null }

export const admin = {
  outside: () => call<Outside>('GET', '/admin/outside'),
  setOutside: (c: OutsideChange) => call<Outside>('PUT', '/admin/outside', c),
  /** Asks the public address; a new certificate goes on in the background. */
  checkOutside: () => call<Outside>('POST', '/admin/outside/check', {}),
  trustProxy: (address: string) => call<Outside>('POST', '/admin/outside/proxy', { address }),
  distrustProxy: (address: string) => call<Outside>('DELETE', '/admin/outside/proxy', { address }),
  noticeRelay: () => call<NoticeRelay>('GET', '/admin/notice-relay'),
  setNoticeRelay: (enabled: boolean) => call<NoticeRelay>('PUT', '/admin/notice-relay', { enabled }),
  inboundHooks: () => call<{ hooks: InboundHook[] }>('GET', '/admin/hooks/inbound').then((r) => r.hooks),
  /** `url` (from the root of the server) is in this answer once and never again. */
  inboundCreate: (name: string, action: HookAction) => call<{ id: string; url: string }>('POST', '/admin/hooks/inbound', { name, action }),
  inboundDelete: (id: string) => call<unknown>('DELETE', `/admin/hooks/inbound/${id}`),
  playHistory: () => call<{ enabled: boolean }>('GET', '/admin/play-history'),
  resumeFrom: () => call<ResumeFrom>('GET', '/admin/resume-from'),
  setResumeFrom: (from: string) => call<ResumeFrom>('PATCH', '/admin/resume-from', { from }),
  setPlayHistory: (enabled: boolean) => call<{ enabled: boolean }>('PATCH', '/admin/play-history', { enabled }),
  clearPlayHistory: () => call<{ deleted: number }>('DELETE', '/admin/play-history'),
  /** The hidden features of the beta; `features` names the ones that are on afterwards. */
  advanced: () => call<{ enabled: boolean; features: string[] }>('GET', '/admin/advanced'),
  setAdvanced: (enabled: boolean) => call<{ enabled: boolean; features: string[] }>('PUT', '/admin/advanced', { enabled }),
  livetv: () => call<LiveOverview>('GET', '/admin/livetv'),
  livetvPreset: (id: string, enabled: boolean) => call<{ enabled: boolean }>('PUT', `/admin/livetv/presets/${id}`, { enabled }),
  livetvAddTuner: (b: LiveSourceInput) => call<Omit<LiveTuner, 'health'>>('POST', '/admin/livetv/tuners', b),
  livetvAddGuide: (b: LiveSourceInput) => call<LiveGuide>('POST', '/admin/livetv/guides', b),
  /** Without `source` the address stays. A new one is read first; when that fails nothing has changed. */
  livetvChangeTuner: (id: string, b: { name: string; source?: string }) => call<Omit<LiveTuner, 'health'>>('PUT', `/admin/livetv/tuners/${id}`, b),
  livetvChangeGuide: (id: string, b: { name: string; source?: string }) => call<LiveGuide>('PUT', `/admin/livetv/guides/${id}`, b),
  livetvRemoveTuner: (id: string) => call<unknown>('DELETE', `/admin/livetv/tuners/${id}`),
  livetvRemoveGuide: (id: string) => call<unknown>('DELETE', `/admin/livetv/guides/${id}`),
  livetvRefreshTuner: (id: string) => call<unknown>('POST', `/admin/livetv/tuners/${id}/refresh`),
  livetvRefreshGuide: (id: string) => call<unknown>('POST', `/admin/livetv/guides/${id}/refresh`),
  subtitles: () => call<SubtitleSettings>('GET', '/admin/subtitles'),
  subtitlesSave: (b: SubtitlePatch) => call<SubtitleSettings>('PUT', '/admin/subtitles', b),
  subtitlesClear: () => call<unknown>('DELETE', '/admin/subtitles'),
  subtitlesTest: () => call<{ ok: boolean; message: string }>('POST', '/admin/subtitles/test'),
  /** `mediaSourceId` = the file (version) the subtitle is for; without it the server takes the first. */
  subtitleSearch: (itemId: string, languages: string[], mediaSourceId?: string) => call<{ results: SubtitleHit[] }>('GET', `/items/${itemId}/subtitles/search${qs({ language: languages.join(','), mediaSourceId })}`).then((r) => r.results),
  subtitleDownload: (itemId: string, subtitleId: string, mediaSourceId?: string) => call<{ saved: SubtitleSaved }>('POST', `/items/${itemId}/subtitles`, { subtitleId, ...(mediaSourceId ? { mediaSourceId } : {}) }).then((r) => r.saved),
  subtitleUpload: (itemId: string, language: string, file: File, mediaSourceId?: string) => sendFile<{ saved: SubtitleSaved }>('POST', `/items/${itemId}/subtitles/file${qs({ language, mediaSourceId })}`, file).then((r) => r.saved),
  collectionCreate: (name: string, itemIds: string[] = []) => call<{ id: string }>('POST', '/admin/collections', { name, itemIds }),
  collectionRename: (id: string, name: string) => call<unknown>('PATCH', `/admin/collections/${id}`, { name }),
  collectionDelete: (id: string) => call<unknown>('DELETE', `/admin/collections/${id}`),
  collectionAdd: (id: string, itemIds: string[]) => call<{ added: number }>('POST', `/admin/collections/${id}/items`, { itemIds }),
  collectionRemove: (id: string, itemIds: string[]) => call<{ removed: number }>('POST', `/admin/collections/${id}/items/remove`, { itemIds }),
  notifications: () => call<NotifyList>('GET', '/admin/notifications'),
  notifyCreate: (b: NotifyInput) => call<NotifyTarget>('POST', '/admin/notifications', b),
  notifyPatch: (id: string, b: NotifyPatch) => call<NotifyTarget>('PATCH', `/admin/notifications/${id}`, b),
  notifyDelete: (id: string) => call<unknown>('DELETE', `/admin/notifications/${id}`),
  notifyTest: (id: string) => call<{ ok: boolean; message: string }>('POST', `/admin/notifications/${id}/test`),
  tasks: () => call<{ tasks: AdminTask[]; nightWindow?: NightWindow | null }>('GET', '/admin/tasks'),
  setNightWindow: (w: Pick<NightWindow, 'startMinute' | 'endMinute'>) => call<NightWindow>('PUT', '/admin/tasks/night-window', w),
  runTask: (key: string) => call<{ started: boolean; reason?: string }>('POST', `/admin/tasks/${encodeURIComponent(key)}/run`),
  cancelTask: (key: string) => call<{ cancelled: boolean; reason?: string }>('POST', `/admin/tasks/${encodeURIComponent(key)}/cancel`),
  backups: () => call<BackupList>('GET', '/admin/backups'),
  backupNow: () => call<{ backup: BackupFile }>('POST', '/admin/backups'),
  recoveryCode: () => call<{ code: string }>('GET', '/admin/backups/recovery-code'),
  enterRecoveryCode: (code: string) => call<{ restarting: boolean }>('POST', '/admin/backups/recovery-code', { code }),
  restoreBackup: (id: string) => call<{ restarting: boolean; safetyCopy: BackupFile }>('POST', `/admin/backups/${encodeURIComponent(id)}/restore`, { confirm: true }),
  activity: (cursor?: string, limit = 50) => call<ActivityPage>('GET', `/admin/activity${qs({ cursor, limit })}`),
  createInvites: inviteApi.createInvites,
  requests: () => call<RequestsSwitch>('GET', '/admin/requests'),
  patchRequests: (source: RequestSource) => call<RequestsSwitch>('PATCH', '/admin/requests', { source }),
  arrUpdate: (id: string, b: ArrInput) => call<ArrService>('PUT', `/admin/arr/${id}`, b),
  arrTestSaved: (id: string) => call<ArrProbe>('POST', `/admin/arr/${id}/test`),
  arrProbe: (b: { kind: 'radarr' | 'sonarr'; url: string; apiKey: string }) => call<ArrProbe>('POST', '/admin/arr/test', b),
  wishQuota: () => call<QuotaDefaults>('GET', '/admin/request-quota'),
  wishSetQuota: (b: QuotaDefaults) => call<unknown>('PUT', '/admin/request-quota', b),
  wishRights: (userId?: string) => call<WishRights>('GET', `/admin/request-rights${qs({ userId })}`),
  wishSetRights: (userId: string | undefined, rights: { perm: number; quotaInherit: boolean; quotaMovies?: number | null; quotaSeries?: number | null; quotaSeasons?: number | null; quotaDays?: number; askDelete?: boolean }) =>
    call<unknown>('PUT', '/admin/request-rights', { ...(userId ? { userId } : {}), rights }),
  wishStuck: () => call<{ days: number }>('GET', '/admin/request-stuck').then((r) => r.days),
  wishSetStuck: (days: number) => call<unknown>('PUT', '/admin/request-stuck', { days }),
  wishOptions: () => call<{ partialSeasons: boolean; specials: boolean }>('GET', '/admin/request-options'),
  wishSetOptions: (b: { partialSeasons: boolean; specials: boolean }) => call<{ partialSeasons: boolean; specials: boolean }>('PUT', '/admin/request-options', b),
  musicQuota: () => call<{ albums: number | null; days: number }>('GET', '/admin/music-request-quota'),
  musicSetQuota: (b: { albums: number | null; days: number }) => call<unknown>('PUT', '/admin/music-request-quota', b),
  musicRights: (userId?: string) => call<MusicRightsView>('GET', `/admin/music-request-rights${qs({ userId })}`),
  musicSetRights: (userId: string, rights: { perm: number; quotaInherit: boolean; quotaAlbums?: number | null; quotaDays?: number }) =>
    call<unknown>('PUT', '/admin/music-request-rights', { userId, rights }),
  slskd: () => call<{ slskd: SlskdView | null }>('GET', '/admin/music-slskd').then((r) => r.slskd),
  slskdSave: (b: SlskdInput) => call<SlskdView>('PUT', '/admin/music-slskd', b),
  slskdDelete: () => call<unknown>('DELETE', '/admin/music-slskd'),
  slskdTest: (b: { url: string; apiKey?: string; downloadsDir?: string }) => call<SlskdProbe>('POST', '/admin/music-slskd/test', b),
  slskdRun: () => call<SlskdRun>('POST', '/admin/music-slskd/run'),
  usenet: () => call<{ usenet: UsenetView | null }>('GET', '/admin/music-usenet').then((r) => r.usenet),
  usenetSave: (b: UsenetInput) => call<UsenetView>('PUT', '/admin/music-usenet', b),
  usenetDelete: () => call<unknown>('DELETE', '/admin/music-usenet'),
  usenetTest: (b: { prowlarrUrl: string; prowlarrApiKey?: string; sabUrl: string; sabApiKey?: string; completeDir?: string }) => call<UsenetProbe>('POST', '/admin/music-usenet/test', b),
  usenetRun: () => call<SlskdRun>('POST', '/admin/music-usenet/run'),
  usenetWanted: () => call<{ wanted: WantedRow[] }>('GET', '/admin/music-usenet/wanted').then((r) => r.wanted),
  usenetQuarantine: () => call<{ quarantine: QuarantineRow[] }>('GET', '/admin/music-usenet/quarantine').then((r) => r.quarantine),
  usenetQuarantineRelease: (id: string) => call<unknown>('POST', `/admin/music-usenet/quarantine/${encodeURIComponent(id)}/release`),
  usenetQuarantineDelete: (id: string) => call<unknown>('DELETE', `/admin/music-usenet/quarantine/${encodeURIComponent(id)}`),
  lidarr: () => call<{ lidarr: LidarrView | null }>('GET', '/admin/music-lidarr').then((r) => r.lidarr),
  lidarrSave: (b: LidarrInput) => call<LidarrView>('PUT', '/admin/music-lidarr', b),
  charts: () => call<KeptCharts>('GET', '/admin/music-charts'),
  chartsSave: (b: Pick<KeptCharts, 'range' | 'count' | 'qualityProfileId'>) => call<KeptCharts>('PUT', '/admin/music-charts', b),
  lidarrDelete: () => call<unknown>('DELETE', '/admin/music-lidarr'),
  lidarrTest: (b: { url: string; apiKey?: string }) => call<LidarrProbe>('POST', '/admin/music-lidarr/test', b),
  acoustid: () => call<AcoustStatus>('GET', '/admin/music/acoustid'),
  acoustidKey: (key: string) => call<unknown>('PUT', '/admin/music/acoustid/key', { key }),
  acoustidUnsure: () => call<{ items: AcoustUnsure[] }>('GET', '/admin/music/acoustid/unsure').then((r) => r.items),
  acoustidAccept: (id: string) => call<unknown>('POST', `/admin/music/acoustid/unsure/${encodeURIComponent(id)}/accept`),
  wanted: () => call<{ wanted: WantedRow[] }>('GET', '/admin/music-wanted').then((r) => r.wanted),
  wantedRetry: (id: string) => call<unknown>('POST', `/admin/music-wanted/${id}/retry`),
  wantedCancel: (id: string) => call<unknown>('DELETE', `/admin/music-wanted/${id}`),
  quarantine: () => call<{ quarantine: QuarantineRow[] }>('GET', '/admin/music-quarantine').then((r) => r.quarantine),
  quarantineRelease: (id: string) => call<unknown>('POST', `/admin/music-quarantine/${encodeURIComponent(id)}/release`),
  quarantineDelete: (id: string) => call<unknown>('DELETE', `/admin/music-quarantine/${encodeURIComponent(id)}`),
  wishOverrides: () => call<{ rules: OverrideRule[] }>('GET', '/admin/request-overrides').then((r) => r.rules),
  wishSetOverrides: (rules: OverrideRule[]) => call<{ rules: OverrideRule[] }>('PUT', '/admin/request-overrides', { rules }).then((r) => r.rules),
  keywords: (q: string) => call<{ keywords: Keyword[] }>('GET', `/admin/request-overrides/keywords?q=${encodeURIComponent(q)}`).then((r) => r.keywords),
  keywordNames: (ids: number[]) => call<{ keywords: Keyword[] }>('GET', `/admin/request-overrides/keywords?ids=${ids.join(',')}`).then((r) => r.keywords),
  wishAuto: () => call<AutoApprove>('GET', '/admin/request-auto-approve'),
  wishSetAuto: (b: AutoApprove) => call<AutoApprove>('PUT', '/admin/request-auto-approve', b),
  wishBlocklist: () => call<{ entries: BlockEntry[] }>('GET', '/admin/request-blocklist').then((r) => r.entries),
  wishBlock: (b: { kind: 'movie' | 'tv'; tmdbId: number; title: string; reason?: string }) => call<BlockEntry>('POST', '/admin/request-blocklist', b),
  wishUnblock: (id: string) => call<unknown>('DELETE', `/admin/request-blocklist/${id}`),
  tmdbKey: () => call<TmdbState>('GET', '/admin/metadata/tmdb'),
  setTmdbKey: (key: string) => call<TmdbState>('PUT', '/admin/metadata/tmdb', { key }),
  dropTmdbKey: () => call<TmdbState>('DELETE', '/admin/metadata/tmdb'),
  transcoding: () => call<TranscodingView>('GET', '/admin/transcoding'),
  patchTranscoding: (p: TranscodingPatch) => call<TranscodingView>('PATCH', '/admin/transcoding', p),
  hardware: () => call<HardwareView>('GET', '/admin/transcoding/hardware'),
  hardwareTest: () => call<HardwareView>('POST', '/admin/transcoding/hardware/test'),
  optimized: () => call<OptimizedView>('GET', '/admin/optimized'),
  patchOptimized: (p: Partial<{ enabled: boolean; capPercent: number; slowUsers: string[] }>) => call<OptimizedView>('PATCH', '/admin/optimized', p),
  optimizedRunNow: () => call<OptimizedView>('POST', '/admin/optimized/run-now'),
  optimizedDelete: (fileId: string) => call<unknown>('DELETE', `/admin/optimized/${fileId}`),
  server: () => call<ServerInfo>('GET', '/admin/server'),
  renameServer: (name: string) => call<{ name: string }>('PATCH', '/admin/server', { name }),
  update: () => call<UpdateInfo>('GET', '/admin/update'),
  checkUpdate: () => call<UpdateInfo>('POST', '/admin/update/check'),
  setAutoUpdate: (auto: boolean) => call<UpdateInfo>('PUT', '/admin/update', { auto }),
  runUpdate: () => call<UpdateInfo>('POST', '/admin/update/run'),
  cancelUpdate: () => call<UpdateInfo>('DELETE', '/admin/update/run'),
  health: () => call<AdminHealth>('GET', '/system/health'),
  arr: () => call<{ services: ArrService[] }>('GET', '/admin/arr').then((r) => r.services),
  arrTest: (b: ArrInput) => call<{ status: { app: string; version: string } }>('POST', '/admin/arr/test', b),
  arrSave: (b: ArrInput) => call<ArrService>('POST', '/admin/arr', b),
  arrDelete: (id: string) => call<unknown>('DELETE', `/admin/arr/${id}`),
  apiKeys: () => call<{ keys: ApiKeyRow[] }>('GET', '/admin/api-keys').then((r) => r.keys),
  apiKeyCreate: (name: string) => call<ApiKeyRow & { key: string }>('POST', '/admin/api-keys', { name }),
  apiKeyDelete: (id: string) => call<unknown>('DELETE', `/admin/api-keys/${id}`),
  overview: () => call<Overview>('GET', '/admin/overview'),
  libraries: () => call<{ libraries: AdminLibrary[] }>('GET', '/admin/libraries').then((r) => r.libraries),
  missing: (library: string, offset = 0, limit = 50) => call<MissingTitles>('GET', `/admin/libraries/${library}/missing?offset=${offset}&limit=${limit}`),
  /** The library and its titles go, never a file. */
  removeLibrary: (id: string) => call<void>('DELETE', `/admin/libraries/${id}`),
  removeMissing: (library: string, stamp: string) => call<{ removed: number }>('DELETE', `/admin/libraries/${library}/missing?stamp=${encodeURIComponent(stamp)}`).then((r) => r.removed),
  scan: (id: string) => call<{ accepted: boolean }>('POST', `/libraries/${id}/scan`),
  users: () => call<{ users: Person[] }>('GET', '/admin/users').then((r) => r.users),
  /** Everybody plus the server's clock zone, in which the schedules run. */
  people: () => call<{ users: Person[]; timeZone: string; timeZoneChosen?: boolean }>('GET', '/admin/users'),
  /** The tags in the library: suggestions for the tag lists. */
  tags: () => call<{ tags: string[] }>('GET', '/admin/tags').then((r) => r.tags),
  createUser: (name: string, password?: string) => call<{ id: string; name: string }>('POST', '/admin/users', { name, password }),
  patchUser: (id: string, p: PolicyPatch) => call<{ saved: boolean }>('PATCH', `/admin/users/${id}`, p),
  unlockUser: (id: string) => call<unknown>('POST', `/admin/users/${id}/unlock`),
  /** Signs the person out everywhere and ends a lock. */
  setUserPassword: (id: string, password: string) => call<void>('POST', `/admin/users/${id}/password`, { password }),
  /** Never the own account: the last administrator stays one. */
  setRole: (id: string, administrator: boolean) => call<void>('PUT', `/admin/users/${id}/role`, { administrator }),
  signOutDevice: (id: string, device: string) => call<unknown>('DELETE', `/admin/users/${id}/devices/${device}`),
  deleteUser: (id: string) => call<{ deleted: boolean }>('DELETE', `/admin/users/${id}`),
  pendingRequests: () => call<{ requests: RequestRow[] }>('GET', '/requests?mine=false&state=pending&limit=100').then((r) => r.requests.filter((x) => x.state === 'pending'))
};
