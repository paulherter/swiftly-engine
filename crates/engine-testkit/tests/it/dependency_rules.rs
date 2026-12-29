//! ARCHITECTURE.md 3: the dependency rules, read from `cargo metadata`.
//! * `engine-domain` and the pure `swiftly-*` crates (and the vendored player crates) have no
//!   `axum`, `rusqlite`, `reqwest` or `tokio` in their normal dependency closure.
//! * The pure crates never depend on an `engine-*` crate; `engine-domain` on none either.
//! * No path or git dependency leaves the repository, so the public snapshot builds standalone.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const FORBIDDEN: &[&str] = &["axum", "rusqlite", "reqwest", "tokio"];
const PURE: &[&str] = &[
    "engine-domain",
    "swiftly-proto",
    "swiftly-naming",
    "swiftly-playplan",
    "swiftly-rules",
    "swiftly-atomic",
    "swiftly-net",
];

fn metadata() -> Value {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("metadata json")
}

/// Package id to name, and name to the names of its normal (non-dev, non-build) dependencies as resolved.
fn normal_graph(meta: &Value) -> (BTreeMap<String, String>, BTreeMap<String, BTreeSet<String>>) {
    let mut names = BTreeMap::new();
    for p in meta["packages"].as_array().unwrap() {
        names.insert(
            p["id"].as_str().unwrap().to_owned(),
            p["name"].as_str().unwrap().to_owned(),
        );
    }
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for node in meta["resolve"]["nodes"].as_array().unwrap() {
        let name = names[node["id"].as_str().unwrap()].clone();
        let deps = graph.entry(name).or_default();
        for dep in node["deps"].as_array().unwrap() {
            let normal = dep["dep_kinds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k["kind"].is_null());
            if normal {
                deps.insert(names[dep["pkg"].as_str().unwrap()].clone());
            }
        }
    }
    (names, graph)
}

fn closure(graph: &BTreeMap<String, BTreeSet<String>>, start: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start.to_owned()];
    while let Some(name) = stack.pop() {
        for dep in graph.get(&name).into_iter().flatten() {
            if seen.insert(dep.clone()) {
                stack.push(dep.clone());
            }
        }
    }
    seen
}

fn workspace_packages(meta: &Value) -> Vec<&Value> {
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| members.contains(p["id"].as_str().unwrap()))
        .collect()
}

#[test]
fn pure_crates_have_no_server_dependencies() {
    let meta = metadata();
    let (_, graph) = normal_graph(&meta);
    let mut checked = 0;
    for name in PURE {
        if !graph.contains_key(*name) {
            continue; // a crate that does not exist yet
        }
        checked += 1;
        let all = closure(&graph, name);
        for forbidden in FORBIDDEN {
            assert!(
                !all.contains(*forbidden),
                "{name} must not depend on {forbidden} (closure: {all:?})"
            );
        }
    }
    assert!(
        checked >= 4,
        "expected the pure crates in the workspace, found {checked}"
    );
}

#[test]
fn pure_crates_declare_no_server_dependencies_even_optionally() {
    let meta = metadata();
    for package in workspace_packages(&meta) {
        let name = package["name"].as_str().unwrap();
        if !matches!(
            name,
            "engine-domain" | "swiftly-proto" | "swiftly-naming" | "swiftly-playplan"
        ) {
            continue;
        }
        for dep in package["dependencies"].as_array().unwrap() {
            if dep["kind"].is_null() {
                let dep_name = dep["name"].as_str().unwrap();
                assert!(!FORBIDDEN.contains(&dep_name), "{name} declares {dep_name}");
            }
        }
    }
}

#[test]
fn pure_crates_never_depend_on_engine_crates() {
    let meta = metadata();
    let (_, graph) = normal_graph(&meta);
    for name in [
        "engine-domain",
        "swiftly-proto",
        "swiftly-naming",
        "swiftly-playplan",
    ] {
        let all = closure(&graph, name);
        let engine: Vec<&String> = all.iter().filter(|d| d.starts_with("engine-")).collect();
        assert!(engine.is_empty(), "{name} depends on {engine:?}");
    }
}

#[test]
fn no_dependency_leaves_the_repository() {
    let meta = metadata();
    let root = PathBuf::from(meta["workspace_root"].as_str().unwrap());
    for package in meta["packages"].as_array().unwrap() {
        let name = package["name"].as_str().unwrap();
        let source = package["source"].as_str();
        if let Some(source) = source {
            assert!(
                !source.starts_with("git+"),
                "{name} comes from a git source: {source}"
            );
            assert!(
                source.starts_with("registry+"),
                "{name} has an unexpected source {source}"
            );
        } else {
            let manifest = PathBuf::from(package["manifest_path"].as_str().unwrap());
            assert!(
                manifest.starts_with(&root),
                "{name} lives outside the repository: {}",
                manifest.display()
            );
        }
        if package["source"].is_null() {
            for dep in package["dependencies"].as_array().unwrap() {
                if let Some(path) = dep["path"].as_str() {
                    assert!(
                        PathBuf::from(path).starts_with(&root),
                        "{name} has a path dependency outside the repository: {path}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_rules_catch_a_violation() {
    // Self-test of the closure walk: a made-up graph with tokio two steps down is flagged.
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    graph.entry("a".into()).or_default().insert("b".into());
    graph.entry("b".into()).or_default().insert("tokio".into());
    assert!(closure(&graph, "a").contains("tokio"));
    assert!(!closure(&graph, "b").contains("a"));
}
