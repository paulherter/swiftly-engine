//! How large a converted picture is at a bit rate. A 4K picture in 4 Mbit/s looks worse than a smaller
//! one in the same 4 Mbit/s, and costs the graphics chip four times the work.

/// The box a picture of H.264 at this bit rate fits in (`None`: as large as it is).
fn target(bps: u32) -> Option<(u32, u32)> {
    match bps {
        // 25 Mbit/s and up carries 4K. The limits people pick are 40, 20, 8 and 4, less the sound.
        24_000_000.. => None,
        5_000_000.. => Some((1920, 1080)),
        1_800_000.. => Some((1280, 720)),
        _ => Some((854, 480)),
    }
}

/// The height the encoder scales a `width` x `height` picture to at `bps`, or `None` when it stays as
/// it is. Wide films are measured by their width: 3840 x 1600 is 4K too. `most` is the app's own limit.
pub fn height_for(
    bps: u32,
    width: Option<u32>,
    height: Option<u32>,
    most: Option<u32>,
) -> Option<u32> {
    let h = height.filter(|h| *h > 0)?;
    let w = width.filter(|w| *w > 0).unwrap_or(h * 16 / 9);
    let mut out = h;
    if let Some((bw, bh)) = target(bps) {
        // An upright picture turns the box.
        let (bw, bh) = if h > w { (bh, bw) } else { (bw, bh) };
        let by_width = (u64::from(h) * u64::from(bw) / u64::from(w)) as u32;
        // A little over is no reason to scale: 1920 x 1088 stays.
        if w > bw + bw / 20 || h > bh + bh / 20 {
            out = out.min(by_width).min(bh);
        }
    }
    if let Some(m) = most.filter(|m| *m > 0) {
        out = out.min(m);
    }
    (out < h).then_some((out & !1).max(2))
}

#[cfg(test)]
mod tests {
    use super::height_for;

    #[test]
    fn the_picture_follows_the_bit_rate() {
        let of = |bps, w, h| height_for(bps, Some(w), Some(h), None);
        assert_eq!(of(39_000_000, 3840, 2160), None);
        assert_eq!(of(19_700_000, 3840, 2160), Some(1080));
        assert_eq!(of(7_744_000, 3840, 2160), Some(1080));
        assert_eq!(of(7_744_000, 3840, 1600), Some(800));
        assert_eq!(of(7_744_000, 1920, 1080), None);
        assert_eq!(of(7_744_000, 1920, 1088), None);
        assert_eq!(of(3_744_000, 1920, 1080), Some(720));
        assert_eq!(of(3_744_000, 1920, 800), Some(532));
        assert_eq!(of(3_744_000, 1280, 720), None);
        assert_eq!(of(1_300_000, 1920, 1080), Some(480));
        assert_eq!(of(3_744_000, 720, 576), None);
        assert_eq!(of(3_744_000, 1080, 1920), Some(1280));
    }

    #[test]
    fn the_limit_of_the_app_and_unknown_sizes() {
        assert_eq!(
            height_for(7_744_000, Some(3840), Some(2160), Some(720)),
            Some(720)
        );
        assert_eq!(
            height_for(39_000_000, Some(1920), Some(1080), Some(2160)),
            None
        );
        assert_eq!(height_for(4_000_000, None, Some(2160), None), Some(720));
        assert_eq!(height_for(4_000_000, None, None, None), None);
    }
}
