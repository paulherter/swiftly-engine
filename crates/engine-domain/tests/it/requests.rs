//! REQ-01: the request state machine, every (state, event) pair.
#![allow(clippy::unwrap_used)]

use engine_domain::requests::{Have, RequestEvent as E, RequestState as S, transition};

fn events() -> Vec<E> {
    vec![
        E::Approve,
        E::Decline,
        E::Sent,
        E::SendFailed,
        E::Retry,
        E::GivenBack,
        E::Library(Have::Nothing),
        E::Library(Have::Some),
        E::Library(Have::All),
    ]
}

/// The whole table. Everything not listed is illegal.
fn legal() -> Vec<(S, E, S)> {
    use Have::{All, Nothing, Some as Part};
    vec![
        (S::Pending, E::Approve, S::Approved),
        (S::Pending, E::Decline, S::Declined),
        (S::Pending, E::Library(All), S::Available),
        (S::Pending, E::Library(Part), S::Pending),
        (S::Pending, E::Library(Nothing), S::Pending),
        (S::Approved, E::Decline, S::Declined),
        (S::Approved, E::Sent, S::Processing),
        (S::Approved, E::SendFailed, S::Failed),
        (S::Approved, E::Library(All), S::Available),
        (S::Approved, E::Library(Part), S::PartiallyAvailable),
        (S::Approved, E::Library(Nothing), S::Approved),
        (S::Processing, E::Decline, S::Declined),
        (S::Processing, E::Sent, S::Processing),
        (S::Processing, E::SendFailed, S::Failed),
        (S::Processing, E::GivenBack, S::Approved),
        (S::Processing, E::Library(All), S::Available),
        (S::Processing, E::Library(Part), S::PartiallyAvailable),
        (S::Processing, E::Library(Nothing), S::Processing),
        (S::PartiallyAvailable, E::Decline, S::Declined),
        (S::PartiallyAvailable, E::Sent, S::PartiallyAvailable),
        (S::PartiallyAvailable, E::Library(All), S::Available),
        (
            S::PartiallyAvailable,
            E::Library(Part),
            S::PartiallyAvailable,
        ),
        (
            S::PartiallyAvailable,
            E::Library(Nothing),
            S::PartiallyAvailable,
        ),
        (S::Available, E::Library(All), S::Available),
        (S::Available, E::Library(Part), S::Available),
        (S::Available, E::Library(Nothing), S::Available),
        (S::Declined, E::Approve, S::Approved),
        (S::Failed, E::Decline, S::Declined),
        (S::Failed, E::Retry, S::Approved),
        (S::Failed, E::Library(All), S::Available),
        (S::Failed, E::Library(Part), S::PartiallyAvailable),
        (S::Failed, E::Library(Nothing), S::Failed),
    ]
}

#[test]
fn req_01_transition_table() {
    let table = legal();
    for from in S::ALL {
        for e in events() {
            let want = table
                .iter()
                .find(|(f, ev, _)| *f == from && *ev == e)
                .map(|t| t.2);
            match (transition(from, &e), want) {
                (Ok(got), Some(w)) => assert_eq!(got, w, "{from} + {e:?}"),
                (Err(_), None) => {}
                (got, want) => panic!("{from} + {e:?}: got {got:?}, table says {want:?}"),
            }
        }
    }
}

#[test]
fn states_round_trip_through_text() {
    for s in S::ALL {
        assert_eq!(s.as_str().parse::<S>().unwrap(), s);
    }
    assert!("nope".parse::<S>().is_err());
}

// R1: the permission bits are Seerr's exact numbers (server/lib/permissions.ts). The apps and the
// Seerr importer read these numbers, so a change here is a break.
mod perm {
    use engine_domain::requests::{RequestKind, RequestPerm as P, RequestRights};

    #[test]
    fn the_bits_are_seerrs_numbers() {
        let want: [(P, u32); 29] = [
            (P::ADMIN, 2),
            (P::MANAGE_SETTINGS, 4),
            (P::MANAGE_USERS, 8),
            (P::MANAGE_REQUESTS, 16),
            (P::REQUEST, 32),
            (P::VOTE, 64),
            (P::AUTO_APPROVE, 128),
            (P::AUTO_APPROVE_MOVIE, 256),
            (P::AUTO_APPROVE_TV, 512),
            (P::REQUEST_4K, 1024),
            (P::REQUEST_4K_MOVIE, 2048),
            (P::REQUEST_4K_TV, 4096),
            (P::REQUEST_ADVANCED, 8192),
            (P::REQUEST_VIEW, 16384),
            (P::AUTO_APPROVE_4K, 32768),
            (P::AUTO_APPROVE_4K_MOVIE, 65536),
            (P::AUTO_APPROVE_4K_TV, 131_072),
            (P::REQUEST_MOVIE, 262_144),
            (P::REQUEST_TV, 524_288),
            (P::MANAGE_ISSUES, 1_048_576),
            (P::VIEW_ISSUES, 2_097_152),
            (P::CREATE_ISSUES, 4_194_304),
            (P::AUTO_REQUEST, 8_388_608),
            (P::AUTO_REQUEST_MOVIE, 16_777_216),
            (P::AUTO_REQUEST_TV, 33_554_432),
            (P::RECENT_VIEW, 67_108_864),
            (P::WATCHLIST_VIEW, 134_217_728),
            (P::MANAGE_BLOCKLIST, 268_435_456),
            (P::VIEW_BLOCKLIST, 1_073_741_824),
        ];
        for (p, n) in want {
            assert_eq!(p.bits(), n);
        }
        let all = want.iter().fold(0, |a, (_, n)| a | n);
        assert_eq!(P::ALL.bits(), all);
    }

