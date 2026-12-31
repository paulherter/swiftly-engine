//! XMLTV reader (channels and programmes). A DOCTYPE with entities of its own is refused, entities
//! other than the five XML ones and numeric references are dropped, nesting and counts are bounded; a
//! programme without a channel, a start, or with `stop <= start` is skipped and counted. One without
//! an end lasts until the next one of its channel.

use std::collections::HashMap;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::time::parse_xmltv_time;

pub const MAX_PROGRAMS: usize = 400_000;
pub const MAX_CHANNELS: usize = 20_000;
const MAX_TEXT: usize = 4_000;
const MAX_DEPTH: usize = 16;
/// A programme without an end: how long it lasts when nothing follows on its channel within `OPEN_MAX_MS`.
const OPEN_MS: i64 = 3_600_000;
const OPEN_MAX_MS: i64 = 12 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XmlChannel {
    pub id: String,
    pub names: Vec<String>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XmlProgram {
    pub channel: String,
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub subtitle: Option<String>,
    pub overview: Option<String>,
    pub categories: Vec<String>,
    pub icon: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub is_new: bool,
    pub is_repeat: bool,
}

#[derive(Debug, Default)]
pub struct Guide {
    pub channels: Vec<XmlChannel>,
    pub programs: Vec<XmlProgram>,
    pub skipped: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum XmlTvError {
    Doctype,
    Malformed,
    NotXmlTv,
}

fn decode_ref(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let n = name.strip_prefix('#')?;
            let code = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(code).filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        }
    }
}

/// Windows-1252: Latin-1 with quotes, dashes and the euro sign where Latin-1 has control characters.
fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9f => HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

/// Bytes to text: UTF-8, or Latin-1 / Windows-1252 when the declaration says so. A playlist declares
/// nothing: what is no UTF-8 in it is read as Windows-1252 too.
pub fn decode_bytes(bytes: &[u8]) -> String {
    if let Ok(t) = std::str::from_utf8(bytes) {
        return t.to_owned();
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).to_ascii_lowercase();
    let latin =
        head.contains("iso-8859-1") || head.contains("latin1") || head.contains("windows-1252");
    if latin {
        return bytes.iter().map(|&b| windows_1252(b)).collect();
    }
    let mut out = String::with_capacity(bytes.len());
    for part in bytes.utf8_chunks() {
        out.push_str(part.valid());
        out.extend(part.invalid().iter().map(|&b| windows_1252(b)));
    }
    out
}

