//! What a notification says. The webhook body follows the field names people know from
//! Jellyfin's webhook plugin (`NotificationType`, `ServerName`, `Name`, `Overview`, `ItemId`,
//! `SeriesName`, …). Texts exist in English and German (`language` of the target).

use engine_domain::issues::{IssueChange, IssueType};
use engine_domain::{Id, NotifyEvent};
use serde_json::{Map, Value, json};

/// The server a message comes from.
#[derive(Debug, Clone)]
pub struct ServerFacts {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddedWhat {
    Episodes,
    Movies,
    Albums,
    Tracks,
    Other,
}

/// The facts of one message; the words are chosen per target (language).
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Added {
        /// The series, movie or album; empty for a summary of several titles.
        name: String,
        what: AddedWhat,
        count: u32,
        item: Option<Id>,
        year: Option<i32>,
    },
    Playback {
        start: bool,
        user: String,
        title: String,
        device: String,
        item: Option<Id>,
        /// The user's id, the item's Jellyfin type and provider ids, the play facts: read from
        /// the store by the worker, empty where the lookup knows nothing.
        facts: Box<PlayExtra>,
    },
    SignInFailed {
        line: String,
        detail: Option<String>,
    },
    /// Several failed sign-ins of one time window, summed up in one message.
    SignInsFailed {
        count: u32,
        last: String,
    },
    Health {
        id: String,
        text: String,
        error: bool,
    },
    Update {
        version: String,
    },
    Request {
        available: bool,
        title: String,
        year: Option<i32>,
        user: String,
    },
    /// A request moved to a state the old `Request` message does not cover (pending, declined,
    /// failed, auto-approved, auto-requested). `event` is one of those events.
    RequestEvent {
        event: NotifyEvent,
        title: String,
        year: Option<i32>,
        user: String,
        /// Why (a decline reason, the send error); only for managers' eyes where it is set.
        reason: Option<String>,
        /// Whose request it is, to find that user's own targets.
        owner: Option<Id>,
    },
    /// Something happened to an issue ("Problem melden").
    Issue {
        change: IssueChange,
        title: String,
        issue_type: IssueType,
        season: u32,
        episode: u32,
        /// Who did it (reported, commented, resolved, reopened).
        actor: String,
        /// The message written, if any.
        text: String,
        /// The reporter, to find their own targets.
        owner: Option<Id>,
    },
    Test,
}

/// What a play message adds for tools (the webhook body).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayExtra {
    pub user_id: Option<Id>,
    /// Jellyfin's type name (`Movie`, `Episode`, `Audio`, …).
    pub item_type: Option<&'static str>,
    /// Jellyfin key (`Tmdb`, `Imdb`, `Tvdb`, …) and id.
    pub provider_ids: Vec<(&'static str, String)>,
    pub play: Option<engine_domain::PlayFacts>,
}

/// One thing that happened.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    /// Unix ms.
    pub at: i64,
    pub msg: Msg,
}

impl Notice {
    pub fn new(at: i64, msg: Msg) -> Notice {
        Notice { at, msg }
    }

    /// The event a target subscribes to; `None` for the test message (it goes to the one target).
    pub fn event(&self) -> Option<NotifyEvent> {
        Some(match &self.msg {
            Msg::Added { .. } => NotifyEvent::ItemAdded,
            Msg::Playback { start: true, .. } => NotifyEvent::PlaybackStart,
            Msg::Playback { start: false, .. } => NotifyEvent::PlaybackStop,
            Msg::SignInFailed { .. } | Msg::SignInsFailed { .. } => NotifyEvent::SignInFailed,
            Msg::Health { .. } => NotifyEvent::ServerHealth,
            Msg::Update { .. } => NotifyEvent::ServerUpdate,
            Msg::Request {
                available: false, ..
            } => NotifyEvent::RequestApproved,
            Msg::Request {
                available: true, ..
            } => NotifyEvent::RequestAvailable,
            Msg::RequestEvent { event, .. } => *event,
            Msg::Issue { change, .. } => match change {
                IssueChange::Created => NotifyEvent::IssueCreated,
                IssueChange::Comment => NotifyEvent::IssueComment,
                IssueChange::Resolved => NotifyEvent::IssueResolved,
                IssueChange::Reopened => NotifyEvent::IssueReopened,
            },
            Msg::Test => return None,
        })
    }

    /// The user the message is about (their request or issue), for per-user targets.
    pub fn subject(&self) -> Option<Id> {
        match &self.msg {
            Msg::RequestEvent { owner, .. } | Msg::Issue { owner, .. } => *owner,
            _ => None,
        }
    }

