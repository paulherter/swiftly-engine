use crate::safefile::open_inside;

use engine_domain::{EngineError, FileKind, FileRow, Id, ItemKind, Result, UserItemData};

use crate::library::{ItemView, SourceView};
use crate::range::{RangeResult, parse_range};
use crate::settings::Key;
use std::sync::Arc;

use crate::{Core, Session};

#[derive(Debug, Clone)]
pub struct PlaybackPlan {
    pub item: ItemView,
    /// Direct Play: one source per file row.
    pub sources: Vec<SourceView>,
    pub play_session_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressKind {
    Start,
    Progress,
    Stop,
}

#[derive(Debug, Clone)]
pub struct ProgressReport {
    pub kind: ProgressKind,
    pub item: Id,
    pub position_ms: Option<i64>,
}

/// Player state that comes with a progress report (`/Sessions/Playing*`).
#[derive(Debug, Clone, Default)]
pub struct PlayExtra {
    pub paused: bool,
    pub muted: bool,
    pub volume: Option<i32>,
    pub can_seek: bool,
    /// `DirectPlay`, `DirectStream` or `Transcode`.
    pub method: Option<String>,
    pub play_session_id: Option<String>,
    /// When the server opened that play session, if it did (v1 plans).
    pub opened_at: Option<i64>,
    /// A stop because playing failed (Jellyfin's `Failed`): it says nothing about the person.
    pub failed: bool,
    /// The file that plays, when the client names it (the item's own id: its first file).
    pub media_source: Option<Id>,
    pub audio_index: Option<i32>,
    /// `audio_index` is what the server's own plan picked, not a choice (v1 plans).
    pub sound_by_itself: bool,
    pub subtitle_index: Option<i32>,
    /// `RepeatNone`, `RepeatAll` or `RepeatOne`, as the player says it.
    pub repeat_mode: Option<String>,
    /// `Default` or `Shuffle`.
    pub playback_order: Option<String>,
    /// The queue the player plays from (item, entry id), so another device can show it and
    /// steer it. At most [`PlayExtra::MAX_QUEUE`] entries.
    pub queue: Vec<(Id, String)>,
    /// The entry of the queue that plays now.
    pub playlist_item_id: Option<String>,
    /// A stop that says "this was heard to its end at that time" (Unix ms), sent afterwards by an
    /// app that kept its plays while it was offline (Subsonic `scrobble`). It always counts,
    /// whatever plays elsewhere, and never moves the last play back.
    pub heard_at: Option<i64>,
    /// The first progress report of a play session whose client sends no start (v1): the activity
    /// log, the history and the webhooks take it as the start.
    pub begins: bool,
}

impl PlayExtra {
    /// A queue longer than this is cut: the report must stay small and the live table bounded.
    pub const MAX_QUEUE: usize = 500;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamOutcome {
    Full,
    Partial { start: u64, end: u64 },
    Unsatisfiable,
    NotModified,
}

/// What the adapter streams: a file opened from the file row's path (never from the request),
/// already checked to lie inside the library root.
#[derive(Debug)]
pub struct StreamPlan {
    pub file: std::fs::File,
    pub size: u64,
    pub content_type: &'static str,
    pub etag: String,
    /// File name (for `Content-Disposition` of a download).
    pub name: String,
    /// Modification time, nanoseconds since the epoch (`Last-Modified`).
    pub mtime_ns: i64,
    pub outcome: StreamOutcome,
    /// Ends the answer with the right to it (see `reach`).
    pub slot: Option<engine_hub::StreamSlot>,
    /// Nobody deletes the media file meanwhile; none for what the engine made itself.
    pub in_use: Option<engine_domain::in_use::InUse>,
}

pub fn content_type_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "ts" | "m2ts" => "video/mp2t",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "m4b" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "wma" => "audio/x-ms-wma",
        "aif" | "aiff" => "audio/aiff",
        "epub" => "application/epub+zip",
        "pdf" => "application/pdf",
        "mobi" | "azw" | "azw3" => "application/x-mobipocket-ebook",
        "cbz" => "application/vnd.comicbook+zip",
        "cbr" => "application/vnd.comicbook-rar",
        _ => "application/octet-stream",
    }
}

/// Versions this close in length are the same cut: a place counts in each of them.
const SAME_LENGTH_MS: i64 = 60_000;

