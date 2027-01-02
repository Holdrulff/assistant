use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

/// The same file as in the page's project.
#[derive(Deserialize)]
struct Sites {
    known: HashMap<String, String>,
    never: Vec<String>,
}

static SITES: LazyLock<Sites> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../contract-sites.json")).expect("contract-sites.json")
});

fn is_plain(text: &str) -> bool {
    text.bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

pub fn is_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && is_plain(name)
}

/// The only site that a name of our list may have.
pub fn known(name: &str) -> Option<&'static str> {
    SITES.known.get(name).map(String::as_str)
}

/// Splits `https://host:port`. The port is there only when it is written.
fn split(site: &str) -> Option<(&str, Option<&str>)> {
    let rest = site.strip_prefix("https://")?;
    Some(match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    })
}

/// An origin, written exactly as the browser writes it. Leaves out IP addresses and `localhost`.
pub fn is_origin(site: &str) -> bool {
    split(site).is_some_and(|(host, port)| is_host(host) && port.is_none_or(is_port))
}

fn is_host(host: &str) -> bool {
    let parts: Vec<_> = host.split('.').collect();
    let last = parts[parts.len() - 1];
    host.len() <= 253
        && parts.len() >= 2
        && last.len() >= 2
        && last.starts_with(|c: char| c.is_ascii_lowercase())
        && parts.iter().all(|part| {
            (1..=63).contains(&part.len())
                && is_plain(part)
                && !part.starts_with('-')
                && !part.ends_with('-')
        })
}

fn is_port(port: &str) -> bool {
    // The comparison leaves out `+80` and `080`.
    port.parse::<u16>()
        .is_ok_and(|n| n != 0 && n != 443 && n.to_string() == port)
}

/// Whoever has an account of these can take everything else.
pub fn is_never(site: &str) -> bool {
    split(site).is_some_and(|(host, _)| {
        let host = host.trim_end_matches('.');
        SITES.never.iter().any(|domain| {
            host.strip_suffix(domain.as_str())
                .is_some_and(|before| before.is_empty() || before.ends_with('.'))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!("../contract-vectors.json")).unwrap()
    }

    #[test]
    fn a_site_is_good_only_as_the_browser_writes_an_origin() {
        for (typed, origin) in vectors()["addresses"].as_object().unwrap() {
            let origin = origin.as_str().unwrap();
            assert!(is_origin(origin) && !is_never(origin), "{origin}");
            assert!(typed == origin || !is_origin(typed), "{typed}");
        }
        for site in [
            "https://example.com:443",
            "https://example.com:0",
            "https://example.com:08443",
            "https://example.com:65536",
            "https://example.com:",
            "https://example.com:1:2",
            "https://EXAMPLE.com",
            "https://example.com ",
            "https://example.com\n",
            "https://a@example.com",
        ] {
            assert!(!is_origin(site), "{site:?}");
        }
        assert!(is_origin("https://example.com:65535"));
    }

    #[test]
    fn refuses_the_bad_sites_of_the_contract() {
        for site in vectors()["bad_sites"].as_array().unwrap() {
            let site = site.as_str().unwrap();
            assert!(!is_origin(site) || is_never(site), "{site}");
        }
    }

    #[test]
    fn a_domain_that_only_ends_like_one_of_the_never_list_is_accepted() {
        assert!(is_never("https://conta.itau.com.br:8443"));
        assert!(!is_never("https://notitau.com.br"));
    }

    #[test]
    fn the_never_list_is_the_one_of_the_container() {
        let container = include_str!("../../container/never");
        let mut theirs: Vec<_> = container.split_whitespace().collect();
        let mut ours: Vec<_> = SITES.never.iter().map(String::as_str).collect();
        theirs.sort_unstable();
        ours.sort_unstable();
        assert_eq!(ours, theirs);
    }

    #[test]
    fn a_name_is_short_and_plain() {
        assert!(is_name("github-work2") && is_name(&"a".repeat(32)));
        for name in ["", "GitHub", "a b", "é", "a_b", &"a".repeat(33)] {
            assert!(!is_name(name), "{name}");
        }
    }

    #[test]
    fn known_names_have_one_site() {
        assert_eq!(known("gmail"), Some("https://accounts.google.com"));
        assert_eq!(known("example"), None);
    }
}
