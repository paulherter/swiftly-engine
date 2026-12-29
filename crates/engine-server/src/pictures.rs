//! The profile pictures (`<config>/avatars`) travel inside the backup file. No name or path comes
//! out of a backup: a picture is stored under the id of a person who is in its database.

use std::path::Path;

use engine_auth::avatar::{AvatarStore, MAX_AVATAR, sniff};
use engine_db::Store;
use engine_domain::EngineError;
use swiftly_proto::v1::{Problem, Severity};

use crate::checks::problem;
use crate::config::Config;

/// So many bytes of pictures go into one backup: there are up to eleven, in two places.
const MAX_ALL: u64 = 256 << 20;

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// Puts the pictures into the backup `file`. Returns how many had to stay out: not readable, too
/// big, over [`MAX_ALL`] together, or in a folder that is only a link.
pub(crate) fn pack(cfg: &Config, file: &Path) -> Result<u32, String> {
    pack_up_to(cfg, file, MAX_ALL)
}

fn pack_up_to(cfg: &Config, file: &Path, mut room: u64) -> Result<u32, String> {
    let pictures = AvatarStore::new(cfg.config_dir.join("avatars"));
    let link = is_link(pictures.dir());
    let mut left_out = 0;
    engine_db::pack_pictures(file, |id| {
        let a = pictures.get(id)?;
        let bytes = if link || a.len > room.min(MAX_AVATAR as u64) {
            None
        } else {
            std::fs::read(&a.path).ok()
        };
        match &bytes {
            Some(b) => room = room.saturating_sub(b.len() as u64),
            None => left_out += 1,
        }
        bytes
    })
    .map_err(|e| e.to_string())?;
    Ok(left_out)
}

/// Puts the pictures of a restored database back into the folder. `chosen`: an administrator asked
/// for this backup, so its picture replaces the one of now, which moves to
/// `avatars.before-restore`. Else (self-repair, a second try) only missing pictures are filled in.
pub(crate) fn bring_back(cfg: &Config, store: &Store, chosen: bool, notes: &mut Vec<Problem>) {
    let pictures = AvatarStore::new(cfg.config_dir.join("avatars"));
    let aside = cfg.config_dir.join("avatars.before-restore");
    let done = store.db().take_pictures(MAX_AVATAR, |id, bytes| {
        if sniff(bytes).is_none() {
            return Ok(());
        }
        if is_link(pictures.dir()) || is_link(&aside) {
            return Err(EngineError::Io("the picture folder is a link".into()));
        }
        if let Some(now) = pictures.get(id) {
            if !chosen || std::fs::read(&now.path).is_ok_and(|b| b == bytes) {
                return Ok(());
            }
            if let Some(name) = now.path.file_name() {
                std::fs::create_dir_all(&aside)?;
                std::fs::rename(&now.path, aside.join(name))?;
            }
        }
        pictures.put(id, bytes)
    });
    if let Err(e) = done {
        tracing::error!(error = %e, "the profile pictures of the backup were not put back");
        notes.push(problem(
            "pictures_not_restored",
            Severity::Warning,
            "Die Profilbilder aus der Sicherung konnten nicht zurückgespielt werden.",
            "Der Ordner avatars in /config darf keine Verknüpfung sein, der Server muss darin schreiben dürfen und es muss Platz frei sein. Beim nächsten Start versucht er es noch einmal.",
        ));
    }
}

#[cfg(test)]
mod tests {
    use engine_domain::{NewUser, Policy, UserRepo};

    use super::*;

    #[test]
    fn pictures_over_the_limit_stay_out_and_are_counted() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            config_dir: d.path().to_path_buf(),
            ..Config::default()
        };
        let file = d.path().join("copy.db");
        let store = Store::open(&file, engine_db::DbOptions::default()).unwrap();
        for name in ["anna", "ben"] {
            let user = UserRepo::create(
                &store,
                NewUser {
                    name: name.into(),
                    password_hash: None,
                    policy: Policy::default(),
                    now: 1,
                },
            )
            .unwrap();
            AvatarStore::new(cfg.config_dir.join("avatars"))
                .put(user.id, b"\xff\xd8\xff\xe0 ten more..")
                .unwrap();
        }
        store.db().close();
        assert_eq!(pack_up_to(&cfg, &file, 100).unwrap(), 0);
        assert_eq!(pack_up_to(&cfg, &file, 20).unwrap(), 1);
        assert_eq!(pack_up_to(&cfg, &file, 0).unwrap(), 2);
    }
}