    #[test]
    fn the_json_permissions_field_is_the_bit_number_and_old_flags_map_into_it() {
        let r = RequestRights::default();
        let j = serde_json::to_value(&r).unwrap();
        // Reporting a problem (issues, 4_194_304) is part of the default rights.
        assert_eq!(j["perm"], 32 | 262_144 | 524_288 | 16_384 | 4_194_304);
        assert_eq!(j["request"], true);
        assert_eq!(j["manage"], false);
        // A row written before the bits existed.
        let old: RequestRights = serde_json::from_value(serde_json::json!({
            "request": true, "request4k": true, "autoApprove": true, "manage": true,
            "advanced": true, "quotaMovies": null, "quotaSeries": 3, "quotaDays": 14
        }))
        .unwrap();
        assert!(old.manage() && old.advanced() && old.can_request_4k());
        assert!(old.auto_approves(RequestKind::Movie, true));
        assert!(old.auto_approves(RequestKind::Tv, false));
        assert!(old.view_all());
        assert_eq!(
            (old.quota_movies, old.quota_series, old.quota_days),
            (None, Some(3), 14)
        );
        assert!(!old.quota_inherit, "an old row keeps its own quota");
        // The new form round-trips.
        let back: RequestRights =
            serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
        assert_eq!(back, old);
        // A row with only some flags: the rest is the default (request on).
        let bare: RequestRights =
            serde_json::from_value(serde_json::json!({"manage": true})).unwrap();
        assert!(bare.manage() && bare.can_request(RequestKind::Movie, false) && bare.view_all());
        assert!(!bare.can_request_4k());
        // Unknown bits are dropped.
        let odd: RequestRights = serde_json::from_value(serde_json::json!({"perm": 1})).unwrap();
        assert_eq!(odd.perm.bits(), 0);
    }

    #[test]
    fn admin_overrides_and_the_kind_bits_split_requests_and_auto_approve() {
        let mut r = RequestRights {
            perm: P::REQUEST_MOVIE,
            ..RequestRights::default()
        };
        assert!(r.can_request(RequestKind::Movie, false));
        assert!(!r.can_request(RequestKind::Tv, false));
        assert!(!r.can_request(RequestKind::Movie, true));
        r.grant(P::AUTO_APPROVE_TV);
        assert!(r.auto_approves(RequestKind::Tv, false));
        assert!(!r.auto_approves(RequestKind::Movie, false));
        assert!(!r.auto_approves(RequestKind::Tv, true));
        assert!(RequestRights::admin().auto_approves(RequestKind::Tv, true));
    }
}

mod rights_input {
    use engine_domain::requests::{RequestKind, RequestRights};

    #[test]
    fn four_k_without_the_plain_request_right_stays_off() {
        let r: RequestRights =
            serde_json::from_value(serde_json::json!({"request": false, "request4k": true}))
                .unwrap();
        assert!(!r.can_request_4k() && !r.can_request(RequestKind::Movie, true));
    }

    #[test]
    fn perm_and_flags_that_disagree_are_refused_and_equal_ones_are_fine() {
        let bad = serde_json::from_value::<RequestRights>(
            serde_json::json!({"perm": 32, "manage": true}),
        );
        assert!(bad.is_err());
        let own = serde_json::to_value(RequestRights::default()).unwrap();
        let back: RequestRights = serde_json::from_value(own).unwrap();
        assert!(!back.from_flags);
        let flags: RequestRights =
            serde_json::from_value(serde_json::json!({"manage": true})).unwrap();
        assert!(flags.from_flags);
    }
}

#[test]
fn auto_request_needs_the_bit_of_the_kind_and_the_plain_request_right() {
    use engine_domain::requests::{RequestKind, RequestOptions, RequestPerm as P, RequestRights};
    let with = |bits: P| RequestRights {
        perm: bits,
        ..RequestRights::default()
    };
    let movie_tv = |r: &RequestRights| {
        (
            r.auto_requests(RequestKind::Movie),
            r.auto_requests(RequestKind::Tv),
        )
    };
    assert_eq!(movie_tv(&with(P::REQUEST_ALL)), (false, false));
    assert_eq!(
        movie_tv(&with(P::REQUEST_ALL | P::AUTO_REQUEST)),
        (true, true)
    );
    assert_eq!(
        movie_tv(&with(P::REQUEST_ALL | P::AUTO_REQUEST_MOVIE)),
        (true, false)
    );
    assert_eq!(
        movie_tv(&with(P::REQUEST_ALL | P::AUTO_REQUEST_TV)),
        (false, true)
    );
    // The bit without the right to ask is nothing.
    assert_eq!(movie_tv(&with(P::AUTO_REQUEST)), (false, false));
    // Off by default for everybody, admins included: whoever only wanted to note a title must not
    // request whole shows unasked. An admin turns the bit on like anyone else.
    assert_eq!(movie_tv(&RequestRights::admin()), (false, false));
    assert_eq!(
        movie_tv(&RequestRights {
            perm: RequestRights::admin().perm.union(P::AUTO_REQUEST_TV),
            ..RequestRights::admin()
        }),
        (false, true)
    );
    // The switches default to how requests always worked.
    let o = RequestOptions::default();
    assert!(o.partial_seasons && o.specials && o.allows_season(0));
    assert!(
        !RequestOptions {
            specials: false,
            ..o
        }
        .allows_season(0)
    );
    assert!(
        RequestOptions {
            specials: false,
            ..o
        }
        .allows_season(1)
    );
}
