//! The command line tools that work while the server is stopped (OPS-1):
//! `swiftly-engine backup <file>`, `swiftly-engine restore <file>`, `swiftly-engine recovery-code`, `swiftly-engine admin reset-password <user>` and
//! `swiftly-engine admin add-user <name> [--admin]`.

use std::io::BufRead;
use std::path::Path;

use engine_db::{DbOptions, Store};
use engine_domain::{DeviceRepo, InviteRepo, NewUser, Policy, SettingRepo, UserRepo};
use rand::TryRngCore;

use crate::config::Config;
use crate::recovery::{self, CodeError};
use crate::{dbsafe, pictures, requests};

/// `backup <file>`: an online copy of `engine.db` (safe while the server runs), checked with a
/// full `integrity_check`. The file must not exist yet. Returns a line to print.
pub fn backup(cfg: &Config, target: &Path) -> Result<String, String> {
    let src = cfg.db_path();
    if !src.is_file() {
        return Err(format!("there is no database at {}", src.display()));
    }
    engine_db::backup_file(&src, target).map_err(|e| format!("backup failed: {e}"))?;
    let packed = pictures::pack(cfg, target).and_then(|n| {
        if dbsafe::copy_is_good(target) {
            Ok(n)
        } else {
            Err("the copy failed its integrity check".into())
        }
    });
    let left_out = packed.map_err(|e| {
        let _ = std::fs::remove_file(target);
        format!("backup failed: {e}")
    })?;
    let mut text = format!(
        "backup written to {} (integrity check ok)",
        target.display()
    );
    if left_out > 0 {
        text.push_str(&format!("\n{left_out} profile pictures are not in it: not readable, a link, or over 256 MB together."));
    }
    Ok(text)
}

/// `restore <file>`: checks the backup and leaves it for the next start of the server, which puts
/// it in place and keeps the database it replaces. Works on an empty config folder and while the
/// server runs. The first lines say what to do next.
pub fn restore(cfg: &Config, file: &Path) -> Result<String, String> {
    match std::fs::metadata(file) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(format!("{} is not a file", file.display())),
        Err(e) => return Err(format!("{} can not be read: {e}", file.display())),
    }
    dbsafe::stage_restore_offline(cfg, file)
        .map_err(|e| format!("nothing was changed: {}", e.english()))?;
    let mut text = format!(
        "{} is checked and ready. The next start of the server puts it in place; a database that is there now stays in the config folder as engine.db.before-restore.\nProfile pictures come back with it, unless the backup is from a version that did not save them yet. Not in any backup: own posters, downloaded subtitles and engine.toml. Copy uploads, subtitles and engine.toml from the old config folder if you still have it.",
        file.display()
    );
    let missing = with_database(cfg, |s| {
        Ok(recovery::unreadable(
            s,
            requests::stored_master_key(&cfg.config_dir)
                .as_ref()
                .map(|k| k.as_slice()),
            cfg.music,
        ))
    })?;
    if !missing.is_empty() {
        text.push_str(&format!(
            "\nThe stored keys of these services can not be read yet: {}. Enter the recovery code of the old server now (swiftly-engine recovery-code --stdin), or enter these keys again in the settings later.",
            missing.join(", ")
        ));
    }
    Ok(text)
}

/// Opens the database that the next start uses: the staged one, else the live one.
fn with_database<T>(
    cfg: &Config,
    f: impl FnOnce(&Store) -> Result<T, String>,
) -> Result<T, String> {
    let staged = dbsafe::pending_path(cfg);
    let path = if staged.is_file() {
        staged
    } else {
        cfg.db_path()
    };
    if !path.is_file() {
        return Err(format!("there is no database at {}", path.display()));
    }
    let store = Store::open(&path, DbOptions::default()).map_err(|e| {
        format!("the database can not be opened (is the server running? stop it first): {e}")
    })?;
    let r = f(&store);
    store.db().close();
    r
}

/// `recovery-code`: the code of this server.
pub fn recovery_code(cfg: &Config) -> Result<String, String> {
    requests::stored_master_key(&cfg.config_dir)
        .map(|k| recovery::code_of(&k))
        .ok_or_else(|| "there is no key yet; start the server once".into())
}

/// `recovery-code --stdin`: gives the server the key behind the code of the old server.
pub fn enter_recovery_code(cfg: &Config, code: &str, now: u64) -> Result<String, String> {
    with_database(cfg, |s| {
        match recovery::enter(&cfg.config_dir, s, code, &dbsafe::stamp(now)) {
            Ok(true) => Ok("the stored keys can be read again from the next start on".into()),
            Ok(false) => Ok("this server uses this code already".into()),
            Err(CodeError::Mistyped) => {
                Err("this is not a recovery code; is there a typing mistake?".into())
            }
            Err(CodeError::OtherServer) => {
                Err("this code opens none of the stored keys; it belongs to another server".into())
            }
            Err(CodeError::Failed(e)) => Err(e),
        }
    })
}

