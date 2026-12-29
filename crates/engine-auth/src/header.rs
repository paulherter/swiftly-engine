//! The `MediaBrowser` auth header and its legacy spellings (ARCHITECTURE.md 2.7, 2.8).
//!
//! Accepted: `Authorization: MediaBrowser Client="..", Device="..", DeviceId="..", Version="..",
//! Token=".."`, the same value in `X-Emby-Authorization`, the bare `X-Emby-Token` /
//! `X-MediaBrowser-Token` headers and the `api_key` / `ApiKey` query key (case-insensitive).

use swiftly_proto::auth::RedactedString;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientAuth {
    pub client: String,
    pub device: String,
    pub device_id: String,
    pub version: String,
    pub token: Option<RedactedString>,
}

/// Parses `MediaBrowser k="v", k2="v2"` (also unquoted values; the scheme may also be `Emby`).
/// Returns `None` when the value does not look like it.
pub fn parse_media_browser(value: &str) -> Option<ClientAuth> {
    let value = value.trim();
    let (scheme, rest) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("MediaBrowser") && !scheme.eq_ignore_ascii_case("Emby") {
        return None;
    }
    let mut out = ClientAuth::default();
    for (key, val) in pairs(rest) {
        match key.to_ascii_lowercase().as_str() {
            "client" => out.client = val,
            "device" => out.device = val,
            "deviceid" => out.device_id = val,
            "version" => out.version = val,
            "token" if !val.is_empty() => out.token = Some(RedactedString::new(val)),
            _ => {}
        }
    }
    Some(out)
}

fn pairs(rest: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == b',' || b[i].is_ascii_whitespace()) {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        let key = rest[ks..i].trim().to_owned();
        i += 1;
        let mut val = String::new();
        if i < b.len() && b[i] == b'"' {
            i += 1;
            let vs = i;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            val.push_str(&rest[vs..i.min(b.len())]);
            i += 1;
        } else {
            let vs = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            val.push_str(rest[vs..i].trim());
        }
        out.push((key, percent_decode(&val)));
    }
    out
}

/// Clients percent-encode header values (`Device="My%20Phone"`).
fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_owned();
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Combines every source. Precedence for the token: `Authorization`, `X-Emby-Authorization`,
/// `X-Emby-Token` / `X-MediaBrowser-Token`, then the `api_key` / `ApiKey` query value.
pub fn parse_client_auth(
    authorization: Option<&str>,
    x_emby_authorization: Option<&str>,
    x_emby_token: Option<&str>,
    query_api_key: Option<&str>,
) -> ClientAuth {
    let mut out = authorization
        .and_then(parse_media_browser)
        .or_else(|| x_emby_authorization.and_then(parse_media_browser))
        .unwrap_or_default();
    if out.token.is_none() {
        // The legacy header may carry the token even when `Authorization` has only the client.
        if let Some(t) = x_emby_authorization
            .and_then(parse_media_browser)
            .and_then(|a| a.token)
        {
            out.token = Some(t);
        }
    }
    if out.token.is_none() {
        out.token = x_emby_token
            .filter(|t| !t.is_empty())
            .map(RedactedString::new);
    }
    if out.token.is_none() {
        out.token = query_api_key
            .filter(|t| !t.is_empty())
            .map(RedactedString::new);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(a: &ClientAuth) -> Option<&str> {
        a.token.as_ref().map(|t| t.expose())
    }

    #[test]
    fn table() {
        let full = r#"MediaBrowser Client="Swiftly", Device="My%20Phone", DeviceId="abc-1", Version="1.2.3", Token="T0K""#;
        // (authorization, x-emby-authorization, x-emby-token, api_key, expected token, client)
        type Row<'a> = (
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            &'a str,
        );
        let rows: Vec<Row> = vec![
            (Some(full), None, None, None, Some("T0K"), "Swiftly"),
            (None, Some(full), None, None, Some("T0K"), "Swiftly"),
            (None, None, Some("HDR"), None, Some("HDR"), ""),
            (None, None, None, Some("QRY"), Some("QRY"), ""),
            (
                Some(r#"MediaBrowser Client="A", Device="d", DeviceId="i", Version="1""#),
                None,
                None,
                Some("QRY"),
                Some("QRY"),
                "A",
            ),
            (
                Some(r#"mediabrowser client="a", token="x""#),
                None,
                None,
                None,
                Some("x"),
                "a",
            ),
            (
                Some(r#"Emby Client="E", Token="z""#),
                None,
                None,
                None,
                Some("z"),
                "E",
            ),
            (
                Some(r#"MediaBrowser Client=Plain, Token=raw"#),
                None,
                None,
                None,
                Some("raw"),
                "Plain",
            ),
            (Some("Bearer abc"), None, Some("T"), None, Some("T"), ""),
            (
                Some(full),
                None,
                Some("OTHER"),
                Some("Q"),
                Some("T0K"),
                "Swiftly",
            ),
            (None, None, None, None, None, ""),
            (Some(r#"MediaBrowser Token="""#), None, None, None, None, ""),
        ];
        for (i, (a, x, t, q, want, client)) in rows.into_iter().enumerate() {
            let got = parse_client_auth(a, x, t, q);
            assert_eq!(tok(&got), want, "row {i}");
            assert_eq!(got.client, client, "row {i}");
        }
        let got = parse_client_auth(Some(full), None, None, None);
        assert_eq!(got.device, "My Phone");
        assert_eq!(got.device_id, "abc-1");
        assert_eq!(got.version, "1.2.3");
    }

    #[test]
    fn debug_never_prints_the_token() {
        let a = parse_media_browser(r#"MediaBrowser Token="SECRETVALUE""#).unwrap_or_default();
        assert!(!format!("{a:?}").contains("SECRETVALUE"));
    }
}
