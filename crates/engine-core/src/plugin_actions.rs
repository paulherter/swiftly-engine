//! What a plugin may change. It never says whose or which: person and title are those of the event
//! it was told about, and the rules of the server hold as for everybody else.

use engine_domain::{EngineError, Id, ItemKind, ItemQuery, Result};

use crate::identity::{MAX_GENRE, MAX_GENRES, clean};
use crate::{Core, Session};

/// One change at a time: tags are counted and the names of collections read before one is made.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Tags of plugins on one title. They also leave as many places of [`MAX_GENRES`] free.
const MAX_TAGS: usize = 10;

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl Core {
    /// Marks the title for this one person, if they may see it.
    pub fn plugin_played(&self, user: Id, item: Id, played: bool) -> Result<()> {
        let user = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        if user.policy.is_disabled {
            return Err(EngineError::Forbidden);
        }
        self.set_played(&Session::of_user(user), item, played, None)?;
        Ok(())
    }

    /// Adds one tag, or takes one back that a plugin added. A tag that decides what somebody may
    /// see is not for plugins.
    pub fn plugin_tag(&self, item: Id, tag: &str, on: bool) -> Result<()> {
        // The same limits as for a tag by hand.
        let tag = &clean("tag", tag, MAX_GENRE, false)?;
        let s = self.service_session()?;
        let rules = self.r().users.list()?.into_iter().any(|u| {
            let p = &u.policy;
            p.blocked_tags
                .iter()
                .chain(&p.allowed_tags)
                .any(|t| same(t, tag))
        });
        if rules {
            return Err(EngineError::Forbidden);
        }
        let meta = self.inner.meta.as_ref().ok_or(EngineError::NotFound)?;
        self.visible_row(&s, item)?;
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        if on
            && (meta.values(item, "plugin_tag")?.len() >= MAX_TAGS
                || meta.values(item, "tag")?.len() >= MAX_GENRES - MAX_TAGS)
        {
            return Err(EngineError::invalid("tag", "too many"));
        }
        meta.plugin_tag(item, tag, on)?;
        Ok(())
    }

    /// Puts the title into the collection of this name or takes it out. When there is none it is
    /// made, if `one_more` says so.
    pub fn plugin_collection(
        &self,
        item: Id,
        name: &str,
        on: bool,
        one_more: &dyn Fn() -> bool,
    ) -> Result<()> {
        let s = self.service_session()?;
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        if !on {
            for (id, title) in self.collections_of(&s, item)? {
                if same(&title, name) {
                    self.remove_from_collection(&s, id, &[item])?;
                }
            }
            return Ok(());
        }
        let all = self.all_visible_rows(
            &s,
            ItemQuery {
                kinds: vec![ItemKind::Collection],
                ..ItemQuery::default()
            },
        )?;
        match all.iter().find(|c| same(&c.title, name)) {
            Some(c) => self.add_to_collection(&s, c.id, &[item]).map(|_| ()),
            None if !one_more() => Err(EngineError::Overloaded {
                retry_after: std::time::Duration::from_secs(3600),
            }),
            None => self.create_collection(&s, name, &[item]).map(|_| ()),
        }
    }
}
