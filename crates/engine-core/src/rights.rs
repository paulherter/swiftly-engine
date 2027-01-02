//! The user rights beyond the basics (Jellyfin `UserPolicy`): sign-in rules (remote access,
//! schedule, device, session limit, lockout), the playback time window, tags and item deletion.
//! The pure rules live on `engine_domain::Policy`; this file feeds them with the clock, the
//! devices and the files.

use engine_domain::{
    EngineError, FileKind, Id, ItemKind, ItemQuery, ItemRow, Policy, Result, User,
};

use crate::settings::Key;
use crate::{Core, Place, Session};

/// Devices seen within this time count as "active sessions" for `max_active_sessions`.
const ACTIVE_SESSION_MS: i64 = 30 * 60_000;
/// Key of the per-account entry in the failed-login map (no client address has this form).
const ACCOUNT_KEY: &str = "*";
const LOCK_MS: i64 = 15 * 60_000;

/// A resolved time zone.
enum Zone {
    Fixed(i64),
    /// European zone by the EU summer-time rule (the standard offset in hours).
    Eu(i64),
    Iana(tz::TimeZone),
}

fn resolve_zone(zone: &str) -> Option<Zone> {
    let z = zone.trim();
    let lower = z.to_ascii_lowercase();
    if matches!(lower.as_str(), "utc" | "gmt" | "etc/utc" | "z") {
        return Some(Zone::Fixed(0));
    }
    if let Some(off) = fixed_offset(&lower) {
        return Some(Zone::Fixed(off));
    }
    // The system's zone database (the Docker image installs `tzdata`).
    let plain = !z.is_empty()
        && !z.starts_with('/')
        && !z.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        && z.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-'));
    if plain
        && let Ok(bytes) = std::fs::read(std::path::Path::new("/usr/share/zoneinfo").join(z))
        && let Ok(tz) = tz::TimeZone::from_tz_data(&bytes)
    {
        return Some(Zone::Iana(tz));
    }
    // Without a zone database the built-in European table still works.
    match z {
        "Europe/London" | "Europe/Dublin" | "Europe/Lisbon" => Some(Zone::Eu(0)),
        "Europe/Athens" | "Europe/Helsinki" | "Europe/Kyiv" | "Europe/Kiev"
        | "Europe/Bucharest" | "Europe/Sofia" | "Europe/Riga" | "Europe/Tallinn"
        | "Europe/Vilnius" => Some(Zone::Eu(2)),
        "Europe/Berlin" | "Europe/Paris" | "Europe/Madrid" | "Europe/Rome" | "Europe/Vienna"
        | "Europe/Zurich" | "Europe/Amsterdam" | "Europe/Brussels" | "Europe/Prague"
        | "Europe/Warsaw" | "Europe/Stockholm" | "Europe/Oslo" | "Europe/Copenhagen"
        | "Europe/Budapest" => Some(Zone::Eu(1)),
        _ => None,
    }
}

/// Can the server resolve this `server.time_zone`?
pub fn zone_known(zone: &str) -> bool {
    resolve_zone(zone).is_some()
}

/// Offset of a zone from UTC at `unix_s`, in seconds: UTC, fixed `UTC+2` / `+02:00`, any IANA
/// zone of the system database, or a European zone of the built-in table. A name that resolves
/// to none counts as Europe/Berlin (such a value is refused when it is set and logged at start).
pub fn zone_offset_secs(zone: &str, unix_s: i64) -> i64 {
    match resolve_zone(zone).unwrap_or(Zone::Eu(1)) {
        Zone::Fixed(o) => o,
        Zone::Eu(h) => h * 3600 + if eu_summer_time(unix_s) { 3600 } else { 0 },
        Zone::Iana(tz) => tz
            .find_local_time_type(unix_s)
            .map_or(0, |t| i64::from(t.ut_offset())),
    }
}

