//! Every sentence of deleting a title, with its fixed code. The table in docs/API.md lists the same.

use serde::Serialize;
use serde_json::{Map, Value, json};

macro_rules! codes {
    ($($name:ident $code:literal => $text:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Code {
            $($name,)*
        }

        impl Code {
            pub const ALL: &'static [Code] = &[$(Code::$name,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Code::$name => $code,)*
                }
            }
            /// With `{name}` where a value goes.
            pub fn sentence(self) -> &'static str {
                match self {
                    $(Code::$name => $text,)*
                }
            }
        }
    };
}

codes! {
    DeleteLocked "delete_locked" => "Titel löschen ist in dieser Version noch nicht freigegeben.",
    DeleteElsewhere "delete_elsewhere" => "Die Anfragen liegen in Seerr. Lösch den Titel dort.",
    DeleteRunning "delete_running" => "Dieser Titel wird gerade gelöscht.",
    DeleteChanged "delete_changed" => "Seit der Vorschau hat sich etwas geändert. Sieh sie dir noch mal an.",
    ListMissing "list_missing" => "Diese App zeigt noch nicht, welche Dateien mitgehen. Lösch den Titel in der Weboberfläche.",
    ListUnconfirmed "list_unconfirmed" => "„{file}“ ist noch nicht angehakt.",
    ListChanged "list_changed" => "Im Ordner liegt jetzt etwas anderes als in der Liste: „{file}“. Sieh sie dir noch mal an.",
    PartUnknown "part_unknown" => "Diesen Teil des Titels gibt es nicht.",
    TitleEmpty "title_empty" => "Von diesem Titel ist nichts mehr da.",
    TitleIdsClash "title_ids_clash" => "In der Mediathek teilen sich zwei verschiedene Titel eine Nummer. Ordne sie erst richtig zu.",
    TitleIdMissing "title_id_missing" => "Die Mediathek weiß nicht, welcher Titel das bei {source} ist. Ordne ihn erst zu.",
    NoService "no_service" => "Es ist kein {service} verbunden. Lösch diese Dateien im Ordner selbst.",
    FilesUnknown "files_unknown" => "{service} kennt diese Dateien nicht. Lösch sie im Ordner selbst.",
    ServiceSilent "service_silent" => "{service} antwortet nicht.",
    ServiceKey "service_key" => "{service} nimmt den API-Schlüssel nicht an.",
    ServiceTitleUnclear "service_title_unclear" => "{service} sagt nicht klar, welcher Titel das ist.",
    ServiceFilesUnclear "service_files_unclear" => "{service} sagt nicht klar, welche Dateien zu diesem Titel gehören.",
    FileNotInLibrary "file_not_in_library" => "Die Mediathek kennt „{file}“ nicht so, wie {service} sie führt. Lies sie neu ein.",
    FileAmbiguous "file_ambiguous" => "„{file}“ liegt mehrmals in der Mediathek. Es ist nicht klar, welche Datei {service} löschen würde.",
    FileNotSeen "file_not_seen" => "„{file}“ ist gerade nicht zu sehen. Vielleicht ist die Platte nicht eingehängt.",
    FileChanged "file_changed" => "„{file}“ hat sich geändert, seit die Mediathek sie gelesen hat. Lies sie neu ein.",
    Hidden "hidden" => "Etwas davon darfst du nicht sehen. Es bleibt.",
    FileHidden "file_hidden" => "Die Mediathek zeigt „{file}“ gerade nicht. Lies sie neu ein.",
    FileSeasonDiffers "file_season_differs" => "Die Mediathek zählt „{file}“ zu einer anderen Staffel als {service}.",
    FilePlaceUnclear "file_place_unclear" => "{service} nutzt für „{file}“ einen anderen Ordner. Deshalb wird nichts gelöscht.",
    FileCameIn "file_came_in" => "{service} hat „{file}“ gerade noch einsortiert. Lies die Mediathek neu ein und lösch dann noch mal.",
    FileTwoServices "file_two_services" => "{service} führt „{file}“ auch.",
    FileTwoTitles "file_two_titles" => "In der Mediathek gehört eine Datei „{file}“ auch zu etwas anderem.",
    FileBesideUnsafe "file_beside_unsafe" => "„{file}“ gehört nicht sicher zu diesem Titel, und {service} würde sie mitlöschen. Leg sie woanders hin.",
    FolderUnclear "folder_unclear" => "Der Ordner „{file}“ lässt sich nicht prüfen, und {service} könnte daraus mehr löschen.",
    FileLink "file_link" => "„{file}“ ist nur eine Verknüpfung. Lösch die Datei dort, wo sie liegt.",
    FileSeasonUnknown "file_season_unknown" => "Die Mediathek weiß nicht, zu welcher Staffel „{file}“ gehört.",
    ServiceFoldersUnclear "service_folders_unclear" => "{service} sagt nicht, ob dieser Ordner zu einem anderen Titel gehört.",
    FolderOtherTitle "folder_other_title" => "{service} führt den Ordner „{file}“ unter einem anderen Titel.",
    FolderReadOnly "folder_read_only" => "Der Server darf im Ordner von „{file}“ nichts löschen. Lösch sie im Ordner selbst.",
    EngineRefused "engine_refused" => "Der Server konnte „{file}“ nicht löschen.",
    TiedBlocked "tied_blocked" => "Alles davon steckt in Dateien, die nicht gelöscht werden können.",
    TiedAlone "tied_alone" => "Alles davon steckt in Dateien, zu denen auch {seasons} gehört. Wähl das mit aus.",
    DownloadShared "download_shared" => "Der Download „{name}“ bringt noch etwas anderes mit. Warte, bis er fertig ist.",
    DownloadOtherSeason "download_other_season" => "Der Download „{name}“ bringt auch {seasons}. Wähl das mit aus oder warte, bis er fertig ist.",
    Foreign "foreign" => "Gehört nicht zu diesem Titel und bleibt.",
    Unread "unread" => "Könnte auch zu diesem Titel gehören. Die Mediathek kennt es noch nicht, es bleibt.",
    OtherTitle "other_title" => "Gehört zu einem anderen Titel der Mediathek und bleibt.",
    OtherSeason "other_season" => "Darin steckt auch {seasons}. Die Datei bleibt, solange nicht alle diese Staffeln gelöscht werden.",
    Extra "extra" => "Ein Extra dieses Titels. Es bleibt liegen.",
    More "more" => "Weitere Dateien, die bleiben: {files}.",
    LeftThere "left_there" => "Liegt noch da.",
    DeleteUnfinished "delete_unfinished" => "Es ist noch nicht alles gelöscht. Dateien weg: {gone}, noch da: {left}. Versuch es noch mal.",
    DeleteStopped "delete_stopped" => "Es wurde noch nichts gelöscht, aber {service} sucht den Titel nicht mehr. Versuch es noch mal.",
    ServiceGone "service_gone" => "{service} antwortet nicht mehr.",
    ServiceBusy "service_busy" => "{service} arbeitet gerade an diesem Titel. Warte einen Moment.",
    ServiceRefused "service_refused" => "{service} hat das Löschen abgelehnt.",
    StillWatched "still_watched" => "{service} hat nicht bestätigt, dass es den Titel nicht mehr sucht.",
    DownloadStuck "download_stuck" => "{service} hat den Download nicht abgebrochen.",
    FileStillThere "file_still_there" => "{service} meldet „{file}“ als gelöscht, sie liegt aber noch da.",
    RequestsLeft "requests_left" => "Die Dateien sind weg, die Anfragen noch nicht.",
    VersionLeft "version_left" => "Gelöscht, aber „{file}“ liegt noch da. Zeigt die Mediathek die Datei nicht, lies sie neu ein.",
    LibraryLeft "library_left" => "Die Dateien sind weg, die Mediathek zeigt sie noch.",
}

