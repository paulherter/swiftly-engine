//! Picture and text for the artists of the library, filled in the background from open sources
//! (the apps ask no service of their own; the engine delivers). No key, no account:
//!
//! - picture: MusicBrainz `url-rels` -> Wikidata `P18` -> Wikimedia Commons thumbnail, with the
//!   author and licence from the Commons file page (`extmetadata`); a picture without a licence
//!   name is not used;
//! - text: the Wikipedia summary of the artist's Wikidata sitelink, in the server's metadata
//!   language, else English. The text is CC BY-SA 4.0: the article address and the licence are
//!   kept with it.
//!
//! Rules: only an artist that has a MusicBrainz id and no picture / no text of its own is touched;
//! a local `artist.jpg`, an NFO text, a hand edit and a locked field always win (the pass looks
//! first and writes only into empty places). Fixed https hosts (see
//! [`crate::artist_pictures::profile_host_allowed`]), every redirect hop checked, capped bodies,
//! picture bytes sniffed. MusicBrainz goes through the shared one-request-a-second limiter and
//! the shared pause after a "slow down". A look that found nothing is repeated after a day; a
//! network failure (timeout, connection, 5xx, 429) is not remembered at all. Bounded per pass, never on a request path.

use engine_domain::artist_profile::{
    ArtistProfileState, OverviewCredit, PictureCredit, profile_key,
};
use engine_domain::meta::field;
use engine_domain::{
    EngineError, Id, ImageOwner, ImageRow, ItemKind, ItemQuery, ItemRow, MetaPatch, Provider,
    Result,
};
use swiftly_net::{HttpTransport, Url};

use crate::artist_pictures::{
    GetFail, JSON_BYTES, PICTURE_BYTES, THUMB, commons_file_from_rels, commons_file_of_page,
    commons_thumb_url, get_checked_kind, p18_file, profile_host_allowed, sitelink_title,
    wikidata_id_from_rels,
};
use crate::covers::sniff;
use crate::job::MetaEnv;
use crate::musicbrainz::{
    MbError, MusicBrainzClient, is_uuid, mb_pause, mb_paused_until, mb_unpause,
};

const RETRY_AFTER_MS: i64 = 24 * 3600 * 1000;
/// The longest text kept (characters).
const MAX_TEXT_CHARS: usize = 3000;
/// Failures in a row (network) after which the pass gives up until the next one.
const MAX_FAILS: u32 = 3;
const WIKIDATA_ENTITY: &str = "https://www.wikidata.org/wiki/Special:EntityData";
pub const OVERVIEW_SOURCE_NAME: &str = "Wikipedia";
pub const OVERVIEW_LICENSE: &str = "CC BY-SA 4.0";

/// What one pass did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProfilePass {
    /// Artists looked at.
    pub looked: u32,
    pub pictures: u32,
    pub overviews: u32,
    /// MusicBrainz or the Wikimedia hosts did not answer, or the window closed: the rest waits.
    pub stopped: bool,
}

pub struct ArtistProfileJob<T> {
    env: MetaEnv,
    mb: MusicBrainzClient<T>,
    transport: T,
    /// Pictures that are gone from the cache, for [`Self::restore_pictures`].
    lost: crate::LostPictures,
}

/// The author line of a Commons `extmetadata` value: tags cut away, a few entities decoded.
fn plain(html: &str) -> Option<String> {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let out: String = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!out.is_empty()).then(|| out.chars().take(200).collect())
}

/// Author and licence of a Commons file from the `imageinfo` answer. `None` without a licence
/// name: such a file is not used.
pub fn parse_credit(v: &serde_json::Value, file: &str, tag: &str) -> Option<PictureCredit> {
    let meta = &v["query"]["pages"][0]["imageinfo"][0]["extmetadata"];
    let license = plain(meta["LicenseShortName"]["value"].as_str()?)?;
    let author = meta["Artist"]["value"].as_str().and_then(plain);
    let mut url = Url::parse("https://commons.wikimedia.org/wiki/").ok()?;
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push(&format!("File:{}", file.replace(' ', "_")));
    Some(PictureCredit {
        author,
        license,
        source_url: url.to_string(),
        tag: tag.to_owned(),
    })
}