fn attr(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        (a.key.as_ref() == name)
            .then(|| a.value.to_string())
            .map(|v| unescape(&v))
    })
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut rest = v;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find(';').filter(|j| *j <= 10) {
            Some(j) => {
                if let Some(c) = decode_ref(&tail[..j]) {
                    out.push(c);
                }
                rest = &tail[j + 1..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

fn clip(s: &str) -> String {
    s.trim().chars().take(MAX_TEXT).collect()
}

/// Some guides write a line break as the characters `\n` or `\r\n` and a quotation mark as `\"`. Any
/// other backslash stays as it is, and so does an escaped one (`\\n`).
pub fn written_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let (put, len) = if tail.starts_with(r"\r\n") {
            ("\n", 4)
        } else if tail.starts_with(r"\n") {
            ("\n", 2)
        } else if tail.starts_with(r#"\""#) {
            ("\"", 2)
        } else if tail.starts_with(r"\\") {
            (r"\\", 2)
        } else {
            (r"\", 1)
        };
        out.push_str(put);
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

/// Parses `<season>.<episode>.<part>` of `xmltv_ns` (zero based) into 1-based numbers.
fn episode_ns(s: &str) -> (Option<i32>, Option<i32>) {
    let mut it = s.split('.');
    let n = |p: Option<&str>| {
        p.and_then(|p| p.split('/').next())
            .and_then(|p| p.trim().parse::<i32>().ok())
            .filter(|v| (0..100_000).contains(v))
            .map(|v| v + 1)
    };
    (n(it.next()), n(it.next()))
}

pub fn parse_xmltv(bytes: &[u8]) -> Result<Guide, XmlTvError> {
    let text = decode_bytes(bytes);
    let mut reader = Reader::from_str(&text);
    reader.config_mut().trim_text(false);
    reader.config_mut().allow_dangling_amp = true;
    reader.config_mut().expand_empty_elements = true;
    let mut g = Guide::default();
    let mut path: Vec<String> = Vec::new();
    let mut txt = String::new();
    let mut chan: Option<XmlChannel> = None;
    let mut prog: Option<(XmlProgram, bool, bool)> = None; // (program, valid start, valid stop)
    let mut open: Vec<usize> = Vec::new(); // programmes without an end
    let mut ns_system: Option<String> = None;
    let mut root = false;
    let mut buf = Vec::new();
    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|_| XmlTvError::Malformed)?;
        match ev {
            // `<!DOCTYPE tv SYSTEM "xmltv.dtd">` is the usual header; nothing is ever loaded for it.
            // Only one that brings its own entities is refused.
            Event::DocType(d) if d.as_ref().contains('[') => return Err(XmlTvError::Doctype),
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_owned();
                if path.is_empty() {
                    if name != "tv" {
                        return Err(XmlTvError::NotXmlTv);
                    }
                    root = true;
                }
                if path.len() >= MAX_DEPTH {
                    return Err(XmlTvError::Malformed);
                }
                txt.clear();
                match (path.last().map(String::as_str), name.as_str()) {
                    (Some("tv"), "channel") if g.channels.len() < MAX_CHANNELS => {
                        chan = Some(XmlChannel {
                            id: attr(&e, "id").unwrap_or_default().trim().to_owned(),
                            ..XmlChannel::default()
                        });
                    }
                    (Some("tv"), "programme") => {
                        let start = attr(&e, "start").and_then(|s| parse_xmltv_time(&s));
                        let stop = attr(&e, "stop").and_then(|s| parse_xmltv_time(&s));
                        prog = Some((
                            XmlProgram {
                                channel: attr(&e, "channel").unwrap_or_default().trim().to_owned(),
                                start: start.unwrap_or(0),
                                end: stop.unwrap_or(0),
                                ..XmlProgram::default()
                            },
                            start.is_some(),
                            stop.is_some(),
                        ));
                    }
                    (Some("channel"), "icon") => {
                        if let Some(c) = chan.as_mut() {
                            c.icon = attr(&e, "src").filter(|s| !s.trim().is_empty());
                        }
                    }
                    (Some("programme"), "icon") => {
                        if let Some((p, _, _)) = prog.as_mut() {
                            p.icon = attr(&e, "src").filter(|s| !s.trim().is_empty());
                        }
                    }
                    (Some("programme"), "episode-num") => {
                        ns_system = attr(&e, "system");
                    }
                    (Some("programme"), "new") => {
                        if let Some((p, _, _)) = prog.as_mut() {
                            p.is_new = true;
                        }
                    }
                    (Some("programme"), "previously-shown") => {
                        if let Some((p, _, _)) = prog.as_mut() {
                            p.is_repeat = true;
                        }
                    }
                    _ => {}
                }
                path.push(name);
            }
            Event::End(_) => {
                let name = path.pop().unwrap_or_default();
                let parent = path.last().map(String::as_str);
                let t = clip(&txt);
                match (parent, name.as_str()) {
                    (Some("channel"), "display-name") => {
                        if let Some(c) = chan.as_mut()
                            && !t.is_empty()
                            && c.names.len() < 8
                        {
                            c.names.push(t);
                        }
                    }
                    (Some("programme"), "title") => {
                        if let Some((p, _, _)) = prog.as_mut()
                            && p.title.is_empty()
                        {
                            p.title = t;
                        }
                    }
                    (Some("programme"), "sub-title") => {
                        if let Some((p, _, _)) = prog.as_mut()
                            && p.subtitle.is_none()
                            && !t.is_empty()
                        {
                            p.subtitle = Some(t);
                        }
                    }
                    (Some("programme"), "desc") => {
                        let t = clip(&written_escapes(&t));
                        if let Some((p, _, _)) = prog.as_mut()
                            && p.overview.is_none()
                            && !t.is_empty()
                        {
                            p.overview = Some(t);
                        }
                    }
                    (Some("programme"), "category") => {
                        if let Some((p, _, _)) = prog.as_mut()
                            && !t.is_empty()
                            && p.categories.len() < 8
                        {
                            p.categories.push(t);
                        }
                    }
                    (Some("programme"), "episode-num") => {
                        if let Some((p, _, _)) = prog.as_mut()
                            && ns_system.as_deref() == Some("xmltv_ns")
                        {
                            (p.season, p.episode) = episode_ns(&t);
                        }
                        ns_system = None;
                    }
                    (Some("tv"), "channel") => {
                        if let Some(c) = chan.take()
                            && !c.id.is_empty()
                        {
                            g.channels.push(c);
                        }
                    }
                    (Some("tv"), "programme") => {
                        if let Some((p, ok_start, ok_stop)) = prog.take() {
                            if ok_start
                                && (!ok_stop || p.end > p.start)
                                && !p.channel.is_empty()
                                && g.programs.len() < MAX_PROGRAMS
                            {
                                if !ok_stop {
                                    open.push(g.programs.len());
                                }
                                g.programs.push(p);
                            } else {
                                g.skipped += 1;
                            }
                        }
                    }
                    _ => {}
                }
                txt.clear();
            }
            Event::Text(t) => {
                if txt.len() < MAX_TEXT {
                    txt.push_str(t.as_ref());
                }
            }
            Event::CData(t) => {
                if txt.len() < MAX_TEXT {
                    txt.push_str(t.as_ref());
                }
            }
            Event::GeneralRef(r) => {
                let name: &str = r.as_ref();
                if txt.len() >= MAX_TEXT {
                } else if let Some(c) = decode_ref(name) {
                    txt.push(c);
                } else if name.contains(char::is_whitespace) {
                    // "Tom & Jerry; ..." is text, not an entity.
                    txt.push('&');
                    txt.push_str(name);
                    txt.push(';');
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !root {
        return Err(XmlTvError::NotXmlTv);
    }
    // Cut off: the days behind the cut would be deleted.
    if !path.is_empty() {
        return Err(XmlTvError::Malformed);
    }
    close_open(&mut g.programs, &open);
    Ok(g)
}

/// The end of a programme is optional in XMLTV: it lasts until the next one of its channel starts.
fn close_open(programs: &mut [XmlProgram], open: &[usize]) {
    if open.is_empty() {
        return;
    }
    let mut starts: HashMap<&str, Vec<i64>> = HashMap::new();
    for p in programs.iter() {
        starts.entry(&p.channel).or_default().push(p.start);
    }
    for all in starts.values_mut() {
        all.sort_unstable();
    }
    let ends: Vec<i64> = open
        .iter()
        .map(|&i| {
            let p = &programs[i];
            let all = &starts[p.channel.as_str()];
            all.get(all.partition_point(|s| *s <= p.start))
                .copied()
                .filter(|next| next - p.start <= OPEN_MAX_MS)
                .unwrap_or(p.start + OPEN_MS)
        })
        .collect();
    for (&i, end) in open.iter().zip(ends) {
        programs[i].end = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_keep_umlauts_quotes_and_dashes() {
        let m3u = b"#EXTINF:-1,K\xf6ln \x96 S\xfcd\nhttp://tv/1\n";
        assert!(decode_bytes(m3u).contains("Köln – Süd"));
        let xml = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><tv>\x84Gr\xfc\xdfe\x93</tv>";
        assert!(decode_bytes(xml).contains("„Grüße“"));
        // One broken byte does not spoil the rest of a UTF-8 file.
        let mut mixed = "Größe, ".as_bytes().to_vec();
        mixed.push(0xe4);
        assert_eq!(decode_bytes(&mixed), "Größe, ä");
    }

    #[test]
    fn written_out_line_breaks_of_a_description_become_real_ones() {
        let desc = |d: &str| {
            let xml = format!(
                "<tv><programme start=\"20261201100000\" stop=\"20261201110000\" channel=\"a\"><title>t</title><desc>{d}</desc></programme></tv>"
            );
            let mut g = parse_xmltv(xml.as_bytes()).unwrap();
            g.programs.remove(0).overview
        };
        for (from, to) in [
            (r"Sport.\n\nIm Mittelpunkt", "Sport.\n\nIm Mittelpunkt"),
            (r"Opfer…\r\nDer Fall", "Opfer…\nDer Fall"),
            (r"Ende.\n", "Ende."),
            (r#"kann nicht \"Nein\" sagen"#, "kann nicht \"Nein\" sagen"),
            // What else has a backslash stays.
            (r"a\tb \r c\ \\n d\", r"a\tb \r c\ \\n d\"),
        ] {
            assert_eq!(desc(from).as_deref(), Some(to), "{from}");
            assert_eq!(written_escapes(to), to, "twice is the same");
        }
        assert_eq!(desc(r"\n"), None);
    }

    #[test]
    fn the_usual_header_of_a_guide_is_accepted() {
        for head in [
            r#"<!DOCTYPE tv SYSTEM "xmltv.dtd">"#,
            r#"<!DOCTYPE tv PUBLIC "-//XMLTV//DTD XMLTV//EN" "http://xmltv.org/xmltv.dtd">"#,
            "<!DOCTYPE tv>",
        ] {
            let xml = format!(
                "<?xml version=\"1.0\"?>\n{head}\n<tv><programme start=\"20261201100000\" stop=\"20261201110000\" channel=\"a\"><title>t</title></programme></tv>"
            );
            let g = parse_xmltv(xml.as_bytes()).unwrap();
            assert_eq!(g.programs.len(), 1, "{head}");
        }
    }

    #[test]
    fn a_lone_ampersand_does_not_cost_the_guide() {
        let one = |t: &str| {
            let xml = format!(
                "<tv><programme start=\"20261201100000\" stop=\"20261201110000\" channel=\"a\"><title>{t}</title></programme></tv>"
            );
            parse_xmltv(xml.as_bytes())
                .unwrap()
                .programs
                .remove(0)
                .title
        };
        assert_eq!(one("Tom & Jerry"), "Tom & Jerry");
        assert_eq!(one("Tom & Jerry &amp; Co"), "Tom & Jerry & Co");
        assert_eq!(one("Tom & Jerry; neue Folgen"), "Tom & Jerry; neue Folgen");
        assert_eq!(one("R&B"), "R&B");
        assert_eq!(one("a&bogus;b"), "ab");
    }

    #[test]
    fn a_programme_without_an_end_lasts_until_the_next_one() {
        let row = |ch: &str, at: &str, rest: &str| {
            format!(
                "<programme start=\"202612{at}00\" {rest} channel=\"{ch}\"><title>{at}</title></programme>"
            )
        };
        let xml = format!(
            "<tv>{}{}{}{}{}</tv>",
            // Out of order, and another channel in between.
            row("a", "011200", ""),
            row("a", "011000", ""),
            row("b", "011030", ""),
            row("a", "011030", "stop=\"20261201113000\""),
            row("b", "051000", "stop=\"soon\""),
        );
        let g = parse_xmltv(xml.as_bytes()).unwrap();
        assert_eq!((g.programs.len(), g.skipped), (5, 0));
        let minutes: Vec<_> = g
            .programs
            .iter()
            .map(|p| (p.title.as_str(), (p.end - p.start) / 60_000))
            .collect();
        assert_eq!(
            minutes,
            [
                ("011200", 60),
                ("011000", 30),
                // Nothing for days after it: not one programme over all of them.
                ("011030", 60),
                ("011030", 60),
                ("051000", 60),
            ]
        );
    }

    #[test]
    fn a_guide_that_is_cut_off_is_refused() {
        let whole = "<tv><programme start=\"20261201100000\" stop=\"20261201110000\" channel=\"a\"><title>t</title></programme></tv>";
        assert_eq!(parse_xmltv(whole.as_bytes()).unwrap().programs.len(), 1);
        let cut = whole.strip_suffix("</tv>").unwrap();
        assert_eq!(
            parse_xmltv(cut.as_bytes()).unwrap_err(),
            XmlTvError::Malformed
        );
    }
}
