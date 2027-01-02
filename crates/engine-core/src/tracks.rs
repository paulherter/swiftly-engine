//! Which sound and which subtitle a film starts with, decided once for every app: the Jellyfin
//! API names the tracks as the defaults of a source, Swiftly's own API plans with them.
//!
//! Sound: what the client asked for, the language remembered for the title (series or film), the
//! person's language, the file's default, the first track. Subtitles follow the person's subtitle
//! mode with the rules of Jellyfin's `MediaStreamSelector`.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use engine_domain::{Id, ItemKind, ItemRow, Result, StreamKind, StreamRow};
use serde_json::{Value, json};
use swiftly_naming::same_language;

use crate::library::SourceView;
use crate::play::PlayExtra;
use crate::{Core, Session};

/// Where the remembered languages lie in the person's configuration (never sent to a client).
pub const TRACKS_KEY: &str = "_TrackLanguages";
/// Titles remembered per person; the oldest goes first.
const MAX_TITLES: usize = 200;
/// What stands for "no subtitle" in the memory.
const OFF: &str = "off";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SubtitleMode {
    #[default]
    Default,
    Always,
    OnlyForced,
    None,
    Smart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SubtitleMemory {
    Off,
    Track {
        language: String,
        forced: bool,
        /// For the deaf; `None`: remembered before this was kept.
        hearing_impaired: Option<bool>,
    },
}

/// What a person wants to hear and read, for one title.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackWish {
    audio_language: Option<String>,
    /// Jellyfin's `PlayDefaultAudioTrack`: the file's default beats the language.
    play_default_audio: bool,
    subtitle_language: Option<String>,
    subtitle_mode: SubtitleMode,
    audio_memory: Option<String>,
    subtitle_memory: Option<SubtitleMemory>,
}

pub(crate) fn undefined(language: Option<&str>) -> bool {
    language.is_none_or(|l| {
        matches!(
            l.trim().to_ascii_lowercase().as_str(),
            "" | "und" | "unknown" | "undetermined" | "mul" | "zxx"
        )
    })
}

fn speaks(s: &StreamRow, language: &str) -> bool {
    s.language
        .as_deref()
        .is_some_and(|l| same_language(l, language))
}

/// Not a commentary and not an audio description. The file says so only in the track's title.
pub(crate) fn is_main_audio(s: &StreamRow) -> bool {
    const SIDE: [&str; 12] = [
        "commentary",
        "kommentar",
        "commentaire",
        "comentario",
        "audio description",
        "audiodescription",
        "audiodeskription",
        "audiodescripción",
        "descriptive",
        "described",
        "hörfilm",
        "visually impaired",
    ];
    let Some(title) = s.title.as_deref().map(str::to_lowercase) else {
        return true;
    };
    !SIDE.iter().any(|w| title.contains(w))
        && !title
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == "ad")
}

