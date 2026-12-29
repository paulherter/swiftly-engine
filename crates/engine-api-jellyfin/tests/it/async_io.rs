//! Source lint: SQLite and `std::fs` reads stay inside `blocking(...)` closures. Handlers must not
//! call `Core` readers through `st.core` on the async worker (kern3-jf).
#![allow(clippy::unwrap_used, clippy::expect_used)]

/// Call shapes that read SQLite or the file system through `st.core` on an async worker.
const FORBIDDEN: &[&str] = &[
    "user_dto_for(&st.core",
    "auth_result(&st",
    "st.core.public_user_id(",
    "st.core.avatar_tag(",
    "st.core.avatar(",
    "st.core.resolve_user(",
];

#[test]
fn handlers_do_not_read_sqlite_or_fs_on_async_workers() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut hits = Vec::new();
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            if let Some(p) = FORBIDDEN.iter().find(|p| line.contains(*p)) {
                hits.push(format!("{}:{}: {p}", path.display(), n + 1));
            }
        }
        // `std::fs::` in an async handler (outside spawn_blocking / blocking closures) blocks a worker.
        for (n, line) in text.lines().enumerate() {
            if line.contains("std::fs::metadata(") {
                hits.push(format!("{}:{}: std::fs::metadata", path.display(), n + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "blocking reads on async workers:\n{}",
        hits.join("\n")
    );
}
