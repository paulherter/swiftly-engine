//! Imports that take longer than one answer. Two callers that ask for the same share one job, each with a ticket of
//! their own. A look at the old server ends when the last of them has left; a run that writes always goes on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::Extension;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use engine_core::Core;
use engine_domain::{EngineError, Id};
use serde_json::Value;
use tokio::sync::watch;

use crate::error::ApiError;
use crate::extract::{Authed, V1Path};
use crate::{V1State, blocking};

/// How long a caller that said `background` waits for one answer. Browsers and reverse proxies give up on a silent
/// answer after about a minute, and each answer brings where the work is.
#[derive(Clone, Copy)]
pub struct Patience(pub Duration);

impl Default for Patience {
    fn default() -> Self {
        Patience(Duration::from_secs(1))
    }
}

/// When a caller counts as gone.
#[derive(Clone, Copy)]
pub struct Leaving {
    /// Nothing was heard any more. Browsers let a page in the background ask only once a minute.
    pub silent: Duration,
    /// The page said that it closes. A reload says so too, and asks for the same right after.
    pub closed: Duration,
}

impl Default for Leaving {
    fn default() -> Self {
        Leaving {
            silent: Duration::from_secs(150),
            closed: Duration::from_secs(3),
        }
    }
}

/// Work that says where it is and can be ended.
pub trait Running: Send + Sync {
    /// `{step, done, total}`; `None` until it has begun.
    fn at(&self) -> Option<Value>;
    fn cancel(&self);
}

#[derive(Default)]
struct Watched {
    work: Option<Arc<dyn Running>>,
    ended: bool,
}

/// The line between a job and what it runs: the work ties itself on with [`Watch::follow`]. Clones are the same line.
#[derive(Clone, Default)]
pub struct Watch(Arc<Mutex<Watched>>);

impl Watch {
    fn lock(&self) -> MutexGuard<'_, Watched> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn follow(&self, work: Arc<dyn Running>) {
        let mut w = self.lock();
        if w.ended {
            work.cancel();
        }
        w.work = Some(work);
    }

    fn at(&self) -> Option<Value> {
        self.lock().work.as_ref()?.at()
    }

    fn end(&self) {
        let mut w = self.lock();
        w.ended = true;
        if let Some(work) = &w.work {
            work.cancel();
        }
    }
}

/// How long the result of a finished job can still be fetched.
const KEPT: Duration = Duration::from_secs(600);

type Done = Option<(Instant, engine_domain::Result<Value>)>;

struct Job {
    /// What was asked, with the key of the old server; a fingerprint, so the key itself is not kept.
    asked: blake3::Hash,
    watch: Watch,
    ended: bool,
    done: watch::Receiver<Done>,
    /// Ticket -> until when its holder counts as there.
    tickets: HashMap<Id, Instant>,
}

impl Job {
    fn runs(&self) -> bool {
        self.done.borrow().is_none()
    }
}

type Jobs = Vec<Job>;

fn jobs() -> MutexGuard<'static, Jobs> {
    static JOBS: OnceLock<Mutex<Jobs>> = OnceLock::new();
    JOBS.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// What to run, and for whom.
pub(crate) struct Order {
    /// For the log.
    pub what: &'static str,
    /// Everything that was asked, as text.
    pub asked: String,
    /// Changes nothing, so it may end half way.
    pub only_looks: bool,
    pub background: bool,
    pub patience: Option<Extension<Patience>>,
    pub leaving: Option<Extension<Leaving>>,
}

/// The reason goes to the log too: whoever helps from afar sees only that. The readers never put a key, a token or an
/// address with a sign-in into an error.
fn told(what: &str, e: &EngineError) {
    tracing::warn!(error = %e, "{what} failed");
}