/// The text of a Wikipedia summary answer: a normal article (not a disambiguation page), cut to a
/// sane length at a sentence end where possible.
pub fn parse_summary(v: &serde_json::Value) -> Option<String> {
    if v["type"].as_str().is_some_and(|t| t != "standard") {
        return None;
    }
    let t = v["extract"].as_str()?.trim();
    if t.chars().count() < 20 {
        return None;
    }
    if t.chars().count() <= MAX_TEXT_CHARS {
        return Some(t.to_owned());
    }
    let cut: String = t.chars().take(MAX_TEXT_CHARS).collect();
    let end = cut.rfind(". ").map_or(cut.len(), |i| i + 1);
    Some(cut[..end].trim_end().to_owned())
}

fn ext(content_type: &str) -> &'static str {
    match content_type {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "jpg",
    }
}

/// Why one artist could not be finished.
enum Fail {
    /// MusicBrainz is busy: stop the pass.
    Mb(MbError),
    /// A Wikimedia host did not answer (timeout, connection, 5xx, 429): leave the artist for the
    /// next pass.
    Net,
    /// An answer that comes again every time (oversized body, unreadable JSON, a 4xx): like
    /// "nothing found", remembered for a day, so it cannot block the artists behind it.
    Fixed,
}

impl From<GetFail> for Fail {
    fn from(e: GetFail) -> Self {
        match e {
            GetFail::Retry => Fail::Net,
            GetFail::Fixed => Fail::Fixed,
        }
    }
}

impl From<MbError> for Fail {
    fn from(e: MbError) -> Self {
        Fail::Mb(e)
    }
}
impl From<EngineError> for Fail {
    fn from(_: EngineError) -> Self {
        Fail::Net
    }
}

impl<T: HttpTransport> ArtistProfileJob<T> {
    pub fn new(env: MetaEnv, mb: MusicBrainzClient<T>, transport: T) -> Self {
        ArtistProfileJob {
            lost: crate::LostPictures::new(env.cache_dir.join("artist-profile")),
            env,
            mb,
            transport,
        }
    }

    fn now(&self) -> i64 {
        (self.env.clock)()
    }

