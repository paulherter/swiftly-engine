//! The activity log (OPS-2): lines for sign-ins, play start and stop, administrator changes and
//! finished scans. A line never fails the action it describes. Without a store (`with_activity`
//! not called) lines are only sent to the live hub.

use std::sync::Arc;

use engine_domain::{
    ACTIVITY_NAME_MAX, ACTIVITY_OVERVIEW_MAX, ActivityEntry, ActivityQuery, ActivityRepo, Event,
    EventSink, Id, Result,
};

use crate::Core;
use crate::session::Session;

/// Most lines one page returns.
pub const ACTIVITY_MAX_LIMIT: u32 = 500;

/// No control characters, at most `max` characters.
fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// What one line says; the rest (time, id) the core fills in.
pub struct Line<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    pub overview: Option<&'a str>,
    /// `info`, `warning` or `error`.
    pub severity: &'a str,
    pub user: Option<Id>,
    pub item: Option<Id>,
}

impl Core {
    /// The activity store. Call right after construction.
    pub fn with_activity(mut self, repo: Arc<dyn ActivityRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.activity = Some(repo);
        }
        self
    }

    /// Writes one line and tells the live hub. Failures are logged, never returned.
    pub fn log_activity(&self, line: Line<'_>) {
        self.log_activity_with(line, None);
    }

    /// [`Core::log_activity`] with the facts a play line adds to the live event (not stored).
    pub(crate) fn log_activity_with(&self, line: Line<'_>, play: Option<engine_domain::PlayFacts>) {
        let severity = match line.severity {
            "warning" | "error" => line.severity,
            _ => "info",
        };
        let name = clean(line.name, ACTIVITY_NAME_MAX);
        let kind = clean(line.kind, 64);
        let overview = line
            .overview
            .map(|o| clean(o, ACTIVITY_OVERVIEW_MAX))
            .filter(|o| !o.is_empty());
        let entry = ActivityEntry {
            id: 0,
            at: self.now(),
            kind: kind.clone(),
            name: name.clone(),
            overview: overview.clone(),
            severity: severity.to_owned(),
            user_id: line.user,
            item_id: line.item,
        };
        if let Some(repo) = &self.inner.activity
            && let Err(e) = repo.add_activity(entry)
        {
            tracing::warn!(error = %e, "activity line not stored");
        }
        EventSink::emit(
            &self.inner.hub,
            Event::ActivityLog {
                text: name,
                severity: severity.to_owned(),
                kind,
                overview,
                item: line.item,
                user: line.user,
                play,
            },
        );
    }

    /// Administrator: the lines, newest first, and the number of all that match.
    pub fn activity(&self, s: &Session, mut q: ActivityQuery) -> Result<(Vec<ActivityEntry>, u64)> {
        self.require_admin(s)?;
        q.limit = q.limit.min(ACTIVITY_MAX_LIMIT);
        match &self.inner.activity {
            Some(repo) => repo.activity(&q),
            None => Ok((Vec::new(), 0)),
        }
    }

    /// A scan of `library` ended well: one line with the counters.
    pub fn log_scan_done(&self, library: Id, stats: &engine_domain::ScanStats) {
        let name = self
            .r()
            .libraries
            .get(library)
            .ok()
            .map_or_else(|| "library".to_owned(), |l| l.name);
        let overview = format!(
            "{} files, {} new, {} changed, {} missing, {} s",
            stats.files_seen,
            stats.items_added,
            stats.items_updated,
            stats.missing,
            stats.ms / 1000
        );
        self.log_activity(Line {
            kind: "LibraryScanCompleted",
            name: &format!("Scan of {name} finished"),
            overview: Some(&overview),
            severity: "info",
            user: None,
            item: None,
        });
    }

    /// Drops lines older than 90 days (called by the hourly sweep).
    pub(crate) fn prune_activity(&self, now: i64) {
        if let Some(repo) = &self.inner.activity {
            let _ = repo.prune_activity_before(now - engine_domain::ACTIVITY_KEEP_MS);
        }
    }
}
