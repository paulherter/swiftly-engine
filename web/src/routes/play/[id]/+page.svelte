<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { PLAYER_URL } from '#lib/links';
  import { page } from '$app/state';
  import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
  import { sameVersion } from '#lib/extras-rules';
  import { isShelfItem } from '#lib/state/shelves';
  import { resolve } from '$app/paths';
  import { nextIn, startIn } from '#lib/play-order';
  import { v1, ApiError, browserCapabilities, engineUrl, forgetLineSpeed, measureBandwidth, networkNo, noteLineSpeed } from '#lib/api/client';
  import { numberOf, type ErrorNumber } from '#lib/api/core';
  import type { Item, MediaFile, PlanLevel, PlanPart, PlanResponse } from '#lib/api/types';
  import { holdLine, lineFree } from '#lib/player/live-line';
  import { enterFullscreen, enterOnRotate, exitFullscreen, fsApi, isFullscreen } from '#lib/player/fullscreen';
  import type { MenuInput } from '#lib/player/menus';
  import { chapterAt, planChapters } from '#lib/player/chapters';
  import { cardState, cardWindow, countdownDone, endAction } from '#lib/player/next';
  import { partAfter, partAt, partBase, wholeMs } from '#lib/player/parts';
  import { DEFAULT_PREFS, loadPlayPrefs, type PlayPrefs } from '#lib/player/prefs';
  import { defaultAudio, defaultSubtitle, subtitleReport } from '#lib/player/select';
  import { SUB_SCALE, readSubSize, writeSubSize, type SubSize } from '#lib/player/subsize';
  import { readSubLook, withGround, writeSubLook, type SubGround, type SubLook } from '#lib/player/sublook';
  import { cueCss } from '#lib/player/cuebox';
  import { loadAccountLook, saveAccountLook } from '#lib/player/look-account';
  import { skipOffer, skipShown, skipTarget, skipStep, skipClockIdle, type SkipClock } from '#lib/player/skip';
  import { usable as trickplayUsable } from '#lib/player/trickplay';
  import { warmPlayer } from '#lib/player/warm';
  import Btn from '#lib/parts/Btn.svelte';
  import ChannelsMenu from '#lib/player/ui/ChannelsMenu.svelte';
  import EpisodesMenu from '#lib/player/ui/EpisodesMenu.svelte';
  import FullMenu from '#lib/player/ui/FullMenu.svelte';
  import GlassButton from '#lib/player/ui/GlassButton.svelte';
  import LiveRow from '#lib/player/ui/LiveRow.svelte';
  import Loader from '#lib/player/ui/Loader.svelte';
  import LookMenu from '#lib/player/ui/LookMenu.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import PlayerHead from '#lib/player/ui/PlayerHead.svelte';
  import PosterBackdrop from '#lib/player/ui/PosterBackdrop.svelte';
  import SeekMark from '#lib/player/ui/SeekMark.svelte';
  import SettingsMenu from '#lib/player/ui/SettingsMenu.svelte';
  import StatusPage from '#lib/player/ui/StatusPage.svelte';
  import TimeRow from '#lib/player/ui/TimeRow.svelte';
  import TracksMenu from '#lib/player/ui/TracksMenu.svelte';
  import Transport from '#lib/player/ui/Transport.svelte';
  import SubtitleSearch from '#lib/ui/SubtitleSearch.svelte';
  import { session as account } from '#lib/state/session.svelte';
  import type { LiveProgram } from '#lib/api/livetv';
  import Scrubber from '#lib/player/ui/Scrubber.svelte';
  import Volume from '#lib/player/ui/Volume.svelte';
  import NextCard from '#lib/player/ui/NextCard.svelte';
  import type { QualityLevel } from '#lib/player/engine/types';
  import { askedLimit, converts, fileKbps, forRate, onlyRate, levelFor, readQuality, running, stepLevel, stepName, stepsBelow, writeQuality, type Quality } from '#lib/player/quality';
  import { choiceOf, chosen, levelId, levelRow, readFollow, startLevel, writeFollow } from '#lib/player/levels';
  import { levelsOn } from '#lib/player/levels-on';
  import { AUTO_TOP, readLadder, startKbps, isLiveConversion, ladderTop, ladderUrl, limitedUrl, room, warmLadder } from '#lib/player/live-ladder';
  import { SKIP_S, audioFile, audioRoute, awayWaitMs, busyNext, stationWaitMs, clock, endsAt, fontPath, hlsPath, isHls, mayRenew, needsHlsFor, nextWay, placeFile, planLimit, planNeedsPlayer, ranDry, resumeMs, sigOf, subFormat, subtitleFile, subtitlePath, trackName, trackTech, unsupportedCauses, unsupportedNumber, unsupportedReason, type PlayerView, type SubState } from '#lib/player/logic';
  import { NativeEngine, ownHlsPlayer } from '#lib/player/engine/native';
  import { SideAudio, type SideState } from '#lib/player/engine/sideaudio';
  import { decoderPresent, setSideAudioSetting, sideAudioSetting, sideAudioSupported } from '#lib/player/engine/sideaudio/availability';
  import type { SubtitleSpec } from '#lib/player/engine/types';
  import type { Capabilities } from '#lib/api/types';
  import { hourText, queryParam, size } from '#lib/format';
  import { stillUrl } from '#lib/api/client';
  import { lang, t } from '#lib/i18n';
  import { awayText, awayTitle } from '#lib/state/starting.svelte';
  import { cast } from '#lib/cast/session.svelte';
  import { deviceMenu } from '#lib/device-menu';
  import { events, type Said } from '#lib/state/events';
  import { remote } from '#lib/state/remote.svelte';
  import { toast } from '#lib/parts/toast';
  import { buildCastMedia, castButtonShown, castPlayable, resumeAt } from '#lib/cast/rules';
  import { castProblemText } from '#lib/cast/problem';

  const id = $derived(page.params.id ?? '');
  // Live TV mode: `?live=channel` plays the channel `id` (the station's HLS, passed through).
  const liveKind = $derived(queryParam(page.url, 'live'));
  const live = $derived(liveKind === 'channel');
  // The open Live TV stream of this page; closed when the page ends it.
  let liveStream = '';
  let programme = $state<LiveProgram | undefined>();
  let following = $state<LiveProgram | undefined>();
  let station = '';
  let wallClock = $state(Date.now());
  $effect(() => {
    if (!live) return;
    const h = setInterval(() => (wallClock = Date.now()), 15_000);
    return () => clearInterval(h);
  });

  // A failure this page has its own sentence for says it; whatever else the server wrote stays out of sight.
  const OWN = ['Der Server ist gerade ausgelastet. Gleich geht es wieder.', 'Dazu gibt es keine Datei.', 'Dieser Sender sendet in einem Format, das dein Browser nicht abspielen kann.', 'Diesen Sender gibt es nicht mehr.', 'Der Sender antwortet nicht.', 'Der Sender antwortet gerade nicht.', 'Alle Tuner sind gerade belegt.', 'Das darfst du nicht.', 'Das Video lässt sich in deinem Browser nicht abspielen.'];
  const errorText = (m: string) => (OWN.some((k) => t(k) === m) ? m : t('Die Datei oder der Server liefert kein Bild. Prüf die Verbindung und versuch es noch einmal.'));

  let view = $state<PlayerView>({ kind: 'loading' });
  let item = $state<Item | null>(null);
  let heading = $state({ title: '', sub: '' });
  let video: HTMLVideoElement | undefined = $state();
  let root: HTMLElement | undefined = $state();

  // What the picture is doing right now (from the <video>), kept apart from `view` (what the server said).
  let paused = $state(true);
  let waiting = $state(false);
  let time = $state(0);
  let duration = $state(0);
  let buffered = $state(0);
  let volume = $state(1);
  let muted = $state(false);
  let full = $state(false);
  let controls = $state(true);
  // Asked for by a click, a key or a tap; a pointer that only moved leaves the next-episode card where it is.
  let deliberate = $state(true);
  let bottomBar = $state<HTMLElement | null>(null);
  // The open full-screen menu; 'look' is the page behind the tracks.
  type Menu = 'tracks' | 'look' | 'options' | 'chapters' | 'channels';
  let menuLevel = $state<Menu | null>(null);
  const menu = $derived(menuLevel !== null);
  let findSubs = $state(false);
  let speed = $state(1);
  // The sleep timer in minutes (0 = off): the film stops when it is over.
  let sleep = $state(0);
  let fill = $state(false);
  // Wide = the form of the Mac app; narrow = the iPhone's (smaller pills, no volume: the phone has its keys).
  const wideQuery = '(min-width: 701px) and (min-height: 501px)';
  let wide = $state(typeof matchMedia === 'undefined' ? true : matchMedia(wideQuery).matches);
  let fsOk = $state(true);
  let showEnd = $state(false);
  // The next episode of the season (for the card) and what the card is doing.
  let nextEp = $state<Item | null>(null);
  // What the user chose for tracks and auto play; the first plan of a title applies it once (a hand pick later wins).
  let prefs = $state<PlayPrefs>(DEFAULT_PREFS);
  let prefsLoad: Promise<void> = Promise.resolve();
  let picked = false;
  let subSize = $state<SubSize>(readSubSize());
  let subLook = $state<SubLook>(readSubLook());
  // The account's look wins over this browser's (which stays the fallback and is refreshed from it).
  void loadAccountLook({ size: subSize, look: subLook }).then((a) => {
    subSize = a.size;
    subLook = a.look;
    writeSubSize(a.size);
    writeSubLook(a.look);
    engine?.setSubPosition(a.look.position);
  });
  // Size, colour and box of text subtitles: one style element for the cue overlay (see `cueCss`), gone with the page.
  $effect(() => {
    const el = document.createElement('style');
    el.textContent = cueCss(subLook, SUB_SCALE[subSize]);
    document.head.append(el);
    // The overlay reads the size from this rule: lay out again now, a paused picture sends no tick.
    engine?.tick();
    return () => el.remove();
  });
  let cardDismissed = $state(false);
  let cardSince = $state(0);
  let jump = $state<{ n: number; k: number } | null>(null);
  let scrubbing = $state(false);
  let notice = $state('');

  // Choices (indexes of the file's streams; undefined = the file's default).
  let fileId = $state<string | undefined>(undefined);
  let audioIndex = $state<number | undefined>(undefined);
  /** The track the plan plays when the user chose none. */
  let planAudio = $state<number | undefined>(undefined);
  let subIndex = $state<number | null>(null);
  // Off by the viewer's own hand (not: nothing to show). Only that is told to the server, which keeps it.
  let subsOff = false;
  // The subtitle on screen as one state (what is asked for, drawing, or failed), next to the chosen index.
  let subState = $state<SubState>({ kind: 'off' });
  let caps = $state<Capabilities | undefined>();
  // A film in several files: `time`, `duration` and every place count over the whole film, `base` is where the loaded
  // file starts in it. While the next file is asked for (`moving`) the old one no longer moves the time.
  let parts = $state<PlanPart[]>([]);
  let base = $state(0);
  let moving = false;
  let holdAfterMove = false;
  let moveToken = 0;
  /** The place in the film, in ms. */
  // A file that did not load has no place of its own: then the last one that was known counts.
  const place = () => (moving || !video?.readyState ? time : Math.round(base + (video?.currentTime ?? 0) * 1000));
  /** The length of the film in s, from the length of the loaded file. */
  const wholeS = (fileS: number) => wholeMs(parts) / 1000 || base / 1000 + fileS;
  let engine: NativeEngine | null = null;
  // The line speed measured once per title and network (kbit/s) and the levels of a running ladder, for the settings sheet.
  let lineKbps: number | undefined;
  let line: Promise<number | undefined> | undefined;
  let lineOf = 0;
  function lineNow() {
    if (line && lineOf === networkNo()) return line;
    lineOf = networkNo();
    return (line = measureBandwidth(levelsOn() && !follow && quality === undefined));
  }
  let levels = $state<QualityLevel[]>([]);
  let curLevel = $state(-1);
  let autoLevel = $state(true);
  // What the person chose (`Quality`), and which files the server converts for them: known from a plan, or asked once when the menu opens.
  let quality = $state(readQuality());
  let smaller = $state<Record<string, boolean>>({});
  // The film is converted while it plays and its list knows several qualities: a change needs no new start. `held` = the step that was chosen in it.
  let converting = $state(false);
  let held = $state<number | undefined>();
  // The list of everything the film has (`levelsUrl`) runs: these are its levels. `pin` = the one it stays on.
  let listed = $state<PlanLevel[]>([]);
  let pin = $state<string | undefined>();
  let follow = $state(readFollow());
  /** How high the picture is that shows right now: Safari's own player tells no more of its level. */
  let shownH = $state(0);
  // Another quality of the same film is on its way, and the one that runs goes on until it is there; `ranIn` is what was chosen for that one.
  let runsOn = false;
  let ranIn: Quality;
  // The one that runs broke meanwhile: it has given its place on the server to the new one. Only counts when that one does not come.
  let broke = false;
  const ownHls = () => ownHlsPlayer(video ?? document.createElement('video'));

  let lastReport = 0;
  let idleTimer: ReturnType<typeof setTimeout> | undefined;
  let session = '';
  // The session whose stop was already sent: close() and pagehide both fire on navigation.
  let stoppedSession = '';
  let loadToken = 0;
  // One quiet retry when the first picture does not come (a cold remux can miss the first segment's wait).
  let started = false;
  let retried = false;
  // Ways of this film that did not play in this browser (the plan leaves them out).
  let tried: string[] = [];
  // When the running film last got a new session and how much of it was played since (a jump is no playing). While it waits for
  // one, a server that is away is asked again.
  let renewedAt = 0;
  let renewedPlayed = 0;
  let renewing = false;
  // Busy answers to the play request in a row; the player waits and asks again a few times before it gives up.
  let busyTimer: ReturnType<typeof setTimeout> | undefined;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  // The person has left the player: whatever answer still comes must not start anything any more.
  let gone = false;

  const levelName = (l: QualityLevel | undefined) => (l ? (l.original ? t('Original') : `${l.height}p`) : '');

  async function titles(it: Item) {
    if (it.kind !== 'episode') return { title: it.title, sub: '' };
    const code = `${it.seasonNumber ? `S${it.seasonNumber}` : ''}${it.episodeNumber ? ` · F${it.episodeNumber}` : ''}`.trim();
    try {
      const season = it.parentId ? await v1.item(it.parentId) : null;
      const series = season?.parentId ? await v1.item(season.parentId) : null;
      return { title: series?.title ?? it.title, sub: [code, it.title].filter(Boolean).join(' · ') };
    } catch {
      return { title: it.title, sub: code };
    }
  }

  /** Asks the engine how to play (again) and shows the result. `at` = where to continue, in ms of the whole film; `into` = the part it lies in, when that is known. */
  async function plan(at: number, into?: PlanPart) {
    if (gone || !item) return;
    const my = ++loadToken;
    clearTimeout(busyTimer);
    // Where a session ends that nobody will watch: before the first picture the title keeps the place it had.
    const keep = started ? at : (wanted ?? storedMs(item));
    notice = '';
    let opened: PlanResponse | undefined;
    try {
      [caps, lineKbps] = await Promise.all([browserCapabilities(), lineNow()]);
      if (my !== loadToken) return;
      const part = into ? { fileId: into.fileId, atMs: Math.max(0, at - into.offsetMs) } : partAt(parts, at);
      const p = await v1.plan({ itemId: item.id, fileId: part?.fileId ?? fileId, capabilities: caps, startMs: part?.atMs ?? at, audioIndex, subtitleIndex: undefined, maxBitrateKbps: askedLimit(quality, lineKbps), failed: tried.length ? tried : undefined, ...(levelsOn() && !castHere && !tried.length ? { levels: true, automatic: quality === undefined } : {}) });
      // The answer came too late: the server has already opened this session, so it is ended here.
      if (my !== loadToken) return dropSession(p.playSessionId, keep);
      opened = p;
      // While a film runs on, its reports are its own until the new session has taken over.
      if (!runsOn) session = p.playSessionId;
      // Converted because of the line: that is not decided on an old number twice.
      if (quality === undefined && forRate(p)) forgetLineSpeed();
      const can = converts(p);
      if (can !== undefined) smaller[p.fileId] = can;
      if (p.parts?.length && !parts.length) {
        parts = p.parts;
        if (fileId) {
          // A part was asked for by its file: from here on the place in the film decides.
          const from = at || partBase(parts, fileId);
          fileId = undefined;
          await plan(from);
          return;
        }
      }
      // The next part may lack the chosen track: then the user's settings choose again.
      const has = (kind: string, n: number) => p.streams.some((s) => s.kind === kind && s.index === n);
      if (parts.length && audioIndex !== undefined && !has('audio', audioIndex)) (audioIndex = undefined), (picked = false);
      if (parts.length && subIndex !== null && !has('subtitle', subIndex)) picked = false;
      if (!picked) {
        picked = true;
        await prefsLoad;
        if (my !== loadToken) return;
        const audioTracks = p.streams.filter((s) => s.kind === 'audio');
        // The server chose the sound: what was remembered for the series, the person's language, the file's default.
        const playing = audioIndex ?? p.audioIndex ?? defaultAudio(audioTracks, prefs);
        const showable = p.streams.filter((s) => s.kind === 'subtitle' && subFormat(s, caps!.subtitles));
        // The subtitle too. A file beside the video is not in this list: then the page's own rule picks from what it can show.
        const start = p.defaultSubtitleIndex;
        if (start === undefined) subIndex = null;
        else if (showable.some((s) => s.index === start)) subIndex = start;
        else subIndex = defaultSubtitle(showable, prefs, audioTracks.find((a) => a.index === playing)?.language);
      }
      const list = listOf(p);
      const own = ownHls();
      const ladder = !list && (!p.ladderUrl || audioIndex !== undefined) ? await liveLadder(p) : undefined;
      if (my !== loadToken) return tooLate(p, keep);
      // A slow line with a pre-made ladder: one master (original + optimized), the player's ABR switches.
      // A chosen audio track is not in the ladder (it carries the default one), so then the plan decides alone.
      if (list) {
        p.hls = list.pin && own ? await levelAddress(p.levelsUrl!, list.pin) : p.levelsUrl;
      } else if (p.ladderUrl && audioIndex === undefined) {
        p.hls = p.ladderUrl;
      } else if (ladder) {
        p.hls = ladder;
      } else if (needsHlsFor(p.method, p.streams, audioIndex)) {
        // Safari's own player opens every list at its beginning and jumps then: there the place would start ffmpeg twice.
        const begins = ownHls() ? undefined : p.startMs;
        p.hls = hlsPath(item.id, p.playSessionId, p.fileId, audioIndex ?? p.audioIndex, p.method, begins, planLimit(p.url), !!quality);
      } else if (planNeedsPlayer(p, audioIndex)) {
        if (runsOn) throw new Error('not playable');
        view = { kind: 'unsupported', reason: unsupportedReason(p.reasons), causes: unsupportedCauses(p.reasons), plan: p };
        return;
      }
      if (p.hls || isHls(p.url)) {
        // The first open of a file can take the engine half a minute (it reads the whole file for its cut
        // points); Safari's and hls.js' own playlist wait is shorter and ends in an error. Ask once here,
        // without a time limit, so the player gets an answer that is already there.
        const many = list ? !(list.pin && own) && p.levelsUrl : ladder;
        const held = list?.pin && p.levels?.find((l) => l.id === list.pin)?.bitrateKbps;
        const warm = many
          ? await warmLadder(engineUrl(many), held || (quality === 0 ? Infinity : quality && quality > 0 ? quality : startKbps(lineKbps)), runsOn && !castHere ? p.startMs / 1000 + 1 : undefined)
          : await fetch(engineUrl(p.hls ?? p.url), { credentials: 'same-origin' }).catch(() => null);
        if (my !== loadToken) return tooLate(p, keep);
        if (!warm || warm.status === 429) {
          // The next try opens a session of its own: this one ends here, or it holds a place on the server.
          stoppedSession = p.playSessionId;
          dropSession(p.playSessionId, keep);
        }
        // Nobody answered: the player would only find out itself, and call the film broken.
        if (!warm) throw new ApiError('offline', 'The server did not answer.');
        if (warm.status === 429) throw new ApiError('server', 'busy', 'rate_limited', Number(warm.headers.get('retry-after')) || 0);
      }
      // The film went on while this was made ready.
      if (runsOn && !castHere && video && loaded?.fileId === p.fileId) {
        p.startMs = Math.round(video.currentTime * 1000);
        holdAfterMove = video.paused;
      }
      session = p.playSessionId;
      converting = !!ladder;
      listed = list ? p.levels! : [];
      pin = list?.pin;
      held = undefined;
      planAudio = p.audioIndex;
      renewing = false;
      view = { kind: 'ready', plan: p, path: p.hls || isHls(p.url) ? 'hls' : 'direct' };
    } catch (e) {
      if (my !== loadToken) return;
      if (runsOn) {
        // What runs is not given up for a quality that cannot be had.
        const full = e instanceof ApiError && (e.code === 'rate_limited' || e.code === 'overloaded');
        if (opened) tooLate(opened, keep);
        quality = ranIn;
        stay();
        void toast(full ? t('Der Server ist gerade ausgelastet. Versuch es gleich noch mal.') : t('Das hat nicht geklappt'), 'warn');
        return;
      }
      if (e instanceof ApiError && (e.code === 'rate_limited' || e.code === 'overloaded')) {
        // A full server is not an error yet: wait what it said (5 times at most), then ask again by itself.
        const next = busyNext(view, e.retryAfter);
        if (next) {
          view = next;
          busyTimer = setTimeout(() => {
            if (my === loadToken) void plan(at, into);
          }, next.waitS * 1000);
        } else {
          view = { kind: 'error', message: t('Der Server ist gerade ausgelastet. Gleich geht es wieder.'), number: numberOf(e) };
        }
        return;
      }
      const again = renewing && e instanceof ApiError && e.kind === 'offline' ? awayWaitMs(Date.now() - renewedAt) : null;
      if (again !== null) {
        busyTimer = setTimeout(() => {
          if (my === loadToken) void plan(at, into);
        }, again);
        return;
      }
      view = e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'error', message: e instanceof Error ? e.message : String(e), number: numberOf(e) };
    }
  }

  /** Ends a session that was opened and will not play: another choice has replaced it, or it cannot be had. */
  function tooLate(p: PlanResponse, at: number) {
    if (stoppedSession !== p.playSessionId) dropSession(p.playSessionId, at);
  }
  /** The film that runs stays, and whatever was on its way is given up. */
  function stay() {
    if (!runsOn || view.kind !== 'ready') return;
    runsOn = false;
    loadToken++;
    moveToken++;
    attached = view.plan;
    holdAfterMove = false;
    waiting = !castHere && !!video && !video.paused && video.readyState < 3;
    if (broke) failed();
    else engine?.hold(false);
  }

  /** Whether this plan plays the list of everything the film has, and on which level it stays. Undefined: the file or something else. */
  function listOf(p: PlanResponse): { pin?: string } | undefined {
    if (!p.levelsUrl || !p.levels?.length || live || castHere) return undefined;
    if (quality === undefined) return !p.followLine ? undefined : follow ? {} : { pin: startLevel(p.levels, lineKbps)?.id };
    const l = chosen(p.levels, quality);
    // The file as it is needs no list, and a step nothing here keeps to is asked for by itself.
    if (!l || l.kind === 'original' || (quality > 0 && l.bitrateKbps > quality * 1.05)) return undefined;
    return { pin: l.id };
  }
  /** The address of one level: Safari's own player cannot be held on one. */
  async function levelAddress(list: string, id: string): Promise<string> {
    const base = new URL(engineUrl(list), location.href).href;
    const r = await fetch(base, { credentials: 'same-origin' });
    return (r.ok && readLadder(await r.text(), base).find((l) => levelId(l.url) === id)?.url) || list;
  }

  /** The list of qualities for a film that is converted while it plays; undefined = the plan is something else. */
  async function liveLadder(p: PlanResponse): Promise<string | undefined> {
    if (!isLiveConversion(p) || live) return undefined;
    const limit = planLimit(p.url);
    const asked = askedLimit(quality, lineKbps);
    const own = ownHls();
    // Safari's own player cannot be held on a level: there the chosen one is the best.
    if (own && quality) return ladderUrl(p.url, limit ?? quality, own);
    // The server allows less than what was asked for: that is the best there is.
    if (limit && asked && limit < asked) return ladderUrl(p.url, limit, own);
    // Nobody named a limit: the server keeps the list near what the file needs by itself.
    if (!limit) return ladderUrl(p.url, AUTO_TOP, own);
    const f = files.find((x) => x.id === p.fileId);
    const want = room(quality, onlyRate(p) ? fileKbps(f, p.durationMs) : undefined);
    let allowed = Math.min(limit, quality ? Infinity : AUTO_TOP);
    if (want > limit) {
      // How high the server would go for this person, asked within the same session.
      const more = await v1.plan({ itemId: id, fileId: p.fileId, playSessionId: p.playSessionId, capabilities: caps!, startMs: p.startMs, audioIndex, maxBitrateKbps: want, probe: true }).catch(() => null);
      if (more && isLiveConversion(more)) allowed = planLimit(more.url) ?? want;
    }
    return ladderUrl(p.url, ladderTop(quality, allowed), own);
  }

  /**
   * Loaded anew in the middle of a film: its address still names the place where it once began. The router also loads the page anew for an
   * address that was typed in: that one means what it says, so the tab keeps which address the player had when the page closed.
   */
  const reloaded = () => fromApp === false && playedAt === page.url.href && (performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined)?.type === 'reload';
  const PLAYED = 'swiftly-played-at';
  const playedAt = (() => {
    try {
      const at = sessionStorage.getItem(PLAYED);
      sessionStorage.removeItem(PLAYED);
      return at;
    } catch {
      return null;
    }
  })();
  // How many titles this page has opened: only its first one was loaded anew, and it stays that until another one comes.
  let opens = 0;
  // The address of the title that is open. A new one typed in by hand is not taken over before the page closes.
  let playing = '';
  // Where a film that ran goes on. Kept over every try that fails, until its first picture is there or another title comes.
  let wanted: number | undefined;
  // The version that was named for the episode before: the next one goes on in the same.
  let version: MediaFile | undefined;
  const keepVersion = () => void (version = fileId ? item?.files.find((f) => f.id === fileId) : undefined);

  /** `again`: "Erneut versuchen". What ran before goes on where it was, with the same version and tracks. */
  async function start(again = false) {
    if (gone) return;
    if (!again) (opens++, (wanted = undefined));
    else if (started && !live) wanted = lastPlace();
    const at = wanted;
    const first = opens === 1;
    playing = page.url.href;
    // A new title or "Nochmal versuchen": the previous session ends first, so it never holds a slot, and its picture and sound with it.
    endSession();
    session = '';
    const my = ++loadToken;
    moveToken++;
    runsOn = false;
    clearTimeout(retryTimer);
    engine?.unload();
    attached = null;
    loaded = null;
    started = false;
    retried = false;
    tried = [];
    renewedAt = renewedPlayed = 0;
    renewing = false;
    away = false;
    stationTries = 0;
    playingSince = 0;
    parts = [];
    base = 0;
    moving = false;
    holdAfterMove = false;
    clearTimeout(busyTimer);
    view = { kind: 'loading' };
    // Another title: until its own names are there it has none, not those of the one before.
    if (!live && item?.id !== id) heading = { title: '', sub: '' };
    item = null;
    picked = at !== undefined;
    prefsLoad = loadPlayPrefs().then((p) => void (prefs = p));
    if (liveKind === 'channel') return void startLive();
    // What the plan needs is asked for beside the title, not after it.
    warmPlayer();
    line = undefined;
    void lineNow();
    try {
      const it = await v1.item(id);
      if (my !== loadToken) return;
      if (isShelfItem(it)) return void goto(resolve('/'), { replace: true });
      if (!it.files.length) {
        view = { kind: 'error', message: t('Dazu gibt es keine Datei.') };
        return;
      }
      item = it;
      // The names above the picture come beside the plan: the film does not wait for them.
      void titles(it).then((names) => {
        if (!gone && item?.id === it.id) heading = names;
      });
      void loadNext(it);
      const alike = version && it.kind === 'episode' ? sameVersion(version, it.files)?.id : undefined;
      version = undefined;
      if (at !== undefined) return void (await plan(at));
      const stored = resumeMs(it);
      const q = first && stored > 0 && reloaded() ? '' : queryParam(page.url, 'start');
      const f = queryParam(page.url, 'file');
      // Going on where one stopped means the same cut; from a named place or the start it is the first one.
      fileId = f || (q === '' && stored > 0 ? placeFile(it)?.id : undefined) || alike;
      audioIndex = undefined;
      subIndex = null;
      subsOff = false;
      await plan(q === '' ? stored : Number(q) || 0);
    } catch (e) {
      if (my !== loadToken) return;
      view = e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'error', message: e instanceof Error ? e.message : String(e), number: numberOf(e) };
    }
  }

  /** A plan for what has no file: the address is the whole plan, nothing to choose, nothing to report. */
  const addressPlan = (url: string, container: string): PlanResponse => ({ playSessionId: '', capabilitiesId: '', method: 'direct_stream', url, expiresAt: 0, reasons: [], fileId: '', container, startMs: 0, streams: [] });

  // The station does not answer right now: the page says so and asks again by itself.
  let away = $state(false);
  let stationTries = 0;
  let playingSince = 0;
  /** The channel broke off or does not start: close it and open it again, later each time. */
  function stationAway(message = t('Der Sender antwortet gerade nicht.'), number?: ErrorNumber) {
    if (gone) return;
    endSession();
    engine?.unload();
    // A picture that held for a while starts the waits from the beginning.
    if (playingSince && Date.now() - playingSince > 30_000) stationTries = 0;
    playingSince = 0;
    const wait = stationWaitMs(stationTries++);
    away = wait !== null;
    // The last picture stays; without one the page says it.
    if (!started || wait === null) view = { kind: 'error', message, number };
    clearTimeout(retryTimer);
    if (wait !== null) retryTimer = setTimeout(() => void startLive(), wait);
  }

  /** Live TV: a channel (open a stream, close it at the end). */
  async function startLive() {
    const my = ++loadToken;
    session = '';
    try {
      await lineFree();
      if (my !== loadToken) return;
      caps ??= await browserCapabilities();
      if (my !== loadToken) return;
      const ask = v1.livePlan(id, caps);
      // Nobody opens another one before this answer is here; one that comes too late is closed first.
      holdLine(ask.then((x) => (my !== loadToken ? v1.liveClose(x.streamId) : undefined)));
      const lp = await ask;
      if (my !== loadToken) return;
      liveStream = lp.streamId;
      // The programme is the title, the channel stands under it (app: PlayerScreen.swift, live).
      programme = lp.channel.now;
      following = lp.channel.next;
      station = [lp.channel.number, lp.channel.name].filter(Boolean).join(' ');
      heading = programme ? { title: programme.title, sub: station } : { title: lp.channel.name, sub: '' };
      if (lp.container !== 'hls') {
        // No ffmpeg on the server, or no right to convert: a browser cannot play an endless transport
        // stream; the stream is not kept open for nothing.
        endSession();
        view = { kind: 'error', message: t('Dieser Sender sendet in einem Format, das dein Browser nicht abspielen kann.'), app: true };
        return;
      }
      view = { kind: 'ready', plan: addressPlan(lp.url, 'hls'), path: 'hls' };
    } catch (e) {
      if (my !== loadToken) return;
      if (e instanceof ApiError && e.code === 'live_format_unsupported') {
        view = { kind: 'error', message: t('Dieser Sender sendet in einem Format, das dein Browser nicht abspielen kann.'), app: true, number: numberOf(e) };
        return;
      }
      if (e instanceof ApiError && e.code === 'tuner_busy') return stationAway(t('Alle Tuner sind gerade belegt.'), numberOf(e));
      if (e instanceof ApiError && (e.code === 'external_failed' || (away && (e.kind === 'offline' || e.status === 429)))) return stationAway(undefined, numberOf(e));
      away = false;
      view = e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'error', message: e instanceof ApiError && e.code === 'not_found' ? t('Diesen Sender gibt es nicht mehr.') : e instanceof ApiError && e.code === 'forbidden' ? t('Das darfst du nicht.') : t('Der Sender antwortet nicht.'), number: numberOf(e) };
    }
  }

  $effect(() => {
    id;
    liveKind;
    // start() reads `video` (endSession) and writes view/item; tracked, those would restart the title
    untrack(() => void start());
  });
  $effect(() => {
    const list = queryParam(page.url, 'list');
    if (list && id) void startIn(list, id);
  });

  // Started from a playlist (`?list=`): when the title ends, the next one of that list follows (from its start).
  async function nextInList() {
    const list = queryParam(page.url, 'list');
    if (!list || gone) return;
    const my = loadToken;
    try {
      const next = await nextIn(list, id);
      if (my !== loadToken) return;
      if (next) await goto(`${resolve('/play/[id]', { id: next })}?list=${list}&start=0`, { replace: true });
    } catch {
      // The list is gone or the server is: stay on the last picture.
    }
  }

  // Attach the source whenever a new plan arrives.
  let attached: PlanResponse | null = null;
  // What the <video> holds: while a device plays, a new plan goes to the device and not into this page.
  let loaded: PlanResponse | null = null;
  $effect(() => {
    if (gone || view.kind !== 'ready' || !video) return;
    const p = view.plan;
    if (attached === p) return;
    attached = p;
    const from = partBase(p.parts ?? [], p.fileId);
    base = from;
    time = from + p.startMs;
    const hold = holdAfterMove;
    holdAfterMove = false;
    // Untracked: only a new plan may load again. Reading the capabilities here once loaded the old file a second time
    // while the next plan was on its way.
    untrack(() => {
      if (castHere) return void ((levels = []), castLoad(p, from + p.startMs));
      moving = false;
      loadHere(p, p.startMs, hold);
    });
  });
  function loadHere(p: PlanResponse, startMs: number, hold: boolean) {
    if (!video) return;
    loaded = p;
    if (!engine) {
      engine = new NativeEngine(video);
      engine.on((e) => {
        if (e.type === 'quality') {
          // A ladder of prepared versions starts at the chosen limit; later the person picks from the ladder itself.
          const first = !levels.length && e.levels.length > 1;
          levels = e.levels;
          if (listed.length) {
            curLevel = e.current;
            autoLevel = e.auto;
            const n = pin ? levels.findIndex((l) => l.id === pin) : -1;
            if (first && n >= 0) engine?.setQuality(n);
            return;
          }
          if (first && (quality || (converting && quality === 0))) {
            engine?.setQuality(levelFor(levels, quality || Infinity));
            // The level event for this comes with its first picture.
            autoLevel = false;
            return;
          }
          curLevel = e.current;
          autoLevel = e.auto;
          return;
        }
        if (e.type === 'unsupported') view = { kind: 'unsupported', reason: 'other', causes: [] };
        else if (live && (started || e.message === 'network')) stationAway();
        else failed();
      });
    }
    // The list that ran may have named its levels until now.
    levels = [];
    // A live channel starts at the live edge (-1), a recording at its start.
    void engine.load(engineUrl(p.hls ?? p.url), live ? -1 : startMs / 1000, lineKbps).then(() => {
      // Jumped into another file while paused: stay paused.
      if (hold && loaded === p) video?.pause();
    });
    engine.setSubPosition(subLook.position);
    void applySubtitle();
  }

  // Draws the chosen subtitle with the renderer of its format; the video never reloads. If ASS cannot run
  // (no wasm), the same track comes as WebVTT without its styling.
  async function applySubtitle() {
    if (!engine || view.kind !== 'ready' || !caps) return;
    const p = view.plan;
    const index = subIndex;
    if (index === null) {
      subState = { kind: 'off' };
      await engine.setSubtitle(null);
      return;
    }
    const track = p.streams.find((s) => s.index === index);
    const wanted = track ? subFormat(track, caps.subtitles) : null;
    if (!wanted) {
      subState = { kind: 'failed', index };
      return;
    }
    const sig = sigOf(p.url);
    const spec = (format: SubtitleSpec['format']): SubtitleSpec => ({
      format,
      url: (at) => engineUrl(format === 'vtt' ? subtitlePath(p.playSessionId, index, sig, at) : subtitleFile(p.playSessionId, index, sig, format)),
      fontUrls: format === 'ass' ? (p.fonts ?? []).map((f) => engineUrl(fontPath(p.playSessionId, f.index, sig))) : []
    });
    subState = { kind: 'loading', index, format: wanted };
    try {
      await engine.setSubtitle(spec(wanted));
    } catch {
      if (subIndex !== index) return;
      if (wanted === 'ass') {
        try {
          subState = { kind: 'loading', index, format: 'vtt' };
          await engine.setSubtitle(spec('vtt'));
          if (subIndex === index) subState = { kind: 'on', index, format: 'vtt' };
        } catch {
          if (subIndex === index) subState = { kind: 'failed', index };
        }
        return;
      }
      subState = { kind: 'failed', index };
      return;
    }
    if (subIndex === index) subState = { kind: 'on', index, format: wanted };
  }

  const streams = $derived(view.kind === 'ready' ? view.plan.streams : []);
  const audios = $derived(streams.filter((s) => s.kind === 'audio'));
  const subs = $derived(streams.filter((s) => s.kind === 'subtitle'));
  // Chapters as the plan sends them (the server filters); no list = no button, no cuts.
  const chapters = $derived(view.kind === 'ready' ? planChapters(view.plan.chapters).map((c) => ({ ...c, from: c.from + base / 1000 })) : []);
  const chapterNow = $derived(chapterAt(time / 1000, chapters));
  const curAudio = $derived(audioIndex ?? planAudio ?? audios.find((a) => a.isDefault)?.index ?? audios[0]?.index);

  // How the sound of the chosen track reaches the speakers (chosen from the capabilities the browser sent), shown in the settings.
  const route = $derived(caps ? audioRoute(streams, curAudio, caps) : ({ kind: 'none' } as const));
  let side: SideAudio | null = null;
  let sideState = $state<SideState>({ kind: 'idle' });
  // The experiment: only when the route says `side`. If it cannot start, the picture's own AAC sound (the server path) is unmuted again.
  $effect(() => {
    if (view.kind !== 'ready' || !video || route.kind !== 'side' || curAudio === undefined) return;
    const p = view.plan;
    const s = new SideAudio(video);
    side = s;
    const off = s.onState((st) => (sideState = st));
    void s.start(engineUrl(audioFile(p.playSessionId, curAudio, sigOf(p.url))));
    return () => {
      off();
      s.stop();
      side = null;
      sideState = { kind: 'idle' };
    };
  });
  // The experiment is offered only where everything it needs exists, including the optional decoder file.
  let sideOffer = $state(false);
  $effect(() => {
    if (menuLevel === 'tracks' && sideAudioSupported()) void decoderPresent().then((ok) => (sideOffer = ok));
  });

  async function pickAudio(i: number) {
    if (i === curAudio) return;
    audioIndex = i;
    await replan();
  }
  async function pickFile(f: string) {
    if (f === (fileId ?? item?.files[0]?.id)) return;
    fileId = f;
    audioIndex = undefined;
    subIndex = null;
    subsOff = false;
    picked = false;
    await replan();
  }
  /** Goes on with another limit from the same place, with the same sound and subtitle. False: it did not come to that. */
  async function limitTo(q: Quality): Promise<boolean> {
    // Pressed again while it is on its way: whether it comes says the first one.
    if (q === quality) return !runsOn;
    if (!runsOn) ranIn = quality;
    quality = q;
    if (view.kind === 'ready') {
      const p = view.plan;
      const carried = !!lineKbps && !!sourceKbps && lineKbps >= sourceKbps;
      // Another level of the list that runs: nothing is loaded anew. Not for the original, which automatic takes too where the line carries it.
      if (converting && !casting && !ownHls() && q !== 0 && !(q === undefined && carried && onlyRate(p))) {
        const n = q === undefined ? -1 : stepLevel(levels, q);
        if (q === undefined || n >= 0) {
          stay();
          engine?.setQuality(n);
          held = q;
          return true;
        }
      }
      // The original runs and stays: only what is remembered changes.
      if (p.method !== 'transcode' && !(q ?? (lineKbps && !carried && sourceKbps))) {
        stay();
        return true;
      }
    }
    return (await replan(undefined, undefined, view.kind === 'ready' && (started || casting))) && view.kind === 'ready' && quality === q;
  }
  /** Picked by hand: kept for the next titles too, once it runs. */
  async function pickQuality(kbps: Quality) {
    if (await limitTo(kbps)) writeQuality(kbps);
  }
  /** A level of the film, picked by hand; undefined = by itself. In the running list nothing is loaded anew. */
  async function pickLevel(l: PlanLevel | undefined) {
    const q = l && choiceOf(l);
    if (listed.length && !casting && !ownHls()) {
      stay();
      const on = l ?? (follow ? undefined : startLevel(listed, engine?.lineKbps ?? lineKbps));
      quality = q;
      pin = on?.id;
      engine?.setQuality(on ? levels.findIndex((x) => x.id === on.id) : -1);
      return writeQuality(q);
    }
    if (q === quality) return;
    if (!runsOn) ranIn = quality;
    quality = q;
    if ((await replan(undefined, undefined, view.kind === 'ready' && (started || casting))) && view.kind === 'ready' && quality === q) writeQuality(q);
  }
  /** Whether the automatic may change while the film plays. Off: it stays where it is. */
  function setFollow(on: boolean) {
    follow = on;
    writeFollow(on);
    if (quality !== undefined || !listed.length || ownHls()) return;
    const n = on ? -1 : curLevel;
    pin = on ? undefined : levels[n]?.id;
    engine?.setQuality(n);
  }
  let dry: ReturnType<typeof setTimeout> | undefined;
  /** The file itself ran out of data though its line was measured as fast: from here on the list of the film follows the line. */
  function leaveFile() {
    clearTimeout(dry);
    if (quality !== undefined || !follow || listed.length || casting || live || view.kind !== 'ready' || (view.plan.levels?.length ?? 0) < 2) return;
    dry = setTimeout(() => {
      if (waiting && !gone && !runsOn && !moving && video && !video.paused) void replan(undefined, undefined, true);
    }, 600);
  }
  /**
   * Whether a smaller step would do anything: only a plan says so (the switch of the server, the right of the person). Asked within the
   * session that runs, which stays as it is (`probe`).
   */
  async function askSmaller() {
    if (live || casting || view.kind !== 'ready' || !session || !caps) return;
    const p = view.plan;
    const steps = stepsBelow(sourceKbps);
    if (p.levels?.length || !steps.length || p.fileId in smaller) return;
    try {
      smaller[p.fileId] = converts(await v1.plan({ itemId: id, fileId: p.fileId, playSessionId: p.playSessionId, capabilities: caps, startMs: p.startMs, audioIndex, maxBitrateKbps: steps.at(-1), probe: true })) === true;
    } catch {
      // No answer: no steps, and the next opening asks again.
    }
  }
  /** The place the server keeps for a title. */
  const storedMs = (it: Item | null) => it?.userData?.positionMs ?? 0;
  /** Ends a session on the engine: the stop report and its encode. */
  function dropSession(s: string, at: number) {
    v1.stop(s, at).catch(() => {});
    void v1.stopEncoding(s);
  }
  /** Ends the current play session on the engine (stop report and its encode), whatever state the page is in. */
  function endSession() {
    if (liveStream) {
      holdLine(v1.liveClose(liveStream));
      liveStream = '';
    }
    if (!session || stoppedSession === session) return;
    stoppedSession = session;
    dropSession(session, lastPlace());
  }
  /** The place to keep when the session ends: before the first picture the one the film is to go on at, or the one the title had. */
  const lastPlace = () => (casting ? Math.round(time) : started ? place() : (wanted ?? storedMs(item)));
  /** Leaving the player, in whatever way and phase: picture, sound and session end now, and nothing late starts again. */
  function shutdown() {
    if (gone) return;
    gone = true;
    loadToken++;
    moveToken++;
    clearTimeout(busyTimer);
    clearTimeout(retryTimer);
    clearTimeout(idleTimer);
    clearTimeout(soon);
    clearTimeout(dry);
    // After the end of a title its stop is already sent, its stream may still be open.
    if (session && stoppedSession === session) void v1.stopEncoding(session);
    endSession();
    side?.stop();
    engine?.destroy();
    engine = null;
  }
  /**
   * The server knows the session of the running film no more: it restarted, or the pause was longer than its address is
   * good for. The film goes on at its place in a new one; the last picture stays meanwhile, also while the server is still
   * on its way up. False when that was tried a moment ago: then the file itself is the trouble.
   */
  function renew(): boolean {
    if (live || casting || moving || !started || view.kind !== 'ready') return false;
    if (!mayRenew({ sinceMs: Date.now() - renewedAt, playedMs: renewedPlayed })) return false;
    renewedAt = Date.now();
    renewedPlayed = 0;
    renewing = true;
    void goPart(place(), !!video?.paused, partHere());
    return true;
  }
  /** The picture failed: before the first frame, one quiet retry with a fresh session, later a new session; after that the error. */
  function failed() {
    // While another file or session is on its way, the old address may fail as it likes.
    if (view.kind !== 'ready' || moving) return;
    if (runsOn) return void (broke = true);
    if (renew()) return;
    // The browser cannot play the way the server chose after all: the next one, at once, in the end a converted picture.
    // (A stream that did not start is asked for once more first: it may have been the line.)
    const way = view.plan.method === 'direct_play' || retried ? nextWay(view.plan, tried, started, live) : null;
    if (way) {
      tried = way;
      retried = false;
      void stepOn();
      return;
    }
    if (!live && !started && !retried) {
      retried = true;
      const at = base + view.plan.startMs;
      const into = partHere();
      endSession();
      attached = null;
      waiting = true;
      retryTimer = setTimeout(() => void plan(at, into), 2000);
      return;
    }
    if (live) {
      // The station is given back: many providers allow one stream.
      endSession();
      engine?.unload();
    }
    view = { kind: 'error', message: t('Das Video lässt sich in deinem Browser nicht abspielen.'), app: true };
  }
  /** The same place again, in the next way. */
  async function stepOn() {
    const at = started ? place() : base + (view.kind === 'ready' ? view.plan.startMs : 0);
    const into = partHere();
    endSession();
    attached = null;
    waiting = true;
    await plan(at, into);
  }
  /** An HLS encode keeps running on the engine until it is told to stop (one per user at a time). */
  async function endStream() {
    if (view.kind === 'ready' && view.plan.hls) {
      await v1.stopEncoding(view.plan.playSessionId);
    }
  }
  /** The part the page is in; the loaded file knows it even where the lengths do not. */
  const partHere = () => (view.kind === 'ready' ? parts.find((x) => x.fileId === (view as Extract<PlayerView, { kind: 'ready' }>).plan.fileId) : undefined);
  /** `on`: what runs goes on until the new one is there. True when no other change came in between. */
  async function replan(at = casting ? Math.round(time) : place(), into = partHere(), on = false): Promise<boolean> {
    const my = ++moveToken;
    runsOn = on;
    broke = false;
    // A person has one place for a conversion: what is loaded plays on, and the new one gets the place. A late piece would start the old one again.
    engine?.hold(true);
    // Another sound or version for a film that stands: it stays standing. (`goPart` says so itself.)
    if (!moving && started && view.kind === 'ready') holdAfterMove = casting ? false : !!video?.paused;
    attached = null;
    waiting = true;
    // Safari's own player cannot be told to stop loading. There the server gives the place to the new one, and the old one ends once it is let go.
    const old = view.kind === 'ready' ? view.plan : undefined;
    const late = !!old?.hls && !casting && ownHls() && (into?.fileId ?? fileId ?? old.fileId) === old.fileId;
    if (!late) await endStream();
    if (my === moveToken && !gone) await plan(at, into);
    if (late && !(view.kind === 'ready' && view.plan.playSessionId === old.playSessionId)) {
      await tick();
      void v1.stopEncoding(old.playSessionId).catch(() => {});
    }
    if (my !== moveToken) return false;
    runsOn = false;
    return true;
  }
  /** Goes on in another file of the film, at the place `at` (ms of the whole film). `hold` = stay paused there. */
  async function goPart(at: number, hold: boolean, into = parts.find((x) => x.fileId === partAt(parts, at)?.fileId)) {
    if (!moving) holdAfterMove = hold;
    moving = true;
    time = at;
    video?.pause();
    await replan(at, into);
  }
  /** The running file has ended: the next part follows by itself. False after the last one. */
  function partFollows(): boolean {
    const next = view.kind === 'ready' ? partAfter(parts, view.plan.fileId) : undefined;
    if (next) void goPart(next.offsetMs, false, next);
    return !!next;
  }
  function pickSub(i: number | null) {
    subIndex = i;
    subsOff = i === null;
    void applySubtitle();
    // At once: who leaves before the next report has still chosen.
    report('progress');
  }

  // ---- controls ----
  // In a group a click only asks; the group's command comes back to everyone (this one too) and moves the picture.
  // ---- Chromecast: the device plays the plan's signed address; this page only remote-controls it ----
  let castHere = $state(false);
  const casting = $derived(castHere && cast.state.kind === 'casting');
  const castDevice = $derived(casting && cast.state.kind === 'casting' ? cast.state.device : '');
  $effect(() => {
    const s = cast.state;
    if (!castHere || s.kind !== 'casting') return;
    untrack(() => {
      if (!moving) time = base + s.positionMs;
      if (s.durationMs) duration = wholeS(s.durationMs / 1000);
      paused = s.paused;
      waiting = s.buffering;
      volume = s.volume;
      muted = s.muted;
    });
  });
  /** What the device plays for this plan, or why it cannot. */
  function castMedia(p: PlanResponse, startMs: number) {
    const playable = castPlayable({ url: p.url, container: p.container, streams: p.streams, audioIndex: curAudio, needsHls: needsHlsFor(p.method, p.streams, audioIndex) });
    if (!playable.ok) return { problem: playable.reason };
    const shown = subIndex !== null ? p.streams.find((s) => s.kind === 'subtitle' && s.index === subIndex) : undefined;
    return buildCastMedia({
      playable,
      // The step that was chosen in the running list; the plan still names the one it began with.
      url: held ? limitedUrl(p.url, held) : p.url,
      title: heading.title,
      subtitle: heading.sub,
      startMs,
      durationMs: p.durationMs ?? (duration > 0 && !parts.length ? duration * 1000 : undefined),
      subtitle_track: shown && subFormat(shown, ['vtt', 'srt']) ? { index: shown.index, path: subtitlePath(p.playSessionId, shown.index, sigOf(p.url)), language: shown.language, name: shown.title ?? shown.language } : undefined,
      toAbsolute: engineUrl
    });
  }
  let castFailedAt: number | null = null;
  /** Another file for the running device session. If the device cannot play it, this page goes on. */
  async function castLoad(p: PlanResponse, at: number) {
    const m = castMedia(p, p.startMs);
    const ok = !('problem' in m) && (await cast.loadMedia(m));
    if (view.kind !== 'ready' || view.plan !== p) return;
    moving = false;
    if (ok) return;
    if ('problem' in m) notice = castProblemText(m.problem);
    castFailedAt = at;
    cast.disconnect();
    castFailedAt = null;
  }
  async function startCast() {
    if (!item || view.kind !== 'ready' || !video || live || moving || cast.state.kind === 'connecting') return;
    notice = '';
    const m = castMedia(view.plan, video.currentTime * 1000);
    if ('problem' in m) return void (notice = castProblemText(m.problem));
    video.pause();
    castHere = true;
    await cast.start(m, {
      onProgress: (pos, isPaused) => {
        if (session && !moving) v1.progress(session, base + pos, isPaused, curAudio, subtitleReport(subIndex, subsOff)).catch(() => {});
      },
      onEnd: (pos, wasPlaying) => {
        // Back in the browser at the device's place.
        castHere = false;
        if (gone || !video) return;
        const at = castFailedAt ?? (moving ? time : resumeAt(base + pos, duration * 1000));
        castFailedAt = null;
        time = at;
        paused = true;
        controls = true;
        if (moving) return;
        if (view.kind === 'ready' && loaded !== view.plan) {
          // The device went on in another file than the one loaded here.
          loadHere(view.plan, at - base, !wasPlaying);
          return;
        }
        video.currentTime = (at - base) / 1000;
        if (wasPlaying) void video.play().catch(() => {});
        report('progress');
      },
      onFinished: () => {
        if (partFollows()) return;
        paused = true;
        if (endAction({ hasNext: !!nextEp, dismissed: cardDismissed, auto: prefs.autoPlayNext }) === 'next') void playNext();
        else (report('stop'), void nextInList());
      }
    });
    if (cast.state.kind === 'error') {
      notice = castProblemText(cast.state.reason);
      cast.dismiss();
    }
    if (cast.state.kind !== 'casting') castHere = false;
  }
  const castToggle = () => (casting ? cast.disconnect() : void startCast());
  /** The one button for another screen: my devices, and a Chromecast where this browser can. */
  const canCast = $derived(castButtonShown(cast.state));
  const elsewhere = $derived(!casting && remote.targets.length > 0);
  function goElsewhere(b: HTMLElement) {
    if (!elsewhere) return castToggle();
    // A film in parts keeps its place over all of them; only a single file is named.
    const what = () => (item ? { id: item.id, startMs: lastPlace(), file: parts.length ? undefined : fileId } : undefined);
    deviceMenu(b, what, { here: true, more: canCast ? [{ n: 'cast', label: t('Auf ein Gerät übertragen'), pick: castToggle }] : [], sent: close });
  }
  const setVolume = (v: number) => (casting ? cast.setVolume(v) : ((volume = v), (muted = false)));
  const toggleMuted = () => (casting ? cast.toggleMute() : (muted = !muted));
  $effect(() => {
    void cast.init();
  });

  const toggle = () => {
    if (casting) return void cast.playPause();
    if (!video) return;
    if (video.paused) void video.play().catch(() => {});
    else video.pause();
  };
  /** `final` = the finger is up: only then the player opens another file of the film. */
  function seekTo(sec: number, final = true) {
    const part = partAt(parts, sec * 1000);
    if (part && view.kind === 'ready' && (moving || part.fileId !== view.plan.fileId)) {
      if (final) void goPart(Math.round(sec * 1000), casting ? false : (video?.paused ?? false));
    } else if (casting) cast.seek(sec * 1000 - base);
    else if (video) video.currentTime = sec - base / 1000;
  }
  const seekBy = (s: number) => video && !live && seekTo(Math.min(Math.max(0, (casting ? time : place()) / 1000 + s), duration || Infinity));
  const ratio = $derived(duration > 0 ? Math.min(1, time / (duration * 1000)) : 0);
  const fullscreen = () => (isFullscreen(document, video) ? void exitFullscreen(document, video) : void enterFullscreen(root, video));

  // Text cues sit above the control bar while it is up and on the picture, not in the letterbox bar.
  // Every other visible control over the picture (`data-cue-avoid`: the centre row) is reported as a band too.
  const liftCues = () => {
    const up = controls && bottomBar;
    const top = video?.getBoundingClientRect().top ?? 0;
    const bands = up
      ? [...(root?.querySelectorAll('[data-cue-avoid]') ?? [])].map((el) => {
          const r = el.getBoundingClientRect();
          return { top: r.top - top, bottom: r.bottom - top };
        })
      : [];
    engine?.setSubControlsHeight(up ? bottomBar!.offsetHeight : 0, bands);
  };
  $effect(() => {
    controls;
    bottomBar;
    liftCues();
    const v = video;
    window.addEventListener('resize', liftCues);
    v?.addEventListener('resize', liftCues);
    v?.addEventListener('loadedmetadata', liftCues);
    return () => {
      window.removeEventListener('resize', liftCues);
      v?.removeEventListener('resize', liftCues);
      v?.removeEventListener('loadedmetadata', liftCues);
    };
  });

  // The controls leave after four quiet seconds of a running film (app: PlayerScreen.swift `hideWhenIdle`).
  const REST_MS = 4000;
  let pulling = $state(false);
  let pointer: { x: number; y: number } | undefined;
  // Tab walks through the controls: they stay under the keyboard until the mouse takes over.
  let walking = false;
  const inUse = () =>
    paused || !!menu || findSubs || scrubbing || pulling || casting || !!document.querySelector('.s-menu') || (walking && document.activeElement !== video && !!root?.contains(document.activeElement));
  function rest() {
    clearTimeout(idleTimer);
    let used = false;
    const look = () => {
      // Something still needs them: ask again, and count anew once it is done. A single look left them up for good.
      if (inUse()) {
        used = true;
        idleTimer = setTimeout(look, 250);
      } else if (used) rest();
      else controls = false;
    };
    idleTimer = setTimeout(look, REST_MS);
  }
  function wake(asked = false) {
    // On the way to the card the pointer must not take it away.
    if (!asked && cardUp) return;
    if (asked || !controls) deliberate = asked;
    controls = true;
    rest();
  }
  function pointerMoved(e: MouseEvent) {
    // Safari tells of a move when something changes under a resting pointer; the controls leaving does that (app: under 2 pt is none).
    if (pointer && Math.abs(pointer.x - e.clientX) < 2 && Math.abs(pointer.y - e.clientY) < 2) return;
    pointer = { x: e.clientX, y: e.clientY };
    walking = false;
    wake();
  }
  function pointerLeft() {
    if (!inUse()) controls = false;
  }
  $effect(() => {
    paused;
    menu;
    // Untracked: it reads `controls`, and their leaving would bring them back at once.
    untrack(() => wake());
    return () => clearTimeout(idleTimer);
  });

  function report(kind: 'progress' | 'stop') {
    if (gone || !session || !video || view.kind !== 'ready' || (moving && kind === 'progress')) return;
    // The pause that ends a stopped session says nothing new.
    if (kind === 'progress' && stoppedSession === session && video.paused) return;
    if (kind === 'stop') {
      if (stoppedSession === session) return;
      stoppedSession = session;
    }
    const pos = kind === 'stop' ? lastPlace() : casting ? Math.round(time) : place();
    const line = listed.length && !casting ? engine?.lineKbps : undefined;
    if (line) noteLineSpeed(line);
    const call = kind === 'stop' ? v1.stop(session, pos) : v1.progress(session, pos, casting ? paused : video.paused, curAudio, subtitleReport(subIndex, subsOff), line);
    const of = session;
    call.catch((e: unknown) => {
      // Nothing that is watched from here on would be kept.
      if (kind === 'progress' && e instanceof ApiError && e.status === 404 && of === session) renew();
    });
    lastReport = Date.now();
  }

  /** The other devices follow a jump and the end of a pause at once; a line that is pulled says only where it ends. */
  let soon: ReturnType<typeof setTimeout> | undefined;
  function reportSoon() {
    if (!started || live) return;
    clearTimeout(soon);
    soon = setTimeout(() => report('progress'), 300);
  }

  // ---- the other devices of this person steer this player: the phone takes the film over from here ----
  /** What the player app calls itself in the message it sends right before it takes a film over. */
  const TAKEOVER = 'Swiftly-Uebernahme';
  $effect(() => {
    if (live) return;
    events.control(['PlayState', 'DisplayMessage']);
    const off = events.on('remote', (m) => untrack(() => obey(m)));
    return () => {
      off();
      events.control(null);
    };
  });
  function obey(m: Said) {
    if (gone) return;
    const d = (m.data ?? {}) as { Command?: string; Name?: string; SeekPositionTicks?: number; Arguments?: { Header?: string; Text?: string } };
    if (m.messageType === 'GeneralCommand') {
      if (d.Name === 'DisplayMessage' && d.Arguments?.Text && d.Arguments.Header !== TAKEOVER) void toast(d.Arguments.Text, 'info');
      return;
    }
    if (m.messageType !== 'Playstate') return;
    if (d.Command === 'Stop') {
      const there = casting;
      close();
      // The film on the television ends with it.
      if (there) cast.disconnect();
      return;
    }
    if (view.kind !== 'ready') return;
    switch (d.Command) {
      case 'Pause':
        if (!paused) toggle();
        break;
      case 'Unpause':
        if (paused) toggle();
        break;
      case 'PlayPause':
        toggle();
        break;
      case 'Seek':
        if (typeof d.SeekPositionTicks === 'number') seekTo(Math.min(Math.max(0, d.SeekPositionTicks / 1e7), duration || Infinity));
        break;
      case 'Rewind':
        seekBy(-SKIP_S);
        break;
      case 'FastForward':
        seekBy(SKIP_S);
        break;
      case 'NextTrack':
        if (nextEp) void playNext();
        break;
    }
  }

  // Did the person come from another page of the app? Then closing goes back there. Opened by its address or reloaded there
  // is no such page: going back would leave the app or do nothing.
  let fromApp: boolean | undefined;
  afterNavigate((n) => void (fromApp ??= n.from !== null));
  // Back, a link, the logo: the film ends at the click, not when the next page is there.
  beforeNavigate((n) => {
    if (!n.willUnload && n.to?.route.id !== page.route.id) shutdown();
  });

  function close() {
    // A second click must not go back twice.
    if (gone) return;
    shutdown();
    void exitFullscreen(document, video);
    if (fromApp) history.back();
    else void goto(liveKind ? resolve('/livetv') : resolve('/item/[id]', { id }), { replace: true });
  }

  function key(e: KeyboardEvent) {
    if (e.key === 'Tab') walking = true;
    // An open menu has the keys; Esc closes it, nothing reaches the film behind it.
    if (findSubs || (menu && !['Escape', 't'].includes(e.key))) return;
    if (view.kind !== 'ready' || (e.target instanceof HTMLElement && ['INPUT', 'TEXTAREA'].includes(e.target.tagName))) {
      if (e.key === 'Escape') close();
      else if (e.key === 'f' && view.kind !== 'ready') fullscreen();
      return;
    }
    wake(true);
    // A line that is pulled with the arrows has answered already.
    if (e.defaultPrevented) return;
    switch (e.key) {
      case ' ':
      case 'k':
        e.preventDefault();
        if (!(e.target instanceof HTMLButtonElement)) toggle();
        break;
      case 'ArrowLeft':
        seekBy(-SKIP_S);
        break;
      case 'ArrowRight':
        seekBy(SKIP_S);
        break;
      case 'ArrowUp':
      case 'ArrowDown':
        e.preventDefault();
        setVolume(Math.min(1, Math.max(0, (muted ? 0 : volume) + (e.key === 'ArrowUp' ? 0.05 : -0.05))));
        break;
      case 'f':
        fullscreen();
        break;
      case 'm':
        toggleMuted();
        break;
      case 't':
        if (!live) openMenuAt('tracks');
        break;
      case 'n':
        if (nextEp) void playNext();
        break;
      case 'Escape':
        if (menu) menuLevel = null;
        else if (!isFullscreen(document, video)) close();
        break;
    }
  }

  // Behind a page that says what is wrong nothing goes on playing.
  $effect(() => {
    if (view.kind !== 'ready') video?.pause();
  });

  $effect(() => {
    if (video) {
      video.volume = volume;
      video.muted = muted;
    }
  });

  $effect(() => {
    // The tab closes or loads anew: no way back into this session.
    const h = () => {
      endSession();
      try {
        sessionStorage.setItem(PLAYED, playing);
      } catch {
        /* no store: the address counts */
      }
    };
    window.addEventListener('pagehide', h);
    return () => {
      window.removeEventListener('pagehide', h);
      // Leaving the player inside the app (back, logo, another title) ends the session like closing it.
      shutdown();
    };
  });

  const left = $derived(Math.max(0, (duration - time / 1000) * 1000));
  const files = $derived(item?.files ?? []);
  const sourceKbps = $derived(view.kind === 'ready' ? fileKbps(files.find((f) => f.id === (view as Extract<PlayerView, { kind: 'ready' }>).plan.fileId), view.plan.durationMs) : undefined);

  // ---- menus ----
  function openMenuAt(from: Menu) {
    menuLevel = menuLevel === from ? null : from;
    if (menuLevel === 'options') void askSmaller();
    wake(true);
  }

  /** "Deutsch" and behind it "AAC · 5.1" (app: `TrackLabel`). */
  const trackLabel = (s: (typeof subs)[number], n: number) => {
    const label = trackName(s, n + 1, lang);
    return { label, tech: trackTech(s, label) };
  };
  const input = $derived.by((): MenuInput => {
    const fmt = (s: (typeof subs)[number]) => (caps ? subFormat(s, caps.subtitles) : null);
    const levelPick = (l: QualityLevel, n: number) => ({ id: `q:${n}`, label: levelName(l), detail: `${(l.bitrateKbps / 1000).toFixed(1)} Mbit/s`, on: !autoLevel && n === curLevel });
    const method = view.kind === 'ready' ? view.plan.method : 'direct_play';
    const browserPicks = view.kind === 'ready' && !!view.plan.ladderUrl && view.plan.hls === view.plan.ladderUrl && levels.length < 2;
    const way = method === 'direct_play' ? 'Direct Play' : method === 'transcode' ? 'Transcode' : 'Direct Stream';
    const now = view.kind === 'ready' ? (held ?? running(view.plan)) : 0;
    const steps = view.kind === 'ready' && smaller[view.plan.fileId] ? stepsBelow(sourceKbps) : [];
    // By itself: only where the server has something to choose from.
    const auto = steps.length > 0 && quality === undefined;
    const runs = converting && levels[curLevel] ? stepName(levels[curLevel].bitrateKbps) : now === 0 ? t('Original') : now ? stepName(now) : undefined;
    const on = (k: number) => !auto && now === k;
    const mine = view.kind === 'ready' ? (view.plan.levels ?? []) : [];
    const plays = listed.find((l) => l.id === levels[curLevel]?.id) ?? (listed.length ? listed.find((l) => l.height === shownH) : mine.find((l) => l.kind === 'original'));
    const stays = quality === undefined ? undefined : listed.length ? listed.find((l) => l.id === pin) : chosen(mine, quality);
    const ofFilm: Pick<MenuInput, 'levels' | 'autoLevel' | 'steps' | 'qualityValue' | 'follow' | 'oneQuality'> | undefined = mine.length
      ? {
          levels: mine.map((l) => ({ id: `level:${l.id}`, ...levelRow(l, mine), on: l.id === stays?.id })),
          autoLevel: { id: 'level:auto', label: t('Automatisch'), detail: !stays && plays ? levelRow(plays, mine).label : undefined, on: !stays },
          steps: [],
          oneQuality: mine.length === 1,
          qualityValue: stays ? levelRow(stays, mine).label : t('Automatisch'),
          follow: stays ? undefined : follow
        }
      : undefined;
    return {
      tab: 'subs',
      live,
      speed,
      sleep,
      fill,
      subSize,
      subLook,
      subs: subs.map((s, n) => ({ id: `sub:${s.index}`, ...trackLabel(s, n), detail: fmt(s) ? undefined : t('Dieses Format zeigt der Browser nicht'), on: subIndex === s.index, disabled: !fmt(s) })),
      audios: audios.map((a, n) => ({ id: `a:${a.index}`, ...trackLabel(a, n), on: a.index === curAudio })),
      chapters: chapters.map((c, n) => ({ id: `chapter:${n}`, label: c.name || t('Kapitel {n}', { n: n + 1 }), detail: clock(c.from * 1000), on: n === chapterNow })),
      sideOffer: sideOffer ? { on: sideAudioSetting() } : null,
      // The files of a film in parts are no versions: the player goes through them by itself.
      versions: (parts.length ? [] : files.filter((f) => !mine.some((l) => l.kind === 'file' && l.fileId === f.id))).map((f) => ({ id: `f:${f.id}`, label: f.name, detail: [f.container?.toUpperCase(), size(f.size)].filter(Boolean).join(' · '), on: f.id === (fileId ?? files[0]?.id) })),
      levels: converting ? [] : levels.map(levelPick),
      autoLevel: { id: 'q:-1', label: t('Automatisch'), detail: levelName(levels[curLevel]), on: autoLevel },
      steps: browserPicks
        ? [{ id: 'q:-1', label: t('Automatisch'), on: true }]
        : [
            ...(steps.length ? [{ id: 'limit:auto', label: t('Automatisch'), detail: auto ? runs : undefined, on: auto }] : []),
            { id: 'limit:0', label: t('Original'), detail: on(0) ? way : undefined, on: on(0) },
            ...steps.map((s) => ({ id: `limit:${s}`, label: stepName(s), on: on(s) }))
          ],
      qualityValue: auto ? t('Automatisch') : !converting && levels.length > 1 ? (autoLevel ? t('Automatisch') : levelName(levels[curLevel])) : browserPicks ? t('Automatisch') : now === 0 ? t('Original') : steps.includes(now ?? -1) ? stepName(now!) : way,
      decimal: lang === 'de' ? ',' : '.',
      ...ofFilm
    };
  });

  function pick(id: string) {
    const [k, v] = [id.split(':')[0], id.slice(id.indexOf(':') + 1)];
    if (id === 'sub:off') pickSub(null);
    else if (k === 'sub') pickSub(Number(v));
    else if (k === 'a') void pickAudio(Number(v));
    else if (k === 'side') (setSideAudioSetting(!sideAudioSetting()), location.reload());
    else if (k === 'speed') speed = Number(v);
    else if (k === 'sleep') sleep = Number(v);
    else if (k === 'fill') fill = v === '1';
    else if (k === 'subsize') (subSize = v as SubSize, writeSubSize(subSize), void saveAccountLook({ size: subSize }));
    else if (k === 'subcolour') (subLook = { ...subLook, colour: v as SubLook['colour'] }, writeSubLook(subLook), void saveAccountLook({ look: { colour: subLook.colour } }));
    else if (k === 'subbg') (subLook = withGround(subLook, v as SubGround), writeSubLook(subLook), void saveAccountLook({ look: { background: subLook.background } }));
    else if (k === 'subpos') (subLook = { ...subLook, position: v as SubLook['position'] }, writeSubLook(subLook), void saveAccountLook({ look: { position: subLook.position } }), engine?.setSubPosition(subLook.position));
    else if (k === 'q') engine?.setQuality(Number(v));
    else if (k === 'level') void pickLevel(view.kind === 'ready' ? view.plan.levels?.find((l) => l.id === v) : undefined);
    else if (k === 'follow') setFollow(!follow);
    else if (k === 'limit') void pickQuality(v === 'auto' ? undefined : Number(v));
    else if (k === 'f') void pickFile(v);
    else if (k === 'chapter') jumpToChapter(Number(v));
  }
  // A chosen chapter: seek to its start, the menu goes, the controls stay up for the usual time.
  function jumpToChapter(n: number) {
    const c = chapters[n];
    if (!c) return;
    time = c.from * 1000;
    seekTo(c.from);
    menuLevel = null;
    wake();
  }
  // The sleep timer: the film stops, the choice goes back to off.
  $effect(() => {
    if (!sleep) return;
    const h = setTimeout(() => {
      sleep = 0;
      if (!paused) toggle();
      notice = t('Schlafzeit abgelaufen.');
    }, sleep * 60_000);
    return () => clearTimeout(h);
  });
  const closeMenu = () => ((menuLevel = null), wake(true));
  // The next programme begins while the channel runs: it takes the title.
  $effect(() => {
    if (!following || wallClock < following.startMs) return;
    programme = following;
    following = undefined;
    heading = { title: programme.title, sub: station };
  });
  const liveSub = $derived(live && programme ? `${heading.sub} · ${t('Noch {n} Min.', { n: Math.max(0, Math.ceil((programme.endMs - wallClock) / 60_000)) })}` : heading.sub);
  /** Another episode from the strip: the new address starts it (and ends this session). */
  function openEpisode(e: string) {
    closeMenu();
    keepVersion();
    void goto(resolve('/play/[id]', { id: e }), { replace: true });
  }

  /** Another channel takes the place of this one; the way back stays the same. */
  function openChannel(c: string) {
    closeMenu();
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    if (c !== id) void goto(`${resolve('/play/[id]', { id: c })}?live=channel`, { replace: true });
  }

  // ---- next episode ----
  async function loadNext(it: Item) {
    nextEp = null;
    cardDismissed = false;
    cardSince = 0;
    if (it.kind !== 'episode') return;
    try {
      const next = await v1.next(it.id);
      if (item?.id === it.id) nextEp = next.episode ?? null;
    } catch {
      // No card without an answer.
    }
  }
  const segments = $derived(view.kind === 'ready' ? view.plan.segments?.map((s) => ({ ...s, startMs: s.startMs + base, endMs: s.endMs + base })) : undefined);
  const cardFrom = $derived(cardWindow(duration, segments));
  const card = $derived(cardState({ timeS: time / 1000, durationS: duration, hasNext: !!nextEp, dismissed: cardDismissed, since: cardSince, auto: prefs.autoPlayNext, windowS: cardFrom }));
  // The card stands only while the controls and menus are closed (app: PlayerScreen.swift `offeringPresent`); its place in the button row is then a plain "Nächste Folge".
  const cardUp = $derived(card.kind === 'shown' && !menu && !controls);
  const nextPill = $derived(!cardUp && controls && cardState({ timeS: time / 1000, durationS: duration, hasNext: !!nextEp, dismissed: false, since: 0, auto: true, windowS: cardFrom }).kind === 'shown');
  async function playNext() {
    const n = nextEp;
    if (!n || gone) return;
    const my = loadToken;
    report('stop');
    video?.pause();
    await endStream().catch(() => {});
    // Closed, or already in another title, while the server ended the old stream.
    if (my !== loadToken) return;
    keepVersion();
    await goto(`${resolve('/play/[id]', { id: n.id })}?start=0`, { replace: true });
  }
  // The countdown runs while the card is up and the film plays; at the end it starts the next one.
  $effect(() => {
    if (card.kind !== 'shown' || !prefs.autoPlayNext) {
      cardSince = 0;
      return;
    }
    // Behind the controls or a menu the countdown waits.
    if (!cardUp) return;
    const h = setInterval(() => {
      if (!paused) cardSince += 0.25;
      if (countdownDone(cardSince)) {
        clearInterval(h);
        void playNext();
      }
    }, 250);
    return () => clearInterval(h);
  });
  // ---- skip intro / recap / credits: the server marks the sections (`plan.segments`), the pill offers the jump ----
  const offer = $derived(view.kind === 'ready' && !live ? skipOffer(time, duration * 1000, segments) : null);
  let skipClock = $state.raw<SkipClock>(skipClockIdle);
  let skipLast = 0;
  // Play time since the offer appeared: a seek (big step) never counts as time shown.
  $effect(() => {
    const now = time;
    const step = (now - skipLast) / 1000;
    skipLast = now;
    const o = offer;
    const on = !paused;
    // The clock is read untracked: the effect writes it, it must not wake itself.
    skipClock = skipStep(untrack(() => skipClock), o, step > 0 && step <= 1.5 ? step : 0, on);
  });
  const skipUp = $derived(!cardUp && !menu && skipShown(offer, skipClock, controls));
  function skipNow() {
    if (!video) return;
    // `offer` is derived from `time`: read the target before `time` moves, afterwards `offer` is already null.
    const to = skipTarget(offer);
    if (to === null) return;
    time = to * 1000;
    seekTo(to);
    wake(true);
  }
  const code = (e: Item) => [e.seasonNumber ? `S${e.seasonNumber}` : '', e.episodeNumber ? `F${e.episodeNumber}` : ''].filter(Boolean).join(' · ');

  // ---- clicks and taps on the picture (app: PlayerPointer.swift): one shows or hides the controls, one in the middle plays or pauses,
  // two on a side jump and every further one adds to it, holding plays at double speed ----
  const MIDDLE = { w: 108, h: 132 };
  let lastTap = { t: 0, side: 0 };
  let tapTimer: ReturnType<typeof setTimeout> | undefined;
  let jumpTimer: ReturnType<typeof setTimeout> | undefined;
  let holdTimer: ReturnType<typeof setTimeout> | undefined;
  let fast = $state(false);
  function pressVideo(e: PointerEvent) {
    if (e.button !== 0 || live || paused) return;
    clearTimeout(holdTimer);
    holdTimer = setTimeout(() => (fast = true), 450);
  }
  function releaseHold(): boolean {
    clearTimeout(holdTimer);
    const was = fast;
    fast = false;
    return was;
  }
  function tapVideo(e: PointerEvent) {
    if (releaseHold() || e.button !== 0) return;
    const now = performance.now();
    if (Math.abs(e.clientX - innerWidth / 2) < MIDDLE.w / 2 && Math.abs(e.clientY - innerHeight / 2) < MIDDLE.h / 2) return void toggle();
    const side = e.clientX < innerWidth / 2 ? -1 : 1;
    const chained = jump !== null && Math.sign(jump.n) === side && now - lastTap.t < 500;
    if (!live && lastTap.side === side && (chained || now - lastTap.t < 260)) {
      clearTimeout(tapTimer);
      lastTap = { t: now, side };
      seekBy(side * SKIP_S);
      jump = { n: (chained && jump ? jump.n : 0) + side * SKIP_S, k: (jump?.k ?? 0) + 1 };
      clearTimeout(jumpTimer);
      jumpTimer = setTimeout(() => (jump = null), 700);
      return;
    }
    const wasUp = controls;
    lastTap = { t: now, side };
    clearTimeout(tapTimer);
    tapTimer = setTimeout(() => (wasUp && deliberate ? (controls = false) : wake(true)), live ? 0 : 260);
  }

  // The ring stands only for a wait one can feel; after 8 s the line is to blame.
  let slow = $state(false);
  let cut = $state(false);
  $effect(() => {
    slow = cut = false;
    if (!waiting) return;
    const a = setTimeout(() => (slow = true), 400);
    const b = setTimeout(() => (cut = true), 8000);
    return () => (clearTimeout(a), clearTimeout(b));
  });
  // A film that stands sends no reports, and Safari says nothing when the address of its file is no longer good (the server
  // restarted): it asks for the same piece hundreds of times a second and even calls itself ready. So the clock of the film counts:
  // after 2 seconds without a step, and every 5 from then on, the server is asked whether it still knows the film.
  $effect(() => {
    const v = video;
    if (!v || paused || live || casting) return;
    let [last, still] = [-1, 0];
    const timer = setInterval(() => {
      still = v.currentTime === last && !v.ended ? still + 1 : 0;
      last = v.currentTime;
      if (started && still % 5 === 2) report('progress');
    }, 1000);
    return () => clearInterval(timer);
  });

  // ---- effects: speed, picture, full screen, the form, the end-time choice ----
  $effect(() => {
    if (!video) return;
    video.playbackRate = fast ? 2 : speed;
    video.defaultPlaybackRate = speed;
  });
  $effect(() => {
    const v = video;
    if (!v) return;
    const sync = () => {
      full = isFullscreen(document, v);
      fsOk = fsApi(root, v) !== 'none';
    };
    sync();
    const doc = ['fullscreenchange', 'webkitfullscreenchange'];
    const vid = ['webkitbeginfullscreen', 'webkitendfullscreen', 'loadedmetadata'];
    doc.forEach((n) => document.addEventListener(n, sync));
    vid.forEach((n) => v.addEventListener(n, sync));
    return () => {
      doc.forEach((n) => document.removeEventListener(n, sync));
      vid.forEach((n) => v.removeEventListener(n, sync));
    };
  });
  // iPhone: turning to landscape while a film plays goes to the native full screen (the browser may ask for a tap first).
  $effect(() => {
    const mq = matchMedia('(orientation: landscape)');
    let was = mq.matches;
    const h = () => {
      const landscape = mq.matches;
      if (enterOnRotate({ landscape, wasLandscape: was, playing: !paused, touch: matchMedia('(pointer: coarse)').matches, api: fsApi(root, video), full })) void enterFullscreen(root, video);
      was = landscape;
    };
    mq.addEventListener('change', h);
    return () => mq.removeEventListener('change', h);
  });
  $effect(() => {
    const mq = matchMedia(wideQuery);
    const h = () => (wide = mq.matches);
    mq.addEventListener('change', h);
    return () => mq.removeEventListener('change', h);
  });
  $effect(() => {
    try {
      showEnd = localStorage.getItem('swiftly.player.endtime') === '1';
    } catch {
      // Storage is off: the label stays on the time left.
    }
  });
  function toggleEnd() {
    showEnd = !showEnd;
    try {
      localStorage.setItem('swiftly.player.endtime', showEnd ? '1' : '0');
    } catch {
      // Not remembered.
    }
  }
