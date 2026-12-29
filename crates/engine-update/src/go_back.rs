//! `go-back`: the administrator's way back, decided from what is really on the disk ([`Disk`]).

use std::path::Path;

use crate::disk::{Choice, Disk, schema_of, trial_of};
use crate::kept;
use crate::launcher::{Lock, MAX_STARTS, Opts, closed, lock, now_secs, settle, unnoted, up_state};
use crate::store::{self, Back, Layout, State};
use crate::version;

/// What `go-back` would do.
struct Way {
    /// Versions that are removed and not taken again.
    drops: Vec<String>,
    /// The copy that takes the place of the database; `None`: the database stays.
    copy: Option<String>,
    /// The version that runs next.
    next: String,
    /// The version whose database is replaced came up, so people may have used the server since.
    used: bool,
    /// The launcher is on this way already.
    begun: bool,
    /// Databases replaced earlier that go now.
    pushed_out: Vec<String>,
}

impl Way {
    fn words(&self) -> String {
        let mut out = match &self.copy {
            Some(c) if self.used => format!(
                "this puts the database back to the copy {c}: what people did after it is lost. The database of now stays as /config/{}.",
                kept::LAST
            ),
            Some(c) => format!(
                "this puts the database back to the copy {c}. The update never came up, so nothing people did is lost."
            ),
            None => "the database stays as it is.".to_owned(),
        };
        if self.copy.is_some() {
            for f in &self.pushed_out {
                out.push_str(&format!(
                    " Of the databases replaced before, {f} is deleted: only {} stay.",
                    kept::KEEP
                ));
            }
        }
        for v in &self.drops {
            out.push_str(&format!(" Version {v} is removed."));
        }
        if self.drops.is_empty() {
            out.push_str(" No version is removed.");
        }
        out.push_str(&format!(" Then version {} runs.", self.next));
        out
    }
}

/// Prepares the way back to before the last update, or (`to`) to a copy in `/config/backups`.
/// Without `yes` it only says what would happen.
///
/// # Errors
/// What it would do (without `yes`), or why it can not be done; nothing is changed then.
pub fn go_back(opts: &Opts, to: Option<&str>, yes: bool) -> Result<String, String> {
    let layout = Layout::new(&opts.config_dir);
    let _lock = match lock(&layout) {
        Lock::Held(f) => Some(f),
        Lock::Busy => {
            return Err("the server is running. Stop it first: docker compose stop".into());
        }
        Lock::Impossible(e) => {
            eprintln!(
                "swiftly-launcher: /config can not be locked ({e}). Make sure that the server is stopped"
            );
            None
        }
    };
    let unreadable = |e: std::io::Error| closed(&opts.config_dir, &e).log;
    let mut state = State::read(&layout).map_err(unreadable)?;
    // A version that came up counts as that, also when the launcher could not note it any more.
    let came_up = unnoted(&layout, &state);
    if yes {
        settle(&layout, &mut state);
    } else if let Some((v, schema)) = &came_up {
        up_state(&layout, &mut state, v, *schema);
    }
    let mut disk = Disk::look(&layout, opts, &state).map_err(unreadable)?;
    if let Some((v, _)) = &came_up {
        for f in disk.found.iter_mut().filter(|f| f.version == *v) {
            f.new = false;
        }
    }
    let mut way = match to {
        Some(name) => to_copy(opts, &disk, &state, name)?,
        None => undo(&layout, opts, &disk, &state)?,
    };
    if way.used {
        way.pushed_out = kept::would_go(&opts.config_dir);
    }
    if !yes {
        return Err(format!(
            "{} To do it, repeat the command with --yes",
            way.words()
        ));
    }
    if !way.begun {
        for v in &way.drops {
            state.mark_bad(v, store::GONE_BACK, now_secs());
        }
        if state
            .last
            .as_ref()
            .is_some_and(|l| way.drops.contains(&l.version))
        {
            state.last = None;
        }
        state.trying = None;
        // Without a version it is a plain restore: the engine says so.
        let version = way.drops.first().cloned().unwrap_or_default();
        state.back = way.copy.clone().map(|snapshot| Back {
            version,
            snapshot,
            staged: false,
            chosen: true,
            unused: !way.used,
        });
        let _ = std::fs::remove_file(layout.ready_file());
        crate::cut::step();
        // The record first: whatever is cut off after it, the next start goes on from there.
        state
            .save(&layout)
            .map_err(|e| format!("state.json can not be written: {e}"))?;
        for v in &way.drops {
            layout.discard(v);
        }
    }
    Ok(format!(
        "done: {} Start the server again: docker compose up -d",
        way.words()
    ))
}