impl Serialize for Code {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// A sentence with its code and the values in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub code: Code,
    pub values: Option<Map<String, Value>>,
    pub text: String,
}

fn season(n: &Value) -> String {
    match n.as_u64() {
        Some(0) => "Staffel 0 (Specials)".into(),
        _ => format!("Staffel {n}"),
    }
}

/// How a value reads in a sentence: `Staffel 2, Staffel 3 und Staffel 4` for a list of seasons.
fn read(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(l) => {
            let l: Vec<String> = l.iter().map(season).collect();
            match l.split_last() {
                Some((last, rest)) if !rest.is_empty() => format!("{} und {last}", rest.join(", ")),
                Some((last, _)) => last.clone(),
                None => String::new(),
            }
        }
        v => v.to_string(),
    }
}

pub(super) fn say<const N: usize>(code: Code, values: [(&str, Value); N]) -> Said {
    // Put together piece by piece: a name with braces in it is no place for the next value.
    let mut text = String::new();
    let mut rest = code.sentence();
    while let Some((before, more)) = rest.split_once('{') {
        let (name, after) = more.split_once('}').unwrap_or((more, ""));
        text.push_str(before);
        if let Some((_, v)) = values.iter().find(|(k, _)| *k == name) {
            text.push_str(&read(v));
        }
        rest = after;
    }
    text.push_str(rest);
    let values: Map<String, Value> = values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    Said {
        code,
        values: (!values.is_empty()).then_some(values),
        text,
    }
}

