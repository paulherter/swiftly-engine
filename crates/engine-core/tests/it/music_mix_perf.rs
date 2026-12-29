//! A radio call on a big library is score + sort over the cached pool: under 100 ms for 50 000
//! tracks. `#[ignore]` (timing depends on the machine): run it on a quiet machine with
//! `cargo test --locked -p engine-core --test it -- --ignored --nocapture`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use engine_core::music_affinity::PoolCache;
use engine_core::music_mix::{Cand, RadioHints, rank_radio};
use engine_domain::Id;

fn id(n: u64) -> Id {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&n.to_le_bytes());
    b[8] = 1;
    Id::from_bytes(b)
}

fn pool(n: u64) -> Vec<Cand> {
    const GENRES: [&str; 12] = [
        "rock", "pop", "jazz", "metal", "folk", "soul", "punk", "blues", "techno", "house", "rap",
        "country",
    ];
    (0..n)
        .map(|i| Cand {
            id: id(i),
            artist: Some(id(1_000_000 + i / 12)),
            artist_name: Some(format!("Artist {}", i / 12)),
            genres: vec![
                GENRES[(i % 12) as usize].to_owned(),
                GENRES[((i / 7) % 12) as usize].to_owned(),
            ],
            year: Some(1960 + (i % 60) as i32),
            play_count: (i % 9) as u32,
            favorite: i % 97 == 0,
            last_played_at: None,
            added_at: i as i64,
            album: Some(id(2_000_000 + i / 10)),
            rating: None,
            skipped_recent: false,
        })
        .collect()
}

#[test]
#[ignore = "timing; run on a quiet machine"]
fn radio_on_a_50k_pool_takes_under_100_ms() {
    let cache = PoolCache::default();
    let user = id(9_999_999);
    // The first call builds the pool (not timed: that is the scan); later calls hit the cache.
    let cached = cache
        .get_or_build(user, (1, 50_000, 1), || Ok(pool(50_000)))
        .unwrap();
    let seed: Vec<Cand> = vec![cached[1234].clone()];
    let ex: HashSet<Id> = (0..200).map(id).collect();
    let mut best = u128::MAX;
    for round in 0..5u64 {
        let t = Instant::now();
        let hit = cache
            .get_or_build(user, (1, 50_000, 1), || panic!("must be cached"))
            .unwrap();
        assert!(Arc::ptr_eq(&hit, &cached));
        let out = rank_radio(
            &seed,
            &hit,
            &ex,
            true,
            100,
            42 + round,
            &RadioHints::default(),
        );
        let ms = t.elapsed().as_millis();
        assert_eq!(out.len(), 100);
        best = best.min(ms);
        println!("radio call {round}: {ms} ms");
    }
    println!("best of 5: {best} ms");
    assert!(best < 100, "radio call took {best} ms");
}
