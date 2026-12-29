//! OpenLibrary lookup for books and audiobooks (key-free, https, fixed hosts). Every address is
//! built here from fixed parts and checked with the shared guard
//! (`engine_requests::net::check_fetch_url`); an address that appears inside a book or sidecar is
//! never used. One request a second.

use std::sync::Arc;
use std::time::Duration;

use engine_domain::{BookMeta, EngineError, Id, ItemKind, MetaPatch, Result};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::job::MetaEnv;
use crate::tmdb::Limiter;

pub const OL_HOST: &str = "openlibrary.org";
const USER_AGENT: &str = concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION"));
const MAX_BYTES: usize = 512 * 1024;

/// What OpenLibrary knows about one book.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OlBook {
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub isbn: Option<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub subjects: Vec<String>,
    pub cover_id: Option<i64>,
}

pub struct OpenLibraryClient<T> {
    transport: T,
    limiter: Arc<Limiter>,
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl<T: HttpTransport> OpenLibraryClient<T> {
    pub fn new(transport: T) -> Self {
        OpenLibraryClient {
            transport,
            limiter: Arc::new(Limiter::new(1)),
        }
    }

    /// `per_second` above 1 is for tests only.
    #[doc(hidden)]
    pub fn with_rate(transport: T, per_second: u32) -> Self {
        OpenLibraryClient {
            transport,
            limiter: Arc::new(Limiter::new(per_second)),
        }
    }

    /// The book with this ISBN, else the best title match (the title must equal after
    /// normalizing; an author, when known, must match one of the authors).
    pub async fn lookup(
        &self,
        isbn: Option<&str>,
        title: &str,
        author: Option<&str>,
    ) -> Result<Option<OlBook>> {
        let mut url = Url::parse(&format!("https://{OL_HOST}/search.json"))
            .map_err(|_| EngineError::NotFound)?;
        {
            let mut q = url.query_pairs_mut();
            match isbn {
                Some(i) => q.append_pair("isbn", i),
                None => q.append_pair("title", title),
            };
            q.append_pair("limit", "5").append_pair(
                "fields",
                "title,author_name,first_publish_year,isbn,cover_i,language,publisher,subject",
            );
        }
        // The shared guard: https/http only, no credentials, no private literal address.
        engine_requests::net::check_fetch_url(url.as_str())
            .map_err(|e| EngineError::invalid("url", &e))?;
        if url.host_str() != Some(OL_HOST) {
            return Err(EngineError::invalid("url", "host not allowed"));
        }
        self.limiter.wait().await;
        let mut req = HttpRequest::new(Method::Get, url);
        req.set_header("User-Agent", USER_AGENT);
        req.set_header("Accept", "application/json");
        req.timeout = Some(Duration::from_secs(20));
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(|_| EngineError::Db("openlibrary: not reachable".into()))?;
        if resp
            .url
            .as_ref()
            .is_some_and(|u| u.host_str() != Some(OL_HOST) || u.scheme() != "https")
        {
            return Err(EngineError::invalid("url", "host not allowed"));
        }
        if !(200..300).contains(&resp.status) || resp.body.len() > MAX_BYTES {
            return Ok(None);
        }
        let v: serde_json::Value =
            serde_json::from_slice(&resp.body).map_err(|_| EngineError::NotFound)?;
        let want = norm(title);
        let want_author = author.map(norm).filter(|a| !a.is_empty());
        for d in v["docs"].as_array().into_iter().flatten() {
            let strings = |k: &str| -> Vec<String> {
                d[k].as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let t = d["title"].as_str().unwrap_or_default();
            let authors = strings("author_name");
            let by_isbn = isbn.is_some();
            if !by_isbn {
                if norm(t) != want {
                    continue;
                }
                if let Some(a) = &want_author
                    && !authors.iter().any(|x| norm(x) == *a)
                {
                    continue;
                }
            }
            return Ok(Some(OlBook {
                title: t.to_owned(),
                authors,
                year: d["first_publish_year"]
                    .as_i64()
                    .and_then(|y| i32::try_from(y).ok()),
                isbn: strings("isbn")
                    .iter()
                    .find_map(|i| engine_domain::book::normalize_isbn(i)),
                language: strings("language").into_iter().next(),
                publisher: strings("publisher").into_iter().next(),
                subjects: strings("subject").into_iter().take(8).collect(),
                cover_id: d["cover_i"].as_i64(),
            }));
        }
        Ok(None)
    }
}

/// Fills a book or audiobook from OpenLibrary: year, genres, and the ISBN, language and
/// publisher the item does not have yet. Returns whether OpenLibrary knew the book.
pub async fn run_book<T: HttpTransport>(
    env: &MetaEnv,
    client: &OpenLibraryClient<T>,
    item: Id,
) -> Result<bool> {
    let Some(row) = env.items.by_id(item)? else {
        return Ok(false);
    };
    if !matches!(row.kind, ItemKind::Book | ItemKind::AudioBook) {
        return Ok(false);
    }
    let have = env.items.book_meta(item)?.unwrap_or_default();
    let Some(b) = client
        .lookup(have.isbn.as_deref(), &row.title, have.author.as_deref())
        .await?
    else {
        return Ok(false);
    };
    let patch = MetaPatch {
        year: b.year.filter(|_| row.year.is_none()),
        genres: (!b.subjects.is_empty()).then(|| b.subjects.clone()),
        ..MetaPatch::default()
    };
    env.meta.apply_meta(item, patch, (env.clock)())?;
    env.items.set_book_meta(
        item,
        &BookMeta {
            isbn: b.isbn.filter(|_| have.isbn.is_none()),
            language: b.language.filter(|_| have.language.is_none()),
            publisher: b.publisher.filter(|_| have.publisher.is_none()),
            author: b
                .authors
                .into_iter()
                .next()
                .filter(|_| have.author.is_none()),
            ..BookMeta::default()
        },
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use swiftly_net::{ErrorKind, HttpResponse};

    struct Fake(Mutex<Vec<String>>);
    impl HttpTransport for Fake {
        async fn send(&self, r: HttpRequest) -> std::result::Result<HttpResponse, ErrorKind> {
            self.0.lock().unwrap().push(r.url.to_string());
            Ok(HttpResponse::new(
                200,
                br#"{"docs":[{"title":"The Hobbit","author_name":["J. R. R. Tolkien"],"first_publish_year":1937,
                 "isbn":["0261102354"],"language":["eng"],"publisher":["Allen & Unwin"],"subject":["Fantasy"],"cover_i":42}]}"#.to_vec(),
            ))
        }
    }

    #[tokio::test]
    async fn looks_up_by_title_and_author_on_the_fixed_host_without_a_network() {
        let c = OpenLibraryClient::with_rate(Fake(Mutex::new(Vec::new())), 100);
        let b = c
            .lookup(None, "the hobbit", Some("Tolkien, J. R. R."))
            .await
            .unwrap();
        assert!(b.is_none(), "a different author spelling is no match");
        let b = c
            .lookup(None, "The Hobbit", Some("J.R.R. Tolkien"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(b.year, Some(1937));
        assert_eq!(b.isbn.as_deref(), Some("9780261102354"));
        let urls = c.transport.0.lock().unwrap().clone();
        assert!(
            urls.iter()
                .all(|u| u.starts_with("https://openlibrary.org/search.json?"))
        );
        let b = c
            .lookup(Some("9780261102354"), "x", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(b.cover_id, Some(42));
    }
}