impl Core {
    pub fn playback_info(&self, s: &Session, item: Id) -> Result<PlaybackPlan> {
        let view = self.item(s, item)?;
        if !matches!(
            view.row.kind,
            ItemKind::Movie
                | ItemKind::Episode
                | ItemKind::Video
                | ItemKind::Track
                | ItemKind::Extra
                | ItemKind::AudioBook
        ) {
            return Err(EngineError::invalid("itemId", "not a playable item"));
        }
        self.require_playback(s)?;
        let sources = view.sources.clone();
        Ok(PlaybackPlan {
            item: view,
            sources,
            play_session_id: engine_auth::fresh_id().to_string(),
        })
    }

    /// Reads the id of a media route the way Jellyfin clients use it: the path id is an item id or
    /// the id of one of its files (a media source id; JellyCon puts the source id there), and a
    /// `MediaSourceId` equal to the item id names its first source (`None` = first). Each of the
    /// two may be an id the item had before (moved here from another server). Returns the item, by
    /// its id of today, and the file the request names. Visibility is checked by the caller.
    pub fn media_path_id(&self, id: Id, media_source: Option<Id>) -> Result<(Id, Option<Id>)> {
        if let Some(row) = self.r().items.by_id(id)? {
            let named = match media_source.filter(|m| *m != id) {
                Some(m) if self.is_item(m, row.id)? => None,
                other => other,
            };
            return Ok((row.id, named));
        }
        let media_source = media_source.filter(|m| *m != id);
        match self.r().files.get(id)?.and_then(|f| f.item_id) {
            Some(item) => Ok((item, Some(id))),
            None => Ok((id, media_source)),
        }
    }

    /// Whether `id` names this item: its own id, or one it had before.
    pub fn is_item(&self, id: Id, item: Id) -> Result<bool> {
        Ok(id == item || self.r().items.by_id(id)?.is_some_and(|r| r.id == item))
    }

    /// Resolves the file of `/Videos/{id}/stream`: the item must be visible; `media_source`
    /// (a file id) must belong to it, else the first source is used.
    pub(crate) fn resolve_file(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
    ) -> Result<(FileRow, Id)> {
        let (item, media_source) = self.media_path_id(item, media_source)?;
        let row = self.visible_row(s, item)?;
        self.require_playback(s)?;
        let sources = self.sources_of(&row)?;
        let chosen = match media_source {
            Some(id) => sources.into_iter().find(|v| v.file.id == id),
            None => sources.into_iter().next(),
        };
        let file = chosen.ok_or(EngineError::NotFound)?.file;
        let photo = row.kind == ItemKind::Photo && file.kind == FileKind::Image;
        let book = row.kind == ItemKind::Book && file.kind == FileKind::Book;
        if file.kind != FileKind::Video && file.kind != FileKind::Audio && !photo && !book {
            return Err(EngineError::NotFound);
        }
        Ok((file, row.library_id))
    }

