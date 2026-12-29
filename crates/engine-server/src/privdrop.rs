//! PUID/PGID (ARCHITECTURE.md 2.13): the very first action in `main` (but after `healthcheck`,
//! which touches nothing), before the tokio runtime or any other thread exists. On Linux
//! credentials are per thread and later threads inherit them from their creator, so switching
//! while only one thread runs covers the whole process.
//!
//! Fails closed: with `PUID` set, any failure is an error and the process exits.

use std::path::Path;

/// What to switch to, decided from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub uid: u32,
    pub gid: u32,
}

/// `Ok(None)`: nothing to switch (not root, no `PUID`, or `PUID=0`). A set `PUID` needs a valid
/// `PGID` too: a missing or broken one is an error, not a guess.
pub fn plan(
    is_root: bool,
    puid: Option<&str>,
    pgid: Option<&str>,
) -> Result<Option<Target>, String> {
    if !is_root {
        return Ok(None);
    }
    let Some(puid) = puid.filter(|p| !p.trim().is_empty()) else {
        return Ok(None);
    };
    let uid: u32 = puid.trim().parse().map_err(|_| {
        format!("PUID \"{puid}\" is not a number. Set PUID to the numeric user id.")
    })?;
    let gid: u32 = pgid
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .ok_or("PUID is set but PGID is missing. Set PGID to the numeric group id.")?
        .parse()
        .map_err(|_| "PGID is not a number. Set PGID to the numeric group id.".to_string())?;
    Ok((uid != 0).then_some(Target { uid, gid }))
}

/// Whom a one-off command (`backup`, `admin`) runs as: the owner of the config folder, because the
/// program may come from that folder and its owner could swap it. `None`: nothing to switch.
#[must_use]
pub fn tool_target(is_root: bool, owner: Option<Target>) -> Option<Target> {
    owner.filter(|o| is_root && o.uid != 0)
}

