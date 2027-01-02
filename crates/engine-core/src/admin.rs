//! First-run setup, admin checks and delta sync (SECURITY.md 2.17, ARCHITECTURE.md 2.7a).

use engine_domain::{EngineError, NewUser, Policy, Result, SyncBatch, SyncPos, User};

use crate::{Core, Session};

impl Core {
    /// True while no administrator exists: setup mode.
    pub fn setup_required(&self) -> Result<bool> {
        Ok(!self
            .r()
            .users
            .list()?
            .iter()
            .any(|u| u.policy.is_administrator))
    }

    /// Creates the first administrator. After that it is `NotFound`, as if the route did not
    /// exist. One lock makes parallel calls create exactly one admin (SEC-62).
    pub fn create_first_admin(&self, name: &str, password: &str) -> Result<User> {
        let _guard = self
            .inner
            .setup_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if !self.setup_required()? {
            return Err(EngineError::NotFound);
        }
        let name = name.trim();
        if name.is_empty() || name.chars().count() > engine_auth::password::MAX_USERNAME_CHARS {
            return Err(EngineError::invalid("username", "use 1 to 128 characters"));
        }
        engine_auth::check_new_password(password)?;
        let user = self.r().users.create(NewUser {
            name: name.to_owned(),
            password_hash: Some(engine_auth::hash_password(password)?),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: self.now(),
        })?;
        if let Some(h) = user.password_hash.as_deref() {
            self.vault_remember(user.id, password, h);
        }
        Ok(user)
    }

    /// [`Core::create_first_admin`] for `SWIFTLY_ADMIN_USER`, remembering that this password came
    /// from the environment: a later import that finds this user keeps their old password.
    pub fn create_first_admin_from_env(&self, name: &str, password: &str) -> Result<User> {
        let user = self.create_first_admin(name, password)?;
        self.settings().set_string(
            crate::settings::Key::BootstrapPasswordUser,
            &user.id.to_string(),
            self.now(),
        )?;
        Ok(user)
    }

    /// Forgets the environment password mark once `user` chose a password on purpose.
    pub(crate) fn password_chosen(&self, user: engine_domain::Id) -> Result<()> {
        // Who came from another server has an answer of this one now, also when it was taken away again: the old server is
        // not asked about them any more. Without a password they still wait for one.
        let moved = |u: &engine_domain::User| u.auth_provider == engine_domain::model::MOVED;
        if self.r().users.get(user)?.as_ref().is_some_and(moved) {
            let waits = engine_domain::model::INVITED;
            self.r().users.set_auth_provider(user, waits)?;
        }
        let key = crate::settings::Key::BootstrapPasswordUser;
        if self.settings().get_string(key)? == user.to_string() {
            self.settings().reset(key)?;
        }
        Ok(())
    }

    /// True while the first-run wizard is open (the first admin exists, `complete` not called yet).
    pub fn setup_pending(&self) -> Result<bool> {
        self.settings().get_bool(crate::settings::Key::SetupPending)
    }

    pub fn set_setup_pending(&self, on: bool) -> Result<()> {
        self.settings()
            .set_bool(crate::settings::Key::SetupPending, on, self.now())
    }

    /// A backup left the server or came back, or its recovery code was shown: who, and what.
    pub fn note_backup(&self, s: &Session, what: &str) {
        self.audit(s, "backup", &what);
    }

    /// The server's own TMDB key was saved or removed: who did it, never the key.
    pub fn note_tmdb_key(&self, s: &Session, what: &str) {
        self.audit(s, "tmdb key", &what);
    }

    /// A plugin came, went or changed: who did it, and what.
    pub fn note_plugin(&self, s: &Session, what: &str) {
        self.audit(s, "plugin", &what);
    }

    /// Writes one log line for a change an administrator made (a setting, a person): who, from
    /// which device, and what. Without it a switch that flipped cannot be traced to anyone.
    pub fn audit(&self, s: &Session, area: &str, change: &dyn std::fmt::Debug) {
        tracing::info!(
            user = %s.user.name,
            device = %s.device.name,
            app = %s.device.app,
            ip = s.device.last_ip.as_deref().unwrap_or("-"),
            area,
            change = ?change,
            "admin change"
        );
        let (kind, name) = match area {
            "create user" => ("UserCreated", format!("User created: {change:?}")),
            "delete user" => ("UserDeleted", format!("User deleted: {change:?}")),
            "policy" => ("UserPolicyUpdated", format!("Policy changed: {change:?}")),
            _ => ("AdminChange", format!("{area}: {change:?}")),
        };
        self.log_activity(crate::activity::Line {
            kind,
            name: &name,
            overview: Some(&format!(
                "{} on {} ({})",
                s.user.name, s.device.name, s.device.app
            )),
            severity: "info",
            user: Some(s.user.id),
            item: None,
        });
    }

