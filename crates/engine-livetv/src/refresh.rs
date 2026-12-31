//! Fetch, parse, diff, write. One call per source; nothing is written when nothing changed.

use std::path::PathBuf;
use std::sync::Arc;

use engine_domain::{EngineError, Id};

use crate::guard::{Source, client, parse_source, path_allowed, same_place};
use crate::ingest::{
    ChannelRow, channel_rows, link_by_name, plan_channels, plan_programs, program_rows,
    same_channels, unknown_channels,
};
use crate::m3u::parse_m3u;
use crate::store::{GuideSource, LiveTvStore};
use crate::xmltv::{decode_bytes, parse_xmltv};

/// Largest playlist or guide file taken (a 7-day guide of 500 channels is about 30 MB).
pub const MAX_PLAYLIST_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_GUIDE_BYTES: usize = 128 * 1024 * 1024;
/// Programmes older than this are dropped, newer than the future limit are not kept.
const KEEP_PAST_MS: i64 = 6 * 3_600_000;
const KEEP_FUTURE_MS: i64 = 15 * 24 * 3_600_000;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub changed: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped: usize,
}

pub async fn fetch(source: &Source, max: usize, roots: &[PathBuf]) -> Result<Vec<u8>, String> {
    match source {
        Source::File(p) => {
            // Up to 128 MB are read: not on the async worker.
            let (p, roots) = (p.clone(), roots.to_vec());
            tokio::task::spawn_blocking(move || {
                let real = path_allowed(&p, &roots)?;
                let len = std::fs::metadata(&real)
                    .map_err(|_| "cannot read the file")?
                    .len();
                if len > max as u64 {
                    return Err("the file is too large".to_owned());
                }
                std::fs::read(&real).map_err(|_| "cannot read the file".to_owned())
            })
            .await
            .map_err(|_| "task failed".to_owned())?
        }
        Source::Url(u) => {
            let c = client(true, Some(std::time::Duration::from_secs(120)))?;
            let mut r = c
                .get(u.clone())
                .send()
                .await
                .map_err(|e| format!("not reachable: {}", e.without_url()))?;
            if !r.status().is_success() {
                return Err(format!("the server answered {}", r.status().as_u16()));
            }
            if r.content_length().is_some_and(|n| n > max as u64) {
                return Err("the answer is too large".into());
            }
            let mut body = Vec::new();
            while let Some(chunk) = r
                .chunk()
                .await
                .map_err(|e| format!("download failed: {}", e.without_url()))?
            {
                if body.len() + chunk.len() > max {
                    return Err("the answer is too large".into());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        }
    }
}

/// A guide may come as `.xml.gz` (gzip magic bytes, whatever the name says). The unpacked size is capped
/// like the plain guide, so a small file cannot grow without limit.
pub fn gunzip_if_needed(bytes: Vec<u8>, max: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    if bytes.len() < 2 || bytes[0] != 0x1f || bytes[1] != 0x8b {
        return Ok(bytes);
    }
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes.as_slice())
        .take(max as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| "the compressed guide is damaged".to_owned())?;
    if out.len() > max {
        return Err("the unpacked guide is too large".into());
    }
    Ok(out)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| "task failed".to_owned())?
        .map_err(|e| e.to_string())
}

/// Re-reads one tuner's playlist. The status (time or error) is stored either way.
pub async fn refresh_tuner(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    roots: &[PathBuf],
    now: i64,
) -> Result<Report, String> {
    let r = tuner_inner(store, id, roots, now).await;
    let s = Arc::clone(store);
    let err = r.as_ref().err().cloned();
    let _ = blocking(move || s.set_tuner_status(id, now, err)).await;
    r
}

async fn tuner_inner(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    roots: &[PathBuf],
    now: i64,
) -> Result<Report, String> {
    let s = Arc::clone(store);
    let t = blocking(move || s.tuner(id))
        .await?
        .ok_or("unknown tuner")?;
    let list = read_playlist(&t.source, roots).await?;
    write_playlist(store, id, list, now).await
}

/// The channels of a playlist that was read; there is at least one.
struct Playlist {
    fresh: Vec<ChannelRow>,
    skipped: usize,
    /// Germany-only or not, by stream address (preset tuners).
    geo: Vec<(String, bool)>,
}

