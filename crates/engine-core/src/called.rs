//! What the server could be called, made of the name of the computer it runs on.

/// The name of this computer as it gives it itself.
pub(crate) fn host() -> Option<String> {
    #[cfg(unix)]
    {
        let name = rustix::system::uname();
        name.nodename().to_str().ok().map(str::to_owned)
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").ok()
    }
}

/// `annas-nas.example` is "Annas NAS". `None` for a name that says nothing: the id of a
/// container, an address, `localhost`.
pub(crate) fn readable(host: &str) -> Option<String> {
    let first = host.trim().split('.').next().unwrap_or_default();
    let id = first.len() >= 12 && first.chars().all(|c| c.is_ascii_hexdigit());
    let says_nothing = ["localhost", "buildkitsandbox", "swiftly-engine"];
    if id
        || !first.chars().any(char::is_alphabetic)
        || says_nothing.contains(&first.to_lowercase().as_str())
    {
        return None;
    }
    let word = |w: &str| {
        if ["nas", "pc", "tv"].contains(&w.to_lowercase().as_str()) {
            return w.to_uppercase();
        }
        let mut c = w.chars();
        let head = c.next().into_iter().flat_map(char::to_uppercase);
        head.chain(c).collect()
    };
    let words: Vec<String> = first
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(word)
        .collect();
    Some(words.join(" ").chars().take(64).collect())
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn a_computer_name_becomes_a_name_for_people() {
        for (host, name) in [
            ("annas-nas.example", Some("Annas NAS")),
            ("Annas-Laptop-Pro.local", Some("Annas Laptop Pro")),
            ("DESKTOP_7", Some("DESKTOP 7")),
            ("tower", Some("Tower")),
            ("3f2a9c81d0be", None),
            ("localhost", None),
            ("192.168.1.5", None),
            ("", None),
        ] {
            assert_eq!(readable(host).as_deref(), name, "{host}");
        }
    }
}
