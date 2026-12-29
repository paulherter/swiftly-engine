//! `seasonStatus` of a show detail: one row per season, so a client can show every season on one
//! series page and request the ones that are missing.

use engine_domain::requests::{
    Request, RequestOptions, RequestState, SeasonHave, SeasonInfo, TitleDetail,
};
use serde::Serialize;

/// What one season is, by the same words as a discover tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SeasonStatus {
    /// Every aired episode is in the library.
    Available,
    /// Some episodes are in the library.
    Partial,
    /// Asked for and approved or running.
    Requested,
    /// Asked for, waiting for approval.
    Pending,
    /// Not out yet (air date in the future, or no aired episode); can be requested.
    Upcoming,
    /// Out, not in the library, not asked for.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonStatusView {
    pub season: u32,
    /// Episodes TMDB lists.
    pub episodes: u32,
    /// Episodes that have aired.
    pub aired: u32,
    /// Episodes in the library.
    pub have: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_date: Option<String>,
    pub status: SeasonStatus,
    /// Part of a request that still counts, whatever is here of it: it cannot be asked for twice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
}

/// The request state that counts for one season: a request without a season list covers every
/// season. Pending only shows when nothing is approved or running.
fn requested(requests: &[Request], season: u32) -> Option<SeasonStatus> {
    let mut found = None;
    for r in requests {
        let state = if r.seasons.is_empty() {
            Some(r.state)
        } else {
            r.seasons
                .iter()
                .find(|s| s.season == season)
                .map(|s| s.state)
        };
        match state {
            Some(RequestState::Approved | RequestState::Processing) => {
                return Some(SeasonStatus::Requested);
            }
            Some(RequestState::Pending) => found = Some(SeasonStatus::Pending),
            _ => {}
        }
    }
    found
}

fn row(
    info: &SeasonInfo,
    have: &[SeasonHave],
    requests: &[Request],
    today: &str,
) -> SeasonStatusView {
    let have_n = have
        .iter()
        .filter(|h| h.season == info.number)
        .map(|h| h.episodes)
        .sum::<u32>();
    let future = info.air_date.as_deref().is_some_and(|d| d > today);
    let status = if info.episodes > 0 && have_n >= info.episodes {
        SeasonStatus::Available
    } else if have_n > 0 {
        SeasonStatus::Partial
    } else if let Some(s) = requested(requests, info.number) {
        s
    } else if info.episodes == 0 || future {
        SeasonStatus::Upcoming
    } else {
        SeasonStatus::None
    };
    SeasonStatusView {
        season: info.number,
        episodes: info.total.max(info.episodes),
        aired: info.episodes,
        have: have_n,
        air_date: info.air_date.clone(),
        status,
        asked: requests
            .iter()
            .any(|r| r.seasons.is_empty() || r.seasons.iter().any(|s| s.season == info.number)),
    }
}