fn fixed_offset(lower: &str) -> Option<i64> {
    let rest = lower.strip_prefix("utc").unwrap_or(lower);
    let sign = match rest.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let body = &rest[1..];
    let (h, m) = body.split_once(':').unwrap_or((body, "0"));
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    ((0..=14).contains(&h) && (0..60).contains(&m)).then_some(sign * (h * 3600 + m * 60))
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil year of a day count.
fn year_of_days(z: i64) -> i64 {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    if mp >= 10 { y + 1 } else { y }
}

/// The last Sunday of `month` (March or October: 31 days) as a day count.
fn last_sunday(y: i64, month: i64) -> i64 {
    let last = days_from_civil(y, month, 31);
    let weekday = (last + 4).rem_euclid(7); // 0 = Sunday
    last - weekday
}

/// EU rule: summer time from the last Sunday of March 01:00 UTC to the last Sunday of October 01:00 UTC.
fn eu_summer_time(unix_s: i64) -> bool {
    let y = year_of_days(unix_s.div_euclid(86_400));
    let start = last_sunday(y, 3) * 86_400 + 3600;
    let end = last_sunday(y, 10) * 86_400 + 3600;
    (start..end).contains(&unix_s)
}

/// (weekday with 0 = Sunday, second of the day) in `zone` at `unix_ms`.
pub fn local_clock(zone: &str, unix_ms: i64) -> (u32, u32) {
    let s = unix_ms.div_euclid(1000);
    let local = s + zone_offset_secs(zone, s);
    let days = local.div_euclid(86_400);
    (
        u32::try_from((days + 4).rem_euclid(7)).unwrap_or(0),
        u32::try_from(local.rem_euclid(86_400)).unwrap_or(0),
    )
}

fn is_api_key(s: &Session) -> bool {
    s.is_api_key()
}

impl Core {
    /// The zone of the machine, by name. Call right after construction.
    pub fn with_host_zone(mut self, zone: Option<String>) -> Self {
        if let Some(inner) = std::sync::Arc::get_mut(&mut self.inner) {
            inner.host_zone = zone.filter(|z| zone_known(z));
        }
        self
    }

    /// The server's clock zone for schedules: `server.time_zone`, else that of the machine, else
    /// Europe/Berlin.
    pub fn schedule_zone(&self) -> String {
        self.settings()
            .time_zone()
            .or_else(|| self.inner.host_zone.clone())
            .unwrap_or_else(|| "Europe/Berlin".to_owned())
    }

    /// Somebody chose the zone, by hand or with the first hours they set.
    pub fn schedule_zone_chosen(&self) -> bool {
        self.settings().time_zone().is_some()
    }

    /// Sets the zone for the hours of all people. Administrators only.
    pub fn set_schedule_zone(&self, s: &Session, zone: &str) -> Result<()> {
        self.require_admin(s)?;
        self.settings()
            .set_string(Key::ServerTimeZone, zone.trim(), self.now())
    }

    /// Logs a `server.time_zone` the server cannot resolve (schedules then follow Europe/Berlin).
    pub fn warn_unknown_time_zone(&self) {
        let zone = self.schedule_zone();
        if !zone_known(&zone) {
            tracing::warn!(zone = %zone, "server.time_zone is unknown: schedules use Europe/Berlin");
        }
    }

    /// Is `policy`'s schedule open right now?
    pub fn schedule_open(&self, policy: &Policy) -> bool {
        if policy.access_schedules.is_empty() {
            return true;
        }
        let (weekday, second) = local_clock(&self.schedule_zone(), self.now());
        policy.schedule_allows(weekday, second)
    }

    /// Playback needs the right and an open schedule.
    pub(crate) fn require_playback(&self, s: &Session) -> Result<()> {
        if !s.user.policy.enable_media_playback {
            return Err(EngineError::Forbidden);
        }
        if !is_api_key(s) && !self.schedule_open(&s.user.policy) {
            return Err(EngineError::Denied(
                "User is not allowed access at this time.",
            ));
        }
        Ok(())
    }

    /// Checked on every signed-in request: remote access, the device list and the hours, so a
    /// token that was issued earlier cannot get around a rule set later or a window that closed.
    /// An administrator may use the server at any hour (as in Jellyfin), an API key too.
    pub fn authorize_request(&self, s: &Session, place: impl Into<Place>) -> Result<()> {
        self.authorize_any_hour(s, place)?;
        if is_api_key(s) || s.user.policy.is_administrator || self.schedule_open(&s.user.policy) {
            Ok(())
        } else {
            Err(EngineError::Denied(
                "User is not allowed access at this time.",
            ))
        }
    }

    /// Whether this person may use the server at this hour, for a connection that signed in with
    /// something else than a session (the notice stream).
    pub fn person_in_hours(&self, user: Id) -> bool {
        matches!(self.r().users.get(user), Ok(Some(u))
            if u.policy.is_administrator || self.schedule_open(&u.policy))
    }

    /// The rules of [`Core::authorize_request`] for a request that is signed in with the token of a
    /// notice device: remote access and, unless `any_hour`, the hours.
    pub fn authorize_person(
        &self,
        user: Id,
        place: impl Into<Place>,
        any_hour: bool,
    ) -> Result<()> {
        let u = self
            .r()
            .users
            .get(user)?
            .ok_or(EngineError::Unauthenticated)?;
        self.may_be_at(&u, place.into())?;
        if any_hour || u.policy.is_administrator || self.schedule_open(&u.policy) {
            Ok(())
        } else {
            Err(EngineError::Denied(
                "User is not allowed access at this time.",
            ))
        }
    }

    /// [`Core::authorize_request`] without the hours, for the few requests an app needs to leave
    /// cleanly: who is signed in, the last position, sign-out.
    pub fn authorize_any_hour(&self, s: &Session, place: impl Into<Place>) -> Result<()> {
        if is_api_key(s) {
            return Ok(());
        }
        self.may_be_at(&s.user, place.into())?;
        if !s.user.policy.device_allowed(&s.device.device_id) {
            return Err(EngineError::Denied(
                "User is not allowed access from this device.",
            ));
        }
        Ok(())
    }

    /// Live TV routes need `enable_live_tv_access` (an administrator and an API key always may).
    pub fn authorize_live_tv(&self, s: &Session) -> Result<()> {
        let p = &s.user.policy;
        if is_api_key(s) || p.is_administrator || p.enable_live_tv_access {
            Ok(())
        } else {
            Err(EngineError::Denied("Forbidden."))
        }
    }

    /// The rules of a new sign-in, after the password was right (Jellyfin order: remote access,
    /// schedule, device, session limit).
    pub(crate) fn check_sign_in(
        &self,
        user: &User,
        device_id: &str,
        place: Place,
        now: i64,
    ) -> Result<()> {
        // Whatever opened the door (a code, an app password): not before the first password, and
        // without one only at home.
        if user.password_missing() || (user.password_hash.is_none() && place == Place::Away) {
            return Err(EngineError::Unauthenticated);
        }
        if place.doubt().is_some() {
            self.may_be_at(user, place)?;
        }
        let p = &user.policy;
        if !p.enable_remote_access && !place.is_local() {
            return Err(EngineError::Denied("Forbidden."));
        }
        if !self.schedule_open(p) {
            return Err(EngineError::Denied(
                "User is not allowed access at this time.",
            ));
        }
        if !device_id.is_empty() && !p.device_allowed(device_id) {
            return Err(EngineError::Denied(
                "User is not allowed access from this device.",
            ));
        }
        if p.max_active_sessions >= 1 {
            let active = self
                .r()
                .devices
                .list_seen_since(now - ACTIVE_SESSION_MS)?
                .into_iter()
                .filter(|d| d.user_id == user.id && !d.device_id.eq_ignore_ascii_case(device_id))
                .count();
            if active >= p.max_active_sessions as usize {
                return Err(EngineError::Denied(
                    "User is at their maximum number of sessions.",
                ));
            }
        }
        Ok(())
    }

    /// True while the account is locked after too many wrong passwords.
    pub(crate) fn account_locked(&self, user: Id, now: i64) -> bool {
        self.is_locked(user, ACCOUNT_KEY, now)
    }

    /// Counts a wrong password for the account (any address) and locks it for 15 minutes at the
    /// user's `login_attempts_before_lockout`.
    ///
    /// An administrator is never locked out of the whole account (a stranger guessing the admin
    /// name must not shut the owner out): only their (account, address) pair locks, which stays
    /// with the guesser's address.
    pub(crate) fn note_account_failure(&self, user: &User, now: i64) {
        let limit = user.policy.login_attempts_before_lockout;
        if limit < 1 || user.policy.is_administrator {
            return;
        }
        let mut map = self.fails();
        let e = map
            .entry((user.id, ACCOUNT_KEY.to_owned()))
            .or_insert((0, 0, now));
        if e.1 != 0 && e.1 <= now {
            *e = (0, 0, now);
        }
        e.0 += 1;
        e.2 = now;
        if i64::from(e.0) >= i64::from(limit) {
            e.1 = now + LOCK_MS;
        }
    }

    pub(crate) fn clear_account_failures(&self, user: Id) {
        self.fails().remove(&(user, ACCOUNT_KEY.to_owned()));
    }

    /// Until when sign-in from any address is locked for each person (Unix ms, only running
    /// locks): the latest end of the account lock and every (account, address) lock. Administrator only.
    pub fn admin_locks(&self, s: &Session) -> Result<std::collections::HashMap<Id, i64>> {
        self.require_admin(s)?;
        let (now, steady) = (self.now(), self.steady_now());
        let mut out = std::collections::HashMap::new();
        for ((user, _), (_, until, _)) in self.fails().iter() {
            if *until > steady {
                let end = now + (until - steady);
                let e = out.entry(*user).or_insert(end);
                *e = (*e).max(end);
            }
        }
        Ok(out)
    }

    /// `POST /admin/users/{id}/unlock`: ends every sign-in lock of a person (address locks, the
    /// account lock, the PIN lock) and forgets the wrong tries counted so far. Administrator only.
    pub fn admin_unlock_user(&self, s: &Session, id: Id) -> Result<()> {
        self.require_admin(s)?;
        let id = self.resolve_user(id);
        let Some(user) = self.r().users.get(id)? else {
            return Err(EngineError::NotFound);
        };
        self.fails().retain(|(u, _), _| *u != user.id);
        self.pin_fails().remove(&user.id);
        if user.locked_until.is_some() {
            self.r().users.set_locked_until(user.id, None)?;
        }
        self.audit(s, "unlock user", &user.name);
        Ok(())
    }

    /// The tags of an item and of its season and series (Jellyfin's inherited tags). After
    /// a failing read nobody knows them: people with limits do not see the item.
    pub(crate) fn inherited_tags(&self, row: &ItemRow) -> Vec<String> {
        self.r()
            .items
            .inherited_tags(row.id)
            .unwrap_or_else(|_| vec![engine_domain::NFO_UNREAD.to_owned()])
    }

    /// `DELETE /Items/{id}`: removes the item's files from the disk and the item from the
    /// library. Needs `enable_content_deletion` or the item's library in
    /// `enable_content_deletion_from_folders` (Jellyfin `IsAuthorizedToDelete`); an API key may.
    /// Series, seasons and albums take the files of everything below them; folders stay.
    pub fn delete_item(&self, s: &Session, id: Id) -> Result<()> {
        let row = self.visible_row(s, id)?;
        // Fixed in code, before any right is looked at: also for an administrator and an API key.
        if !self.inner.delete_files_released {
            return Err(EngineError::Denied(
                "Deleting files is not released in this version yet. Nothing was deleted.",
            ));
        }
        // Deleting library files is a hidden feature of the beta (Advanced), also for an API key.
        if !self.feature_on(crate::advanced::Feature::DeleteFiles) {
            return Err(EngineError::Denied("Unauthorized access"));
        }
        if !is_api_key(s) && !s.user.policy.may_delete_from(row.library_id) {
            return Err(EngineError::Denied("Unauthorized access"));
        }
        let mut rows = vec![row.clone()];
        match row.kind {
            ItemKind::Movie
            | ItemKind::Episode
            | ItemKind::Video
            | ItemKind::Photo
            | ItemKind::Track
            | ItemKind::Extra => {}
            ItemKind::Series | ItemKind::Season | ItemKind::Album => {
                let mut start = 0;
                loop {
                    let page = self.query_rows(ItemQuery {
                        parent: Some(id),
                        recursive: true,
                        kinds: vec![
                            ItemKind::Movie,
                            ItemKind::Episode,
                            ItemKind::Video,
                            ItemKind::Track,
                            ItemKind::Season,
                        ],
                        start,
                        limit: ItemQuery::MAX_LIMIT,
                        ..ItemQuery::default()
                    })?;
                    let n = page.items.len();
                    rows.extend(page.items);
                    if n < ItemQuery::MAX_LIMIT as usize {
                        break;
                    }
                    start += ItemQuery::MAX_LIMIT;
                }
            }
            // Folders are never deleted from a client (Jellyfin refuses them too).
            ItemKind::PhotoAlbum | ItemKind::Folder => {
                return Err(EngineError::invalid(
                    "itemId",
                    "photo albums and folders cannot be deleted",
                ));
            }
            _ => {
                return Err(EngineError::invalid(
                    "itemId",
                    "this item cannot be deleted",
                ));
            }
        }
        let now = self.now();
        let lib = self.r().libraries.get(row.library_id)?;
        for r in &rows {
            for f in r
                .files
                .iter()
                // Another version of the film is an entry of its own and stays.
                .filter(|f| f.item_id.is_none_or(|i| i == r.id))
                .filter(|f| matches!(f.kind, FileKind::Video | FileKind::Audio | FileKind::Image))
            {
                let dir = self.r().dirs.get(f.dir_id)?.ok_or(EngineError::NotFound)?;
                match crate::safefile::open_inside(&dir.path.join(&f.name), &lib.roots, None) {
                    Ok(opened) => {
                        let path = opened.path.clone();
                        drop(opened);
                        std::fs::remove_file(&path)
                            .map_err(|e| EngineError::Io(format!("delete failed: {e}")))?;
                    }
                    // Already gone from the disk: the rows are cleaned up all the same.
                    Err(EngineError::NotFound) => {}
                    Err(e) => return Err(e),
                }
                self.r().files.mark_missing(f.id, now)?;
            }
        }
        let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
        self.r().items.mark_missing(&ids, now)?;
        let name = format!("{} deleted", row.title);
        self.log_activity(crate::activity::Line {
            kind: "ItemDeleted",
            name: &name,
            overview: Some(&s.user.name),
            severity: "info",
            user: Some(s.user.id),
            item: Some(id),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i64, m: i64, d: i64, h: i64) -> i64 {
        (days_from_civil(y, m, d) * 86_400 + h * 3600) * 1000
    }

    #[test]
    fn berlin_follows_the_eu_summer_time_rule() {
        // 2025-07-01 12:00 UTC is 14:00 in Berlin (Tuesday), 2025-12-01 12:00 UTC is 13:00 (Monday)
        assert_eq!(
            local_clock("Europe/Berlin", at(2025, 7, 1, 12)),
            (2, 14 * 3600)
        );
        assert_eq!(
            local_clock("Europe/Berlin", at(2025, 12, 1, 12)),
            (1, 13 * 3600)
        );
        // the switch: 2025-03-30 00:59 UTC is still winter, 01:00 UTC is summer
        assert_eq!(
            zone_offset_secs("Europe/Berlin", at(2025, 3, 30, 0) / 1000 + 3599),
            3600
        );
        assert_eq!(
            zone_offset_secs("Europe/Berlin", at(2025, 3, 30, 1) / 1000),
            7200
        );
        assert_eq!(
            zone_offset_secs("Europe/Berlin", at(2025, 10, 26, 1) / 1000),
            3600
        );
        assert_eq!(
            zone_offset_secs("Europe/London", at(2025, 7, 1, 0) / 1000),
            3600
        );
        assert_eq!(zone_offset_secs("UTC", at(2025, 7, 1, 0) / 1000), 0);
        assert_eq!(zone_offset_secs("UTC+5:30", 0), 5 * 3600 + 1800);
        assert_eq!(zone_offset_secs("-02:00", 0), -7200);
        // a late evening in Berlin is the next weekday there
        assert_eq!(local_clock("Europe/Berlin", at(2025, 12, 1, 23)).0, 2);
    }
}

#[cfg(test)]
mod zone_tests {
    use super::*;

    // 2023-07-01 12:00 UTC and 2023-01-15 12:00 UTC
    const SUMMER: i64 = 1_688_212_800;
    const WINTER: i64 = 1_673_784_000;

    #[test]
    fn iana_zones_follow_their_own_rules() {
        assert_eq!(zone_offset_secs("America/New_York", SUMMER), -4 * 3600);
        assert_eq!(zone_offset_secs("America/New_York", WINTER), -5 * 3600);
        assert_eq!(zone_offset_secs("Asia/Tokyo", SUMMER), 9 * 3600);
        assert_eq!(zone_offset_secs("Asia/Tokyo", WINTER), 9 * 3600);
        assert_eq!(zone_offset_secs("Europe/Berlin", SUMMER), 2 * 3600);
        assert_eq!(zone_offset_secs("UTC+2", WINTER), 2 * 3600);
    }

    #[test]
    fn unknown_or_unsafe_names_are_not_known() {
        for bad in [
            "Mars/Olympus",
            "",
            "../etc/passwd",
            "/etc/passwd",
            "Europe/",
            "a b",
        ] {
            assert!(!zone_known(bad), "{bad}");
        }
        assert!(zone_known("Asia/Tokyo") && zone_known("UTC"));
    }
}
