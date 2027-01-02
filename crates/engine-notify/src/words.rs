//! What a notice says, as a headline and an optional second line, in German or English. The same
//! wording as `web/src/lib/notices.ts`; it is here so an app (and the notice on a locked phone,
//! where no app code of ours looks anything up) shows the words as they come.

use engine_domain::NotifyEvent;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    De,
    En,
}

impl Lang {
    /// `de`, `de-AT` → German; anything else → English.
    pub fn of(tag: &str) -> Lang {
        let main = tag.trim().split(['-', '_']).next().unwrap_or_default();
        if main.eq_ignore_ascii_case("de") {
            Lang::De
        } else {
            Lang::En
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub title: String,
    pub sub: String,
}

/// `2027-03-04` → `4. März 2027`, `March 4, 2027`: as the web interface writes a day.
fn long_day(iso: &str, lang: Lang) -> Option<String> {
    const DE: [&str; 12] = [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ];
    const EN: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut parts = iso.splitn(3, '-').map(|p| p.parse::<usize>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    let of = |names: [&'static str; 12]| names.get(m.checked_sub(1)?).copied();
    Some(match lang {
        Lang::De => format!("{d}. {} {y}", of(DE)?),
        Lang::En => format!("{} {d}, {y}", of(EN)?),
    })
}

/// The words of an event with the arguments of its row (`Notice::args`).
pub fn words(event: NotifyEvent, args: &Value, lang: Lang) -> Words {
    use NotifyEvent as E;
    let text = |key: &str| args[key].as_str().unwrap_or_default().trim().to_owned();
    let say = |de: String, en: String| if lang == Lang::De { de } else { en };
    let or_untitled = |s: String| {
        if s.is_empty() {
            say("Ohne Titel".into(), "Untitled".into())
        } else {
            s
        }
    };
    let t = or_untitled(text("title"));
    let seasons = || {
        let l: Vec<String> = args["seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| Some(n.as_u64()?.to_string()))
            .collect();
        let all = l.join(", ");
        match l.len() {
            0 => None,
            1 => Some(say(format!("Staffel {all}"), format!("Season {all}"))),
            _ => Some(say(format!("Staffeln {all}"), format!("Seasons {all}"))),
        }
    };
    let joined = |l: [Option<String>; 2]| {
        let l = l.into_iter().flatten().filter(|s| !s.is_empty());
        l.collect::<Vec<_>>().join(" · ")
    };
    let artist = text("artist");
    let (title, sub) = match event {
        E::RequestApproved | E::MusicRequestApproved => (
            say(
                format!("„{t}“ ist freigegeben"),
                format!("“{t}” is approved"),
            ),
            args["notOut"].as_str().map_or(artist, |d| {
                long_day(d, lang).map_or_else(
                    || say("Noch nicht erschienen".into(), "Not out yet".into()),
                    |day| say(format!("Erscheint am {day}"), format!("Out on {day}")),
                )
            }),
        ),
        E::RequestAvailable | E::MusicRequestAvailable => (
            say(format!("„{t}“ ist jetzt da"), format!("“{t}” is here now")),
            artist,
        ),
        E::RequestDeclined | E::MusicRequestDeclined => (
            say(
                format!("„{t}“ wurde abgelehnt"),
                format!("“{t}” was declined"),
            ),
            artist,
        ),
        E::RequestFailed | E::MusicRequestFailed => {
            let reason = text("reason");
            (
                say(
                    format!("„{t}“ hat nicht geklappt"),
                    format!("“{t}” did not work out"),
                ),
                if reason.is_empty() { artist } else { reason },
            )
        }
        E::RequestPending => (
            say(format!("Neue Anfrage: {t}"), format!("New request: {t}")),
            String::new(),
        ),
        E::MusicRequestPending => (
            say(format!("Neue Anfrage: {t}"), format!("New request: {t}")),
            artist,
        ),
        E::IssueCreated => (
            say(format!("Neues Problem: {t}"), format!("New problem: {t}")),
            String::new(),
        ),
        E::IssueComment => (
            say(
                format!("Neue Antwort zu „{t}“"),
                format!("New reply on “{t}”"),
            ),
            String::new(),
        ),
        E::IssueResolved => (
            say(
                format!("Problem gelöst: {t}"),
                format!("Problem solved: {t}"),
            ),
            String::new(),
        ),
        E::NewEpisode => {
            let number = |key: &str| args[key].as_u64().filter(|n| *n > 0);
            let letter = say("F".into(), "E".into());
            let parts = [
                number("season").map(|n| format!("S{n}")),
                number("episode").map(|n| format!("{letter}{n}")),
                Some(text("subtitle")).filter(|s| !s.is_empty()),
            ];
            (
                say(format!("Neue Folge: {t}"), format!("New episode: {t}")),
                parts.into_iter().flatten().collect::<Vec<_>>().join(" · "),
            )
        }
        E::NewAlbum => match args["count"].as_u64() {
            Some(n) if n > 1 => {
                let a = or_untitled(artist);
                (
                    say(format!("Neue Alben von {a}"), format!("New albums by {a}")),
                    say(format!("{n} Alben"), format!("{n} albums")),
                )
            }
            _ => (
                say(format!("Neues Album: {t}"), format!("New album: {t}")),
                artist,
            ),
        },
        E::DeleteRequestPending => (
            say(
                format!("Löschen angefragt: {t}"),
                format!("Deletion requested: {t}"),
            ),
            joined([Some(text("actor")), seasons()]),
        ),
        E::DeleteRequestDone => (
            say(
                format!("„{t}“ wurde gelöscht"),
                format!("“{t}” was deleted"),
            ),
            joined([seasons(), None]),
        ),
        E::DeleteRequestDeclined => (
            say(
                format!("„{t}“ wird nicht gelöscht"),
                format!("“{t}” will not be deleted"),
            ),
            joined([seasons(), Some(text("reason"))]),
        ),
        E::UpdateAvailable => {
            let v = text("version");
            (
                say(
                    format!("Neue Version von Swiftly Engine: {v}"),
                    format!("New version of Swiftly Engine: {v}"),
                ),
                String::new(),
            )
        }
        E::PasswordNeeded => (
            match args["count"].as_u64() {
                Some(n) if n > 1 => say(
                    format!("{n} Personen brauchen einen Einladungslink"),
                    format!("{n} people need an invitation link"),
                ),
                _ => say(
                    "Eine Person braucht einen Einladungslink".into(),
                    "One person needs an invitation link".into(),
                ),
            },
            text("names"),
        ),
        E::AccountRefused => (
            say(
                format!("{} ist nicht mehr verbunden", text("service")),
                format!("{} is no longer connected", text("service")),
            ),
            String::new(),
        ),
        // Under its own name, so that it can not pass for the server.
        E::PluginMessage => (text("plugin"), text("text")),
        E::Test => (
            say("Mitteilungen sind an".into(), "Notifications are on".into()),
            say(
                "So sieht eine aus.".into(),
                "This is what one looks like.".into(),
            ),
        ),
        _ => (
            say("Neue Mitteilung".into(), "New notice".into()),
            String::new(),
        ),
    };
    Words { title, sub }
}
