//! What must be known of a sent request before any file of it is deleted, one settings row per request (`requests.sent.<id>`).
//! Rows of older versions lack most of it; nothing is deleted by them.

use engine_domain::requests::{ArrService, Request};
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use super::Requests;
use super::file_delete::{Part, parts_of, title_id};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Sent {
    /// The address of the service when it gave `arr_id`: another Radarr may use the same number for the same title.
    pub url: String,
    /// When the title was added there, in the words of the service: after a new setup the same number comes with another time.
    pub added: Option<String>,
    /// The episodes it had files of when it took the request (a film: `(0, 0)`). They did not come through it.
    pub parts: Option<Vec<Part>>,
    /// The newest row of its history before the request was sent.
    pub history: Option<i64>,
    /// Its own service brought it in the picture of the other version (`held.rs`): any picture is what was asked for.
    pub any_picture: bool,
    /// What the service was looking for before this request was sent to it for the first time (a film: 0). `None`: not known.
    pub wanted: Option<Vec<u32>>,
    /// The service it was sent to, also when that never answered.
    pub service: Option<Id>,
}

fn key(id: Id) -> String {
    format!("requests.sent.{id}")
}

impl Requests {
    pub(super) fn sent(&self, id: Id) -> Result<Option<Sent>> {
        let row = self.c.settings.get(&key(id))?;
        row.map(|v| serde_json::from_value(v).map_err(|e| EngineError::Io(e.to_string())))
            .transpose()
    }

    pub(super) fn save_sent(&self, id: Id, sent: &Sent) -> Result<()> {
        let v = serde_json::to_value(sent).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(&key(id), v, self.now())
    }

    pub(super) fn forget_sent(&self, id: Id) -> Result<()> {
        self.c.settings.remove(&key(id))
    }

    /// Right before the send: where the history of the service ends. `None`: it does not say, and no file will ever count as ours.
    pub(super) async fn history_end(&self, svc: &ArrService, key: &str) -> Option<i64> {
        self.client(svc, key).ok()?.history_end().await.ok()
    }

    /// Right before the send, once for each service: what it is looking for anyway goes on when the request is taken back.
    pub(super) async fn note_before(&self, r: &Request, svc: &ArrService, key: &str) -> Result<()> {
        let id = r.id;
        let old = self.blocking(move |s| s.sent(id)).await?;
        let known = |s: &Sent| s.wanted.is_some() && s.service == Some(svc.id) && s.url == svc.url;
        if old.as_ref().is_some_and(known) {
            return Ok(());
        }
        let Ok(api) = self.client(svc, key) else {
            return Ok(());
        };
        let Some(wanted) = self.wanted_before(r, api.as_ref()).await else {
            return Ok(());
        };
        let sent = Sent {
            url: svc.url.clone(),
            wanted: Some(wanted),
            service: Some(svc.id),
            ..old.unwrap_or_default()
        };
        self.blocking(move |s| s.save_sent(id, &sent)).await
    }

    /// `svc` has just taken the request; `history` ended there before.
    pub(super) async fn note_sent(
        &self,
        r: &Request,
        svc: &ArrService,
        key: &str,
        history: Option<i64>,
    ) -> Result<()> {
        let id = r.id;
        let here = match (self.client(svc, key), r.arr_id, title_id(r)) {
            (Ok(api), Some(number), Some(title)) => {
                let here = api.holding(number, title).await.ok();
                here.filter(|h| h.number == Some(number) && h.title == Some(title))
                    .map(|h| (parts_of(&h, number, r.kind), h.added))
            }
            _ => None,
        };
        let (parts, added) = here.unwrap_or_default();
        let wanted = self.blocking(move |s| s.sent(id)).await?;
        let wanted = wanted
            .filter(|s| s.service == Some(svc.id) && s.url == svc.url)
            .and_then(|s| s.wanted);
        let sent = Sent {
            service: Some(svc.id),
            wanted,
            url: svc.url.clone(),
            added,
            parts,
            history,
            any_picture: false,
        };
        self.blocking(move |s| s.save_sent(id, &sent)).await
    }
}
