//! The subtitle service: the admin's OpenSubtitles settings (secrets sealed with the master key,
//! only masked forms leave), and search and download for one item. It is off until an API key is
//! entered. Saving a downloaded file goes through `Core::save_subtitle`, so the file shows up as
//! an external subtitle stream of the item.

use std::sync::Arc;

use engine_core::subs_remote::{SubLocation, SubtitleTarget};
use engine_core::{Core, Session};
use engine_domain::{EngineError, Id, Result, SettingRepo};
use engine_requests::crypto::Seal;
use serde_json::{Value, json};

use crate::api::{Api, Creds, Downloaded, Found, Query, Timing};
use crate::{hash, lang};

const KEY: &str = "subtitles.opensubtitles";
const AAD_KEY: &[u8] = b"subtitles:api-key";
const AAD_USER: &[u8] = b"subtitles:username";
const AAD_PASS: &[u8] = b"subtitles:password";

pub struct SubtitlesConfig {
    pub settings: Arc<dyn SettingRepo>,
    pub seal: Seal,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// The API address; `None` = the real service. Tests point it at a fake server.
    pub base_url: Option<String>,
    pub timing: Timing,
}

struct Inner {
    settings: Arc<dyn SettingRepo>,
    seal: Seal,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    api: Api,
}

#[derive(Clone)]
pub struct Subtitles {
    inner: Arc<Inner>,
}

/// What the admin sends; `Some("")` clears a field.
#[derive(Debug, Default, Clone)]
pub struct ConfigPatch {
    pub api_key: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// `media` or `data`.
    pub location: Option<String>,
}

/// What the admin API shows; secrets only as a mask.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub configured: bool,
    pub api_key_masked: Option<String>,
    pub username_masked: Option<String>,
    pub has_password: bool,
    pub location: &'static str,
    pub remaining: Option<i64>,
    pub resets_in: Option<String>,
    pub blocked: bool,
}

impl Status {
    pub fn to_json(&self) -> Value {
        json!({
            "provider": "opensubtitles",
            "configured": self.configured,
            "apiKeyMasked": self.api_key_masked,
            "usernameMasked": self.username_masked,
            "hasPassword": self.has_password,
            "location": self.location,
            "quota": {
                "remaining": self.remaining,
                "resetsIn": self.resets_in,
                "blocked": self.blocked,
            },
        })
    }
}

/// One search result with the id the download takes.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: String,
    pub found: Found,
}

/// A downloaded subtitle that was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub language: String,
    /// The file name only (never the folder).
    pub name: String,
    pub location: &'static str,
}

/// The id a client hands back to download: `os.<lang>.<flags>.<file id>`; flags are `-`, `h`
/// (hearing impaired), `f` (forced) or `hf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubId {
    pub language: String,
    pub hearing_impaired: bool,
    pub forced: bool,
    pub file_id: u64,
}

impl SubId {
    pub fn of(f: &Found) -> SubId {
        SubId {
            language: f.language.clone(),
            hearing_impaired: f.hearing_impaired,
            forced: f.forced,
            file_id: f.file_id,
        }
    }

    pub fn parse(s: &str) -> Option<SubId> {
        let mut p = s.split('.');
        if p.next()? != "os" {
            return None;
        }
        let language = lang::two_letter(p.next()?)?;
        let flags = p.next()?;
        let file_id: u64 = p.next()?.parse().ok()?;
        if p.next().is_some() || !matches!(flags, "-" | "h" | "f" | "hf") {
            return None;
        }
        Some(SubId {
            language,
            hearing_impaired: flags.contains('h'),
            forced: flags.contains('f'),
            file_id,
        })
    }
}

impl std::fmt::Display for SubId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let flags = match (self.hearing_impaired, self.forced) {
            (false, false) => "-",
            (true, false) => "h",
            (false, true) => "f",
            (true, true) => "hf",
        };
        write!(f, "os.{}.{flags}.{}", self.language, self.file_id)
    }
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write;
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// `ab…yz` for a long secret, only dots for a short one.
fn mask(secret: &str) -> String {
    let c: Vec<char> = secret.chars().collect();
    if c.len() >= 10 {
        format!(
            "{}…{}",
            c[..2].iter().collect::<String>(),
            c[c.len() - 2..].iter().collect::<String>()
        )
    } else {
        "…".to_owned()
    }
}

