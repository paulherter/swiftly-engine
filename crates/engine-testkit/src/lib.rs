//! Test doubles for the engine (ARCHITECTURE.md 3, 7.1): `FakeRepos` (in-memory, same rules as
//! `engine-db`), `FakeHeaderProbe`, `FakeJobSink`, `FakeEventSink`.

mod fake_collections;
mod fake_notices;
mod fake_ports;
mod fake_repos;
mod fake_segments;

pub use fake_collections::FakeCollections;
pub use fake_notices::FakeNotices;
pub use fake_ports::{FakeEventSink, FakeHeaderProbe, FakeJobSink};
pub use fake_repos::FakeRepos;
pub use fake_segments::FakeSegments;
