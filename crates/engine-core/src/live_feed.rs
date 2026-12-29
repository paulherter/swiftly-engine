//! Who watches a channel as the station sends it, and who gets it as HLS from the engine
//! (`engine_livetv::hub`): decided per player from what it says it plays and what the channel sends,
//! with the same rules as a film (`transcode::decide`).

use engine_domain::{EngineError, Result};
use engine_livetv::feed::{Upstream, is_hls};
use engine_livetv::hub::{FeedHub, Mode, Slot, Way};
use engine_livetv::tsinfo::Codecs;

use crate::livetv::LiveSource;
use crate::transcode::{ClientProfile, Facts, PlayMethod, Vid, decide};
use crate::{Core, Session};

/// The picture would have to be converted and the administrator did not allow that.
pub const LIVE_FORMAT_CODE: &str = "live_format_unsupported";
pub const LIVE_FORMAT_TEXT: &str = "Läuft in Swiftly Player";

/// Every codec a broadcaster may send: a player that takes them all needs no look at the channel.
const BROADCAST_VIDEO: [&str; 3] = ["h264", "hevc", "mpeg2video"];
const BROADCAST_AUDIO: [&str; 5] = ["aac", "aac_latm", "ac3", "eac3", "mp2"];

/// What the person and the server allow (read before the asynchronous part).
#[derive(Debug, Clone, Copy)]
pub struct LiveRules {
    /// The person may have sound converted.
    pub convert: bool,
    /// The administrator allows converting pictures.
    pub picture: bool,
}

/// How this viewer watches.
#[derive(Debug, Clone, Default)]
pub struct LiveWatch {
    /// What the channel sends; `None` when nobody had to look.
    pub codecs: Option<Codecs>,
    pub feed: Option<Mode>,
}

fn facts(hls: bool, video: Option<&str>, audio: Option<&str>) -> Facts {
    Facts {
        containers: if hls {
            ["hls", "m3u8"]
        } else {
            ["ts", "mpegts"]
        }
        .map(str::to_owned)
        .to_vec(),
        // Radio has no picture that could be the wrong one.
        video: Some(video.unwrap_or("h264").to_owned()),
        audio: audio.map(str::to_owned),
        ..Facts::default()
    }
}

fn takes_everything(p: &ClientProfile, hls: bool, r: LiveRules) -> bool {
    BROADCAST_VIDEO.iter().all(|v| {
        BROADCAST_AUDIO.iter().all(|a| {
            decide(&facts(hls, Some(v), Some(a)), p, r.convert)
                .is_some_and(|d| d.method == PlayMethod::DirectPlay)
        })
    })
}

/// `open`: the engine holds a connection to the channel already.
fn choose(c: &Codecs, open: bool, hls: bool, p: &ClientProfile, r: LiveRules) -> Result<Way> {
    let video = c.video.as_ref().map(|v| v.codec);
    let audio = c.main_audio().map(|a| a.codec);
    let copies = matches!(video, None | Some("h264" | "hevc"));
    // Nothing the engine can do for this player: the station's stream, as ever.
    let Some(d) = decide(&facts(hls, video, audio), p, r.convert) else {
        return Ok(Way::AsItIs);
    };
    match d.method {
        // A single transport stream may allow one connection only, so the open one is used.
        PlayMethod::DirectPlay if open && !hls && copies && p.takes_hls() => {
            Ok(Way::Feed(Mode::Copy))
        }
        PlayMethod::DirectPlay => Ok(Way::AsItIs),
        // The station's own playlist with codecs the player takes.
        PlayMethod::DirectStream if hls => Ok(Way::AsItIs),
        _ if d.video == Vid::Copy && copies => Ok(Way::Feed(Mode::Copy)),
        _ if r.picture => Ok(Way::Feed(Mode::Convert)),
        _ => Err(EngineError::Refused {
            code: LIVE_FORMAT_CODE,
            message: LIVE_FORMAT_TEXT.into(),
            retry_after: None,
        }),
    }
}

impl Core {
    pub fn live_rules(&self, s: &Session) -> LiveRules {
        LiveRules {
            convert: self.audio_conversion_allowed(s),
            picture: self.transcoding_enabled(),
        }
    }

    pub fn live_feeds(&self) -> Option<&FeedHub> {
        self.inner.live_feeds.as_ref()
    }

    /// Decides how the player with `profile` watches the open `stream` and starts the feed when it
    /// needs one. A player that says nothing about itself, and every server without ffmpeg, keeps
    /// the station's own stream; then nothing is opened here.
    pub async fn live_watch(
        &self,
        s: &Session,
        stream: &str,
        src: &LiveSource,
        profile: &ClientProfile,
        rules: LiveRules,
    ) -> Result<LiveWatch> {
        let hls = is_hls(&src.channel.url);
        let Some(hub) = self
            .live_feeds()
            .filter(|_| !profile.is_silent() && !takes_everything(profile, hls, rules))
        else {
            return Ok(LiveWatch::default());
        };
        self.leave_other_channels(s, stream);
        let (codecs, feed) = hub
            .open(
                src.channel.id,
                Upstream::new(&src.channel, &src.tuner),
                stream,
                |c, open| choose(c, open, hls, profile, rules),
                || self.picture_slot(&s.user.id.to_string()),
            )
            .await?;
        if feed.is_some() {
            let kept = self
                .inner
                .live_streams
                .lock()
                .ok()
                .and_then(|mut m| m.get_mut(stream).map(|o| o.feed = feed));
            // Closed meanwhile (a quick zap): the feed goes too.
            if kept.is_none() {
                hub.leave(stream);
            }
        }
        Ok(LiveWatch { codecs, feed })
    }

