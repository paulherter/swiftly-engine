//! The first-run setup token (SECURITY.md 2.17). It goes into `<config>/setup-token` with mode
//! 0600 and is NEVER printed or logged: whoever can read the file (or `docker exec` into the
//! container) may claim the server, whoever can only read `docker logs` may not.

use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "setup-token";
/// Plain note next to the token that says where the token is. It never holds the token itself.
pub const README_NAME: &str = "README-FIRST.txt";

const README_TEXT: &str = "Swiftly Engine: first start\n\
\n\
1. Open the web interface in a browser: http://<address of this machine>:8096\n\
   (8096 is the default port; use the port you published if you changed it).\n\
2. The setup page asks for a setup key. It is in the file \"setup-token\" in this same folder.\n\
   Open that file and copy its one line:\n\
   - Synology: File Station, open the config folder, open setup-token.\n\
   - Unraid: Shares > appdata > swiftly-engine > config, or the Docker tab console.\n\
   - TrueNAS: the dataset you chose for the config folder.\n\
   - Any other machine, in the folder of your Compose file: docker compose exec swiftly-engine cat /config/setup-token\n\
     (with docker run: docker exec swiftly-engine cat /config/setup-token)\n\
3. Enter the key, pick a name and a password for your account, and continue.\n\
\n\
The key is a secret: it is never written to the logs, and this note does not contain it.\n\
Both files are deleted when setup is done.\n";

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE_NAME)
}

/// Writes a fresh token (replacing a stale file). The file is created with mode 0600 from the
/// start, so there is no moment where others can read it.
pub fn write(config_dir: &Path, token: &str) -> std::io::Result<PathBuf> {
    let p = path(config_dir);
    // A leftover file of an earlier start (maybe with other rights) is replaced, not reused.
    let _ = std::fs::remove_file(&p);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&p)?;
    f.write_all(token.as_bytes())?;
    f.write_all(b"\n")?;
    f.sync_all()?;
    // Best effort: the note is a help, a failure here must not block the token.
    let _ = std::fs::write(config_dir.join(README_NAME), README_TEXT);
    Ok(p)
}

/// Removes a token file that is left over once an admin exists.
pub fn remove_stale(config_dir: &Path) {
    let _ = std::fs::remove_file(path(config_dir));
    let _ = std::fs::remove_file(config_dir.join(README_NAME));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn file_is_0600_and_holds_the_token() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        // A stale, world-readable file must not keep its rights.
        std::fs::write(path(d.path()), "old").unwrap();
        std::fs::set_permissions(path(d.path()), std::fs::Permissions::from_mode(0o644)).unwrap();
        let p = write(d.path(), "tok-abc").unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap().trim(), "tok-abc");
    }

    #[test]
    fn readme_sits_next_to_the_token_without_it_and_goes_with_it() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "tok-secret-123").unwrap();
        let note = std::fs::read_to_string(d.path().join(README_NAME)).unwrap();
        assert!(note.contains("setup-token"));
        assert!(!note.contains("tok-secret-123"));
        remove_stale(d.path());
        assert!(!d.path().join(README_NAME).exists());
        assert!(!path(d.path()).exists());
    }
}
