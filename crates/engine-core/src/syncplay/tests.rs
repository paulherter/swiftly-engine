#![allow(clippy::unwrap_used, clippy::expect_used)]
use proptest::prelude::*;

use super::*;

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

struct Fake;

impl Env for Fake {
    fn run_time_ticks(&self, _item: Id) -> Option<i64> {
        Some(3_600 * 1000 * TICKS_PER_MS)
    }

    fn may_play(&self, _user: Id, item: Id) -> bool {
        item != id(99)
    }
}

fn member(n: u8) -> Member {
    Member {
        session: id(n),
        user: id(n + 100),
        user_name: format!("user{n}"),
        ping: DEFAULT_PING_MS,
        buffering: false,
        ignore_wait: false,
        away: None,
    }
}

fn play(items: &[u8]) -> Req {
    Req::Play {
        items: items.iter().map(|n| id(*n)).collect(),
        index: 0,
        start_ticks: 0,
    }
}

fn ready(g: &Group, now: i64, pos: i64) -> Req {
    Req::Ready(Report {
        when: now,
        position_ticks: pos,
        is_playing: false,
        playlist_item: g.queue().current_pid(),
    })
}

fn cmds(out: &[Out], to: Id) -> Vec<String> {
    out.iter()
        .filter(|o| o.to == to && o.kind == "SyncPlayCommand")
        .map(|o| o.data["Command"].as_str().unwrap().to_owned())
        .collect()
}

fn updates(out: &[Out], to: Id) -> Vec<String> {
    out.iter()
        .filter(|o| o.to == to && o.kind == "SyncPlayGroupUpdate")
        .map(|o| o.data["Type"].as_str().unwrap().to_owned())
        .collect()
}

fn two() -> Group {
    let mut g = Group::new(id(200), "movie night".into(), 1000);
    g.join(&Fake, member(1), 1000, true);
    g.join(&Fake, member(2), 1000, false);
    g
}

#[test]
fn a_new_group_is_idle_and_a_joiner_gets_stop() {
    let mut g = Group::new(id(200), "x".into(), 0);
    let out = g.join(&Fake, member(1), 0, true);
    assert_eq!(g.kind(), Kind::Idle);
    assert_eq!(updates(&out, id(1)), ["GroupJoined"]);
    assert_eq!(cmds(&out, id(1)), ["Stop"]);
}

#[test]
fn play_waits_for_everybody_then_plays() {
    let mut g = two();
    let out = g.handle(&Fake, id(1), play(&[5, 6]), 2000);
    assert_eq!(g.kind(), Kind::Waiting);
    assert_eq!(updates(&out, id(2)), ["PlayQueue"]);
    // The first ready client waits paused.
    let r = ready(&g, 2100, 0);
    let out = g.handle(&Fake, id(1), r.clone(), 2100);
    assert_eq!(g.kind(), Kind::Waiting);
    assert_eq!(cmds(&out, id(1)), ["Pause"]);
    // The last one starts everybody.
    let out = g.handle(&Fake, id(2), r, 2200);
    assert_eq!(g.kind(), Kind::Playing);
    assert_eq!(cmds(&out, id(1)), ["Unpause"]);
    assert_eq!(cmds(&out, id(2)), ["Unpause"]);
    g.check().unwrap();
}

#[test]
fn pause_unpause_and_seek() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    let r = ready(&g, 0, 0);
    g.handle(&Fake, id(1), r.clone(), 0);
    g.handle(&Fake, id(2), r, 0);
    assert_eq!(g.kind(), Kind::Playing);
    let out = g.handle(&Fake, id(1), Req::Pause, 10_000);
    assert_eq!(g.kind(), Kind::Paused);
    assert_eq!(cmds(&out, id(2)), ["Pause"]);
    // About ten seconds (minus the start delay) were played.
    assert!(g.position_ticks() > 8 * 1000 * TICKS_PER_MS);
    g.handle(&Fake, id(2), Req::Seek(60_000 * TICKS_PER_MS), 11_000);
    assert_eq!(g.kind(), Kind::Waiting);
    assert_eq!(g.position_ticks(), 60_000 * TICKS_PER_MS);
    // Both report the new place: the group returns to paused (it was paused before).
    let r = ready(&g, 11_100, 60_000 * TICKS_PER_MS);
    g.handle(&Fake, id(1), r.clone(), 11_100);
    g.handle(&Fake, id(2), r, 11_100);
    assert_eq!(g.kind(), Kind::Paused);
    g.check().unwrap();
}

