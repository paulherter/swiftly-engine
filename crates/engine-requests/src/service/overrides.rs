//! Override rules (Seerr's "override rules", logic only): an admin says "requests from these
//! users / for these genres, languages or keywords go to this quality profile, root folder and
//! tags". They are applied when a request is made, so the choice is stored on the request like
//! a requester's own and can still be changed by the approver.
//!
//! Semantics: a rule matches when every condition it names matches (users, genres, languages,
//! keywords: any one value of a list is enough; kind: movie or show or both). Rules are read in
//! order; for the profile and the root folder the first matching rule that names one wins, tags
//! of all matching rules are added. What the requester chose himself is never replaced.

use engine_domain::requests::{RequestKind, TitleFacts};
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use super::{Actor, MAX_ROOT_FOLDER, MAX_TAGS, Requests};

const KEY: &str = "requests.overrides";
pub const MAX_RULES: usize = 50;
const MAX_LIST: usize = 50;
const MAX_NAME: usize = 80;

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OverrideRule {
    /// Assigned by the server when empty.
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// `movie`, `tv`; none = both.
    #[serde(default)]
    pub kind: Option<RequestKind>,
    /// Only for requests in 4K (`true`) or only for the others; none = both. Set by the move from Seerr, where a rule belongs to
    /// one server: profile, folder and tag numbers of the 4K one mean something else on the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_4k: Option<bool>,
    /// Engine user ids.
    #[serde(default)]
    pub users: Vec<String>,
    /// TMDB genre ids.
    #[serde(default)]
    pub genres: Vec<i64>,
    /// TMDB original language codes (`ja`, `de`).
    #[serde(default)]
    pub languages: Vec<String>,
    /// TMDB keyword ids.
    #[serde(default)]
    pub keywords: Vec<i64>,
    #[serde(default)]
    pub profile_id: Option<i64>,
    #[serde(default)]
    pub root_folder: Option<String>,
    #[serde(default)]
    pub tags: Vec<i64>,
}

impl OverrideRule {
    fn has_condition(&self) -> bool {
        self.kind.is_some()
            || !self.users.is_empty()
            || !self.genres.is_empty()
            || !self.languages.is_empty()
            || !self.keywords.is_empty()
    }

    fn has_action(&self) -> bool {
        self.profile_id.is_some() || self.root_folder.is_some() || !self.tags.is_empty()
    }

    fn matches(&self, user: Id, kind: RequestKind, is_4k: bool, f: &TitleFacts) -> bool {
        self.enabled
            && self.has_condition()
            && self.kind.is_none_or(|k| k == kind)
            && self.is_4k.is_none_or(|x| x == is_4k)
            && (self.users.is_empty() || self.users.iter().any(|u| *u == user.to_string()))
            && (self.genres.is_empty() || self.genres.iter().any(|g| f.genres.contains(g)))
            && (self.languages.is_empty()
                || f.language
                    .as_deref()
                    .is_some_and(|l| self.languages.iter().any(|x| x.eq_ignore_ascii_case(l))))
            && (self.keywords.is_empty() || self.keywords.iter().any(|k| f.keywords.contains(k)))
    }
}

/// Fills what the requester left open from the matching rules.
pub fn apply(
    rules: &[OverrideRule],
    user: Id,
    (kind, is_4k): (RequestKind, bool),
    facts: &TitleFacts,
    profile: &mut Option<i64>,
    root: &mut Option<String>,
    tags: &mut Vec<i64>,
) {
    let chose_profile = profile.is_some();
    let chose_root = root.is_some();
    for r in rules.iter().filter(|r| r.matches(user, kind, is_4k, facts)) {
        if !chose_profile && profile.is_none() {
            *profile = r.profile_id;
        }
        if !chose_root && root.is_none() {
            root.clone_from(&r.root_folder);
        }
        for t in &r.tags {
            if !tags.contains(t) && tags.len() < MAX_TAGS {
                tags.push(*t);
            }
        }
    }
}