async fn read_playlist(source: &str, roots: &[PathBuf]) -> Result<Playlist, String> {
    let preset = crate::preset::id_of_source(source)
        .map(|id| crate::preset::get(id).ok_or("unknown preset"))
        .transpose()?;
    let entries = if let Some(p) = preset {
        parse_m3u(p.m3u)
    } else if let Some(base) = crate::hdhomerun::base_of(source) {
        let entries = crate::hdhomerun::fetch_entries(&base).await?;
        if entries.is_empty() {
            return Err("the tuner has no channels yet (run its channel scan first)".into());
        }
        entries
    } else {
        let src = parse_source(source)?;
        let bytes = fetch(&src, MAX_PLAYLIST_BYTES, roots).await?;
        parse_m3u(&decode_bytes(&bytes))
    };
    // An empty answer is a provider in trouble, not a list without channels: storing it would take
    // every channel away, and with them everybody's favourites.
    if entries.is_empty() {
        return Err("the playlist has no channels".into());
    }
    let fresh = channel_rows(&entries);
    let geo: Vec<(String, bool)> = preset
        .map(|p| {
            p.channels
                .iter()
                .map(|c| (c.url.clone(), c.geo_de))
                .collect()
        })
        .unwrap_or_default();
    if fresh.is_empty() {
        return Err("no channel has an http or https address".into());
    }
    let skipped = entries.len() - fresh.len();
    Ok(Playlist {
        fresh,
        skipped,
        geo,
    })
}

/// Writes a list that was read. The same channels keep their id also where only their address changed: many a
/// provider puts another login or token into it on every read.
async fn write_playlist(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    list: Playlist,
    now: i64,
) -> Result<Report, String> {
    let Playlist {
        fresh,
        skipped,
        geo,
    } = list;
    let s = Arc::clone(store);
    let plan = blocking(move || {
        let mut old = s.channels()?;
        old.retain(|c| c.tuner == id);
        let mut renamed = same_channels(&fresh, &old);
        // One that was missing for a while may come back at another address as well.
        let back = unknown_channels(&fresh, &old, &renamed);
        if !back.is_empty() {
            renamed.extend(same_channels(&back, &s.gone_channels(id)?));
        }
        if !renamed.is_empty() {
            s.rename_channels(id, renamed)?;
        }
        let stored = s.channel_hashes(id)?;
        let plan = plan_channels(fresh, &stored);
        let rep = Report {
            changed: plan.upsert.len(),
            unchanged: plan.unchanged,
            removed: plan.remove.len(),
            skipped,
        };
        if !plan.upsert.is_empty() || !plan.remove.is_empty() {
            s.apply_channels(id, plan.upsert, plan.remove)?;
        }
        s.sweep_channels(id, now)?;
        if !geo.is_empty() {
            s.set_channel_flags(id, geo)?;
        }
        Ok(rep)
    })
    .await?;
    relink(store).await?;
    Ok(plan)
}

/// Like `blocking`, for a caller that tells the errors of the store apart.
async fn on_store<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> engine_domain::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| EngineError::Io("task failed".into()))?
}

/// Gives a tuner another name and, with `source`, another address. A new address is read first: when
/// it does not answer or has no channels, nothing changes. The same channels (`same_channels`) keep
/// their id, and with it the favourites.
pub async fn change_tuner(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    name: String,
    source: Option<String>,
    roots: &[PathBuf],
    now: i64,
) -> engine_domain::Result<()> {
    let list = match &source {
        Some(new) => Some(
            read_playlist(new, roots)
                .await
                .map_err(|m| EngineError::invalid("source", m))?,
        ),
        None => None,
    };
    let s = Arc::clone(store);
    on_store(move || {
        let mut t = s.tuner(id)?.ok_or(EngineError::NotFound)?;
        t.name = name;
        if let Some(new) = source {
            // What an old tuner may reach was meant for its own provider.
            t.allow_overlay = t.allow_overlay && same_place(&t.source, &new);
            t.source = new;
        }
        s.change_tuner(t)
    })
    .await?;
    if let Some(list) = list {
        // The address is saved: an error from here on stands at the tuner, the next refresh tries again.
        let err = write_playlist(store, id, list, now).await.err();
        let s = Arc::clone(store);
        on_store(move || s.set_tuner_status(id, now, err)).await?;
    }
    Ok(())
}