    /// A device watches one channel at a time: the feed of its former one ends now, not after half
    /// a minute, because a provider may allow a single connection.
    fn leave_other_channels(&self, s: &Session, stream: &str) {
        let device = s.device.device_id.as_str();
        let Some(hub) = self.live_feeds().filter(|_| !device.is_empty()) else {
            return;
        };
        let mut old = Vec::new();
        if let Ok(mut map) = self.inner.live_streams.lock() {
            map.retain(|id, o| {
                let mine =
                    o.feed.is_some() && o.user == s.user.id && o.device == device && id != stream;
                if mine {
                    old.push(id.clone());
                }
                !mine
            });
        }
        for id in old {
            hub.leave(&id);
        }
    }

    fn picture_slot(&self, user: &str) -> Result<Slot> {
        self.inner
            .transcoder
            .as_ref()
            .ok_or(EngineError::NotFound)?
            .reserve_live_picture(user)
    }

    /// The feed's playlist for an open stream; `address` makes the address of one of its files.
    pub async fn live_playlist(
        &self,
        stream: &str,
        src: &LiveSource,
        address: impl Fn(&str) -> String,
    ) -> Result<String> {
        let (hub, (mode, user)) = self
            .live_feeds()
            .zip(src.feed)
            .ok_or(EngineError::NotFound)?;
        hub.playlist(
            src.channel.id,
            mode,
            Upstream::new(&src.channel, &src.tuner),
            stream,
            || self.picture_slot(&user.to_string()),
            address,
        )
        .await
    }

    /// A segment of the feed an open stream plays.
    pub fn live_file(&self, src: &LiveSource, name: &str) -> Option<std::path::PathBuf> {
        let (hub, (mode, _)) = self.live_feeds().zip(src.feed)?;
        hub.file(src.channel.id, mode, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_livetv::tsinfo::Track;
    use serde_json::json;

    fn sends(video: Option<&'static str>, audio: &'static str) -> Codecs {
        let track = |codec| Track {
            pid: 1,
            codec,
            language: None,
            special: false,
        };
        Codecs {
            video: video.map(track),
            audio: vec![track(audio)],
        }
    }

    fn browser() -> ClientProfile {
        let v = |x: &str| vec![x.to_owned()];
        ClientProfile::plain(v("hls"), v("h264"), v("aac"))
    }

    const OFF: LiveRules = LiveRules {
        convert: true,
        picture: false,
    };

    fn way(c: &Codecs, open: bool, hls: bool, p: &ClientProfile, r: LiveRules) -> String {
        match choose(c, open, hls, p, r) {
            Ok(Way::AsItIs) => "as it is".into(),
            Ok(Way::Feed(m)) => format!("{m:?}"),
            Err(EngineError::Refused { code, message, .. }) => format!("{code}: {message}"),
            Err(e) => format!("{e:?}"),
        }
    }

    #[test]
    fn a_browser_gets_what_it_can_play() {
        let p = browser();
        for (video, audio, hls, want) in [
            (Some("h264"), "aac", true, "as it is"),
            (Some("h264"), "ac3", true, "Copy"),
            (Some("h264"), "aac", false, "Copy"),
            (Some("h264"), "mp2", false, "Copy"),
            (None, "mp2", false, "Copy"),
            (
                Some("mpeg2video"),
                "mp2",
                false,
                "live_format_unsupported: Läuft in Swiftly Player",
            ),
            (
                Some("hevc"),
                "aac",
                false,
                "live_format_unsupported: Läuft in Swiftly Player",
            ),
        ] {
            let c = sends(video, audio);
            assert_eq!(way(&c, false, hls, &p, OFF), want, "{video:?} {audio}");
        }
        let on = LiveRules {
            picture: true,
            ..OFF
        };
        let c = sends(Some("mpeg2video"), "mp2");
        assert_eq!(way(&c, false, false, &p, on), "Convert");
        // No right to convert: as before, never an error.
        let no = LiveRules {
            convert: false,
            ..OFF
        };
        let c = sends(Some("h264"), "ac3");
        assert_eq!(way(&c, false, true, &p, no), "as it is");
    }

    #[test]
    fn a_jellyfin_app_that_plays_the_stream_keeps_it() {
        let all = ClientProfile::new(&json!({"DirectPlayProfiles": [{"Type": "Video"}]}));
        assert!(takes_everything(&all, false, OFF) && takes_everything(&all, true, OFF));
        let ts = ClientProfile::new(&json!({
            "DirectPlayProfiles": [{"Type": "Video", "Container": "ts,mpegts", "VideoCodec": "h264", "AudioCodec": "aac,ac3"}],
            "TranscodingProfiles": [{"Type": "Video", "Protocol": "hls", "Container": "ts", "VideoCodec": "h264", "AudioCodec": "aac"}],
        }));
        assert!(!takes_everything(&ts, false, OFF));
        let c = sends(Some("h264"), "ac3");
        assert_eq!(way(&c, false, false, &ts, OFF), "as it is");
        // The look at an unknown channel opened its one connection: that one is used.
        assert_eq!(way(&c, true, false, &ts, OFF), "Copy");
        let c = sends(Some("h264"), "mp2");
        assert_eq!(way(&c, false, false, &ts, OFF), "Copy");
    }
}
