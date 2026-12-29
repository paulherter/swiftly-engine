//! Finds an old media server without the admin typing anything (IMP-4, R3 WP7): data folders that
//! were mounted read-only below the given roots (`/import/jellyfin`, `<config>/import/plex`, ...)
//! and servers answering on the same host (Jellyfin/Emby 8096, Plex 32400, also through
//! `host.docker.internal`). Only looks: no token, nothing written. Server probes use the same
//! address rules as the import itself.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Detected {
    /// `jellyfin`, `emby` or `plex`.
    pub source: String,
    /// `file` (a data folder) or `api` (a running server).
    pub mode: String,
    /// The database file (mode `file`) or the server address (mode `api`).
    pub location: String,
    pub version: Option<String>,
    pub name: Option<String>,
    /// Counts of people and titles when the database could be opened.
    pub users: Option<u32>,
    pub titles: Option<u32>,
    /// What the admin should know (an old version, a folder that needs the API).
    pub note: Option<String>,
    /// The server id of a Jellyfin folder (`data/device.txt`) or a running Jellyfin/Emby, as 32
    /// hex digits: what the admin can take over so the apps keep their saved server
    /// (reason: `PUT /admin/server-id` needs a plain id, not a path).
    pub server_id: Option<String>,
}

#[derive(Default)]
pub struct DetectOptions {
    /// Folders to look in (each is searched itself and one level down).
    pub folders: Vec<PathBuf>,
    /// Host names or addresses to try for running servers.
    pub hosts: Vec<String>,
    /// Ports to try on every host.
    pub ports: Vec<u16>,
    /// This server's own id and port: a probe that answers with this id, or that reaches this
    /// port on a loopback address, is the engine itself and is not listed as a source.
    pub own: OwnServer,
}

#[derive(Default, Clone)]
pub struct OwnServer {
    pub id: Option<String>,
    pub port: Option<u16>,
}

fn same_id(a: &str, b: &str) -> bool {
    let n = |s: &str| s.replace('-', "").to_lowercase();
    !a.is_empty() && n(a) == n(b)
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

impl DetectOptions {
    /// The usual places: `/import` plus the given folder, this host and the Docker host, 8096 and 32400.
    pub fn standard(extra: &[PathBuf], own: OwnServer) -> DetectOptions {
        let mut folders = vec![PathBuf::from("/import")];
        folders.extend(extra.iter().cloned());
        DetectOptions {
            folders,
            hosts: vec!["127.0.0.1".into(), "host.docker.internal".into()],
            ports: vec![8096, 32400],
            own,
        }
    }
}

/// Whether `path` is a database file `detect` would list (by its place below a data folder).
pub fn is_known_db_file(path: &Path) -> bool {
    let p = path.to_string_lossy().replace('\\', "/");
    JELLYFIN_DB
        .iter()
        .chain(PLEX_DB)
        .chain(EMBY_DB)
        .any(|n| p == *n || p.ends_with(&format!("/{n}")))
}

const JELLYFIN_DB: &[&str] = &["jellyfin.db", "data/jellyfin.db"];
const PLEX_DB: &[&str] = &[
    "com.plexapp.plugins.library.db",
    "Plug-in Support/Databases/com.plexapp.plugins.library.db",
    "Plex Media Server/Plug-in Support/Databases/com.plexapp.plugins.library.db",
    "Library/Application Support/Plex Media Server/Plug-in Support/Databases/com.plexapp.plugins.library.db",
];
const EMBY_DB: &[&str] = &["data/library.db", "library.db"];

fn first_file(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file() && !p.is_symlink())
}

fn dirs_of(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut sub: Vec<PathBuf> = rd
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !p.is_symlink())
            // Our own copies (`.staged-*`) are not another server.
            .filter(|p| {
                !p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            })
            .collect();
        sub.sort();
        v.extend(sub);
    }
    v
}

