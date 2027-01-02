//! How somebody watches: the languages of sound and subtitles, when subtitles show, whether the next episode starts by
//! itself. Jellyfin keeps it per person (`Configuration`, in its database columns of `Users`), under the names the engine
//! uses too. Who has chosen something here already keeps it.

use engine_domain::Result;
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::jellyfin::{guid, has_column, sql};
use crate::source::SrcDb;

const LANGUAGES: [&str; 2] = ["AudioLanguagePreference", "SubtitleLanguagePreference"];
const SWITCHES: [&str; 5] = [
    "PlayDefaultAudioTrack",
    "RememberAudioSelections",
    "RememberSubtitleSelections",
    "EnableNextEpisodeAutoPlay",
    "HidePlayedInLatest",
];
const MODE: &str = "SubtitleMode";
/// `SubtitlePlaybackMode` by its number in the database.
const MODES: [&str; 5] = ["Default", "Always", "OnlyForced", "None", "Smart"];

/// What of `Configuration` is known here, in a form the engine takes.
pub(crate) fn of_config(c: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for k in LANGUAGES {
        let l = c.get(k).and_then(Value::as_str).unwrap_or_default().trim();
        if (2..=12).contains(&l.len()) && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            out.insert(k.to_owned(), json!(l.to_ascii_lowercase()));
        }
    }
    for k in SWITCHES {
        if let Some(on) = c.get(k).and_then(Value::as_bool) {
            out.insert(k.to_owned(), json!(on));
        }
    }
    let mode = match c.get(MODE) {
        Some(Value::String(m)) => MODES.into_iter().find(|k| k == m),
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|n| MODES.get(usize::try_from(n).ok()?).copied()),
        _ => None,
    };
    if let Some(m) = mode {
        out.insert(MODE.to_owned(), json!(m));
    }
    out
}

/// The columns of `Users`; what an older or newer server does not have is left out.
pub(crate) fn read(c: &Connection, db: &mut SrcDb) -> Result<()> {
    let have: Vec<&str> = LANGUAGES
        .into_iter()
        .chain(SWITCHES)
        .chain([MODE])
        .filter(|k| has_column(c, "Users", k))
        .collect();
    if have.is_empty() {
        return Ok(());
    }
    // All columns, so that no name is put into the query; only the ones above are read.
    let mut st = c.prepare("SELECT * FROM Users").map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(r) = rows.next().map_err(sql)? {
        let Some(id) = guid(&r.get::<_, String>("Id").map_err(sql)?) else {
            continue;
        };
        let mut one = Map::new();
        for k in &have {
            let v = match r.get_ref(*k).map_err(sql)? {
                rusqlite::types::ValueRef::Integer(n) if SWITCHES.contains(k) => json!(n != 0),
                rusqlite::types::ValueRef::Integer(n) => json!(n),
                rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                _ => continue,
            };
            one.insert((*k).to_owned(), v);
        }
        db.habits.insert(id, of_config(&Value::Object(one)));
    }
    Ok(())
}

/// Puts them into a person's settings, unless that person has any of these here already.
pub(crate) fn fill(config: &mut Value, habits: Option<&Map<String, Value>>) {
    let (Some(config), Some(habits)) = (config.as_object_mut(), habits) else {
        return;
    };
    let own = LANGUAGES.into_iter().chain(SWITCHES).chain([MODE]);
    if own.into_iter().any(|k| config.contains_key(k)) {
        return;
    }
    config.extend(habits.iter().map(|(k, v)| (k.clone(), v.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers_say_the_same() {
        let api = of_config(&json!({
            "AudioLanguagePreference": "ger", "SubtitleLanguagePreference": "", "SubtitleMode": "Always",
            "RememberAudioSelections": true, "OrderedViews": ["x"], "HidePlayedInLatest": "yes"
        }));
        let db = of_config(&json!({
            "AudioLanguagePreference": "ger", "SubtitleMode": 1, "RememberAudioSelections": true
        }));
        assert_eq!(api, db);
        assert_eq!(api.len(), 3);
        assert!(
            of_config(&json!({"SubtitleMode": 9, "AudioLanguagePreference": "a b"})).is_empty()
        );
        assert!(of_config(&Value::Null).is_empty());
    }

    #[test]
    fn a_choice_made_here_stays() {
        let old = of_config(&json!({"SubtitleMode": 3, "AudioLanguagePreference": "eng"}));
        let mut new = json!({"imported_from": "jellyfin"});
        fill(&mut new, Some(&old));
        assert_eq!(new["SubtitleMode"], "None");
        let mut own = json!({"AudioLanguagePreference": "ger"});
        fill(&mut own, Some(&old));
        assert_eq!(own, json!({"AudioLanguagePreference": "ger"}));
    }
}
