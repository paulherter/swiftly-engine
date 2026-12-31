//! What a plugin says about itself: a JSON text in the custom section `swiftly.manifest` of its
//! `.wasm` file. One file is the whole plugin, so one sha256 covers the code and what it asks for.

use engine_domain::NotifyEvent;
use serde::{Deserialize, Serialize};
use swiftly_net::Url;

use crate::Refusal;
use crate::names::{is_plain, is_taken};

/// The section that holds the manifest.
pub const SECTION: &str = "swiftly.manifest";
/// The newest version of the host API this server speaks. Older ones keep working.
pub const API: u32 = 1;

const MAX_MANIFEST: usize = 64 * 1024;
const MAX_HOSTS: usize = 10;
const MAX_FIELDS: usize = 20;
/// `setting:<key>` in `hosts`: the address an administrator types into that field.
const FROM_SETTING: &str = "setting:";

/// What a plugin may do besides hearing events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Right {
    /// Mark the title of the event watched or unwatched for the person of the event.
    Played,
    /// Add or remove a tag of the title of the event.
    Tags,
    /// Put the title of the event into a collection or take it out.
    Collections,
    /// Write a notice to the person of the event, or to the administrators.
    Notify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Number,
    Switch,
    /// An address; never shown again in full.
    Url,
    /// A key or password; never shown again.
    Secret,
}

impl FieldKind {
    /// Sealed at rest and never sent back.
    pub fn is_secret(self) -> bool {
        matches!(self, FieldKind::Url | FieldKind::Secret)
    }
}

/// One setting of the plugin, drawn by the settings page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_de: Option<String>,
    pub kind: FieldKind,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub api: u32,
    /// Stays the same over all versions: an update is a file with the same id.
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    /// What it does, in one sentence.
    pub about: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about_de: Option<String>,
    pub events: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub rights: Vec<Right>,
    #[serde(default)]
    pub settings: Vec<Field>,
}

/// Where a plugin may connect to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// A public name, HTTPS only.
    Name(String, u16),
    /// The address in this setting.
    Setting(String),
}

fn bad(why: impl Into<String>) -> Refusal {
    Refusal::Invalid(why.into())
}

/// Shown in the question before an install: nothing that could turn or hide the text around it.
pub(crate) fn plain(what: &str, s: &str, max: usize) -> Result<(), Refusal> {
    let turns = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    if s.trim().is_empty() || s.trim() != s || s.chars().count() > max {
        return Err(bad(format!("{what}: 1 to {max} characters")));
    }
    if s.chars().any(|c| c.is_control() || turns(c)) {
        return Err(bad(format!("{what}: a character that can not be shown")));
    }
    Ok(())
}

pub(crate) fn slug(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// One to four numbers with dots, without the zeros at the end: `1.2` and `1.2.0` are the same.
pub(crate) fn version(s: &str) -> Option<Vec<u32>> {
    let part = |p: &str| {
        let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| p.parse().ok()).flatten()
    };
    let mut v = s.split('.').map(part).collect::<Option<Vec<u32>>>()?;
    if v.len() > 4 {
        return None;
    }
    while v.len() > 1 && v.last() == Some(&0) {
        v.pop();
    }
    Some(v)
}

/// Words of the routes beside `/admin/plugins/{id}` and of the pages.
const TAKEN: [&str; 4] = ["add", "catalog", "check", "sources"];

fn parse_host(text: &str) -> Result<Host, Refusal> {
    if let Some(key) = text.strip_prefix(FROM_SETTING) {
        return Ok(Host::Setting(key.to_owned()));
    }
    let wrong = || bad(format!("hosts: not a public name: {}", text.escape_debug()));
    let url = Url::parse(&format!("https://{text}/")).map_err(|_| wrong())?;
    let host = url.host_str().ok_or_else(wrong)?;
    let port = url.port_or_known_default().filter(|p| *p != 0);
    // Written the way it is compared: small letters, no user, no path, no address of numbers.
    let as_written = match text.split_once(':') {
        Some((h, p)) => h == host && p.parse::<u16>().ok() == port,
        None => text == host,
    };
    let last = host.rsplit('.').next().unwrap_or_default();
    if !as_written || !host.contains('.') || !last.starts_with(|c: char| c.is_ascii_lowercase()) {
        return Err(wrong());
    }
    Ok(Host::Name(host.to_owned(), port.ok_or_else(wrong)?))
}

