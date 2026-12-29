//! Test-only shim: `engine-db`'s `Store` under the names of `engine-testkit`.
pub use engine_db::Store as FakeRepos;
pub use engine_testkit::{FakeEventSink, FakeHeaderProbe, FakeJobSink};