#[test]
fn a_joiner_pauses_a_playing_group() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    let r = ready(&g, 0, 0);
    g.handle(&Fake, id(1), r.clone(), 0);
    g.handle(&Fake, id(2), r, 0);
    let out = g.join(&Fake, member(3), 5_000, false);
    assert_eq!(g.kind(), Kind::Waiting);
    assert_eq!(updates(&out, id(3)), ["GroupJoined", "PlayQueue"]);
    assert_eq!(cmds(&out, id(1)), ["Pause"]);
    assert_eq!(updates(&out, id(1)), ["UserJoined"]);
    g.check().unwrap();
}

#[test]
fn a_silent_client_is_left_behind_after_the_timeout() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    g.handle(&Fake, id(1), ready(&g, 0, 0), 0);
    assert_eq!(g.kind(), Kind::Waiting);
    assert!(g.tick(&Fake, WAIT_TIMEOUT_MS - 1).is_empty());
    let out = g.tick(&Fake, WAIT_TIMEOUT_MS + 1);
    assert_eq!(g.kind(), Kind::Playing);
    assert_eq!(cmds(&out, id(2)), ["Unpause"]);
}

#[test]
fn the_buffering_client_leaving_releases_the_group() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    g.handle(&Fake, id(1), ready(&g, 0, 0), 0);
    let out = g.leave(&Fake, id(2), 100);
    assert_eq!(g.kind(), Kind::Playing);
    assert!(updates(&out, id(2)).contains(&"GroupLeft".to_owned()));
    assert!(updates(&out, id(1)).contains(&"UserLeft".to_owned()));
}

#[test]
fn a_queue_the_group_may_not_play_is_refused() {
    let mut g = two();
    let out = g.handle(&Fake, id(1), play(&[5, 99]), 0);
    // Who asked hears why; the one who lacks the title hears nothing.
    assert_eq!(updates(&out, id(1)), ["LibraryAccessDenied"]);
    assert_eq!(out.len(), 1);
    assert_eq!(g.kind(), Kind::Idle);
}

/// Two in a running group, 10 s in.
fn running() -> Group {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    let r = ready(&g, 0, 0);
    g.handle(&Fake, id(1), r.clone(), 0);
    g.handle(&Fake, id(2), r, 0);
    assert_eq!(g.kind(), Kind::Playing);
    g
}

#[test]
fn a_lost_connection_keeps_the_seat_and_stops_nobody() {
    let mut g = running();
    assert!(g.connection_lost(&Fake, id(2), 10_000).is_empty());
    assert_eq!((g.kind(), g.members().len()), (Kind::Playing, 2));
    let out = g.rejoin(&Fake, id(2), 20_000);
    assert!(
        out.iter().all(|o| o.to == id(2)),
        "only the one who is back"
    );
    assert_eq!(updates(&out, id(2)), ["GroupJoined", "PlayQueue"]);
    assert_eq!(cmds(&out, id(2)), ["Unpause"]);
    // The position belongs to the time it is sent with: clients count on from there.
    let q = &out[1].data["Data"];
    assert_eq!(q["LastUpdate"], format_unix_ms(20_000));
    let start = q["StartPositionTicks"].as_i64().unwrap() / TICKS_PER_MS;
    assert_eq!(start, 20_000 - 2 * DEFAULT_PING_MS);
    assert_eq!(g.kind(), Kind::Playing);
    g.check().unwrap();
}

#[test]
fn nobody_waits_for_somebody_without_a_connection() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    g.handle(&Fake, id(1), ready(&g, 0, 0), 0);
    assert_eq!(g.kind(), Kind::Waiting);
    let out = g.connection_lost(&Fake, id(2), 100);
    assert_eq!(g.kind(), Kind::Playing);
    assert_eq!(cmds(&out, id(1)), ["Unpause"]);
    // Not for the next title either.
    g.handle(&Fake, id(1), play(&[6]), 10_000);
    g.handle(&Fake, id(1), ready(&g, 10_000, 0), 10_000);
    assert_eq!(g.kind(), Kind::Playing);
    assert!(g.given_up(AWAY_MS).is_empty());
    assert_eq!(g.given_up(AWAY_MS + 101), [id(2)]);
}