</script>

<svelte:window onkeydown={key} onmousemove={pointerMoved} />
<svelte:document onmouseleave={pointerLeft} />
<svelte:head><title>{heading.title || 'Swiftly'} · Swiftly</title></svelte:head>

{#snippet headButtons()}
  {#if wide}<Volume {volume} {muted} onvolume={setVolume} onmute={toggleMuted} onhold={(on) => (pulling = on)} />{/if}
  {#if (canCast || elsewhere) && !liveKind}
    <GlassButton data-half="cast" label={casting ? t('Übertragung beenden') : elsewhere ? t('Abspielen auf') : t('Auf ein Gerät übertragen')} aria-pressed={casting} aria-busy={cast.state.kind === 'connecting'} disabled={cast.state.kind === 'connecting' || view.kind !== 'ready'} onclick={(e) => goElsewhere(e.currentTarget)}><Sign n={elsewhere ? 'airplay' : 'cast'} class="icon" /></GlassButton>
  {/if}
  {#if fsOk}
    <GlassButton label={full ? t('Vollbild verlassen (F)') : t('Vollbild (F)')} onclick={fullscreen}>{#if full}<Sign n="small" class="icon" />{:else}<Sign n="full" class="icon" />{/if}</GlassButton>
  {/if}
{/snippet}

<div class="player" bind:this={root} class:idle={!controls && !cardUp && !menu && view.kind === 'ready'} data-audio-route={route.kind} data-audio-codec={route.kind === 'server_aac' || route.kind === 'side' ? route.codec : ''} data-audio-side={sideState.kind}>
  <!-- svelte-ignore a11y_media_has_caption -->
  <video
    bind:this={video}
    class:hidden={view.kind !== 'ready' || casting}
    class:fill
    playsinline
    preload="auto"
    onpointerup={tapVideo}
    onpointerdown={pressVideo}
    onpointercancel={releaseHold}
    oncontextmenu={(e) => e.preventDefault()}
    onplay={() => {
      paused = false;
      reportSoon();
    }}
    onpause={() => {
      paused = true;
      report('progress');
    }}
    onwaiting={() => {
      waiting = true;
      // The line is slower than it was measured: the next film asks again.
      if (video && !live && !moving && ranDry(video, started)) (forgetLineSpeed(), leaveFile());
    }}
    onresize={() => (shownH = video?.videoHeight ?? 0)}
    onplaying={() => ((waiting = away = paused = false), (started = true), (wanted = undefined), (playingSince ||= Date.now()))}
    oncanplay={() => (waiting = false)}
    ontimeupdate={() => {
      // A new address puts the clock to 0 and tells of it before anything is loaded: that is no place in the film.
      if (!video?.readyState) return;
      if (!moving && video) {
        const step = base + video.currentTime * 1000 - time;
        if (step > 0 && step < 2000) renewedPlayed += step;
      }
      if (!scrubbing && !moving && video) time = base + video.currentTime * 1000;
      if (video && Date.now() - lastReport > 10_000 && !video.paused) report('progress');
      engine?.tick();
    }}
    onseeked={() => {
      engine?.tick();
      reportSoon();
    }}
    onprogress={() => video && video.buffered.length && (buffered = base / 1000 + video.buffered.end(video.buffered.length - 1))}
    ondurationchange={() => video && Number.isFinite(video.duration) && (duration = wholeS(video.duration))}
    onended={() => {
      if (live) return stationAway();
      if (partFollows()) return;
      paused = true;
      if (endAction({ hasNext: !!nextEp, dismissed: cardDismissed, auto: prefs.autoPlayNext }) === 'next') void playNext();
      else (report('stop'), void nextInList());
    }}
    onerror={() => {
      if (view.kind !== 'ready' || !video?.error) return;
      // Safari says the same for a stream that ended and one it cannot read: a channel is asked for again.
      if (live) stationAway();
      else failed();
    }}
  ></video>

  {#if view.kind === 'ready'}
    {#if casting && item}<PosterBackdrop {item} />{/if}
    <div class="dim" class:off={!controls && !menu && !cardUp}></div>
    <PlayerHead title={heading.title} sub={liveSub} {live} off={!controls || menu} {scrubbing}>{@render headButtons()}</PlayerHead>

    {#if casting}
      <div class="castnote" role="status">
        <p>{t('Läuft auf {name}', { name: castDevice })}</p>
        <GlassButton label={t('Trennen')} text={t('Trennen')} onclick={() => cast.disconnect()}><Sign n="cast" class="icon" /></GlassButton>
      </div>
    {/if}
    {#if !menu}<Transport {paused} waiting={slow} {live} off={!controls || scrubbing} onplay={toggle} onskip={seekBy} />{/if}
    {#if away}
      <div class="cut" role="status"><b>{t('Der Sender antwortet gerade nicht.')}</b><span>{t('Läuft weiter, sobald er wieder da ist.')}</span></div>
    {:else if cut}
      <div class="cut" role="status"><b>{t('Verbindung unterbrochen')}</b><span>{t('Läuft weiter, sobald das Netz zurück ist.')}</span></div>
    {:else if notice && !menu}
      <p class="cut" role="status">{notice}</p>
    {/if}
    {#if jump}{#key jump.k}<SeekMark seconds={jump.n} />{/key}{/if}
    {#if fast}<p class="fast" aria-hidden="true">2×<Sign n="ff" class="icon" /></p>{/if}

    <div class="bottom" class:off={!controls || menu} inert={!controls || menu} bind:this={bottomBar}>
      {#if live}
        {#if following}<p class="after">{t('Danach {time} {title}', { time: hourText(following.startMs), title: following.title })}</p>{/if}
        {#if programme}<LiveRow from={programme.startMs} to={programme.endMs} now={wallClock} />{/if}
      {:else}
        <TimeRow ran={clock(time)} left={duration > 0 ? (showEnd ? t('Endet um {time}', { time: endsAt(left) }) : clock(left, true)) : ''} {showEnd} ontoggle={toggleEnd}>
          <Scrubber
            {time}
            {duration}
            {buffered}
            {chapters}
            trickplay={view.plan.trickplay && trickplayUsable(view.plan.trickplay) ? view.plan.trickplay : undefined}
            onscrub={(on) => (scrubbing = on)}
            trickFrom={base / 1000}
            trickTo={parts.length && view.plan.durationMs ? (base + view.plan.durationMs) / 1000 : undefined}
            onseek={(sec, final) => {
              time = sec * 1000;
              seekTo(sec, final);
            }}
          />
        </TimeRow>
      {/if}
      <div class="keys" class:hide={scrubbing}>
        {#if live}<GlassButton label={t('Sender')} text={t('Sender')} data-half="channels" aria-haspopup="dialog" onclick={() => openMenuAt('channels')}><Sign n="list" class="icon" /></GlassButton>{/if}
        {#if !live && (item?.kind === 'episode' || chapters.length)}
          <GlassButton label={item?.kind === 'episode' ? t('Folgen') : t('Kapitel')} text={item?.kind === 'episode' ? t('Folgen') : t('Kapitel')} data-half="chapters" aria-haspopup="dialog" onclick={() => openMenuAt('chapters')}><Sign n="stackF" class="icon" /></GlassButton>
        {/if}
        {#if !live}<GlassButton label={t('Untertitel & Ton')} text={t('Untertitel & Ton')} data-half="tracks" aria-haspopup="dialog" onclick={() => openMenuAt('tracks')}><Sign n="captions" class="icon" /></GlassButton>{/if}
        <GlassButton label={t('Einstellungen')} text={t('Einstellungen')} data-half="options" aria-haspopup="dialog" onclick={() => openMenuAt('options')}><Sign n="sliders" class="icon" /></GlassButton>
      </div>
    </div>

    <!-- The one fixed place at the right end of the row: what can be skipped now, or the next episode. It stays there without the controls. -->
    {#if offer}
      <div class="slot" class:off={!skipUp || scrubbing} inert={!skipUp}><GlassButton label={t(offer.label)} text={t(offer.label)} onclick={skipNow}><Sign n="skip" class="icon" /></GlassButton></div>
    {:else if nextPill}
      <div class="slot" class:off={menu || scrubbing}><GlassButton label={t('Nächste Folge')} text={t('Nächste Folge')} onclick={() => void playNext()}><Sign n="skip" class="icon" /></GlassButton></div>
    {/if}

    {#if cardUp && nextEp && card.kind === 'shown'}
      <NextCard title={[code(nextEp), nextEp.title].filter(Boolean).join(' · ')} image={stillUrl(nextEp)} secondsLeft={card.secondsLeft} share={card.share} auto={card.auto} onplay={() => void playNext()} ondismiss={() => (cardDismissed = true)} />
    {/if}

    {#if menuLevel === 'chapters'}
      <EpisodesMenu {item} positionMs={time} chapters={input.chapters} onclose={closeMenu} onchapter={pick} onepisode={openEpisode} />
    {:else if menuLevel === 'channels'}
      <ChannelsMenu {id} onclose={closeMenu} onpick={openChannel} />
    {:else if menuLevel === 'tracks'}
      <FullMenu title={t('Untertitel & Ton')} onclose={closeMenu}><TracksMenu {input} onpick={pick} onlook={() => (menuLevel = 'look')} onsearch={account.user?.isAdmin && item ? () => (findSubs = true) : undefined} /></FullMenu>
    {:else if menuLevel === 'look'}
      <FullMenu title={t('Untertitel-Aussehen')} back={() => (menuLevel = 'tracks')} onclose={closeMenu}><LookMenu {input} onpick={pick} /></FullMenu>
    {:else if menuLevel === 'options'}
      <FullMenu title={t('Einstellungen')} onclose={closeMenu}><SettingsMenu {input} onpick={pick} /></FullMenu>
    {/if}
    {#if findSubs && item}
      <SubtitleSearch itemId={item.id} title={item.title} mediaSourceId={view.plan.fileId} close={() => (findSubs = false)} saved={(m) => ((notice = m), void replan())} />
    {/if}
  {:else if view.kind === 'loading' || view.kind === 'busy'}
    {#if !live && id}<PosterBackdrop {item} />{/if}
    <div class="loading" aria-busy="true" aria-live="polite">
      <Loader />
      {#if view.kind === 'busy' || notice}<p>{view.kind === 'busy' ? t('Der Server ist gerade ausgelastet. Swiftly versucht es gleich noch einmal.') : notice}</p>{/if}
    </div>
  {:else if view.kind === 'offline'}
    <StatusPage title={awayTitle()} text={awayText()} n="nowifi">
      <Btn compact n="reload" onclick={() => start(true)}>{t('Erneut versuchen')}</Btn>
      <Btn kind="side" compact onclick={close}>{t('Schließen')}</Btn>
    </StatusPage>
  {:else if view.kind === 'unsupported'}
    {@const off = view.reason === 'transcoding_off'}
    {@const turnOn = off && account.user?.isAdmin === true}
    <StatusPage title={t('Das spielt dein Browser nicht ab')} text={off || view.reason === 'transcoding_not_allowed' ? `${off ? t('Transcoding ist auf diesem Server aus.') : t('Dein Konto darf auf diesem Server kein Transcoding nutzen.')} ${t('Die Swiftly Player App spielt es ab.')}` : t('Die Swiftly Player App spielt es ab.')} number={unsupportedNumber(view.reason)} n="nomonitor">
      {#if turnOn}<Btn compact href={resolve('/settings/convert')}>{t('Transcoding einschalten')}</Btn>{/if}
      {#if PLAYER_URL}<Btn kind={turnOn ? 'side' : 'main'} compact n="out" href={PLAYER_URL}>{t('Swiftly Player holen')}</Btn>{/if}
      <Btn kind="side" compact onclick={close}>{t('Schließen')}</Btn>
    </StatusPage>
  {:else}
    <StatusPage title={t('Das startet nicht')} text={view.app ? `${errorText(view.message)} ${live ? t('Läuft in Swiftly Player') : t('Die Swiftly Player App spielt es ab.')}` : away ? `${errorText(view.message)} ${t('Swiftly versucht es weiter.')}` : errorText(view.message)} number={view.number} n="warn">
      {#if view.app && PLAYER_URL}<Btn compact n="out" href={PLAYER_URL}>{t('Swiftly Player holen')}</Btn>{/if}
      <Btn kind={view.app && PLAYER_URL ? 'side' : 'main'} compact n="reload" onclick={() => start(true)}>{t('Erneut versuchen')}</Btn>
      <Btn kind="side" compact onclick={close}>{t('Schließen')}</Btn>
    </StatusPage>
  {/if}

  {#if view.kind !== 'ready'}<PlayerHead title={heading.title} sub={heading.sub} {live}>{@render headButtons()}</PlayerHead>{/if}

  <!-- One X for the whole player: over an open menu it closes the menu, and it never moves. -->
  <div class="x" class:off={view.kind === 'ready' && !menu && (!controls || scrubbing)}>
    <GlassButton label={menu ? t('Menü schließen') : t('Player schließen (Esc)')} onclick={() => (menu ? closeMenu() : close())}><Sign n="close" class="icon" /></GlassButton>
  </div>
</div>

<style>
  .player {
    --side-left: max(var(--player-side), env(safe-area-inset-left));
    --side-right: max(var(--player-side), env(safe-area-inset-right));
    --row-bottom: max(var(--player-top), calc(env(safe-area-inset-bottom) + var(--player-row-bottom-phone)));
    --pill: var(--player-pill-height);
    position: fixed;
    inset: 0;
    z-index: 20;
    background: var(--player-ground);
    color: var(--color-text-primary);
    overflow: hidden;
    user-select: none;
    -webkit-user-select: none;
    -webkit-touch-callout: none;
  }
  .player.idle {
    cursor: none;
  }
  video {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    background: var(--player-ground);
  }
  video.fill {
    object-fit: cover;
  }
  video.hidden {
    visibility: hidden;
  }
  /* Controls only fade: 0.2 s in, 0.34 s out. */
  .dim,
  .bottom,
  .x {
    transition: opacity var(--player-motion-in);
  }
  .off {
    opacity: 0;
    pointer-events: none;
    transition: opacity var(--player-motion-out);
  }
  .dim {
    position: absolute;
    inset: 0;
    pointer-events: none;
    background:
      var(--player-scrim-top) top / 100% 200px no-repeat,
      var(--player-scrim-bottom) bottom / 100% 260px no-repeat,
      var(--player-scrim-flat);
  }
  .x {
    position: absolute;
    top: max(var(--player-top), env(safe-area-inset-top));
    right: max(var(--player-side), env(safe-area-inset-right));
    z-index: 4;
  }
  /* The time row, 2 under it the row of glass buttons, as far from the edge as the title is from its own. */
  .bottom {
    position: absolute;
    inset: auto 0 0;
    padding: 0 var(--side-right) var(--row-bottom) var(--side-left);
  }
  .after {
    margin: 0;
    overflow: hidden;
    font-size: var(--player-time-type);
    line-height: var(--space-4);
    color: var(--player-text-sub);
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .keys {
    display: flex;
    gap: var(--player-gap);
    margin-top: var(--player-row-gap);
    transition: opacity var(--motion-press);
  }
  .keys.hide {
    opacity: 0;
  }
  .slot {
    position: absolute;
    right: var(--side-right);
    bottom: var(--row-bottom);
    animation: rise var(--player-motion-slot-in);
    transition: opacity var(--player-motion-in);
  }
  .slot.off {
    transition: opacity var(--player-motion-slot-out);
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(var(--player-slot-rise));
    }
  }
  .castnote {
    position: absolute;
    top: 22%;
    left: 50%;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-3);
    max-width: calc(100% - 2 * var(--player-side));
    transform: translateX(-50%);
  }
  .castnote p {
    max-width: 100%;
    margin: 0;
    font-size: var(--player-menu-title);
    font-weight: 600;
    text-align: center;
  }
  .cut {
    position: absolute;
    top: calc(50% + var(--player-play-box));
    left: 50%;
    display: flex;
    flex-direction: column;
    max-width: calc(100% - 2 * var(--player-side));
    margin: 0;
    padding: var(--space-3) var(--space-4);
    border-radius: var(--player-menu-radius);
    background: var(--player-scrim-notice);
    font-size: var(--player-menu-type);
    text-align: center;
    transform: translateX(-50%);
    pointer-events: none;
  }
  .cut span {
    color: var(--player-text-sub);
  }
  .fast {
    position: absolute;
    top: 14%;
    left: 50%;
    display: flex;
    align-items: center;
    gap: var(--space-1);
    margin: 0;
    padding: var(--space-snug) var(--space-3);
    border-radius: var(--radius-pill);
    background: var(--player-scrim-flat);
    font-size: var(--player-menu-type);
    font-weight: 600;
    transform: translateX(-50%);
    pointer-events: none;
  }
  .fast :global(.icon) {
    width: var(--icon-size-inline);
    height: var(--icon-size-inline);
  }
  .loading {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--space-4);
    padding: var(--space-6);
    pointer-events: none;
  }
  .loading p {
    max-width: var(--player-status-text);
    margin: 0;
    font-size: var(--player-menu-type);
    line-height: 1.35;
    text-align: center;
    color: var(--player-text-sub);
  }
  /* The iPhone: smaller pills, the skip pill over the timeline where the row has no room for it. */
  @media (max-width: 700px), (max-height: 500px) {
    .player {
      --pill: var(--player-pill-height-phone);
    }
  }
  @media (max-width: 420px) {
    .keys {
      gap: var(--space-snug);
    }
  }
  @media (max-width: 500px) {
    .slot {
      bottom: calc(var(--row-bottom) + var(--pill) + var(--player-row-gap) + var(--player-time-row) + var(--player-side));
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .slot {
      animation: none;
    }
  }
</style>