/// The copy `name`, usable for sure.
fn copy_at(opts: &Opts, name: &str) -> Result<Option<u32>, String> {
    let file = opts.config_dir.join("backups").join(name);
    if name.contains('/') || name.contains('\\') || !file.is_file() {
        return Err(format!("there is no copy {name} in /config/backups"));
    }
    if opts.check_copy.is_some_and(|good| !good(&file)) {
        return Err(format!(
            "the copy {name} is damaged. Choose another one: go-back --to <file in /config/backups>"
        ));
    }
    Ok(schema_of(&file))
}

/// Who runs after `drops` are gone, on the database (or the copy) that `disk` has.
fn next(
    layout: &Path,
    disk: &Disk,
    state: &State,
    drops: &[String],
    copy: Option<&str>,
) -> Result<String, String> {
    let what = copy.map_or("the database".to_owned(), |c| format!("the copy {c}"));
    match disk.heir(state, drops) {
        Some(c) => {
            if let Choice::Download(v) = &c
                && disk.check_of(v) == Some(crate::disk::Check::Unreadable)
            {
                return Err(format!(
                    "version {v} in {} can not be read right now. Nothing was changed",
                    layout.display()
                ));
            }
            Ok(disk.version_of(&c).to_owned())
        }
        None => Err(format!(
            "no version here knows {what}: the image {} is too old for it. Put a newer image tag in your Compose file first. Nothing was changed",
            disk.image
        )),
    }
}

/// Back to before the most recent update, in whatever state that one is.
fn undo(layout: &Layout, opts: &Opts, disk: &Disk, state: &State) -> Result<Way, String> {
    // A way back is open: this is it.
    if let Some(b) = &state.back {
        let staged = opts.config_dir.join("restore-pending.db").is_file();
        let schema = if b.staged || staged {
            None
        } else {
            copy_at(opts, &b.snapshot)?
        };
        let there = if schema.is_some() {
            disk.with_copy(schema)
        } else {
            disk.clone()
        };
        // A plain copy was put back: no version goes for it.
        let drops: Vec<String> = Some(b.version.clone())
            .filter(|v| !v.is_empty())
            .into_iter()
            .collect();
        return Ok(Way {
            next: next(&layout.root, &there, state, &drops, Some(&b.snapshot))?,
            drops,
            copy: Some(b.snapshot.clone()),
            used: !b.unused,
            begun: true,
            pushed_out: Vec::new(),
        });
    }
    let way = |drops: Vec<String>, copy: Option<String>, used: bool| {
        let there = match &copy {
            Some(c) => disk.with_copy(copy_at(opts, c)?),
            None => disk.clone(),
        };
        Ok(Way {
            next: next(&layout.root, &there, state, &drops, copy.as_deref())?,
            drops,
            copy,
            used,
            begun: false,
            pushed_out: Vec::new(),
        })
    };
    // Its first start has begun and has no result.
    if let Some(t) = state.trying.as_ref()
        && let Some(f) = disk.found.iter().find(|f| f.version == t.version)
        && f.new
        && trial_of(layout, state, &t.version).is_some()
    {
        return way(vec![t.version.clone()], Some(t.snapshot.clone()), false);
    }
    // It waits for its first start: nothing has changed yet.
    let waiting: Vec<String> = disk
        .found
        .iter()
        .filter(|f| f.new && f.armed)
        .map(|f| f.version.clone())
        .collect();
    if !waiting.is_empty() {
        return way(waiting, None, false);
    }
    let Some(l) = &state.last else {
        return Err("no update was made inside this container. To put a copy back: go-back --to <file in /config/backups> --yes".into());
    };
    // Only while it is what runs here: a newer image has its own copies.
    let runs = version::newer(&l.version, &disk.image)
        && disk.found.iter().any(|f| !f.new && f.version == l.version)
        && !disk
            .found
            .iter()
            .any(|f| !f.new && version::newer(&f.version, &l.version));
    if !runs {
        return Err(format!(
            "the last update inside this container ({}) is not what runs here any more, the image {} is. To put a copy back: go-back --to <file in /config/backups> --yes",
            l.version, disk.image
        ));
    }
    way(
        vec![l.version.clone()],
        l.changed.then(|| l.snapshot.clone()),
        true,
    )
}