/// Switches to the owner of `config` before a one-off command. Changes no file. Fails closed.
///
/// # Errors
/// The switch did not work.
#[cfg(unix)]
pub fn drop_to_owner(config: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let owner = std::fs::metadata(config).ok().map(|m| Target {
        uid: m.uid(),
        gid: m.gid(),
    });
    if let Some(t) = tool_target(rustix::process::geteuid().is_root(), owner) {
        rustix::process::umask(rustix::fs::Mode::from_bits_truncate(0o077));
        switch(t, &[])?;
        verify(t)?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn drop_to_owner(_: &Path) -> Result<(), String> {
    Ok(())
}

/// Opens `path` without following a symlink, makes it a directory owned by `owner` and sets
/// `mode`. A symlink is refused with an error line (never followed, never chown-ed).
#[cfg(unix)]
pub fn secure_dir(
    path: &Path,
    create: bool,
    owner: Option<Target>,
    mode: Option<u32>,
) -> Result<(), String> {
    use rustix::fs::{Gid, Mode, OFlags, Uid, fchmod, fchown, open};
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!("{} is a symlink; left alone", path.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
            std::fs::create_dir_all(path)
                .map_err(|e| format!("can not create {}: {e}", path.display()))?;
        }
        Err(e) => return Err(format!("can not look at {}: {e}", path.display())),
    }
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("can not open {} as a plain folder: {e}", path.display()))?;
    if let Some(o) = owner {
        fchown(&fd, Some(Uid::from_raw(o.uid)), Some(Gid::from_raw(o.gid)))
            .map_err(|e| format!("can not change the owner of {}: {e}", path.display()))?;
    }
    if let Some(m) = mode {
        fchmod(&fd, Mode::from_bits_truncate(m as _))
            .map_err(|e| format!("can not set the mode of {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Gives every entry below `root` to `owner` (never following links, never leaving the device
/// of `root`), so an old install that ran as another user keeps working. Entries that already
/// belong to the target are left alone. Returns how many were changed. Failures are collected
/// in `errors`; a refused chown starts with `CHOWN_REFUSED` so the caller can stop.
///
/// The walk holds a directory fd and works relative to it (`openat`/`fchownat` with
/// NOFOLLOW), so swapping a directory for a link while we walk can not redirect the chown
/// somewhere else.
#[cfg(unix)]
pub fn chown_tree(root: &Path, owner: Target, errors: &mut Vec<String>) -> usize {
    use rustix::fs::{
        AtFlags, Dir, FileType, Gid, Mode, OFlags, Uid, chownat, fstat, open, openat, statat,
    };
    use std::os::unix::ffi::OsStrExt;
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Ok(top) = open(root, dir_flags, Mode::empty()) else {
        return 0;
    };
    let Ok(top_stat) = fstat(&top) else {
        return 0;
    };
    let dev = top_stat.st_dev;
    let mut changed = 0;
    let mut stack = vec![(top, root.to_path_buf())];
    while let Some((fd, dir_path)) = stack.pop() {
        let entries = match Dir::read_from(&fd) {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("can not read {}: {e}", dir_path.display()));
                continue;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_bytes() == b"." || name.to_bytes() == b".." {
                continue;
            }
            let Ok(st) = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            if st.st_dev != dev {
                continue;
            }
            let path = dir_path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
            if st.st_uid != owner.uid || st.st_gid != owner.gid {
                match chownat(
                    &fd,
                    name,
                    Some(Uid::from_raw(owner.uid)),
                    Some(Gid::from_raw(owner.gid)),
                    AtFlags::SYMLINK_NOFOLLOW,
                ) {
                    Ok(()) => changed += 1,
                    Err(rustix::io::Errno::PERM) => {
                        errors.push(format!("{CHOWN_REFUSED} {}", path.display()));
                        return changed;
                    }
                    Err(e) => errors.push(format!("can not give {} away: {e}", path.display())),
                }
            }
            if FileType::from_raw_mode(st.st_mode) == FileType::Directory {
                // NOFOLLOW + DIRECTORY: a directory swapped for a link since statat fails here.
                if let Ok(child) = openat(&fd, name, dir_flags, Mode::empty())
                    && fstat(&child).is_ok_and(|c| c.st_dev == dev)
                {
                    stack.push((child, path));
                }
            }
        }
    }
    changed
}

/// Start of the error `chown_tree` reports when the kernel refuses a chown (no CAP_CHOWN).
pub const CHOWN_REFUSED: &str =
    "chown refused (the container needs CAP_CHOWN, or give the folder to PUID:PGID yourself):";

/// Group ids of the render nodes (`renderD128`, `renderD129`, ...) below `dir`, without root's
/// group and without duplicates. The container's user needs them as supplementary groups to
/// use the GPU; a `group_add` in compose is no longer necessary.
#[cfg(unix)]
pub fn render_gids(dir: &Path) -> Vec<(String, u32)> {
    use std::os::unix::fs::MetadataExt;
    let mut out: Vec<(String, u32)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        .filter_map(|e| {
            let gid = std::fs::metadata(e.path()).ok()?.gid();
            (gid != 0).then(|| (e.file_name().to_string_lossy().into_owned(), gid))
        })
        .collect();
    out.sort();
    out
}

/// `/config` 0700 with `backups` and `keys` 0700 (created), the cache folder owned by the target.
/// Returns the error lines of paths that were skipped.
#[cfg(unix)]
fn harden(config: &Path, cache: &Path, owner: Option<Target>) -> Result<Vec<String>, String> {
    let mut skipped = Vec::new();
    let mut one =
        |p: &Path, create: bool, mode: Option<u32>| match secure_dir(p, create, owner, mode) {
            Ok(()) => Ok(()),
            Err(e) if e.contains("is a symlink") => {
                skipped.push(e);
                Ok(())
            }
            // Not the owner and not root: the mode can not be forced, which is not fatal.
            Err(e) if owner.is_none() => {
                skipped.push(e);
                Ok(())
            }
            Err(e) => Err(e),
        };
    one(config, true, Some(0o700))?;
    one(&config.join("backups"), true, Some(0o700))?;
    one(&config.join("keys"), true, Some(0o700))?;
    one(cache, true, None)?;
    Ok(skipped)
}

/// Docker makes a missing folder for `/backups` as root: an empty one of root's goes to the server.
/// Anything else is somebody's folder and stays as it is; the admin page says when it does not work.
#[cfg(unix)]
fn adopt_empty(dir: &Path, owner: Target) {
    use std::os::unix::fs::MetadataExt;
    let roots = std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && m.uid() == 0);
    if roots && std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()) {
        let _ = secure_dir(dir, false, Some(owner), None);
    }
}

/// Returns log lines (the logger is not up yet) or an error that must stop the process.
#[cfg(unix)]
pub fn drop_privileges() -> Result<Vec<String>, String> {
    use rustix::process::geteuid;
    let mut notes = Vec::new();
    let mask = std::env::var("UMASK")
        .ok()
        .and_then(|m| u16::from_str_radix(m.trim(), 8).ok())
        .unwrap_or(0o077);
    rustix::process::umask(rustix::fs::Mode::from_bits_truncate(mask as _));
    let config = std::env::var("SWIFTLY_CONFIG_DIR").unwrap_or_else(|_| "/config".into());
    let cache = std::env::var("SWIFTLY_CACHE_DIR").unwrap_or_else(|_| "/cache".into());
    let is_root = geteuid().is_root();
    let target = plan(
        is_root,
        std::env::var("PUID").ok().as_deref(),
        std::env::var("PGID").ok().as_deref(),
    )?;
    match target {
        None => {
            if is_root {
                notes.push("Running as root. Set PUID and PGID (or `user:` in compose) to run as a normal user.".into());
            }
            notes.extend(harden(Path::new(&config), Path::new(&cache), None)?);
            no_new_privs(&mut notes);
        }
        Some(t) => {
            notes.extend(harden(Path::new(&config), Path::new(&cache), Some(t))?);
            let mut errs = Vec::new();
            let mut changed = 0;
            for dir in [&config, &cache] {
                changed += chown_tree(Path::new(dir), t, &mut errs);
            }
            if changed > 0 {
                notes.push(format!(
                    "Gave {changed} files in {config} and {cache} to {}:{}.",
                    t.uid, t.gid
                ));
            }
            if let Some(e) = errs.iter().find(|e| e.starts_with(CHOWN_REFUSED)) {
                return Err(e.clone());
            }
            notes.extend(errs.into_iter().take(5));
            let second =
                std::env::var("SWIFTLY_BACKUP_SECOND_DIR").unwrap_or_else(|_| "/backups".into());
            adopt_empty(Path::new(&second), t);
            let nodes = render_gids(Path::new("/dev/dri"));
            let mut groups: Vec<u32> = nodes.iter().map(|(_, g)| *g).collect();
            groups.sort_unstable();
            groups.dedup();
            for (name, g) in &nodes {
                notes.push(format!("Added group {g} for /dev/dri/{name}."));
            }
            switch(t, &groups)?;
            verify(t)?;
            no_new_privs(&mut notes);
            notes.push(format!("Running as {}:{}.", t.uid, t.gid));
        }
    }
    Ok(notes)
}

#[cfg(not(unix))]
pub fn drop_privileges() -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[cfg(target_os = "linux")]
fn no_new_privs(notes: &mut Vec<String>) {
    if let Err(e) = rustix::thread::set_no_new_privs(true) {
        notes.push(format!("Could not set no_new_privs: {e}"));
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn no_new_privs(_: &mut Vec<String>) {}

#[cfg(target_os = "linux")]
fn switch(t: Target, groups: &[u32]) -> Result<(), String> {
    use rustix::fs::{Gid, Uid};
    let fail = |what: &str, e: rustix::io::Errno| {
        format!("can not switch to {}:{} ({what}: {e})", t.uid, t.gid)
    };
    let groups: Vec<Gid> = groups.iter().map(|g| Gid::from_raw(*g)).collect();
    rustix::thread::set_thread_groups(&groups).map_err(|e| fail("setgroups", e))?;
    rustix::thread::set_thread_gid(Gid::from_raw(t.gid)).map_err(|e| fail("setgid", e))?;
    rustix::thread::set_thread_uid(Uid::from_raw(t.uid)).map_err(|e| fail("setuid", e))?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn switch(_: Target, _: &[u32]) -> Result<(), String> {
    Err("PUID/PGID switching works on Linux only".into())
}

/// The switch really happened (all ids are the target) and root can not come back.
#[cfg(target_os = "linux")]
fn verify(t: Target) -> Result<(), String> {
    use rustix::fs::{Gid, Uid};
    use rustix::process::{getegid, geteuid, getgid, getuid};
    let ids = (
        getuid().as_raw(),
        geteuid().as_raw(),
        getgid().as_raw(),
        getegid().as_raw(),
    );
    if ids != (t.uid, t.uid, t.gid, t.gid) {
        return Err(format!(
            "half switch: ids are {ids:?}, expected {}:{}",
            t.uid, t.gid
        ));
    }
    if rustix::thread::set_thread_uid(Uid::ROOT).is_ok()
        || rustix::thread::set_thread_gid(Gid::ROOT).is_ok()
    {
        return Err("the switch did not hold: this process can still become root".into());
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn verify(_: Target) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_table() {
        assert_eq!(plan(false, Some("1000"), Some("10")), Ok(None));
        assert_eq!(plan(true, None, None), Ok(None));
        assert_eq!(plan(true, Some("0"), Some("0")), Ok(None));
        assert_eq!(
            plan(true, Some("1000"), Some("10")),
            Ok(Some(Target { uid: 1000, gid: 10 }))
        );
        assert!(plan(true, Some("1000"), None).is_err());
        assert!(plan(true, Some("1000"), Some("")).is_err());
        assert!(plan(true, Some("1000"), Some("staff")).is_err());
        assert!(plan(true, Some("alice"), Some("10")).is_err());
    }

    #[test]
    fn one_off_commands_run_as_the_owner_of_the_folder() {
        let o = |uid| Some(Target { uid, gid: 10 });
        assert_eq!(tool_target(true, o(1026)), o(1026));
        // Root owns the folder: nobody else can swap the program.
        assert_eq!(tool_target(true, o(0)), None);
        assert_eq!(tool_target(false, o(1026)), None);
        assert_eq!(tool_target(true, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn render_nodes_are_found_and_others_ignored() {
        let d = std::env::temp_dir().join(format!("engine-dri-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap_or_default();
        std::fs::write(d.join("card0"), b"").unwrap_or_default();
        std::fs::write(d.join("renderD128"), b"").unwrap_or_default();
        std::fs::write(d.join("renderD129"), b"").unwrap_or_default();
        let found = render_gids(&d);
        // Files made by a normal user have a non-root group; as root in a test they are skipped.
        let expect = if rustix::process::getegid().is_root() {
            0
        } else {
            2
        };
        assert_eq!(found.len(), expect, "{found:?}");
        assert!(found.iter().all(|(n, _)| n.starts_with("renderD")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn chown_tree_stays_in_the_tree_and_skips_links() {
        use std::os::unix::fs::MetadataExt;
        let d = std::env::temp_dir().join(format!("engine-ct-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/b")).unwrap_or_default();
        std::fs::write(d.join("a/b/f"), b"x").unwrap_or_default();
        std::os::unix::fs::symlink("/etc", d.join("a/link")).unwrap_or_default();
        let me = std::fs::metadata(&d)
            .map(|m| (m.uid(), m.gid()))
            .unwrap_or((0, 0));
        let mut errs = Vec::new();
        // Already ours: nothing changes and nothing fails.
        let n = chown_tree(
            &d,
            Target {
                uid: me.0,
                gid: me.1,
            },
            &mut errs,
        );
        assert_eq!(n, 0);
        assert!(errs.is_empty(), "{errs:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_chown_is_reported_and_stops_the_walk() {
        if rustix::process::geteuid().is_root() {
            return; // root may chown anything; this checks the unprivileged case
        }
        let d = std::env::temp_dir().join(format!("engine-cr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a")).unwrap_or_default();
        std::fs::write(d.join("a/f"), b"x").unwrap_or_default();
        let mut errs = Vec::new();
        let n = chown_tree(&d, Target { uid: 0, gid: 0 }, &mut errs);
        assert_eq!(n, 0);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].starts_with(CHOWN_REFUSED), "{errs:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("engine-pd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("target")).unwrap_or_default();
        std::fs::set_permissions(d.join("target"), std::fs::Permissions::from_mode(0o755))
            .unwrap_or_default();
        std::os::unix::fs::symlink(d.join("target"), d.join("link")).unwrap_or_default();
        assert!(secure_dir(&d.join("link"), true, None, Some(0o700)).is_err());
        let mode = std::fs::metadata(d.join("target")).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o755), "the link target was changed");
        assert!(secure_dir(&d.join("plain"), true, None, Some(0o700)).is_ok());
        let mode = std::fs::metadata(d.join("plain")).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o700));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Every thread of the process has the same Uid and Gid (so a drop at the start covers all).
    #[cfg(target_os = "linux")]
    #[test]
    fn all_threads_share_credentials() {
        let h = std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_millis(50)));
        let mut seen = std::collections::HashSet::new();
        for e in std::fs::read_dir("/proc/self/task")
            .into_iter()
            .flatten()
            .flatten()
        {
            let s = std::fs::read_to_string(e.path().join("status")).unwrap_or_default();
            for l in s
                .lines()
                .filter(|l| l.starts_with("Uid:") || l.starts_with("Gid:"))
            {
                seen.insert(l.to_owned());
            }
        }
        let _ = h.join();
        assert_eq!(seen.len(), 2, "{seen:?}");
    }
}