    /// Whose playback, request or issue it is.
    pub(crate) fn person(&self) -> Option<Id> {
        match &self.msg {
            Msg::Playback { facts, .. } => facts.user_id,
            _ => self.subject(),
        }
    }

    pub(crate) fn item(&self) -> Option<Id> {
        match &self.msg {
            Msg::Added { item, .. } | Msg::Playback { item, .. } => *item,
            _ => None,
        }
    }

    /// Jellyfin-plugin style name of the event.
    fn type_name(&self) -> &'static str {
        match self.event() {
            Some(NotifyEvent::ItemAdded) => "ItemAdded",
            Some(NotifyEvent::PlaybackStart) => "PlaybackStart",
            Some(NotifyEvent::PlaybackStop) => "PlaybackStop",
            Some(NotifyEvent::SignInFailed) => "AuthenticationFailure",
            Some(NotifyEvent::ServerHealth) => "HealthIssue",
            Some(NotifyEvent::ServerUpdate) => "ApplicationUpdate",
            Some(NotifyEvent::RequestApproved) => "RequestApproved",
            Some(NotifyEvent::RequestAvailable) => "RequestAvailable",
            Some(NotifyEvent::RequestPending) => "RequestPending",
            Some(NotifyEvent::RequestDeclined) => "RequestDeclined",
            Some(NotifyEvent::RequestFailed) => "RequestFailed",
            Some(NotifyEvent::RequestAutoApproved) => "RequestAutoApproved",
            Some(NotifyEvent::RequestAutoRequested) => "RequestAutoRequested",
            Some(NotifyEvent::IssueCreated) => "IssueCreated",
            Some(NotifyEvent::IssueComment) => "IssueComment",
            Some(NotifyEvent::IssueResolved) => "IssueResolved",
            Some(NotifyEvent::IssueReopened) => "IssueReopened",
            // Inbox-only events never reach a webhook; the name is their own.
            Some(e) => e.as_str(),
            None => "Test",
        }
    }

    /// Title and body in `lang` (`de` or anything else = English).
    pub fn text(&self, lang: &str, server: &ServerFacts) -> (String, String) {
        let de = lang == "de";
        let year = |y: &Option<i32>| y.map_or(String::new(), |y| format!(" ({y})"));
        match &self.msg {
            Msg::Added {
                name,
                what,
                count,
                year: y,
                ..
            } => {
                let title = match (what, de) {
                    (AddedWhat::Episodes, false) => {
                        let s = if *count == 1 { "episode" } else { "episodes" };
                        format!("{count} new {s} of {name}")
                    }
                    (AddedWhat::Episodes, true) => {
                        let s = if *count == 1 {
                            "neue Folge"
                        } else {
                            "neue Folgen"
                        };
                        format!("{count} {s} von {name}")
                    }
                    (AddedWhat::Movies, false) if *count == 1 => {
                        format!("New movie: {name}{}", year(y))
                    }
                    (AddedWhat::Movies, true) if *count == 1 => {
                        format!("Neuer Film: {name}{}", year(y))
                    }
                    (AddedWhat::Movies, false) => format!("{count} new movies"),
                    (AddedWhat::Movies, true) => format!("{count} neue Filme"),
                    (AddedWhat::Albums, false) => format!("New album: {name}"),
                    (AddedWhat::Albums, true) => format!("Neues Album: {name}"),
                    (AddedWhat::Tracks, false) => format!("{count} new tracks"),
                    (AddedWhat::Tracks, true) => format!("{count} neue Titel"),
                    (AddedWhat::Other, false) => format!("{count} more new items"),
                    (AddedWhat::Other, true) => format!("{count} weitere neue Einträge"),
                };
                let body = if de {
                    format!("Neu auf {}", server.name)
                } else {
                    format!("New on {}", server.name)
                };
                (title, body)
            }
            Msg::Playback {
                start,
                user,
                title,
                device,
                ..
            } => {
                let t = match (start, de) {
                    (true, false) => format!("{user} started {title}"),
                    (false, false) => format!("{user} stopped {title}"),
                    (true, true) => format!("{user} schaut {title}"),
                    (false, true) => format!("{user} hat {title} beendet"),
                };
                let b = if de {
                    format!("auf {device}")
                } else {
                    format!("on {device}")
                };
                (t, b)
            }
            Msg::SignInFailed { line, detail } => {
                let t = if de {
                    "Anmeldung fehlgeschlagen"
                } else {
                    "Sign-in failed"
                };
                let b = match detail {
                    Some(d) => format!("{line}: {d}"),
                    None => line.clone(),
                };
                (t.into(), b)
            }
            Msg::SignInsFailed { count, last } => (
                if de {
                    format!("{count} fehlgeschlagene Anmeldungen")
                } else {
                    format!("{count} failed sign-ins")
                },
                if de {
                    format!("Zuletzt: {last}")
                } else {
                    format!("Latest: {last}")
                },
            ),
            Msg::Health { text, .. } => (
                if de {
                    "Problem am Server"
                } else {
                    "Server problem"
                }
                .into(),
                text.clone(),
            ),
            Msg::Update { version } => (
                if de {
                    "Swiftly wurde aktualisiert"
                } else {
                    "Swiftly was updated"
                }
                .into(),
                if de {
                    format!("Läuft jetzt in Version {version}")
                } else {
                    format!("Now running version {version}")
                },
            ),
            Msg::Request {
                available,
                title,
                year: y,
                user,
            } => {
                let t = match (available, de) {
                    (false, false) => "Request approved",
                    (true, false) => "Request available",
                    (false, true) => "Anfrage freigegeben",
                    (true, true) => "Anfrage verfügbar",
                };
                let b = if de {
                    format!("{title}{} für {user}", year(y))
                } else {
                    format!("{title}{} for {user}", year(y))
                };
                (t.into(), b)
            }
            Msg::RequestEvent {
                event,
                title,
                year: y,
                user,
                reason,
                ..
            } => {
                let t = match (event, de) {
                    (NotifyEvent::RequestApproved, false) => "Request approved",
                    (NotifyEvent::RequestApproved, true) => "Anfrage freigegeben",
                    (NotifyEvent::RequestAvailable, false) => "Request available",
                    (NotifyEvent::RequestAvailable, true) => "Anfrage verfügbar",
                    (NotifyEvent::RequestPending, false) => "Request waiting",
                    (NotifyEvent::RequestPending, true) => "Anfrage wartet",
                    (NotifyEvent::RequestDeclined, false) => "Request declined",
                    (NotifyEvent::RequestDeclined, true) => "Anfrage abgelehnt",
                    (NotifyEvent::RequestFailed, false) => "Request failed",
                    (NotifyEvent::RequestFailed, true) => "Anfrage fehlgeschlagen",
                    (NotifyEvent::RequestAutoApproved, false) => "Request approved automatically",
                    (NotifyEvent::RequestAutoApproved, true) => "Anfrage automatisch freigegeben",
                    (_, false) => "Request made automatically",
                    (_, true) => "Anfrage automatisch gestellt",
                };
                let mut b = if de {
                    format!("{title}{} für {user}", year(y))
                } else {
                    format!("{title}{} for {user}", year(y))
                };
                if *event == NotifyEvent::RequestAutoRequested {
                    b.push_str(if de {
                        " · von der Merkliste"
                    } else {
                        " · from the watchlist"
                    });
                }
                if let Some(r) = reason.as_deref().filter(|r| !r.is_empty()) {
                    b.push_str(&format!(" · {}", cut(r, 300)));
                }
                b.push_str("\nSwiftly Wish");
                (t.into(), b)
            }
            Msg::Issue {
                change,
                title,
                issue_type,
                season,
                episode,
                actor,
                text,
                ..
            } => {
                let t = match (change, de) {
                    (IssueChange::Created, false) => "Problem reported",
                    (IssueChange::Created, true) => "Problem gemeldet",
                    (IssueChange::Comment, false) => "New comment on a problem",
                    (IssueChange::Comment, true) => "Neuer Kommentar zu einem Problem",
                    (IssueChange::Resolved, false) => "Problem resolved",
                    (IssueChange::Resolved, true) => "Problem gelöst",
                    (IssueChange::Reopened, false) => "Problem reopened",
                    (IssueChange::Reopened, true) => "Problem wieder geöffnet",
                };
                let kind = match (issue_type, de) {
                    (IssueType::Video, false) => "Video",
                    (IssueType::Video, true) => "Bild",
                    (IssueType::Audio, false) => "Audio",
                    (IssueType::Audio, true) => "Ton",
                    (IssueType::Subtitles, false) => "Subtitles",
                    (IssueType::Subtitles, true) => "Untertitel",
                    (IssueType::Other, false) => "Other",
                    (IssueType::Other, true) => "Sonstiges",
                };
                let place = match (season, episode) {
                    (0, _) => String::new(),
                    (s, 0) => format!(" S{s}"),
                    (s, e) => format!(" S{s}E{e}"),
                };
                let mut b = format!("{title}{place} · {kind}");
                if !text.is_empty() {
                    b.push_str(&format!("\n{actor}: {}", cut(text, 300)));
                } else {
                    b.push_str(&format!("\n{actor}"));
                }
                b.push_str("\nSwiftly Wish");
                (t.into(), b)
            }
            Msg::Test => (
                if de {
                    "Testnachricht"
                } else {
                    "Test notification"
                }
                .into(),
                if de {
                    format!("Diese Nachricht kommt von {}", server.name)
                } else {
                    format!("This message comes from {}", server.name)
                },
            ),
        }
    }
}