    fn state(&self, item: Id) -> ArtistProfileState {
        self.env
            .settings
            .get(&profile_key(item))
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    fn save(&self, item: Id, st: &ArtistProfileState) {
        if let Ok(v) = serde_json::to_value(st) {
            let _ = self.env.settings.set(&profile_key(item), v, self.now());
        }
    }

    fn mbid(row: &ItemRow) -> Option<String> {
        row.provider_ids
            .iter()
            .find(|(p, _)| *p == Provider::MusicBrainzArtist)
            .map(|(_, v)| v.to_ascii_lowercase())
            .filter(|v| is_uuid(v))
    }

    fn has_picture(&self, item: Id) -> bool {
        self.env
            .images
            .list(ImageOwner::Item, item)
            .map(|l| {
                l.iter()
                    .any(|i| i.idx == 0 && matches!(i.kind.as_str(), "primary" | "poster"))
            })
            .unwrap_or(true)
    }

    /// What this artist still lacks: (picture, text). Anything of its own, a lock, or an earlier
    /// fill closes the place.
    fn needs(&self, row: &ItemRow, st: &ArtistProfileState) -> (bool, bool) {
        let pic = !st.picture_done && !self.has_picture(row.id);
        let ov = !st.overview_done
            && row.overview.as_deref().is_none_or(|o| o.trim().is_empty())
            && !row.locked_fields.iter().any(|f| f == field::OVERVIEW);
        (pic, ov)
    }

    /// Looks at up to `budget` artists. `lang` is the language of the text (`de`, `en` ...);
    /// `allowed` is asked before each artist (night window, nobody plays).
    pub async fn run_pass(
        &self,
        budget: u32,
        lang: &str,
        allowed: &(dyn Fn() -> bool + Sync),
    ) -> Result<ProfilePass> {
        let mut pass = ProfilePass::default();
        if self.now() < mb_paused_until(&self.env) {
            pass.stopped = true;
            return Ok(pass);
        }
        // Who needs a look: never looked first, then the longest ago.
        let mut todo: Vec<(i64, ItemRow, String, bool, bool)> = Vec::new();
        let mut start = 0u32;
        loop {
            let page = self.env.items.query(&ItemQuery {
                kinds: vec![ItemKind::Artist],
                hide_missing: true,
                start,
                limit: 200,
                ..ItemQuery::default()
            })?;
            let n = page.items.len() as u32;
            for row in page.items {
                let Some(mbid) = Self::mbid(&row) else {
                    continue;
                };
                let st = self.state(row.id);
                let (pic, ov) = self.needs(&row, &st);
                let now = self.now();
                // Looked at in the future: the clock was set back since.
                if (pic || ov) && (st.at > now || now - st.at >= RETRY_AFTER_MS) {
                    todo.push((st.at, row, mbid, pic, ov));
                }
            }
            if n < 200 {
                break;
            }
            start += n;
        }
        todo.sort_by_key(|t| t.0);
        let mut fails = 0;
        for (_, row, mbid, pic, ov) in todo.into_iter().take(budget as usize) {
            if !allowed() {
                pass.stopped = true;
                break;
            }
            pass.looked += 1;
            let mut st = self.state(row.id);
            match self.one(&row, &mbid, pic, ov, lang, &mut st).await {
                Ok((p, o)) => {
                    fails = 0;
                    mb_unpause(&self.env);
                    pass.pictures += u32::from(p);
                    pass.overviews += u32::from(o);
                    st.at = self.now();
                    self.save(row.id, &st);
                }
                Err(Fail::Mb(e)) => {
                    if let MbError::RateLimited(after) = e {
                        mb_pause(&self.env, after);
                    }
                    if e.transient() {
                        tracing::warn!(error = %e, "artist profile: MusicBrainz is busy, the rest waits");
                        pass.stopped = true;
                        break;
                    }
                    // Not found / unreadable: a sure "nothing".
                    st.at = self.now();
                    self.save(row.id, &st);
                }
                Err(Fail::Fixed) => {
                    st.at = self.now();
                    self.save(row.id, &st);
                }
                Err(Fail::Net) => {
                    fails += 1;
                    if fails >= MAX_FAILS {
                        tracing::warn!("artist profile: Wikimedia does not answer, the rest waits");
                        pass.stopped = true;
                        break;
                    }
                }
            }
        }
        Ok(pass)
    }

    /// Fetches up to `limit` artist pictures whose file is gone while their row is there. The kept
    /// credit names the Commons file, so MusicBrainz is not asked. Returns how many came back.
    pub async fn restore_pictures(&self, limit: u32) -> Result<u32> {
        let mut back = 0;
        for _ in 0..limit {
            let Some(row) = self.lost.next(self.env.images.as_ref(), self.now())? else {
                break;
            };
            let item = row.owner_id;
            let mut st = self.state(item);
            let file = st
                .picture
                .as_ref()
                .and_then(|c| commons_file_of_page(&c.source_url));
            let found = match file {
                Some(f) => self.download_picture(&f).await,
                None => Ok(None),
            };
            match found {
                Ok(Some((bytes, content_type, credit))) => {
                    if self
                        .put_picture(item, &bytes, content_type, &credit.tag)
                        .is_ok()
                    {
                        st.picture = Some(credit);
                        self.save(item, &st);
                        back += 1;
                    }
                }
                // Not on Commons any more: the artist is looked up again like a new one.
                Ok(None) => {
                    self.env
                        .images
                        .delete_one(row.owner, item, &row.kind, row.idx)?;
                    st.picture = None;
                    st.picture_done = false;
                    st.at = 0;
                    self.save(item, &st);
                }
                Err(Fail::Fixed) => {}
                Err(Fail::Net | Fail::Mb(_)) => {
                    self.lost.retry_later(row, self.now());
                    break;
                }
            }
        }
        Ok(back)
    }

    async fn json(&self, url: Url) -> std::result::Result<Option<serde_json::Value>, Fail> {
        let Some(body) = get_checked_kind(
            &self.transport,
            url,
            "application/json",
            JSON_BYTES,
            profile_host_allowed,
        )
        .await?
        else {
            return Ok(None);
        };
        // An unreadable answer comes again every time.
        serde_json::from_slice(&body)
            .map(Some)
            .map_err(|_| Fail::Fixed)
    }

    /// Fills what is missing; returns (picture filled, text filled).
    async fn one(
        &self,
        row: &ItemRow,
        mbid: &str,
        need_pic: bool,
        need_ov: bool,
        lang: &str,
        st: &mut ArtistProfileState,
    ) -> std::result::Result<(bool, bool), Fail> {
        let rels = self.mb.artist_url_rels(mbid).await?;
        let qid = wikidata_id_from_rels(&rels);
        let rel_file = commons_file_from_rels(&rels).filter(|_| need_pic);
        let entity = match &qid {
            Some(q) if (need_pic && rel_file.is_none()) || need_ov => {
                let url =
                    Url::parse(&format!("{WIKIDATA_ENTITY}/{q}.json")).map_err(|_| Fail::Net)?;
                self.json(url).await?
            }
            _ => None,
        };
        let mut done = (false, false);
        if need_pic {
            let file = rel_file.or_else(|| {
                let (e, q) = (entity.as_ref()?, qid.as_deref()?);
                p18_file(e, q)
            });
            if let Some(file) = file {
                done.0 = self.fill_picture(row.id, &file, st).await?;
            }
        }
        if need_ov && let (Some(e), Some(q)) = (entity.as_ref(), qid.as_deref()) {
            done.1 = self.fill_overview(row, e, q, lang, st).await?;
        }
        Ok(done)
    }

    async fn fill_picture(
        &self,
        item: Id,
        file: &str,
        st: &mut ArtistProfileState,
    ) -> std::result::Result<bool, Fail> {
        let Some((bytes, content_type, credit)) = self.download_picture(file).await? else {
            return Ok(false);
        };
        // Written only into an empty place, checked once more right before.
        if self.has_picture(item) {
            return Ok(false);
        }
        if self
            .put_picture(item, &bytes, content_type, &credit.tag)
            .is_err()
        {
            return Ok(false);
        }
        st.picture_done = true;
        st.picture = Some(credit);
        Ok(true)
    }

    /// The thumbnail of a Commons file, its type and its credit; `None` when it is gone, not a
    /// picture or without a licence.
    async fn download_picture(
        &self,
        file: &str,
    ) -> std::result::Result<Option<(Vec<u8>, &'static str, PictureCredit)>, Fail> {
        // The credit first: a picture without a licence name is not used.
        let mut url =
            Url::parse("https://commons.wikimedia.org/w/api.php").map_err(|_| Fail::Net)?;
        url.query_pairs_mut()
            .append_pair("action", "query")
            .append_pair("titles", &format!("File:{file}"))
            .append_pair("prop", "imageinfo")
            .append_pair("iiprop", "extmetadata|url")
            .append_pair("format", "json")
            .append_pair("formatversion", "2");
        let Some(info) = self.json(url).await? else {
            return Ok(None);
        };
        if parse_credit(&info, file, "").is_none() {
            return Ok(None);
        }
        let Some(thumb) = commons_thumb_url(file, THUMB) else {
            return Ok(None);
        };
        let Some(bytes) = get_checked_kind(
            &self.transport,
            thumb,
            "image/*",
            PICTURE_BYTES,
            profile_host_allowed,
        )
        .await?
        else {
            return Ok(None);
        };
        let Some(content_type) = sniff(&bytes) else {
            return Ok(None);
        };
        let tag: String = blake3::hash(&bytes).to_hex().chars().take(16).collect();
        let Some(credit) = parse_credit(&info, file, &tag) else {
            return Ok(None);
        };
        Ok(Some((bytes, content_type, credit)))
    }

    fn put_picture(&self, item: Id, bytes: &[u8], content_type: &str, tag: &str) -> Result<()> {
        let io = |_| EngineError::External {
            provider: "disk".into(),
        };
        let dir = self.env.cache_dir.join("artist-profile");
        std::fs::create_dir_all(&dir).map_err(io)?;
        let path = dir.join(format!("{item}-{tag}.{}", ext(content_type)));
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, bytes)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(io)?;
        let d = match engine_images::describe(&path) {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(EngineError::Invalid {
                    field: "image".into(),
                    message: e.to_string(),
                });
            }
        };
        self.env.images.set(ImageRow {
            id: Id::from_bytes(
                *blake3::hash(format!("{item}primary0").as_bytes())
                    .as_bytes()
                    .first_chunk::<16>()
                    .unwrap_or(&[0; 16]),
            ),
            owner: ImageOwner::Item,
            owner_id: item,
            kind: "primary".to_owned(),
            idx: 0,
            source: "wikimedia".to_owned(),
            path: path.to_string_lossy().into_owned(),
            width: Some(d.width),
            height: Some(d.height),
            blurhash: Some(d.blurhash),
            dominant_rgb: Some(d.dominant_rgb),
            tag: tag.to_owned(),
            fetched_at: self.now(),
        })
    }

    async fn fill_overview(
        &self,
        row: &ItemRow,
        entity: &serde_json::Value,
        qid: &str,
        lang: &str,
        st: &mut ArtistProfileState,
    ) -> std::result::Result<bool, Fail> {
        let mut langs = vec![lang];
        if lang != "en" {
            langs.push("en");
        }
        for l in langs {
            let Some(title) = sitelink_title(entity, qid, l) else {
                continue;
            };
            let mut url = Url::parse(&format!(
                "https://{l}.wikipedia.org/api/rest_v1/page/summary/"
            ))
            .map_err(|_| Fail::Net)?;
            url.path_segments_mut()
                .map_err(|()| Fail::Net)?
                .pop_if_empty()
                .push(&title.replace(' ', "_"));
            let Some(v) = self.json(url).await? else {
                continue;
            };
            let Some(text) = parse_summary(&v) else {
                continue;
            };
            let mut page =
                Url::parse(&format!("https://{l}.wikipedia.org/wiki/")).map_err(|_| Fail::Net)?;
            page.path_segments_mut()
                .map_err(|()| Fail::Net)?
                .pop_if_empty()
                .push(&title.replace(' ', "_"));
            // Only into an empty place: the row is read again, `apply_meta` skips a locked field.
            let fresh = self.env.items.by_id(row.id).ok().flatten();
            if fresh.is_none_or(|r| r.overview.as_deref().is_some_and(|o| !o.trim().is_empty())) {
                return Ok(false);
            }
            let written = self
                .env
                .meta
                .apply_meta(
                    row.id,
                    MetaPatch {
                        overview: Some(text.clone()),
                        ..MetaPatch::default()
                    },
                    self.now(),
                )
                .map_err(|_| Fail::Net)?;
            if !written.iter().any(|f| f == field::OVERVIEW) {
                return Ok(false);
            }
            st.overview_done = true;
            st.overview = Some(OverviewCredit {
                name: OVERVIEW_SOURCE_NAME.into(),
                url: page.to_string(),
                license: OVERVIEW_LICENSE.into(),
                text,
            });
            return Ok(true);
        }
        Ok(false)
    }
}
