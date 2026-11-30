//! Tests of the frozen `engine-domain` contract: names, serde forms and error mapping.

use std::str::FromStr;

use engine_domain::{
    Confidence, EngineError, Event, FileKind, Id, ItemKind, JobKind, JobSpec, Locality, Provider,
    ScanState, ScanStats,
};

#[test]
fn item_kind_text_is_the_lowercase_name() {
    let names: Vec<&str> = ItemKind::ALL.iter().map(|k| k.as_str()).collect();
    assert_eq!(
        names,
        [
            "movie",
            "video",
            "series",
            "season",
            "episode",
            "collection",
            "artist",
            "album",
            "track"
        ]
    );
    for kind in ItemKind::ALL {
        assert_eq!(kind.as_str(), format!("{kind:?}").to_lowercase());
        assert_eq!(ItemKind::from_str(kind.as_str()), Ok(*kind));
        assert_eq!(
            serde_json::to_value(kind).unwrap(),
            serde_json::json!(kind.as_str())
        );
    }
    assert!(ItemKind::from_str("Movie").is_err());
    assert!(ItemKind::Series.is_container());
    assert!(!ItemKind::Video.is_container());
}

#[test]
fn other_enums_use_lowercase_names() {
    assert_eq!(FileKind::Nfo.as_str(), "nfo");
    assert_eq!(Provider::MusicBrainz.as_str(), "musicbrainz");
    assert_eq!(Confidence::Optimistic.as_str(), "optimistic");
    assert_eq!(Locality::Remote.as_str(), "remote");
    for p in Provider::ALL {
        assert_eq!(Provider::from_str(p.as_str()), Ok(*p));
    }
}

#[test]
fn scan_state_has_two_measuring_points() {
    let probing = ScanState::Probing { done: 3, total: 10 };
    assert!(!probing.is_terminal());
    assert_eq!(
        serde_json::to_value(&probing).unwrap(),
        serde_json::json!({"state": "probing", "done": 3, "total": 10})
    );
    let done = ScanState::Done {
        stats: ScanStats::default(),
    };
    assert!(done.is_terminal());
    let back: ScanState = serde_json::from_value(serde_json::to_value(&done).unwrap()).unwrap();
    assert_eq!(back, done);
}

#[test]
fn scan_progress_event_carries_searchable() {
    let library = Id::from_bytes([7; 16]);
    let event = Event::ScanProgress {
        library,
        state: ScanState::Parsing {
            done: 200,
            total: 200,
        },
        searchable: true,
    };
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["event"], "scan_progress");
    assert_eq!(json["searchable"], true);
    let back: Event = serde_json::from_value(json).unwrap();
    assert_eq!(back, event);
}

#[test]
fn io_errors_map_to_engine_errors() {
    use std::io::{Error, ErrorKind};
    assert_eq!(
        EngineError::from(Error::from(ErrorKind::StorageFull)),
        EngineError::DiskFull
    );
    assert_eq!(
        EngineError::from(Error::from(ErrorKind::NotFound)),
        EngineError::NotFound
    );
    assert_eq!(
        EngineError::from(Error::from(ErrorKind::PermissionDenied)),
        EngineError::Forbidden
    );
    assert!(matches!(
        EngineError::from(Error::other("boom")),
        EngineError::Io(_)
    ));
    assert_eq!(
        EngineError::invalid("roots", "overlap").to_string(),
        "invalid roots: overlap"
    );
}

#[test]
fn job_spec_defaults() {
    let spec = JobSpec::new(JobKind::Probe, "file:1");
    assert_eq!(spec.kind.as_str(), "probe");
    assert_eq!(spec.priority, 0);
    assert!(spec.not_before.is_none());
}