fn forbidden_unless_admin(s: &Session) -> Result<()> {
    if s.user.policy.is_administrator && !s.device.pin_login {
        Ok(())
    } else {
        Err(EngineError::Forbidden)
    }
}

fn problem(text: &str) -> EngineError {
    EngineError::invalid("subtitles", text)
}

fn clean_secret(field: &str, v: &str, max: usize) -> Result<String> {
    let v = v.trim();
    if v.chars().any(char::is_control) || v.chars().count() > max {
        return Err(EngineError::invalid(field, "this value is not usable"));
    }
    Ok(v.to_owned())
}

impl Subtitles {
    pub fn new(c: SubtitlesConfig) -> Subtitles {
        let now = Arc::clone(&c.clock);
        let api = Api::new(
            c.base_url.as_deref().unwrap_or(crate::api::DEFAULT_BASE),
            c.timing,
            Box::new(move || now()),
        );
        Subtitles {
            inner: Arc::new(Inner {
                settings: c.settings,
                seal: c.seal,
                clock: c.clock,
                api,
            }),
        }
    }

    fn stored(&self) -> Result<Value> {
        Ok(self
            .inner
            .settings
            .get(KEY)?
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({})))
    }

    fn open(&self, v: &Value, field: &str, aad: &[u8]) -> Result<Option<String>> {
        let Some(h) = v.get(field).and_then(Value::as_str) else {
            return Ok(None);
        };
        unhex(h)
            .and_then(|b| self.inner.seal.open(&b, aad))
            .map(Some)
            .ok_or_else(|| {
                problem("the stored OpenSubtitles settings cannot be read; enter them again")
            })
    }

    fn creds(&self) -> Result<Option<Creds>> {
        self.creds_in(&self.stored()?)
    }

    fn creds_in(&self, v: &Value) -> Result<Option<Creds>> {
        let Some(api_key) = self.open(v, "apiKey", AAD_KEY)? else {
            return Ok(None);
        };
        Ok(Some(Creds {
            api_key,
            username: self.open(v, "username", AAD_USER)?,
            password: self.open(v, "password", AAD_PASS)?,
        }))
    }

    fn need_creds(&self) -> Result<Creds> {
        self.creds()?.ok_or_else(|| {
            problem(
                "OpenSubtitles is off: an administrator has to enter an API key in the settings",
            )
        })
    }

    /// True once an API key is stored.
    pub fn is_on(&self) -> bool {
        self.stored()
            .map(|v| v.get("apiKey").is_some())
            .unwrap_or(false)
    }

    pub fn location(&self) -> SubLocation {
        self.stored()
            .ok()
            .and_then(|v| {
                v.get("location")
                    .and_then(Value::as_str)
                    .and_then(SubLocation::parse)
            })
            .unwrap_or(SubLocation::NextToMedia)
    }

    pub fn status(&self, s: &Session) -> Result<Status> {
        forbidden_unless_admin(s)?;
        let v = self.stored()?;
        let q = self.inner.api.quota();
        Ok(Status {
            configured: v.get("apiKey").is_some(),
            api_key_masked: v
                .get("apiKeyHint")
                .and_then(Value::as_str)
                .map(str::to_owned),
            username_masked: v
                .get("usernameHint")
                .and_then(Value::as_str)
                .map(str::to_owned),
            has_password: v.get("password").is_some(),
            location: self.location().as_str(),
            remaining: q.remaining,
            resets_in: q.resets_in,
            blocked: q.blocked,
        })
    }

    /// Saves without asking OpenSubtitles.
    pub fn configure(&self, s: &Session, p: ConfigPatch) -> Result<Status> {
        forbidden_unless_admin(s)?;
        let v = self.patched(p)?;
        self.inner.settings.set(KEY, v, (self.inner.clock)())?;
        self.inner.api.forget_login();
        self.status(s)
    }

    /// Asks OpenSubtitles about a new key or login first. What it refuses, or can not be asked about, is not saved:
    /// a login token pasted in place of the key would look saved and fail at the first search.
    pub async fn save(&self, s: &Session, p: ConfigPatch) -> Result<Status> {
        forbidden_unless_admin(s)?;
        let given = |v: &Option<String>| v.as_ref().is_some_and(|v| !v.trim().is_empty());
        let asks = given(&p.api_key) || given(&p.username) || given(&p.password);
        let (me, s2) = (self.clone(), s.clone());
        let v = blocking(move || me.patched(p)).await?;
        if asks && let Some(c) = self.creds_in(&v)? {
            self.inner.api.check(&c).await.map_err(|e| match e {
                EngineError::Invalid { .. } => e,
                _ => problem(
                    "no usable answer on the connection to OpenSubtitles; nothing was saved",
                ),
            })?;
        }
        let me = self.clone();
        blocking(move || {
            me.inner.settings.set(KEY, v, (me.inner.clock)())?;
            if !asks {
                me.inner.api.forget_login();
            }
            me.status(&s2)
        })
        .await
    }

    /// The saved settings with the patch in them, not saved yet.
    fn patched(&self, p: ConfigPatch) -> Result<Value> {
        if let Some(k) = p.api_key.as_deref().map(str::trim)
            && !k.bytes().all(|b| b.is_ascii_graphic())
        {
            // OpenSubtitles names no form for its keys and says itself whether one is good (`test`): only what can not
            // be sent is refused here.
            return Err(EngineError::invalid(
                "apiKey",
                "there is a space or an unusual character in the API key",
            ));
        }
        let mut v = self.stored()?;
        let obj = v
            .as_object_mut()
            .ok_or_else(|| problem("settings unreadable"))?;
        let seal = &self.inner.seal;
        let mut put = |field: &str,
                       hint: Option<&str>,
                       value: Option<&String>,
                       aad: &[u8],
                       max: usize,
                       mask_it: bool|
         -> Result<()> {
            let Some(text) = value else { return Ok(()) };
            if text.trim().is_empty() {
                obj.remove(field);
                if let Some(h) = hint {
                    obj.remove(h);
                }
                return Ok(());
            }
            let clean = clean_secret(field, text, max)?;
            obj.insert(
                field.to_owned(),
                Value::String(hex(&seal.seal(&clean, aad))),
            );
            if let Some(h) = hint {
                let shown = if mask_it {
                    mask(&clean)
                } else {
                    format!("{}…", clean.chars().next().unwrap_or('?'))
                };
                obj.insert(h.to_owned(), Value::String(shown));
            }
            Ok(())
        };
        put(
            "apiKey",
            Some("apiKeyHint"),
            p.api_key.as_ref(),
            AAD_KEY,
            2048,
            true,
        )?;
        put(
            "username",
            Some("usernameHint"),
            p.username.as_ref(),
            AAD_USER,
            100,
            false,
        )?;
        put("password", None, p.password.as_ref(), AAD_PASS, 200, false)?;
        if let Some(l) = p.location.as_deref() {
            if SubLocation::parse(l).is_none() {
                return Err(EngineError::invalid("location", "use media or data"));
            }
            obj.insert("location".into(), Value::String(l.to_owned()));
        }
        // A password without a user name (or the other way round) cannot log in.
        if obj.contains_key("username") != obj.contains_key("password") {
            return Err(EngineError::invalid(
                "username",
                "enter the user name and the password together, or neither",
            ));
        }
        Ok(v)
    }

    /// Switches OpenSubtitles off and forgets every secret.
    pub fn clear(&self, s: &Session) -> Result<()> {
        forbidden_unless_admin(s)?;
        self.inner.settings.remove(KEY)?;
        self.inner.api.forget_login();
        Ok(())
    }

    /// Asks OpenSubtitles whether the key (and the login) work.
    pub async fn test(&self, s: &Session) -> Result<String> {
        forbidden_unless_admin(s)?;
        let c = self.need_creds()?;
        self.inner.api.check(&c).await
    }

    /// Searches subtitles for `item` in `languages` (two or three letter codes).
    pub async fn search(
        &self,
        core: &Core,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        languages: &[String],
    ) -> Result<Vec<Hit>> {
        forbidden_unless_admin(s)?;
        let c = self.need_creds()?;
        let langs: Vec<String> = languages
            .iter()
            .filter_map(|l| lang::two_letter(l))
            .collect();
        if langs.is_empty() {
            return Err(EngineError::invalid(
                "language",
                "use a language code like en or eng",
            ));
        }
        let (core2, s2) = (core.clone(), s.clone());
        let target = blocking(move || core2.subtitle_target(&s2, item, media_source)).await?;
        let hash = {
            let path = target.path.clone();
            blocking(move || {
                Ok(std::fs::File::open(&path)
                    .and_then(|mut f| hash::moviehash(&mut f))
                    .ok()
                    .flatten())
            })
            .await?
        };
        let q = query_for(&target, hash, langs);
        let found = self.inner.api.search(&c, &q).await?;
        Ok(found
            .into_iter()
            .map(|f| Hit {
                id: SubId::of(&f).to_string(),
                found: f,
            })
            .collect())
    }

    async fn fetch(&self, id: &SubId) -> Result<Downloaded> {
        let c = self.need_creds()?;
        self.inner.api.download(&c, id.file_id).await
    }

    /// Downloads a subtitle and saves it for `item` (next to the media or in the engine folder,
    /// as the admin chose).
    pub async fn download(
        &self,
        core: &Core,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        id: &SubId,
    ) -> Result<Saved> {
        forbidden_unless_admin(s)?;
        let (core2, s2) = (core.clone(), s.clone());
        let target = blocking(move || core2.subtitle_target(&s2, item, media_source)).await?;
        let got = self.fetch(id).await?;
        let location = self.location();
        let (core3, id2) = (core.clone(), id.clone());
        let (path, location) = blocking(move || {
            core3.save_subtitle(
                &target,
                &id2.language,
                id2.hearing_impaired,
                id2.forced,
                &got.bytes,
                location,
            )
        })
        .await?;
        Ok(Saved {
            language: id.language.clone(),
            name: path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned(),
            location: location.as_str(),
        })
    }

    /// Saves a subtitle file somebody has, like one that was downloaded. OpenSubtitles need not be set up.
    pub async fn upload(
        &self,
        core: &Core,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        language: &str,
        bytes: Vec<u8>,
    ) -> Result<Saved> {
        forbidden_unless_admin(s)?;
        let ext = format_of(&bytes).ok_or_else(|| {
            EngineError::invalid("file", "this is no subtitle file (SRT, VTT or ASS)")
        })?;
        let location = self.location();
        let (core, s, lang) = (core.clone(), s.clone(), language.to_owned());
        let path = blocking(move || {
            let target = core.subtitle_target(&s, item, media_source)?;
            core.save_subtitle_as(&target, &lang, (false, false), ext, &bytes, location)
        })
        .await?;
        let name = path.file_name().and_then(|n| n.to_str());
        Ok(Saved {
            language: language.to_owned(),
            name: name.unwrap_or_default().to_owned(),
            location: location.as_str(),
        })
    }

    /// The subtitle itself (for `GET /Providers/Subtitles/Subtitles/{id}`).
    pub async fn bytes(&self, s: &Session, id: &SubId) -> Result<Vec<u8>> {
        forbidden_unless_admin(s)?;
        Ok(self.fetch(id).await?.bytes)
    }
}