/// The folder is not what the list said. `None`: nothing new lies there, something is only gone.
pub(super) fn list_changed(file: Option<String>) -> Said {
    let known = file.is_some();
    let mut s = say(Code::ListChanged, [("file", json!(file))]);
    if !known {
        s.text = s.text.replace(": „null“", "");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_is_filled_with_its_values() {
        let s = say(
            Code::DeleteUnfinished,
            [("gone", json!(3)), ("left", json!(1))],
        );
        assert!(s.text.contains("Dateien weg: 3, noch da: 1."), "{}", s.text);
        let s = say(Code::OtherSeason, [("seasons", json!([0, 2, 3]))]);
        assert!(
            s.text
                .starts_with("Darin steckt auch Staffel 0 (Specials), Staffel 2 und Staffel 3."),
            "{}",
            s.text
        );
        let s = say(
            Code::FileTwoServices,
            [("service", json!("R{file}")), ("file", json!("a.mkv"))],
        );
        assert_eq!(s.text, "R{file} führt „a.mkv“ auch.");
        assert_eq!(say(Code::TitleEmpty, []).values, None);
        assert_eq!(
            list_changed(None).text,
            "Im Ordner liegt jetzt etwas anderes als in der Liste. Sieh sie dir noch mal an."
        );
        assert!(
            list_changed(Some("a.srt".into()))
                .text
                .contains("Liste: „a.srt“.")
        );
    }

    /// The table in docs/API.md and the codes are the same, sentence for sentence.
    #[test]
    fn every_code_is_in_the_contract() {
        let doc = include_str!("../../../../../docs/API.md");
        let table = doc.split("<!-- delete codes -->").nth(1).unwrap();
        let table = table.split("<!-- /delete codes -->").next().unwrap();
        let there: Vec<(&str, &str)> = table
            .lines()
            .filter(|l| l.starts_with("| `"))
            .map(|l| {
                let c: Vec<&str> = l.split('|').map(str::trim).collect();
                (c[1].trim_matches('`'), c[3])
            })
            .collect();
        let sent: Vec<(&str, &str)> = Code::ALL
            .iter()
            .map(|c| (c.as_str(), c.sentence()))
            .collect();
        assert_eq!(sent, there);
    }
}
