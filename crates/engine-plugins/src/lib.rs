//! Plugins: small WebAssembly programs an administrator installs. A plugin hears the events it
//! asked for (the same as a webhook) and may do a few checked things; see `docs/plugins.md`.
//!
//! - [`manifest`]: what a plugin says about itself and what it asks for.
//! - [`host`]: the sandbox, one fresh instance per event.
//! - [`net`]: the only way out, to the hosts of the manifest.
//! - [`source`]: the public lists plugins come from.
//! - [`service`]: install, update, switch, remove, and one worker with a bounded queue per plugin.
//!
//! Nothing here runs on a request path, and nothing is started while no plugin is switched on.

pub mod host;
pub mod manifest;
mod names;
pub mod net;
mod service;
mod shape;
pub mod source;

pub use host::{Action, Doer, Happened, Level, Limits, Why};
pub use manifest::{Field, FieldKind, Manifest, Right};
pub use service::{DEVELOPMENT, Patch, Plugins, PluginsConfig, QUEUE, STRIKES, Stopped, source_id};

use engine_domain::EngineError;

/// Why the server does not take a plugin. The text inside is for the log, never for a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No plugin, or its manifest or code is wrong.
    Invalid(String),
    /// Made for a newer server.
    TooNew,
    /// The address of a source or a file does not answer.
    Unreachable(String),
    /// There is no list of plugins at the address of a source, or the address is not public.
    NoList(String),
    /// Another file than the one the source gave for this version before, or than its list says.
    Changed,
    /// The address in a setting leads nowhere, or to the server itself.
    NoAddress,
    /// The plugin is here from another source.
    OtherSource,
    /// The question was too long ago or is about another file.
    Expired,
    /// A setting it needs is empty.
    Incomplete,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Invalid(_) => "plugin_invalid",
            Refusal::TooNew => "plugin_too_new",
            Refusal::Unreachable(_) => "plugin_unreachable",
            Refusal::NoList(_) => "plugin_no_list",
            Refusal::Changed => "plugin_changed",
            Refusal::NoAddress => "plugin_no_address",
            Refusal::OtherSource => "plugin_other_source",
            Refusal::Expired => "plugin_expired",
            Refusal::Incomplete => "plugin_incomplete",
        }
    }

    pub fn sentence(&self) -> &'static str {
        match self {
            Refusal::Invalid(_) => "Das ist kein gültiges Plugin.",
            Refusal::TooNew => "Das Plugin braucht eine neuere Version von Swiftly Engine.",
            Refusal::Unreachable(_) => "Die Quelle antwortet nicht.",
            Refusal::NoList(_) => "Unter dieser Adresse gibt es keine Plugin-Liste.",
            Refusal::Changed => {
                "Die Datei passt nicht zu dieser Version. Frag bei der Quelle nach."
            }
            Refusal::NoAddress => "Diese Adresse ist nicht erreichbar.",
            Refusal::OtherSource => {
                "Das Plugin ist schon aus einer anderen Quelle installiert. Entferne es zuerst."
            }
            Refusal::Expired => "Das hat zu lange gedauert. Wähl das Plugin noch mal aus.",
            Refusal::Incomplete => "Füll erst die Einstellungen des Plugins aus.",
        }
    }
}

impl From<Refusal> for EngineError {
    fn from(r: Refusal) -> Self {
        if let Refusal::Invalid(why) | Refusal::Unreachable(why) | Refusal::NoList(why) = &r {
            tracing::info!(code = r.code(), why = %why.chars().take(300).collect::<String>(), "plugin refused");
        }
        EngineError::Conflict {
            code: r.code(),
            message: r.sentence().into(),
        }
    }
}
