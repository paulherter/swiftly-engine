//! SABnzbd client for Usenet music requests. SABnzbd's API is one endpoint (`/api?mode=...`)
//! and it takes the key as the query parameter `apikey=` (there is no header). So the key is
//! never part of the base address (`parse_base_url` refuses a query there): this client adds
//! it to every call at the last moment, and the finished request address is never logged or
//! printed. `Debug` of the client shows the host only.

use serde_json::Value;
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::arr::{ArrError, Fut};
use crate::net::{ArrTransport, parse_base_url};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SabStatus {
    pub version: String,
}

/// A download that is still running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueSlot {
    pub nzo_id: String,
    pub name: String,
    /// Downloading, Queued, Paused, ...
    pub status: String,
    pub percent: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Failed(String),
    /// Still being repaired, unpacked or verified.
    Working,
}

/// A download that has left the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySlot {
    pub nzo_id: String,
    pub name: String,
    pub outcome: Outcome,
    /// The finished folder as SABnzbd sees it.
    pub storage: String,
}

pub trait SabApi: Send + Sync {
    fn status(&self) -> Fut<'_, SabStatus>;
    /// Hands SABnzbd the address of an NZB; answers the job id.
    fn add_url(&self, url: &str, name: &str, category: &str) -> Fut<'_, String>;
    fn queue(&self) -> Fut<'_, Vec<QueueSlot>>;
    fn history(&self) -> Fut<'_, Vec<HistorySlot>>;
    /// Queue and history entries whose name holds `mark`, however far down the lists.
    fn find(&self, mark: &str) -> Fut<'_, (Vec<QueueSlot>, Vec<HistorySlot>)> {
        let mark = mark.to_owned();
        Box::pin(async move {
            let (mut q, mut h) = (self.queue().await?, self.history().await?);
            q.retain(|x| x.name.contains(&mark));
            h.retain(|x| x.name.contains(&mark));
            Ok((q, h))
        })
    }
    /// Removes the job from the queue (with what it loaded so far) and its entry from the
    /// history (no files); a job that is gone is fine.
    fn remove(&self, nzo_id: &str) -> Fut<'_, ()>;
    /// Stops the job while it still loads, with what it loaded so far. A finished or unknown one
    /// is left alone.
    fn cancel(&self, nzo_id: &str) -> Fut<'_, ()> {
        self.remove(nzo_id)
    }
}

pub trait SabConnector: Send + Sync {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn SabApi>, ArrError>;
}

pub struct HttpSabConnector;

impl SabConnector for HttpSabConnector {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn SabApi>, ArrError> {
        let base = parse_base_url(url).map_err(ArrError::Invalid)?;
        let t = ArrTransport::new(&base).map_err(|_| ArrError::Network("no HTTP client".into()))?;
        Ok(Box::new(SabClient::new(t, base, key)))
    }
}

pub struct SabClient<T> {
    t: T,
    base: Url,
    key: String,
}

/// Never prints the key.
impl<T> std::fmt::Debug for SabClient<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SabClient")
            .field("host", &self.base.host_str())
            .finish_non_exhaustive()
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// `queue.slots` of `mode=queue`.
pub fn parse_queue(v: &Value) -> Result<Vec<QueueSlot>, ArrError> {
    let slots = v
        .get("queue")
        .and_then(|q| q.get("slots"))
        .and_then(Value::as_array)
        .ok_or(ArrError::Parse)?;
    // While the whole queue is paused its jobs still say `Downloading` or `Queued`.
    let paused = v["queue"]["paused"].as_bool() == Some(true);
    Ok(slots
        .iter()
        .filter_map(|x| {
            let id = s(x, "nzo_id");
            (!id.is_empty()).then(|| QueueSlot {
                nzo_id: id,
                name: s(x, "filename"),
                status: if paused {
                    "Paused".into()
                } else {
                    s(x, "status")
                },
                // SABnzbd sends the percentage as text.
                percent: x
                    .get("percentage")
                    .and_then(|p| p.as_str().and_then(|t| t.parse().ok()).or(p.as_u64()))
                    .map_or(0, |p: u64| u32::try_from(p.min(100)).unwrap_or(100)),
            })
        })
        .collect())
}

