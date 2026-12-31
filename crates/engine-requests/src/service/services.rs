//! The streaming services of the server's country, as TMDB names them (data of JustWatch).

use std::collections::BTreeMap;

use engine_domain::requests::RequestKind;
use serde::Serialize;
use serde_json::Value;

use super::rows::{Call, Streams, popular_at};
use super::{Actor, Duration, EngineError, Requests, Result, valid_poster_path};

/// Most services an answer names, the best known ones of the country first.
const MAX_SERVICES: usize = 20;
/// Whether a service streams anything is looked at once a day, and nobody waits longer for it.
const STREAMS_MS: i64 = 86_400_000;
const STREAMS_WAIT: Duration = Duration::from_secs(3);

/// One streaming service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    /// TMDB's number, for `service=` of a popular row.
    pub id: i64,
    pub name: String,
    /// Path for the picture route.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Services {
    /// The country they count for (`DE`).
    pub region: String,
    pub services: Vec<Service>,
}

/// TMDB's lists for films and for series as one, in the order of the country.
fn merged(lists: &[Value], region: &str) -> Vec<Service> {
    let mut all: BTreeMap<i64, (i64, Service)> = BTreeMap::new();
    for x in lists
        .iter()
        .filter_map(|v| v.get("results").and_then(Value::as_array))
        .flatten()
    {
        let text = |k: &str| x.get(k).and_then(Value::as_str).map(str::trim);
        let (Some(id), Some(name)) = (
            x.get("provider_id").and_then(Value::as_i64),
            text("provider_name").filter(|n| !n.is_empty()),
        ) else {
            continue;
        };
        let place = x
            .get("display_priorities")
            .and_then(|p| p.get(region))
            .or_else(|| x.get("display_priority"))
            .and_then(Value::as_i64)
            .unwrap_or(i64::MAX);
        let entry = all.entry(id).or_insert_with(|| {
            let logo = text("logo_path").filter(|p| valid_poster_path(p));
            let service = Service {
                id,
                name: name.to_owned(),
                logo: logo.map(str::to_owned),
            };
            (place, service)
        });
        entry.0 = entry.0.min(place);
    }
    let mut all: Vec<_> = all.into_values().collect();
    all.sort_by_key(|(place, s)| (*place, s.id));
    all.into_iter().map(|(_, s)| s).collect()
}

impl Requests {
    /// The streaming services of the server's country. Without a known country there are none. A shop
    /// that only rents out or sells is left out once that is known.
    pub async fn services(&self, a: &Actor) -> Result<Services> {
        self.need_request(a)?;
        self.throttle(a)?;
        let region = self.source()?.region();
        if region.is_empty() {
            return Ok(Services {
                region,
                services: Vec::new(),
            });
        }
        let list = |kind: RequestKind| {
            self.kept_first(Call::Raw(
                format!("watch/providers/{}", kind.as_str()),
                vec![("watch_region".to_owned(), region.clone())],
            ))
        };
        let (films, shows) = tokio::join!(list(RequestKind::Movie), list(RequestKind::Tv));
        // One of the two is enough.
        let lists: Vec<Value> = match (films, shows) {
            (Err(e), Err(_)) => return Err(e),
            (f, s) => [f, s]
                .into_iter()
                .filter_map(|v| v.ok()?.json().ok())
                .collect(),
        };
        let mut services = merged(&lists, &region);
        services.truncate(MAX_SERVICES);
        self.learn_streams(&region, &services).await;
        let rt = self.rt();
        services.retain(|s| {
            let known = rt.tmdb.streams.get(&(region.clone(), s.id));
            known.is_none_or(|(_, streams)| *streams)
        });
        drop(rt);
        Ok(Services { region, services })
    }

    /// Finds out which services stream anything. These are the very answers their rows need next.
    /// Only a service nobody looked at yet is waited for, and not for long.
    async fn learn_streams(&self, region: &str, services: &[Service]) {
        let now = self.now();
        let mut wait = false;
        let mut tasks = tokio::task::JoinSet::new();
        for s in services {
            let key = (region.to_owned(), s.id);
            {
                // The next look is set at once: people who come meanwhile do not start it again.
                let mut rt = self.rt();
                match rt.tmdb.streams.get_mut(&key) {
                    Some((until, _)) if *until > now => continue,
                    Some((until, _)) => *until = now + STREAMS_MS,
                    None => wait = true,
                }
            }
            let svc = self.clone();
            tasks.spawn(async move {
                if let Some(streams) = svc.streams(&key).await {
                    let until = svc.now() + STREAMS_MS;
                    svc.rt().tmdb.streams.insert(key, (until, streams));
                }
            });
        }
        let all = tokio::spawn(async move { while tasks.join_next().await.is_some() {} });
        if wait {
            let _ = tokio::time::timeout(STREAMS_WAIT, all).await;
        }
    }

    /// `None`: TMDB did not say.
    async fn streams(&self, (region, service): &(String, i64)) -> Option<bool> {
        let at = Streams {
            region: region.clone(),
            service: *service,
        };
        for kind in [RequestKind::Movie, RequestKind::Tv] {
            let v: std::result::Result<_, EngineError> = self.kept(&popular_at(&at, kind)?).await;
            let v = v.ok()?.json().ok()?;
            if !v.get("results")?.as_array()?.is_empty() {
                return Some(true);
            }
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn films_and_series_make_one_list_in_the_order_of_the_country() {
        let films = json!({"results": [
            {"provider_id": 9, "provider_name": "Prime", "logo_path": "/p.jpg", "display_priority": 0, "display_priorities": {"DE": 4, "US": 0}},
            {"provider_id": 8, "provider_name": " Netflix ", "logo_path": "/n.jpg", "display_priorities": {"DE": 1}},
            {"provider_id": 7, "provider_name": ""},
            {"provider_name": "no number"}
        ]});
        let shows = json!({"results": [
            {"provider_id": 8, "provider_name": "Netflix", "logo_path": "/n.jpg", "display_priorities": {"DE": 2}},
            {"provider_id": 5, "provider_name": "Mediathek", "logo_path": "/../x", "display_priorities": {"DE": 3}}
        ]});
        let l = merged(&[films, shows], "DE");
        let said: Vec<_> = l
            .iter()
            .map(|s| (s.id, s.name.as_str(), s.logo.as_deref()))
            .collect();
        assert_eq!(
            said,
            [
                (8, "Netflix", Some("/n.jpg")),
                (5, "Mediathek", None),
                (9, "Prime", Some("/p.jpg"))
            ]
        );
        assert!(merged(&[json!({})], "DE").is_empty());
    }
}