impl Manifest {
    /// Reads and checks the manifest of a `.wasm` file.
    pub fn of(wasm: &[u8]) -> Result<Manifest, Refusal> {
        let text = section(wasm)?;
        let v: serde_json::Value =
            serde_json::from_slice(text).map_err(|e| bad(format!("manifest: {e}")))?;
        // Asked first: a newer manifest may hold what this server does not know.
        if v["api"].as_u64().is_some_and(|n| n > u64::from(API)) {
            return Err(Refusal::TooNew);
        }
        let m: Manifest = serde_json::from_value(v).map_err(|e| bad(format!("manifest: {e}")))?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<(), Refusal> {
        if self.api == 0 {
            return Err(bad("api: starts at 1"));
        }
        if self.id.len() < 3 || !slug(&self.id, 40) || TAKEN.contains(&self.id.as_str()) {
            return Err(bad("id: 3 to 40 of a-z, 0-9, - and _, a letter first"));
        }
        plain("name", &self.name, 60)?;
        if is_taken(&self.name) {
            return Err(bad("name: could pass for the server"));
        }
        plain("author", &self.author, 60)?;
        if !is_plain(&self.author) {
            return Err(bad(
                "author: letters of one script in a word, digits and a few signs",
            ));
        }
        plain("about", &self.about, 200)?;
        if let Some(a) = &self.about_de {
            plain("aboutDe", a, 200)?;
        }
        if version(&self.version).is_none() {
            return Err(bad("version: numbers with dots, 1.2.0 for example"));
        }
        if self.events.is_empty() {
            return Err(bad("events: at least one"));
        }
        for (i, e) in self.events.iter().enumerate() {
            if NotifyEvent::parse(e).is_none() || self.events[..i].contains(e) {
                return Err(bad(format!(
                    "events: unknown or twice: {}",
                    e.escape_debug()
                )));
            }
        }
        if self.settings.len() > MAX_FIELDS {
            return Err(bad(format!("settings: at most {MAX_FIELDS}")));
        }
        for (i, f) in self.settings.iter().enumerate() {
            if !slug(&f.key, 40) || self.settings[..i].iter().any(|o| o.key == f.key) {
                return Err(bad("settings: a key is wrong or there twice"));
            }
            plain("label", &f.label, 60)?;
            if let Some(l) = &f.label_de {
                plain("labelDe", l, 60)?;
            }
        }
        if self.hosts.len() > MAX_HOSTS {
            return Err(bad(format!("hosts: at most {MAX_HOSTS}")));
        }
        for h in self.hosts()? {
            if let Host::Setting(key) = h
                && !self
                    .settings
                    .iter()
                    .any(|f| f.key == key && f.kind == FieldKind::Url)
            {
                return Err(bad("hosts: setting: names no field of the kind url"));
            }
        }
        Ok(())
    }

    pub fn hosts(&self) -> Result<Vec<Host>, Refusal> {
        self.hosts.iter().map(|h| parse_host(h)).collect()
    }

    pub fn wants(&self) -> Vec<NotifyEvent> {
        self.events
            .iter()
            .filter_map(|e| NotifyEvent::parse(e))
            .collect()
    }

    /// Is it what the list of its source says?
    pub fn is_as_listed(&self, e: &crate::source::Entry) -> bool {
        let same = |a: &[String], b: &[String]| {
            a.len() == b.len() && a.iter().all(|x| b.contains(x)) && b.iter().all(|x| a.contains(x))
        };
        let rights: Vec<String> = self
            .rights
            .iter()
            .filter_map(|r| Some(serde_json::to_value(r).ok()?.as_str()?.to_owned()))
            .collect();
        (&self.id, &self.name, &self.version, &self.author)
            == (&e.id, &e.name, &e.version, &e.author)
            && (&self.about, &self.about_de) == (&e.about, &e.about_de)
            && same(&self.events, &e.events)
            && same(&self.hosts, &e.hosts)
            && same(&rights, &e.rights)
    }

    pub fn may(&self, r: Right) -> bool {
        self.rights.contains(&r)
    }
}

/// An unsigned LEB128 number of at most 32 bits, and the rest.
fn leb(b: &[u8]) -> Option<(usize, &[u8])> {
    let mut n = 0u64;
    for (i, x) in b.iter().take(5).enumerate() {
        n |= u64::from(x & 0x7f) << (7 * i);
        if x & 0x80 == 0 {
            return Some((u32::try_from(n).ok()? as usize, &b[i + 1..]));
        }
    }
    None
}

fn each_section<'a>(
    wasm: &'a [u8],
    mut f: impl FnMut(u8, &'a [u8]) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let no = || bad("not a WebAssembly module");
    let mut rest = wasm.strip_prefix(b"\0asm\x01\0\0\0").ok_or_else(no)?;
    while let Some((id, after)) = rest.split_first() {
        let (len, after) = leb(after).ok_or_else(no)?;
        let (body, next) = after.split_at_checked(len).ok_or_else(no)?;
        rest = next;
        f(*id, body)?;
    }
    Ok(())
}

/// The one custom section with our name.
fn section(wasm: &[u8]) -> Result<&[u8], Refusal> {
    let no = || bad("not a WebAssembly module");
    let mut found = None;
    each_section(wasm, |id, body| {
        if id != 0 {
            return Ok(());
        }
        let (n, body) = leb(body).ok_or_else(no)?;
        let (name, data) = body.split_at_checked(n).ok_or_else(no)?;
        if name == SECTION.as_bytes() && found.replace(data).is_some() {
            return Err(bad("two manifests"));
        }
        Ok(())
    })?;
    match found {
        Some(d) if d.len() <= MAX_MANIFEST => Ok(d),
        Some(_) => Err(bad("the manifest is too long")),
        None => Err(bad("no manifest")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_names_are_hosts() {
        assert_eq!(
            parse_host("api.example.com").unwrap(),
            Host::Name("api.example.com".into(), 443)
        );
        assert_eq!(
            parse_host("api.example.com:8443").unwrap(),
            Host::Name("api.example.com".into(), 8443)
        );
        assert_eq!(
            parse_host("setting:address").unwrap(),
            Host::Setting("address".into())
        );
        for no in [
            "",
            "*",
            "*.example.com/",
            "localhost",
            "127.0.0.1",
            "10.0.0.1",
            "2130706433",
            "0x7f.1",
            "[::1]",
            "Example.com",
            "example.com/",
            "example.com/path",
            "u@example.com",
            "u:p@example.com",
            "example.com:0",
            "example.com:99999",
            "http://example.com",
            "example.com.",
            "example.com?x",
            "example.com#x",
            " example.com",
            "exa\tmple.com",
        ] {
            assert!(parse_host(no).is_err(), "{no}");
        }
    }

    #[test]
    fn cut_or_wrong_files_are_refused_without_a_panic() {
        let mut f = b"\0asm\x01\0\0\0".to_vec();
        assert!(section(&f).is_err());
        f.extend([0, 5, 200]);
        for n in 0..f.len() {
            assert!(section(&f[..n]).is_err());
        }
        assert!(section(b"\0asm\x01\0\0\0\0\xff\xff\xff\xff\xff\xff").is_err());
        assert!(section(b"PK\x03\x04").is_err());
    }
}
