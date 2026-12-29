//! Drop import for music (D8): `POST /admin/music/import?library=<id>` takes a multipart body of a
//! zip and/or loose audio files, extracts them into a staging folder inside that music library and
//! starts the normal scan for the folder. Only audio files land; a name that leaves the folder, a
//! link, a file that is not audio or one that would break the size cap is refused and named in the
//! answer. `GET|PUT /admin/music/import` show and set the size cap.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, Multipart, State};
use axum::routing::get;
use engine_domain::{EngineError, Id, LibraryKind, SettingRepo};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Query};
use crate::{Entry, V1State, blocking};

const KEY: &str = "music.import_max_mb";
const DEFAULT_MB: u64 = 2048;
const MAX_ENTRIES: usize = 20_000;
/// The staging folders live below this name inside the library root.
const STAGING: &str = "Swiftly Import";

/// A folder the server may not write into (read-only mount, no rights) is a clear 409, not a 500.
fn folder_error(e: std::io::Error) -> ApiError {
    use std::io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem};
    ApiError(match e.kind() {
        ReadOnlyFilesystem | PermissionDenied => EngineError::Conflict {
            code: "music_folder_read_only",
            message: "Der Musikordner ist schreibgeschützt.".into(),
        },
        _ => EngineError::from(e),
    })
}

/// The settings store the size cap lives in (the server adds it as an extension).
#[derive(Clone)]
pub struct MusicImportSettings(pub Arc<dyn SettingRepo>);

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/music/apps-password",
            &["GET", "PUT"],
            get(apps_show).put(apps_save),
        ),
        (
            "/admin/music/import",
            &["GET", "PUT", "POST"],
            get(show)
                .put(save)
                .post(upload)
                // The cap is a setting: the body is counted while it streams in.
                .layer(DefaultBodyLimit::disable()),
        ),
    ]
}