#[test]
fn the_same_title_from_two_members_counts_once() {
    let mut g = running();
    let end = 100_000;
    assert!(!g.handle(&Fake, id(1), play(&[6]), end).is_empty());
    let pid = g.queue().current_pid();
    assert!(g.handle(&Fake, id(2), play(&[6]), end + 300).is_empty());
    assert_eq!(g.queue().current_pid(), pid);
    // Who asks twice, or later, means it.
    g.handle(&Fake, id(1), play(&[6]), end + 600);
    assert_ne!(g.queue().current_pid(), pid);
    let pid = g.queue().current_pid();
    g.handle(&Fake, id(2), play(&[6]), end + 600 + SAME_PLAY_MS);
    assert_ne!(g.queue().current_pid(), pid);
}

#[test]
fn a_broken_ping_does_not_hold_up_the_start() {
    let mut g = two();
    g.handle(&Fake, id(2), Req::Ping(60_000), 0);
    g.handle(&Fake, id(1), play(&[5]), 0);
    g.handle(&Fake, id(1), ready(&g, 0, 0), 0);
    let out = g.handle(&Fake, id(2), ready(&g, 0, 0), 0);
    let go = out.iter().find(|o| o.data["Command"] == "Unpause").unwrap();
    assert_eq!(go.data["When"], format_unix_ms(2 * MAX_PING_MS));
}

#[test]
fn a_jump_during_a_wait_starts_the_wait_anew() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5]), 0);
    g.handle(&Fake, id(1), Req::Seek(50_000 * TICKS_PER_MS), 29_000);
    assert!(g.tick(&Fake, WAIT_TIMEOUT_MS + 1000).is_empty());
    assert!(!g.tick(&Fake, 29_000 + WAIT_TIMEOUT_MS).is_empty());
}

#[test]
fn stop_goes_idle_and_next_item_moves_on() {
    let mut g = two();
    g.handle(&Fake, id(1), play(&[5, 6]), 0);
    g.handle(&Fake, id(1), ready(&g, 0, 0), 0);
    g.handle(&Fake, id(2), ready(&g, 0, 0), 0);
    let cur = g.queue().current_pid();
    g.handle(&Fake, id(1), Req::NextItem(cur), 1000);
    assert_eq!(g.queue().playing, 1);
    assert_eq!(g.kind(), Kind::Waiting);
    // A stale pid is ignored.
    g.handle(&Fake, id(2), Req::NextItem(cur), 1000);
    assert_eq!(g.queue().playing, 1);
    let out = g.handle(&Fake, id(1), Req::Stop, 2000);
    assert_eq!(g.kind(), Kind::Idle);
    assert_eq!(cmds(&out, id(2)), ["Stop"]);
}

#[derive(Debug, Clone)]
enum Op {
    Join(u8),
    Leave(u8),
    Lost(u8),
    Req(u8, R),
    Tick(i64),
}

#[derive(Debug, Clone)]
enum R {
    Play(u8),
    Unpause,
    Pause,
    Stop,
    Seek(i64),
    Buffer(u8, i64, bool),
    Ready(u8, i64, bool),
    Next(u8),
    Prev(u8),
    Item(u8),
    Repeat(u8),
    Shuffle(bool),
    Ignore(bool),
    Ping(i64),
    Queue(u8, bool),
    Remove(u8, bool),
    Move(u8, i64),
}

fn r_strategy() -> impl Strategy<Value = R> {
    prop_oneof![
        (0u8..4).prop_map(R::Play),
        Just(R::Unpause),
        Just(R::Pause),
        Just(R::Stop),
        (-5i64..5_000_000_000_000).prop_map(R::Seek),
        (0u8..8, 0i64..4_000_000_000_000, any::<bool>()).prop_map(|(p, t, b)| R::Buffer(p, t, b)),
        (0u8..8, 0i64..4_000_000_000_000, any::<bool>()).prop_map(|(p, t, b)| R::Ready(p, t, b)),
        (0u8..8).prop_map(R::Next),
        (0u8..8).prop_map(R::Prev),
        (0u8..8).prop_map(R::Item),
        (0u8..3).prop_map(R::Repeat),
        any::<bool>().prop_map(R::Shuffle),
        any::<bool>().prop_map(R::Ignore),
        (-10i64..100_000).prop_map(R::Ping),
        (0u8..3, any::<bool>()).prop_map(|(n, b)| R::Queue(n, b)),
        (0u8..8, any::<bool>()).prop_map(|(p, c)| R::Remove(p, c)),
        (0u8..8, -3i64..12).prop_map(|(p, i)| R::Move(p, i)),
    ]
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        1 => (1u8..5).prop_map(Op::Join),
        1 => (1u8..5).prop_map(Op::Leave),
        1 => (1u8..5).prop_map(Op::Lost),
        4 => (1u8..5, r_strategy()).prop_map(|(m, r)| Op::Req(m, r)),
        1 => (0i64..60_000).prop_map(Op::Tick),
    ]
}