/// The update a copy was made for: `pre-update-<version>-<stamp>.db`.
fn made_for(name: &str) -> Option<String> {
    let rest = name.strip_prefix("pre-update-")?.strip_suffix(".db")?;
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let mut parts = rest.rsplitn(3, '-');
    let v = match (parts.next(), parts.next(), parts.next()) {
        (Some(time), Some(day), Some(v)) if digits(time, 6) && digits(day, 8) => v,
        _ => rest,
    };
    version::parse(v).map(|v| v.to_string())
}

/// Back to one copy: the newest version that opens it stays (or comes back), unless it is the one
/// that does not work here, or the copy is from right before it.
fn to_copy(opts: &Opts, disk: &Disk, state: &State, name: &str) -> Result<Way, String> {
    let name = format!("{}.db", name.trim_end_matches(".db"));
    let schema = copy_at(opts, &name)?
        .ok_or_else(|| format!("{name} is not a copy of the Swiftly database"))?;
    let there = disk.with_copy(Some(schema));
    let failing: Vec<String> = state
        .trying
        .iter()
        .map(|t| t.version.clone())
        .chain(state.back.iter().map(|b| b.version.clone()))
        .chain(
            disk.found
                .iter()
                .filter(|f| f.new && f.armed)
                .map(|f| f.version.clone()),
        )
        .chain(
            state
                .last
                .iter()
                .filter(|l| !l.settled && l.starts + 1 >= MAX_STARTS)
                .map(|l| l.version.clone()),
        )
        .collect();
    let from = made_for(&name).or_else(|| {
        let l = state.last.as_ref().filter(|l| l.snapshot == name)?;
        Some(l.version.clone())
    });
    let mut before = failing.clone();
    if let Some(from) = from {
        before.extend(
            disk.found
                .iter()
                .filter(|f| !f.new && !version::newer(&from, &f.version))
                .map(|f| f.version.clone()),
        );
    }
    let root = opts.config_dir.join("updates");
    let next = next(&root, &there, state, &before, Some(&name))
        .or_else(|_| next(&root, &there, state, &failing, Some(&name)))?;
    // What would be started instead of `next` has to go.
    let mut drops: Vec<String> = disk
        .found
        .iter()
        .filter(|f| {
            version::newer(&f.version, &next)
                && (failing.contains(&f.version) || before.contains(&f.version))
        })
        .map(|f| f.version.clone())
        .collect();
    drops.sort_by_key(|v| std::cmp::Reverse(version::parse(v)));
    Ok(Way {
        drops,
        copy: Some(name),
        next,
        used: true,
        begun: false,
        pushed_out: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_says_which_update_it_was_made_for() {
        let of = |n| made_for(n);
        assert_eq!(
            of("pre-update-0.2.0-20261222-010203.db").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            of("pre-update-0.2.0-beta.1-20261222-010203.db").as_deref(),
            Some("0.2.0-beta.1")
        );
        assert_eq!(of("pre-update-0.2.0.db").as_deref(), Some("0.2.0"));
        assert_eq!(of("engine-20261222-010203.db"), None);
    }
}
