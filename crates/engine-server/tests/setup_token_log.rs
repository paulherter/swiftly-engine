//! The setup token is in a 0600 file and never in the logs. Its own test binary: it installs a
//! thread-local log subscriber, which other tests of a shared process can race with (cached
//! tracing callsite interest).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_server::{Config, boot, default_scanner};

/// A writer that keeps what the logger prints.
#[derive(Clone, Default)]
struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

#[test]
fn setup_token_is_in_a_0600_file_and_never_in_the_logs() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        ..Config::default()
    };
    let cap = Capture::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(cap.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();
    tracing::subscriber::set_global_default(sub).unwrap();
    let app = boot(&cfg, default_scanner());
    let token = app.setup_token.clone().expect("token");
    let file = engine_server::setup_token::path(&cfg.config_dir);
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), &*token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let logs = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
    assert!(logs.contains("setup token is in"), "{logs}");
    assert!(!logs.contains(&*token), "the token must not be logged");
}
