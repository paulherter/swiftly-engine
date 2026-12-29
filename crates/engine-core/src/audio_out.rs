//! What sound a conversion makes: how many channels and how many bits. One place for films, songs and
//! addresses an app builds itself, with the numbers of Jellyfin 10.11 (`EncodingHelper`,
//! `StreamBuilder`): the app's limits first, never more channels than the file has, and a bitrate
//! that fits the channels.

/// Stereo, for a request that says nothing about channels: every player has it.
pub const UNSAID_CHANNELS: u8 = 2;
const PER_CHANNEL: u32 = 128_000;
const MOST: u32 = 640_000;

/// The smallest of the limits that are there.
pub fn tightest<T: Ord>(limits: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    limits.into_iter().flatten().min()
}

/// The channels of the converted sound. `limit`: what the client takes at most (`None`: any number).
/// Only layouts AAC players know come out: mono, stereo, 5.1 and 7.1.
pub fn channels(source: Option<i64>, limit: Option<u8>) -> u8 {
    let limit = limit.unwrap_or(8).clamp(1, 8);
    let source = source
        .and_then(|c| u8::try_from(c).ok())
        .filter(|c| *c > 0)
        .unwrap_or(UNSAID_CHANNELS);
    match source.min(limit) {
        n @ (1 | 2 | 6 | 8) => n,
        // 5.0 and 6.1 get the channel they lack, when the client has room for it.
        5 if limit >= 6 => 6,
        7 if limit >= 8 => 8,
        7 => 6,
        _ => 2,
    }
}

/// What `channels` channels of AAC need to sound like the original.
pub fn full_bitrate(channels: u8) -> u32 {
    (u32::from(channels.max(1)) * PER_CHANNEL).min(MOST)
}

/// The bitrate of the converted sound: the number asked for, else what the channels need. A request
/// that only limits the picture (`video`) keeps the sound small beside it.
pub fn bitrate(channels: u8, asked: Option<u32>, video: Option<u32>) -> u32 {
    let full = full_bitrate(channels);
    match (asked, video) {
        (Some(a), _) => a.clamp(32_000, full),
        (None, Some(v)) => full.min((v / 8).max(PER_CHANNEL)),
        (None, None) => full,
    }
}

/// The share of a total limit that the sound may take (`GetMaxAudioBitrateForTotalBitrate`).
pub fn share_of(total: i64) -> u32 {
    [
        (640_000, 128_000),
        (2_000_000, 384_000),
        (3_000_000, 448_000),
    ]
    .into_iter()
    .find(|(limit, _)| total <= *limit)
    .map_or(MOST, |(_, share)| share)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_follow_the_file_and_the_limit() {
        for (source, limit, want) in [
            (Some(6), None, 6),
            (Some(6), Some(2), 2),
            (Some(8), Some(6), 6),
            (Some(8), None, 8),
            (Some(2), Some(6), 2),
            (Some(1), Some(2), 1),
            (Some(6), Some(1), 1),
            // Layouts players do not know.
            (Some(3), Some(6), 2),
            (Some(4), None, 2),
            (Some(5), Some(6), 6),
            (Some(5), Some(5), 2),
            (Some(7), Some(8), 8),
            (Some(7), Some(7), 6),
            (Some(8), Some(7), 6),
            // Nothing known about the file.
            (None, None, 2),
            (Some(0), Some(6), 2),
        ] {
            assert_eq!(channels(source, limit), want, "{source:?} {limit:?}");
        }
    }

    #[test]
    fn the_bitrate_fits_the_channels_and_the_request() {
        assert_eq!(bitrate(1, None, None), 128_000);
        assert_eq!(bitrate(2, None, None), 256_000);
        assert_eq!(bitrate(6, None, None), 640_000);
        assert_eq!(bitrate(2, Some(96_000), None), 96_000);
        assert_eq!(bitrate(2, Some(384_000), None), 256_000);
        assert_eq!(bitrate(2, Some(1), None), 32_000);
        // Beside a small picture the sound is small.
        assert_eq!(bitrate(2, None, Some(1_000_000)), 128_000);
        assert_eq!(bitrate(2, None, Some(8_000_000)), 256_000);
        assert_eq!(bitrate(6, Some(384_000), Some(1_000_000)), 384_000);
    }
}
