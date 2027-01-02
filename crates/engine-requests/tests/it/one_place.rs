//! Files of a film or show are deleted from one place only (`service::file_delete`), and nothing deletes a whole entry with its folder.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

/// Every source file of the workspace with its path below `crates`.
fn sources() -> Vec<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut out = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for c in std::fs::read_dir(crates).unwrap() {
        dirs.push(c.unwrap().path().join("src"));
    }
    while let Some(dir) = dirs.pop() {
        let Ok(l) = std::fs::read_dir(&dir) else {
            continue;
        };
        for f in l {
            let f = f.unwrap().path();
            if f.is_dir() {
                dirs.push(f);
            } else if f.extension().is_some_and(|e| e == "rs") {
                let name = f.strip_prefix(crates).unwrap().to_str().unwrap();
                out.push((name.to_owned(), std::fs::read_to_string(&f).unwrap()));
            }
        }
    }
    assert!(out.len() > 100, "the sources were not found");
    out
}

/// Where `word` stands in code (not in a comment), one entry per line.
fn places(all: &[(String, String)], word: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (name, text) in all {
        let code = text.lines().filter(|l| !l.trim_start().starts_with("//"));
        out.extend(code.filter(|l| l.contains(word)).map(|_| name.clone()));
    }
    out.sort();
    out
}

#[test]
fn only_one_place_can_delete_files_of_a_title() {
    let all = sources();
    let files = "engine-requests/src/arr/files.rs";
    let decides = "engine-requests/src/service/file_delete.rs";
    // The switch that takes a whole folder is not used anywhere.
    for word in [
        "deleteFiles",
        "episodefile/bulk",
        "moviefile/bulk",
        "episodeFileIds",
        "movieFileIds",
    ] {
        assert!(places(&all, word).is_empty(), "{word}");
    }
    for word in ["/moviefile", "/episodefile"] {
        assert_eq!(places(&all, word), [files], "{word}");
    }
    // Everybody who sends a DELETE: the two transports only translate the word, the others take a search, a transfer and a queue row.
    // `arr/files.rs` sends two: a file, and the download of a title that goes (a queue row).
    assert_eq!(
        places(&all, "Method::Delete"),
        [
            files,
            files,
            "engine-requests/src/lidarr.rs",
            // What came beside a single song somebody asked for goes again (the owner's word, 01.01.2027).
            "engine-requests/src/lidarr/alone.rs",
            "engine-requests/src/net.rs",
            "engine-requests/src/slskd.rs",
            "engine-requests/src/slskd.rs",
            "engine-server/src/net.rs",
        ]
    );
    let text = |name: &str| &all.iter().find(|(n, _)| n == name).unwrap().1;
    for (name, path) in [
        ("lidarr", "/queue/"),
        ("slskd", "/searches/"),
        ("slskd", "/transfers/"),
    ] {
        assert!(text(&format!("engine-requests/src/{name}.rs")).contains(path));
    }
    assert_eq!(
        places(&all, "\"/queue/{"),
        [files, "engine-requests/src/lidarr.rs"]
    );
    // A download is cancelled by the delete of a title, and by an own request taken back. Neither takes a file with it.
    let titles = "engine-requests/src/service/title_delete.rs";
    let back = "engine-requests/src/service/take_back.rs";
    let mut cancels = places(&all, "api.cancel(");
    cancels.retain(|n| !n.starts_with("engine-requests/src/music/"));
    assert_eq!(cancels, [back, titles]);
    // Who tells Lidarr to delete a file, and where that is decided.
    assert_eq!(
        places(&all, "api.drop_file("),
        [
            // Music an administrator said yes to delete.
            "engine-requests/src/music/delete.rs",
            "engine-requests/src/music/lidarr/alone.rs",
        ]
    );
    // The engine's own way: one line takes a file away, and nothing takes a folder.
    let own = "engine-requests/src/service/title_delete/own.rs";
    let service: Vec<(String, String)> = all
        .iter()
        .filter(|(n, _)| n.starts_with("engine-requests/src/service") && !n.ends_with("tests.rs"))
        .map(|(n, t)| {
            (
                n.clone(),
                t.split("#[cfg(test)]\nmod tests")
                    .next()
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(places(&service, "remove_file("), [own]);
    for word in ["remove_dir", "fs::rename"] {
        assert!(places(&service, word).is_empty(), "{word}");
    }
    // The order to delete is made once and given once.
    let made = |l: &str| l.contains("Doomed {") && !l.contains("struct") && !l.contains("impl");
    let makers: Vec<&String> = all
        .iter()
        .filter(|(_, t)| t.lines().any(made))
        .map(|(n, _)| n)
        .collect();
    assert_eq!(makers, [decides]);
    let orders = places(&all, "api.delete_file(");
    assert_eq!(orders, [decides]);
}
