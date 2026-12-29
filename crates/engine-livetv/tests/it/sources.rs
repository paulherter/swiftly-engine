//! What is shown of the address of a source.

use engine_livetv::guard::{is_masked, mask_source, same_place};

#[test]
fn only_the_host_of_an_address_is_shown() {
    for (stored, shown) in [
        (
            "https://tv.example.org/list.m3u",
            "https://tv.example.org/…",
        ),
        (
            "http://tv.example.org:8080/get.php?username=anna&password=sesam",
            "http://tv.example.org:8080/…",
        ),
        (
            "http://tv.example.org/anna/sesam/",
            "http://tv.example.org/…",
        ),
        (
            "http://anna:sesam@tv.example.org",
            "http://tv.example.org/…",
        ),
        ("http://[fd00::1]:81/a", "http://[fd00::1]:81/…"),
        ("http://192.0.2.1:5004/", "http://192.0.2.1:5004/"),
        ("/config/list.m3u", "/config/list.m3u"),
        ("hdhomerun:192.0.2.1", "hdhomerun:192.0.2.1"),
        ("preset:x", "preset:x"),
    ] {
        assert_eq!(mask_source(stored), shown);
        assert_eq!(is_masked(shown), shown.ends_with('…'), "{shown}");
    }
    assert!(is_masked("http://tv.example.org/…neu"));
    // A file may be called like that.
    assert!(!is_masked("/config/so….m3u"));
}

#[test]
fn the_same_place_is_the_same_host_or_a_file() {
    let a = "https://tv.example.org/a?password=1";
    assert!(same_place(a, "http://TV.example.org:81/b?password=2"));
    assert!(!same_place(a, "https://other.example.org/a?password=1"));
    assert!(!same_place(a, "/config/a.m3u"));
    assert!(same_place("/config/a.m3u", "/config/b.m3u"));
}