    /// Plans a stream. The path is `dir.path/file.name` from the rows, canonicalized and required
    /// to stay inside a root of the library (SECURITY.md 2.5).
    pub fn stream(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        range: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<StreamPlan> {
        let (file, library) = self.resolve_file(s, item, media_source)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        if dir.library != library {
            return Err(EngineError::NotFound);
        }
        let lib = self.r().libraries.get(library)?;
        let opened = open_inside(&dir.path.join(&file.name), &lib.roots, None)?;
        let (size, mtime) = (opened.size, opened.mtime_ns);
        let etag = format!("\"{size:x}-{mtime:x}\"");
        let outcome = if if_none_match
            .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
        {
            StreamOutcome::NotModified
        } else {
            match parse_range(range, size) {
                RangeResult::Full => StreamOutcome::Full,
                RangeResult::Partial { start, end } => StreamOutcome::Partial { start, end },
                RangeResult::Unsatisfiable => StreamOutcome::Unsatisfiable,
            }
        };
        Ok(StreamPlan {
            content_type: content_type_for(&file.name),
            file: opened.file,
            size,
            etag,
            name: file.name.clone(),
            mtime_ns: i64::try_from(mtime).unwrap_or(0),
            outcome,
            slot: Some(self.running_item(s, item)),
            in_use: Some(engine_domain::in_use::InUse::new(&opened.path)),
        })
    }

    /// The text of the `.lrc` (or `.txt`) file next to a track (at most 256 KB), else the lyrics
    /// embedded in its tags; `None` without any.
    pub fn lyrics_text(&self, s: &Session, item: Id) -> Result<Option<String>> {
        use std::io::Read;
        let (file, library) = self.resolve_file(s, item, None)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        let lib = self.r().libraries.get(library)?;
        let stem = file
            .name
            .rsplit_once('.')
            .map_or(file.name.as_str(), |(s, _)| s);
        for ext in ["lrc", "txt"] {
            let Ok(opened) = open_inside(
                &dir.path.join(format!("{stem}.{ext}")),
                &lib.roots,
                Some(256 * 1024),
            ) else {
                continue;
            };
            let mut text = String::new();
            let mut f = opened.file;
            if f.by_ref()
                .take(256 * 1024)
                .read_to_string(&mut text)
                .is_ok()
            {
                return Ok(Some(text));
            }
        }
        // Lyrics embedded in the tags (ID3 USLT/SYLT, Vorbis, MP4), read by the scan.
        Ok(self
            .r()
            .files
            .media_info(file.id)?
            .and_then(|i| i.tags)
            .and_then(|t| t.lyrics)
            .filter(|l| !l.trim().is_empty()))
    }

    /// A song heard to its end at `at` (Unix ms), told afterwards by an app that kept its plays
    /// while it was offline; `None`: just now. `false`: this play is counted already (the app sent
    /// it again).
    pub fn heard(&self, s: &Session, item: Id, at: Option<i64>) -> Result<bool> {
        let row = self.item(s, item)?.row;
        if row.kind != ItemKind::Track {
            return Err(EngineError::NotFound);
        }
        let now = self.now();
        if let Some(at) = at
            && !self
                .r()
                .data
                .note_heard(s.user.id, &row.content_key, at.min(now))?
        {
            return Ok(false);
        }
        let at = at.map_or(now, |t| t.min(now));
        let extra = PlayExtra {
            heard_at: Some(at),
            ..PlayExtra::default()
        };
        match row.runtime_ms.filter(|r| *r > 0) {
            Some(runtime) => self.report_progress_ex(
                s,
                ProgressReport {
                    kind: ProgressKind::Stop,
                    item,
                    position_ms: Some(runtime),
                },
                extra,
            )?,
            None => {
                self.set_played(s, item, true, Some(at))?;
                let stop = ProgressReport {
                    kind: ProgressKind::Stop,
                    item,
                    position_ms: None,
                };
                self.tell_play_sink(s, &row, &stop, &extra, 0, self.now());
            }
        }
        Ok(true)
    }

    /// Start / progress / stop of a play session become `UserItemData` (position, played).
    pub fn report_progress(&self, s: &Session, report: ProgressReport) -> Result<()> {
        self.report_progress_ex(s, report, PlayExtra::default())
    }

    /// Like [`Core::report_progress`], with the player's state for `/Sessions` and the
    /// `play_event` statistics.
    pub fn report_progress_ex(
        &self,
        s: &Session,
        report: ProgressReport,
        extra: PlayExtra,
    ) -> Result<()> {
        let row = self.visible_row(s, report.item)?;
        // A progress report is the client's ping: it keeps its transcode alive while no
        // segment is requested (paused, buffer full). The end of the playback frees its place at once,
        // not half a minute later. Both the v1 and the Jellyfin path come here.
        if let Some(id) = extra.play_session_id.as_deref() {
            if report.kind == ProgressKind::Stop {
                self.transcode_stop(s, id);
            } else {
                self.transcode_ping(s, id);
                self.transcode_paused(s, id, extra.paused);
            }
        }
        let now = self.now();
        let mut completed = false;
        let lock = self.user_data_lock();
        let mut d = self
            .r()
            .data
            .get(s.user.id, &row.content_key)?
            .unwrap_or_else(|| UserItemData::new(s.user.id, row.content_key.clone(), now));
        let pos = report.position_ms.unwrap_or(d.position_ms).max(0);
        // Only the newest play session of this title moves the person's place (`play_order`).
        let failed = extra.failed && report.kind == ProgressKind::Stop;
        let heard_at = extra
            .heard_at
            .filter(|t| *t > 0 && report.kind == ProgressKind::Stop)
            .map(|t| t.min(now));
        let counts = !failed
            && (self
                .inner
                .play_order
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .counts(
                    s.user.id,
                    &row.content_key,
                    &crate::play_order::Report {
                        kind: report.kind,
                        session: extra.play_session_id.as_deref().filter(|i| !i.is_empty()),
                        device: s.device.id,
                        opened_at: extra.opened_at,
                        position_ms: pos,
                        paused: extra.paused,
                        now,
                    },
                )
                || heard_at.is_some());
        if !counts {
            drop(lock);
            self.note_live(s, &report, &extra, pos, now, false);
            self.tell_play_sink(s, &row, &report, &extra, pos, now);
            return Ok(());
        }
        d.last_played_at = Some(match heard_at {
            Some(t) => d.last_played_at.map_or(t, |last| last.max(t)),
            None => now,
        });
        d.updated_at = now;
        // The probed duration first (the same runtime the item shows), else metadata.
        let title_ms = self.probed_runtime_ms(&row)?;
        let version = self.version_length(&row, extra.media_source)?;
        let runtime = crate::library::effective_runtime_ms(
            version.map(|(_, ms)| ms).or(title_ms),
            row.runtime_ms,
        );
        // A start that does not know its place yet leaves the stored one alone, also its version.
        if report.kind != ProgressKind::Start || pos > 0 {
            d.position_file = version
                .filter(|(_, ms)| title_ms.is_some_and(|t| (t - ms).abs() > SAME_LENGTH_MS))
                .map(|(id, _)| id);
        }
        let was_played = d.played;
        // The server's choice is for what "Continue watching" shows; music and books keep the fixed rule.
        let from = if row.kind.watched_or_begun() {
            self.resume_from()
        } else {
            ResumeFrom::default()
        };
        let credits = if report.kind == ProgressKind::Start {
            None
        } else {
            self.credits_from(&row, runtime)
        };
        let outcome = || match credits {
            // Reports come in whole seconds.
            Some(c) if pos + 1000 >= c => StopOutcome::Played,
            _ => stop_outcome(pos, runtime, from),
        };
        match report.kind {
            // A short song never keeps a resume point, also not from a progress report that a
            // client sends after its stop (Feishin does).
            ProgressKind::Start => {
                let short_song = row.kind == ItemKind::Track
                    && runtime.is_some_and(|r| r > 0 && r < MIN_RESUME_DURATION_MS);
                // Players that know their start point only later report 0 first: the stored
                // position stays until the first progress report.
                if short_song {
                    d.position_ms = 0;
                } else if pos > 0 {
                    d.position_ms = pos;
                }
            }
            // Jellyfin runs `UpdatePlayState` on every progress report: videos past 90 % are
            // played (no play count: that came with the start), the first 5 % (or what the server is set to)
            // keep no resume point.
            ProgressKind::Progress if matches!(row.kind, ItemKind::Movie | ItemKind::Episode) => {
                match outcome() {
                    StopOutcome::Played => {
                        d.played = true;
                        d.position_ms = 0;
                    }
                    StopOutcome::Reset => d.position_ms = 0,
                    StopOutcome::Resume(p) => d.position_ms = p,
                }
            }
            ProgressKind::Progress => {
                let short_song = row.kind == ItemKind::Track
                    && runtime.is_some_and(|r| r > 0 && r < MIN_RESUME_DURATION_MS);
                d.position_ms = if short_song { 0 } else { pos }
            }
            ProgressKind::Stop => match outcome() {
                StopOutcome::Played => {
                    completed = true;
                    d.played = true;
                    d.play_count += 1;
                    d.position_ms = 0;
                }
                StopOutcome::Reset => d.position_ms = 0,
                StopOutcome::Resume(p) => d.position_ms = p,
            },
        }
        // Watched or begun, never both: a watched film started again is begun, as in Jellyfin. Where there is no
        // place to go on from (its first minutes, its end) the mark stays. Those first minutes are Jellyfin's 5 %, also
        // when the server is set to remember earlier: a short look at a watched film is no new start.
        if row.kind.watched_or_begun() && d.played && d.position_ms > 0 {
            if matches!(
                stop_outcome(d.position_ms, runtime, ResumeFrom::default()),
                StopOutcome::Resume(_)
            ) {
                d.played = false;
            } else {
                d.position_ms = 0;
            }
        }
        let mark_moved = d.played != was_played;
        self.r().data.set(d)?;
        drop(lock);
        self.forget_next_up(s.user.id);
        if report.kind != ProgressKind::Stop
            && let Err(e) = self.remember_tracks(s, &row, &extra)
        {
            tracing::warn!(error = %e, "the chosen tracks were not remembered");
        }
        self.note_live(s, &report, &extra, pos, now, completed);
        self.tell_play_sink(s, &row, &report, &extra, pos, now);
        // A progress report that just moved the mark of the video tells open clients at once.
        if report.kind != ProgressKind::Progress || mark_moved {
            self.user_data_changed(s, report.item, false);
        }
        Ok(())
    }
}

impl Core {
    /// Where the credits of a film or an episode begin, when they run to its end: who leaves from
    /// there on has seen it, also before 90 %. A mark far from the end is a wrong one, and one that
    /// ends elsewhere belongs to a version of another length or a scene follows it.
    fn credits_from(&self, row: &engine_domain::ItemRow, runtime: Option<i64>) -> Option<i64> {
        let run = runtime.filter(|r| *r > 0)?;
        if !matches!(row.kind, ItemKind::Movie | ItemKind::Episode)
            // Of a film in parts only the first one was searched.
            || row.files.iter().any(|f| f.part_no.is_some())
        {
            return None;
        }
        let marks = self.inner.segments.as_ref()?.list(row.id).ok()?;
        marks
            .iter()
            .filter(|m| {
                m.kind == engine_domain::SegmentKind::Outro
                    && (m.end_ms - run).abs() <= CREDITS_TOLERANCE_MS
                    && m.start_ms * 100 >= run * CREDITS_FROM_PCT
            })
            .map(|m| m.start_ms)
            .min()
    }