/// Gives a guide another name and, with `source`, another address. A new address is read first: when
/// it has no usable programme, nothing changes. `true`: the guide belongs to a chain, which has to
/// be read now (`refresh_guide_auto`), because another source of it may come first.
pub async fn change_guide(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    name: String,
    source: Option<String>,
    roots: &[PathBuf],
    now: i64,
) -> engine_domain::Result<bool> {
    let s = Arc::clone(store);
    let all = on_store(move || s.guides()).await?;
    let managed = is_managed(&all, id);
    let mut g = all
        .into_iter()
        .find(|g| g.id == id)
        .ok_or(EngineError::NotFound)?;
    g.name = name;
    let read = match source {
        Some(new) => {
            g.source = new;
            let read = read_usable(&g, roots, now)
                .await
                .map_err(|m| EngineError::invalid("source", m))?;
            Some(read)
        }
        None => None,
    };
    let s = Arc::clone(store);
    on_store(move || s.change_guide(g)).await?;
    let Some((parsed, rows)) = read else {
        return Ok(false);
    };
    if managed {
        return Ok(true);
    }
    let err = write_guide(store, id, parsed, rows).await.err();
    let s = Arc::clone(store);
    on_store(move || s.set_guide_status(id, now, err)).await?;
    Ok(false)
}

/// Re-reads one guide source (XMLTV).
pub async fn refresh_guide(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    roots: &[PathBuf],
    now: i64,
) -> Result<Report, String> {
    let r = guide_inner(store, id, roots, now).await;
    let s = Arc::clone(store);
    let err = r.as_ref().err().cloned();
    let _ = blocking(move || s.set_guide_status(id, now, err)).await;
    r
}

async fn guide_inner(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    roots: &[PathBuf],
    now: i64,
) -> Result<Report, String> {
    let s = Arc::clone(store);
    let g = blocking(move || s.guide(id))
        .await?
        .ok_or("unknown guide")?;
    let parsed = read_guide(&g.source, roots).await?;
    // Like an empty playlist: the last good guide stays.
    if parsed.programs.is_empty() {
        return Err("the guide has no programmes".into());
    }
    let rows = program_rows(id, &parsed.programs, now, KEEP_PAST_MS, KEEP_FUTURE_MS);
    write_guide(store, id, parsed, rows).await
}

/// Fetches, unpacks and parses one guide file.
async fn read_guide(source: &str, roots: &[PathBuf]) -> Result<crate::xmltv::Guide, String> {
    let src = parse_source(source)?;
    let raw = fetch(&src, MAX_GUIDE_BYTES, roots).await?;
    // Unpacking and parsing a big guide is CPU work: not on the async worker.
    tokio::task::spawn_blocking(move || {
        let bytes = gunzip_if_needed(raw, MAX_GUIDE_BYTES)?;
        parse_xmltv(&bytes).map_err(|e| match e {
            crate::xmltv::XmlTvError::Doctype => {
                "the guide has a DOCTYPE, which is not accepted".to_owned()
            }
            crate::xmltv::XmlTvError::NotXmlTv => "this is not an XMLTV file".to_owned(),
            crate::xmltv::XmlTvError::Malformed => "the guide is not valid XML".to_owned(),
        })
    })
    .await
    .map_err(|_| "task failed".to_owned())?
}

/// Reads a guide that is worth storing (`judge_guide`), with the programmes to keep.
async fn read_usable(
    g: &GuideSource,
    roots: &[PathBuf],
    now: i64,
) -> Result<(crate::xmltv::Guide, Vec<crate::ingest::ProgramRow>), String> {
    let parsed = read_guide(&g.source, roots).await?;
    let rows = program_rows(g.id, &parsed.programs, now, KEEP_PAST_MS, KEEP_FUTURE_MS);
    judge_guide(
        parsed.channels.len(),
        &parsed.programs,
        rows.len(),
        g.min_channels,
        now,
    )?;
    Ok((parsed, rows))
}

