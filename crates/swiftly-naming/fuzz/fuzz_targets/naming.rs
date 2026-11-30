#![no_main]

use libfuzzer_sys::fuzz_target;
use swiftly_naming::*;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    let path = RelPath::new(s);
    for lib in [
        LibraryKind::Movies,
        LibraryKind::Shows,
        LibraryKind::Music,
        LibraryKind::Mixed,
    ] {
        let ctx = NamingContext::new(lib);
        let _ = parse_video(&path, &ctx);
        let _ = parse_season_dir_in(s, &ctx);
    }
    let _ = parse_music(&path);
    let _ = classify_extra(&path, "");
    let _ = is_ignored_path(&path);
    let _ = external_file("stem", &path);
    let _ = parse_season_dir(s);
    let _ = provider_ids_in(s);
    let _ = normalize_title(s);
});