/// Runs `f` off the async threads and answers with its report. With `background` the answer never takes longer than
/// `patience`: the work goes on as a job, and who asks for the same meanwhile joins it.
pub(crate) async fn answer<F>(
    st: &V1State,
    order: Order,
    watch: Watch,
    f: F,
) -> Result<Response, ApiError>
where
    F: FnOnce(&Core) -> engine_domain::Result<Value> + Send + 'static,
{
    let what = order.what;
    if !order.background {
        let out = blocking(&st.core, f).await;
        return Ok(Json(out.inspect_err(|e| told(what, &e.0))?).into_response());
    }
    let leaving = order.leaving.map(|Extension(l)| l).unwrap_or_default();
    let asked = blake3::hash(format!("{what} {} {}", order.only_looks, order.asked).as_bytes());
    let ticket = engine_auth::fresh_id();
    let until = Instant::now() + leaving.silent;
    let (tx, rx) = watch::channel::<Done>(None);
    let joined = {
        let mut all = jobs();
        all.retain(|j| {
            j.done
                .borrow()
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() < KEPT)
        });
        let same = all
            .iter_mut()
            .find(|j| j.asked == asked && !j.ended && j.runs());
        if let Some(j) = same {
            j.tickets.insert(ticket, until);
            true
        } else {
            all.push(Job {
                asked,
                watch,
                ended: false,
                done: rx.clone(),
                tickets: HashMap::from([(ticket, until)]),
            });
            false
        }
    };
    if joined {
        return waited(ticket, order.patience).await;
    }
    if order.only_looks {
        tokio::spawn(end_when_left(ticket, rx, leaving.closed / 3));
    }
    let core = st.core.clone();
    tokio::spawn(async move {
        let out = blocking(&core, f).await.map_err(|e| e.0);
        match &out {
            Err(EngineError::Invalid { field, .. }) if *field == "cancelled" => {
                tracing::info!("{what} ended: nobody waits for it any more")
            }
            Err(e) => told(what, e),
            Ok(_) => {}
        }
        let _ = tx.send(Some((Instant::now(), out)));
    });
    waited(ticket, order.patience).await
}

/// Ends the job of `ticket` once nobody is there for it any more.
async fn end_when_left(ticket: Id, mut done: watch::Receiver<Done>, every: Duration) {
    while tokio::time::timeout(every, done.wait_for(Option::is_some))
        .await
        .is_err()
    {
        let now = Instant::now();
        let mut all = jobs();
        let Some(j) = all.iter_mut().find(|j| j.tickets.contains_key(&ticket)) else {
            return;
        };
        if j.tickets.values().all(|until| *until < now) {
            j.ended = true;
            j.watch.end();
            return;
        }
    }
}

/// The report, or `202 {job, progress?}` when it is not there after `patience`.
async fn waited(ticket: Id, patience: Option<Extension<Patience>>) -> Result<Response, ApiError> {
    let Patience(limit) = patience.map(|Extension(p)| p).unwrap_or_default();
    let (mut rx, watch) = jobs()
        .iter()
        .find(|j| j.tickets.contains_key(&ticket))
        .map(|j| (j.done.clone(), j.watch.clone()))
        .ok_or(ApiError(EngineError::NotFound))?;
    let out = match tokio::time::timeout(limit, rx.wait_for(Option::is_some)).await {
        Err(_) => {
            let mut body = serde_json::json!({ "job": ticket });
            if let Some(at) = watch.at() {
                body["progress"] = at;
            }
            return Ok((StatusCode::ACCEPTED, Json(body)).into_response());
        }
        Ok(Ok(done)) => done.as_ref().map(|(_, out)| out.clone()),
        Ok(Err(_)) => None,
    };
    let out = out.unwrap_or_else(|| Err(EngineError::Io("the job stopped unexpectedly".into())));
    Ok(Json(out.map_err(ApiError)?).into_response())
}

/// Says until when the holder of `ticket` counts as there.
fn stays(ticket: Id, until: Duration) -> Result<(), ApiError> {
    let mut all = jobs();
    let t = all.iter_mut().find_map(|j| j.tickets.get_mut(&ticket));
    *t.ok_or(ApiError(EngineError::NotFound))? = Instant::now() + until;
    Ok(())
}

/// `GET /admin/import/jobs/{id}`: the answer of the call that started it, or `202 {job, progress?}` again while it still runs.
pub async fn job(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    patience: Option<Extension<Patience>>,
    leaving: Option<Extension<Leaving>>,
    V1Path(id): V1Path<Id>,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    stays(id, leaving.map(|Extension(l)| l).unwrap_or_default().silent)?;
    waited(id, patience).await
}

/// `DELETE /admin/import/jobs/{id}`: whoever has this number waits no longer.
pub async fn leave(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    leaving: Option<Extension<Leaving>>,
    V1Path(id): V1Path<Id>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    stays(id, leaving.map(|Extension(l)| l).unwrap_or_default().closed)?;
    Ok(StatusCode::NO_CONTENT)
}