    /// The named version of a title with several files and its length: a longer cut is not over
    /// where the short one ends.
    fn version_length(
        &self,
        row: &engine_domain::ItemRow,
        media_source: Option<Id>,
    ) -> Result<Option<(Id, i64)>> {
        if matches!(row.kind, ItemKind::Movie | ItemKind::Episode)
            && let Some(id) = media_source
            // A part of a film (cd1, a DVD folder) is not the length of the film.
            && row.files.len() > 1
            && row.files.iter().any(|f| f.id == id && f.part_no.is_none())
            && let Some(d) = self.r().files.durations(&[id])?.get(&id).copied()
            && d > 0
        {
            return Ok(Some((id, d)));
        }
        Ok(None)
    }

    /// The version to go on with at `at` when the client names none: the one the stored place was
    /// reached in, where that is another length than the title's own (`position_file`).
    pub fn version_at_place(&self, s: &Session, item: Id, at: i64) -> Result<Option<Id>> {
        let row = self.visible_row(s, item)?;
        Ok(self
            .r()
            .data
            .get(s.user.id, &row.content_key)?
            .filter(|d| d.position_ms > 0 && (d.position_ms - at).abs() <= SAME_LENGTH_MS)
            .and_then(|d| d.position_file)
            .filter(|id| {
                row.files
                    .iter()
                    .any(|f| f.id == *id && f.missing_since.is_none())
            }))
    }

