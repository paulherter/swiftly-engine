//! API-2: the OpenAPI document of v1 may only grow. `tests/openapi/swiftly-v1.json` is the frozen
//! contract; removing or renaming a route, method, schema, field or enum value turns the test red,
//! adding is fine. After an intended addition, refresh the frozen copy with
//! `UPDATE_OPENAPI=1 cargo test -p engine-api-swiftly --test it openapi` and commit it on its own.

use serde_json::Value;

const FROZEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/openapi/swiftly-v1.json"
);

/// Keys that are prose or a constraint on input, not part of the shape.
const IGNORED: &[&str] = &[
    "description",
    "title",
    "example",
    "examples",
    "required",
    "info",
];

/// Every part of `frozen` must still be in `current`. Objects: each key must exist and subsume.
/// `enum`/`oneOf`/`anyOf`/`allOf` lists: each frozen entry must have a match. Others: equal.
fn subsumes(frozen: &Value, current: &Value, at: &str, errs: &mut Vec<String>) {
    match (frozen, current) {
        (Value::Object(f), Value::Object(c)) => {
            for (k, fv) in f {
                if IGNORED.contains(&k.as_str()) {
                    continue;
                }
                match c.get(k) {
                    None => errs.push(format!("{at}/{k}: removed")),
                    Some(cv) => subsumes(fv, cv, &format!("{at}/{k}"), errs),
                }
            }
        }
        (Value::Array(f), Value::Array(c)) if is_set_list(at) => {
            for (i, fv) in f.iter().enumerate() {
                let found = c.iter().any(|cv| {
                    let mut e = Vec::new();
                    subsumes(fv, cv, at, &mut e);
                    e.is_empty()
                });
                if !found {
                    errs.push(format!("{at}[{i}]: removed or changed ({fv})"));
                }
            }
        }
        (f, c) if f == c => {}
        (f, c) => errs.push(format!("{at}: changed from {f} to {c}")),
    }
}

fn is_set_list(at: &str) -> bool {
    ["/enum", "/oneOf", "/anyOf", "/allOf"]
        .iter()
        .any(|s| at.ends_with(s))
}

fn current() -> Value {
    engine_api_swiftly::openapi_document()
}

#[test]
fn the_contract_only_grows() {
    let cur = current();
    if std::env::var_os("UPDATE_OPENAPI").is_some() {
        let text = serde_json::to_string_pretty(&cur).unwrap();
        std::fs::write(FROZEN, text + "\n").unwrap();
    }
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(FROZEN).unwrap()).unwrap();
    let mut errs = Vec::new();
    subsumes(&frozen, &cur, "", &mut errs);
    assert!(
        errs.is_empty(),
        "the Swiftly API lost or changed something it promised:\n{}",
        errs.join("\n")
    );
}

#[test]
fn the_diff_catches_a_removed_field_a_removed_route_and_a_removed_enum_value() {
    let cur = current();
    // Removed field.
    let mut cut = cur.clone();
    cut["components"]["schemas"]["PlanResponse"]["properties"]
        .as_object_mut()
        .unwrap()
        .remove("segments");
    let mut errs = Vec::new();
    subsumes(&cur, &cut, "", &mut errs);
    assert!(
        errs.iter()
            .any(|e| e.contains("PlanResponse/properties/segments")),
        "{errs:?}"
    );
    // Removed route.
    let mut cut = cur.clone();
    cut["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/playback/plan");
    let mut errs = Vec::new();
    subsumes(&cur, &cut, "", &mut errs);
    assert!(
        errs.iter().any(|e| e.contains("/paths//playback/plan")),
        "{errs:?}"
    );
    // Removed enum value.
    let mut cut = cur.clone();
    let vals = cut["components"]["schemas"]["Severity"]["enum"]
        .as_array_mut()
        .unwrap();
    vals.pop();
    let mut errs = Vec::new();
    subsumes(&cur, &cut, "", &mut errs);
    assert!(!errs.is_empty());
    // Adding is fine.
    let mut more = cur.clone();
    more["components"]["schemas"]["PlanResponse"]["properties"]["brandNew"] =
        serde_json::json!({"type": "string"});
    more["components"]["schemas"]["Severity"]["enum"]
        .as_array_mut()
        .unwrap()
        .push("fatal".into());
    let mut errs = Vec::new();
    subsumes(&cur, &more, "", &mut errs);
    assert!(errs.is_empty(), "{errs:?}");
}

/// Whoever builds an app from the file has to read there that the routes are shut, and only as long as they are.
#[test]
fn the_routes_of_deleting_a_title_say_that_they_are_not_released() {
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(FROZEN).unwrap()).unwrap();
    for (path, method) in [
        ("/items/{id}/delete-offer", "get"),
        ("/items/{id}/delete-preview", "get"),
        ("/items/{id}/delete", "post"),
    ] {
        for doc in [&frozen, &current()] {
            let op = &doc["paths"][path][method];
            assert!(op.is_object(), "{path}");
            let note = op["description"].as_str().unwrap_or_default();
            assert_eq!(
                note.starts_with("Not released yet"),
                !engine_requests::RELEASED.delete_title,
                "{path}: refresh the frozen copy"
            );
        }
    }
}

#[test]
fn the_plan_has_segments_trickplay_and_chapters_in_the_document() {
    let cur = current();
    let props = &cur["components"]["schemas"]["PlanResponse"]["properties"];
    for k in ["segments", "trickplay", "chapters"] {
        assert!(props.get(k).is_some(), "PlanResponse.{k} missing");
    }
    assert!(cur["paths"]["/openapi.json"]["get"].is_object());
}

#[test]
fn unknown_enum_values_from_a_newer_server_do_not_break_an_old_client() {
    use swiftly_proto::v1 as w;
    use swiftly_proto::v1::play as p;
    assert_eq!(
        serde_json::from_str::<w::Severity>("\"fatal\"").unwrap(),
        w::Severity::Unknown
    );
    assert_eq!(
        serde_json::from_str::<w::HealthStatus>("\"sleeping\"").unwrap(),
        w::HealthStatus::Unknown
    );
    assert_eq!(
        serde_json::from_str::<w::LibraryKind>("\"podcasts\"").unwrap(),
        w::LibraryKind::Unknown
    );
    assert_eq!(
        serde_json::from_str::<w::ItemKind>("\"game\"").unwrap(),
        w::ItemKind::Unknown
    );
    assert_eq!(
        serde_json::from_str::<p::PlayMethod>("\"teleport\"").unwrap(),
        p::PlayMethod::Unknown
    );
    assert_eq!(
        serde_json::from_str::<p::Reason>("\"new_reason\"").unwrap(),
        p::Reason::Unknown
    );
    assert_eq!(
        serde_json::from_str::<p::SegmentKind>("\"credits\"").unwrap(),
        p::SegmentKind::Unknown
    );
    let c: w::Change = serde_json::from_str(r#"{"type":"gizmo","x":1}"#).unwrap();
    assert!(matches!(c, w::Change::Unknown));
}