/// A pid: one of the queue's (by number) or a stranger's.
fn pid(g: &Group, n: u8) -> Id {
    g.queue()
        .items
        .get(usize::from(n))
        .map_or(id(250), |i| i.pid)
}

fn build(g: &Group, r: &R, now: i64) -> Req {
    match r {
        R::Play(n) => play(&(1..=*n + 1).collect::<Vec<_>>()),
        R::Unpause => Req::Unpause,
        R::Pause => Req::Pause,
        R::Stop => Req::Stop,
        R::Seek(t) => Req::Seek(*t),
        R::Buffer(p, t, b) => Req::Buffer(Report {
            when: now,
            position_ticks: *t,
            is_playing: *b,
            playlist_item: pid(g, *p),
        }),
        R::Ready(p, t, b) => Req::Ready(Report {
            when: now - 100,
            position_ticks: *t,
            is_playing: *b,
            playlist_item: pid(g, *p),
        }),
        R::Next(p) => Req::NextItem(pid(g, *p)),
        R::Prev(p) => Req::PreviousItem(pid(g, *p)),
        R::Item(p) => Req::SetPlaylistItem(pid(g, *p)),
        R::Repeat(n) => Req::SetRepeat([Repeat::One, Repeat::All, Repeat::None][usize::from(*n)]),
        R::Shuffle(b) => Req::SetShuffle(if *b {
            Shuffle::Shuffle
        } else {
            Shuffle::Sorted
        }),
        R::Ignore(b) => Req::IgnoreWait(*b),
        R::Ping(p) => Req::Ping(*p),
        R::Queue(n, b) => Req::Queue {
            items: vec![id(10 + *n)],
            mode: if *b {
                QueueMode::Queue
            } else {
                QueueMode::QueueNext
            },
        },
        R::Remove(p, c) => Req::RemoveFromPlaylist {
            ids: vec![pid(g, *p)],
            clear: *c,
            clear_playing: *c && *p % 2 == 0,
        },
        R::Move(p, i) => Req::MovePlaylistItem {
            id: pid(g, *p),
            new_index: *i,
        },
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    /// Any order of joins, leaves, requests and clock jumps keeps the group consistent, and
    /// only members (or the one who just left) are ever written to.
    #[test]
    fn random_commands_never_break_a_group(ops in proptest::collection::vec(op_strategy(), 1..120)) {
        let mut g = Group::new(id(200), "p".into(), 0);
        let mut now = 0i64;
        let mut ever: Vec<u8> = Vec::new();
        for op in ops {
            now += 250;
            let out = match op {
                Op::Join(n) => {
                    if g.has(id(n)) { g.rejoin(&Fake, id(n), now) }
                    else { ever.push(n); g.join(&Fake, member(n), now, g.is_empty()) }
                }
                Op::Leave(n) => g.leave(&Fake, id(n), now),
                Op::Lost(n) => g.connection_lost(&Fake, id(n), now),
                Op::Req(n, r) => { let req = build(&g, &r, now); g.handle(&Fake, id(n), req, now) }
                Op::Tick(ms) => { now += ms; g.tick(&Fake, now) }
            };
            if let Err(e) = g.check() {
                return Err(TestCaseError::fail(format!("{e}: {g:?}")));
            }
            for o in &out {
                prop_assert!(ever.iter().any(|n| id(*n) == o.to));
                prop_assert!(o.kind == "SyncPlayCommand" || o.kind == "SyncPlayGroupUpdate");
            }
        }
    }
}
