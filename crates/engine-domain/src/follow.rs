//! Following an artist (migration 0051): a person follows library artists, and a scan that adds
//! an album by one of them tells that person (`NotifyEvent::NewAlbum`). The row names the artist
//! item; a follow of an artist that is gone is left out of the list and never matches an album.

use crate::{Id, Result};

pub trait ArtistFollowRepo: Send + Sync {
    /// Follows `artist`; following twice keeps the first day.
    fn follow(&self, user: Id, artist: Id, now: i64) -> Result<()>;
    /// Stops following; a follow that does not exist is not an error.
    fn unfollow(&self, user: Id, artist: Id) -> Result<()>;
    /// The artists the person follows with the day they started, newest first.
    fn followed(&self, user: Id) -> Result<Vec<(Id, i64)>>;
    /// The people who follow `artist`.
    fn followers(&self, artist: Id) -> Result<Vec<Id>>;
}
