//! Issues ("Problem melden", R8). The rights follow Seerr's `server/routes/issue.ts` and
//! `issueComment.ts`, checked here and not in the handlers:
//!
//! - Any issue right (create, view, manage) lets a user in; without it every call is `Forbidden`.
//! - Without view/manage a user sees only the issues they reported; somebody else's issue is
//!   `NotFound` (an id nobody may see does not exist).
//! - Create needs create or manage; only a manager may report on behalf of another user.
//! - Comment and resolve/reopen need create or manage, and the issue to be the user's own or the
//!   user to manage. A viewer who is not the owner is `Forbidden`.
//! - Delete: a manager, or the reporter while nobody else wrote a comment.
//! - A comment is edited by its author only, and deleted by its author or a manager.
//! - Somebody with an age limit does not see issues of titles above it, their own older ones included (`title_open`);
//!   managers see all they decide on.

use std::sync::Arc;

use engine_domain::issues::{
    Issue, IssueChange, IssueComment, IssueCounts, IssueFilter, IssueRepo, IssueStatus, IssueType,
    MAX_MESSAGE,
};
use engine_domain::requests::{RequestKind, RequestRights};
use engine_domain::{EngineError, Event, Id, Policy, Result};

use super::{Actor, Requests, new_id};

/// What a caller reports.
#[derive(Debug, Clone)]
pub struct NewIssue {
    pub kind: RequestKind,
    pub tmdb_id: i64,
    pub issue_type: IssueType,
    /// 0 = the whole title.
    pub season: u32,
    pub episode: u32,
    pub message: String,
    /// Report in the name of this user (managers only).
    pub on_behalf: Option<Id>,
}

/// An issue with its comments, oldest first.
#[derive(Debug, Clone)]
pub struct IssueView {
    pub issue: Issue,
    pub comments: Vec<IssueComment>,
}

/// A list question; `created_by` is honoured for those who see everybody's issues.
#[derive(Debug, Clone, Default)]
pub struct IssueQuery {
    pub status: Option<IssueStatus>,
    pub created_by: Option<Id>,
    pub by_modified: bool,
}

fn clean_message(m: &str) -> Result<String> {
    let m = m.trim();
    if m.is_empty() {
        return Err(EngineError::invalid("message", "write a few words"));
    }
    if m.chars().count() > MAX_MESSAGE {
        return Err(EngineError::invalid("message", "too long"));
    }
    Ok(m.to_owned())
}

impl Requests {
    /// Gives the service its issue storage (without it every issue call is `NotFound`).
    #[must_use]
    pub fn with_issues(mut self, repo: Arc<dyn IssueRepo>) -> Self {
        self.issues = Some(repo);
        self
    }

    fn issue_repo(&self) -> Result<&Arc<dyn IssueRepo>> {
        self.issues.as_ref().ok_or(EngineError::NotFound)
    }

    /// The rights of a caller who has any issue right at all.
    fn issue_rights(&self, a: &Actor) -> Result<RequestRights> {
        let r = self.rights(a)?;
        if r.create_issues() || r.view_issues() {
            Ok(r)
        } else {
            Err(EngineError::Forbidden)
        }
    }

    /// The age limit the caller's issues are read under; `None` for managers and without a limit.
    fn issue_limit(&self, a: &Actor, rights: &RequestRights) -> Result<Option<Policy>> {
        if rights.manage_issues() {
            return Ok(None);
        }
        let policy = self.c.users.get(a.id)?.map(|u| u.policy);
        Ok(policy.filter(Policy::limits_external_titles))
    }

    fn issue_open(&self, limit: Option<&Policy>, i: &Issue) -> Result<bool> {
        limit.map_or(Ok(true), |p| self.title_open(p, i.kind, Some(i.tmdb_id)))
    }

    /// An issue the caller may see, with the caller's rights.
    fn visible_issue(&self, a: &Actor, id: Id) -> Result<(Issue, RequestRights)> {
        let rights = self.issue_rights(a)?;
        let i = self.issue_repo()?.get(id)?;
        if i.user_id != a.id && !rights.view_issues() {
            return Err(EngineError::NotFound);
        }
        if !self.issue_open(self.issue_limit(a, &rights)?.as_ref(), &i)? {
            return Err(EngineError::NotFound);
        }
        Ok((i, rights))
    }

    fn view_of(&self, i: Issue) -> Result<IssueView> {
        let comments = self.issue_repo()?.comments(i.id)?;
        Ok(IssueView { issue: i, comments })
    }

