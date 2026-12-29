//! Real-network check of the artist picture chain with the server's real transport. Ignored: it
//! needs the internet. Run: `cargo test -p engine-server artist_net -- --ignored --nocapture`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
use engine_meta::ArtistPictures;
use engine_server::net::Transport;
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

const AESPA: &str = "b51c672b-85e0-48fe-8648-470a2422229f";

async fn hop(t: &Transport, url: &str) -> Option<String> {
    let mut req = HttpRequest::new(Method::Get, Url::parse(url).unwrap());
    req.set_header(
        "User-Agent",
        concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION")),
    );
    match t.send(req).await {
        Ok(r) => {
            let loc = r.header("location").map(str::to_owned);
            println!(
                "{} -> {} ({} bytes) location={loc:?}",
                url,
                r.status,
                r.body.len()
            );
            loc
        }
        Err(e) => {
            println!("{url} -> transport error {e:?}");
            None
        }
    }
}

#[tokio::test]
#[ignore = "needs the internet"]
async fn real_chain_for_aespa() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("warn")
        .with_test_writer()
        .try_init();
    let t = Transport::new().unwrap();
    let mut next = Some(
        "https://commons.wikimedia.org/wiki/Special:FilePath/Aespa%2001.jpg?width=320".to_owned(),
    );
    hop(
        &t,
        "https://www.wikidata.org/wiki/Special:EntityData/Q100877982.json",
    )
    .await;
    let mut n = 0;
    while let Some(u) = next.take() {
        let u = Url::parse("https://commons.wikimedia.org/")
            .unwrap()
            .join(&u)
            .unwrap();
        next = hop(&t, u.as_str()).await;
        n += 1;
        if n > 5 {
            break;
        }
    }
    // The library artists' text and credit (artist_profile.rs): same transport, same hosts.
    hop(&t, "https://commons.wikimedia.org/w/api.php?action=query&titles=File:Aespa%2001.jpg&prop=imageinfo&iiprop=extmetadata%7Curl&format=json&formatversion=2").await;
    hop(
        &t,
        "https://en.wikipedia.org/api/rest_v1/page/summary/Aespa",
    )
    .await;
    let dir = std::env::temp_dir().join(format!("artpic-{}", std::process::id()));
    let p = ArtistPictures::new(t, dir.clone());
    let r = p.picture(AESPA).await;
    println!(
        "picture() -> {:?}",
        r.as_ref()
            .map(|o| o.as_ref().map(|c| (c.content_type, c.bytes.len())))
    );
    let _ = std::fs::remove_dir_all(dir);
    assert!(matches!(r, Ok(Some(_))), "{r:?}");
}
