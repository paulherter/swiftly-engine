//! Placeholder for the Swiftly API (`/swiftly/v1`), the primary API of the engine.
//!
//! No DTOs yet: the plan for this module is being rewritten (delta sync, library-change push,
//! one-call playback plan, quick connect). It will hold snake_case types for our own clients
//! with `ts-rs` bindings behind the feature `ts`, built on the shared [`Id`] and [`Ticks`].

pub use crate::id::Id;
pub use crate::ticks::Ticks;