/// `history.slots` of `mode=history`.
pub fn parse_history(v: &Value) -> Result<Vec<HistorySlot>, ArrError> {
    let slots = v
        .get("history")
        .and_then(|q| q.get("slots"))
        .and_then(Value::as_array)
        .ok_or(ArrError::Parse)?;
    Ok(slots
        .iter()
        .filter_map(|x| {
            let id = s(x, "nzo_id");
            if id.is_empty() {
                return None;
            }
            let outcome = match s(x, "status").to_ascii_lowercase().as_str() {
                "completed" => Outcome::Completed,
                "failed" => {
                    let why = s(x, "fail_message");
                    Outcome::Failed(if why.is_empty() {
                        "SABnzbd marked the download as failed".into()
                    } else {
                        why.chars().take(200).collect()
                    })
                }
                _ => Outcome::Working,
            };
            Some(HistorySlot {
                nzo_id: id,
                name: s(x, "name"),
                outcome,
                storage: s(x, "storage"),
            })
        })
        .collect())
}

fn refusal(v: &Value) -> ArrError {
    let why = s(v, "error");
    if why.to_ascii_lowercase().contains("api key") {
        ArrError::Unauthorized
    } else {
        ArrError::Http(400, why.chars().take(200).collect())
    }
}

impl<T: HttpTransport> SabClient<T> {
    pub fn new(t: T, base: Url, key: &str) -> Self {
        SabClient {
            t,
            base,
            key: key.to_owned(),
        }
    }

    pub fn transport(&self) -> &T {
        &self.t
    }

    /// The base address plus `/api` and the parameters; the key is appended here, last, and
    /// the result lives only inside [`Self::call`].
    fn url(&self, params: &[(&str, &str)]) -> Url {
        let mut u = self.base.clone();
        let p = format!("{}/api", self.base.path().trim_end_matches('/'));
        u.set_path(&p);
        {
            let mut q = u.query_pairs_mut();
            for (k, v) in params {
                q.append_pair(k, v);
            }
            q.append_pair("output", "json");
            q.append_pair("apikey", &self.key);
        }
        u
    }

    async fn call(&self, params: &[(&str, &str)]) -> Result<Value, ArrError> {
        let v = self.ask(params).await?;
        // SABnzbd answers 200 with `{"status": false, "error": "..."}` for a bad call.
        if v.get("status").and_then(Value::as_bool) == Some(false) {
            return Err(refusal(&v));
        }
        Ok(v)
    }

    async fn ask(&self, params: &[(&str, &str)]) -> Result<Value, ArrError> {
        let mut req = HttpRequest::new(Method::Get, self.url(params));
        req.set_header("Accept", "application/json");
        let resp = self
            .t
            .send(req)
            .await
            .map_err(|e| ArrError::Network(format!("{e:?}").chars().take(120).collect()))?;
        match resp.status {
            200..=299 => serde_json::from_slice(&resp.body).map_err(|_| ArrError::Parse),
            300..=399 => Err(ArrError::Redirected),
            401 | 403 => Err(ArrError::Unauthorized),
            404 => Err(ArrError::NotFound),
            c => Err(ArrError::Http(c, String::new())),
        }
    }

    async fn do_status(&self) -> Result<SabStatus, ArrError> {
        // `version` needs no key, so the key is proven by a call that does.
        self.call(&[("mode", "queue"), ("limit", "1")]).await?;
        let v = self.call(&[("mode", "version")]).await?;
        Ok(SabStatus {
            version: v
                .get("version")
                .and_then(Value::as_str)
                .ok_or(ArrError::NotFound)?
                .to_owned(),
        })
    }

