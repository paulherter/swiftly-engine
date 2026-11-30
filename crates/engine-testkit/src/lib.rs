//! Test doubles for the engine (ARCHITECTURE.md 3, 7.1): `FakeRepos` (in-memory, same rules as
//! `engine-db`), `FakeHeaderProbe`, `FakeJobSink`, `FakeEventSink`.

mod fake_ports;
mod fake_repos;

pub use fake_ports::{FakeEventSink, FakeHeaderProbe, FakeJobSink};
pub use fake_repos::FakeRepos;
