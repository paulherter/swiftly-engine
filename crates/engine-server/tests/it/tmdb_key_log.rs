//! SEC-S7: a v4 token is accepted from the key file; a v3 key still works as a fallback with one warning that
//! never contains the key. Its own test binary: it installs a thread-local log subscriber.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_server::tmdb_key_from_path;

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
fn v3_key_is_kept_with_a_warning_and_never_logged() {
    let cap = Capture::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(cap.clone())
        .with_ansi(false)
        .finish();
    let tmp = tempfile::tempdir().unwrap();
    let v3 = "0123456789abcdef0123456789abcdef";
    let v4 = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl";
    let (f3, f4) = (tmp.path().join("v3"), tmp.path().join("v4"));
    std::fs::write(&f3, format!("{v3}\n")).unwrap();
    std::fs::write(&f4, format!("{v4}\n")).unwrap();
    tracing::subscriber::with_default(sub, || {
        assert_eq!(tmdb_key_from_path(&f3, true).unwrap().expose(), v3);
        assert_eq!(tmdb_key_from_path(&f4, true).unwrap().expose(), v4);
        assert!(tmdb_key_from_path(&tmp.path().join("none"), false).is_none());
    });
    let log = String::from_utf8(cap.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("v4"), "one clear warning expected: {log}");
    assert_eq!(log.matches("WARN").count(), 1, "{log}");
    assert!(!log.contains(v3) && !log.contains(v4), "key in log: {log}");
}