/// Every season of a show, in order; season 0 only when the request options allow specials.
pub(super) fn season_status(
    d: &TitleDetail,
    have: &[SeasonHave],
    requests: &[Request],
    options: &RequestOptions,
    today: &str,
) -> Vec<SeasonStatusView> {
    let mut all: Vec<&SeasonInfo> = d.seasons.iter().collect();
    if options.specials
        && let Some(s) = d.specials.as_ref()
        && !all.iter().any(|i| i.number == 0)
    {
        all.push(s);
    }
    all.retain(|i| options.allows_season(i.number));
    all.sort_by_key(|i| i.number);
    all.into_iter()
        .map(|i| row(i, have, requests, today))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_domain::Id;
    use engine_domain::requests::{DiscoverCard, RequestKind, RequestSeason, TitleFacts};

    fn season(number: u32, aired: u32, total: u32, air: Option<&str>) -> SeasonInfo {
        SeasonInfo {
            number,
            episodes: aired,
            total,
            air_date: air.map(str::to_owned),
        }
    }

    fn detail(seasons: Vec<SeasonInfo>, specials: Option<SeasonInfo>) -> TitleDetail {
        TitleDetail {
            card: DiscoverCard {
                kind: RequestKind::Tv,
                tmdb_id: 1,
                title: "T".into(),
                year: None,
                poster: None,
                overview: None,
                rating: None,
                release_date: None,
            },
            tvdb_id: None,
            seasons,
            specials,
            anime: false,
            facts: TitleFacts::default(),
            page: Default::default(),
        }
    }

    fn req(state: RequestState, seasons: &[(u32, RequestState)]) -> Request {
        Request {
            id: Id::from_bytes([1; 16]),
            user_id: Id::from_bytes([1; 16]),
            kind: RequestKind::Tv,
            is_4k: false,
            tmdb_id: Some(1),
            tvdb_id: None,
            title: "T".into(),
            year: None,
            poster: None,
            state,
            approved_by: None,
            arr_service_id: None,
            arr_id: None,
            profile_id: None,
            root_folder: None,
            tags: vec![],
            series_type: None,
            language_profile_id: None,
            progress: None,
            created_at: 0,
            updated_at: 0,
            error: None,
            seasons: seasons
                .iter()
                .map(|(s, st)| RequestSeason {
                    season: *s,
                    state: *st,
                    episodes: 0,
                })
                .collect(),
        }
    }

    fn have(season: u32, episodes: u32) -> SeasonHave {
        SeasonHave { season, episodes }
    }

    const TODAY: &str = "2026-12-07";

    #[test]
    fn library_decides_available_and_partial() {
        let d = detail(
            vec![
                season(1, 10, 10, Some("2020-01-01")),
                season(2, 10, 10, Some("2021-01-01")),
                season(3, 8, 10, Some("2026-10-01")),
            ],
            None,
        );
        let out = season_status(
            &d,
            &[have(1, 10), have(2, 4), have(3, 8)],
            &[],
            &RequestOptions::default(),
            TODAY,
        );
        let st: Vec<_> = out.iter().map(|r| r.status).collect();
        assert_eq!(
            st,
            [
                SeasonStatus::Available,
                SeasonStatus::Partial,
                SeasonStatus::Available
            ]
        );
        // The running season counts against aired episodes, and shows the TMDB total.
        assert_eq!((out[2].aired, out[2].episodes, out[2].have), (8, 10, 8));
    }

    #[test]
    fn upcoming_by_date_or_without_aired_episodes() {
        let d = detail(
            vec![
                season(1, 5, 5, Some("2020-01-01")),
                season(2, 0, 8, Some("2026-12-16")),
                season(3, 0, 0, None),
                season(4, 6, 6, Some("2026-12-08")),
            ],
            None,
        );
        let st: Vec<_> = season_status(&d, &[], &[], &RequestOptions::default(), TODAY)
            .iter()
            .map(|r| r.status)
            .collect();
        assert_eq!(
            st,
            [
                SeasonStatus::None,
                SeasonStatus::Upcoming,
                SeasonStatus::Upcoming,
                SeasonStatus::Upcoming
            ]
        );
    }

    #[test]
    fn requests_cover_their_seasons_or_all() {
        let d = detail(
            vec![
                season(1, 5, 5, Some("2020-01-01")),
                season(2, 5, 5, Some("2021-01-01")),
                season(3, 0, 8, Some("2027-01-01")),
            ],
            None,
        );
        let one = [req(
            RequestState::Pending,
            &[(2, RequestState::Pending), (3, RequestState::Approved)],
        )];
        let st: Vec<_> = season_status(&d, &[], &one, &RequestOptions::default(), TODAY)
            .iter()
            .map(|r| r.status)
            .collect();
        // A requested upcoming season shows as requested, not upcoming.
        assert_eq!(
            st,
            [
                SeasonStatus::None,
                SeasonStatus::Pending,
                SeasonStatus::Requested
            ]
        );
        // A whole-series request without a season list covers every season; approved beats
        // pending from a second request.
        let all = [
            req(RequestState::Pending, &[]),
            req(RequestState::Processing, &[]),
        ];
        let st: Vec<_> = season_status(&d, &[], &all, &RequestOptions::default(), TODAY)
            .iter()
            .map(|r| r.status)
            .collect();
        assert!(st.iter().all(|s| *s == SeasonStatus::Requested));
        // The library wins over a request.
        let out = season_status(&d, &[have(1, 5)], &all, &RequestOptions::default(), TODAY);
        assert_eq!(out[0].status, SeasonStatus::Available);
    }

    #[test]
    fn a_season_that_is_partly_here_says_that_it_was_asked_for() {
        let d = detail(
            vec![
                season(1, 5, 5, Some("2020-01-01")),
                season(2, 5, 5, Some("2021-01-01")),
            ],
            None,
        );
        let q = [req(
            RequestState::PartiallyAvailable,
            &[(1, RequestState::PartiallyAvailable)],
        )];
        let have = [have(1, 2), have(2, 2)];
        let out = season_status(&d, &have, &q, &RequestOptions::default(), TODAY);
        let got: Vec<_> = out.iter().map(|r| (r.status, r.asked)).collect();
        assert_eq!(
            got,
            [
                (SeasonStatus::Partial, true),
                (SeasonStatus::Partial, false)
            ]
        );
    }

    #[test]
    fn specials_follow_the_option() {
        let d = detail(
            vec![season(1, 5, 5, Some("2020-01-01"))],
            Some(season(0, 3, 3, None)),
        );
        let on = season_status(&d, &[have(0, 3)], &[], &RequestOptions::default(), TODAY);
        assert_eq!(on.len(), 2);
        assert_eq!((on[0].season, on[0].status), (0, SeasonStatus::Available));
        let off = RequestOptions {
            specials: false,
            ..RequestOptions::default()
        };
        let out = season_status(&d, &[have(0, 3)], &[], &off, TODAY);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].season, 1);
    }
}