/// What a text subtitle is, by its content: the name of a file says anything. Old files are not UTF-8.
fn format_of(bytes: &[u8]) -> Option<&'static str> {
    let text = match bytes {
        [0xff, 0xfe, ..] | [0xfe, 0xff, ..] => {
            let half = bytes
                .iter()
                .copied()
                .filter(|b| *b != 0)
                .collect::<Vec<u8>>();
            String::from_utf8_lossy(&half).into_owned()
        }
        _ if bytes.contains(&0) => return None,
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    let text = text.trim_start_matches(|c: char| !c.is_ascii_graphic());
    if text.starts_with("WEBVTT") {
        Some("vtt")
    } else if text.contains("[Script Info]") && text.contains("Dialogue:") {
        Some("ass")
    } else {
        // `00:00:01,000 --> 00:00:02,000`
        let timed = |l: &str| {
            l.split_once("-->")
                .is_some_and(|(a, b)| [a, b].iter().all(|t| t.matches(':').count() >= 1))
        };
        text.lines().any(timed).then_some("srt")
    }
}

fn query_for(t: &SubtitleTarget, hash: Option<String>, languages: Vec<String>) -> Query {
    Query {
        episode: t.episode,
        title: t.title.clone(),
        year: t.year,
        imdb: t.imdb.clone(),
        tmdb: t.tmdb.clone(),
        season: t.season,
        episode_no: t.episode_no,
        hash,
        languages,
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| EngineError::Io("task failed".into()))?
}