/// 20 random letters and digits, no look-alikes (about 100 bits).
pub fn random_password() -> Result<String, String> {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 20];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| format!("no random numbers: {e}"))?;
    // 256 % 55 != 0: the tiny bias is irrelevant at 20 characters.
    Ok(bytes
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]))
        .collect())
}

/// Reads one password line (without the line end) from `input`.
pub fn read_password(input: &mut impl BufRead) -> Result<String, String> {
    let mut line = String::new();
    input.read_line(&mut line).map_err(|e| e.to_string())?;
    let line = line.trim_end_matches(['\n', '\r']).to_owned();
    if line.is_empty() {
        return Err("no password on stdin".into());
    }
    Ok(line)
}

/// `admin reset-password <user>`: sets a new password (`password`, else a random one), clears a
/// lock and signs the user out on every device. Opens the database directly, so the server must
/// be stopped. Returns the password that was set.
pub fn reset_password(
    cfg: &Config,
    user: &str,
    password: Option<String>,
) -> Result<String, String> {
    if !cfg.db_path().is_file() {
        return Err(format!(
            "there is no database at {}",
            cfg.db_path().display()
        ));
    }
    let password = match password {
        Some(p) => p,
        None => random_password()?,
    };
    engine_auth::check_new_password(&password).map_err(|e| e.to_string())?;
    let store = Store::open(
        &cfg.db_path(),
        DbOptions {
            backup_dir: Some(cfg.backup_dir()),
            ..DbOptions::default()
        },
    )
    .map_err(|e| {
        format!("the database can not be opened (is the server running? stop it first): {e}")
    })?;
    let result = (|| {
        let u = UserRepo::by_name(&store, user)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("there is no user called {user}"))?;
        let hash = engine_auth::hash_password(&password).map_err(|e| e.to_string())?;
        UserRepo::set_password_hash(&store, u.id, Some(hash)).map_err(|e| e.to_string())?;
        UserRepo::set_locked_until(&store, u.id, None).map_err(|e| e.to_string())?;
        store
            .close_invites(u.id, crate::now_ms())
            .map_err(|e| e.to_string())?;
        // The sealed copy for music apps belongs to the old password (it is inert anyway: it is
        // bound to the old hash).
        if let Some(serde_json::Value::Object(mut m)) =
            SettingRepo::get(&store, "subsonic.account_passwords").map_err(|e| e.to_string())?
            && m.remove(&u.id.to_string()).is_some()
        {
            SettingRepo::set(
                &store,
                "subsonic.account_passwords",
                serde_json::Value::Object(m),
                0,
            )
            .map_err(|e| e.to_string())?;
        }
        // App passwords open the account without a sign-in; a new password ends them everywhere.
        if let Some(serde_json::Value::Array(mut rows)) =
            SettingRepo::get(&store, "subsonic.app_passwords").map_err(|e| e.to_string())?
        {
            let before = rows.len();
            rows.retain(|r| r["user"].as_str() != Some(u.id.to_string().as_str()));
            if rows.len() != before {
                SettingRepo::set(
                    &store,
                    "subsonic.app_passwords",
                    serde_json::Value::Array(rows),
                    0,
                )
                .map_err(|e| e.to_string())?;
            }
        }
        // A password set by hand is no longer the environment one.
        let mark = SettingRepo::get(&store, engine_domain::BOOTSTRAP_PASSWORD_USER)
            .map_err(|e| e.to_string())?;
        if mark.as_ref().and_then(|v| v.as_str()) == Some(u.id.to_string().as_str()) {
            SettingRepo::remove(&store, engine_domain::BOOTSTRAP_PASSWORD_USER)
                .map_err(|e| e.to_string())?;
        }
        DeviceRepo::delete_for_user(&store, u.id, None).map_err(|e| e.to_string())?;
        Ok(password)
    })();
    store.db().close();
    result
}

/// `admin add-user <name> [--admin]`: creates a person with the given password. Refuses a name
/// that exists (any letter case). Opens the database directly, so the server must be stopped.
pub fn add_user(cfg: &Config, name: &str, password: &str, admin: bool) -> Result<(), String> {
    let name = name.trim();
    if !engine_auth::password::valid_username(name) {
        return Err("the name needs 1 to 128 plain characters".into());
    }
    if !cfg.db_path().is_file() {
        return Err(format!(
            "there is no database at {}",
            cfg.db_path().display()
        ));
    }
    engine_auth::check_new_password(password).map_err(|e| e.to_string())?;
    let hash = engine_auth::hash_password(password).map_err(|e| e.to_string())?;
    let store = Store::open(
        &cfg.db_path(),
        DbOptions {
            backup_dir: Some(cfg.backup_dir()),
            ..DbOptions::default()
        },
    )
    .map_err(|e| {
        format!("the database can not be opened (is the server running? stop it first): {e}")
    })?;
    let result = (|| {
        if UserRepo::by_name(&store, name)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(format!("there is already a user called {name}"));
        }
        UserRepo::create(
            &store,
            NewUser {
                name: name.to_owned(),
                password_hash: Some(hash),
                policy: Policy {
                    is_administrator: admin,
                    ..Policy::default()
                },
                now: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
            },
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })();
    store.db().close();
    result
}
