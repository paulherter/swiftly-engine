//! Compact one-line rendering of results, used for snapshot tests and logs.

use crate::{MusicName, ParsedName};

impl ParsedName {
    /// One line with every field that is set, stable across versions.
    pub fn to_line(&self) -> String {
        let mut p: Vec<String> = vec![format!("{:?}", self.kind)];
        if self.file_kind != crate::FileKind::Other {
            p.push(format!("file={:?}", self.file_kind));
        }
        p.push(format!("title={:?}", self.title));
        if let Some(v) = self.year {
            p.push(format!("year={v}"));
        }
        if let Some(v) = &self.edition {
            p.push(format!("edition={v:?}"));
        }
        if let Some(v) = &self.version_label {
            p.push(format!("version={v:?}"));
        }
        if let Some(v) = self.part {
            p.push(format!("part={v}"));
        }
        if self.is_3d {
            p.push("3d".into());
        }
        if let Some(v) = self.extra_kind {
            p.push(format!("extra={v:?}"));
        }
        if let Some(v) = self.stub {
            p.push(format!("stub={v:?}"));
        }
        for (prov, id) in &self.provider_ids {
            p.push(format!("{prov:?}={id}"));
        }
        if let Some(v) = self.season {
            p.push(format!("S{v}"));
        }
        if let Some(v) = self.episode {
            p.push(format!("E{v}"));
        }
        if let Some(v) = self.ep_end {
            p.push(format!("E-end{v}"));
        }
        if let Some(v) = self.abs_ep {
            p.push(format!("abs={v}"));
        }
        if let Some(d) = self.air_date {
            p.push(format!("date={:04}-{:02}-{:02}", d.year, d.month, d.day));
        }
        if let Some(v) = &self.episode_title {
            p.push(format!("ep_title={v:?}"));
        }
        p.push(format!("{:?}", self.confidence));
        p.join(" ")
    }
}

impl MusicName {
    pub fn to_line(&self) -> String {
        let mut p: Vec<String> = Vec::new();
        if let Some(v) = &self.artist {
            p.push(format!("artist={v:?}"));
        }
        if let Some(v) = &self.album {
            p.push(format!("album={v:?}"));
        }
        if let Some(v) = self.album_year {
            p.push(format!("year={v}"));
        }
        if let Some(v) = self.disc {
            p.push(format!("disc={v}"));
        }
        if let Some(v) = self.track {
            p.push(format!("track={v}"));
        }
        p.push(format!("title={:?}", self.title));
        p.join(" ")
    }
}
