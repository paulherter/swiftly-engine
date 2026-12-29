//! WP-U5: the item detail says per file whether a pre-made mobile copy is ready for the road.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::common::{get, world_optimized};
use axum::http::Method;
use engine_domain::{
    FileRepo, Id, ItemRepo, OptimizedRepo, OptimizedState, OptimizedVersion, Result, StreamKind,
    StreamRow,
};

#[derive(Default)]
struct Mem(Mutex<HashMap<Id, OptimizedVersion>>);

impl OptimizedRepo for Mem {
    fn get(&self, file: Id) -> Result<Option<OptimizedVersion>> {
        Ok(self.0.lock().unwrap().get(&file).cloned())
    }
    fn list(&self) -> Result<Vec<OptimizedVersion>> {
        Ok(self.0.lock().unwrap().values().cloned().collect())
    }
    fn put(&self, v: OptimizedVersion) -> Result<()> {
        self.0.lock().unwrap().insert(v.file_id, v);
        Ok(())
    }
    fn delete(&self, file: Id) -> Result<()> {
        self.0.lock().unwrap().remove(&file);
        Ok(())
    }
    fn mark_used(&self, _file: Id, _now: i64) -> Result<()> {
        Ok(())
    }
}

fn version(file: Id, item: Id, state: OptimizedState) -> OptimizedVersion {
    OptimizedVersion {
        file_id: file,
        item_id: item,
        state,
        levels: vec![1080, 720],
        bytes: 1,
        src_size: 1,
        src_mtime_ns: 1,
        ladder_rev: 2,
        created_at: 1_700_000_000_000,
        last_used_at: 1,
        error: None,
    }
}

#[tokio::test]
async fn the_detail_shows_a_ready_copy_per_file_and_nothing_otherwise() {
    let repo = Arc::new(Mem::default());
    let w = world_optimized(Arc::<Mem>::clone(&repo));
    let t = w.login("alice").await;
    let uri = format!("/items/{}", w.movie);

    let before = w.send(get(&uri).token(&t)).await.json();
    let file = before["files"][0]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    assert!(before["files"][0].get("optimized").is_none(), "no copy yet");

    // A copy failed is not ready for the road.
    repo.put(version(file, w.movie, OptimizedState::Failed))
        .unwrap();
    let failed = w.send(get(&uri).token(&t)).await.json();
    assert!(failed["files"][0].get("optimized").is_none());

    repo.put(version(file, w.movie, OptimizedState::Ready))
        .unwrap();
    let ready = w.send(get(&uri).token(&t)).await.json();
    let o = &ready["files"][0]["optimized"];
    assert_eq!(o["levels"], serde_json::json!([1080, 720]));
    assert_eq!(o["readyAt"], 1_700_000_000_000i64);
}

/// The copy carries the file's own sound only: who picks another track gets the film itself.
#[tokio::test]
async fn another_sound_is_not_answered_with_the_copy() {
    let repo = Arc::new(Mem::default());
    let w = world_optimized(Arc::<Mem>::clone(&repo));
    let t = w.login("alice").await;
    let file = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap().files[0].id;
    let mut info = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    let sound = |idx: u32, language: &str| StreamRow {
        idx,
        kind: Some(StreamKind::Audio),
        codec: Some("aac".into()),
        language: Some(language.into()),
        is_default: idx == 1,
        ..StreamRow::default()
    };
    info.streams
        .retain(|s| s.kind != Some(StreamKind::Audio) && s.idx == 0);
    info.streams.extend([sound(1, "eng"), sound(2, "deu")]);
    FileRepo::set_probe(&w.repos, file, info).unwrap();
    repo.put(version(file, w.movie, OptimizedState::Ready))
        .unwrap();
    let copy = w.root.join("cache/optimized").join(file.to_string());
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("master.m3u8"), "#EXTM3U\n").unwrap();
    let versions = async |audio: Option<u32>| {
        let mut body = serde_json::json!({"itemId": w.movie.to_string(), "capabilities": {
            "containers": ["matroska", "mkv"], "videoCodecs": ["h264", "hevc"],
            "audioCodecs": ["aac"], "subtitles": ["vtt"], "maxHeight": 2160}});
        if let Some(a) = audio {
            body["audioIndex"] = a.into();
        }
        let ask = get("/playback/plan").method(Method::POST).token(&t);
        let v = w.send(ask.json(body)).await.json();
        assert_eq!(v["audioIndex"], audio.unwrap_or(1), "{v}");
        v["versions"].as_array().map_or(0, Vec::len)
    };
    assert_eq!(versions(None).await, 3);
    assert_eq!(versions(Some(1)).await, 3, "the file's own sound");
    assert_eq!(versions(Some(2)).await, 0);
}
