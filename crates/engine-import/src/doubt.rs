//! What an import hid from somebody only because nobody could say what it is. The next import decides
//! that anew: it starts without its own doubt and writes the difference.
//!
//! A tag is only taken back when the import set it in doubt (it is written down here), when the tags of
//! the title are still the ones it left behind (else an administrator has looked at them, and they are
//! his), and when the person gets the library this time (else nobody has looked at the title).
//!
//! The reason has to be answered, not only gone: what the old server does not list any more proves
//! nothing, so the doubt stays ([`Doubt::still`]) until it is known what the title is.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use engine_db::repo::misc;
use engine_domain::{Id, Result, meta::field};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::gone::{Sort, What};
use crate::rights::{Access, Person, Writes, write_of};
use crate::stock::{MarkWrite, Stock};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// The tags set in doubt.
    tags: BTreeSet<String>,
    /// All tags before the first of them, and as the last import left them.
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    /// The tags were not locked before.
    lock: bool,
    /// Those of `tags` that are there because of a title of the old server beside or like this one.
    near: BTreeSet<String>,
}

/// Something the old server hid that was not here: what a title held in doubt may be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Why {
    pub sort: Sort,
    pub what: What,
}

/// Files and titles of the old server by their key ([`crate::gone::key`]).
pub(crate) type Reasons = BTreeMap<String, Why>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Book {
    items: BTreeMap<String, Entry>,
    /// By the tag of the person.
    why: BTreeMap<String, Reasons>,
}

struct Lifted {
    tags: Vec<String>,
    locked: bool,
    /// The tags that were taken off, the position of whom they are for, and [`Entry::near`].
    off: Vec<(String, usize, bool)>,
}

pub(crate) struct Doubt {
    all: Book,
    was: Book,
    lifted: BTreeMap<Id, Lifted>,
    near: BTreeSet<Id>,
}

/// The metadata job may have written tags since this import looked: they stay beside its own. So that the
/// next import does not take them for an administrator's, what these writes left behind is noted.
pub(crate) fn written(
    tx: &mut engine_db::sync::Tx<'_>,
    key: &str,
    writes: &[MarkWrite],
) -> Result<()> {
    let Some(v) = misc::setting_get(tx.conn(), key)? else {
        return Ok(());
    };
    let was: Book = serde_json::from_value(v).unwrap_or_default();
    let mut all = was.clone();
    for w in writes.iter().filter(|w| !w.tags.is_empty()) {
        if let Some(e) = all.items.get_mut(&w.item.to_string()) {
            let now: BTreeSet<String> = crate::stock::tags_now(tx, w.item)?.into_iter().collect();
            e.before.extend(now.difference(&e.after).cloned());
            e.after = now;
        }
    }
    if all != was {
        let now = tx.now();
        misc::setting_set(tx, key, &json!(all), now)?;
    }
    Ok(())
}

fn set(tags: &[String]) -> BTreeSet<String> {
    tags.iter().cloned().collect()
}

impl Doubt {
    pub fn read(v: &Value) -> Doubt {
        let all: Book = serde_json::from_value(v.clone()).unwrap_or_default();
        Doubt {
            was: all.clone(),
            all,
            lifted: BTreeMap::new(),
            near: BTreeSet::new(),
        }
    }

