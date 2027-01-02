#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use engine_domain::{Id, PlayNote, PlayPhase, SettingRepo};
use engine_requests::crypto::Seal;
use engine_scrobble::memory::MemoryRepo;
use engine_scrobble::mock::Server;
use engine_scrobble::{ScrobbleConfig, Scrobbler, TrackLookup, TrackMeta};

pub fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

pub const USER: u8 = 1;
pub const TRACK: u8 = 9;

#[derive(Default)]
pub struct Settings(Mutex<HashMap<String, serde_json::Value>>);

impl SettingRepo for Settings {
    fn get(&self, key: &str) -> engine_domain::Result<Option<serde_json::Value>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: serde_json::Value, _now: i64) -> engine_domain::Result<()> {
        self.0.lock().unwrap().insert(key.to_owned(), value);
        Ok(())
    }
    fn list(&self) -> engine_domain::Result<Vec<(String, serde_json::Value)>> {
        Ok(self.0.lock().unwrap().clone().into_iter().collect())
    }
    fn remove(&self, key: &str) -> engine_domain::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

pub struct Tracks;

impl TrackLookup for Tracks {
    fn track(&self, item: Id) -> Option<TrackMeta> {
        (item == id(TRACK)).then(|| TrackMeta {
            artist: "Daft Punk".into(),
            title: "Digital Love".into(),
            album: Some("Discovery".into()),
            track_no: Some(3),
            duration_ms: None,
            mbid_track: Some("11111111-1111-1111-1111-111111111111".into()),
            mbid_artist: None,
            mbid_release: None,
        })
    }
}

pub struct Rig {
    pub s: Scrobbler,
    pub repo: Arc<MemoryRepo>,
    pub lb: Server,
    pub lf: Server,
    pub clock: Arc<AtomicI64>,
}

impl Rig {
    pub async fn new() -> Rig {
        let repo = Arc::new(MemoryRepo::default());
        let settings = Arc::new(Settings::default());
        let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
        let c2 = Arc::clone(&clock);
        let s = Scrobbler::new(ScrobbleConfig {
            repo: Arc::clone(&repo) as Arc<dyn engine_domain::ScrobbleRepo>,
            settings,
            lookup: Arc::new(Tracks),
            seal: Seal::new(b"master"),
            clock: Arc::new(move || c2.load(Ordering::SeqCst)),
            version: "test".into(),
        });
        let lb = Server::start().await;
        let lf = Server::start().await;
        lb.always(
            "/1/validate-token",
            200,
            r#"{"code":200,"valid":true,"user_name":"lbuser"}"#,
        );
        s.set_admin_config(engine_scrobble::AdminPatch {
            lastfm_api_key: Some("KEY".into()),
            lastfm_secret: Some("SHARED".into()),
            listenbrainz_url: Some(lb.base()),
            lastfm_url: Some(format!("{}/2.0/", lf.base())),
        })
        .unwrap();
        Rig {
            s,
            repo,
            lb,
            lf,
            clock,
        }
    }

    pub fn advance(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }

    pub fn note(&self, phase: PlayPhase, pos: i64) -> PlayNote {
        PlayNote {
            user: id(USER),
            device: id(2),
            item: id(TRACK),
            phase,
            position_ms: pos,
            paused: false,
            duration_ms: Some(200_000),
            at_ms: self.now(),
            heard_at: None,
        }
    }

    /// Plays 120 s of the track: start, progress every 30 s, stop.
    pub async fn play_through(&self) {
        use engine_domain::{ScrobbleRepo, ScrobbleService};
        let on = |svc| {
            self.repo
                .scrobble_accounts(id(USER))
                .unwrap()
                .iter()
                .any(|a| a.service == svc && a.enabled)
        };
        let (lb_on, lf_on) = (
            on(ScrobbleService::ListenBrainz),
            on(ScrobbleService::LastFm),
        );
        let (lb_n, lf_n) = (self.lb.seen().len(), self.lf.seen().len());
        self.s.handle(self.note(PlayPhase::Start, 0)).await;
        // The now playing goes out in the background; wait until it has arrived, so the scripted
        // answers of the scrobble that follows are not taken by it.
        if lb_on {
            self.lb.wait(lb_n + 1).await;
        }
        if lf_on {
            self.lf.wait(lf_n + 1).await;
        }
        for i in 1..=4 {
            self.advance(30_000);
            self.s
                .handle(self.note(PlayPhase::Progress, i * 30_000))
                .await;
        }
        self.s.handle(self.note(PlayPhase::Stop, 120_000)).await;
    }
}
