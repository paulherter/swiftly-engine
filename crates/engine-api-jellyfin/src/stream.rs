//! `GET /Videos/{id}/stream[.ext]`: Direct Play with Range. The bytes come from the path that
//! `engine-core` resolved from the file row; nothing from the request is joined into a path.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_core::StreamOutcome;
use engine_domain::Id;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::ci::{PId, Word};
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, blocking};

pub async fn stream_plain(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    serve(st, id, m, a, h, false).await
}

pub async fn stream_ext(
    State(st): State<AppState>,
    Path((PId(id), _ext)): Path<(PId, Word)>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    serve(st, id, m, a, h, false).await
}

/// `GET /Items/{id}/Download`: the same file response as the static stream, as an attachment,
/// only for users with the download permission.
pub async fn download(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    if !a.session.user.policy.enable_content_downloading {
        return Err(ApiError(engine_domain::EngineError::Forbidden));
    }
    serve(st, id, m, a, h, true).await
}

/// `GET /Items/{id}/File`: the original file inline (Jellyfin: any signed-in user who may see the
/// item, no download permission). Finamp plays tracks through it.
pub async fn file(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    serve(st, id, m, a, h, false).await
}

/// Direct play of a track (`Audio/{id}/universal` when the file already fits the client).
pub(crate) async fn serve_audio(
    st: AppState,
    id: Id,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    serve(st, id, m, a, h, false).await
}

fn hv(s: &str) -> HeaderValue {
    HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn serve(
    st: AppState,
    item: Id,
    method: Method,
    a: Authed,
    h: HeaderMap,
    download: bool,
) -> Result<Response, ApiError> {
    // Clients that never read PlaybackInfo (and Jellyfin itself for a single-version item) name the
    // item as its media source: that is the item's own file.
    let source = a.query.id("mediasourceid")?.filter(|s| *s != item);
    let range = h
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let inm = h
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let if_range = h
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if !download {
        st.core.note_stream_activity();
    }
    // A cue sheet track is a slice of its album file: the slice is what a download, `File` or a
    // static stream answers, never the whole album file.
    let cue = {
        let session = a.session.clone();
        blocking(&st.core, move |c| c.cue_cut(&session, item, source)).await?
    };
    if let Some((_, cut)) = cue {
        let session = a.session.clone();
        let plan = blocking(&st.core, move |c| {
            c.stream(&session, item, source, None, None)
        })
        .await?;
        let mut res = crate::music::cut_response(&st.core, &a.session, plan, &cut).await?;
        if download {
            let title = cut
                .tags
                .iter()
                .find(|(k, _)| k == "title")
                .map_or("track", |(_, v)| v.as_str());
            res.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                hv(&disposition(&format!("{title}.flac"))),
            );
        }
        return Ok(res);
    }
    let session = a.session.clone();
    let range_log = range.clone();
    let plan = blocking(&st.core, move |c| {
        let plan = c.stream(&session, item, source, range.as_deref(), inm.as_deref())?;
        if !download {
            c.note_original_taken(&session, item);
        }
        Ok(plan)
    })
    .await?;
    let opts = Opts { if_range, download };
    let res = respond_with(plan, &opts).await.map_err(ApiError)?;
    tracing::debug!(
        %method,
        range = range_log.as_deref().unwrap_or("-"),
        status = res.status().as_u16(),
        content_range = res.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).unwrap_or("-"),
        content_length = res.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).unwrap_or("-"),
        download,
        "stream"
    );
    Ok(res)
}

/// Per-request options of a file response.
#[derive(Debug, Default)]
pub struct Opts {
    /// `If-Range` of the request: a Range only counts when it names this file version.
    pub if_range: Option<String>,
    /// Send as an attachment (`Content-Disposition`).
    pub download: bool,
}

/// `Last-Modified` in IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`), whole seconds.
fn http_date(mtime_ns: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = mtime_ns.max(0) / 1_000_000_000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[(month - 1) as usize],
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A `Content-Disposition: attachment` value with an ASCII fallback and the UTF-8 name.
fn disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%' | ';') || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            enc.push(char::from(b));
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// `body`, and `held` is let go with it.
fn with<T: Send + 'static>(body: Body, held: T) -> Body {
    use futures_util::StreamExt;
    Body::from_stream(body.into_data_stream().map(move |piece| {
        let _ = &held;
        piece
    }))
}

/// `body` until `slot` says that the right to it is gone; then it breaks off with an error, so no
/// client takes the piece it got for the whole file.
pub fn while_allowed(body: Body, slot: Option<engine_hub::StreamSlot>) -> Body {
    use futures_util::StreamExt;
    let Some(slot) = slot else {
        return body;
    };
    let ended = Box::pin(slot.ended());
    let state = Some((body.into_data_stream(), ended, slot));
    Body::from_stream(futures_util::stream::unfold(state, |state| async move {
        let (mut data, mut ended, slot) = state?;
        tokio::select! {
            biased;
            () = &mut ended => {
                Some((Err(axum::Error::new(std::io::Error::other("no longer allowed"))), None))
            }
            piece = data.next() => Some((piece?, Some((data, ended, slot)))),
        }
    }))
}