    /// Music tracks go to the scrobbler (if one is set). One cheap call; it never fails a report.
    fn tell_play_sink(
        &self,
        s: &Session,
        row: &engine_domain::ItemRow,
        report: &ProgressReport,
        extra: &PlayExtra,
        pos: i64,
        now: i64,
    ) {
        let Some(sink) = self.inner.play_sink.get() else {
            return;
        };
        if row.kind != ItemKind::Track {
            return;
        }
        let duration_ms = self
            .probed_runtime_ms(row)
            .ok()
            .flatten()
            .or(row.runtime_ms);
        sink.play(engine_domain::PlayNote {
            user: s.user.id,
            device: s.device.id,
            item: report.item,
            phase: match report.kind {
                ProgressKind::Start => engine_domain::PlayPhase::Start,
                ProgressKind::Progress => engine_domain::PlayPhase::Progress,
                ProgressKind::Stop => engine_domain::PlayPhase::Stop,
            },
            position_ms: pos,
            paused: extra.paused,
            duration_ms,
            at_ms: now,
            heard_at: extra.heard_at.map(|t| t.min(now)),
        });
    }

    /// The scrobbler hears music reports from now on (once; a second call is ignored).
    pub fn set_play_sink(&self, sink: Arc<dyn engine_domain::PlaySink>) {
        let _ = self.inner.play_sink.set(sink);
    }
}

/// What a stop does to the resume position (Jellyfin's `MinResumePct`, `MaxResumePct`,
/// `MinResumeDurationSeconds`: 5 %, 90 %, 5 minutes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// Watched to the end: played, position 0.
    Played,
    /// Too early or too short to resume: position 0.
    Reset,
    /// Keep this position.
    Resume(i64),
}

