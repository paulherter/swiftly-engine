//! A source with a login in its address (`http://user:password@host/...`): the login goes to that server and nowhere else.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use engine_livetv::guard::{get_following, parse_source};
use engine_livetv::refresh::fetch;

use crate::redirects::provider;

/// `anna:ge@heim`; the provider writes down everything in small letters.
const LOGIN: &str = "authorization: basic yw5uytpnzubozwlt\r\n";

#[tokio::test]
async fn the_list_and_its_streams_are_fetched_with_the_login_of_the_address() {
    let (port, seen) = provider(302).await;
    let list = parse_source(&format!("http://anna:ge%40heim@127.0.0.1:{port}/list.m3u")).unwrap();
    fetch(&list, 1000, &[]).await.unwrap();
    // Two hops on the same server, the third on another host.
    let start = format!("http://127.0.0.1:{port}/start");
    let wait = Duration::from_secs(5);
    let got = get_following(&start, &list, true, wait, None)
        .await
        .unwrap();
    assert_eq!(got.url.as_str(), format!("http://localhost:{port}/stream"));
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4);
    for own in &seen[..3] {
        assert!(own.contains(LOGIN), "{own}");
        assert!(!own.contains("heim"), "{own}");
    }
    assert!(!seen[3].contains("authorization"), "{}", seen[3]);
}

#[tokio::test]
async fn another_port_gets_no_login_and_the_answering_address_shows_none() {
    let (list_port, _) = provider(302).await;
    let (port, seen) = provider(302).await;
    let wait = Duration::from_secs(5);
    let url = format!("http://127.0.0.1:{port}/1.ts");
    let other = parse_source(&format!("http://anna:sesam@127.0.0.1:{list_port}/a")).unwrap();
    get_following(&url, &other, true, wait, None).await.unwrap();
    let own = parse_source(&format!("http://anna:sesam@127.0.0.1:{port}/a")).unwrap();
    let got = get_following(&url, &own, true, wait, None).await.unwrap();
    assert_eq!(got.url.as_str(), url);
    let seen = seen.lock().unwrap().clone();
    assert!(!seen[0].contains("authorization"), "{}", seen[0]);
    assert!(seen[1].contains("authorization: basic "), "{}", seen[1]);
}

#[tokio::test]
async fn a_login_opens_no_other_address_and_stands_in_no_error() {
    assert!(parse_source("http://anna:sesam@169.254.169.254/a.m3u").is_err());
    // A list names a login of its own: still refused.
    let list = parse_source("http://anna:sesam@127.0.0.1/a.m3u").unwrap();
    let own = "http://anna:sesam@127.0.0.1/1.ts";
    let no = get_following(own, &list, true, Duration::from_secs(5), None)
        .await
        .unwrap_err();
    assert!(!no.to_string().contains("sesam"), "{no}");
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let gone = parse_source(&format!("http://anna:sesam@127.0.0.1:{port}/a.m3u")).unwrap();
    let no = fetch(&gone, 1000, &[]).await.unwrap_err();
    assert!(no.starts_with("not reachable"), "{no}");
    assert!(!no.contains("sesam") && !no.contains("anna"), "{no}");
}