/// Builds the answer of a planned stream: 200, 206 with `Content-Range`, 304 or 416. Shared with
/// the signed play URL of the Swiftly API.
pub async fn respond(
    plan: engine_core::StreamPlan,
) -> Result<Response, engine_domain::EngineError> {
    respond_with(plan, &Opts::default()).await
}

pub async fn respond_with(
    mut plan: engine_core::StreamPlan,
    opts: &Opts,
) -> Result<Response, engine_domain::EngineError> {
    let last_modified = http_date(plan.mtime_ns);
    // RFC 9110 13.1.5: a stale If-Range turns a partial request into the whole file.
    if let Some(v) = opts.if_range.as_deref()
        && matches!(
            plan.outcome,
            StreamOutcome::Partial { .. } | StreamOutcome::Unsatisfiable
        )
        && v.trim() != plan.etag
        && v.trim() != last_modified
    {
        plan.outcome = StreamOutcome::Full;
    }
    let mut res = Response::new(Body::empty());
    let hdrs = res.headers_mut();
    hdrs.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    hdrs.insert(header::ETAG, hv(&plan.etag));
    hdrs.insert(header::LAST_MODIFIED, hv(&last_modified));
    match plan.outcome {
        StreamOutcome::NotModified => {
            *res.status_mut() = StatusCode::NOT_MODIFIED;
            Ok(res)
        }
        StreamOutcome::Unsatisfiable => {
            *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            res.headers_mut()
                .insert(header::CONTENT_RANGE, hv(&format!("bytes */{}", plan.size)));
            Ok(res)
        }
        StreamOutcome::Full | StreamOutcome::Partial { .. } => {
            let (start, end, status) = match plan.outcome {
                StreamOutcome::Partial { start, end } => (start, end, StatusCode::PARTIAL_CONTENT),
                _ => (0, plan.size.saturating_sub(1), StatusCode::OK),
            };
            let len = if plan.size == 0 { 0 } else { end - start + 1 };
            let mut file = tokio::fs::File::from_std(plan.file);
            if start > 0 {
                file.seek(std::io::SeekFrom::Start(start))
                    .await
                    .map_err(|_| engine_domain::EngineError::NotFound)?;
            }
            let body = Body::from_stream(ReaderStream::with_capacity(file.take(len), 64 * 1024));
            if let Some(u) = plan.in_use.as_ref().filter(|_| opts.download) {
                u.to_keep();
            }
            let body = with(while_allowed(body, plan.slot), plan.in_use);
            let mut res = Response::new(body);
            *res.status_mut() = status;
            let hdrs = res.headers_mut();
            hdrs.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            hdrs.insert(header::ETAG, hv(&plan.etag));
            hdrs.insert(header::LAST_MODIFIED, hv(&last_modified));
            if opts.download {
                hdrs.insert(header::CONTENT_DISPOSITION, hv(&disposition(&plan.name)));
            }
            hdrs.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(plan.content_type),
            );
            hdrs.insert(header::CONTENT_LENGTH, hv(&len.to_string()));
            if status == StatusCode::PARTIAL_CONTENT {
                hdrs.insert(
                    header::CONTENT_RANGE,
                    hv(&format!("bytes {start}-{end}/{}", plan.size)),
                );
            }
            Ok(res.into_response())
        }
    }
}

/// The body of a bandwidth test: `size` bytes of noise in 64 KB pieces. When the last piece has
/// left, the time since the first one becomes the person's measured speed (a test the client
/// abandons records nothing).
pub fn bitrate_test_body(core: engine_core::Core, user: Id, size: u64) -> Body {
    const PIECE: usize = 64 * 1024;
    // One block of noise for the whole run: random enough not to compress, cheap to send.
    let mut block = vec![0u8; PIECE];
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x9E37_79B9, |d| d.as_nanos() as u64)
        | 1;
    for b in &mut block {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = (x >> 24) as u8;
    }
    let block = axum::body::Bytes::from(block);
    let state = (core, block, size, None::<std::time::Instant>);
    Body::from_stream(futures_util::stream::unfold(
        state,
        move |(core, block, left, started)| async move {
            if left == 0 {
                if let Some(t0) = started {
                    let micros = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
                    core.bandwidth_record(user, size, micros);
                }
                return None;
            }
            let started = started.or_else(|| Some(std::time::Instant::now()));
            let n = left.min(PIECE as u64);
            let piece = block.slice(..usize::try_from(n).unwrap_or(PIECE));
            Some((
                Ok::<_, std::convert::Infallible>(piece),
                (core, block, left - n, started),
            ))
        },
    ))
}