/// Before this place a title is not begun yet (setting `playback.resume_from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeFrom {
    /// A share of the title.
    Percent(i64),
    /// A place in it, in ms.
    At(i64),
}

impl Default for ResumeFrom {
    fn default() -> Self {
        ResumeFrom::Percent(MIN_RESUME_PCT)
    }
}

impl ResumeFrom {
    /// What can be chosen, as it is stored and as the API names it.
    pub const NAMES: &'static [&'static str] = &["30s", "60s", "120s", "5%", "10%"];

    /// The meaning of one of [`Self::NAMES`], else `None`.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "30s" => Some(ResumeFrom::At(30_000)),
            "60s" => Some(ResumeFrom::At(60_000)),
            "120s" => Some(ResumeFrom::At(120_000)),
            "5%" => Some(ResumeFrom::Percent(5)),
            "10%" => Some(ResumeFrom::Percent(10)),
            _ => None,
        }
    }
}

impl Core {
    /// The name of the setting, one of [`ResumeFrom::NAMES`].
    pub fn resume_from_name(&self) -> String {
        self.settings()
            .get_string(Key::ResumeFrom)
            .ok()
            .filter(|n| ResumeFrom::named(n).is_some())
            .unwrap_or_else(|| format!("{MIN_RESUME_PCT}%"))
    }

    fn resume_from(&self) -> ResumeFrom {
        ResumeFrom::named(&self.resume_from_name()).unwrap_or_default()
    }

    /// Administrators only; logged. It holds from the next report on.
    pub fn set_resume_from(&self, s: &Session, name: &str) -> Result<()> {
        self.require_admin(s)?;
        self.settings()
            .set_string(Key::ResumeFrom, name, self.now())?;
        self.audit(s, "playback", &("resume_from", name));
        Ok(())
    }
}

pub const MIN_RESUME_PCT: i64 = 5;
pub const MAX_RESUME_PCT: i64 = 90;
pub const MIN_RESUME_DURATION_MS: i64 = 5 * 60_000;
/// Credits begin in the last fifth. The card for the next episode in the web player has the same
/// two limits (`web/src/lib/player/next.ts`).
const CREDITS_FROM_PCT: i64 = 80;
const CREDITS_TOLERANCE_MS: i64 = 2000;

/// Decides what a stop at `position_ms` means for an item of `runtime_ms` (unknown: keep). `from` is where a title
/// counts as begun; a short item keeps Jellyfin's 5 % whatever is chosen, it has no resume point anyway.
pub fn stop_outcome(position_ms: i64, runtime_ms: Option<i64>, from: ResumeFrom) -> StopOutcome {
    let Some(r) = runtime_ms.filter(|r| *r > 0) else {
        return StopOutcome::Resume(position_ms);
    };
    let from = if r < MIN_RESUME_DURATION_MS {
        ResumeFrom::default()
    } else {
        from
    };
    let too_early = match from {
        ResumeFrom::Percent(p) => position_ms * 100 < r * p,
        ResumeFrom::At(ms) => position_ms < ms,
    };
    // Jellyfin's `UserDataManager.UpdatePlayState`, in its order: the first 5 % reset, then past
    // 90 % (or within a second of the end) is played, then a short item is played too.
    if position_ms <= 0 {
        StopOutcome::Resume(position_ms)
    } else if too_early {
        StopOutcome::Reset
    } else if position_ms * 100 > r * MAX_RESUME_PCT
        || position_ms >= r - 1000
        || r < MIN_RESUME_DURATION_MS
    {
        StopOutcome::Played
    } else {
        StopOutcome::Resume(position_ms)
    }
}

/// An image opened for serving (SECURITY.md 2.5, 2.8): inside a library root or an image cache
/// dir, a regular file, at most 20 MB.
#[derive(Debug)]
pub struct ImageFile {
    pub file: std::fs::File,
    pub size: u64,
    pub tag: String,
    pub content_type: &'static str,
    /// The checked path, for the resizer.
    pub path: std::path::PathBuf,
}

pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

