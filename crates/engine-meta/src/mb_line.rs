//! The one line everybody stands in who asks MusicBrainz. It allows one request a second per program,
//! however many parts of it ask, so the order decides how long somebody waits: an open page goes
//! before a search, a search before pictures, and the work nobody waits for comes last. Whoever asks
//! what is being asked already waits for that answer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::musicbrainz::MbError;

/// Who waits for an answer, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    /// A page that is open and has nothing to show yet.
    Page,
    /// Somebody typed something, or a page has its first part and waits for the rest.
    Search,
    /// The same words once more with typing mistakes allowed: after what others typed.
    Misspelled,
    Pictures,
    /// Nobody waits.
    Background,
}

impl Urgency {
    fn of(n: u8) -> Self {
        match n {
            0 => Urgency::Page,
            1 => Urgency::Search,
            2 => Urgency::Misspelled,
            3 => Urgency::Pictures,
            _ => Urgency::Background,
        }
    }
}

/// How urgent a piece of work is. It rises while the work is under way when somebody more
/// important starts to wait for it.
#[derive(Debug, Clone)]
pub(crate) struct Rank(Arc<AtomicU8>);

impl From<Urgency> for Rank {
    fn from(u: Urgency) -> Self {
        Rank(Arc::new(AtomicU8::new(u as u8)))
    }
}

impl Rank {
    pub(crate) fn get(&self) -> Urgency {
        Urgency::of(self.0.load(Ordering::Relaxed))
    }
    /// For a second question with typing mistakes allowed.
    pub(crate) fn misspelled(&self) -> Self {
        self.get().max(Urgency::Misspelled).into()
    }
    pub(crate) fn raise(&self, to: Urgency) {
        self.0.fetch_min(to as u8, Ordering::Relaxed);
    }
    /// The page has its first part: the rest takes turns with the searches.
    pub(crate) fn first_part_is_there(&self) {
        self.0.fetch_max(Urgency::Search as u8, Ordering::Relaxed);
    }
}

type Said = Option<Result<Arc<Value>, MbError>>;

struct Waiting {
    ticket: u64,
    rank: Rank,
}

struct State {
    next: Instant,
    tickets: u64,
    waiting: Vec<Waiting>,
}

pub(crate) struct Line {
    gap: Duration,
    state: Mutex<State>,
    /// Somebody came, went or became more urgent.
    moved: watch::Sender<()>,
    /// What is being asked right now, by address.
    asked: Mutex<HashMap<String, (watch::Receiver<Said>, Rank)>>,
}

fn lock<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A place in the line; given back when whoever holds it gives up.
struct Place<'a>(&'a Line, u64);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).waiting.retain(|w| w.ticket != self.1);
        self.0.moved.send_replace(());
    }
}

/// A question under way; taken off the list also when whoever asked gives up.
struct Asking<'a>(&'a Line, &'a str);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        lock(&self.0.asked).remove(self.1);
    }
}

impl Line {
    pub(crate) fn new(per_second: u32) -> Self {
        Line {
            gap: Duration::from_secs(1) / per_second.max(1),
            state: Mutex::new(State {
                next: Instant::now(),
                tickets: 0,
                waiting: Vec::new(),
            }),
            moved: watch::Sender::new(()),
            asked: Mutex::default(),
        }
    }

    /// The line of every client of this program.
    pub(crate) fn shared() -> Arc<Self> {
        static L: OnceLock<Arc<Line>> = OnceLock::new();
        Arc::clone(L.get_or_init(|| Arc::new(Line::new(1))))
    }

    /// Waits for the turn of `rank`.
    pub(crate) async fn turn(&self, rank: &Rank) {
        let mut moved = self.moved.subscribe();
        let place = {
            let mut s = lock(&self.state);
            s.tickets += 1;
            let ticket = s.tickets;
            let rank = rank.clone();
            s.waiting.push(Waiting { ticket, rank });
            Place(self, ticket)
        };
        loop {
            moved.borrow_and_update();
            let at = {
                let mut s = lock(&self.state);
                let first = s.waiting.iter().min_by_key(|w| (w.rank.get(), w.ticket));
                let ours = first.is_some_and(|w| w.ticket == place.1);
                let now = Instant::now();
                if ours && s.next <= now {
                    s.next = now + self.gap;
                    return;
                }
                ours.then_some(s.next)
            };
            match at {
                Some(at) => {
                    let _ = tokio::time::timeout_at(at, moved.changed()).await;
                }
                None => {
                    let _ = moved.changed().await;
                }
            }
        }
    }