/// Checks a list of rules and fills empty ids (the Seerr import validates its rules with it).
pub fn check(rules: &mut [OverrideRule]) -> Result<()> {
    if rules.len() > MAX_RULES {
        return Err(EngineError::invalid("rules", "too many rules"));
    }
    for (i, r) in rules.iter_mut().enumerate() {
        r.name = r.name.trim().to_owned();
        if r.name.is_empty() || r.name.chars().count() > MAX_NAME {
            return Err(EngineError::invalid("name", "a short name"));
        }
        if !r.has_condition() {
            return Err(EngineError::invalid(
                "rules",
                "a rule needs at least one condition",
            ));
        }
        if !r.has_action() {
            return Err(EngineError::invalid(
                "rules",
                "a rule needs a profile, a folder or tags",
            ));
        }
        if r.users.len() > MAX_LIST
            || r.genres.len() > MAX_LIST
            || r.languages.len() > MAX_LIST
            || r.keywords.len() > MAX_LIST
            || r.tags.len() > MAX_TAGS
        {
            return Err(EngineError::invalid("rules", "a list is too long"));
        }
        if r.users.iter().any(|u| u.parse::<Id>().is_err())
            || r.languages.iter().any(|l| {
                l.is_empty()
                    || l.len() > 8
                    || !l.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
            })
        {
            return Err(EngineError::invalid(
                "rules",
                "a user or language is not valid",
            ));
        }
        if r.root_folder.as_deref().is_some_and(|f| {
            f.trim().is_empty()
                || f.chars().count() > MAX_ROOT_FOLDER
                || f.chars().any(char::is_control)
        }) {
            return Err(EngineError::invalid("rootFolder", "not a folder"));
        }
        if r.id.is_empty() {
            r.id = format!("r{}-{i}", super::new_id());
        }
    }
    let mut ids: Vec<&str> = rules.iter().map(|r| r.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != rules.len() {
        return Err(EngineError::invalid("rules", "two rules share an id"));
    }
    Ok(())
}

impl Requests {
    /// The saved rules, in order.
    pub fn overrides(&self) -> Result<Vec<OverrideRule>> {
        Ok(self
            .c
            .settings
            .get(KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    pub fn overrides_view(&self, a: &Actor) -> Result<Vec<OverrideRule>> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.overrides()
    }

    /// Replaces all rules (admin); the order is the order of precedence.
    pub fn set_overrides(
        &self,
        a: &Actor,
        mut rules: Vec<OverrideRule>,
    ) -> Result<Vec<OverrideRule>> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        check(&mut rules)?;
        let v = serde_json::to_value(&rules).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(KEY, v, self.now())?;
        Ok(rules)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> OverrideRule {
        OverrideRule {
            id: name.into(),
            name: name.into(),
            enabled: true,
            kind: None,
            is_4k: None,
            users: vec![],
            genres: vec![],
            languages: vec![],
            keywords: vec![],
            profile_id: None,
            root_folder: None,
            tags: vec![],
        }
    }

    fn run(rules: &[OverrideRule], f: &TitleFacts) -> (Option<i64>, Option<String>, Vec<i64>) {
        let (mut p, mut r, mut t) = (None, None, vec![]);
        apply(
            rules,
            Id::from_bytes([1; 16]),
            (RequestKind::Tv, false),
            f,
            &mut p,
            &mut r,
            &mut t,
        );
        (p, r, t)
    }

    #[test]
    fn conditions_are_and_values_are_or_and_first_profile_wins() {
        let mut a = rule("anime");
        a.genres = vec![16, 99];
        a.languages = vec!["JA".into()];
        a.profile_id = Some(7);
        a.tags = vec![1];
        let mut b = rule("all tv");
        b.kind = Some(RequestKind::Tv);
        b.profile_id = Some(9);
        b.root_folder = Some("/tv".into());
        b.tags = vec![1, 2];
        let f = TitleFacts {
            genres: vec![16],
            language: Some("ja".into()),
            keywords: vec![],
            ..TitleFacts::default()
        };
        assert_eq!(
            run(&[a.clone(), b.clone()], &f),
            (Some(7), Some("/tv".into()), vec![1, 2])
        );
        // A German cartoon: the genre matches but not the language, so only the second rule.
        let g = TitleFacts {
            genres: vec![16],
            language: Some("de".into()),
            keywords: vec![],
            ..TitleFacts::default()
        };
        assert_eq!(run(&[a, b], &g), (Some(9), Some("/tv".into()), vec![1, 2]));
    }

    #[test]
    fn user_keyword_kind_and_disabled_rules() {
        let me = Id::from_bytes([1; 16]).to_string();
        let mut k = rule("kids");
        k.users = vec![me.clone()];
        k.keywords = vec![5];
        k.root_folder = Some("/kids".into());
        let f = TitleFacts {
            genres: vec![],
            language: None,
            keywords: vec![5],
            ..TitleFacts::default()
        };
        assert_eq!(
            run(std::slice::from_ref(&k), &f).1.as_deref(),
            Some("/kids")
        );
        k.enabled = false;
        assert_eq!(run(std::slice::from_ref(&k), &f).1, None);
        k.enabled = true;
        k.kind = Some(RequestKind::Movie);
        assert_eq!(run(std::slice::from_ref(&k), &f).1, None);
        k.kind = None;
        k.users = vec![Id::from_bytes([2; 16]).to_string()];
        assert_eq!(run(&[k], &f).1, None);
    }

    #[test]
    fn what_the_requester_chose_stays() {
        let mut a = rule("a");
        a.genres = vec![1];
        a.profile_id = Some(7);
        a.root_folder = Some("/x".into());
        a.tags = vec![3];
        let f = TitleFacts {
            genres: vec![1],
            language: None,
            keywords: vec![],
            ..TitleFacts::default()
        };
        let (mut p, mut r, mut t) = (Some(2), None, vec![4]);
        apply(
            &[a],
            Id::from_bytes([1; 16]),
            (RequestKind::Movie, false),
            &f,
            &mut p,
            &mut r,
            &mut t,
        );
        assert_eq!((p, r, t), (Some(2), Some("/x".into()), vec![4, 3]));
    }

    #[test]
    fn saving_needs_a_condition_an_action_and_gives_ids() {
        let mut r = rule("x");
        r.id.clear();
        assert!(check(std::slice::from_mut(&mut r)).is_err());
        r.genres = vec![1];
        assert!(check(std::slice::from_mut(&mut r)).is_err());
        r.tags = vec![1];
        check(std::slice::from_mut(&mut r)).unwrap();
        assert!(!r.id.is_empty());
        r.languages = vec!["j a".into()];
        assert!(check(std::slice::from_mut(&mut r)).is_err());
    }
}
