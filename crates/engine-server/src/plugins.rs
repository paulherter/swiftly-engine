//! Wires the plugins to the server: which events they hear, what their actions do, and the line on
//! the health board when one was switched off.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use engine_api_swiftly::{HealthBoard, PluginHost};
use engine_core::Core;
use engine_db::Store;
use engine_domain::{EngineError, Id, NotifyEvent, Result, SettingRepo};
use engine_notify::{Listener, Notices, Notify};
use engine_plugins::{
    Action, Doer, Happened, Limits, Manifest, Patch, Plugins, PluginsConfig, Why,
};
use engine_requests::crypto::Seal;
use serde_json::{Map, Value};
use swiftly_proto::v1::Severity;

type Counts = HashMap<(String, &'static str), (i64, u32)>;

/// What one plugin may do in an hour: messages, new collections, and changes to titles in all.
const MESSAGES: u32 = 20;
const COLLECTIONS: u32 = 100;
const CHANGES: u32 = 10_000;
const HOUR: i64 = 3_600_000;
const MAX_TEXT: usize = 200;

/// Carries the actions out.
struct Deeds {
    core: Core,
    notices: Notices,
    /// Start of the hour and how often in it, by plugin and by what.
    sent: Mutex<Counts>,
    clock: fn() -> i64,
}

impl Deeds {
    fn may(&self, plugin: &str, what: &'static str, most: u32) -> bool {
        let now = (self.clock)();
        let mut all = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        let s = all.entry((plugin.to_owned(), what)).or_insert((now, 0));
        if !(0..HOUR).contains(&(now - s.0)) {
            *s = (now, 0);
        }
        s.1 = s.1.saturating_add(1);
        s.1 <= most
    }
}

/// One line without anything that could turn its direction or hide something.
fn line(text: &str) -> String {
    let plain = |c: char| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| plain(*c))
        .collect();
    let one = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(MAX_TEXT).collect()
}

fn word(e: EngineError) -> &'static str {
    match e {
        EngineError::NotFound => "not_found",
        EngineError::Forbidden | EngineError::Unauthenticated => "not_allowed",
        EngineError::Invalid { .. } => "not_possible",
        EngineError::Overloaded { .. } => "too_many",
        _ => "failed",
    }
}

impl Doer for Deeds {
    fn act(
        &self,
        plugin: &Manifest,
        h: &Happened,
        a: &Action,
    ) -> std::result::Result<(), &'static str> {
        let item = || h.item.ok_or("no_item");
        let user = || h.user.ok_or("no_user");
        if !matches!(a, Action::Notify { .. }) && !self.may(&plugin.id, "change", CHANGES) {
            return Err("too_many");
        }
        let one_more = || self.may(&plugin.id, "collection", COLLECTIONS);
        let done = match a {
            Action::MarkPlayed {} => self.core.plugin_played(user()?, item()?, true),
            Action::MarkUnplayed {} => self.core.plugin_played(user()?, item()?, false),
            Action::AddTag { tag } => self.core.plugin_tag(item()?, &line(tag), true),
            Action::RemoveTag { tag } => self.core.plugin_tag(item()?, &line(tag), false),
            Action::AddToCollection { collection } => {
                self.core
                    .plugin_collection(item()?, &line(collection), true, &one_more)
            }
            Action::RemoveFromCollection { collection } => {
                self.core
                    .plugin_collection(item()?, &line(collection), false, &one_more)
            }
            Action::Notify { text } => {
                let text = line(text);
                if text.is_empty() {
                    return Err("not_possible");
                }
                if !self.may(&plugin.id, "message", MESSAGES) {
                    return Err("too_many");
                }
                self.notices.on_plugin(&plugin.name, &text, h.user, h.item);
                Ok(())
            }
        };
        done.map_err(word)
    }
}

struct Ears(Plugins);

impl Listener for Ears {
    fn wants(&self, e: NotifyEvent) -> bool {
        self.0.wants(e)
    }

    fn room(&self, e: NotifyEvent) -> bool {
        self.0.room(e)
    }

    fn hear(&self, event: NotifyEvent, user: Option<Id>, item: Option<Id>, body: Value) {
        self.0.offer(&Happened {
            event,
            user,
            item,
            body,
        });
    }
}

/// The routes of the settings page.
pub struct Host(pub Plugins);

impl PluginHost for Host {
    fn list(&self) -> Result<Value> {
        self.0.list()
    }
    fn catalog(&self, fresh: bool) -> Result<Value> {
        self.0.catalog(fresh)
    }
    fn add_source(&self, address: &str) -> Result<Value> {
        self.0.add_source(address)
    }
    fn remove_source(&self, id: &str) -> Result<()> {
        self.0.remove_source(id)
    }
    fn check(&self, source: &str, plugin: &str) -> Result<Value> {
        self.0.check(source, plugin)
    }
    fn install(&self, ticket: &str, sha256: &str) -> Result<Value> {
        self.0.install(ticket, sha256)
    }
    fn update(&self, plugin: &str, enabled: Option<bool>, s: Map<String, Value>) -> Result<Value> {
        let settings: BTreeMap<_, _> = s.into_iter().collect();
        self.0.update(plugin, Patch { enabled, settings })
    }
    fn remove(&self, plugin: &str) -> Result<()> {
        self.0.remove(plugin)
    }
}

fn because(why: Why) -> &'static str {
    match why {
        Why::File => "its file is missing or was changed",
        Why::Load => "it could not be started",
        Why::Crash => "it crashed",
        Why::Time => "it took too long",
        Why::Memory => "it used too much memory",
        Why::Calls => "it asked the server too often",
        Why::Answer => "it reported an error",
        Why::Folder => "the folder of the plugins can not be written to",
        Why::Server => "the server ended while it was busy with it",
    }
}

/// Reads nothing and starts nothing: that is [`Plugins::start`].
pub fn build(
    store: &Store,
    master: &[u8],
    config: &crate::Config,
    core: &Core,
    notices: &Notices,
    notify: &Notify,
    health: &HealthBoard,
) -> Plugins {
    let board = health.clone();
    let plugins = Plugins::new(PluginsConfig {
        settings: Arc::new(store.clone()) as Arc<dyn SettingRepo>,
        seal: Seal::new(master),
        dir: config.config_dir.join("plugins"),
        doer: Arc::new(Deeds {
            core: core.clone(),
            notices: notices.clone(),
            sent: Mutex::default(),
            clock: crate::now_ms,
        }),
        clock: Arc::new(crate::now_ms),
        limits: Limits::default(),
        fetch: None,
        loopback: false,
        development: config.plugins_dev_dir.clone(),
        on_stop: Arc::new(move |s| {
            let key = format!("plugin_{}", s.id);
            let problem = s.why.map(|why| {
                crate::checks::problem(
                    &key,
                    Severity::Error,
                    format!("The plugin \"{}\" was switched off: {}.", s.name, because(why)),
                    "Look at it under Settings > Connections > Plugins, then switch it on again, update it or remove it.",
                )
            });
            board.set_runtime(&key, problem);
        }),
    });
    notify.listen(Arc::new(Ears(plugins.clone())));
    plugins
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_one_plain_line() {
        assert_eq!(line(" a\n\tb\u{202e}c\u{200b} "), "a bc");
        assert_eq!(line(&"x".repeat(500)).len(), MAX_TEXT);
        assert_eq!(line("\u{0}\n"), "");
    }
}
