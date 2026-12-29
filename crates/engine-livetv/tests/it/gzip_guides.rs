//! LIVE-2: an XMLTV guide may come gzipped, detected by the magic bytes and not by the name.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;

use engine_livetv::refresh::gunzip_if_needed;
use engine_livetv::xmltv::parse_xmltv;

const XML: &str = "<?xml version=\"1.0\"?><tv><channel id=\"a.de\"><display-name>A</display-name>\
<icon src=\"http://l/a.png\"/></channel></tv>";

fn gz(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

#[test]
fn gzip_guide_parses_like_the_plain_one() {
    let plain = parse_xmltv(&gunzip_if_needed(XML.as_bytes().to_vec(), 10_000).unwrap()).unwrap();
    let packed = parse_xmltv(&gunzip_if_needed(gz(XML.as_bytes()), 10_000).unwrap()).unwrap();
    assert_eq!(plain.channels, packed.channels);
    assert_eq!(packed.channels[0].icon.as_deref(), Some("http://l/a.png"));
}

#[test]
fn concatenated_gzip_members_are_read_whole() {
    let mut two = gz(b"<tv>");
    two.extend(gz(b"</tv>"));
    assert_eq!(gunzip_if_needed(two, 100).unwrap(), b"<tv></tv>");
}

#[test]
fn a_small_bomb_is_stopped_at_the_cap() {
    let bomb = gz(&vec![0u8; 5_000_000]);
    assert!(bomb.len() < 10_000);
    assert!(gunzip_if_needed(bomb, 1_000_000).is_err());
}

#[test]
fn a_file_that_only_looks_gzip_is_refused_and_one_that_is_xml_passes_whatever_it_is_called() {
    assert!(gunzip_if_needed(vec![0x1f, 0x8b, 0x00, 0x01], 100).is_err());
    assert_eq!(gunzip_if_needed(b"<tv/>".to_vec(), 100).unwrap(), b"<tv/>");
}
