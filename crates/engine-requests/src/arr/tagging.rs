//! The tags one title wears in Radarr or Sonarr. They are changed through the editor route, which leaves everything else of the
//! title as it is.

use serde_json::{Value, json};
use swiftly_net::{HttpTransport, Method};

use super::{ArrError, ArrHttp};

/// Where a service keeps its titles.
pub(crate) struct Shelf {
    list: &'static str,
    /// The field that says which title an entry is.
    field: &'static str,
    /// How the editor route calls the numbers.
    numbers: &'static str,
}

pub(super) const FILMS: Shelf = Shelf {
    list: "/movie",
    field: "tmdbId",
    numbers: "movieIds",
};
pub(super) const SHOWS: Shelf = Shelf {
    list: "/series",
    field: "tvdbId",
    numbers: "seriesIds",
};
pub(crate) const ARTISTS: Shelf = Shelf {
    list: "/artist",
    field: "foreignArtistId",
    numbers: "artistIds",
};

impl<T: HttpTransport> ArrHttp<T> {
    /// The number of the title and the tags it wears; `None`: the service does not have it.
    pub(super) async fn title_tags(
        &self,
        shelf: &Shelf,
        title: i64,
    ) -> Result<Option<(i64, Vec<i64>)>, ArrError> {
        let all = self
            .get(shelf.list, &[(shelf.field, &title.to_string())])
            .await?;
        // The filter is not trusted: every entry says itself which title it is.
        let mut all = all.as_array().ok_or(ArrError::Parse)?.iter();
        let Some(one) = all.find(|v| v.get(shelf.field).and_then(Value::as_i64) == Some(title))
        else {
            return Ok(None);
        };
        let number = one.get("id").and_then(Value::as_i64).filter(|n| *n > 0);
        let tags = one.get("tags").and_then(Value::as_array);
        Ok(Some((
            number.ok_or(ArrError::Parse)?,
            tags.into_iter()
                .flatten()
                .filter_map(Value::as_i64)
                .collect(),
        )))
    }

    /// Puts one tag on the title `number` (`on`) or takes it off.
    pub(crate) async fn set_tag(
        &self,
        shelf: &Shelf,
        number: i64,
        tag: i64,
        on: bool,
    ) -> Result<(), ArrError> {
        let how = if on { "add" } else { "remove" };
        let body = json!({shelf.numbers: [number], "tags": [tag], "applyTags": how});
        let path = format!("{}/editor", shelf.list);
        self.call(Method::Put, &path, &[], Some(&body))
            .await
            .map(drop)
    }
}