    fn emit_issue(&self, issue: Id, change: IssueChange, comment: Option<Id>) {
        self.c.sink.emit(Event::IssueChanged {
            issue,
            change,
            comment,
        });
    }

    /// Every user's id for turning Seerr's numbers back into ids (those who manage issues).
    pub fn issue_user_ids(&self, a: &Actor) -> Result<Vec<Id>> {
        if !self.issue_rights(a)?.manage_issues() {
            return Err(EngineError::Forbidden);
        }
        Ok(self.c.users.list()?.into_iter().map(|u| u.id).collect())
    }

    /// The name of a user for the issue screens (empty for a deleted account).
    pub fn issue_user_name(&self, id: Id) -> String {
        self.c
            .users
            .get(id)
            .ok()
            .flatten()
            .map_or_else(String::new, |u| u.name)
    }

    /// Reports a problem. The title comes from TMDB (the title database must answer).
    pub async fn create_issue(&self, a: &Actor, n: NewIssue) -> Result<IssueView> {
        let rights = self.issue_rights(a)?;
        if !rights.create_issues() {
            return Err(EngineError::Forbidden);
        }
        let message = clean_message(&n.message)?;
        if n.tmdb_id <= 0 {
            return Err(EngineError::invalid("mediaId", "not valid"));
        }
        if n.kind == RequestKind::Movie && (n.season != 0 || n.episode != 0) {
            return Err(EngineError::invalid(
                "problemSeason",
                "a movie has no seasons",
            ));
        }
        if n.season > 10_000 || n.episode > 100_000 || (n.season == 0 && n.episode != 0) {
            return Err(EngineError::invalid(
                "problemEpisode",
                "an episode needs its season",
            ));
        }
        let owner = match n.on_behalf {
            Some(u) if u != a.id => {
                if !rights.manage_issues() {
                    return Err(EngineError::Forbidden);
                }
                self.c.users.get(u)?.ok_or(EngineError::NotFound)?.id
            }
            _ => a.id,
        };
        self.throttle_ask(a)?;
        if let Some(limit) = self.issue_limit(a, &rights)?
            && self.allowed_flags(&limit, &[(n.kind, n.tmdb_id)]).await != [true]
        {
            return Err(EngineError::NotFound);
        }
        let d = self.title(n.kind, n.tmdb_id).await?;
        let now = self.now();
        let issue = Issue {
            id: new_id(),
            user_id: owner,
            kind: n.kind,
            tmdb_id: n.tmdb_id,
            title: d.card.title.clone(),
            poster: d.card.poster.clone(),
            issue_type: n.issue_type,
            status: IssueStatus::Open,
            season: n.season,
            episode: n.episode,
            modified_by: None,
            created_at: now,
            updated_at: now,
        };
        let first = IssueComment {
            id: new_id(),
            issue_id: issue.id,
            user_id: owner,
            message,
            created_at: now,
            updated_at: now,
        };
        self.issue_repo()?.insert(&issue, &first)?;
        self.emit_issue(issue.id, IssueChange::Created, Some(first.id));
        Ok(IssueView {
            issue,
            comments: vec![first],
        })
    }

    /// The issues the caller may see, newest first, and how many there are in all.
    pub fn list_issues(
        &self,
        a: &Actor,
        q: &IssueQuery,
        skip: usize,
        take: usize,
    ) -> Result<(Vec<Issue>, usize)> {
        let rights = self.issue_rights(a)?;
        let user = if rights.view_issues() {
            q.created_by
        } else {
            match q.created_by {
                Some(u) if u != a.id => return Err(EngineError::Forbidden),
                _ => Some(a.id),
            }
        };
        let mut all = self.issue_repo()?.list(&IssueFilter {
            status: q.status,
            user,
            by_modified: q.by_modified,
        })?;
        if let Some(limit) = self.issue_limit(a, &rights)? {
            let mut open = Vec::new();
            for i in all {
                if self.issue_open(Some(&limit), &i)? {
                    open.push(i);
                }
            }
            all = open;
        }
        let total = all.len();
        Ok((all.into_iter().skip(skip).take(take).collect(), total))
    }

