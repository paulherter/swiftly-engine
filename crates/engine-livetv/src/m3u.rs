//! M3U playlist parser. Tolerant: BOM, CR/LF, attributes with or without quotes, commas inside
//! quoted values, `#EXTGRP`, entries without `#EXTINF`. Never panics, never allocates without a bound.

/// Most entries read from one playlist.
pub const MAX_ENTRIES: usize = 20_000;
const MAX_FIELD: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct M3uEntry {
    pub name: String,
    pub url: String,
    pub tvg_id: Option<String>,
    pub number: Option<String>,
    pub logo: Option<String>,
    pub group: Option<String>,
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_FIELD).collect()
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| clip(t))
}

/// Splits `-1 tvg-id="a,b" name=x,Display Name` into the attribute pairs and the display name.
fn split_extinf(rest: &str) -> (Vec<(String, String)>, String) {
    let mut attrs = Vec::new();
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0;
    // The duration comes first and has no `=`.
    while i < chars.len() && !chars[i].is_whitespace() && chars[i] != ',' {
        i += 1;
    }
    loop {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            return (attrs, String::new());
        }
        if chars[i] == ',' {
            let name: String = chars[i + 1..].iter().collect();
            return (attrs, name.trim().to_owned());
        }
        let ks = i;
        while i < chars.len() && chars[i] != '=' && chars[i] != ',' && !chars[i].is_whitespace() {
            i += 1;
        }
        let key: String = chars[ks..i].iter().collect::<String>().to_ascii_lowercase();
        if i < chars.len() && chars[i] == '=' {
            i += 1;
            let mut val = String::new();
            if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                let q = chars[i];
                i += 1;
                while i < chars.len() && chars[i] != q {
                    val.push(chars[i]);
                    i += 1;
                }
                i += 1;
            } else {
                while i < chars.len() && !chars[i].is_whitespace() && chars[i] != ',' {
                    val.push(chars[i]);
                    i += 1;
                }
            }
            attrs.push((key, val));
        } else if i == ks {
            // A stray character that is neither key nor comma: skip it.
            i += 1;
        }
    }
}

pub fn parse_m3u(text: &str) -> Vec<M3uEntry> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut pending: Option<M3uEntry> = None;
    let mut group = None::<String>;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            let upper = rest.get(..6).map(str::to_ascii_uppercase);
            if upper.as_deref() == Some("EXTINF") {
                let body = rest[6..].trim_start_matches(':');
                let (attrs, name) = split_extinf(body);
                let get = |k: &str| {
                    attrs
                        .iter()
                        .find(|(a, _)| a == k)
                        .and_then(|(_, v)| non_empty(v))
                };
                let e = M3uEntry {
                    tvg_id: get("tvg-id"),
                    number: get("tvg-chno").or_else(|| get("channel-number")),
                    logo: get("tvg-logo").or_else(|| get("logo")),
                    group: get("group-title").or_else(|| group.clone()),
                    name: non_empty(&name)
                        .or_else(|| get("tvg-name"))
                        .unwrap_or_default(),
                    url: String::new(),
                };
                pending = Some(e);
            } else if rest
                .get(..7)
                .is_some_and(|h| h.eq_ignore_ascii_case("EXTGRP:"))
            {
                group = non_empty(&rest[7..]);
            }
            continue;
        }
        if out.len() >= MAX_ENTRIES {
            break;
        }
        let mut e = pending.take().unwrap_or_default();
        e.url = clip(line);
        if e.name.is_empty() {
            e.name = e.url.clone();
        }
        out.push(e);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_attributes_and_names_with_commas() {
        let t = "\u{feff}#EXTM3U\r\n#EXTINF:-1 tvg-id=\"das.erste\" tvg-chno=\"1\" tvg-logo=\"http://x/l.png\" group-title=\"Vollprogramm, DE\",Das Erste HD\r\nhttp://tv/1.ts\r\n";
        let v = parse_m3u(t);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].name, "Das Erste HD");
        assert_eq!(v[0].tvg_id.as_deref(), Some("das.erste"));
        assert_eq!(v[0].group.as_deref(), Some("Vollprogramm, DE"));
        assert_eq!(v[0].number.as_deref(), Some("1"));
        assert_eq!(v[0].url, "http://tv/1.ts");
    }

    #[test]
    fn umlauts_unquoted_values_and_bare_urls() {
        let t = "#EXTINF:-1 tvg-id=zdf.neo,ZDFneo Östereich Süd\nhttp://tv/2\nhttp://tv/bare\n#EXTGRP:Kinder\n#EXTINF:0,Käpt'n\nhttp://tv/3\n";
        let v = parse_m3u(t);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].name, "ZDFneo Östereich Süd");
        assert_eq!(v[0].tvg_id.as_deref(), Some("zdf.neo"));
        assert_eq!(v[1].name, "http://tv/bare");
        assert_eq!(v[2].group.as_deref(), Some("Kinder"));
    }
}
