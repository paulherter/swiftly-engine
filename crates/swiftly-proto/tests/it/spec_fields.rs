// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every wire field name of a DTO must be a property of the same-named schema in Jellyfin's
//! OpenAPI spec. `jellyfin-schema-fields.json` holds the property names of the schemas we
//! implement (extracted from the stable spec); the struct fields are read from the source,
//! with serde's `rename_all = "PascalCase"` and per-field `rename` applied the way serde does.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::Path;

/// Structs that are not Jellyfin schemas under their own name (generic or Swiftly-only).
const NOT_IN_SPEC: &[&str] = &[
    "Id",
    "ParseIdError",
    "QueryResult",
    "SocketMessage",
    "Ticks",
];

/// Fields we accept although the spec lacks them: older clients still send them.
// Fields we send on purpose that Jellyfin's schema lacks; clients ignore unknown fields.
// DirectStreamUrl: Emby's field, used for the ready-made slow-line version (OPT-2).
const KNOWN_EXTRA: &[(&str, &str)] = &[
    ("PlaybackProgressInfo", "EventName"),
    ("MediaSourceInfo", "DirectStreamUrl"),
];

fn pascal(field: &str) -> String {
    field
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// `(struct name, wire field names)` of every `pub struct` with `rename_all = "PascalCase"`.
fn structs_of(source: &str) -> Vec<(String, Vec<String>)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        if let Some(rest) = line.strip_prefix("pub struct ")
            && rest.ends_with('{')
        {
            let name = rest
                .trim_end_matches('{')
                .split('<')
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            // Attributes directly above the struct.
            let mut j = i;
            let mut pascal_case = false;
            while j > 0 {
                j -= 1;
                let above = lines[j].trim();
                if above.starts_with("#[") {
                    pascal_case |= above.contains("rename_all = \"PascalCase\"");
                } else if !above.starts_with("///") {
                    break;
                }
            }
            let mut fields = Vec::new();
            let mut rename: Option<String> = None;
            let mut flatten = false;
            i += 1;
            while i < lines.len() && lines[i].trim() != "}" {
                let l = lines[i].trim();
                if l.starts_with("#[serde") {
                    flatten |= l.contains("flatten");
                    if let Some(at) = l.find("rename = \"") {
                        let after = &l[at + "rename = \"".len()..];
                        rename = after.split('"').next().map(str::to_string);
                    }
                } else if let Some(f) = l.strip_prefix("pub ")
                    && let Some((ident, _)) = f.split_once(':')
                {
                    let wire = rename.take().unwrap_or_else(|| {
                        if pascal_case {
                            pascal(ident)
                        } else {
                            ident.to_string()
                        }
                    });
                    // A flattened struct is checked against its own schema.
                    if !std::mem::take(&mut flatten) {
                        fields.push(wire);
                    }
                }
                i += 1;
            }
            if pascal_case {
                out.push((name, fields));
            }
        }
        i += 1;
    }
    out
}

#[test]
fn every_dto_field_is_a_property_of_its_spec_schema() {
    let spec: BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../jellyfin-schema-fields.json")).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut checked = 0;
    let mut problems = Vec::new();
    for entry in std::fs::read_dir(src).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for (name, fields) in structs_of(&source) {
            if NOT_IN_SPEC.contains(&name.as_str()) {
                continue;
            }
            let Some(props) = spec.get(&name) else {
                problems.push(format!("{name}: no schema in the spec fixture"));
                continue;
            };
            for field in fields {
                let extra = KNOWN_EXTRA.contains(&(name.as_str(), field.as_str()));
                if !props.contains(&field) && !extra {
                    problems.push(format!("{name}.{field}: not a property of the spec schema"));
                }
            }
            checked += 1;
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
    assert!(checked >= 20, "only {checked} DTOs were checked");
}

#[test]
fn media_source_etag_is_spelled_etag_with_a_capital_t() {
    use swiftly_proto::media::MediaSourceInfo;
    let src: MediaSourceInfo = serde_json::from_value(serde_json::json!({
        "Protocol": "File",
        "Id": "0192f3a4b5c67d8e9fa0b1c2d3e4f506",
        "Type": "Default",
        "ETag": "abc"
    }))
    .unwrap();
    assert_eq!(src.etag.as_deref(), Some("abc"));
    let json = serde_json::to_value(&src).unwrap();
    assert_eq!(json["ETag"], "abc");
    assert!(json.get("Etag").is_none());
}
