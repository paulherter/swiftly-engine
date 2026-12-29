//! Who is asking. Three ways, as OpenSubsonic defines them, never mixed in one request:
//! `u` + `p` (plain, or `enc:` and hex), `u` + `t` + `s` (token and salt), and `apiKey`.
//! The token works with an app password or the sealed copy of the person's own password, the key
//! only with an app password (see `apps`); `p` also takes the person's own password. Every try goes through the engine's sign-in walls (`Core::app_gate`).

use engine_core::{Core, Place, Session};
use engine_domain::User;

use crate::apps::AppPasswords;
use crate::params::{Fail, Params};

fn unhex_text(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

/// `p`: the password itself, or `enc:` and its hex.
pub fn decode_password(p: &str) -> String {
    p.strip_prefix("enc:")
        .and_then(unhex_text)
        .unwrap_or_else(|| p.to_owned())
}

fn wrong() -> Fail {
    Fail::new(40, "Wrong username or password")
}

fn token_unsupported() -> Fail {
    Fail::new(
        41,
        "Token authentication not supported for this user, send the password",
    )
}

/// Whether `pw` is the person's own password. Apps send it with every call, dozens at once: the
/// slow check runs once, one at a time, and the calls after it compare with what it found. The
/// same work for a name that does not exist. Who waited for the turn passes the walls again: a
/// burst of guesses costs as many slow checks as the limit allows, not one each. A call refused
/// there counts as a try (`walls` does it), so a burst runs into the limit like single calls do.
pub fn own_password(
    core: &Core,
    apps: &AppPasswords,
    user: Option<&User>,
    pw: &str,
    walls: impl Fn() -> engine_domain::Result<()>,
) -> Result<bool, Fail> {
    let known = |u: &User| {
        let hit = apps.checked_before(u, pw);
        if hit {
            core.app_password_known(u, pw);
        }
        hit
    };
    if user.is_some_and(known) {
        return Ok(true);
    }
    let _one = apps.slow_check();
    walls()?;
    let Some(u) = user else {
        engine_auth::LocalProvider::new(None).verify(pw)?;
        return Ok(false);
    };
    if known(u) {
        return Ok(true);
    }
    let ok = core.app_check_password(u, pw)?;
    if ok {
        apps.note_checked(u, pw);
    }
    Ok(ok)
}

/// The walls for a call that waited for its slow check; refused, it still counts as a try.
pub fn walls_after_the_wait(
    core: &Core,
    user: Option<&User>,
    name: &str,
    ip: &str,
    local: bool,
) -> engine_domain::Result<()> {
    core.app_gate(user, name, ip, local)
        .inspect_err(|_| core.app_count_try(name, ip, local))
}

/// Blocking: may run an Argon2 check.
pub fn authenticate(
    core: &Core,
    apps: &AppPasswords,
    p: &Params,
    ip: &str,
    place: Place,
) -> Result<Session, Fail> {
    let local = place.is_local();
    let client = p.get("c").filter(|c| !c.is_empty()).unwrap_or("app");
    if let Some(key) = p.get("apiKey") {
        if p.has("u") || p.has("p") || p.has("t") || p.has("s") {
            return Err(Fail::new(
                43,
                "Multiple conflicting authentication mechanisms provided",
            ));
        }
        core.app_gate(None, "apikey", ip, local)?;
        let user = match apps.user_for_key(key)? {
            Some(id) => core.app_user_by_id(id)?,
            None => None,
        };
        return match user {
            Some(u) => Ok(core.app_accept(u, client, ip, place)?),
            None => {
                core.app_reject(None, "apikey", ip, local);
                Err(Fail::new(44, "Invalid API key"))
            }
        };
    }
    let name = p.req("u")?;
    let plain = p.get("p");
    let token = p.get("t");
    if plain.is_some() && (token.is_some() || p.has("s")) {
        return Err(Fail::new(
            43,
            "Multiple conflicting authentication mechanisms provided",
        ));
    }
    let user = core.app_user(name)?;
    core.app_gate(user.as_ref(), name, ip, local)?;
    let ok = match (plain, token, p.get("s")) {
        (Some(pw), _, _) => {
            let pw = decode_password(pw);
            match &user {
                Some(u) if apps.matches(u.id, &pw)? => true,
                u => own_password(core, apps, u.as_ref(), &pw, || {
                    walls_after_the_wait(core, u.as_ref(), name, ip, local)
                })?,
            }
        }
        (None, Some(t), Some(s)) => {
            let hit = |u: &engine_domain::User| {
                apps.token_ok(u.id, t, s).unwrap_or(false)
                    || apps
                        .account_token_ok(u.id, u.password_hash.as_deref(), t, s)
                        .unwrap_or(false)
            };
            if let Some(u) = user.filter(hit) {
                return Ok(core.app_accept(u, client, ip, place)?);
            }
            // The person's own password is checked only through its sealed copy (kept after a
            // normal sign-in, see `PasswordVault`); without one 41 tells the client to send `p`
            // instead (Subsonic spec). It counts as a try but not toward the locks: the `p` retry
            // does.
            core.app_count_try(name, ip, local);
            return Err(token_unsupported());
        }
        (None, Some(_), None) => return Err(Fail::new(10, "Required parameter is missing: s")),
        _ => return Err(Fail::new(10, "Required parameter is missing: p")),
    };
    match (ok, user) {
        (true, Some(u)) => Ok(core.app_accept(u, client, ip, place)?),
        (_, u) => {
            core.app_reject(u.as_ref(), name, ip, local);
            Err(wrong())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enc_prefix_is_hex() {
        assert_eq!(decode_password("enc:736563726574"), "secret");
        assert_eq!(decode_password("plain"), "plain");
        assert_eq!(decode_password("enc:zz"), "enc:zz");
    }
}