    /// Somebody more important waits for this piece of work as well.
    pub(crate) fn raise(&self, rank: &Rank, to: Urgency) {
        if to < rank.get() {
            rank.raise(to);
            self.moved.send_replace(());
        }
    }

    /// The answer to `question`, asked once however many want it at the same time.
    pub(crate) async fn once<F>(
        &self,
        question: &str,
        rank: &Rank,
        ask: impl Fn() -> F,
    ) -> Result<Value, MbError>
    where
        F: Future<Output = Result<Value, MbError>>,
    {
        loop {
            let (tell, answer) = watch::channel(None);
            let other = {
                let mut asked = lock(&self.asked);
                let other = asked.get(question).cloned();
                if other.is_none() {
                    asked.insert(question.to_owned(), (answer, rank.clone()));
                }
                other
            };
            if let Some((mut answer, theirs)) = other {
                self.raise(&theirs, rank.get());
                let said = answer.wait_for(Option::is_some).await;
                // Whoever asked gave up: it is our question now.
                if let Ok(said) = said.map(|s| s.clone())
                    && let Some(said) = said
                {
                    return said.map(Arc::unwrap_or_clone);
                }
                continue;
            }
            let asking = Asking(self, question);
            let said = ask().await;
            drop(asking);
            if tell.receiver_count() == 0 {
                return said;
            }
            let said = said.map(Arc::new);
            tell.send_replace(Some(said.clone()));
            return said.map(Arc::unwrap_or_clone);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_open_page_goes_before_a_search_before_pictures_before_the_rest() {
        let line = Arc::new(Line::new(1));
        line.turn(&Urgency::Page.into()).await;
        let order = Arc::<Mutex<Vec<Urgency>>>::default();
        let from = Instant::now();
        let all = [
            Urgency::Background,
            Urgency::Pictures,
            Urgency::Search,
            Urgency::Page,
        ];
        let mut jobs = Vec::new();
        for u in all.into_iter().cycle().take(8) {
            let (line, order) = (Arc::clone(&line), Arc::clone(&order));
            jobs.push(tokio::spawn(async move {
                line.turn(&u.into()).await;
                lock(&order).push(u);
            }));
            tokio::task::yield_now().await;
        }
        for j in jobs {
            j.await.unwrap();
        }
        assert!(lock(&order).is_sorted(), "{order:?}");
        let took = from.elapsed();
        assert!(
            took >= Duration::from_secs(8) && took < Duration::from_secs(9),
            "one a second: {took:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn who_gives_up_leaves_the_line_and_work_somebody_opens_moves_up() {
        let line = Arc::new(Line::new(1));
        line.turn(&Urgency::Page.into()).await;
        let page = Urgency::Page.into();
        let gone = tokio::time::timeout(Duration::from_millis(10), line.turn(&page));
        assert!(gone.await.is_err());
        let order = Arc::<Mutex<Vec<&str>>>::default();
        let slow: Rank = Urgency::Background.into();
        let go = |name, rank: Rank| {
            let (line, order) = (Arc::clone(&line), Arc::clone(&order));
            tokio::spawn(async move {
                line.turn(&rank).await;
                lock(&order).push(name);
            })
        };
        let (a, b) = (
            go("picture", Urgency::Pictures.into()),
            go("warmed", slow.clone()),
        );
        tokio::task::yield_now().await;
        line.raise(&slow, Urgency::Page);
        a.await.unwrap();
        b.await.unwrap();
        assert_eq!(*lock(&order), ["warmed", "picture"]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_question_is_asked_once_also_when_the_first_one_gives_up() {
        let line = Arc::new(Line::new(1000));
        let asked = Arc::new(AtomicU8::new(0));
        let ask = |patience: u64| {
            let (line, asked) = (Arc::clone(&line), Arc::clone(&asked));
            tokio::spawn(async move {
                let rank = Urgency::Page.into();
                let one = line.once("q", &rank, || async {
                    asked.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(Value::from(7))
                });
                tokio::time::timeout(Duration::from_secs(patience), one).await
            })
        };
        let all = [ask(60), ask(60), ask(60)];
        for a in all {
            assert_eq!(a.await.unwrap().unwrap(), Ok(Value::from(7)));
        }
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        let (first, second) = (ask(1), ask(60));
        assert!(first.await.unwrap().is_err());
        assert_eq!(second.await.unwrap().unwrap(), Ok(Value::from(7)));
        assert_eq!(asked.load(Ordering::Relaxed), 3);
        assert!(lock(&line.asked).is_empty());
    }
}
