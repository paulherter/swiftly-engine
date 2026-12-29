use std::sync::Mutex;

use engine_domain::{Id, MediaSegment, Result, SegmentRepo, SegmentSource};

/// In-memory `SegmentRepo`.
#[derive(Default)]
pub struct FakeSegments {
    rows: Mutex<Vec<(MediaSegment, u32)>>,
    runs: Mutex<Vec<(Id, SegmentSource, u32)>>,
}

impl SegmentRepo for FakeSegments {
    fn list(&self, item: Id) -> Result<Vec<MediaSegment>> {
        let mut v: Vec<MediaSegment> = self
            .rows
            .lock()
            .map_err(|_| engine_domain::EngineError::Db("lock".into()))?
            .iter()
            .filter(|(s, _)| s.item_id == item)
            .map(|(s, _)| s.clone())
            .collect();
        v.sort_by_key(|s| s.start_ms);
        Ok(v)
    }

    fn replace(
        &self,
        item: Id,
        source: SegmentSource,
        rule_version: u32,
        segs: Vec<MediaSegment>,
    ) -> Result<()> {
        let mut rows = self
            .rows
            .lock()
            .map_err(|_| engine_domain::EngineError::Db("lock".into()))?;
        rows.retain(|(s, _)| !(s.item_id == item && s.source == source));
        rows.extend(segs.into_iter().map(|s| (s, rule_version)));
        let mut runs = self
            .runs
            .lock()
            .map_err(|_| engine_domain::EngineError::Db("lock".into()))?;
        runs.retain(|r| !(r.0 == item && r.1 == source));
        runs.push((item, source, rule_version));
        Ok(())
    }

    fn rule_version(&self, item: Id, source: SegmentSource) -> Result<u32> {
        Ok(self
            .runs
            .lock()
            .map_err(|_| engine_domain::EngineError::Db("lock".into()))?
            .iter()
            .find(|r| r.0 == item && r.1 == source)
            .map_or(0, |r| r.2))
    }
}
