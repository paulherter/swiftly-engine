//! Seerr parity for the watchlist: a title of the outside catalogue that lands on a user's watchlist
//! becomes a request when the user has the auto-request right (and has not opted out), plus the
//! admin switches for what a request for a show may hold. Rights and limits stay here.

use std::sync::Arc;

use engine_domain::requests::{RequestKind, RequestOptions, WatchTitle, WatchlistRepo};
use engine_domain::{EngineError, Id, Result};
use serde::Serialize;

use super::wish::{QUOTA_EXCEEDED, TITLE_BLOCKED};
use super::{Actor, NewRequest, Request, RequestRef, Requests};

const OPTIONS_KEY: &str = "requests.options";
/// Most outside titles one user may keep on the watchlist.
pub const WATCHLIST_MAX: usize = 500;

/// What happened to the request a watchlist add may make.
#[derive(Debug, Clone)]
pub enum AutoOutcome {
    /// No auto-request: no right, or the user switched it off.
    Off,
    /// A request was made (or the title was requested before; this is that request).
    Requested(Box<Request>),
    /// The title is on the blocklist.
    Blocked,
    /// The request limit stopped it; the text says until when.
    Limit(String),
    /// Too many calls in a short time or TMDB held back; trying again later works.
    Busy,
    /// TMDB or the server failed; the title stays on the watchlist.
    Failed,
}

/// The answer of a watchlist add.
#[derive(Debug, Clone)]
pub struct WatchAdded {
    pub title: WatchTitle,
    /// `false` when the title was on the list already.
    pub added: bool,
    pub auto: AutoOutcome,
}

/// One row of the watchlist's outside part, with where the title stands now.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchView {
    pub kind: RequestKind,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub added_at: i64,
    /// The title is in the library now (open it there).
    pub item_id: Option<String>,
    pub request: Option<RequestRef>,
}

impl WatchView {
    /// For somebody who may not open what the library has of it.
    pub fn not_here(&mut self) {
        self.item_id = None;
        self.request = self.request.take().filter(super::open_or_own);
    }
}

/// The user's own switch for auto-requests.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRequestView {
    /// The user has the right at all (else the switch has no meaning).
    pub available: bool,
    pub enabled: bool,
}

impl Requests {
    /// Gives the service its watchlist storage (without it the watchlist calls are `NotFound`).
    #[must_use]
    pub fn with_watchlist(mut self, repo: Arc<dyn WatchlistRepo>) -> Self {
        self.watchlist = Some(repo);
        self
    }

    fn watch_repo(&self) -> Result<&Arc<dyn WatchlistRepo>> {
        self.watchlist.as_ref().ok_or(EngineError::NotFound)
    }

    // ---- what a show request may hold ----

