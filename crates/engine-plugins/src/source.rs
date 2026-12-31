//! A source of plugins: a public list (`index.json`) with the name, the version, the wishes, the
//! address and the sha256 of every plugin. Only an administrator adds one. What stands in a list is
//! text of strangers: it is checked before it is shown, and the file itself has the last word.

use std::cmp::Ordering;
use std::net::IpAddr;

use engine_domain::NotifyEvent;
use engine_requests::net::check_fetch_url;
use serde::Deserialize;
use serde_json::{Value, json};
use swiftly_net::Url;

use crate::Refusal;
use crate::manifest::{API, Right, plain, slug, version};
use crate::names::{is_plain, is_taken};
use crate::net::{Place, place};

/// Largest list.
pub const MAX_LIST: usize = 1 << 20;
const MAX_LISTED: usize = 200;
/// Events, hosts or rights of one entry.
const MAX_WISHES: usize = 40;
/// Our own list, there from the start; an administrator can take it away.
pub const OWN: &str =
    "https://raw.githubusercontent.com/paulherter/swiftly-engine/HEAD/plugins/index.json";
pub const OWN_NAME: &str = "Swiftly";

/// Reads a public address. Blocking.
pub trait Fetch: Send + Sync {
    fn get(&self, address: &Url, max: usize) -> Result<Vec<u8>, Refusal>;
}

fn no(why: impl Into<String>) -> Refusal {
    Refusal::NoList(why.into())
}

/// An address a list or a file may have: HTTPS, no user in it, no address of the own network. A
/// name that points home is refused later, when it is looked up.
pub fn public(address: &str) -> Result<Url, Refusal> {
    let u = check_fetch_url(address).map_err(no)?;
    let home = u
        .host_str()
        .and_then(|h| h.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| place(ip) != Place::Public);
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() || home {
        return Err(no("not a public https address"));
    }
    Ok(u)
}

/// The address of the list for what somebody typed: the page of a GitHub project stands for
/// `plugins/index.json` in it, everything else is the list itself.
pub fn list_address(typed: &str) -> Result<Url, Refusal> {
    let typed = typed.trim();
    let whole = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let mut u = one_way(public(&whole)?)?;
    u.set_fragment(None);
    if u.query().is_some() {
        return Err(no("an address with a question mark"));
    }
    if u.host_str() != Some("github.com") {
        return if u.as_str() == OWN || !in_ours(&u) {
            Ok(u)
        } else {
            Err(no("another state of our own project"))
        };
    }
    let parts: Vec<&str> = u.path().split('/').filter(|p| !p.is_empty()).collect();
    let raw = match parts[..] {
        [owner, repo] => {
            let repo = repo.strip_suffix(".git").unwrap_or(repo);
            format!("{owner}/{repo}/HEAD/plugins/index.json")
        }
        [owner, repo, "blob", ref rest @ ..] if rest.len() > 1 => {
            format!("{owner}/{repo}/{}", rest.join("/"))
        }
        _ => return Err(no("not the page of a project")),
    };
    list_address(&format!("https://raw.githubusercontent.com/{raw}"))
}

/// The one way to write an address: every way to write the same place becomes this one before it is
/// compared, stored or shown.
fn one_way(mut u: Url) -> Result<Url, Refusal> {
    let odd = || no("an address that can be written more simply");
    let host = u.host_str().ok_or_else(odd)?.trim_end_matches('.');
    let host = match host {
        "www.github.com" => "github.com",
        "raw.github.com" => "raw.githubusercontent.com",
        h => h,
    }
    .to_owned();
    u.set_host(Some(&host)).map_err(|_| odd())?;
    let mut path = String::new();
    let mut rest = u.path();
    while let Some((before, after)) = rest.split_once('%') {
        let byte = after.get(..2).and_then(|h| u8::from_str_radix(h, 16).ok());
        let byte = byte.ok_or_else(odd)?;
        path.push_str(before);
        match byte {
            // Another separator, or something that can not be seen.
            b'/' | b'\\' | b'%' | 0..0x20 | 0x7f => return Err(odd()),
            b if b.is_ascii_alphanumeric() || b"-._~".contains(&b) => path.push(char::from(b)),
            b => path.push_str(&format!("%{b:02X}")),
        }
        rest = &after[2..];
    }
    path.push_str(rest);
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    u.set_path(&path);
    Ok(u)
}