async fn write_guide(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    parsed: crate::xmltv::Guide,
    rows: Vec<crate::ingest::ProgramRow>,
) -> Result<Report, String> {
    let skipped = parsed.skipped;
    let channels = parsed.channels;
    let s = Arc::clone(store);
    let rep = blocking(move || {
        let stored = s.program_hashes(id)?;
        let plan = plan_programs(rows, &stored);
        let rep = Report {
            changed: plan.upsert.len(),
            unchanged: plan.unchanged,
            removed: plan.remove.len(),
            skipped,
        };
        // Guide channels are small; compare with what is stored to stay silent when equal.
        let same_channels = s.guide_channels()? == channels;
        if !plan.upsert.is_empty() || !plan.remove.is_empty() || !same_channels {
            s.apply_programs(id, plan.upsert, plan.remove, channels)?;
        }
        Ok(rep)
    })
    .await?;
    relink(store).await?;
    Ok(rep)
}

/// A guide is older than this when its newest programme ended before `now` minus this.
pub const GUIDE_MAX_AGE_MS: i64 = 24 * 3_600_000;

/// Is a freshly read guide worth storing? Empty, too few channels or nothing newer than 24 hours
/// is "nothing new": the last good guide stays and the next source is tried.
pub fn judge_guide(
    channels: usize,
    programs: &[crate::xmltv::XmlProgram],
    kept: usize,
    min_channels: i64,
    now: i64,
) -> Result<(), String> {
    if programs.is_empty() {
        return Err("the guide has no programmes".into());
    }
    if (channels as i64) < min_channels {
        return Err(format!(
            "the guide has only {channels} channels, {min_channels} are expected"
        ));
    }
    let newest = programs.iter().map(|p| p.end).max().unwrap_or(i64::MIN);
    if newest < now - GUIDE_MAX_AGE_MS {
        return Err("the guide is older than 24 hours".into());
    }
    if kept == 0 {
        return Err("the guide has nothing current".into());
    }
    Ok(())
}

/// What a guide chain run did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChainOutcome {
    /// The source whose guide is now stored; `None` when no source gave a usable guide (the last
    /// good guide stays).
    pub used: Option<Id>,
    pub report: Option<Report>,
    /// Sources tried before and why they were not used.
    pub failures: Vec<(Id, String)>,
}

/// The chain a guide belongs to: its primary first, then the fallbacks in order. A guide
/// that is not in any chain gives a chain of one.
pub fn chain_of(all: &[GuideSource], id: Id) -> Vec<GuideSource> {
    let Some(me) = all.iter().find(|g| g.id == id) else {
        return Vec::new();
    };
    let root = me.fallback_of.unwrap_or(me.id);
    let mut chain: Vec<_> = all.iter().filter(|g| g.id == root).cloned().collect();
    let mut rest: Vec<_> = all
        .iter()
        .filter(|g| g.fallback_of == Some(root))
        .cloned()
        .collect();
    rest.sort_by_key(|g| (g.position, g.id));
    chain.extend(rest);
    chain
}

/// Does this guide take part in the chain rules (usable check, fallback, last good stays)? A
/// plain guide the admin added alone is taken as it comes.
pub fn is_managed(all: &[GuideSource], id: Id) -> bool {
    all.iter().find(|g| g.id == id).is_some_and(|g| {
        g.preset.is_some()
            || g.fallback_of.is_some()
            || all.iter().any(|o| o.fallback_of == Some(g.id))
    })
}

/// Re-reads a guide: the whole chain when it is part of one, otherwise just the source.
pub async fn refresh_guide_auto(
    store: &Arc<dyn LiveTvStore>,
    id: Id,
    roots: &[PathBuf],
    now: i64,
) -> Result<Report, String> {
    let s = Arc::clone(store);
    let all = blocking(move || s.guides()).await?;
    if !is_managed(&all, id) {
        return refresh_guide(store, id, roots, now).await;
    }
    let out = refresh_guide_chain(store, id, roots, now).await?;
    match out.report {
        Some(r) => Ok(r),
        None => Err(out
            .failures
            .first()
            .map_or_else(|| "no guide source".to_owned(), |f| f.1.clone())),
    }
}

