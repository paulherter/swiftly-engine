//! Requests that run side by side while their answers are taken in order. Everything in here is
//! driven by whoever waits for the next answer, nothing runs on its own, and what is dropped stops.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

enum Slot<'a, T> {
    Running(Work<'a, T>),
    Done(T),
}

pub struct Ahead<'a, T>(VecDeque<Slot<'a, T>>);

impl<'a, T: Send + Unpin + 'a> Ahead<'a, T> {
    pub fn new() -> Ahead<'a, T> {
        Ahead(VecDeque::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn push(&mut self, work: impl Future<Output = T> + Send + 'a) {
        self.0.push_back(Slot::Running(Box::pin(work)));
    }

    /// `work` comes before everything that is already running.
    pub fn push_first(&mut self, work: impl Future<Output = T> + Send + 'a) {
        self.0.push_front(Slot::Running(Box::pin(work)));
    }

    /// The first answer in the order they were asked for; the others go on meanwhile.
    pub async fn next(&mut self) -> Option<T> {
        poll_fn(|cx| {
            for slot in &mut self.0 {
                if let Slot::Running(work) = slot
                    && let Poll::Ready(done) = work.as_mut().poll(cx)
                {
                    *slot = Slot::Done(done);
                }
            }
            match self.0.pop_front() {
                None => Poll::Ready(None),
                Some(Slot::Done(done)) => Poll::Ready(Some(done)),
                Some(running) => {
                    self.0.push_front(running);
                    Poll::Pending
                }
            }
        })
        .await
    }
}
