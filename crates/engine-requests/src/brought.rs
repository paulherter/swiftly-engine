//! What the move from a Seerr leaves behind: ids made from the numbers things had there, so a second move finds them again.

use engine_domain::Id;

/// Deterministic id of an imported row: the same Seerr row is always the same Swiftly row.
pub fn seerr_id(tag: &str, n: i64) -> Id {
    let h = blake3::hash(format!("seerr-import:{tag}:{n}").as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.as_bytes()[..16]);
    Id::from_bytes(b)
}

/// Whether this request was brought along from a Seerr. Nothing else tells: the row is like any other, and its id is
/// made from the number the request had there. Those numbers count up from 1, so all that can be are made once
/// (some 10 ms, under 1 MB) and kept.
pub fn came_from_seerr(request: Id) -> bool {
    static MADE: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    let start = |id: Id| {
        id.as_bytes()[..8]
            .iter()
            .fold(0, |n: u64, b| (n << 8) | u64::from(*b))
    };
    let made = MADE.get_or_init(|| {
        let mut l: Vec<u64> = (1..=100_000)
            .map(|n| start(seerr_id("request", n)))
            .collect();
        l.sort_unstable();
        l
    });
    made.binary_search(&start(request)).is_ok()
}
