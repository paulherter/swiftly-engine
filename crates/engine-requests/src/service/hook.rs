//! A Radarr webhook closes the request at once (the scan loop would find the same later).

use engine_domain::Result;
use engine_domain::requests::{Have, RequestEvent, RequestKind, RequestState, transition};

use super::Requests;

impl Requests {
    /// Radarr said it imported the movie `tmdb_id`: every open request for it becomes available
    /// now. Idempotent with `evaluate_open`: a request that is already closed is not open, and
    /// the library check never takes `available` back. Returns how many requests changed.
    ///
    /// A request for 4K waits for the scan: the import may have been the HD version. Where there is a normal and a 4K
    /// Radarr the one for HD waits as well: the call does not say which of the two it was. After the scan the picture
    /// closes it, or the word of its own Radarr when the picture is that of the other version (`service/held.rs`).
    ///
    /// Sonarr is not handled here: one `Download` call names a single episode, so a series
    /// request is closed by the library check after the scan of the imported files.
    pub fn hook_movie_imported(&self, tmdb_id: i64) -> Result<usize> {
        let mut n = 0;
        if self.own_4k(RequestKind::Movie)? {
            return Ok(n);
        }
        for mut r in self.c.repo.open()? {
            if r.kind != RequestKind::Movie
                || r.tmdb_id != Some(tmdb_id)
                || r.is_4k
                || r.state == RequestState::Available
            {
                continue;
            }
            let was = r.state;
            let Ok(next) = transition(was, &RequestEvent::Library(Have::All)) else {
                continue;
            };
            r.state = next;
            r.progress = None;
            r.error = None;
            r.updated_at = self.now();
            if self.c.repo.update_if_state(&r, was)? {
                self.emit(r.id);
                n += 1;
            }
        }
        Ok(n)
    }
}