impl Core {
    /// Image visibility (decision S1): a signed-in user gets `NotFound` for the picture of an item
    /// outside their libraries or above their parental limit, exactly as for the item itself.
    /// A person's portrait (no item row) is not tied to a library; a channel's logo shows to
    /// whoever may see channels.
    pub fn check_image_visible(&self, s: &Session, item: Id) -> Result<()> {
        match self.row_or_film(item)? {
            Some(row) if !self.visible(s, &row) => Err(EngineError::NotFound),
            None if !self.livetv_channels_allowed(s) => match self.livetv_store() {
                Ok(store) if store.channel(item)?.is_some() => Err(EngineError::NotFound),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    pub fn image_file(&self, item: Id, kinds: &[&str], index: u32) -> Result<ImageFile> {
        let row = self.image(item, kinds, index)?;
        let mut roots = match self.row_or_film(item)? {
            Some(owner) => self.r().libraries.get(owner.library_id)?.roots,
            // A person's portrait lives in the metadata cache (an allowed image dir).
            None => Vec::new(),
        };
        roots.extend(self.inner.image_dirs.iter().cloned());
        let opened = open_inside(
            std::path::Path::new(&row.path),
            &roots,
            Some(MAX_IMAGE_BYTES),
        )?;
        let content_type = match row
            .path
            .rsplit('.')
            .next()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            Some("gif") => "image/gif",
            _ => "image/jpeg",
        };
        Ok(ImageFile {
            file: opened.file,
            size: opened.size,
            tag: row.tag,
            content_type,
            path: std::path::PathBuf::from(&row.path),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resume rules (Jellyfin: 5 %, 90 %, 5 minutes).
    #[test]
    fn stop_outcome_table() {
        let two_h = Some(7_200_000);
        let rows: &[(i64, Option<i64>, StopOutcome)] = &[
            (100_000, two_h, StopOutcome::Reset),               // 1.4 %
            (360_000, two_h, StopOutcome::Resume(360_000)),     // exactly 5 %
            (3_600_000, two_h, StopOutcome::Resume(3_600_000)), // 50 %
            (6_480_000, two_h, StopOutcome::Resume(6_480_000)), // exactly 90 %
            (6_480_001, two_h, StopOutcome::Played),
            (7_200_000, two_h, StopOutcome::Played),
            (200_000, Some(240_000), StopOutcome::Played), // 4 min item: no resume, played (Jellyfin)
            (5_000, Some(240_000), StopOutcome::Reset),    // 2 %
            (7_199_000, two_h, StopOutcome::Played),       // within a second of the end
            (230_000, Some(240_000), StopOutcome::Played),
            (5_000, None, StopOutcome::Resume(5_000)), // unknown runtime
            (5_000, Some(0), StopOutcome::Resume(5_000)),
        ];
        for (pos, rt, want) in rows {
            assert_eq!(
                stop_outcome(*pos, *rt, ResumeFrom::default()),
                *want,
                "{pos} of {rt:?}"
            );
        }
    }

    /// Every choice just before and at its place, for 50 minutes; the end and short items stay as they are.
    #[test]
    fn a_title_is_begun_from_the_chosen_place() {
        let run = Some(3_000_000);
        for (name, at) in [
            ("30s", 30_000),
            ("60s", 60_000),
            ("120s", 120_000),
            ("5%", 150_000),
            ("10%", 300_000),
        ] {
            let from = ResumeFrom::named(name).unwrap();
            assert_eq!(
                stop_outcome(at - 1, run, from),
                StopOutcome::Reset,
                "{name}"
            );
            assert_eq!(
                stop_outcome(at, run, from),
                StopOutcome::Resume(at),
                "{name}"
            );
            assert_eq!(stop_outcome(2_700_001, run, from), StopOutcome::Played);
            // Four minutes: as ever.
            assert_eq!(
                stop_outcome(11_000, Some(240_000), from),
                StopOutcome::Reset
            );
            assert_eq!(
                stop_outcome(13_000, Some(240_000), from),
                StopOutcome::Played
            );
        }
        assert_eq!(ResumeFrom::NAMES.len(), 5);
        assert!(
            ResumeFrom::NAMES
                .iter()
                .all(|n| ResumeFrom::named(n).is_some())
        );
        assert_eq!(ResumeFrom::named("5%"), Some(ResumeFrom::default()));
        assert_eq!(ResumeFrom::named("7%"), None);
    }
}
