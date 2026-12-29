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
            "track",
            "extra",
            "photo",
            "photo_album",
            "folder",
            "book",
            "audio_book"
        ]
    );
    for kind in ItemKind::ALL {
        let snake: String = format!("{kind:?}")
            .chars()
            .enumerate()
            .flat_map(|(i, c)| {
                let sep = (i > 0 && c.is_ascii_uppercase()).then_some('_');
                sep.into_iter().chain(c.to_lowercase())
            })
            .collect();
        assert_eq!(kind.as_str(), snake);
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

#[test]
fn issue_enums_keep_seerrs_numbers_and_names() {
    use engine_domain::issues::{IssueChange, IssueStatus, IssueType};
    let nums: Vec<u8> = IssueType::ALL.iter().map(|t| t.number()).collect();
    assert_eq!(nums, [1, 2, 3, 4]);
    let names: Vec<&str> = IssueType::ALL.iter().map(|t| t.as_str()).collect();
    assert_eq!(names, ["video", "audio", "subtitles", "other"]);
    for t in IssueType::ALL {
        assert_eq!(IssueType::from_number(i64::from(t.number())), Some(t));
        assert_eq!(IssueType::parse(t.as_str()), Some(t));
        assert_eq!(
            serde_json::to_value(t).unwrap(),
            serde_json::json!(t.as_str())
        );
    }
    assert_eq!(IssueType::from_number(5), None);
    assert_eq!(
        (IssueStatus::Open.number(), IssueStatus::Resolved.number()),
        (1, 2)
    );
    assert_eq!(IssueStatus::parse("resolved"), Some(IssueStatus::Resolved));
    let ch: Vec<&str> = IssueChange::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(ch, ["created", "comment", "resolved", "reopened"]);
}

#[test]
fn notify_kinds_and_events_have_stable_names_and_seerrs_mask() {
    use engine_domain::{NotifyEvent, NotifyKind};
    let kinds: Vec<&str> = NotifyKind::ALL.iter().map(|k| k.as_str()).collect();
    assert_eq!(kinds, ["webhook"]);
    for k in NotifyKind::ALL {
        assert_eq!(NotifyKind::parse(k.as_str()), Some(k));
    }
    let events: Vec<&str> = NotifyEvent::ALL.iter().map(|e| e.as_str()).collect();
    assert_eq!(
        events,
        [
            "item_added",
            "playback_start",
            "playback_stop",
            "sign_in_failed",
            "server_health",
            "server_update",
            "request_approved",
            "request_available",
            "request_pending",
            "request_declined",
            "request_failed",
            "request_auto_approved",
            "request_auto_requested",
            "issue_created",
            "issue_comment",
            "issue_resolved",
            "issue_reopened"
        ]
    );
    for e in NotifyEvent::ALL {
        assert_eq!(NotifyEvent::parse(e.as_str()), Some(e));
    }
    // Seerr's `Notification` bits, every one of them (TEST = 32 is no event).
    let bits: Vec<(&str, u32)> = NotifyEvent::ALL
        .iter()
        .filter_map(|e| e.seerr_bit().map(|b| (e.as_str(), b)))
        .collect();
    assert_eq!(
        bits,
        [
            ("request_approved", 4),
            ("request_available", 8),
            ("request_pending", 2),
            ("request_declined", 64),
            ("request_failed", 16),
            ("request_auto_approved", 128),
            ("request_auto_requested", 4096),
            ("issue_created", 256),
            ("issue_comment", 512),
            ("issue_resolved", 1024),
            ("issue_reopened", 2048)
        ]
    );
    let all = NotifyEvent::from_seerr_mask(
        2 | 4 | 8 | 16 | 32 | 64 | 128 | 256 | 512 | 1024 | 2048 | 4096,
    );
    assert_eq!(all.len(), 11, "the test bit and unknown bits are dropped");
    assert_eq!(NotifyEvent::to_seerr_mask(&all), 8190 - 32);
    assert!(!NotifyEvent::ItemAdded.for_users());
    assert!(NotifyEvent::IssueCreated.for_managers());
    assert!(!NotifyEvent::RequestAvailable.for_managers());
}

#[test]
fn a_waiting_request_alerts_unless_the_person_chose_otherwise() {
    use engine_domain::NotifyEvent;
    use engine_domain::notice::{NoticePref, effective_prefs};
    let alert = |stored: &[NoticePref], event| {
        effective_prefs(stored)
            .iter()
            .any(|p| p.event == event && p.alert)
    };
    assert!(alert(&[], NotifyEvent::RequestPending));
    assert!(!alert(&[], NotifyEvent::RequestApproved));
    // Whoever switched it off keeps it off.
    let off = NoticePref {
        event: NotifyEvent::RequestPending,
        inbox: true,
        alert: false,
    };
    assert!(!alert(&[off], NotifyEvent::RequestPending));
}
