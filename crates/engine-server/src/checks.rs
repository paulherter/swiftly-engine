//! Start checks with plain fix lines (ZC-01..08, 10, 48). Each problem says what is wrong and
//! the one thing to do about it; the same lines go to the log, `/health` and `/swiftly/v1/system`.

use std::path::Path;

use swiftly_proto::v1::{Problem, Severity};

use crate::config::Config;

pub fn problem(
    id: &str,
    severity: Severity,
    message: impl Into<String>,
    fix: impl Into<String>,
) -> Problem {
    Problem {
        id: id.into(),
        severity,
        message: message.into(),
        fix: fix.into(),
    }
}

/// Can a file be created and removed in `dir`?
pub fn writable(dir: &Path) -> bool {
    write_test(dir).is_ok()
}

fn write_test(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    let done = std::fs::write(&probe, b"x");
    let _ = std::fs::remove_file(&probe);
    done
}

/// Free bytes for unprivileged users on the filesystem of `path`.
#[cfg(unix)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(path).ok()?;
    Some(s.f_bavail.saturating_mul(s.f_frsize))
}

#[cfg(not(unix))]
pub fn free_bytes(_: &Path) -> Option<u64> {
    None
}

/// Are the errors about something that passes (no room, no rights, a lock) and not about this
/// version of the server?
pub fn passing(problems: &[Problem]) -> bool {
    const WORDS: [&str; 9] = [
        "disk is full",
        "no space left",
        "disk quota",
        "database is locked",
        "database is busy",
        "readonly database",
        "read-only file system",
        "permission denied",
        "disk i/o error",
    ];
    let mut errors = problems.iter().filter(|p| p.severity == Severity::Error);
    errors.any(|p| {
        let text = p.message.to_lowercase();
        matches!(p.id.as_str(), "config_not_writable" | "disk_space_low")
            || WORDS.iter().any(|w| text.contains(w))
    })
}

/// A file path, or a bare name found in PATH.
fn is_executable_file(p: &Path) -> bool {
    if p.components().count() > 1 {
        return p.is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(p).is_file()))
}

pub fn run(cfg: &Config) -> Vec<Problem> {
    use Severity::{Error, Warning};
    let mut out = Vec::new();
    let _ = std::fs::create_dir_all(&cfg.config_dir);
    let written = write_test(&cfg.config_dir);
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    if matches!(&written, Err(e) if matches!(e.kind(), StorageFull | QuotaExceeded)) {
        out.push(problem(
            "disk_space_low",
            Error,
            format!(
                "The disk with the settings folder {} is full.",
                cfg.config_dir.display()
            ),
            "Free some disk space where /config lives. The server then starts by itself.",
        ));
    } else if written.is_err() {
        out.push(problem(
            "config_not_writable",
            Error,
            format!("The settings folder {} is not writable.", cfg.config_dir.display()),
            "Give the container's user (PUID/PGID, or `user:` in compose) write access to the folder you mount at /config.",
        ));
    } else if let Some(free) = free_bytes(&cfg.config_dir) {
        let mb = free / (1024 * 1024);
        if mb < cfg.min_free_mb / 10 {
            out.push(problem(
                "disk_space_low",
                Error,
                format!(
                    "Only {mb} MB are free for the settings folder; the database could be damaged."
                ),
                "Free some disk space where /config lives. The server then starts by itself.",
            ));
        } else if mb < cfg.min_free_mb {
            out.push(problem(
                "disk_space_low",
                Warning,
                format!("Only {mb} MB are free for the settings folder."),
                "Free some disk space where /config lives.",
            ));
        }
    }
    let _ = std::fs::create_dir_all(&cfg.cache_dir);
    if !writable(&cfg.cache_dir) {
        out.push(problem(
            "cache_not_writable",
            Warning,
            format!(
                "The cache folder {} is not writable; covers and thumbnails are off.",
                cfg.cache_dir.display()
            ),
            "Give the container's user write access to the folder you mount at /cache.",
        ));
    }
    match std::fs::read_dir(&cfg.media_dir) {
        Err(_) => out.push(problem(
            "media_unreadable",
            Warning,
            format!(
                "The media folder {} can not be read.",
                cfg.media_dir.display()
            ),
            "Mount your media at /media (read-only is fine) and let the container's user read it.",
        )),
        Ok(mut it) => {
            if it.next().is_none() {
                out.push(problem(
                    "media_empty",
                    Warning,
                    format!("The media folder {} is empty.", cfg.media_dir.display()),
                    "Mount your media at /media, one folder per library (for example Movies and TV).",
                ));
            }
        }
    }
    if !is_executable_file(&cfg.ffprobe) {
        out.push(problem(
            "ffprobe_missing",
            Warning,
            format!(
                "ffprobe was not found at {}; files can not be read.",
                cfg.ffprobe.display()
            ),
            "Use the official image, or set SWIFTLY_FFPROBE to the ffprobe path.",
        ));
    }
    if !is_executable_file(&cfg.ffmpeg) {
        out.push(problem(
            "ffmpeg_missing",
            Warning,
            format!(
                "ffmpeg was not found at {}; thumbnails and conversion are off.",
                cfg.ffmpeg.display()
            ),
            "Use the official image, or set SWIFTLY_FFMPEG to the ffmpeg path.",
        ));
    }
    // Every render node (multi-GPU hosts use renderD129 and up).
    for entry in std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("renderD") {
            continue;
        }
        let path = entry.path();
        if std::fs::File::open(&path).is_err() {
            let gid = node_gid(&path);
            out.push(problem(
                "gpu_no_access",
                Warning,
                format!("The graphics device {} is there but this user may not use it.", path.display()),
                format!("Add the render group to the container (`group_add: [\"{gid}\"]` in compose, or start as root with PUID/PGID so it is added for you); until then conversion runs on the CPU."),
            ));
            break;
        }
    }
    out
}

#[cfg(unix)]
fn node_gid(path: &Path) -> u32 {
    std::fs::metadata(path)
        .map(|m| std::os::unix::fs::MetadataExt::gid(&m))
        .unwrap_or(0)
}

#[cfg(not(unix))]
fn node_gid(_: &Path) -> u32 {
    0
}

/// One line per problem for the log and the plain `/health` text.
pub fn line(p: &Problem) -> String {
    format!("[{}] {} {}", p.id, p.message, p.fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwritable_config_is_an_error_with_a_fix() {
        let cfg = Config {
            config_dir: "/proc/swiftly-nope".into(),
            cache_dir: std::env::temp_dir(),
            media_dir: std::env::temp_dir(),
            ..Config::default()
        };
        let p = run(&cfg);
        let e = p.iter().find(|p| p.id == "config_not_writable");
        assert!(e.is_some_and(|p| p.severity == Severity::Error && !p.fix.is_empty()));
    }
}

#[cfg(test)]
mod passing_tests {
    use super::*;

    #[test]
    fn a_full_disk_passes_and_a_failed_migration_does_not() {
        let e = |id: &str, m: &str| vec![problem(id, Severity::Error, m, "")];
        assert!(passing(&e("disk_space_low", "")));
        let open = |m| passing(&e("database_open_failed", m));
        assert!(open("migration 53 failed: database or disk is full"));
        assert!(!open("migration 53 failed: malformed JSON"));
        assert!(!passing(&[problem(
            "disk_space_low",
            Severity::Warning,
            "",
            ""
        )]));
    }
}