/// Music apps may sign in with the person's normal password (a sealed copy is kept for it).
async fn apps_show(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session.clone();
    let on = blocking(&st.core, move |c| c.music_apps_password(&s)).await?;
    Ok(Json(json!({ "enabled": on })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AppsSave {
    enabled: bool,
}

async fn apps_save(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<AppsSave>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.set_music_apps_password(&s, b.enabled)).await?;
    Ok(Json(json!({ "enabled": b.enabled })))
}

type Cfg = Option<Extension<MusicImportSettings>>;

fn cap_mb(c: &Cfg) -> u64 {
    c.as_ref()
        .and_then(|Extension(c)| c.0.get(KEY).ok().flatten())
        .and_then(|v| v.as_u64())
        .filter(|m| *m > 0)
        .unwrap_or(DEFAULT_MB)
}

async fn admin(st: &V1State, a: &Authed) -> Result<(), ApiError> {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.require_admin(&s)).await
}

async fn show(State(st): State<V1State>, a: Authed, c: Cfg) -> Result<Json<Value>, ApiError> {
    admin(&st, &a).await?;
    Ok(Json(json!({ "maxMb": cap_mb(&c) })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Save {
    max_mb: u64,
}

async fn save(
    State(st): State<V1State>,
    a: Authed,
    c: Cfg,
    V1Json(b): V1Json<Save>,
) -> Result<Json<Value>, ApiError> {
    admin(&st, &a).await?;
    if b.max_mb == 0 || b.max_mb > 1_000_000 {
        return Err(ApiError(EngineError::invalid(
            "maxMb",
            "between 1 and 1000000",
        )));
    }
    let Some(Extension(c)) = c else {
        return Err(ApiError(EngineError::NotFound));
    };
    let now = st.core.now();
    tokio::task::spawn_blocking(move || c.0.set(KEY, json!(b.max_mb), now))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)?;
    Ok(Json(json!({ "maxMb": b.max_mb })))
}

#[derive(Deserialize)]
struct UploadQuery {
    library: Id,
}

#[derive(Default)]
struct Report {
    accepted: Vec<Value>,
    refused: Vec<Value>,
}

impl Report {
    fn ok(&mut self, name: &str, bytes: u64) {
        self.accepted.push(json!({ "name": name, "bytes": bytes }));
    }
    fn no(&mut self, name: &str, reason: &str) {
        self.refused.push(json!({ "name": name, "reason": reason }));
    }
}

fn is_audio(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| swiftly_naming::extension_kind(e) == swiftly_naming::FileKind::Audio)
}

/// A name that starts at a root (`/x`, `\\x`) or a drive (`C:x`, `C:/x`).
fn is_absolute_name(name: &str) -> bool {
    let b = name.as_bytes();
    name.starts_with('/')
        || name.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// A relative path made only of plain names, or `None` (absolute, `..`, a drive, a backslash).
fn safe_rel(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('\\') || name.contains('\0') || name.len() > 1024 {
        return None;
    }
    let mut out = PathBuf::new();
    for c in Path::new(name).components() {
        match c {
            Component::Normal(p) => {
                let s = p.to_str()?;
                if s.starts_with('.') {
                    return None;
                }
                out.push(p);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Writes at most `left` bytes of `src` to a new file; `Ok(None)` when it would be more.
fn write_new(dest: &Path, src: &mut impl Read, left: &mut u64) -> std::io::Result<Option<u64>> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            return Ok(Some(total));
        }
        if n as u64 > *left {
            drop(f);
            let _ = std::fs::remove_file(dest);
            return Ok(None);
        }
        *left -= n as u64;
        total += n as u64;
        f.write_all(&buf[..n])?;
    }
}

fn place(stage: &Path, rel: &str, src: &mut impl Read, left: &mut u64, rep: &mut Report) {
    let Some(rel_path) = safe_rel(rel) else {
        return rep.no(rel, "unsafe_path");
    };
    if !is_audio(rel) {
        return rep.no(rel, "not_audio");
    }
    match write_new(&stage.join(rel_path), src, left) {
        Ok(Some(n)) => rep.ok(rel, n),
        Ok(None) => rep.no(rel, "too_large"),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => rep.no(rel, "duplicate"),
        Err(_) => rep.no(rel, "write_failed"),
    }
}

fn unzip(stage: &Path, zip_name: &str, file: std::fs::File, left: &mut u64, rep: &mut Report) {
    let Ok(mut z) = zip::ZipArchive::new(file) else {
        return rep.no(zip_name, "unreadable_zip");
    };
    if z.len() > MAX_ENTRIES {
        return rep.no(zip_name, "too_many_entries");
    }
    for i in 0..z.len() {
        let Ok(mut e) = z.by_index(i) else {
            rep.no(&format!("{zip_name}#{i}"), "unreadable_zip");
            continue;
        };
        // zip 9 decodes names on demand; a name that is not valid text is skipped like a broken entry.
        let Ok(name) = e.name().map(|n| n.into_owned()) else {
            rep.no(&format!("{zip_name}#{i}"), "unreadable_zip");
            continue;
        };
        if e.is_dir() {
            continue;
        }
        // A link in the archive would let a later entry write through it.
        if e.unix_mode().is_some_and(|m| m & 0o170_000 == 0o120_000) {
            rep.no(&name, "link");
            continue;
        }
        // `enclosed_name` alone lets `/abs/x.mp3` through (stored as `abs/x.mp3`): an absolute
        // name or a drive letter is refused as written.
        if is_absolute_name(&name) || e.enclosed_name().is_none() {
            rep.no(&name, "unsafe_path");
            continue;
        }
        // The declared size is only a hint; the copy counts the real bytes.
        place(stage, &name, &mut e, left, rep);
    }
}

async fn upload(
    State(st): State<V1State>,
    a: Authed,
    c: Cfg,
    V1Query(q): V1Query<UploadQuery>,
    mut mp: Multipart,
) -> Result<Json<Value>, ApiError> {
    admin(&st, &a).await?;
    let cap = cap_mb(&c).saturating_mul(1024 * 1024);
    let s = a.session.clone();
    let lib = blocking(&st.core, move |c| c.library_for(&s, q.library)).await?;
    if lib.kind != LibraryKind::Music || !lib.music_enabled {
        return Err(ApiError(EngineError::invalid(
            "library",
            "this is not a music library",
        )));
    }
    let root = lib
        .roots
        .first()
        .cloned()
        .ok_or(ApiError(EngineError::NotFound))?;
    let (scan, folder) = (Arc::clone(&st.scan), root.clone());
    let ready = tokio::task::spawn_blocking(move || scan.ready(&folder)).await;
    if !ready.unwrap_or(false) {
        return Err(ApiError(EngineError::Offline { path: root }));
    }
    let mut tag = [0u8; 6];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut tag);
    let tag: String = tag.iter().map(|b| format!("{b:02x}")).collect();
    let stamp = st.core.now() / 1000;
    let rel_stage = format!("{STAGING}/{stamp}-{tag}");
    let stage = root.join(STAGING).join(format!("{stamp}-{tag}"));
    let tmp = root.join(STAGING).join(format!(".upload-{stamp}-{tag}"));
    tokio::fs::create_dir_all(&tmp)
        .await
        .map_err(folder_error)?;
    tokio::fs::create_dir_all(&stage)
        .await
        .map_err(folder_error)?;

    // 1. Stream every part to a temporary file, counting bytes against the cap.
    let mut parts: Vec<(String, PathBuf)> = Vec::new();
    let mut rep = Report::default();
    let mut received = 0u64;
    let mut n = 0usize;
    let result: Result<(), ApiError> = async {
        while let Some(mut field) = mp
            .next_field()
            .await
            .map_err(|_| ApiError(EngineError::invalid("body", "not a multipart upload")))?
        {
            let Some(name) = field.file_name().map(str::to_owned) else {
                continue;
            };
            n += 1;
            if n > MAX_ENTRIES {
                return Err(ApiError(EngineError::invalid("body", "too many files")));
            }
            let path = tmp.join(format!("part-{n}"));
            let mut f = tokio::fs::File::create(&path)
                .await
                .map_err(|e| ApiError(EngineError::from(e)))?;
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| ApiError(EngineError::invalid("body", "the upload broke off")))?
            {
                received += chunk.len() as u64;
                if received > cap {
                    return Err(ApiError(EngineError::Refused {
                        code: "import_too_large",
                        message: "Der Upload ist größer als das erlaubte Limit.".into(),
                        retry_after: None,
                    }));
                }
                tokio::io::AsyncWriteExt::write_all(&mut f, &chunk)
                    .await
                    .map_err(|e| ApiError(EngineError::from(e)))?;
            }
            parts.push((name, path));
        }
        Ok(())
    }
    .await;

    // 2. Sort the parts into the staging folder (blocking work).
    let stage2 = stage.clone();
    let tmp2 = tmp.clone();
    let done = if result.is_ok() {
        tokio::task::spawn_blocking(move || {
            let mut left = cap;
            for (name, path) in parts {
                let lower = name.to_lowercase();
                let Ok(mut f) = std::fs::File::open(&path) else {
                    rep.no(&name, "write_failed");
                    continue;
                };
                if lower.ends_with(".zip") {
                    unzip(&stage2, &name, f, &mut left, &mut rep);
                } else {
                    place(&stage2, &name, &mut f, &mut left, &mut rep);
                }
            }
            let _ = std::fs::remove_dir_all(&tmp2);
            // Nothing landed: no empty staging folder is left behind.
            if rep.accepted.is_empty() {
                let _ = std::fs::remove_dir_all(&stage2);
            }
            rep
        })
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))
    } else {
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        let _ = tokio::fs::remove_dir_all(&stage).await;
        Err(result.err().unwrap_or(ApiError(EngineError::NotFound)))
    };
    let rep = done?;
    let started = !rep.accepted.is_empty();
    if started {
        st.scan.trigger_paths(vec![stage]);
    }
    Ok(Json(json!({
        "library": lib.id,
        "folder": if started { Some(rel_stage) } else { None },
        "accepted": rep.accepted,
        "refused": rep.refused,
        "scanStarted": started,
    })))
}