impl TrackWish {
    /// The wish in the person's configuration, with what is remembered for `title`.
    fn from_config(config: &Value, title: Id) -> Self {
        let text = |k: &str| {
            let v = config.get(k)?.as_str()?.trim();
            (!v.is_empty()).then(|| v.to_owned())
        };
        let on = |k: &str| config.get(k).and_then(Value::as_bool).unwrap_or(false);
        let mode = match text("SubtitleMode").as_deref() {
            Some("Always") => SubtitleMode::Always,
            Some("OnlyForced") => SubtitleMode::OnlyForced,
            Some("None") => SubtitleMode::None,
            Some("Smart") => SubtitleMode::Smart,
            _ => SubtitleMode::Default,
        };
        let memory = memory_of(config, title);
        let known = |k: &str| memory.and_then(|m| m.get(k)?.as_str().map(str::to_owned));
        TrackWish {
            audio_language: text("AudioLanguagePreference"),
            play_default_audio: on("PlayDefaultAudioTrack"),
            subtitle_language: text("SubtitleLanguagePreference"),
            subtitle_mode: mode,
            audio_memory: known("a").filter(|_| on("RememberAudioSelections")),
            subtitle_memory: known("s")
                .filter(|_| on("RememberSubtitleSelections"))
                .map(|l| {
                    if l == OFF {
                        SubtitleMemory::Off
                    } else {
                        SubtitleMemory::Track {
                            language: l,
                            forced: memory.and_then(|m| m.get("f")?.as_bool()).unwrap_or(false),
                            hearing_impaired: memory.and_then(|m| m.get("h")?.as_bool()),
                        }
                    }
                }),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_sound(language: &str) -> Self {
        TrackWish {
            audio_language: Some(language.to_owned()),
            ..TrackWish::default()
        }
    }

    /// The same wish without a say in the sound.
    pub(crate) fn without_audio(mut self) -> Self {
        self.audio_language = None;
        self.audio_memory = None;
        self
    }

    /// The track this person wants to hear; `None` leaves it to the file.
    fn audio(&self, tracks: &[&StreamRow]) -> Option<u32> {
        let main = |language: &str| {
            let mut own = tracks
                .iter()
                .filter(|s| speaks(s, language) && is_main_audio(s));
            let first = own.clone().next()?;
            Some(own.find(|s| s.is_default).unwrap_or(first).idx)
        };
        if let Some(i) = self.audio_memory.as_deref().and_then(main) {
            return Some(i);
        }
        if self.play_default_audio && tracks.iter().any(|s| s.is_default) {
            return None;
        }
        self.audio_language.as_deref().and_then(main)
    }

    /// The subtitle this person starts with while `audio` (a language) is heard.
    fn subtitle(&self, tracks: &[StreamRow], audio: Option<&str>) -> Option<u32> {
        if self.subtitle_mode == SubtitleMode::None {
            return None;
        }
        match &self.subtitle_memory {
            Some(SubtitleMemory::Off) => return None,
            Some(SubtitleMemory::Track {
                language,
                forced,
                hearing_impaired,
            }) => {
                let own = |s: &&StreamRow| speaks(s, language);
                let same_kind = |s: &&StreamRow| own(s) && s.is_forced == *forced;
                if let Some(s) = tracks
                    .iter()
                    .filter(same_kind)
                    .find(|s| hearing_impaired.is_none_or(|h| h == s.is_hi))
                    .or_else(|| tracks.iter().find(same_kind))
                    .or_else(|| tracks.iter().find(own))
                {
                    return Some(s.idx);
                }
            }
            None => {}
        }
        let wish = self.subtitle_language.as_deref();
        // No wished language: every language is fine.
        let fits = |s: &StreamRow| wish.is_none_or(|l| speaks(s, l));
        let nameless = |s: &StreamRow| undefined(s.language.as_deref());
        let mut sorted: Vec<&StreamRow> = tracks.iter().collect();
        sorted.sort_by_key(|s| {
            Reverse((
                s.is_external,
                s.is_default,
                !s.is_forced && fits(s),
                s.is_forced && fits(s),
                s.is_forced && nameless(s),
                s.is_forced,
            ))
        });
        let forced_only = || {
            sorted
                .iter()
                .find(|s| s.is_forced && fits(s))
                .or_else(|| sorted.iter().find(|s| s.is_forced && nameless(s)))
        };
        let pick = match self.subtitle_mode {
            SubtitleMode::None => None,
            SubtitleMode::Default => sorted
                .iter()
                .find(|s| s.is_external || s.is_default || s.is_forced),
            SubtitleMode::Always => sorted
                .iter()
                .find(|s| !s.is_forced && fits(s))
                .or_else(forced_only),
            SubtitleMode::OnlyForced => forced_only(),
            SubtitleMode::Smart => {
                let understood = wish
                    .zip(audio)
                    .is_some_and(|(want, heard)| same_language(want, heard));
                if understood {
                    forced_only()
                } else {
                    sorted.iter().find(|s| fits(s))
                }
            }
        };
        pick.map(|s| s.idx)
    }
}

impl SourceView {
    fn audio_tracks(&self) -> Vec<&StreamRow> {
        self.info
            .iter()
            .flat_map(|i| &i.streams)
            .filter(|s| s.kind == Some(StreamKind::Audio))
            .collect()
    }

    /// The track a plain player starts by itself: the flagged default, else the first.
    pub fn native_audio(&self) -> Option<u32> {
        let tracks = self.audio_tracks();
        tracks
            .iter()
            .find(|s| s.is_default)
            .or_else(|| tracks.first())
            .map(|s| s.idx)
    }

    /// The track the person's memory or language asks for; `None` leaves it to the file.
    pub fn wished_audio(&self) -> Option<u32> {
        self.wish.as_ref()?.audio(&self.audio_tracks())
    }

    /// The track an explicit choice names, when the file has it.
    pub fn asked_audio(&self, want: Option<i32>) -> Option<u32> {
        let want = u32::try_from(want?).ok()?;
        self.audio_tracks()
            .iter()
            .any(|s| s.idx == want)
            .then_some(want)
    }

    /// The track that plays: the client's choice, the person's, the file's.
    pub fn starting_audio(&self, want: Option<i32>) -> Option<u32> {
        self.asked_audio(want)
            .or_else(|| self.wished_audio())
            .or_else(|| self.native_audio())
    }

    /// Every subtitle with its stream index: the tracks in the file, then the files beside it
    /// (Jellyfin numbers them so too).
    pub fn subtitles(&self) -> Vec<StreamRow> {
        let info = self.info.as_ref();
        let inside = info
            .into_iter()
            .flat_map(|i| &i.streams)
            .filter(|s| s.kind == Some(StreamKind::Subtitle))
            .cloned();
        inside.chain(self.sidecar_rows()).collect()
    }

    /// The subtitle files beside the video as streams.
    pub fn sidecar_rows(&self) -> impl Iterator<Item = StreamRow> {
        let base = crate::subs::external_base(self.info.as_ref());
        self.external.iter().zip(base..).map(|(sc, idx)| StreamRow {
            idx,
            kind: Some(StreamKind::Subtitle),
            codec: Some(sc.format.codec().to_owned()),
            language: sc.language.clone(),
            title: sc.title.clone(),
            is_default: sc.default,
            is_forced: sc.forced,
            is_hi: sc.hearing_impaired,
            is_external: true,
            ..StreamRow::default()
        })
    }

    /// The subtitle that starts while the track `audio` plays: the client's choice (a negative
    /// index: none), else the person's. A source nobody asked for goes by the file's flag.
    pub fn starting_subtitle(&self, want: Option<i32>, audio: Option<u32>) -> Option<u32> {
        let subs = self.subtitles();
        match want.map(u32::try_from) {
            Some(Err(_)) => return None,
            Some(Ok(i)) if subs.iter().any(|s| s.idx == i) => return Some(i),
            _ => {}
        }
        let Some(wish) = &self.wish else {
            return subs.iter().find(|s| s.is_default).map(|s| s.idx);
        };
        wish.subtitle(&subs, self.audio_language(audio))
    }

    fn audio_language(&self, audio: Option<u32>) -> Option<&str> {
        self.audio_tracks()
            .into_iter()
            .find(|s| Some(s.idx) == audio)?
            .language
            .as_deref()
    }
}

/// The entry of `title` in the person's memory: `{"t": id, "a": language, "s": language, "f": forced, "h": for the deaf}`.
fn memory_of(config: &Value, title: Id) -> Option<&Value> {
    let id = title.to_string();
    config
        .get(TRACKS_KEY)?
        .as_array()?
        .iter()
        .find(|e| e.get("t").and_then(Value::as_str) == Some(id.as_str()))
}

impl Core {
    /// The title the memory is kept for: the series of an episode, else the item itself.
    fn memory_title(&self, row: &ItemRow) -> Result<Id> {
        let mut at = (row.id, row.kind, row.parent_id);
        // Episode, season, series.
        for _ in 0..2 {
            if !matches!(at.1, ItemKind::Episode | ItemKind::Season) {
                break;
            }
            let Some(up) = at.2.map(|p| self.r().items.by_id(p)).transpose()?.flatten() else {
                break;
            };
            at = (up.id, up.kind, up.parent_id);
        }
        Ok(at.0)
    }

    /// Tells the sources of `row` what this person wants to hear and read. Films and episodes
    /// only: a song has one track.
    pub(crate) fn add_wish(&self, s: &Session, row: &ItemRow, to: &mut [SourceView]) -> Result<()> {
        self.add_wish_in(s, row, to, &mut HashMap::new())
    }

    /// [`Core::add_wish`] for a list: `titles` keeps the series of a season that was looked up.
    pub(crate) fn add_wish_in(
        &self,
        s: &Session,
        row: &ItemRow,
        to: &mut [SourceView],
        titles: &mut HashMap<Id, Id>,
    ) -> Result<()> {
        if to.is_empty()
            || !matches!(
                row.kind,
                ItemKind::Movie | ItemKind::Episode | ItemKind::Video | ItemKind::Extra
            )
        {
            return Ok(());
        }
        let season = row.parent_id.filter(|_| row.kind == ItemKind::Episode);
        let title = match season.and_then(|p| titles.get(&p)) {
            Some(t) => *t,
            None => {
                let t = self.memory_title(row)?;
                titles.extend(season.map(|p| (p, t)));
                t
            }
        };
        let wish = Arc::new(TrackWish::from_config(&s.user.config, title));
        for v in to {
            v.wish = Some(Arc::clone(&wish));
        }
        Ok(())
    }

    /// Keeps the languages of a choice that differs from what would have started by itself. The
    /// next episode, and every other app, then starts with it.
    pub(crate) fn remember_tracks(&self, s: &Session, row: &ItemRow, x: &PlayExtra) -> Result<()> {
        let on = |k: &str| {
            let v = s.user.config.get(k);
            v.and_then(Value::as_bool).unwrap_or(false)
        };
        // The sound a plan fell back to (no right to convert, a codec the player lacks) is not one
        // somebody chose.
        let heard = x
            .audio_index
            .filter(|_| !x.sound_by_itself && on("RememberAudioSelections"));
        let read = x
            .subtitle_index
            .filter(|_| on("RememberSubtitleSelections"));
        if heard.is_none() && read.is_none() {
            return Ok(());
        }
        let mut sources = self.sources_of(row)?;
        self.add_wish(s, row, &mut sources)?;
        let named = x.media_source.filter(|m| *m != row.id);
        let Some(src) = sources
            .iter()
            .find(|v| named.is_none_or(|m| m == v.file.id))
            .filter(|v| v.wish.is_some())
        else {
            return Ok(());
        };
        let plays = src.starting_audio(x.audio_index);
        let mut set: Vec<(&str, Value)> = Vec::new();
        if let Some(now) = src.asked_audio(heard) {
            let language = src.audio_language(Some(now));
            let by_itself = src.audio_language(src.starting_audio(None));
            let same = language
                .zip(by_itself)
                .is_some_and(|(a, b)| same_language(a, b));
            if let Some(l) = language.filter(|l| !same && !undefined(Some(l))) {
                set.push(("a", json!(l)));
            }
        }
        if let Some(i) = read {
            let subs = src.subtitles();
            let row_of = |i: Option<u32>| subs.iter().find(|r| Some(r.idx) == i);
            let now = row_of(u32::try_from(i).ok());
            let by_itself = row_of(src.starting_subtitle(None, plays));
            match (now, by_itself) {
                (None, Some(_)) if i < 0 => set.push(("s", json!(OFF))),
                (Some(n), b)
                    if !undefined(n.language.as_deref())
                        && b.is_none_or(|b| {
                            b.is_forced != n.is_forced
                                || b.is_hi != n.is_hi
                                || !speaks(b, n.language.as_deref().unwrap_or(""))
                        }) =>
                {
                    set.push(("s", json!(n.language)));
                    set.push(("f", json!(n.is_forced)));
                    set.push(("h", json!(n.is_hi)));
                }
                _ => {}
            }
        }
        if set.is_empty() {
            return Ok(());
        }
        self.keep_memory(s.user.id, self.memory_title(row)?, set)
    }

    fn keep_memory(&self, user: Id, title: Id, set: Vec<(&str, Value)>) -> Result<()> {
        let _g = self
            .inner
            .prefs_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(u) = self.r().users.get(user)? else {
            return Ok(());
        };
        let mut config = u.config;
        if !config.is_object() {
            config = json!({});
        }
        let mut entry = memory_of(&config, title)
            .cloned()
            .unwrap_or_else(|| json!({"t": title.to_string()}));
        let before = entry.clone();
        for (k, v) in set {
            entry[k] = v;
        }
        if entry == before {
            return Ok(());
        }
        let mut list = match config.get(TRACKS_KEY) {
            Some(Value::Array(l)) => l.clone(),
            _ => Vec::new(),
        };
        list.retain(|e| e.get("t") != entry.get("t"));
        list.push(entry);
        let extra = list.len().saturating_sub(MAX_TITLES);
        list.drain(..extra);
        config[TRACKS_KEY] = Value::Array(list);
        self.r().users.set_config(user, config)
    }
}