/// GitHub gives out the copies of a project under the address of the project too, so another
/// branch or commit of ours need not be from us.
fn in_ours(u: &Url) -> bool {
    let project = |u: &Url| {
        let p: Vec<String> = u
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .take(2)
            .map(str::to_lowercase)
            .collect();
        (u.host_str().map(str::to_owned), p)
    };
    Url::parse(OWN).is_ok_and(|own| project(&own) == project(u))
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    api: u32,
    name: String,
    plugins: Vec<Value>,
}

/// One plugin as its source describes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    /// What it does, in one sentence.
    pub about: String,
    #[serde(default)]
    pub about_de: Option<String>,
    #[serde(default)]
    pub api: u32,
    pub events: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub rights: Vec<String>,
    /// The address of the `.wasm` file, whole or as seen from the list.
    pub file: String,
    pub sha256: String,
}

impl Entry {
    fn check(&mut self) -> Result<(), Refusal> {
        if self.id.len() < 3 || !slug(&self.id, 40) {
            return Err(no("id"));
        }
        plain("name", &self.name, 60)?;
        plain("author", &self.author, 60)?;
        if !is_plain(&self.name) || !is_plain(&self.author) {
            return Err(no("name or author"));
        }
        plain("about", &self.about, 200)?;
        if let Some(a) = &self.about_de {
            plain("aboutDe", a, 200)?;
        }
        version(&self.version).ok_or_else(|| no("version"))?;
        for all in [&self.events, &self.hosts, &self.rights] {
            if all.len() > MAX_WISHES {
                return Err(no("too many wishes"));
            }
            for w in all {
                plain("wish", w, 260)?;
            }
        }
        self.sha256.make_ascii_lowercase();
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(no("sha256"));
        }
        Ok(())
    }

    /// It wants something this server does not have yet.
    pub fn too_new(&self) -> bool {
        self.api > API
            || self.events.iter().any(|e| NotifyEvent::parse(e).is_none())
            || self
                .rights
                .iter()
                .any(|r| serde_json::from_value::<Right>(json!(r)).is_err())
    }
}

#[derive(Debug, Clone)]
pub struct List {
    pub name: String,
    pub plugins: Vec<Entry>,
}

impl List {
    /// A wrong entry is left out, the others stay.
    /// `own`: it is our list, the only one that may have our name.
    pub fn of(text: &[u8], own: bool) -> Result<List, Refusal> {
        let raw: Raw = serde_json::from_slice(text).map_err(|e| no(format!("list: {e}")))?;
        if raw.api > API {
            return Err(Refusal::TooNew);
        }
        plain("name", &raw.name, 60).map_err(|_| no("name"))?;
        if !own && is_taken(&raw.name) {
            return Err(no("name: could pass for the server"));
        }
        let mut plugins: Vec<Entry> = Vec::new();
        for v in raw.plugins.into_iter().take(MAX_LISTED) {
            let e = serde_json::from_value::<Entry>(v)
                .map_err(|e| no(e.to_string()))
                .and_then(|mut e| e.check().map(|()| e));
            match e {
                Ok(e) if plugins.iter().all(|p| p.id != e.id) => plugins.push(e),
                Ok(_) => {}
                Err(why) => tracing::debug!(?why, "an entry of a plugin list is left out"),
            }
        }
        Ok(List {
            name: raw.name,
            plugins,
        })
    }
}