    /// Takes over the server id of an old Jellyfin (`PUT /admin/server-id`). Only while no other
    /// device than the administrator's own session has ever signed in: an id never changes under
    /// running apps (reason: every sign-in, also the admin's own in the web,
    /// makes a device row, so the caller's own device cannot count). The id counts at once.
    pub fn set_server_id(&self, s: &Session, id: engine_domain::Id) -> Result<()> {
        self.require_admin(s)?;
        let others = self
            .r()
            .devices
            .list_seen_since(0)?
            .iter()
            .filter(|d| d.id != s.device.id)
            .count();
        if others > 0 {
            return Err(EngineError::Conflict {
                code: "server_id_locked",
                message: "Die Server-ID kann nicht mehr geändert werden: Es haben sich schon \
                          Geräte angemeldet, und ihre Apps würden Swiftly sonst nicht mehr \
                          wiedererkennen. Die ID lässt sich nur vor der ersten Anmeldung \
                          übernehmen."
                    .into(),
            });
        }
        self.r().settings.set(
            "server_id",
            serde_json::Value::String(id.to_string()),
            self.now(),
        )?;
        self.reload_server_id()
    }

    /// `Forbidden` unless the session is an administrator.
    pub fn require_admin(&self, s: &Session) -> Result<()> {
        // A PIN session is never an administrator session (SEC-15).
        if s.is_admin() {
            Ok(())
        } else {
            Err(EngineError::Forbidden)
        }
    }

    /// Delta sync for the signed-in user (`GET /swiftly/v1/sync`). `CursorExpired` means: drop
    /// the cache and start again without a cursor.
    pub fn sync(&self, s: &Session, since: Option<SyncPos>, limit: u32) -> Result<SyncBatch> {
        let mut b = self
            .r()
            .sync
            .changes(s.user.id, since, limit.clamp(1, 1000))?;
        self.drop_hidden(&mut b.changes)?;
        let again = self.now() - engine_domain::WATCHED_AGAIN_MS;
        for c in &mut b.changes {
            if let engine_domain::SyncChange::UserData { item, data } = c
                && data.played
                && data.position_ms > 0
                && let Some(row) = self.r().items.by_id(*item)?
            {
                *data = data.clone().one_state(row.kind, again);
            }
        }
        // What is hidden is decided at the start of the server. A cursor from an earlier start may
        // belong to a client that still shows those libraries: it hears once that they are gone.
        if since.is_some_and(|p| p.generation != b.next.generation) {
            let gone = self
                .hidden_libraries()
                .into_iter()
                .filter(|id| s.user.policy.can_see_library(*id))
                .map(|id| engine_domain::SyncChange::LibraryRemoved { id });
            b.changes.extend(gone);
        }
        Ok(b)
    }

    /// Takes the rows of libraries shown to nobody out of a sync page; its cursor stays.
    /// Removals stay in: they only make a client forget.
    fn drop_hidden(&self, changes: &mut Vec<engine_domain::SyncChange>) -> Result<()> {
        use engine_domain::SyncChange as C;
        let hidden = self.hidden_libraries();
        if hidden.is_empty() {
            return Ok(());
        }
        let mut asked: Vec<engine_domain::Id> = changes
            .iter()
            .filter_map(|c| match c {
                C::UserData { item, .. } => Some(*item),
                _ => None,
            })
            .collect();
        asked.sort_unstable();
        asked.dedup();
        let mut gone = std::collections::HashSet::new();
        for part in asked.chunks(500) {
            for (id, row) in self.r().items.by_ids(part)? {
                if hidden.contains(&row.library_id) {
                    gone.insert(id);
                }
            }
        }
        changes.retain(|c| match c {
            C::Item(row) => !hidden.contains(&row.library_id),
            C::Library(l) => !hidden.contains(&l.id),
            C::UserData { item, .. } => !gone.contains(item),
            C::ItemRemoved { .. } | C::LibraryRemoved { .. } => true,
            // A kind this place does not know could name something hidden: it stays out.
            _ => false,
        });
        Ok(())
    }

    /// The library for an id, only when the user may see it (else `NotFound`).
    pub fn library_for(
        &self,
        s: &Session,
        id: engine_domain::Id,
    ) -> Result<engine_domain::Library> {
        if !s.user.policy.can_see_library(id) {
            return Err(EngineError::NotFound);
        }
        self.r().libraries.get(id)
    }
}

impl Core {
    /// Where `sync` stands for this user now: the start cursor of a live socket.
    pub fn sync_head(&self, s: &Session) -> Result<SyncPos> {
        self.r().sync.position(s.user.id)
    }
}