/// Tries the sources of a chain in order. The first one that gives a usable guide is stored; the
/// guides of the other sources of the chain are dropped then (they would only show the same
/// programmes twice). When none is usable nothing is changed: the last good guide stays and the
/// channels play without a guide update. Each tried source gets its status (time or error).
pub async fn refresh_guide_chain(
    store: &Arc<dyn LiveTvStore>,
    member: Id,
    roots: &[PathBuf],
    now: i64,
) -> Result<ChainOutcome, String> {
    let s = Arc::clone(store);
    let all = blocking(move || s.guides()).await?;
    let chain = chain_of(&all, member);
    if chain.is_empty() {
        return Err("unknown guide".into());
    }
    let mut out = ChainOutcome::default();
    for g in &chain {
        let attempt: Result<Report, String> = async {
            let (parsed, rows) = read_usable(g, roots, now).await?;
            write_guide(store, g.id, parsed, rows).await
        }
        .await;
        let s = Arc::clone(store);
        let (gid, err) = (g.id, attempt.as_ref().err().cloned());
        let _ = blocking(move || s.set_guide_status(gid, now, err)).await;
        match attempt {
            Ok(rep) => {
                let others: Vec<Id> = chain
                    .iter()
                    .filter(|o| o.id != g.id)
                    .map(|o| o.id)
                    .collect();
                let s = Arc::clone(store);
                blocking(move || others.into_iter().try_for_each(|o| s.clear_guide(o))).await?;
                relink(store).await?;
                out.used = Some(g.id);
                out.report = Some(rep);
                return Ok(out);
            }
            Err(e) => out.failures.push((g.id, e)),
        }
    }
    Ok(out)
}

/// Channels whose playlist id is not in the guide get the guide channel with the same name.
async fn relink(store: &Arc<dyn LiveTvStore>) -> Result<(), String> {
    let s = Arc::clone(store);
    blocking(move || {
        let guide = s.guide_channels()?;
        let chans: Vec<_> = s
            .channels()?
            .into_iter()
            .map(|c| (c.id, c.name, c.guide_id))
            .collect();
        let links: Vec<_> = link_by_name(&chans, &guide)
            .into_iter()
            .filter(|(id, g)| {
                chans
                    .iter()
                    .find(|c| c.0 == *id)
                    .is_some_and(|c| c.2.as_deref() != Some(g))
            })
            .collect();
        if !links.is_empty() {
            s.set_guide_links(links)?;
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::gunzip_if_needed;
    use crate::guard::Source;
    use std::io::Write;

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn plain_bytes_pass_and_gzip_is_unpacked_whatever_the_name() {
        let xml = b"<?xml version=\"1.0\"?><tv><channel id=\"a\"></channel></tv>".to_vec();
        assert_eq!(gunzip_if_needed(xml.clone(), 1000).unwrap(), xml);
        assert_eq!(gunzip_if_needed(gz(&xml), 1000).unwrap(), xml);
        let parsed = crate::xmltv::parse_xmltv(&gunzip_if_needed(gz(&xml), 1000).unwrap()).unwrap();
        assert_eq!(parsed.channels.len(), 1);
        assert!(gunzip_if_needed(Vec::new(), 10).unwrap().is_empty());
    }

    #[test]
    fn an_unpacked_size_over_the_cap_and_damaged_data_are_refused() {
        let big = vec![b'a'; 10_000];
        assert!(gunzip_if_needed(gz(&big), 9_999).is_err());
        assert_eq!(gunzip_if_needed(gz(&big), 10_000).unwrap().len(), 10_000);
        let mut bad = gz(&big);
        bad.truncate(bad.len() / 2);
        assert!(gunzip_if_needed(bad, 1_000_000).is_err());
    }

    #[test]
    fn reading_a_file_does_not_run_on_the_async_worker() {
        use std::future::Future;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("g.xml");
        std::fs::write(&f, b"<tv/>").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let roots = [d.path().to_path_buf()];
        let src = Source::File(f);
        let mut fut = Box::pin(super::fetch(&src, 1000, &roots));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        rt.block_on(async {
            // Read inline, the first poll would already be ready.
            assert!(fut.as_mut().poll(&mut cx).is_pending());
            assert_eq!(fut.await.unwrap(), b"<tv/>");
        });
    }
}