/// Which version is newer. A wrong one is older than every right one.
pub fn compare(a: &str, b: &str) -> Ordering {
    version(a).cmp(&version(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_public_and_https() {
        let raw = "https://raw.githubusercontent.com";
        for (typed, is) in [
            (
                "https://github.com/kim/things",
                format!("{raw}/kim/things/HEAD/plugins/index.json"),
            ),
            (
                " github.com/kim/things.git/ ",
                format!("{raw}/kim/things/HEAD/plugins/index.json"),
            ),
            (
                "https://github.com/kim/things/blob/main/a/list.json",
                format!("{raw}/kim/things/main/a/list.json"),
            ),
            (
                "https://example.com/p/index.json#x",
                "https://example.com/p/index.json".into(),
            ),
            (
                "https://RAW.github.com.:443//kim/th%69ngs/a%2Db%2e/x%c3%a4.json",
                format!("{raw}/kim/things/a-b./x%C3%A4.json"),
            ),
            ("https://github.com/paulherter/swiftly%2Dengine", OWN.into()),
            (
                "https://raw.github.com/paulherter/swiftly-engine/HEAD/plugins/index.json",
                OWN.into(),
            ),
        ] {
            assert_eq!(list_address(typed).unwrap().as_str(), is);
        }
        for typed in [
            "",
            "http://example.com/index.json",
            "ftp://example.com/index.json",
            "file:///etc/passwd",
            "https://127.0.0.1/index.json",
            "https://192.168.1.2/index.json",
            "https://10.0.0.1/index.json",
            "https://2130706433/index.json",
            "https://[::1]/index.json",
            "https://[::ffff:192.168.1.2]/index.json",
            "https://[fd00::1]/index.json",
            "https://169.254.169.254/index.json",
            "https://kim:secret@example.com/index.json",
            "https://github.com/kim",
            "https://example.com/index.json?key=secret",
            "https://github.com/kim/things?x",
            "https://github.com/paulherter/swiftly-engine/blob/other/plugins/index.json",
            "https://raw.githubusercontent.com/PaulHerter/Swiftly-Engine/0123abcd/plugins/index.json",
            "https://raw.githubusercontent.com/paulherter/swiftly%2Dengine/0123abcd/plugins/index.json",
            "https://raw.github.com/paulherter/swiftly-engine/0123abcd/plugins/index.json",
            "https://raw.githubusercontent.com./paulherter/swiftly-engine/0123abcd/plugins/index.json",
            "https://raw.githubusercontent.com//paulherter/swiftly-engine/0123abcd/plugins/index.json",
            "https://raw.githubusercontent.com/kim%2F..%2Fpaulherter/x.json",
            "https://127.0.0.1./index.json",
            "https://github.com/kim/things/issues",
        ] {
            assert!(list_address(typed).is_err(), "{typed}");
        }
    }

    fn entry() -> Value {
        json!({"id": "one-plugin", "name": "One", "version": "1.0", "author": "Kim", "about": "Does one thing.",
            "events": ["playback_stop"], "file": "one.wasm", "sha256": "AB".repeat(32), "later": "is fine"})
    }

    #[test]
    fn a_wrong_entry_is_left_out_and_a_newer_one_says_so() {
        let mut all = vec![entry(), entry()];
        for (key, wrong) in [
            ("id", json!("../../x")),
            ("name", json!("One\u{202e}")),
            ("about", json!("a\nb")),
            ("about", json!("x".repeat(201))),
            ("version", json!("latest")),
            ("sha256", json!("abc")),
            ("events", json!(vec!["x"; 41])),
        ] {
            let mut e = entry();
            e["id"] = json!("other-one");
            e[key] = wrong;
            all.push(e);
        }
        let mut new = entry();
        (new["id"], new["events"]) = (json!("newer-one"), json!(["from_the_future"]));
        all.push(new);
        let l = List::of(
            json!({"name": "Kim", "plugins": all})
                .to_string()
                .as_bytes(),
            false,
        )
        .unwrap();
        let ids: Vec<_> = l
            .plugins
            .iter()
            .map(|e| (e.id.as_str(), e.too_new()))
            .collect();
        assert_eq!(ids, [("one-plugin", false), ("newer-one", true)]);
        assert_eq!(l.plugins[0].sha256, "ab".repeat(32));
        assert!(List::of(b"<html>", false).is_err());
        assert!(matches!(
            List::of(br#"{"api":99,"name":"x","plugins":[]}"#, false),
            Err(Refusal::TooNew)
        ));
    }

    #[test]
    fn versions_are_numbers() {
        assert_eq!(compare("1.10", "1.9.5"), Ordering::Greater);
        assert_eq!(compare("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare("x", "0.1"), Ordering::Less);
    }

    /// Our own list and the files beside it belong together.
    #[test]
    fn our_own_list_is_right() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let text = std::fs::read(dir.join("index.json")).unwrap();
        let n = serde_json::from_slice::<Value>(&text).unwrap()["plugins"]
            .as_array()
            .unwrap()
            .len();
        let l = List::of(&text, true).unwrap();
        assert_eq!(
            list_address("https://github.com/paulherter/swiftly-engine")
                .unwrap()
                .as_str(),
            OWN
        );
        assert!(List::of(&text, false).is_err());
        assert_eq!((l.name.as_str(), l.plugins.len()), (OWN_NAME, n));
        assert!(n >= 2);
        for e in &l.plugins {
            let wasm = std::fs::read(dir.join(&e.file)).unwrap();
            let m = crate::Manifest::of(&wasm).unwrap();
            assert_eq!(crate::service::sha(&wasm), e.sha256, "{}", e.id);
            assert!(m.is_as_listed(e), "{}", e.id);
        }
    }
}
