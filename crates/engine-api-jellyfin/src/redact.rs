//! Secrets never in logs (SECURITY.md 2.18): query values are logged only for keys on a short
//! allowlist of harmless names; every other value shows as `***` (also encoded spellings like
//! `api%5Fkey`).

/// Keys whose values are safe to log (lower case).
const SAFE_KEYS: [&str; 22] = [
    "static",
    "mediasourceid",
    "playsessionid",
    "parentid",
    "includeitemtypes",
    "recursive",
    "sortby",
    "sortorder",
    "limit",
    "startindex",
    "fields",
    "userid",
    "seasonid",
    "seriesid",
    "isplayed",
    "filters",
    "enabletotalrecordcount",
    "tag",
    "maxheight",
    "maxwidth",
    "quality",
    "isfavorite",
];

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Masks a secret that is part of the path (an API key, an invite link, a hook address) for the log.
pub fn redact_path(path: &str) -> String {
    // `/hooks/{secret}` and `/hooks/{app}/{secret}`: a mistyped app must not show the secret either.
    const HOOKS: &str = "/v1/hooks/";
    // The segment after these is a secret of its own: an API key, an invite link.
    const BEFORE: [&str; 2] = ["/auth/keys/", "/invites/"];
    let lower = path.to_ascii_lowercase();
    if let Some(at) = lower.find(HOOKS).filter(|_| !lower.contains("/admin/")) {
        return format!("{}***", &path[..at + HOOKS.len()]);
    }
    let Some(from) = BEFORE
        .iter()
        .find_map(|p| lower.find(p).map(|at| at + p.len()))
        .filter(|from| *from < path.len())
    else {
        return path.to_owned();
    };
    // A doubled slash does not carry the secret past the mask.
    let from = from + path[from..].len() - path[from..].trim_start_matches('/').len();
    let rest = path[from..].find('/').map_or("", |i| &path[from + i..]);
    format!("{}***{rest}", &path[..from])
}

/// Keeps values of allowlisted keys, masks the rest.
pub fn redact_query(query: &str) -> String {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) if SAFE_KEYS.contains(&decode(k).to_ascii_lowercase().as_str()) => {
                format!("{k}={v}")
            }
            Some((k, _)) => format!("{k}=***"),
            None => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_keys_in_the_path_are_masked() {
        assert_eq!(redact_path("/auth/keys/abcdef0123"), "/auth/keys/***");
        assert_eq!(redact_path("/Auth/Keys/abcdef0123"), "/Auth/Keys/***");
        assert_eq!(redact_path("/items/1"), "/items/1");
    }

    #[test]
    fn the_secret_of_an_invite_link_is_masked() {
        assert_eq!(
            redact_path("/swiftly/v1/invites/abcdef0123"),
            "/swiftly/v1/invites/***"
        );
        assert_eq!(
            redact_path("/Swiftly/V1/Invites/abcdef0123/claim"),
            "/Swiftly/V1/Invites/***/claim"
        );
        // Under a prefix the server knows for other routes only, and with a doubled slash.
        assert_eq!(
            redact_path("/jellyfin/swiftly/v1/invites/abcdef0123/claim"),
            "/jellyfin/swiftly/v1/invites/***/claim"
        );
        assert_eq!(
            redact_path("/swiftly/v1/invites//abcdef0123/claim"),
            "/swiftly/v1/invites//***/claim"
        );
        assert_eq!(
            redact_path("/swiftly/v1/admin/invites"),
            "/swiftly/v1/admin/invites"
        );
    }

    #[test]
    fn the_secret_of_a_hook_address_is_masked() {
        for (path, shown) in [
            ("/swiftly/v1/hooks/abcdef0123", "/swiftly/v1/hooks/***"),
            (
                "/swiftly/v1/hooks/radarr/abcdef0123",
                "/swiftly/v1/hooks/***",
            ),
            (
                "/x/Swiftly/V1/Hooks//raddar/abcdef0123",
                "/x/Swiftly/V1/Hooks/***",
            ),
            (
                "/swiftly/v1/admin/hooks/rotate",
                "/swiftly/v1/admin/hooks/rotate",
            ),
        ] {
            assert_eq!(redact_path(path), shown);
        }
    }

    #[test]
    fn only_allowlisted_values_are_shown() {
        assert_eq!(
            redact_query(
                "static=true&ApiKey=abc123&limit=5&api%5Fkey=zzz&code=123456&Secret=s&x=1"
            ),
            "static=true&ApiKey=***&limit=5&api%5Fkey=***&code=***&Secret=***&x=***"
        );
        assert_eq!(redact_query(""), "");
    }
}