/// `2026-12-02T10:11:12Z` from Unix ms.
pub fn rfc3339(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub(crate) fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn poster(base: Option<&str>, item: Option<Id>) -> Option<String> {
    let base = base?.trim_end_matches('/');
    let id = item?;
    Some(format!("{base}/Items/{id}/Images/Primary?maxWidth=400"))
}

/// The JSON a `webhook` target receives.
pub fn render_webhook(
    n: &Notice,
    lang: &str,
    server: &ServerFacts,
    poster_base: Option<&str>,
) -> Value {
    let (title, body) = n.text(lang, server);
    let mut m = Map::new();
    let mut put = |k: &str, v: Value| {
        m.insert(k.to_owned(), v);
    };
    put("NotificationType", json!(n.type_name()));
    put("ServerName", json!(server.name));
    put("ServerVersion", json!(server.version));
    put("UtcTimestamp", json!(rfc3339(n.at)));
    put("Name", json!(title));
    put("Overview", json!(body));
    if let Some(id) = n.item() {
        put("ItemId", json!(id.to_string()));
    }
    if let Some(u) = poster(poster_base, n.item()) {
        put("ImageUrl", json!(u));
    }
    match &n.msg {
        Msg::Added {
            name,
            what,
            count,
            year,
            ..
        } => {
            put(
                "ItemType",
                json!(match what {
                    AddedWhat::Episodes => "Series",
                    AddedWhat::Movies => "Movie",
                    AddedWhat::Albums => "MusicAlbum",
                    AddedWhat::Tracks => "Audio",
                    AddedWhat::Other => "Unknown",
                }),
            );
            put("ItemName", json!(name));
            put("Count", json!(count));
            if *what == AddedWhat::Episodes {
                put("SeriesName", json!(name));
            }
            if let Some(y) = year {
                put("Year", json!(y));
            }
        }
        Msg::Playback {
            start,
            user,
            title,
            device,
            facts,
            ..
        } => {
            put("NotificationUsername", json!(user));
            put("ItemName", json!(title));
            put("DeviceName", json!(device));
            if let Some(u) = facts.user_id {
                put("UserId", json!(u.to_string()));
            }
            put("UserName", json!(user));
            if let Some(t) = facts.item_type {
                put("ItemType", json!(t));
            }
            let mut ids = Map::new();
            for (k, v) in &facts.provider_ids {
                ids.insert((*k).to_owned(), json!(v));
            }
            put("ProviderIds", Value::Object(ids));
            if let Some(p) = &facts.play {
                put(
                    "PlaybackPositionTicks",
                    json!(p.position_ms.saturating_mul(10_000)),
                );
                put("DeviceName", json!(p.device_name));
                put("ClientName", json!(p.client));
                if !*start {
                    put("PlayedToCompletion", json!(p.completed));
                }
            }
        }
        Msg::SignInFailed { line, detail } => {
            put("Message", json!(line));
            if let Some(d) = detail {
                put("Detail", json!(d));
            }
        }
        Msg::SignInsFailed { last, count } => {
            put("Message", json!(last));
            put("Count", json!(count));
        }
        Msg::Health { id, error, .. } => {
            put("ProblemId", json!(id));
            put("Severity", json!(if *error { "error" } else { "warning" }));
        }
        Msg::Update { version } => {
            put("NewVersion", json!(version));
        }
        Msg::Request {
            title, year, user, ..
        } => {
            put("ItemName", json!(title));
            put("NotificationUsername", json!(user));
            if let Some(y) = year {
                put("Year", json!(y));
            }
        }
        Msg::RequestEvent {
            title,
            year,
            user,
            reason,
            ..
        } => {
            put("ItemName", json!(title));
            put("NotificationUsername", json!(user));
            if let Some(y) = year {
                put("Year", json!(y));
            }
            if let Some(r) = reason {
                put("Reason", json!(r));
            }
        }
        Msg::Issue {
            title,
            issue_type,
            season,
            episode,
            actor,
            text,
            ..
        } => {
            put("ItemName", json!(title));
            put("IssueType", json!(issue_type.as_str()));
            put("NotificationUsername", json!(actor));
            put("Message", json!(text));
            if *season > 0 {
                put("Season", json!(season));
            }
            if *episode > 0 {
                put("Episode", json!(episode));
            }
        }
        Msg::Test => {}
    }
    put(
        "Event",
        json!(n.event().map_or("test", NotifyEvent::as_str)),
    );
    Value::Object(m)
}