    async fn do_add_url(&self, url: &str, name: &str, cat: &str) -> Result<String, ArrError> {
        let v = self
            .call(&[
                ("mode", "addurl"),
                ("name", url),
                ("nzbname", name),
                ("cat", cat),
            ])
            .await?;
        v.get("nzo_ids")
            .and_then(Value::as_array)
            .and_then(|l| l.first())
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty())
            .map(str::to_owned)
            .ok_or(ArrError::Parse)
    }

    async fn do_cancel(&self, id: &str) -> Result<(), ArrError> {
        let v = self
            .ask(&[
                ("mode", "queue"),
                ("name", "delete"),
                ("value", id),
                ("del_files", "1"),
            ])
            .await?;
        // `status: false` without an error: the job is not in the queue (any more).
        if v.get("status").and_then(Value::as_bool) == Some(false) && !s(&v, "error").is_empty() {
            return Err(refusal(&v));
        }
        Ok(())
    }

    async fn do_remove(&self, id: &str) -> Result<(), ArrError> {
        self.do_cancel(id).await?;
        self.call(&[("mode", "history"), ("name", "delete"), ("value", id)])
            .await?;
        Ok(())
    }

    async fn do_find(&self, mark: &str) -> Result<(Vec<QueueSlot>, Vec<HistorySlot>), ArrError> {
        let list = |mode| [("mode", mode), ("limit", "200"), ("search", mark)];
        // The queue first: a job that finishes in between is seen in the history.
        let mut q = parse_queue(&self.call(&list("queue")).await?)?;
        let mut h = parse_history(&self.call(&list("history")).await?)?;
        q.retain(|x| x.name.contains(mark));
        h.retain(|x| x.name.contains(mark));
        Ok((q, h))
    }
}

impl<T: HttpTransport + 'static> SabApi for SabClient<T> {
    fn status(&self) -> Fut<'_, SabStatus> {
        Box::pin(self.do_status())
    }
    fn add_url(&self, url: &str, name: &str, category: &str) -> Fut<'_, String> {
        let (u, n, c) = (url.to_owned(), name.to_owned(), category.to_owned());
        Box::pin(async move { self.do_add_url(&u, &n, &c).await })
    }
    fn queue(&self) -> Fut<'_, Vec<QueueSlot>> {
        Box::pin(
            async move { parse_queue(&self.call(&[("mode", "queue"), ("limit", "200")]).await?) },
        )
    }
    fn history(&self) -> Fut<'_, Vec<HistorySlot>> {
        Box::pin(async move {
            parse_history(&self.call(&[("mode", "history"), ("limit", "200")]).await?)
        })
    }
    fn find(&self, mark: &str) -> Fut<'_, (Vec<QueueSlot>, Vec<HistorySlot>)> {
        let mark = mark.to_owned();
        Box::pin(async move { self.do_find(&mark).await })
    }
    fn remove(&self, nzo_id: &str) -> Fut<'_, ()> {
        let id = nzo_id.to_owned();
        Box::pin(async move { self.do_remove(&id).await })
    }
    fn cancel(&self, nzo_id: &str) -> Fut<'_, ()> {
        let id = nzo_id.to_owned();
        Box::pin(async move { self.do_cancel(&id).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swiftly_net::MockTransport;

    const KEY: &str = "sab-secret-key-0123456789";

    #[test]
    fn debug_of_the_client_prints_no_key() {
        let base = Url::parse("http://192.168.1.5:8080/sabnzbd").unwrap();
        let c = SabClient::new(MockTransport::new(), base, KEY);
        let shown = format!("{c:?}");
        assert!(!shown.contains(KEY), "{shown}");
        assert!(!shown.contains("apikey"), "{shown}");
        let p = crate::prowlarr::ProwlarrClient::new(
            MockTransport::new(),
            Url::parse("http://192.168.1.5:9696").unwrap(),
            KEY,
        );
        assert!(!format!("{p:?}").contains(KEY));
    }

    #[test]
    fn the_key_is_added_per_call_never_to_the_base() {
        let base = parse_base_url("http://192.168.1.5:8080/sabnzbd/").unwrap();
        assert!(base.query().is_none());
        assert!(!base.as_str().contains(KEY));
        let c = SabClient::new(MockTransport::new(), base, KEY);
        let u = c.url(&[("mode", "queue")]);
        assert_eq!(u.path(), "/sabnzbd/api");
        assert!(u.query().unwrap().ends_with(&format!("apikey={KEY}")));
    }
}