    /// Takes the doubt about these people off the stock, as if no import had ever had it.
    pub fn lift(&mut self, people: &[Person<'_>], stock: &mut Stock) {
        let lifted = &mut self.lifted;
        self.all.items.retain(|id, e| {
            let Ok(id) = Id::from_hex(id) else {
                return false;
            };
            let Some(i) = stock.items.get_mut(&id) else {
                return false;
            };
            let locked = i.is_locked(field::TAGS);
            if set(&i.tags) != e.after || !locked {
                return false;
            }
            let ours = people.iter().enumerate().filter(|(_, p)| p.ours);
            let off: Vec<(String, usize, bool)> = ours
                .map(|(n, p)| (p.tag(), n))
                .filter(|(t, _)| e.tags.contains(t))
                .map(|(t, n)| (t.clone(), n, e.near.contains(&t)))
                .collect();
            if off.is_empty() {
                return true;
            }
            let tags = i.tags.clone();
            for (t, ..) in &off {
                i.tags.retain(|o| o != t);
                e.tags.remove(t);
                e.near.remove(t);
            }
            if e.lock && e.tags.is_empty() && set(&i.tags) == e.before {
                i.locked.retain(|l| l != field::TAGS);
            }
            lifted.insert(id, Lifted { tags, locked, off });
            true
        });
    }

    /// What was held from the person with this `tag` and has to stay so, although this import found no
    /// reason: the reason is not answered, the old server only does not list it any more.
    pub fn still(&self, tag: &str, access: &Access) -> BTreeSet<Id> {
        let why = self.all.why.get(tag).into_iter().flatten();
        let gone: Vec<&Why> = why
            .filter(|(k, _)| !access.lists(k))
            .map(|(_, w)| w)
            .collect();
        let held = self.lifted.iter().filter(|(id, l)| {
            let Some((.., near)) = l.off.iter().find(|(t, ..)| t == tag) else {
                return false;
            };
            *near && !access.is_near_old(**id) || gone.iter().any(|w| access.may_be(**id, w))
        });
        held.map(|(id, _)| *id).collect()
    }

    /// Why the next titles are held from the person with this `tag`: `near` because of a title beside or
    /// like them, the others because of `now`. What is not listed any more stays a reason.
    pub fn because(&mut self, tag: &str, near: BTreeSet<Id>, now: Reasons, access: &Access) {
        let was = |id: &Id| {
            let off = self.lifted.get(id).map(|l| &l.off);
            off.is_some_and(|o| o.iter().any(|(t, _, near)| t == tag && *near))
        };
        let kept = self.still(tag, access);
        self.near = near
            .into_iter()
            .chain(kept.into_iter().filter(was))
            .collect();
        let why = self.all.why.entry(tag.to_owned()).or_default();
        why.retain(|k, _| !access.lists(k));
        why.extend(now);
    }

    /// `tag` is about to be set in doubt.
    pub fn note(&mut self, id: Id, tag: &str, stock: &Stock) {
        let Some(i) = stock.items.get(&id) else {
            return;
        };
        let e = self
            .all
            .items
            .entry(id.to_string())
            .or_insert_with(|| Entry {
                tags: BTreeSet::new(),
                before: set(&i.tags),
                after: BTreeSet::new(),
                lock: !i.is_locked(field::TAGS),
                near: BTreeSet::new(),
            });
        e.tags.insert(tag.to_owned());
        if self.near.contains(&id) {
            e.near.insert(tag.to_owned());
        }
    }

    /// Turns what is different now into writes, and returns what to keep for the next import (`None` =
    /// as before).
    pub fn settle(
        mut self,
        people: &[Person<'_>],
        stock: &mut Stock,
        writes: &mut Writes,
    ) -> Option<Value> {
        for (id, l) in &self.lifted {
            for (tag, who, near) in &l.off {
                let library = stock.items.get(id).map(|i| i.library).unwrap_or_default();
                if !people[*who].here.can_see_library(library) {
                    stock.mark(&MarkWrite {
                        item: *id,
                        tags: vec![tag.clone()],
                        ..MarkWrite::default()
                    });
                    if let Some(e) = self.all.items.get_mut(&id.to_string()) {
                        e.tags.insert(tag.clone());
                        e.near.extend(near.then(|| tag.clone()));
                    }
                }
            }
            let Some(i) = stock.items.get(id) else {
                continue;
            };
            let locked = i.is_locked(field::TAGS);
            if set(&i.tags) != set(&l.tags) || locked != l.locked {
                let w = write_of(writes, *id);
                w.tags.clone_from(&i.tags);
                (w.exact, w.unlock) = (true, !locked);
            } else if let Some(w) = writes.get_mut(id) {
                w.tags.clear();
                if w.rating.is_none() && !w.hold {
                    writes.remove(id);
                }
            }
        }
        self.all.items.retain(|id, e| {
            let now = Id::from_hex(id).ok().and_then(|i| stock.items.get(&i));
            if let Some(i) = now {
                e.after = set(&i.tags);
            }
            !e.tags.is_empty() && now.is_some()
        });
        let held: HashSet<&String> = self.all.items.values().flat_map(|e| &e.tags).collect();
        let why = &mut self.all.why;
        why.retain(|tag, all| held.contains(tag) && !all.is_empty());
        (self.all != self.was).then(|| json!(self.all))
    }
}
