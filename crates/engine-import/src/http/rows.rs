//! Reads a page of a list without ever holding all of it: what nobody here looks at (streams,
//! pictures, chapters, people ...) is skipped while the text is read. The result is the same as
//! parsing everything, [`pascal`](super::client::pascal) and forgetting the rest.

use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// The parts of `Items` rows the readers use (`map.rs` and `mod.rs`). `None`: everything.
fn wanted(within: &str) -> Option<&'static [&'static str]> {
    Some(match within {
        "" => &["Items", "TotalRecordCount"],
        "Items" => &[
            "Id",
            "Name",
            "Type",
            "Path",
            "DateCreated",
            "ProductionYear",
            "ParentId",
            "SeriesId",
            "IndexNumber",
            "ParentIndexNumber",
            "ProviderIds",
            "OfficialRating",
            "CustomRating",
            "Tags",
            "TagItems",
            "MediaSources",
            "UserData",
            "Album",
            "AlbumArtist",
            "AlbumArtists",
            "Etag",
        ],
        "MediaSources" => &["Path"],
        "TagItems" | "AlbumArtists" => &["Name"],
        "UserData" => &[
            "Played",
            "PlayCount",
            "PlaybackPositionTicks",
            "IsFavorite",
            "LastPlayedDate",
            "Rating",
        ],
        _ => return None,
    })
}

/// A page of a list with the names in one spelling.
pub fn page(body: &[u8]) -> serde_json::Result<Value> {
    let mut text = serde_json::Deserializer::from_slice(body);
    let v = Part("").deserialize(&mut text)?;
    text.end()?;
    Ok(v)
}

/// The key with a capital in front, as Emby and older Jellyfin write it.
pub fn capital(key: String) -> String {
    let mut c = key.chars();
    match c.next() {
        Some(f) if !f.is_uppercase() => f.to_uppercase().chain(c).collect(),
        _ => key,
    }
}

/// A value in the object or list of this name.
struct Part<'a>(&'a str);

impl<'de> DeserializeSeed<'de> for Part<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Part<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(Part(self.0))? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let keys = wanted(self.0);
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let key = capital(key);
            if keys.is_none_or(|k| k.contains(&key.as_str())) {
                let v = map.next_value_seed(Part(&key))?;
                out.insert(key, v);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A film as Jellyfin sends it with its files: 60 streams, chapters and pictures.
    fn film(n: usize) -> Value {
        let stream = json!({"codec": "subrip", "language": "ger", "displayTitle": "Deutsch - SUBRIP", "index": 7, "isExternal": false});
        json!({"id": format!("{n:032x}"), "name": "Film", "type": "Movie", "path": "/media/a.mkv", "productionYear": 2001,
            "providerIds": {"Tmdb": "1", "imdb": "tt1"}, "tags": ["A"], "tagItems": [{"name": "B", "id": 1}],
            "userData": {"played": true, "playCount": 2, "rating": 7.5, "itemId": "x"}, "chapters": [{"name": "1"}, {"name": "2"}],
            "mediaSources": [{"path": "/media/a.mkv", "mediaStreams": vec![stream; 60]}, {"path": "/media/b.mkv", "mediaStreams": []}],
            "imageTags": {"primary": "abc"}, "albumArtists": [{"name": "C", "id": "y"}]})
    }

    #[test]
    fn both_spellings_give_the_same_rows_and_nothing_else() {
        let v = json!({"items": [film(1)], "totalRecordCount": 1, "startIndex": 0});
        let got = page(v.to_string().as_bytes()).unwrap();
        let want = json!({"Items": [{"Id": format!("{:032x}", 1), "Name": "Film", "Type": "Movie", "Path": "/media/a.mkv",
            "ProductionYear": 2001, "ProviderIds": {"Tmdb": "1", "Imdb": "tt1"}, "Tags": ["A"], "TagItems": [{"Name": "B"}],
            "UserData": {"Played": true, "PlayCount": 2, "Rating": 7.5}, "AlbumArtists": [{"Name": "C"}],
            "MediaSources": [{"Path": "/media/a.mkv"}, {"Path": "/media/b.mkv"}]}], "TotalRecordCount": 1});
        assert_eq!(got, want);
        assert_eq!(page(want.to_string().as_bytes()).unwrap(), want);
        assert!(page(b"<html>").is_err() && page(b"{} x").is_err());
        assert_eq!(page(b"[]").unwrap(), json!([]));
    }

    /// Streams make up most of a page; none of them may stay in memory.
    #[test]
    fn a_page_holds_a_small_part_of_its_text() {
        let films: Vec<Value> = (0..500).map(film).collect();
        let text = json!({"items": films, "totalRecordCount": 500}).to_string();
        let held = page(text.as_bytes()).unwrap().to_string();
        assert!(text.len() > 3_000_000 && held.len() < 300_000);
    }
}