    /// Counts over what the caller may see.
    pub fn issue_counts(&self, a: &Actor) -> Result<IssueCounts> {
        let rights = self.issue_rights(a)?;
        if self.issue_limit(a, &rights)?.is_some() {
            let mut c = IssueCounts::default();
            for i in self
                .list_issues(a, &IssueQuery::default(), 0, usize::MAX)?
                .0
            {
                c.total += 1;
                match i.issue_type {
                    IssueType::Video => c.video += 1,
                    IssueType::Audio => c.audio += 1,
                    IssueType::Subtitles => c.subtitles += 1,
                    IssueType::Other => c.other += 1,
                }
                match i.status {
                    IssueStatus::Open => c.open += 1,
                    IssueStatus::Resolved => c.resolved += 1,
                }
            }
            return Ok(c);
        }
        self.issue_repo()?
            .counts((!rights.view_issues()).then_some(a.id))
    }

    pub fn issue(&self, a: &Actor, id: Id) -> Result<IssueView> {
        let (i, _) = self.visible_issue(a, id)?;
        self.view_of(i)
    }

    /// Own issue or manager, plus the create right: the common check of comment and status.
    fn issue_to_change(&self, a: &Actor, id: Id) -> Result<Issue> {
        let (i, rights) = self.visible_issue(a, id)?;
        if !rights.create_issues() || (i.user_id != a.id && !rights.manage_issues()) {
            return Err(EngineError::Forbidden);
        }
        Ok(i)
    }

    pub fn comment_issue(&self, a: &Actor, id: Id, message: &str) -> Result<IssueView> {
        let i = self.issue_to_change(a, id)?;
        let message = clean_message(message)?;
        let now = self.now();
        let c = IssueComment {
            id: new_id(),
            issue_id: i.id,
            user_id: a.id,
            message,
            created_at: now,
            updated_at: now,
        };
        self.issue_repo()?.add_comment(&c)?;
        self.emit_issue(i.id, IssueChange::Comment, Some(c.id));
        self.view_of(self.issue_repo()?.get(i.id)?)
    }

    /// Resolves or reopens. The same state again changes nothing and tells nobody.
    pub fn set_issue_status(&self, a: &Actor, id: Id, s: IssueStatus) -> Result<IssueView> {
        let i = self.issue_to_change(a, id)?;
        let changed = self.issue_repo()?.set_status(i.id, s, a.id, self.now())?;
        if changed {
            self.emit_issue(
                i.id,
                match s {
                    IssueStatus::Resolved => IssueChange::Resolved,
                    IssueStatus::Open => IssueChange::Reopened,
                },
                None,
            );
        }
        self.view_of(self.issue_repo()?.get(i.id)?)
    }

    pub fn delete_issue(&self, a: &Actor, id: Id) -> Result<()> {
        let (i, rights) = self.visible_issue(a, id)?;
        if !rights.create_issues() {
            return Err(EngineError::Forbidden);
        }
        if !rights.manage_issues() {
            let only_first = self.issue_repo()?.comments(i.id)?.len() <= 1;
            if i.user_id != a.id || !only_first {
                return Err(EngineError::Forbidden);
            }
        }
        self.issue_repo()?.delete(i.id)
    }

    /// A comment the caller may read: those who see its issue.
    pub fn issue_comment(&self, a: &Actor, id: Id) -> Result<IssueComment> {
        let rights = self.issue_rights(a)?;
        let c = self.issue_repo()?.comment(id)?;
        if c.user_id != a.id && !rights.view_issues() {
            return Err(EngineError::NotFound);
        }
        if let Some(limit) = self.issue_limit(a, &rights)?
            && !self.issue_open(Some(&limit), &self.issue_repo()?.get(c.issue_id)?)?
        {
            return Err(EngineError::NotFound);
        }
        Ok(c)
    }

    pub fn edit_issue_comment(&self, a: &Actor, id: Id, message: &str) -> Result<IssueComment> {
        let rights = self.issue_rights(a)?;
        let c = self.issue_comment(a, id)?;
        if !rights.create_issues() || c.user_id != a.id {
            return Err(EngineError::Forbidden);
        }
        let message = clean_message(message)?;
        self.issue_repo()?
            .edit_comment(c.id, &message, self.now())?;
        self.issue_repo()?.comment(c.id)
    }

    pub fn delete_issue_comment(&self, a: &Actor, id: Id) -> Result<()> {
        let rights = self.issue_rights(a)?;
        let c = self.issue_comment(a, id)?;
        if !rights.create_issues() || (c.user_id != a.id && !rights.manage_issues()) {
            return Err(EngineError::Forbidden);
        }
        self.issue_repo()?.delete_comment(c.id)
    }
}