    pub fn request_options(&self) -> Result<RequestOptions> {
        Ok(self
            .c
            .settings
            .get(OPTIONS_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    pub fn request_options_view(&self, a: &Actor) -> Result<RequestOptions> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.request_options()
    }

    pub fn set_request_options(&self, a: &Actor, v: RequestOptions) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let v = serde_json::to_value(v).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(OPTIONS_KEY, v, self.now())
    }

    /// Season 0 (specials) is refused while the admin switched specials off.
    pub(super) fn check_specials(&self, seasons: impl IntoIterator<Item = u32>) -> Result<()> {
        let opts = self.request_options()?;
        if seasons.into_iter().any(|s| !opts.allows_season(s)) {
            return Err(EngineError::invalid(
                "seasons",
                "specials are not requested here",
            ));
        }
        Ok(())
    }

    // ---- the user's own switch ----

    fn auto_off_key(user: Id) -> String {
        format!("requests.auto_off.{user}")
    }

    fn auto_on(&self, user: Id) -> Result<bool> {
        Ok(!self
            .c
            .settings
            .get(&Self::auto_off_key(user))?
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }

    pub fn auto_request_view(&self, a: &Actor) -> Result<AutoRequestView> {
        let r = self.rights(a)?;
        Ok(AutoRequestView {
            available: r.auto_requests(RequestKind::Movie) || r.auto_requests(RequestKind::Tv),
            enabled: self.auto_on(a.id)?,
        })
    }

    pub fn set_auto_request(&self, a: &Actor, enabled: bool) -> Result<AutoRequestView> {
        if !self.auto_request_view(a)?.available {
            return Err(EngineError::Forbidden);
        }
        self.c.settings.set(
            &Self::auto_off_key(a.id),
            serde_json::Value::Bool(!enabled),
            self.now(),
        )?;
        self.auto_request_view(a)
    }

    // ---- the watchlist ----

    /// Puts a title that is not in the library on the user's watchlist. With the auto-request
    /// right (and the switch on) a request is made at once: the normal limits, blocklist and
    /// auto-approve rules apply. A refused request leaves the title on the list.
    pub async fn watchlist_add(
        &self,
        a: &Actor,
        kind: RequestKind,
        tmdb_id: i64,
    ) -> Result<WatchAdded> {
        let repo = Arc::clone(self.watch_repo()?);
        self.throttle_ask(a)?;
        let d = self.title(kind, tmdb_id).await?;
        if self.mark(a, d.card.clone())?.in_library {
            return Err(EngineError::invalid("title", "already in the library"));
        }
        let have = repo.get(a.id, kind, tmdb_id)?;
        let entry = match have {
            Some(w) => w,
            None => {
                if repo.list(a.id)?.len() >= WATCHLIST_MAX {
                    return Err(EngineError::invalid("watchlist", "too many titles"));
                }
                let w = WatchTitle {
                    user_id: a.id,
                    kind,
                    tmdb_id,
                    title: d.card.title.clone(),
                    year: d.card.year,
                    poster: d.card.poster.clone(),
                    created_at: self.now(),
                    request_id: None,
                };
                repo.add(&w)?;
                return self.auto_request(a, w, &d, true).await;
            }
        };
        // Already there: a title the watchlist has not made a request for yet gets another try
        // (a limit may be over by now).
        if entry.request_id.is_some() {
            return Ok(WatchAdded {
                title: entry,
                added: false,
                auto: AutoOutcome::Off,
            });
        }
        self.auto_request(a, entry, &d, false).await
    }

    async fn auto_request(
        &self,
        a: &Actor,
        entry: WatchTitle,
        d: &engine_domain::requests::TitleDetail,
        added: bool,
    ) -> Result<WatchAdded> {
        let kind = entry.kind;
        let rights = self.rights(a)?;
        let off = |entry: WatchTitle| WatchAdded {
            title: entry,
            added,
            auto: AutoOutcome::Off,
        };
        if !rights.auto_requests(kind) || !self.auto_on(a.id)? {
            return Ok(off(entry));
        }
        // Every season of a show except the specials; the switches shape the rest.
        let seasons = (kind == RequestKind::Tv).then(|| {
            d.seasons
                .iter()
                .map(|s| s.number)
                .filter(|n| *n > 0)
                .collect::<Vec<u32>>()
        });
        if seasons.as_ref().is_some_and(Vec::is_empty) {
            return Ok(off(entry));
        }
        let n = NewRequest {
            from_watchlist: true,
            ..NewRequest::default()
        };
        let auto = match self.request_title(a, kind, entry.tmdb_id, seasons, n).await {
            Ok(r) => AutoOutcome::Requested(Box::new(r)),
            Err(EngineError::Refused { code, .. }) if code == TITLE_BLOCKED => AutoOutcome::Blocked,
            Err(EngineError::Refused { code, message, .. }) if code == QUOTA_EXCEEDED => {
                AutoOutcome::Limit(message)
            }
            Err(EngineError::Busy { .. }) => AutoOutcome::Busy,
            Err(e) => {
                tracing::warn!(error = %e, "auto-request from the watchlist failed");
                AutoOutcome::Failed
            }
        };
        let title = match &auto {
            AutoOutcome::Requested(_) => self
                .watch_repo()?
                .get(a.id, kind, entry.tmdb_id)?
                .unwrap_or(entry),
            _ => entry,
        };
        Ok(WatchAdded { title, added, auto })
    }

    pub fn watchlist_remove(&self, a: &Actor, kind: RequestKind, tmdb_id: i64) -> Result<()> {
        if self.watch_repo()?.remove(a.id, kind, tmdb_id)? {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }

    /// The outside titles of the user's watchlist, newest first.
    pub fn watchlist(&self, a: &Actor) -> Result<Vec<WatchView>> {
        let mut out = Vec::new();
        for w in self.watch_repo()?.list(a.id)? {
            let item = self.c.avail.library_item(w.kind, w.tmdb_id)?;
            let request = self
                .active(w.kind, w.tmdb_id, false)?
                .into_iter()
                .next()
                .map(|r| RequestRef {
                    id: (r.user_id == a.id).then(|| r.id.to_string()),
                    state: r.state,
                    own: r.user_id == a.id,
                });
            out.push(WatchView {
                kind: w.kind,
                tmdb_id: w.tmdb_id,
                title: w.title,
                year: w.year,
                poster: w.poster,
                added_at: w.created_at,
                item_id: item.map(|i| i.to_string()),
                request,
            });
        }
        Ok(out)
    }

    /// Did the watchlist make this request? (The notice says so.)
    pub fn made_by_watchlist(&self, request: Id) -> bool {
        self.watchlist
            .as_ref()
            .is_some_and(|w| w.made_request(request).unwrap_or(false))
    }
}
