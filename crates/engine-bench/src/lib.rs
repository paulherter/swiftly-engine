//! Benchmark harness of the engine (ARCHITECTURE.md 1 and 6).
//!
//! * [`generate`]: a deterministic, seeded synthetic library (10k or 100k titles) of placeholder
//!   files with realistic names, plus a manifest and the expected parse result per media file.
//! * [`results`]: the `bench/RESULTS.md` row writer; the measurements themselves come with M1.

pub mod api;
pub mod generate;
pub mod names;
pub mod results;
pub mod rng;
pub mod tree;