fn folders(roots: &[PathBuf]) -> Vec<Detected> {
    let mut out: Vec<Detected> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for root in roots {
        for d in dirs_of(root) {
            if let Some(f) = first_file(&d, JELLYFIN_DB) {
                let (users, titles, note) = match crate::probe_jellyfin(&f) {
                    Ok((u, t)) => (Some(u), Some(t), None),
                    Err(e) => (None, None, Some(e.to_string())),
                };
                push(
                    &mut out, &mut seen, f, "jellyfin", "file", users, titles, note,
                );
            }
            if let Some(f) = first_file(&d, PLEX_DB) {
                let (users, titles, note) = match crate::probe_plex_db(&f) {
                    Ok((u, t)) => (Some(u), Some(t), None),
                    Err(e) => (None, None, Some(e.to_string())),
                };
                push(&mut out, &mut seen, f, "plex", "file", users, titles, note);
            }
            // Jellyfin 10.7 to 10.10 keeps its items in a `library.db` too: with a `jellyfin.db` beside it, it is
            // not an Emby folder (the Jellyfin entry above reads the pair).
            if let Some(f) = first_file(&d, EMBY_DB)
                && !f
                    .parent()
                    .is_some_and(|dir| dir.join("jellyfin.db").is_file())
            {
                // Emby is read through its API (its own database layout is not read).
                let note = Some(
                    "Emby data folder found: Emby is imported through its address and an API key"
                        .to_owned(),
                );
                push(&mut out, &mut seen, f, "emby", "file", None, None, note);
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn push(
    out: &mut Vec<Detected>,
    seen: &mut Vec<PathBuf>,
    file: PathBuf,
    source: &str,
    mode: &str,
    users: Option<u32>,
    titles: Option<u32>,
    note: Option<String>,
) {
    if seen.contains(&file) {
        return;
    }
    seen.push(file.clone());
    out.push(Detected {
        source: source.into(),
        mode: mode.into(),
        location: file.display().to_string(),
        version: None,
        name: None,
        users,
        titles,
        note,
        server_id: (source == "jellyfin")
            .then(|| file.parent().and_then(read_device_txt))
            .flatten(),
    });
}

/// Jellyfin keeps its server id (`SystemId`) as one GUID in `data/device.txt` (10.8 to 10.11,
/// `Emby.Server.Implementations/Devices/DeviceId.cs`). Anything that is not a GUID is ignored.
pub fn read_device_txt(data_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data_dir.join("device.txt")).ok()?;
    // Real installs can start the file with a UTF-8 byte order mark, which `trim` keeps.
    normalize_id(text.trim().trim_start_matches('\u{feff}'))
}

/// 32 lowercase hex digits, or `None` when `text` is not a GUID.
pub fn normalize_id(text: &str) -> Option<String> {
    let n: String = text.replace('-', "").to_lowercase();
    (n.len() == 32 && n.chars().all(|c| c.is_ascii_hexdigit())).then_some(n)
}

fn servers(opts: &DetectOptions) -> Vec<Detected> {
    let own = &opts.own;
    let jobs: Vec<String> = opts
        .hosts
        .iter()
        .flat_map(|h| opts.ports.iter().map(move |p| (h, *p)))
        .filter(|(h, p)| !(is_loopback(h) && own.port == Some(*p)))
        .map(|(h, p)| format!("http://{h}:{p}"))
        .collect();
    let mut found: Vec<(usize, Detected)> = Vec::new();
    std::thread::scope(|s| {
        let handles: Vec<_> = jobs
            .iter()
            .enumerate()
            .map(|(i, url)| s.spawn(move || (i, probe_one(url, own.id.as_deref()))))
            .collect();
        for h in handles {
            if let Ok((i, Some(d))) = h.join() {
                found.push((i, d));
            }
        }
    });
    found.sort_by_key(|(i, _)| *i);
    found.into_iter().map(|(_, d)| d).collect()
}

fn probe_one(url: &str, own_id: Option<&str>) -> Option<Detected> {
    if let Ok(p) = crate::probe_server(url) {
        if own_id.is_some_and(|id| same_id(&p.server_id, id)) {
            return None;
        }
        return Some(Detected {
            source: p.flavor.label().into(),
            mode: "api".into(),
            location: url.into(),
            version: Some(p.version),
            name: Some(p.server_name),
            users: None,
            titles: None,
            note: Some("needs an administrator API key".into()),
            server_id: normalize_id(&p.server_id),
        });
    }
    if let Ok(p) = crate::probe_plex_server(url) {
        return Some(Detected {
            source: "plex".into(),
            mode: "api".into(),
            location: url.into(),
            version: Some(p.version),
            name: None,
            users: None,
            titles: None,
            note: Some("needs the admin's Plex token".into()),
            server_id: None,
        });
    }
    None
}

/// Folders first (they need no secret), then running servers.
pub fn detect(opts: &DetectOptions) -> Vec<Detected> {
    let mut all = folders(&opts.folders);
    all.extend(servers(opts));
    all
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::read_device_txt;

    #[test]
    fn device_txt_with_a_byte_order_mark_still_gives_the_server_id() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("device.txt"),
            "\u{feff}0A1B2C3D-4e5f-6071-8293-a4b5c6d7e8f9\r\n",
        )
        .unwrap();
        assert_eq!(
            read_device_txt(dir.path()).as_deref(),
            Some("0a1b2c3d4e5f60718293a4b5c6d7e8f9")
        );
    }
}
